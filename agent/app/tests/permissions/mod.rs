//! VOI-8 to VOI-11: what each person may do on the voice server, tried as a
//! Mumble client would try it, through both agents, against the real server.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mumo_agent::control::{Command, Event};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::client::TlsStream;

use super::{let_in, start, Any, Node, Voice};

const AUTHENTICATE: u16 = 2;
const PING: u16 = 3;
const REJECT: u16 = 4;
const SERVER_SYNC: u16 = 5;
const CHANNEL_STATE: u16 = 7;
const USER_REMOVE: u16 = 8;
const USER_STATE: u16 = 9;
const PERMISSION_DENIED: u16 = 12;
const ACL: u16 = 13;
const PERMISSION_QUERY: u16 = 20;

const ROOT: u64 = 0;
const NOT_PERMITTED: u64 = 1;
const WRITE: u64 = 0x1;
const MAKE_CHANNEL: u64 = 0x40;

// Just enough of protocol buffers.

#[derive(Default)]
struct Message(Vec<u8>);

impl Message {
    fn raw(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.0.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }
    fn number(mut self, field: u64, value: u64) -> Self {
        self.raw(field << 3);
        self.raw(value);
        self
    }
    fn bytes(mut self, field: u64, value: &[u8]) -> Self {
        self.raw(field << 3 | 2);
        self.raw(value.len() as u64);
        self.0.extend(value);
        self
    }
}

#[derive(Default)]
struct Fields {
    numbers: HashMap<u64, u64>,
    texts: HashMap<u64, String>,
}

fn read(body: &[u8]) -> Fields {
    fn varint(at: &mut &[u8]) -> u64 {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let byte = at[0];
            *at = &at[1..];
            value |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                break;
            }
        }
        value
    }
    let mut at = body;
    let mut fields = Fields::default();
    while !at.is_empty() {
        let key = varint(&mut at);
        match key & 7 {
            0 => {
                let value = varint(&mut at);
                fields.numbers.insert(key >> 3, value);
            }
            2 => {
                let length = varint(&mut at) as usize;
                let text = String::from_utf8_lossy(&at[..length]).into_owned();
                fields.texts.insert(key >> 3, text);
                at = &at[length..];
            }
            5 => at = &at[4..],
            1 => at = &at[8..],
            other => panic!("unknown wire type {other}"),
        }
    }
    fields
}

/// A person's Mumble certificate, the same each time they connect.
struct Card {
    certificate: CertificateDer<'static>,
    key: Vec<u8>,
}

impl Card {
    fn new() -> Self {
        let pair = rcgen::generate_simple_self_signed(vec!["mumble".to_owned()]).unwrap();
        Self {
            certificate: pair.cert.der().clone(),
            key: pair.signing_key.serialize_der(),
        }
    }
}

struct Client {
    stream: TlsStream<TcpStream>,
    session: u64,
    /// What this person is registered as.
    name: String,
    user_id: Option<u64>,
    channels: Vec<String>,
}

