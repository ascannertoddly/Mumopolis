//! Whole agents on one PC with a real Mumble server: create, invite, approve,
//! talk, chat, remove. Set MUMBLE_SERVER to the server program to run it.

mod chat;
mod permissions;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mumo_agent::agent::{Agent, Options};
use mumo_agent::control::{Command, Event};
use mumo_agent::store::{FilePermissions, Store};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_rustls::client::TlsStream;

struct Node {
    commands: mpsc::Sender<Command>,
    events: mpsc::UnboundedReceiver<Event>,
    task: JoinHandle<()>,
    dir: PathBuf,
}

fn start(dir: PathBuf, server: &Path) -> Node {
    start_with(dir, server, |_| {})
}

fn start_with(dir: PathBuf, server: &Path, change: impl FnOnce(&mut Options)) -> Node {
    let store = Store::open(&dir, Box::new(FilePermissions)).unwrap();
    let mut options = Options {
        server: Some(server.to_owned()),
        local_only: true,
        stun_servers: Vec::new(),
        ip_service: String::new(),
        advertise: vec!["127.0.0.1:0".parse().unwrap()],
        lookup: None,
        cloudflared: None,
        tunnel_loopback: false,
        speed_test: None,
    };
    change(&mut options);
    let (events, received) = mpsc::unbounded_channel();
    let (commands, incoming) = mpsc::channel(16);
    let agent = Agent::new(store, options, events).unwrap();
    Node {
        commands,
        events: received,
        task: tokio::spawn(agent.run(incoming)),
        dir,
    }
}

impl Node {
    async fn send(&self, command: Command) {
        self.commands.send(command).await.unwrap();
    }

    /// The next event that `pick` accepts.
    async fn until<T>(&mut self, what: &str, mut pick: impl FnMut(Event) -> Option<T>) -> T {
        let wait = async {
            loop {
                let event = self.events.recv().await.expect("the agent stopped");
                if let Event::Error { message } = &event {
                    eprintln!("error event while waiting for {what}: {message}");
                }
                if let Some(found) = pick(event) {
                    return found;
                }
            }
        };
        timeout(Duration::from_secs(60), wait)
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
    }

    async fn voice(&mut self) -> Voice {
        self.until("voice", |e| match e {
            Event::Voice {
                address,
                port,
                password,
                server_certificate,
            } => Some(Voice {
                address: format!("{address}:{port}"),
                password,
                certificate: server_certificate,
            }),
            _ => None,
        })
        .await
    }

    async fn invite(&mut self) -> String {
        self.send(Command::Invite {}).await;
        self.until("invite", |e| match e {
            Event::Invite { link, .. } => Some(link),
            _ => None,
        })
        .await
    }

    async fn members(&mut self, count: usize) -> Vec<(String, String)> {
        self.until("members", |e| match e {
            Event::Group { members, .. } if members.len() == count => {
                Some(members.into_iter().map(|m| (m.name, m.person)).collect())
            }
            _ => None,
        })
        .await
    }

    /// The ID and size of the group named, once it is in view.
    async fn group(&mut self, wanted: &str) -> (String, usize) {
        self.until(wanted, |e| match e {
            Event::Group {
                group,
                name,
                members,
                ..
            } if name == wanted => Some((group, members.len())),
            _ => None,
        })
        .await
    }

    async fn chat(&mut self) -> (String, String) {
        self.until("chat", |e| match e {
            Event::Chat { name, text, .. } => Some((name, text)),
            _ => None,
        })
        .await
    }

    async fn stop(self) -> PathBuf {
        self.send(Command::Quit {}).await;
        self.task.await.unwrap();
        self.dir
    }
}

struct Voice {
    address: String,
    password: String,
    certificate: String,
}

/// Accepts the server's certificate; the test compares its hash afterwards,
/// as the client will.
#[derive(Debug)]
struct Any;

