use super::*;
use crate::membership::{Action, GENERAL};

struct Group {
    log: Log,
    ann: Identity,
    bob: Identity,
    cat: Identity,
}

fn group() -> Group {
    let [ann, bob, cat] = [(); 3].map(|()| Identity::generate());
    let (mut log, _) = Log::create(&ann, "g", "Ann").unwrap();
    log.admit(&ann, "Bob", bob.device_cert()).unwrap();
    log.admit(&ann, "Cat", cat.device_cert()).unwrap();
    Group { log, ann, bob, cat }
}

fn text(post: &Post) -> &str {
    match &post.content {
        Content::Text(t) => t,
        _ => panic!("not text"),
    }
}

#[test]
fn cht2_channel_messages_are_signed_and_only_members_read_them() {
    let g = group();
    let first = write_channel(
        &g.log,
        &g.ann,
        GENERAL,
        None,
        5,
        &Post::text("secret plans"),
    )
    .unwrap();
    assert!(!crypto::encode(&first).windows(6).any(|w| w == b"secret"));
    let (header, post) = first.read(&g.log, &g.bob).unwrap();
    assert_eq!((header.seq, text(&post)), (1, "secret plans"));
    let previous = Some((header.seq, first.id()));
    let second = write_channel(&g.log, &g.ann, GENERAL, previous, 6, &Post::text("more")).unwrap();
    let header = second.header().unwrap();
    assert_eq!((header.seq, header.previous), (2, first.id()));
    assert!(first.read(&g.log, &Identity::generate()).is_err());
    let mut altered = first.clone();
    *altered.data.last_mut().unwrap() ^= 1;
    assert!(altered.header().is_err());
}

#[test]
fn cht5_newcomers_read_old_history_unless_that_is_off() {
    let mut g = group();
    let old = write_channel(&g.log, &g.ann, GENERAL, None, 1, &Post::text("before")).unwrap();
    // A removal makes a new key.
    g.log.remove(&g.ann, g.cat.person_id()).unwrap();
    let dan = Identity::generate();
    g.log.admit(&g.ann, "Dan", dan.device_cert()).unwrap();
    assert_eq!(text(&old.read(&g.log, &dan).unwrap().1), "before");
    assert!(g
        .log
        .was_given(&dan.device_id(), &old.header().unwrap().key));

    let off = Action::SetHistory {
        days: 365,
        share_with_new: false,
    };
    g.log.append(&g.ann, off).unwrap();
    let eve = Identity::generate();
    g.log.admit(&g.ann, "Eve", eve.device_cert()).unwrap();
    assert!(old.read(&g.log, &eve).is_err());
    assert!(!g
        .log
        .was_given(&eve.device_id(), &old.header().unwrap().key));
}

#[test]
fn sec9_someone_removed_reads_and_writes_nothing_new() {
    let mut g = group();
    let before = write_channel(&g.log, &g.cat, GENERAL, None, 1, &Post::text("hi")).unwrap();
    let earlier_log = Log::load(g.log.group(), g.log.ops()).unwrap();
    g.log.remove(&g.ann, g.cat.person_id()).unwrap();
    // What they said while a member stays readable.
    assert!(before.read(&g.log, &g.bob).is_ok());
    let after = write_channel(&g.log, &g.ann, GENERAL, None, 2, &Post::text("gone")).unwrap();
    assert!(after.read(&g.log, &g.cat).is_err());
    // Writing under the old key is all they can do, and it shows as old.
    let late = write_channel(&earlier_log, &g.cat, GENERAL, None, 3, &Post::text("x")).unwrap();
    assert_ne!(late.header().unwrap().key, g.log.state().key_id);
}

#[test]
fn cht13_only_the_recipient_opens_an_envelope_and_learns_the_sender() {
    let g = group();
    let chat = Private::Direct(g.bob.person_id());
    let signed = sign_private(&g.log, &g.ann, chat, 7, Post::text("for Bob")).unwrap();
    let envelope = signed.seal(&g.log, g.bob.person_id()).unwrap();
    let bytes = crypto::encode(&envelope);
    // Neither the words nor the sender can be read from outside.
    for hidden in [&b"for Bob"[..], &g.ann.person_id(), &g.ann.device_id()] {
        assert!(!bytes.windows(hidden.len()).any(|w| w == hidden));
    }
    let opened = open_envelope(&g.log, &g.bob, &envelope).unwrap();
    assert_eq!(
        (opened.from, opened.id, text(&opened.post)),
        (g.ann.person_id(), signed.id(), "for Bob")
    );
    assert!(open_envelope(&g.log, &g.cat, &envelope).is_err());
    // Sealed again for someone it was not written to, it is refused.
    let moved = signed.seal(&g.log, g.cat.person_id()).unwrap();
    assert!(open_envelope(&g.log, &g.cat, &moved).is_err());
    let mut renamed = envelope.clone();
    renamed.id = crypto::random();
    assert!(open_envelope(&g.log, &g.bob, &renamed).is_err());
}

