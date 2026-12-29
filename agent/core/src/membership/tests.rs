use proptest::prelude::*;

use super::*;

struct Person {
    id: Identity,
}

impl Person {
    fn new() -> Self {
        Self {
            id: Identity::generate(),
        }
    }
    fn p(&self) -> PersonId {
        self.id.person_id()
    }
}

fn copy(log: &Log) -> Log {
    Log::load(log.group(), log.ops()).unwrap()
}

/// A group with `ann` (creator), admins `bob` and `cat`, and member `dan`.
fn group() -> (Log, [Person; 4]) {
    let [ann, bob, cat, dan] = [(); 4].map(|()| Person::new());
    let (mut log, _) = Log::create(&ann.id, "Raid night", "Ann").unwrap();
    for (person, name) in [(&bob, "Bob"), (&cat, "Cat"), (&dan, "Dan")] {
        log.admit(&ann.id, name, person.id.device_cert()).unwrap();
    }
    for person in [&bob, &cat] {
        let action = Action::SetAdmin {
            person: person.p(),
            admin: true,
        };
        log.append(&ann.id, action).unwrap();
    }
    (log, [ann, bob, cat, dan])
}

#[test]
fn grp1_members_share_the_current_key() {
    let (log, people) = group();
    let key = log.current_key(&people[0].id).unwrap();
    for person in &people {
        assert_eq!(log.current_key(&person.id), Some(key));
    }
    assert!(!log.state().needs_rotation);
    assert_eq!(log.current_key(&Person::new().id), None);
}

#[test]
fn grp2_only_admins_change_the_group_and_the_creator_stays() {
    let (mut log, [ann, bob, _, dan]) = group();
    let eve = Person::new();
    assert!(log.admit(&dan.id, "Eve", eve.id.device_cert()).is_err());
    assert!(log.admit(&eve.id, "Eve", eve.id.device_cert()).is_err());
    assert!(log.remove(&dan.id, bob.p()).is_err());
    assert!(log.remove(&bob.id, ann.p()).is_err());
    assert_eq!(log.state().members.len(), 4);
}

#[test]
fn sec1_a_forged_or_foreign_operation_is_refused() {
    let (mut log, [ann, ..]) = group();
    let mut other = group().0;
    let foreign = other.ops().pop().unwrap();
    assert!(log.merge([foreign]).is_err());
    let mut tampered = copy(&log).rotate(&ann.id).unwrap();
    *tampered.body.last_mut().unwrap() ^= 1;
    assert!(log.merge([tampered]).is_err());
    // An operation whose parent we do not have.
    let mut ahead = copy(&log);
    ahead.rotate(&ann.id).unwrap();
    let child = ahead.rotate(&ann.id).unwrap();
    assert!(log.merge([child]).is_err());
    other.merge(Vec::new()).unwrap();
}

#[test]
fn sec9_removal_brings_a_new_key_the_removed_person_never_gets() {
    let (mut log, [ann, _, _, dan]) = group();
    let old = log.current_key(&ann.id).unwrap();
    log.remove(&ann.id, dan.p()).unwrap();
    let new = log.current_key(&ann.id).unwrap();
    assert_ne!(old, new);
    assert_eq!(log.current_key(&dan.id), None);
    assert!(!log.state().members.contains_key(&dan.p()));
    assert!(!log.state().needs_rotation);
}

#[test]
fn grp3_removal_wins_over_that_persons_concurrent_actions() {
    let (log, [ann, bob, _, _]) = group();
    let (mut a, mut b) = (copy(&log), copy(&log));
    a.remove(&ann.id, bob.p()).unwrap();
    let eve = Person::new();
    b.admit(&bob.id, "Eve", eve.id.device_cert()).unwrap();
    a.merge(b.ops()).unwrap();
    let state = a.state();
    assert!(!state.members.contains_key(&bob.p()));
    assert!(!state.members.contains_key(&eve.p()));
}

#[test]
fn grp3_a_removed_admin_cannot_strike_back_from_an_old_copy() {
    let (mut log, [ann, bob, cat, dan]) = group();
    let old = copy(&log);
    log.remove(&ann.id, bob.p()).unwrap();
    for victim in [cat.p(), dan.p()] {
        let mut stale = copy(&old);
        stale.remove(&bob.id, victim).unwrap();
        log.merge(stale.ops()).unwrap();
    }
    let members = log.state().members;
    assert!(members.contains_key(&cat.p()) && members.contains_key(&dan.p()));
    assert!(!members.contains_key(&bob.p()));
}

