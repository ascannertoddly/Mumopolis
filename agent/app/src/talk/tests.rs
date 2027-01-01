//! Whole groups of chat databases passing questions and answers, without a
//! network, in any order and with connections that drop.

use mumo_core::history::{self, Content, PictureKind, Post, MAX_BLOB};
use mumo_core::identity::Identity;
use mumo_core::membership::{Action, Log, GENERAL, META};
use proptest::prelude::*;

use mumo_core::wire::{Answer, Ask, CHUNK};

use super::*;

struct Pc {
    me: Identity,
    db: Db,
    sync: Sync,
}

struct Group {
    log: Log,
    /// The first is the creator, and hosts unless the host moves.
    pcs: Vec<Pc>,
    now: u64,
    host: usize,
}

const HOST: usize = 0;
const GENERAL_CONV: Conv = Conv::Channel(GENERAL);

impl Group {
    fn new(people: usize) -> Self {
        let pcs: Vec<Pc> = (0..people)
            .map(|_| Pc {
                me: Identity::generate(),
                db: Db::in_memory().unwrap(),
                sync: Sync::new(),
            })
            .collect();
        let (mut log, _) = Log::create(&pcs[0].me, "g", "P0").unwrap();
        for (n, pc) in pcs.iter().enumerate().skip(1) {
            log.admit(&pcs[0].me, &format!("P{n}"), pc.me.device_cert())
                .unwrap();
        }
        Self {
            log,
            pcs,
            now: 1_000_000_000_000,
            host: HOST,
        }
    }

    fn talk(&self, n: usize) -> Talk<'_> {
        Talk {
            db: &self.pcs[n].db,
            log: &self.log,
            me: &self.pcs[n].me,
            hosting: n == self.host,
            now: self.now,
        }
    }

    fn id(&self, n: usize) -> PersonId {
        self.pcs[n].me.person_id()
    }

    /// Queue, and seal if this PC may.
    fn post(&mut self, n: usize, conv: Conv, post: Post, picture: Option<Vec<u8>>) {
        self.now += 1;
        let talk = self.talk(n);
        talk.queue(conv, post, picture).unwrap();
        if n == self.host || self.pcs[n].sync.ready() {
            talk.flush().unwrap();
        }
        if n == self.host {
            self.poke_all();
        }
    }

    fn say(&mut self, n: usize, conv: Conv, text: &str) {
        self.post(n, conv, Post::text(text), None);
    }

    fn poke_all(&mut self) {
        for (n, pc) in self.pcs.iter_mut().enumerate() {
            if n != self.host {
                pc.sync.poke();
            }
        }
    }

    /// HST-7: another PC takes over, and everyone connects anew.
    fn hand_to(&mut self, n: usize) {
        self.host = n;
        for pc in &mut self.pcs {
            pc.sync = Sync::new();
        }
        self.talk(n).flush().unwrap();
    }

    /// The connection drops and comes back.
    fn reconnect(&mut self, n: usize) {
        self.pcs[n].sync = Sync::new();
    }

    /// One question and its answer. `lose` drops the connection before the
    /// answer arrives. False when there was nothing to ask.
    fn step(&mut self, n: usize, lose: bool) -> bool {
        let mut sync = std::mem::take(&mut self.pcs[n].sync);
        let Some(ask) = self.talk(n).next_ask(&mut sync).unwrap() else {
            self.pcs[n].sync = sync;
            return false;
        };
        let (person, device) = (self.id(n), self.pcs[n].me.device_id());
        self.now += 1;
        let (answer, _, news) = self.talk(self.host).serve(person, device, ask).unwrap();
        if lose {
            sync = Sync::new();
        } else {
            let ready = sync.ready();
            self.talk(n).answered(&mut sync, answer).unwrap();
            if !ready && sync.ready() {
                self.talk(n).flush().unwrap();
            }
        }
        self.pcs[n].sync = sync;
        if news {
            self.poke_all();
        }
        true
    }

    /// Run until everyone listed has nothing more to say.
    fn settle(&mut self, who: &[usize]) {
        for _ in 0..2000 {
            let mut busy = false;
            for &n in who {
                busy |= self.step(n, false);
            }
            if !busy {
                return;
            }
        }
        panic!("sync never finished");
    }

    fn texts(&self, n: usize, conv: Conv) -> Vec<String> {
        let (messages, _) = self.talk(n).messages(conv, None, 200).unwrap();
        messages
            .into_iter()
            .map(|m| {
                if m.deleted {
                    "(deleted)".into()
                } else {
                    m.text
                }
            })
            .collect()
    }

    fn state_of(&self, n: usize, conv: Conv) -> Vec<&'static str> {
        let (messages, _) = self.talk(n).messages(conv, None, 200).unwrap();
        messages.into_iter().map(|m| m.state).collect()
    }
}

