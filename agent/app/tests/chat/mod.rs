//! Permanent chat between whole agents: channels, direct messages, pictures,
//! being away, and the host being off.

use std::path::PathBuf;

use mumo_agent::control::{ChatSettings, Command, Event};
use mumo_agent::talk::{Conversation, MessageView};

use super::{let_in, start, Node};

const GENERAL: &str = "c:67656e6572616c000000000000000000";

impl Node {
    /// The conversations, once `wanted` accepts them. Marking "general" read
    /// is how to ask for them.
    async fn conversations(
        &mut self,
        what: &str,
        wanted: impl Fn(&[Conversation], &ChatSettings) -> bool,
    ) -> Vec<Conversation> {
        for _ in 0..300 {
            self.send(Command::MarkRead {
                conversation: GENERAL.to_owned(),
            })
            .await;
            let (list, settings) = self
                .until(what, |e| match e {
                    Event::Conversations {
                        conversations,
                        settings,
                    } => Some((conversations, settings)),
                    _ => None,
                })
                .await;
            if wanted(&list, &settings) {
                return list;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for {what}");
    }

    async fn message(
        &mut self,
        what: &str,
        mut wanted: impl FnMut(&MessageView) -> bool,
    ) -> MessageView {
        self.until(what, |e| match e {
            Event::Message { message, .. } if wanted(&message) => Some(message),
            _ => None,
        })
        .await
    }

    async fn said(&mut self, text: &str) -> MessageView {
        self.message(text, |m| m.text == text).await
    }

    async fn history(&mut self, conversation: &str) -> Vec<MessageView> {
        self.send(Command::Messages {
            conversation: conversation.to_owned(),
            before: None,
        })
        .await;
        let wanted = conversation.to_owned();
        self.until("history", |e| match e {
            Event::Messages {
                conversation,
                messages,
                ..
            } if conversation == wanted => Some(messages),
            _ => None,
        })
        .await
    }

    async fn say(&self, conversation: &str, text: &str) {
        self.send(Command::Say {
            conversation: conversation.to_owned(),
            text: text.to_owned(),
            reply_to: None,
        })
        .await;
    }
}

fn named(list: &[Conversation], name: &str) -> Option<String> {
    list.iter()
        .find(|c| c.name == name)
        .map(|c| c.conversation.clone())
}

fn texts(messages: &[MessageView]) -> Vec<&str> {
    messages.iter().map(|m| m.text.as_str()).collect()
}

fn a_picture(path: &std::path::Path) {
    image::RgbaImage::from_pixel(32, 16, image::Rgba([10, 200, 90, 255]))
        .save(path)
        .unwrap();
}

fn contains(data: &[u8], wanted: &[u8]) -> bool {
    data.windows(wanted.len()).any(|w| w == wanted)
}

/// Whether any file under `dir` holds these bytes.
fn on_disk(dir: &std::path::Path, wanted: &[u8]) -> bool {
    std::fs::read_dir(dir).unwrap().flatten().any(|entry| {
        let path = entry.path();
        if path.is_dir() {
            on_disk(&path, wanted)
        } else {
            std::fs::read(path).is_ok_and(|data| contains(&data, wanted))
        }
    })
}

/// How many places in the memory of the voice servers run from under `root`
/// hold these bytes.
#[cfg(target_os = "linux")]
fn in_server_memory(root: &std::path::Path, wanted: &[u8]) -> usize {
    use std::io::{Read, Seek, SeekFrom};
    let root = root.to_string_lossy();
    let mut servers = 0;
    let mut found = 0;
    for process in std::fs::read_dir("/proc").unwrap().flatten() {
        let dir = process.path();
        let command = std::fs::read(dir.join("cmdline")).unwrap_or_default();
        if !contains(&command, root.as_bytes()) || !contains(&command, b"server.ini") {
            continue;
        }
        servers += 1;
        let maps = std::fs::read_to_string(dir.join("maps")).unwrap();
        let mut memory = std::fs::File::open(dir.join("mem")).unwrap();
        for line in maps.lines() {
            let mut parts = line.split_whitespace();
            let (Some(range), Some(access)) = (parts.next(), parts.next()) else {
                continue;
            };
            // Only what the server could have written.
            if !access.starts_with("rw") {
                continue;
            }
            let (start, end) = range.split_once('-').unwrap();
            let start = u64::from_str_radix(start, 16).unwrap();
            let end = u64::from_str_radix(end, 16).unwrap();
            let mut data = vec![0; usize::try_from(end - start).unwrap()];
            if memory.seek(SeekFrom::Start(start)).is_ok() && memory.read_exact(&mut data).is_ok() {
                found += data.windows(wanted.len()).filter(|w| *w == wanted).count();
            }
        }
    }
    assert!(servers > 0, "no voice server to look at");
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn cht_m2_chat_between_agents() {
    let Some(server) = std::env::var_os("MUMBLE_SERVER").map(PathBuf::from) else {
        eprintln!("skipped: MUMBLE_SERVER is not set");
        return;
    };
    let root = std::env::temp_dir().join(format!("mumo-chat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut ann = start(root.join("ann"), &server);
    let mut bob = start(root.join("bob"), &server);
    ann.send(Command::CreateGroup {
        group_name: "Raid night".into(),
        my_name: "Ann".into(),
    })
    .await;
    let (group, _) = ann.group("Raid night").await;
    let link = ann.invite().await;
    let_in(&mut ann, &mut bob, link).await;

    // CHT-2: both have "general" from the start.
    let general = GENERAL.to_owned();
    let list = bob
        .conversations("general", |c, _| named(c, "general").is_some())
        .await;
    assert_eq!(named(&list, "general"), Some(general.clone()));
    ann.say(&general, "raid at eight").await;
    let got = bob.said("raid at eight").await;
    assert_eq!(got.name, "Ann");
    bob.say(&general, "see you @Ann").await;
    let got = ann.said("see you @Ann").await;
    assert!(got.mentions_me);
    bob.message("sent", |m| m.text == "see you @Ann" && m.state == "sent")
        .await;

    // Reactions reach the other side.
    ann.send(Command::React {
        row: got.row,
        emoji: "👍".into(),
        on: true,
    })
    .await;
    bob.message("a reaction", |m| !m.reactions.is_empty()).await;

    // CHT-13: Bob is away. A direct message, a channel message and a picture
    // wait for him.
    let bob_dir = bob.stop().await;
    ann.send(Command::Open {
        group: group.clone(),
    })
    .await;
    let bob_person = ann
        .history(&general)
        .await
        .iter()
        .find(|m| m.name == "Bob")
        .unwrap()
        .from
        .clone();
    ann.send(Command::Direct { person: bob_person }).await;
    let direct = ann
        .until("a direct chat", |e| match e {
            Event::Opened { conversation } => Some(conversation),
            _ => None,
        })
        .await;
    ann.say(&direct, "just for you").await;
    ann.say(&general, "while you were out").await;
    let picture = root.join("picture.png");
    a_picture(&picture);
    ann.send(Command::SendPicture {
        conversation: direct.clone(),
        path: Some(picture.to_string_lossy().into_owned()),
        data: None,
        caption: "the map".into(),
        reply_to: None,
    })
    .await;
    ann.said("the map").await;

    let mut bob = start(bob_dir, &server);
    bob.send(Command::Open {
        group: group.clone(),
    })
    .await;
    bob.said("while you were out").await;
    let list = bob
        .conversations("a direct chat", |c, _| {
            c.iter().any(|c| c.kind == "direct" && c.unread == 2)
        })
        .await;
    let from_ann = named(&list, "Ann").unwrap();
    // The picture arrives, and can be shown.
    let id = loop {
        let found = bob
            .history(&from_ann)
            .await
            .into_iter()
            .find_map(|m| m.picture);
        match found {
            Some(picture) if picture.available => break picture.id,
            _ => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
        }
    };
    bob.send(Command::Picture { id: id.clone() }).await;
    let data = bob
        .until("the picture", |e| match e {
            Event::PictureData { id: got, data } if got == id => Some(data),
            _ => None,
        })
        .await;
    assert!(data.starts_with("iVBOR"));
    ann.message("delivered", |m| {
        m.text == "just for you" && m.state == "delivered"
    })
    .await;

    // D22: with the host off, what Bob says waits on his PC.
    let ann_dir = ann.stop().await;
    bob.until("offline", |e| {
        matches!(e, Event::Offline { .. }).then_some(())
    })
    .await;
    bob.say(&general, "are you there").await;
    let waiting = bob.said("are you there").await;
    assert_eq!(waiting.state, "queued");
    bob.say(&from_ann, "answer me later").await;
    // It is still there after Bob restarts too.
    let bob_dir = bob.stop().await;
    let mut bob = start(bob_dir, &server);
    bob.send(Command::Open {
        group: group.clone(),
    })
    .await;
    assert!(texts(&bob.history(&general).await).contains(&"are you there"));

    let mut ann = start(ann_dir, &server);
    ann.send(Command::Open {
        group: group.clone(),
    })
    .await;
    ann.said("are you there").await;
    ann.said("answer me later").await;
    bob.message("sent", |m| m.text == "are you there" && m.state == "sent")
        .await;
    bob.message("delivered", |m| {
        m.text == "answer me later" && m.state == "delivered"
    })
    .await;

    // CHT-15: everything once, on both.
    for (node, direct) in [(&mut ann, &direct), (&mut bob, &from_ann)] {
        assert_eq!(
            texts(&node.history(&general).await),
            [
                "raid at eight",
                "see you @Ann",
                "while you were out",
                "are you there"
            ]
        );
        assert_eq!(
            texts(&node.history(direct).await),
            ["just for you", "the map", "answer me later"]
        );
    }

    // SEC-7 and SEC-8: what was said is neither readable on either disk nor in
    // the voice server's memory. Each search is first shown to find something.
    assert!(on_disk(&root, b"Raid night"));
    for said in ["raid at eight", "just for you", "are you there"] {
        assert!(!on_disk(&root, said.as_bytes()), "readable on disk");
    }
    #[cfg(target_os = "linux")]
    {
        // The server keeps names as UTF-16, so a text it had handled could
        // be in either form.
        let wide =
            |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        assert!(
            in_server_memory(&root, &wide("Raid night")) + in_server_memory(&root, &wide("Ann"))
                > 0
        );
        for said in ["raid at eight", "just for you", "are you there"] {
            for form in [said.as_bytes().to_vec(), wide(said)] {
                assert_eq!(
                    in_server_memory(&root, &form),
                    0,
                    "the voice server saw a message"
                );
            }
        }
    }

    // CHT-16: channels, and who may make them.
    ann.send(Command::CreateChannel {
        name: "strategy".into(),
    })
    .await;
    let list = bob
        .conversations("the channel", |c, s| {
            named(c, "strategy").is_some() && !s.may_make_channels
        })
        .await;
    let strategy = named(&list, "strategy").unwrap();
    bob.send(Command::CreateChannel {
        name: "mine".into(),
    })
    .await;
    bob.until("a refusal", |e| {
        matches!(e, Event::Error { .. }).then_some(())
    })
    .await;
    ann.send(Command::ChannelMakers {
        everyone: true,
        people: Vec::new(),
    })
    .await;
    bob.conversations("permission", |_, s| s.may_make_channels)
        .await;
    bob.send(Command::CreateChannel {
        name: "loot".into(),
    })
    .await;
    ann.conversations("Bob's channel", |c, _| named(c, "loot").is_some())
        .await;
    ann.say(&strategy, "plan").await;
    bob.said("plan").await;

    // CHT-17: an admin deletes another's message in a channel.
    let target = ann.history(&general).await[1].row;
    ann.send(Command::Delete { row: target }).await;
    bob.message("deleted", |m| m.deleted && m.name == "Bob")
        .await;

    // CHT-12: Ann's picture reaches Bob.
    ann.send(Command::Avatar {
        path: Some(picture.to_string_lossy().into_owned()),
        this_group: false,
    })
    .await;
    ann.until("my avatar", |e| match e {
        Event::MyAvatar { data, .. } if !data.is_empty() => Some(()),
        _ => None,
    })
    .await;
    let id = bob
        .until("Ann's avatar", |e| match e {
            Event::Avatars { people } => people.first().map(|p| p.picture.id.clone()),
            _ => None,
        })
        .await;
    bob.until("the avatar's bytes", |e| match e {
        Event::PictureReady { id: got } if got == id => Some(()),
        _ => None,
    })
    .await;

    ann.stop().await;
    bob.stop().await;
    let _ = std::fs::remove_dir_all(&root);
}

/// Join as `name` and wait to be let in.
async fn join(ann: &mut Node, newcomer: &mut Node, name: &str) {
    let link = ann.invite().await;
    newcomer
        .send(Command::Join {
            link,
            my_name: name.to_owned(),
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
    newcomer.voice().await;
}

/// The M2 exit test: a member who was away gets a direct message although its
/// sender has gone offline since.
#[tokio::test(flavor = "multi_thread")]
async fn cht13_a_message_outlasts_its_senders_connection() {
    let Some(server) = std::env::var_os("MUMBLE_SERVER").map(PathBuf::from) else {
        eprintln!("skipped: MUMBLE_SERVER is not set");
        return;
    };
    let root = std::env::temp_dir().join(format!("mumo-exit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut ann = start(root.join("ann"), &server);
    ann.send(Command::CreateGroup {
        group_name: "Raid night".into(),
        my_name: "Ann".into(),
    })
    .await;
    let (group, _) = ann.group("Raid night").await;
    let mut carl = start(root.join("carl"), &server);
    join(&mut ann, &mut carl, "Carl").await;
    let carl_dir = carl.stop().await;

    let mut bob = start(root.join("bob"), &server);
    join(&mut ann, &mut bob, "Bob").await;
    ann.send(Command::Open {
        group: group.clone(),
    })
    .await;
    let carl_person = ann
        .members(3)
        .await
        .into_iter()
        .find_map(|(name, person)| (name == "Carl").then_some(person))
        .unwrap();
    bob.send(Command::Direct {
        person: carl_person,
    })
    .await;
    let direct = bob
        .until("a direct chat", |e| match e {
            Event::Opened { conversation } => Some(conversation),
            _ => None,
        })
        .await;
    bob.say(&direct, "see you tomorrow").await;
    // The host has it once Bob is told it was sent.
    bob.message("sent", |m| m.state == "sent").await;
    bob.stop().await;

    let mut carl = start(carl_dir, &server);
    carl.send(Command::Open {
        group: group.clone(),
    })
    .await;
    let got = carl.said("see you tomorrow").await;
    assert_eq!(got.name, "Bob");
    let history = carl.history(&got.conversation).await;
    assert_eq!(texts(&history), ["see you tomorrow"]);

    ann.stop().await;
    carl.stop().await;
    let _ = std::fs::remove_dir_all(&root);
}