#[test]
fn grp3_admins_removing_each_other_the_longer_standing_one_wins() {
    let (log, [_, bob, cat, _]) = group();
    let (mut a, mut b) = (copy(&log), copy(&log));
    a.remove(&bob.id, cat.p()).unwrap();
    b.remove(&cat.id, bob.p()).unwrap();
    a.merge(b.ops()).unwrap();
    let members = a.state().members;
    assert!(members.contains_key(&bob.p()));
    assert!(!members.contains_key(&cat.p()));
}

#[test]
fn inv4_concurrent_changes_ask_for_a_new_key() {
    let (log, [ann, bob, _, dan]) = group();
    let (mut a, mut b) = (copy(&log), copy(&log));
    a.remove(&ann.id, dan.p()).unwrap();
    let eve = Person::new();
    b.admit(&bob.id, "Eve", eve.id.device_cert()).unwrap();
    a.merge(b.ops()).unwrap();
    assert!(a.state().needs_rotation);
    a.rotate(&ann.id).unwrap();
    assert!(!a.state().needs_rotation);
    assert!(a.current_key(&eve.id).is_some());
    assert!(a.current_key(&dan.id).is_none());
}

#[test]
fn inv4_a_removed_member_can_be_shown_the_removal_and_nothing_later() {
    let (mut log, [ann, _, _, dan]) = group();
    let mut theirs = copy(&log);
    let device = dan.id.device_id();
    assert!(log.removal_of(&device).is_none());
    log.remove(&ann.id, dan.p()).unwrap();
    let proof = log.removal_of(&device).unwrap();
    let later = Person::new();
    log.admit(&ann.id, "Eve", later.id.device_cert()).unwrap();
    assert_eq!(log.removal_of(&device).unwrap(), proof);
    theirs.merge(proof).unwrap();
    assert!(!theirs.state().members.contains_key(&dan.p()));
    assert!(!theirs.state().members.contains_key(&later.p()));
    assert!(log.removal_of(&later.id.device_id()).is_none());
}

#[test]
fn grp4_no_more_than_25_members() {
    let ann = Person::new();
    let (mut log, _) = Log::create(&ann.id, "Big", "Ann").unwrap();
    for i in 1..MAX_MEMBERS {
        log.admit(&ann.id, &format!("m{i}"), Person::new().id.device_cert())
            .unwrap();
    }
    let extra = Person::new().id.device_cert();
    assert!(log.admit(&ann.id, "extra", extra).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    /// Spec 07: membership converges for any order of delivery.
    #[test]
    fn grp3_any_delivery_order_gives_the_same_members(
        choices in proptest::collection::vec((0usize..3, 0usize..3, 0usize..4), 1..8),
        order in any::<proptest::sample::Index>(),
    ) {
        let (base, people) = group();
        let mut copies = [copy(&base), copy(&base), copy(&base)];
        for (who, act, target) in choices {
            let author = &people[who].id;
            let log = &mut copies[who];
            let _ = match act {
                0 => log.remove(author, people[target].p()),
                1 => log.append(author, Action::SetAdmin { person: people[target].p(), admin: false }),
                _ => log.admit(author, "new", Person::new().id.device_cert()),
            };
        }
        let mut ops: Vec<SignedOp> = copies.iter().flat_map(Log::ops).collect();
        let mut one = copy(&base);
        one.merge(ops.clone()).unwrap();
        let turn = order.index(ops.len());
        ops.rotate_left(turn);
        ops.reverse();
        let mut two = copy(&base);
        two.merge(ops).unwrap();
        prop_assert_eq!(one.state(), two.state());
    }
}

#[test]
fn grp4_removal_from_a_full_group_fits_in_one_operation() {
    let ann = Person::new();
    let (mut log, _) = Log::create(&ann.id, "Raid night", "Ann").unwrap();
    let mut last = ann.p();
    for n in 1..MAX_MEMBERS {
        let person = Person::new();
        last = person.p();
        log.admit(&ann.id, &format!("m{n}"), person.id.device_cert())
            .unwrap();
    }
    log.remove(&ann.id, last).unwrap();
    assert_eq!(copy(&log).state().members.len(), MAX_MEMBERS - 1);
}