#[test]
fn cht4_a_member_who_was_away_catches_up() {
    let mut g = Group::new(3);
    g.settle(&[1]);
    g.say(HOST, GENERAL_CONV, "one");
    g.say(1, GENERAL_CONV, "two");
    g.settle(&[1]);
    g.say(HOST, GENERAL_CONV, "three");
    // P2 has never connected.
    g.settle(&[2]);
    g.settle(&[1]);
    for n in 0..3 {
        assert_eq!(g.texts(n, GENERAL_CONV), ["one", "two", "three"], "P{n}");
    }
}

#[test]
fn d22_what_is_said_while_the_host_is_away_is_sent_later() {
    let mut g = Group::new(2);
    g.say(1, GENERAL_CONV, "are you there");
    assert_eq!(g.state_of(1, GENERAL_CONV), ["queued"]);
    assert!(g.texts(HOST, GENERAL_CONV).is_empty());
    g.settle(&[1]);
    assert_eq!(g.texts(HOST, GENERAL_CONV), ["are you there"]);
    assert_eq!(g.state_of(1, GENERAL_CONV), ["sent"]);
}

#[test]
fn cht13_a_direct_message_waits_for_its_recipient_however_long() {
    let mut g = Group::new(3);
    let to_two = Conv::Direct(g.id(2));
    g.talk(1).open_direct(g.id(2)).unwrap();
    g.settle(&[1]);
    g.say(1, to_two, "see you in a year");
    g.settle(&[1]);
    assert_eq!(g.state_of(1, to_two), ["sent"]);
    // The host cannot read it, and keeps it through its own expiry.
    assert!(g
        .talk(HOST)
        .conversations()
        .unwrap()
        .iter()
        .all(|c| c.kind != "direct"));
    g.now += 800 * DAY_MS;
    g.talk(HOST).expire(1).unwrap();
    g.talk(1).expire(365).unwrap();
    assert_eq!(g.texts(1, to_two), ["see you in a year"]);
    // The sender has gone; the recipient still gets it.
    g.settle(&[2]);
    let from_one = Conv::Direct(g.id(1));
    assert_eq!(g.texts(2, from_one), ["see you in a year"]);
    assert_eq!(g.talk(HOST).held_bytes().unwrap(), 0);
    g.reconnect(1);
    g.settle(&[1]);
    assert_eq!(g.state_of(1, to_two), ["delivered"]);
}

#[test]
fn cht6_a_private_chat_stays_among_its_members() {
    let mut g = Group::new(4);
    g.settle(&[1, 2, 3]);
    let chat = g.talk(1).start_chat("Plans", &[g.id(0), g.id(2)]).unwrap();
    g.say(1, chat, "secret");
    g.settle(&[1, 2, 3]);
    assert_eq!(g.texts(0, chat), ["secret"]);
    assert_eq!(g.texts(2, chat), ["secret"]);
    assert!(g
        .talk(3)
        .conversations()
        .unwrap()
        .iter()
        .all(|c| c.name != "Plans"));
    g.say(2, chat, "ok");
    g.settle(&[1, 2, 3]);
    assert_eq!(g.texts(1, chat), ["secret", "ok"]);
    g.settle(&[1, 2]);
    assert_eq!(g.state_of(1, chat), ["delivered", ""]);
}