impl ServerCertVerifier for Any {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::aws_lc_rs::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Just enough of a Mumble client: log in, then send and receive voice over
/// the control stream.
struct Mumble(TlsStream<TcpStream>);

const UDP_TUNNEL: u16 = 1;
const PING: u16 = 3;
const USER_STATE: u16 = 9;
const PERMISSION_DENIED: u16 = 12;
const AUTHENTICATE: u16 = 2;
const TEXT_MESSAGE: u16 = 11;
const SERVER_SYNC: u16 = 5;

impl Mumble {
    async fn login(voice: &Voice, name: &str) -> Self {
        let mut client = Self::login_without_sync(voice, name).await;
        client.expect(SERVER_SYNC).await;
        client
    }

    async fn login_without_sync(voice: &Voice, name: &str) -> Self {
        let pair = rcgen::generate_simple_self_signed(vec![name.to_owned()]).unwrap();
        let key = PrivatePkcs8KeyDer::from(pair.signing_key.serialize_der());
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Any))
            .with_client_auth_cert(vec![pair.cert.der().clone()], key.into())
            .unwrap();
        let tcp = TcpStream::connect(&voice.address).await.unwrap();
        let stream = tokio_rustls::TlsConnector::from(Arc::new(tls))
            .connect(ServerName::try_from("localhost").unwrap(), tcp)
            .await
            .unwrap();
        let der = &stream.get_ref().1.peer_certificates().unwrap()[0];
        assert_eq!(hex::encode(Sha256::digest(der)), voice.certificate);