impl Client {
    /// `None` if the server turns us away.
    async fn try_login(voice: &Voice, name: &str, card: &Card) -> Option<Self> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Any))
            .with_client_auth_cert(
                vec![card.certificate.clone()],
                PrivatePkcs8KeyDer::from(card.key.clone()).into(),
            )
            .unwrap();
        let tcp = TcpStream::connect(&voice.address).await.ok()?;
        let stream = tokio_rustls::TlsConnector::from(Arc::new(tls))
            .connect(ServerName::try_from("localhost").unwrap(), tcp)
            .await
            .ok()?;
        let mut client = Self {
            stream,
            session: 0,
            name: String::new(),
            user_id: None,
            channels: Vec::new(),
        };
        let authenticate = Message::default()
            .bytes(1, name.as_bytes())
            .bytes(2, voice.password.as_bytes())
            .number(5, 1);
        client.write(AUTHENTICATE, authenticate).await?;
        let mut users = HashMap::new();
        loop {
            let (kind, fields) = client.next().await?;
            match kind {
                REJECT => return None,
                CHANNEL_STATE => client.channels.extend(fields.texts.get(&3).cloned()),
                USER_STATE => {
                    if let Some(name) = fields.texts.get(&3) {
                        let id = fields.numbers.get(&4).copied();
                        users.insert(fields.numbers[&1], (name.clone(), id));
                    }
                }
                SERVER_SYNC => {
                    client.session = fields.numbers[&1];
                    (client.name, client.user_id) = users.remove(&client.session)?;
                    return Some(client);
                }
                _ => {}
            }
        }
    }

    async fn login(voice: &Voice, name: &str, card: &Card) -> Self {
        Self::try_login(voice, name, card)
            .await
            .unwrap_or_else(|| panic!("{name} was not let onto the voice server"))
    }

    async fn write(&mut self, kind: u16, message: Message) -> Option<()> {
        let mut bytes = kind.to_be_bytes().to_vec();
        bytes.extend(u32::try_from(message.0.len()).unwrap().to_be_bytes());
        bytes.extend(message.0);
        self.stream.write_all(&bytes).await.ok()
    }

    /// The next message, or `None` once the server has hung up.
    async fn next(&mut self) -> Option<(u16, Fields)> {
        let read_one = async {
            let kind = self.stream.read_u16().await.ok()?;
            let mut body = vec![0; self.stream.read_u32().await.ok()? as usize];
            self.stream.read_exact(&mut body).await.ok()?;
            // Voice packets are not protocol buffers.
            let fields = if kind == 1 {
                Fields::default()
            } else {
                read(&body)
            };
            Some((kind, fields))
        };
        timeout(Duration::from_secs(10), read_one)
            .await
            .expect("the voice server said nothing")
    }

    /// Ask for a channel at the top, and say whether it was made.
    async fn create(&mut self, name: &str, temporary: bool) -> bool {
        let request = Message::default()
            .number(2, ROOT)
            .bytes(3, name.as_bytes())
            .number(8, u64::from(temporary));
        self.write(CHANNEL_STATE, request).await.expect("hung up");
        loop {
            let (kind, fields) = self.next().await.expect("hung up");
            match kind {
                PERMISSION_DENIED => {
                    // Refused for want of rights, not for anything else.
                    assert_eq!(fields.numbers.get(&5), Some(&NOT_PERMITTED), "{name}");
                    return false;
                }
                CHANNEL_STATE if fields.texts.get(&3).is_some_and(|n| n == name) => {
                    assert_eq!(fields.numbers.get(&8) == Some(&1), temporary);
                    return true;
                }
                _ => {}
            }
        }
    }

    /// Kick or ban, and say whether the server did it.
    async fn remove(&mut self, session: u64, ban: bool) -> bool {
        let request = Message::default()
            .number(1, session)
            .number(4, u64::from(ban));
        self.write(USER_REMOVE, request).await.expect("hung up");
        loop {
            let (kind, fields) = self.next().await.expect("hung up");
            match kind {
                PERMISSION_DENIED => {
                    // Refused for want of rights, not for anything else.
                    assert_eq!(
                        fields.numbers.get(&5),
                        Some(&NOT_PERMITTED),
                        "not a matter of rights"
                    );
                    return false;
                }
                USER_REMOVE if fields.numbers.get(&1) == Some(&session) => return true,
                _ => {}
            }
        }
    }

    /// Ask what we may do at the top until the answer is this, as it should
    /// be within a second of the change.
    async fn wait_for_rights(&mut self, write: bool) {
        for _ in 0..25 {
            let query = Message::default().number(1, ROOT);
            self.write(PERMISSION_QUERY, query).await.expect("hung up");
            loop {
                let (kind, fields) = self.next().await.expect("hung up");
                if kind == PERMISSION_QUERY && fields.numbers.get(&1) == Some(&ROOT) {
                    if (fields.numbers.get(&2).is_some_and(|p| p & WRITE != 0)) == write {
                        return;
                    }
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        panic!("the rights did not change");
    }

    async fn dropped(&mut self) {
        while self.next().await.is_some() {}
    }

    async fn still_there(&mut self) {
        self.write(PING, Message::default()).await.expect("hung up");
        while self.next().await.expect("hung up").0 != PING {}
    }
}

fn root_of(test: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("mumo-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    root
}

async fn create_group(ann: &mut Node) -> (String, Voice) {
    ann.send(Command::CreateGroup {
        group_name: "Raid night".into(),
        my_name: "Ann".into(),
    })
    .await;
    let group = ann
        .until("the group", |e| match e {
            Event::Group { group, .. } => Some(group),
            _ => None,
        })
        .await;
    (group, ann.voice().await)
}

/// The group's server itself, as another program on the host's PC would find it.
fn direct(ann: &Node, group: &str, through_agent: &Voice) -> Voice {
    let ini = ann.dir.join("groups").join(group).join("server.ini");
    let settings = std::fs::read_to_string(ini).unwrap();
    let port = settings
        .lines()
        .find_map(|l| l.strip_prefix("port="))
        .unwrap();
    Voice {
        address: format!("127.0.0.1:{port}"),
        password: through_agent.password.clone(),
        certificate: through_agent.certificate.clone(),
    }
}

async fn set_admin(ann: &mut Node, person: &str, admin: bool) {
    ann.send(Command::SetAdmin {
        person: person.to_owned(),
        admin,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn voi9_the_creator_and_chosen_admins_run_the_voice_server() {
    let Some(server) = std::env::var_os("MUMBLE_SERVER").map(PathBuf::from) else {
        eprintln!("skipped: MUMBLE_SERVER is not set");
        return;
    };
    let root = root_of("rights");
    let mut ann = start(root.join("ann"), &server);
    let (group, ann_voice) = create_group(&mut ann).await;
    let link = ann.invite().await;
    let mut bob = start(root.join("bob"), &server);
    let bob_voice = let_in(&mut ann, &mut bob, link).await;
    let bob_id = ann.members(2).await;
    let bob_id = bob_id.iter().find(|m| m.0 == "Bob").unwrap().1.clone();
    let (ann_card, bob_card) = (Card::new(), Card::new());

    // VOI-8: both are registered, under the names the group knows, whatever
    // their clients say.
    let mut owner = Client::login(&ann_voice, "Somebody", &ann_card).await;
    let mut friend = Client::login(&bob_voice, "SuperUser", &bob_card).await;
    assert_eq!((owner.name.as_str(), friend.name.as_str()), ("Ann", "Bob"));
    assert!(owner.user_id.is_some_and(|id| id > 0));
    assert!(friend.user_id.is_some_and(|id| id > 0));

    // The creator makes channels that stay. A member makes only ones that go
    // when they are empty, and removes nobody.
    assert!(owner.create("Lounge", false).await);
    assert!(!friend.create("Bobs corner", false).await);
    assert!(!friend.remove(owner.session, false).await);
    assert!(friend.create("Back in a bit", true).await);

    // VOI-9: made an admin, they may at once, without reconnecting.
    set_admin(&mut ann, &bob_id, true).await;
    friend.wait_for_rights(true).await;
    assert!(friend.create("Bobs corner", false).await);
    // VOI-10: but the creator cannot be removed, even by an admin.
    assert!(!friend.remove(owner.session, false).await);
    assert!(!friend.remove(owner.session, true).await);
    owner.still_there().await;

    // Demoted, they may no longer.
    set_admin(&mut ann, &bob_id, false).await;
    friend.wait_for_rights(false).await;
    assert!(!friend.create("Once more", false).await);

    // VOI-10: an admin who rewrites every rule cannot lock the creator out.
    set_admin(&mut ann, &bob_id, true).await;
    friend.wait_for_rights(true).await;
    let rule = Message::default()
        .number(1, 1)
        .number(2, 1)
        .bytes(5, b"all")
        .number(7, WRITE | MAKE_CHANNEL);
    let rules = Message::default().number(1, ROOT).bytes(4, &rule.0);
    friend.write(ACL, rules).await.unwrap();
    friend.still_there().await;
    assert!(owner.create("Still mine", false).await);

    // The channels and the creator's rights survive a restart of the host.
    drop((owner, friend));
    let ann_dir = ann.stop().await;
    let mut ann = start(ann_dir, &server);
    ann.send(Command::Open {
        group: group.clone(),
    })
    .await;
    let ann_voice = ann.voice().await;
    let mut owner = Client::login(&ann_voice, "Ann", &ann_card).await;
    for kept in ["Lounge", "Bobs corner", "Still mine"] {
        assert!(
            owner.channels.iter().any(|c| c == kept),
            "{:?}",
            owner.channels
        );
    }
    assert!(!owner.channels.iter().any(|c| c == "Back in a bit"));
    assert!(owner.create("After the restart", false).await);

    for node in [ann, bob] {
        node.stop().await;
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread")]
async fn voi11_bans_and_removals_shut_out_one_person_only() {
    let Some(server) = std::env::var_os("MUMBLE_SERVER").map(PathBuf::from) else {
        eprintln!("skipped: MUMBLE_SERVER is not set");
        return;
    };
    let root = root_of("bans");
    let mut ann = start(root.join("ann"), &server);
    let (group, ann_voice) = create_group(&mut ann).await;
    let link = ann.invite().await;
    let mut bob = start(root.join("bob"), &server);
    let bob_voice = let_in(&mut ann, &mut bob, link).await;
    let bob_id = ann.members(2).await;
    let bob_id = bob_id.iter().find(|m| m.0 == "Bob").unwrap().1.clone();
    let (ann_card, bob_card) = (Card::new(), Card::new());

    // VOI-8: only what comes through an agent gets on, so neither the server
    // password nor a name is enough, and SuperUser cannot log in.
    let around = direct(&ann, &group, &ann_voice);
    for name in ["Ann", "SuperUser", "Mallory"] {
        assert!(Client::try_login(&around, name, &Card::new())
            .await
            .is_none());
    }

    let mut owner = Client::login(&ann_voice, "Ann", &ann_card).await;
    let mut friend = Client::login(&bob_voice, "Bob", &bob_card).await;

    // VOI-11: a ban is of that person. Everyone reaches the server from the
    // host's own address, which must not be banned with them.
    assert!(owner.remove(friend.session, true).await);
    friend.dropped().await;
    assert!(Client::try_login(&bob_voice, "Bob", &bob_card)
        .await
        .is_none());
    drop(owner);
    let mut owner = Client::login(&ann_voice, "Ann", &ann_card).await;

    // INV-4: removed from the group, someone loses their registration and
    // rights, and a newcomer of the same name gets neither.
    set_admin(&mut ann, &bob_id, true).await;
    ann.send(Command::Remove { person: bob_id }).await;
    ann.members(1).await;
    bob.until("removal", |e| matches!(e, Event::Removed {}).then_some(()))
        .await;
    bob.stop().await;
    let link = ann.invite().await;
    let mut other = start(root.join("other"), &server);
    let other_voice = let_in(&mut ann, &mut other, link).await;
    let mut newcomer = Client::login(&other_voice, "Bob", &Card::new()).await;
    assert_eq!(newcomer.name, "Bob");
    assert!(!newcomer.create("Mine now", false).await);
    owner.still_there().await;

    for node in [ann, other] {
        node.stop().await;
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread")]
async fn hst11_the_voice_rooms_go_with_the_host() {
    let Some(server) = std::env::var_os("MUMBLE_SERVER").map(PathBuf::from) else {
        eprintln!("skipped: MUMBLE_SERVER is not set");
        return;
    };
    let root = root_of("rooms");
    let mut ann = start(root.join("ann"), &server);
    let (_, ann_voice) = create_group(&mut ann).await;
    let link = ann.invite().await;
    let mut bob = start(root.join("bob"), &server);
    let_in(&mut ann, &mut bob, link).await;

    let (ann_card, bob_card) = (Card::new(), Card::new());
    let mut owner = Client::login(&ann_voice, "Ann", &ann_card).await;
    assert!(owner.create("Lounge", false).await);
    drop(owner);

    // Ann's PC stops, and Bob's takes over with the same rooms and rules.
    ann.stop().await;
    bob.until("to host", |e| match e {
        Event::Group { hosting: true, .. } => Some(()),
        _ => None,
    })
    .await;
    let bob_voice = bob.voice().await;
    let mut friend = Client::login(&bob_voice, "Bob", &bob_card).await;
    assert!(
        friend.channels.iter().any(|c| c == "Lounge"),
        "{:?}",
        friend.channels
    );
    assert!(!friend.create("Bobs corner", false).await);
    // The creator is still the creator there (VOI-9, VOI-10).
    let mut ann = start(root.join("ann"), &server);
    ann.send(Command::Open {
        group: ann_group(&root),
    })
    .await;
    let ann_voice = ann.voice().await;
    let mut owner = Client::login(&ann_voice, "Ann", &ann_card).await;
    assert!(owner.create("Attic", false).await);

    drop((owner, friend));
    for node in [ann, bob] {
        node.stop().await;
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// The one group Ann has.
fn ann_group(root: &std::path::Path) -> String {
    std::fs::read_dir(root.join("ann").join("groups"))
        .unwrap()
        .flatten()
        .next()
        .unwrap()
        .file_name()
        .into_string()
        .unwrap()
}