#[test]
fn cht14_a_full_host_takes_no_more_and_nothing_is_lost() {
    let mut g = Group::new(3);
    g.settle(&[1]);
    g.talk(HOST).set_held_limit(0).unwrap();
    let to_two = Conv::Direct(g.id(2));
    g.talk(1).open_direct(g.id(2)).unwrap();
    g.say(1, to_two, "no room");
    g.say(HOST, Conv::Direct(g.id(2)), "mine neither");
    g.settle(&[1]);
    assert_eq!(g.state_of(1, to_two), ["host_full"]);
    assert_eq!(g.state_of(HOST, to_two), ["host_full"]);
    assert_eq!(g.talk(HOST).held_bytes().unwrap(), 0);
    // With room again both go by themselves.
    g.talk(HOST).set_held_limit(1).unwrap();
    g.talk(HOST).flush().unwrap();
    g.poke_all();
    g.settle(&[1, 2]);
    g.settle(&[1]);
    assert_eq!(g.texts(2, Conv::Direct(g.id(1))), ["no room"]);
    assert_eq!(g.texts(2, Conv::Direct(g.id(0))), ["mine neither"]);
    assert_eq!(g.state_of(1, to_two), ["delivered"]);
    assert_eq!(g.state_of(HOST, to_two), ["delivered"]);
}

fn png() -> Vec<u8> {
    mumo_core::crypto::random::<32>()
        .into_iter()
        .cycle()
        .take(700_000)
        .collect()
}

fn picture_post(plain: &[u8]) -> (Post, Vec<u8>) {
    let (blob, data) = history::seal_picture(plain, PictureKind::Png, 2, 2).unwrap();
    let post = Post {
        reply_to: None,
        mentions: Vec::new(),
        content: Content::Picture {
            picture: blob,
            caption: "look".into(),
        },
    };
    (post, data)
}

#[test]
fn cht8_pictures_arrive_whole_in_channels_and_in_direct_messages() {
    let mut g = Group::new(3);
    g.settle(&[1, 2]);
    for conv in [GENERAL_CONV, Conv::Direct(g.id(2))] {
        if conv != GENERAL_CONV {
            g.talk(1).open_direct(g.id(2)).unwrap();
        }
        let plain = png();
        let (post, data) = picture_post(&plain);
        g.post(1, conv, post, Some(data));
        g.settle(&[1]);
        g.settle(&[2]);
        g.settle(&[1]);
        let at_two = if conv == GENERAL_CONV {
            conv
        } else {
            Conv::Direct(g.id(1))
        };
        let (messages, _) = g.talk(2).messages(at_two, None, 10).unwrap();
        let shown = messages[0].picture.as_ref().unwrap();
        assert!(shown.available);
        let mut id = [0; 32];
        hex::decode_to_slice(&shown.id, &mut id).unwrap();
        let blob = g.talk(2).find_picture(&id).unwrap().unwrap();
        assert_eq!(g.talk(2).picture(&blob).unwrap().unwrap(), plain);
    }
    // Delivered private pictures no longer count against the host.
    assert_eq!(g.talk(HOST).held_bytes().unwrap(), 0);
}