        let mut client = Self(stream);
        let mut authenticate = Vec::new();
        for (tag, text) in [(0x0a, name), (0x12, voice.password.as_str())] {
            authenticate.extend([tag, u8::try_from(text.len()).unwrap()]);
            authenticate.extend(text.as_bytes());
        }
        // opus = true
        authenticate.extend([0x28, 1]);
        client.write(AUTHENTICATE, &authenticate).await;
        client
    }

    /// Set our own avatar; whether the server took it.
    async fn set_avatar(voice: &Voice, name: &str, picture: &[u8]) -> bool {
        Self::set_own(voice, name, 0x5a, picture).await
    }

    /// Set our own comment; whether the server took it.
    async fn set_comment(voice: &Voice, name: &str, comment: &str) -> bool {
        Self::set_own(voice, name, 0x72, comment.as_bytes()).await
    }

    /// A message to the root channel; whether the server took it.
    async fn send_text(voice: &Voice, name: &str, text: &str) -> bool {
        let mut client = Self::login(voice, name).await;
        // TextMessage.channel_id (field 3) and .message (field 5).
        let mut body = vec![0x18, 0, 0x2a, u8::try_from(text.len()).unwrap()];
        body.extend(text.as_bytes());
        client.write(TEXT_MESSAGE, &body).await;
        client.accepted().await
    }

    async fn set_own(voice: &Voice, name: &str, tag: u8, value: &[u8]) -> bool {
        let mut client = Self::login_without_sync(voice, name).await;
        let sync = client.expect(SERVER_SYNC).await;
        // ServerSync begins with our session number, field 1.
        assert_eq!(sync[0], 0x08);
        let end = sync[1..].iter().position(|b| b & 0x80 == 0).unwrap() + 2;
        let mut state = sync[..end].to_vec();
        state.push(tag);
        let mut length = value.len();
        while length >= 0x80 {
            state.push((length & 0x7f) as u8 | 0x80);
            length >>= 7;
        }
        state.push(length as u8);
        state.extend(value);
        client.write(USER_STATE, &state).await;
        client.accepted().await
    }

    /// Whether what was just sent was taken.
    async fn accepted(&mut self) -> bool {
        // Messages are handled in order, so a refusal arrives before the
        // answer to this ping.
        self.write(PING, &[]).await;
        let answer = async {
            loop {
                let kind = self.0.read_u16().await.expect("the server hung up");
                let mut body = vec![0; self.0.read_u32().await.unwrap() as usize];
                self.0.read_exact(&mut body).await.unwrap();
                match kind {
                    PERMISSION_DENIED => return false,
                    PING => return true,
                    _ => {}
                }
            }
        };
        timeout(Duration::from_secs(10), answer)
            .await
            .expect("the server did not answer")
    }

    /// The server still answers on this connection.
    async fn still_there(&mut self) {
        self.write(PING, &[]).await;
        timeout(Duration::from_secs(10), self.expect(PING))
            .await
            .expect("the voice connection was lost");
    }

    async fn write(&mut self, kind: u16, body: &[u8]) {
        let mut message = kind.to_be_bytes().to_vec();
        message.extend(u32::try_from(body.len()).unwrap().to_be_bytes());
        message.extend(body);
        self.0.write_all(&message).await.unwrap();
    }

    async fn expect(&mut self, kind: u16) -> Vec<u8> {
        let read = async {
            loop {
                let got = self.0.read_u16().await.expect("the server hung up");
                let mut body = vec![0; self.0.read_u32().await.unwrap() as usize];
                self.0.read_exact(&mut body).await.unwrap();
                assert_ne!(got, 4, "the server rejected the login");
                if got == kind {
                    return body;
                }
            }
        };
        timeout(Duration::from_secs(10), read)
            .await
            .expect("no such message from the server")
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn m1_invite_approve_talk_chat_remove() {
    let Some(server) = std::env::var_os("MUMBLE_SERVER").map(PathBuf::from) else {
        eprintln!("skipped: MUMBLE_SERVER is not set");
        return;
    };
    let root = std::env::temp_dir().join(format!("mumo-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    let mut ann = start(root.join("ann"), &server);
    ann.send(Command::CreateGroup {
        group_name: "Raid night".into(),
        my_name: "Ann".into(),
    })
    .await;
    let ann_voice = ann.voice().await;
    let link = ann.invite().await;

    // Bob asks to join and sees nothing of the group until approved (INV-2).
    let mut bob = start(root.join("bob"), &server);
    bob.send(Command::Join {
        link: link.clone(),
        my_name: "Bob".into(),
    })
    .await;
    let code = bob
        .until("a code", |e| match e {
            Event::Waiting { code } => Some(code),
            Event::Group { .. } | Event::Voice { .. } => panic!("told too much"),
            _ => None,
        })
        .await;
    let request = ann
        .until("a request", |e| match e {
            Event::Pending { mut people } if !people.is_empty() => Some(people.remove(0)),
            _ => None,
        })
        .await;
    assert_eq!((request.name.as_str(), &request.code), ("Bob", &code));

    // SEC-3: the same link does not work for a second person.
    let mut eve = start(root.join("eve"), &server);
    eve.send(Command::Join {
        link: link.clone(),
        my_name: "Eve".into(),
    })
    .await;
    eve.until("a refusal", |e| match e {
        Event::Offline { .. } => Some(()),
        Event::Group { .. } | Event::Voice { .. } | Event::Waiting { .. } => panic!("let in"),
        _ => None,
    })
    .await;

    ann.send(Command::Approve {
        device: request.device,
    })
    .await;
    let members = bob.members(2).await;
    let bob_voice = bob.voice().await;
    assert_eq!(bob_voice.certificate, ann_voice.certificate);

    // Voice: from Bob through both agents to the server, and on to Ann.
    let mut ann_mumble = Mumble::login(&ann_voice, "Ann").await;
    let mut bob_mumble = Mumble::login(&bob_voice, "Bob").await;
    // Legacy Opus packet: header, sequence number, length, data.
    bob_mumble
        .write(UDP_TUNNEL, &[0x80, 1, 5, b'h', b'e', b'l', b'l', b'o'])
        .await;
    let heard = ann_mumble.expect(UDP_TUNNEL).await;
    assert!(heard.ends_with(b"hello"), "{heard:?}");

    // Chat both ways.
    bob.send(Command::Chat {
        channel: 0,
        text: "hi Ann".into(),
    })
    .await;
    assert_eq!(ann.chat().await, ("Bob".into(), "hi Ann".into()));
    ann.send(Command::Chat {
        channel: 0,
        text: "hi Bob".into(),
    })
    .await;
    // Bob also sees his own line first.
    assert_eq!(bob.chat().await.1, "hi Ann");
    assert_eq!(bob.chat().await, ("Ann".into(), "hi Bob".into()));

    // The host restarts; Bob finds it again without a new link.
    let dir = ann.stop().await;
    drop(ann_mumble);
    let group = hex::encode(mumo_core::invite::Invite::parse(&link).unwrap().group);
    let mut ann = start(dir, &server);
    ann.send(Command::Open { group }).await;
    ann.voice().await;
    // Bob must find the new host on the same port.
    bob.until("reconnection", |e| {
        matches!(e, Event::Voice { .. }).then_some(())
    })
    .await;

    // Removal ends Bob's access (INV-4).
    let bob_id = members.iter().find(|m| m.0 == "Bob").unwrap().1.clone();
    let bob_dir = bob.stop().await;
    ann.send(Command::Remove { person: bob_id }).await;
    ann.members(1).await;
    // Bob was away when it happened, and finds out on coming back.
    let group = hex::encode(mumo_core::invite::Invite::parse(&link).unwrap().group);
    let mut bob = start(bob_dir, &server);
    bob.send(Command::Open { group }).await;
    bob.until("removal", |e| matches!(e, Event::Removed {}).then_some(()))
        .await;

    for node in [ann, bob, eve] {
        node.stop().await;
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread")]
async fn cht12_the_voice_server_takes_an_avatar() {
    let Some(server) = std::env::var_os("MUMBLE_SERVER").map(PathBuf::from) else {
        eprintln!("skipped: MUMBLE_SERVER is not set");
        return;
    };
    let root = std::env::temp_dir().join(format!("mumo-avatar-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut ann = start(root.join("ann"), &server);
    ann.send(Command::CreateGroup {
        group_name: "Raid night".into(),
        my_name: "Ann".into(),
    })
    .await;
    let voice = ann.voice().await;
    // The sizes that were refused: 2 KB and 31 KB.
    for size in [2_000, 31_000] {
        let picture: Vec<u8> = mumo_core::crypto::random::<32>()
            .into_iter()
            .cycle()
            .take(size)
            .collect();
        assert!(
            Mumble::set_avatar(&voice, "Ann", &picture).await,
            "a {size} byte avatar was refused"
        );
    }
    // A comment is not a message: it is taken, while message text is not.
    assert!(Mumble::set_comment(&voice, "Ann", "Plays on weekends").await);
    assert!(!Mumble::send_text(&voice, "Ann", "Meet at eight").await);
    ann.stop().await;
    let _ = std::fs::remove_dir_all(&root);
}

/// The same link with addresses nothing answers on.
fn unreachable(link: &str) -> String {
    let mut invite = mumo_core::invite::Invite::parse(link).unwrap();
    invite.addresses = vec!["127.0.0.1:9".parse().unwrap()];
    invite.link()
}

async fn groups(node: &mut Node, count: usize) -> Vec<(String, String)> {
    node.until("the group list", |e| match e {
        Event::Groups { groups, .. } if groups.len() == count => {
            Some(groups.into_iter().map(|g| (g.group, g.name)).collect())
        }
        _ => None,
    })
    .await
}

/// What the first Windows test ran into: a join that fails must leave
/// something that can be seen, retried and removed.
#[tokio::test(flavor = "multi_thread")]
async fn m1_a_failed_join_can_be_seen_retried_and_removed() {
    let Some(server) = std::env::var_os("MUMBLE_SERVER").map(PathBuf::from) else {
        eprintln!("skipped: MUMBLE_SERVER is not set");
        return;
    };
    let root = std::env::temp_dir().join(format!("mumo-retry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    let mut ann = start(root.join("ann"), &server);
    ann.send(Command::CreateGroup {
        group_name: "Raid night".into(),
        my_name: "Ann".into(),
    })
    .await;
    ann.voice().await;
    let link = ann.invite().await;

    let mut bob = start(root.join("bob"), &server);
    let join = |link: &str, name: &str| Command::Join {
        link: link.into(),
        my_name: name.into(),
    };
    bob.send(join(&unreachable(&link), "Bob")).await;
    // It is listed although nobody answered, and says why.
    let listed = groups(&mut bob, 1).await;
    bob.until("a reason", |e| match e {
        Event::Offline { reason } => {
            assert!(reason.contains("did not answer"), "{reason}");
            Some(())
        }
        _ => None,
    })
    .await;
    bob.send(Command::Retry {}).await;
    bob.until("another attempt", |e| {
        matches!(e, Event::Connecting {}).then_some(())
    })
    .await;

    // It can be removed, and then nothing is listed.
    bob.send(Command::Leave {
        group: listed[0].0.clone(),
    })
    .await;
    groups(&mut bob, 0).await;

    // Trying again after a failure just works, with the old entry replaced.
    bob.send(join(&unreachable(&link), "Bob")).await;
    groups(&mut bob, 1).await;
    // A taken name is refused at once, without spending the invite.
    bob.send(join(&link, "ann")).await;
    bob.until("a refusal", |e| match e {
        Event::Offline { reason } if reason.contains("your name") => Some(()),
        _ => None,
    })
    .await;
    bob.send(join(&link, "Bob")).await;
    bob.until("waiting", |e| {
        matches!(e, Event::Waiting { .. }).then_some(())
    })
    .await;
    let request = ann
        .until("a request", |e| match e {
            Event::Pending { mut people } if !people.is_empty() => Some(people.remove(0)),
            _ => None,
        })
        .await;
    ann.send(Command::Approve {
        device: request.device,
    })
    .await;
    bob.voice().await;

    // A member who pastes a newer invite reconnects instead of being stopped.
    let newer = ann.invite().await;
    bob.send(join(&newer, "Bob")).await;
    let members = bob.members(2).await;
    bob.voice().await;
    let bob_id = members.iter().find(|m| m.0 == "Bob").unwrap().1.clone();

    // Removed while connected (INV-4).
    ann.send(Command::Remove { person: bob_id }).await;
    bob.until("removal", |e| matches!(e, Event::Removed {}).then_some(()))
        .await;

    for node in [ann, bob] {
        node.stop().await;
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Bob asks with `link`, Ann lets him in, and both hear of it.
async fn let_in(ann: &mut Node, bob: &mut Node, link: String) -> Voice {
    bob.send(Command::Join {
        link,
        my_name: "Bob".into(),
    })
    .await;
    let request = ann
        .until("a request", |e| match e {
            Event::Pending { mut people } if !people.is_empty() => Some(people.remove(0)),
            _ => None,
        })
        .await;
    ann.send(Command::Approve {
        device: request.device,
    })
    .await;
    bob.voice().await
}

async fn talk(ann: &mut Node, bob: &mut Node, voice: &Voice, text: &str) {
    Mumble::login(voice, "Bob").await;
    ann.send(Command::Chat {
        channel: 0,
        text: text.into(),
    })
    .await;
    let wanted = text.to_owned();
    bob.until("the chat", |e| {
        matches!(&e, Event::Chat { text, .. } if *text == wanted).then_some(())
    })
    .await;
}

/// CON-9 and ARC-8: an invite with no address that works but the tunnel's.
/// The tunnel here is its own end on this PC, without Cloudflare between.
#[tokio::test(flavor = "multi_thread")]
async fn con9_a_friend_can_join_and_talk_through_the_tunnel_alone() {
    let Some(server) = std::env::var_os("MUMBLE_SERVER").map(PathBuf::from) else {
        eprintln!("skipped: MUMBLE_SERVER is not set");
        return;
    };
    let root = std::env::temp_dir().join(format!("mumo-tunnel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    let mut ann = start_with(root.join("ann"), &server, |o| {
        o.local_only = false;
        o.tunnel_loopback = true;
    });
    ann.send(Command::CreateGroup {
        group_name: "Raid night".into(),
        my_name: "Ann".into(),
    })
    .await;
    ann.send(Command::Tunnel {
        on: true,
        install: false,
    })
    .await;
    ann.until("the tunnel", |e| {
        matches!(&e, Event::Tunnel { state, .. } if state == "on").then_some(())
    })
    .await;

    let link = ann.invite().await;
    let mut invite = mumo_core::invite::Invite::parse(&link).unwrap();
    assert!(invite.tunnel.is_some(), "the invite lacks the tunnel");
    invite.addresses.clear();

    let mut bob = start(root.join("bob"), &server);
    let voice = let_in(&mut ann, &mut bob, invite.link()).await;
    talk(&mut ann, &mut bob, &voice, "through the tunnel").await;

    ann.stop().await;
    bob.stop().await;
    let _ = std::fs::remove_dir_all(&root);
}

/// The real thing, so only where asked for: installs Cloudflare's program if it
/// is missing, opens a quick tunnel and talks through it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the internet and installs cloudflared"]
async fn con9_con14_a_real_cloudflare_quick_tunnel_carries_a_group() {
    let server = PathBuf::from(std::env::var_os("MUMBLE_SERVER").expect("MUMBLE_SERVER"));
    let root = std::env::temp_dir().join(format!("mumo-cloudflare-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    let mut ann = start_with(root.join("ann"), &server, |o| o.local_only = false);
    ann.send(Command::CreateGroup {
        group_name: "Raid night".into(),
        my_name: "Ann".into(),
    })
    .await;
    let turn_on = |install| Command::Tunnel { on: true, install };
    ann.send(turn_on(false)).await;
    // Longer than `until` waits: installing takes a while.
    let up = async {
        loop {
            let event = ann.events.recv().await.expect("the agent stopped");
            let Event::Tunnel { state, detail } = event else {
                continue;
            };
            eprintln!("tunnel: {state} {detail}");
            match state.as_str() {
                "on" => break,
                "failed" => panic!("{detail}"),
                "missing" => ann.send(turn_on(true)).await,
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(720), up)
        .await
        .expect("no tunnel");

    let link = ann.invite().await;
    let mut invite = mumo_core::invite::Invite::parse(&link).unwrap();
    assert!(invite
        .tunnel
        .as_deref()
        .is_some_and(|t| t.ends_with(".trycloudflare.com")));
    // Only the tunnel is left to get there by.
    invite.addresses.clear();

    let name = invite.tunnel.clone().unwrap();
    let mut bob = start(root.join("bob"), &server);
    bob.send(Command::Join {
        link: invite.link(),
        my_name: "Bob".into(),
    })
    .await;
    // Cloudflare can take a while to make a new name findable, so this waits
    // longer than `until` and says how it is going.
    let started = std::time::Instant::now();
    let asked = async {
        loop {
            tokio::select! {
                event = ann.events.recv() => {
                    if let Some(Event::Pending { mut people }) = event {
                        if !people.is_empty() {
                            break people.remove(0);
                        }
                    }
                }
                event = bob.events.recv() => {
                    if let Some(Event::Offline { reason }) = event {
                        let found = tokio::net::lookup_host((name.as_str(), 443))
                            .await
                            .map(Iterator::count)
                            .map_err(|e| e.to_string());
                        eprintln!(
                            "after {:?}: {reason}; addresses for the tunnel's name: {found:?}",
                            started.elapsed()
                        );
                    }
                }
            }
        }
    };
    let request = timeout(Duration::from_secs(360), asked)
        .await
        .expect("the request never came through the tunnel");
    eprintln!("the request arrived after {:?}", started.elapsed());
    ann.send(Command::Approve {
        device: request.device,
    })
    .await;
    let voice = bob.voice().await;
    talk(&mut ann, &mut bob, &voice, "through Cloudflare").await;

    ann.stop().await;
    bob.stop().await;
    let _ = std::fs::remove_dir_all(&root);
}

/// CON-11 to CON-13: the host comes back somewhere else, and the member finds
/// it through the lookup network, here a private one on this PC.
#[tokio::test(flavor = "multi_thread")]
async fn con12_a_member_finds_a_host_that_moved() {
    let Some(server) = std::env::var_os("MUMBLE_SERVER").map(PathBuf::from) else {
        eprintln!("skipped: MUMBLE_SERVER is not set");
        return;
    };
    let root = std::env::temp_dir().join(format!("mumo-moved-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let network = mainline::Testnet::builder(5).build().unwrap();
    let online = |name: &str| {
        let entry = network.bootstrap.clone();
        start_with(root.join(name), &server, |o| {
            o.local_only = false;
            o.advertise.clear();
            o.lookup = Some(entry);
        })
    };

    let mut ann = online("ann");
    ann.send(Command::CreateGroup {
        group_name: "Raid night".into(),
        my_name: "Ann".into(),
    })
    .await;
    ann.voice().await;
    let link = ann.invite().await;
    let mut bob = online("bob");
    let_in(&mut ann, &mut bob, link).await;
    let joined = std::fs::read_dir(bob.stop().await.join("groups"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let group = joined.file_name().into_string().unwrap();
    let dir = ann.stop().await;

    // Every address Bob remembers is now wrong.
    let old: u16 = std::fs::read_to_string(dir.join("port"))
        .unwrap()
        .parse()
        .unwrap();
    std::fs::write(dir.join("port"), (old ^ 1).to_string()).unwrap();

    let mut ann = online("ann");
    ann.send(Command::Open {
        group: group.clone(),
    })
    .await;
    ann.voice().await;
    let mut bob = online("bob");
    bob.send(Command::Open { group }).await;
    let voice = bob.voice().await;
    talk(&mut ann, &mut bob, &voice, "found you").await;

    ann.stop().await;
    bob.stop().await;
    let _ = std::fs::remove_dir_all(&root);
}

/// HST-12: looking at another group, or choosing the same one again, leaves a
/// hosted group and everyone in it alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hst12_a_hosted_group_stays_up_while_its_host_looks_elsewhere() {
    let Some(server) = std::env::var_os("MUMBLE_SERVER").map(PathBuf::from) else {
        eprintln!("skipped: MUMBLE_SERVER is not set");
        return;
    };
    let root = std::env::temp_dir().join(format!("mumo-hosted-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut ann = start(root.join("ann"), &server);
    let mut bob = start(root.join("bob"), &server);

    ann.send(Command::CreateGroup {
        group_name: "Raid night".into(),
        my_name: "Ann".into(),
    })
    .await;
    let (first, _) = ann.group("Raid night").await;
    let ann_voice = ann.voice().await;
    let link = ann.invite().await;
    let bob_voice = let_in(&mut ann, &mut bob, link).await;
    let mut talking = Mumble::login(&bob_voice, "Bob").await;
    let link = ann.invite().await;

    // Choosing the group again only connects to it again.
    ann.send(Command::Open {
        group: first.clone(),
    })
    .await;
    assert_eq!(ann.voice().await.address, ann_voice.address);
    talking.still_there().await;
    bob.send(Command::Open {
        group: first.clone(),
    })
    .await;
    assert_eq!(bob.voice().await.address, bob_voice.address);

    // A second group of her own, while Bob stays in the first.
    ann.send(Command::CreateGroup {
        group_name: "Book club".into(),
        my_name: "Ann".into(),
    })
    .await;
    let (second, _) = ann.group("Book club").await;
    assert_ne!(ann.voice().await.address, ann_voice.address);
    talking.still_there().await;

    // Someone asking to join the group out of view is pointed out.
    let mut carl = start(root.join("carl"), &server);
    carl.send(Command::Join {
        link,
        my_name: "Carl".into(),
    })
    .await;
    ann.until("someone waiting", |e| match e {
        Event::Groups { groups, .. } => groups
            .iter()
            .any(|g| g.group == first && g.waiting == 1)
            .then_some(()),
        _ => None,
    })
    .await;

    // Back to the first: the same server, and Carl still waiting.
    ann.send(Command::Open {
        group: first.clone(),
    })
    .await;
    assert_eq!(ann.voice().await.address, ann_voice.address);
    let request = ann
        .until("Carl", |e| match e {
            Event::Pending { mut people } if !people.is_empty() => Some(people.remove(0)),
            _ => None,
        })
        .await;
    ann.send(Command::Approve {
        device: request.device,
    })
    .await;
    carl.voice().await;
    talking.still_there().await;
    while let Ok(event) = bob.events.try_recv() {
        assert!(
            !matches!(event, Event::Offline { .. } | Event::Connecting {}),
            "Bob was dropped"
        );
    }

    // After a restart, opening one group brings up the other too.
    carl.stop().await;
    let ann_dir = ann.stop().await;
    bob.until("losing the host", |e| {
        matches!(e, Event::Offline { .. }).then_some(())
    })
    .await;
    let ann = start(ann_dir, &server);
    ann.send(Command::Open { group: second }).await;
    let bob_voice = bob.voice().await;
    Mumble::login(&bob_voice, "Bob").await.still_there().await;

    ann.stop().await;
    bob.stop().await;
    let _ = std::fs::remove_dir_all(&root);
}
