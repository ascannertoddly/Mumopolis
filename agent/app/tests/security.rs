//! The M1 security gate (spec 08), from the point of view of someone who is
//! not in the group. Needs MUMBLE_SERVER, as `group.rs` does.

use std::path::{Path, PathBuf};
use std::time::Duration;

use mumo_agent::agent::{Agent, Options};
use mumo_agent::control::{Command, Event};
use mumo_agent::net;
use mumo_agent::store::{FilePermissions, Store};
use mumo_core::identity::Identity;
use mumo_core::invite::{self, Invite};
use mumo_core::wire::{self, JoinRequest, ToHost, ToMember};
use mumo_core::{crypto, wire::MAX_STRANGER_FRAME};
use tokio::sync::mpsc;
use tokio::time::timeout;

async fn next(events: &mut mpsc::UnboundedReceiver<Event>) -> Event {
    timeout(Duration::from_secs(30), events.recv())
        .await
        .expect("no event")
        .expect("the agent stopped")
}

fn host(dir: &Path, server: &Path) -> (mpsc::Sender<Command>, mpsc::UnboundedReceiver<Event>) {
    let store = Store::open(dir, Box::new(FilePermissions)).unwrap();
    let options = Options {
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
    let (events, received) = mpsc::unbounded_channel();
    let (commands, incoming) = mpsc::channel(16);
    let agent = Agent::new(store, options, events).unwrap();
    tokio::spawn(agent.run(incoming));
    (commands, received)
}

/// Connect as a stranger and return what the host says after `join`.
async fn knock(
    invite: &Invite,
    join: impl FnOnce(&quinn::Connection) -> Option<JoinRequest>,
) -> (quinn::Connection, Option<ToMember>) {
    let me = Identity::generate();
    let endpoint = net::endpoint(net::bind(0).unwrap(), &me, false).unwrap();
    let address = invite
        .addresses
        .iter()
        .find(|a| a.ip().is_loopback())
        .copied()
        .unwrap();
    let connection = endpoint
        .connect(net::dial_address(&endpoint, address), "mumopolis")
        .unwrap()
        .await
        .unwrap();
    let (mut send, mut recv) = connection.accept_bi().await.unwrap();
    read(&mut recv).await.expect("the host's greeting");
    let join = join(&connection);
    // Someone who says they are a member also shows the history they know.
    let member = join.is_none();
    let hello = ToHost::Hello {
        device: me.device_cert(),
        join,
    };
    send.write_all(&wire::frame(&hello)).await.unwrap();
    if member {
        let known = ToHost::Known(Vec::new());
        send.write_all(&wire::frame(&known)).await.unwrap();
    }
    let answer = read(&mut recv).await;
    (connection, answer)
}

async fn read(recv: &mut quinn::RecvStream) -> Option<ToMember> {
    let mut header = [0; 4];
    timeout(Duration::from_secs(10), recv.read_exact(&mut header))
        .await
        .ok()?
        .ok()?;
    let mut body = vec![0; wire::frame_len(header, MAX_STRANGER_FRAME).ok()?];
    recv.read_exact(&mut body).await.ok()?;
    crypto::decode(&body, MAX_STRANGER_FRAME).ok()
}

/// Whether a peer with no device key gets as far as the host's greeting.
async fn connects_without_a_key(invite: &Invite) -> bool {
    let me = Identity::generate();
    let endpoint = net::endpoint(net::bind(0).unwrap(), &me, false).unwrap();
    let address = invite
        .addresses
        .iter()
        .find(|a| a.ip().is_loopback())
        .copied()
        .unwrap();
    let Ok(connecting) = endpoint.connect_with(
        net::keyless_client(),
        net::dial_address(&endpoint, address),
        "mumopolis",
    ) else {
        return false;
    };
    let Ok(Ok(connection)) = timeout(Duration::from_secs(10), connecting).await else {
        return false;
    };
    let greeting = timeout(Duration::from_secs(10), connection.accept_bi()).await;
    matches!(greeting, Ok(Ok(_)))
}

/// SEC-1: a refused connection gets no way to the voice server.
async fn assert_shut_out(connection: quinn::Connection) {
    if let Ok((mut send, mut recv)) = connection.open_bi().await {
        // Whatever a Mumble client would send first.
        let _ = send.write_all(&[0x16, 0x03, 0x01, 0x00, 0x05]).await;
        let answer = timeout(Duration::from_secs(5), recv.read_to_end(1024)).await;
        assert!(
            !matches!(answer, Ok(Ok(ref bytes)) if !bytes.is_empty()),
            "a stranger reached the server"
        );
    }
    timeout(Duration::from_secs(10), connection.closed())
        .await
        .expect("the host kept a stranger connected");
}

#[tokio::test(flavor = "multi_thread")]
async fn sec1_to_sec5_strangers_get_nothing() {
    let Some(server) = std::env::var_os("MUMBLE_SERVER").map(PathBuf::from) else {
        eprintln!("skipped: MUMBLE_SERVER is not set");
        return;
    };
    let root = std::env::temp_dir().join(format!("mumo-sec-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (commands, mut events) = host(&root, &server);
    commands
        .send(Command::CreateGroup {
            group_name: "g".into(),
            my_name: "Ann".into(),
        })
        .await
        .unwrap();
    commands.send(Command::Invite {}).await.unwrap();
    let link = loop {
        if let Event::Invite { link, .. } = next(&mut events).await {
            break link;
        }
    };
    let invite = Invite::parse(&link).unwrap();

    // SEC-2: a peer that shows no key of its own is turned away.
    assert!(!connects_without_a_key(&invite).await);

    // No invite at all.
    let (connection, answer) = knock(&invite, |_| None).await;
    assert!(matches!(answer, Some(ToMember::Refused(_))));
    assert_shut_out(connection).await;

    // A guessed secret, and a real proof replayed from another connection.
    let wrong = [7; 16];
    let (connection, answer) = knock(&invite, |c| {
        Some(JoinRequest {
            invite: Invite::secret_id(&invite.secret),
            proof: invite::proof(&wrong, &net::binding(c).unwrap()),
            name: "Eve".into(),
        })
    })
    .await;
    assert!(matches!(answer, Some(ToMember::Refused(_))));
    assert_shut_out(connection).await;
    let (connection, answer) = knock(&invite, |_| {
        Some(JoinRequest {
            invite: Invite::secret_id(&invite.secret),
            proof: invite::proof(&invite.secret, &[0; 32]),
            name: "Eve".into(),
        })
    })
    .await;
    assert!(matches!(answer, Some(ToMember::Refused(_))));
    assert_shut_out(connection).await;

    // SEC-4: someone waiting for approval still cannot reach the server, and a
    // huge frame is never read.
    let (connection, answer) = knock(&invite, |c| {
        Some(JoinRequest {
            invite: Invite::secret_id(&invite.secret),
            proof: invite::proof(&invite.secret, &net::binding(c).unwrap()),
            name: "Waiting".into(),
        })
    })
    .await;
    // INV-3: the host shows that it knows the invite.
    assert!(matches!(
        answer,
        Some(ToMember::Waiting(proof)) if invite::check_host_proof(
            &invite.secret,
            &net::binding(&connection).unwrap(),
            &proof,
        )
    ));
    if let Ok((mut send, mut recv)) = connection.open_bi().await {
        let _ = send.write_all(&[0x16, 0x03, 0x01, 0x00, 0x05]).await;
        let silence = timeout(Duration::from_secs(3), recv.read_to_end(1024)).await;
        assert!(silence.is_err(), "someone not yet approved got an answer");
    }

    // SEC-3: an invite that has let someone in lets nobody else in.
    let device = loop {
        if let Event::Pending { people } = next(&mut events).await {
            if let Some(person) = people.first() {
                break person.device.clone();
            }
        }
    };
    commands.send(Command::Approve { device }).await.unwrap();
    loop {
        if matches!(next(&mut events).await, Event::Group { members, .. } if members.len() == 2) {
            break;
        }
    }
    let (connection, answer) = knock(&invite, |c| {
        Some(JoinRequest {
            invite: Invite::secret_id(&invite.secret),
            proof: invite::proof(&invite.secret, &net::binding(c).unwrap()),
            name: "Second".into(),
        })
    })
    .await;
    assert!(matches!(answer, Some(ToMember::Refused(_))));
    assert_shut_out(connection).await;

    // SEC-5: the key file is readable by this user only.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(root.join("identity.key"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0);
    }

    commands.send(Command::Quit {}).await.unwrap();
    let _ = std::fs::remove_dir_all(&root);
}