#[test]
fn cht17_edits_and_deletions_apply_in_any_order_and_only_by_those_allowed() {
    let mut g = Group::new(3);
    g.settle(&[1, 2]);
    g.say(1, GENERAL_CONV, "tpyo");
    g.say(1, GENERAL_CONV, "oops");
    g.settle(&[1, 2]);
    let ids: Vec<MessageId> = {
        let (messages, _) = g.talk(1).messages(GENERAL_CONV, None, 10).unwrap();
        messages
            .iter()
            .map(|m| hex::decode(&m.id).unwrap().try_into().unwrap())
            .collect()
    };
    let edit = |target, text: &str| Post {
        reply_to: None,
        mentions: Vec::new(),
        content: Content::Edit {
            target,
            text: text.into(),
        },
    };
    let delete = |target| deletion(target);
    // Another member may neither edit nor delete it.
    g.post(2, GENERAL_CONV, edit(ids[0], "hijack"), None);
    g.post(2, GENERAL_CONV, delete(ids[1]), None);
    g.settle(&[2, 1]);
    assert_eq!(g.texts(1, GENERAL_CONV), ["tpyo", "oops"]);
    g.post(1, GENERAL_CONV, edit(ids[0], "typo"), None);
    // An admin may delete.
    g.post(HOST, GENERAL_CONV, delete(ids[1]), None);
    g.settle(&[1, 2]);
    for n in 0..3 {
        assert_eq!(g.texts(n, GENERAL_CONV), ["typo", "(deleted)"], "P{n}");
    }
    // A newcomer gets the deletion with the history, never the words.
    let newcomer = Pc {
        me: Identity::generate(),
        db: Db::in_memory().unwrap(),
        sync: Sync::new(),
    };
    g.log
        .admit(&g.pcs[0].me, "P3", newcomer.me.device_cert())
        .unwrap();
    g.pcs.push(newcomer);
    g.settle(&[3]);
    let seen = g.texts(3, GENERAL_CONV);
    assert!(!seen.contains(&"oops".to_owned()), "{seen:?}");
    assert!(seen.contains(&"typo".to_owned()), "{seen:?}");
}

#[test]
fn cht10_history_expires_but_not_what_is_still_waiting() {
    let mut g = Group::new(2);
    g.settle(&[1]);
    g.say(HOST, GENERAL_CONV, "old");
    g.settle(&[1]);
    g.now += 366 * DAY_MS;
    g.say(HOST, GENERAL_CONV, "new");
    g.settle(&[1]);
    g.talk(HOST).expire(365).unwrap();
    g.talk(1).expire(365).unwrap();
    assert_eq!(g.texts(1, GENERAL_CONV), ["new"]);
    // What has expired is not fetched again.
    g.reconnect(1);
    g.settle(&[1]);
    assert_eq!(g.texts(1, GENERAL_CONV), ["new"]);
    // An admin can change the limit, or keep everything.
    let keep = Action::SetHistory {
        days: 0,
        share_with_new: true,
    };
    g.log.append(&g.pcs[0].me, keep).unwrap();
    g.now += 1000 * DAY_MS;
    g.talk(1).expire(0).unwrap();
    assert_eq!(g.texts(1, GENERAL_CONV), ["new"]);
}

#[test]
fn inv4_nothing_waits_for_someone_who_was_removed() {
    let mut g = Group::new(3);
    g.settle(&[1]);
    g.talk(1).open_direct(g.id(2)).unwrap();
    g.say(1, Conv::Direct(g.id(2)), "too late");
    g.settle(&[1]);
    assert!(g.talk(HOST).held_bytes().unwrap() > 0);
    g.log.remove(&g.pcs[0].me, g.id(2)).unwrap();
    g.talk(HOST).members_changed().unwrap();
    g.talk(1).members_changed().unwrap();
    assert_eq!(g.talk(HOST).held_bytes().unwrap(), 0);
    assert_eq!(g.state_of(1, Conv::Direct(g.id(2))), ["failed"]);
}