#[test]
fn cht6_a_private_chat_reaches_its_members_only() {
    let g = group();
    let chat = Private::Chat {
        id: crypto::random(),
        name: "Plans".into(),
        members: vec![g.ann.person_id(), g.bob.person_id()],
    };
    let signed = sign_private(&g.log, &g.ann, chat.clone(), 1, Post::text("two of us")).unwrap();
    let to = Signed::recipients(&chat, &g.ann.person_id());
    assert_eq!(to, vec![g.bob.person_id()]);
    let envelope = signed.seal(&g.log, to[0]).unwrap();
    assert!(open_envelope(&g.log, &g.bob, &envelope).is_ok());
    let outsider = signed.seal(&g.log, g.cat.person_id()).unwrap();
    assert!(open_envelope(&g.log, &g.cat, &outsider).is_err());
}

#[test]
fn cht13_only_the_recipient_can_sign_the_receipt() {
    let g = group();
    let group = g.log.group();
    let receipt = Receipt::new(&g.bob, &group, [9; 16]);
    assert!(receipt.verify(&g.log, &g.bob.person_id()).is_ok());
    assert!(receipt.verify(&g.log, &g.cat.person_id()).is_err());
    let mut other = receipt.clone();
    other.envelope = [8; 16];
    assert!(other.verify(&g.log, &g.bob.person_id()).is_err());
}

#[test]
fn cht8_pictures_are_checked_against_their_name() {
    let (blob, mut data) = seal_picture(b"not really a png", PictureKind::Png, 1, 1).unwrap();
    assert_eq!(open_picture(&blob, &data).unwrap(), b"not really a png");
    *data.last_mut().unwrap() ^= 1;
    assert!(open_picture(&blob, &data).is_err());
    assert!(seal_picture(&[], PictureKind::Png, 1, 1).is_err());
}

#[test]
fn cht16_who_may_make_rename_and_delete_channels() {
    let mut g = group();
    let make = |name: &str, id: u8| Action::CreateChannel {
        id: [id; 16],
        name: name.into(),
    };
    // By default only the creator, even over another admin.
    assert!(g.log.append(&g.bob, make("memes", 1)).is_err());
    let promote = Action::SetAdmin {
        person: g.bob.person_id(),
        admin: true,
    };
    g.log.append(&g.ann, promote).unwrap();
    assert!(g.log.append(&g.bob, make("memes", 1)).is_err());
    // The creator names who else may.
    let makers = Action::SetChannelMakers {
        everyone: false,
        people: vec![g.cat.person_id()],
    };
    assert!(g.log.append(&g.bob, makers.clone()).is_err());
    g.log.append(&g.ann, makers).unwrap();
    g.log.append(&g.cat, make("memes", 1)).unwrap();
    assert!(g.log.append(&g.cat, make("Memes", 2)).is_err());
    assert!(g.log.append(&g.cat, make("GENERAL", 2)).is_err());
    assert!(g.log.append(&g.cat, make("x", 0)).is_ok());
    assert!(g
        .log
        .append(
            &g.cat,
            Action::CreateChannel {
                id: GENERAL,
                name: "y".into()
            }
        )
        .is_err());
    // Its maker and the creator may change it; others may not.
    let rename = Action::RenameChannel {
        id: [1; 16],
        name: "clips".into(),
    };
    assert!(g.log.append(&g.bob, rename.clone()).is_err());
    g.log.append(&g.cat, rename).unwrap();
    g.log
        .append(&g.ann, Action::DeleteChannel { id: [1; 16] })
        .unwrap();
    assert!(!g.log.state().has_channel(&[1; 16]));
    assert!(g.log.state().has_channel(&GENERAL));
    // Or everyone.
    let everyone = Action::SetChannelMakers {
        everyone: true,
        people: Vec::new(),
    };
    g.log.append(&g.ann, everyone).unwrap();
    g.log.append(&g.bob, make("help", 3)).unwrap();
}

#[test]
fn a_host_takes_only_changes_their_author_may_make() {
    let g = group();
    let mut host = Log::load(g.log.group(), g.log.ops()).unwrap();
    let mut member = Log::load(g.log.group(), g.log.ops()).unwrap();
    let mut forced = Log::load(g.log.group(), g.log.ops()).unwrap();
    // Cat may not make channels, so a host refuses the change however it was
    // put together.
    assert!(member
        .append(
            &g.cat,
            Action::CreateChannel {
                id: [1; 16],
                name: "a".into()
            }
        )
        .is_err());
    let rotate = forced
        .append(&g.ann, Action::SetStickers { custom: false })
        .unwrap();
    assert!(host
        .accept(&g.cat.device_id(), vec![rotate.clone()])
        .is_err());
    assert!(host.state().custom_stickers);
    host.accept(&g.ann.device_id(), vec![rotate]).unwrap();
    assert!(!host.state().custom_stickers);
}