#[test]
fn cht12_pictures_of_people_and_stickers_reach_everyone() {
    let mut g = Group::new(3);
    g.settle(&[1, 2]);
    let news = |content| Post {
        reply_to: None,
        mentions: Vec::new(),
        content,
    };
    let (face, data) = history::seal_picture(b"face", PictureKind::Png, 1, 1).unwrap();
    g.post(
        1,
        Conv::Channel(META),
        news(Content::Avatar(Some(face.clone()))),
        Some(data),
    );
    let (art, data) = history::seal_picture(b"art", PictureKind::Gif, 1, 1).unwrap();
    g.post(
        1,
        Conv::Channel(META),
        news(Content::StickerAdd {
            name: "wave".into(),
            picture: art,
        }),
        Some(data),
    );
    g.settle(&[1]);
    g.settle(&[2]);
    assert_eq!(g.talk(2).avatars().unwrap().len(), 1);
    assert_eq!(g.talk(2).picture(&face).unwrap().unwrap(), b"face");
    let stickers = g.talk(2).stickers().unwrap();
    assert_eq!((stickers.len(), stickers[0].name.as_str()), (1, "wave"));
    assert!(stickers[0].picture.available && !stickers[0].can_remove);
    g.log
        .append(&g.pcs[0].me, Action::SetStickers { custom: false })
        .unwrap();
    assert!(g.talk(2).stickers().unwrap().is_empty());
}

#[test]
fn cht11_the_database_needs_its_key() {
    let dir = std::env::temp_dir().join(format!("mumo-db-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("chat.db");
    let key = mumo_core::crypto::random();
    {
        let db = Db::open(&path, &key).unwrap();
        db.0.execute(
            "INSERT INTO chat(grp, conv, name, members) VALUES (x'00', x'00', 'a secret name', x'00')",
            [],
        )
        .unwrap();
    }
    for file in std::fs::read_dir(&dir).unwrap() {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        assert!(!bytes.windows(13).any(|w| w == b"a secret name"));
        assert!(!bytes.starts_with(b"SQLite format"));
    }
    assert!(Db::open(&path, &mumo_core::crypto::random()).is_err());
    assert!(Db::open(&path, &key).is_ok());
    std::fs::remove_dir_all(&dir).unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    /// CHT-15: whatever is lost, and in whatever order PCs get their turn,
    /// everyone ends with every message exactly once.
    #[test]
    fn cht15_everyone_gets_every_message_exactly_once(
        script in proptest::collection::vec((0..3usize, 0..6u8), 1..60),
    ) {
        let mut g = Group::new(3);
        for n in 1..3 {
            g.settle(&[n]);
            g.talk(n).open_direct(g.id(3 - n)).unwrap();
        }
        let mut general = Vec::new();
        let mut direct = Vec::new();
        for (step, (n, what)) in script.into_iter().enumerate() {
            match what {
                0 => {
                    g.say(n, GENERAL_CONV, &format!("g{step}"));
                    general.push(format!("g{step}"));
                }
                1 if n > 0 => {
                    g.say(n, Conv::Direct(g.id(3 - n)), &format!("d{step}"));
                    direct.push(format!("d{step}"));
                }
                2 if n > 0 => g.reconnect(n),
                3 if n > 0 => {
                    g.step(n, true);
                }
                _ if n > 0 => {
                    g.step(n, false);
                }
                _ => {}
            }
        }
        for n in [1, 2] {
            g.reconnect(n);
        }
        g.settle(&[1, 2]);
        g.settle(&[1, 2]);
        general.sort();
        direct.sort();
        for n in 0..3 {
            let mut got = g.texts(n, GENERAL_CONV);
            got.sort();
            prop_assert_eq!(&got, &general, "general at P{}", n);
        }
        for n in 1..3 {
            let mut got = g.texts(n, Conv::Direct(g.id(3 - n)));
            got.sort();
            prop_assert_eq!(&got, &direct, "direct at P{}", n);
            prop_assert!(g
                .state_of(n, Conv::Direct(g.id(3 - n)))
                .iter()
                .all(|s| *s == "delivered" || s.is_empty()));
        }
        prop_assert_eq!(g.talk(HOST).held_bytes().unwrap(), 0);
    }
}

#[test]
fn cht14_an_upload_waits_for_its_message_but_not_for_ever() {
    let mut g = Group::new(2);
    g.settle(&[1]);
    let (post, data) = picture_post(&png());
    let id = post.content.picture().unwrap().id;
    // The picture reaches the host and its message never does.
    let (person, device) = (g.id(1), g.pcs[1].me.device_id());
    let total = u32::try_from(data.len()).unwrap();
    let mut offset = 0;
    for chunk in data.chunks(CHUNK) {
        let ask = Ask::BlobPut {
            id,
            offset,
            total,
            waiting: false,
            data: chunk.to_vec(),
        };
        g.talk(HOST).serve(person, device, ask).unwrap();
        offset += u32::try_from(chunk.len()).unwrap();
    }
    g.talk(HOST).expire(0).unwrap();
    assert!(g.talk(HOST).has_blob(&id).unwrap());
    g.now += 2 * 60 * 60 * 1000;
    g.talk(HOST).expire(0).unwrap();
    assert!(!g.talk(HOST).has_blob(&id).unwrap());
}

#[test]
fn cht14_uploads_without_messages_are_limited() {
    let mut g = Group::new(2);
    g.settle(&[1]);
    let (person, device) = (g.id(1), g.pcs[1].me.device_id());
    // Many pictures begun and never finished.
    let full = (0..600_u32).find(|n| {
        let mut id = [0; 32];
        id[..4].copy_from_slice(&n.to_le_bytes());
        let ask = Ask::BlobPut {
            id,
            offset: 0,
            total: u32::try_from(MAX_BLOB).unwrap(),
            waiting: false,
            data: vec![0; CHUNK],
        };
        let (answer, _, _) = g.talk(HOST).serve(person, device, ask).unwrap();
        matches!(answer, Answer::BlobStored { full: true, .. })
    });
    assert_eq!(full, Some(400));
}

fn sorted(mut texts: Vec<String>) -> Vec<String> {
    texts.sort();
    texts
}

#[test]
fn cht20_channels_stay_the_same_however_the_host_moves() {
    let mut g = Group::new(3);
    g.settle(&[1]);
    g.say(1, GENERAL_CONV, "a");
    g.say(HOST, GENERAL_CONV, "b");
    g.settle(&[1]);
    // The first host goes. P1 hosts, and P2, who has never seen "a" or "b",
    // gets both from it.
    g.hand_to(1);
    g.settle(&[2]);
    assert_eq!(sorted(g.texts(2, GENERAL_CONV)), ["a", "b"]);
    g.say(1, GENERAL_CONV, "c");
    g.say(2, GENERAL_CONV, "d");
    g.settle(&[2]);
    // P2 hosts; P0 comes back and gets what it missed.
    g.hand_to(2);
    g.settle(&[0]);
    assert_eq!(sorted(g.texts(0, GENERAL_CONV)), ["a", "b", "c", "d"]);
}

#[test]
fn cht20_a_host_that_was_away_is_brought_up_to_date() {
    let mut g = Group::new(3);
    g.settle(&[1, 2]);
    g.say(1, GENERAL_CONV, "while P2 sleeps");
    g.say(HOST, GENERAL_CONV, "me too");
    g.settle(&[1]);
    // The one who missed everything becomes host: the others give it all,
    // their own and each other's.
    g.hand_to(2);
    g.settle(&[1]);
    assert_eq!(
        sorted(g.texts(2, GENERAL_CONV)),
        ["me too", "while P2 sleeps"]
    );
    g.settle(&[0]);
    assert_eq!(
        sorted(g.texts(0, GENERAL_CONV)),
        ["me too", "while P2 sleeps"]
    );
}

#[test]
fn cht13_any_member_who_was_online_can_deliver() {
    let mut g = Group::new(4);
    let to_two = Conv::Direct(g.id(2));
    let from_one = Conv::Direct(g.id(1));
    g.talk(1).open_direct(g.id(2)).unwrap();
    g.settle(&[1]);
    let plain = png();
    let (post, data) = picture_post(&plain);
    g.say(1, to_two, "carry this");
    g.post(1, to_two, post, Some(data));
    g.settle(&[1]);
    // P3 was only passing by: it takes copies it cannot open.
    g.settle(&[3]);
    assert!(g.talk(3).held_bytes().unwrap() > 0);
    assert!(g
        .talk(3)
        .conversations()
        .unwrap()
        .iter()
        .all(|c| c.kind != "direct"));
    // The host and the sender are gone; P3 hosts and P2 turns up.
    g.hand_to(3);
    g.settle(&[2]);
    assert_eq!(g.texts(2, from_one), ["carry this", "look"]);
    let (messages, _) = g.talk(2).messages(from_one, None, 10).unwrap();
    assert!(messages[1].picture.as_ref().unwrap().available);
    assert_eq!(g.talk(3).held_bytes().unwrap(), 0);
    // The sender hears of it, and the first host drops its copy.
    g.settle(&[1]);
    assert_eq!(g.state_of(1, to_two), ["delivered", "delivered"]);
    g.settle(&[0]);
    assert_eq!(g.talk(0).held_bytes().unwrap(), 0);
}

#[test]
fn cht13_a_delivered_message_is_dropped_by_those_who_were_away() {
    let mut g = Group::new(4);
    g.talk(1).open_direct(g.id(2)).unwrap();
    g.settle(&[1]);
    g.say(1, Conv::Direct(g.id(2)), "once");
    g.settle(&[1]);
    g.settle(&[3]);
    g.settle(&[2]);
    // P3 still has its copy, and becomes host of a PC that never saw the
    // receipt: nothing is delivered twice.
    assert!(g.talk(3).held_bytes().unwrap() > 0);
    g.hand_to(3);
    g.settle(&[2]);
    assert_eq!(g.texts(2, Conv::Direct(g.id(1))), ["once"]);
    assert_eq!(g.talk(3).held_bytes().unwrap(), 0);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    /// CHT-20 and CHT-15: however the host moves and whoever comes and goes,
    /// everyone ends with every message exactly once.
    #[test]
    fn cht20_everyone_converges_whoever_hosts(
        script in proptest::collection::vec((0..3usize, 0..7u8), 1..60),
    ) {
        let mut g = Group::new(3);
        for n in 1..3 {
            g.settle(&[n]);
        }
        for n in 0..3 {
            for other in 0..3 {
                if n != other {
                    g.talk(n).open_direct(g.id(other)).unwrap();
                }
            }
        }
        let mut general = Vec::new();
        let mut direct = Vec::new();
        for (step, (n, what)) in script.into_iter().enumerate() {
            let other = (n + 1) % 3;
            match what {
                0 => {
                    g.say(n, GENERAL_CONV, &format!("g{step}"));
                    general.push(format!("g{step}"));
                }
                1 => {
                    g.say(n, Conv::Direct(g.id(other)), &format!("d{step}"));
                    direct.push((n, format!("d{step}")));
                }
                2 => g.hand_to(n),
                3 if n != g.host => {
                    g.step(n, true);
                }
                _ if n != g.host => {
                    g.step(n, false);
                }
                _ => {}
            }
        }
        g.hand_to(0);
        for _ in 0..3 {
            g.settle(&[1, 2]);
        }
        general.sort();
        for n in 0..3 {
            prop_assert_eq!(&sorted(g.texts(n, GENERAL_CONV)), &general, "general at P{}", n);
            let from = (n + 2) % 3;
            let to = (n + 1) % 3;
            // What P{n} sent to the next, and what the one before sent to it.
            let mut sent: Vec<String> =
                direct.iter().filter(|d| d.0 == n).map(|d| d.1.clone()).collect();
            sent.sort();
            prop_assert_eq!(&sorted(g.texts(to, Conv::Direct(g.id(n)))), &sent, "to P{}", to);
            prop_assert!(g
                .state_of(n, Conv::Direct(g.id(to)))
                .iter()
                .all(|s| *s == "delivered" || s.is_empty()), "P{} from {}", n, from);
        }
    }
}
