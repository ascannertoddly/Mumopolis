//! GRP-1 to GRP-4: a group is a signed, hash-linked log of operations. The log
//! is a graph, so admins can act while apart, and every agent computes the same
//! members from the same operations in any order of arrival.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::crypto::{self, Hash, Key, Sealed};
use crate::identity::{check_name, DeviceCert, DeviceId, Identity, PersonId};
use crate::{Error, Result};

/// GRP-4. A policy value, not part of any format (ARC-11).
pub const MAX_MEMBERS: usize = 25;
/// Bounds on untrusted input.
pub const MAX_OPS: usize = 2000;
/// Room for a new group key sealed to every member (about 1.3 kB each).
pub const MAX_OP_BYTES: usize = 64 * 1024;
const MAX_PARENTS: usize = 16;

/// The hash of the `Create` operation.
pub type GroupId = Hash;
pub type OpId = Hash;
/// Names a group key without revealing it.
pub type KeyId = Hash;

pub fn key_id(key: &Key) -> KeyId {
    crypto::hash("mumopolis v1 group key id", key)
}

/// A group key, sealed separately to each device that may have it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyShare {
    pub key_id: KeyId,
    pub sealed: Vec<(DeviceId, Sealed)>,
}

impl KeyShare {
    const CONTEXT: &'static [u8] = b"mumopolis v1 group key";

    pub fn new<'a>(key: &Key, devices: impl IntoIterator<Item = &'a DeviceCert>) -> Result<Self> {
        let sealed = devices
            .into_iter()
            .map(|d| Ok((d.device, crypto::seal(d.seal_to(), Self::CONTEXT, key)?)))
            .collect::<Result<_>>()?;
        Ok(Self {
            key_id: key_id(key),
            sealed,
        })
    }

    pub fn open(&self, identity: &Identity) -> Option<Key> {
        let device = identity.device_id();
        let (_, sealed) = self.sealed.iter().find(|(d, _)| *d == device)?;
        let plain = crypto::open(&identity.open_with(), Self::CONTEXT, sealed).ok()?;
        let key: Key = plain.try_into().ok()?;
        (key_id(&key) == self.key_id).then_some(key)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    /// The first operation. Its author is the creator and root of trust.
    Create {
        name: String,
        creator_name: String,
        key: KeyShare,
    },
    Admit {
        name: String,
        device: DeviceCert,
        key: KeyShare,
    },
    /// INV-4: carries the new group key for those who remain.
    Remove {
        person: PersonId,
        key: KeyShare,
    },
    SetAdmin {
        person: PersonId,
        admin: bool,
    },
    /// A new key without a removal, after concurrent changes.
    Rotate {
        key: KeyShare,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct OpBody {
    /// All zero in `Create`.
    group: GroupId,
    /// The newest operations the author had seen.
    parents: Vec<OpId>,
    nonce: [u8; 16],
    author: DeviceCert,
    action: Action,
}

/// An operation as sent and stored: the body and the author's device signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedOp {
    body: Vec<u8>,
    signature: Vec<u8>,
}

const PURPOSE: &str = "mumopolis membership operation";

impl SignedOp {
    fn new(identity: &Identity, body: &OpBody) -> Self {
        let body = crypto::encode(body);
        let signature = crypto::sign(&identity.device_key(), PURPOSE, &body);
        Self { body, signature }
    }

    /// The device that signed it, after checking that it did.
    pub fn author(&self) -> Result<DeviceId> {
        Ok(self.open()?.author.device)
    }

    pub fn id(&self) -> OpId {
        crypto::hash("mumopolis v1 membership op id", &self.body)
    }

    /// Check both signatures and every field that does not depend on the rest
    /// of the log.
    fn open(&self) -> Result<OpBody> {
        let body: OpBody = crypto::decode(&self.body, MAX_OP_BYTES)?;
        body.author.verify()?;
        crypto::verify(&body.author.device, PURPOSE, &self.body, &self.signature)?;
        if body.parents.len() > MAX_PARENTS {
            return Err(Error::TooLarge);
        }
        match &body.action {
            Action::Create {
                name, creator_name, ..
            } => {
                check_name(name)?;
                check_name(creator_name)?;
            }
            Action::Admit { name, device, .. } => {
                check_name(name)?;
                device.verify()?;
            }
            _ => {}
        }
        Ok(body)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub admin: bool,
    pub devices: Vec<DeviceCert>,
    /// Lower is older. Decides conflicts between admins.
    seniority: (u32, OpId),
}

/// The result of evaluating the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub name: String,
    pub creator: PersonId,
    pub members: BTreeMap<PersonId, Member>,
    /// The key that new messages use.
    pub key_id: KeyId,
    /// Some member lacks the current key, or a non-member has it. An admin
    /// must add a `Rotate`.
    pub needs_rotation: bool,
}

impl State {
    pub fn person_of(&self, device: &DeviceId) -> Option<(&PersonId, &Member)> {
        self.members
            .iter()
            .find(|(_, m)| m.devices.iter().any(|d| d.device == *device))
    }

    pub fn is_admin(&self, person: &PersonId) -> bool {
        self.members.get(person).is_some_and(|m| m.admin)
    }

    fn devices(&self) -> impl Iterator<Item = &DeviceCert> {
        self.members.values().flat_map(|m| &m.devices)
    }
}

struct Node {
    signed: SignedOp,
    body: OpBody,
    /// 0 for `Create`, otherwise one more than the deepest parent.
    depth: u32,
    ancestors: BTreeSet<OpId>,
}

pub struct Log {
    group: GroupId,
    nodes: BTreeMap<OpId, Node>,
}

impl Log {
    /// Start a group. Returns the log and the first group key.
    pub fn create(identity: &Identity, name: &str, creator_name: &str) -> Result<(Self, Key)> {
        let key: Key = crypto::random();
        let author = identity.device_cert();
        let body = OpBody {
            group: [0; 32],
            parents: Vec::new(),
            nonce: crypto::random(),
            action: Action::Create {
                name: name.to_owned(),
                creator_name: creator_name.to_owned(),
                key: KeyShare::new(&key, [&author])?,
            },
            author,
        };
        let op = SignedOp::new(identity, &body);
        Ok((Self::load(op.id(), [op])?, key))
    }

    /// Verify a whole log received from elsewhere (GRP-2). `group` is what the
    /// invite or our own storage says the group is.
    pub fn load(group: GroupId, ops: impl IntoIterator<Item = SignedOp>) -> Result<Self> {
        let mut log = Self {
            group,
            nodes: BTreeMap::new(),
        };
        log.merge(ops)?;
        if !log.nodes.contains_key(&group) {
            return Err(Error::Malformed);
        }
        Ok(log)
    }

    pub fn group(&self) -> GroupId {
        self.group
    }

    pub fn contains(&self, op: &OpId) -> bool {
        self.nodes.contains_key(op)
    }

    /// Every operation, parents before children.
    pub fn ops(&self) -> Vec<SignedOp> {
        self.ordered()
            .into_iter()
            .map(|id| self.nodes[&id].signed.clone())
            .collect()
    }

    fn ordered(&self) -> Vec<OpId> {
        let mut ids: Vec<(u32, OpId)> = self.nodes.iter().map(|(id, n)| (n.depth, *id)).collect();
        ids.sort_unstable();
        ids.into_iter().map(|(_, id)| id).collect()
    }

    /// If this device was removed, the operations that show it: the removal
    /// and everything its author had seen.
    pub fn removal_of(&self, device: &DeviceId) -> Option<Vec<SignedOp>> {
        if self.state().person_of(device).is_some() {
            return None;
        }
        let person = self.nodes.values().find_map(|n| match &n.body.action {
            Action::Admit { device: d, .. } if d.device == *device => Some(d.person),
            _ => None,
        })?;
        let (id, node) = self.nodes.iter().find(
            |(_, n)| matches!(n.body.action, Action::Remove { person: p, .. } if p == person),
        )?;
        let wanted = |other: &OpId| other == id || node.ancestors.contains(other);
        Some(
            self.ordered()
                .into_iter()
                .filter(wanted)
                .map(|id| self.nodes[&id].signed.clone())
                .collect(),
        )
    }

    /// Add operations from another copy, in any order. Nothing is added if any
    /// of them is bad. Returns how many were new.
    pub fn merge(&mut self, ops: impl IntoIterator<Item = SignedOp>) -> Result<usize> {
        let mut waiting = BTreeMap::new();
        for signed in ops {
            let id = signed.id();
            if self.nodes.contains_key(&id) {
                continue;
            }
            let body = signed.open()?;
            let root = matches!(body.action, Action::Create { .. });
            let belongs = if root {
                id == self.group && body.parents.is_empty() && body.group == [0; 32]
            } else {
                body.group == self.group && !body.parents.is_empty()
            };
            if !belongs {
                return Err(Error::Malformed);
            }
            waiting.insert(id, (signed, body));
            if waiting.len() + self.nodes.len() > MAX_OPS {
                return Err(Error::TooLarge);
            }
        }

        let mut added = Vec::new();
        while !waiting.is_empty() {
            let ready: Vec<OpId> = waiting
                .iter()
                .filter(|(_, (_, b))| b.parents.iter().all(|p| self.nodes.contains_key(p)))
                .map(|(id, _)| *id)
                .collect();
            if ready.is_empty() {
                // A parent is missing.
                for id in added {
                    self.nodes.remove(&id);
                }
                return Err(Error::Malformed);
            }
            for id in ready {
                let (signed, body) = waiting.remove(&id).expect("listed above");
                let mut depth = 0;
                let mut ancestors = BTreeSet::new();
                for parent in &body.parents {
                    let node = &self.nodes[parent];
                    depth = depth.max(node.depth + 1);
                    ancestors.insert(*parent);
                    ancestors.extend(&node.ancestors);
                }
                self.nodes.insert(
                    id,
                    Node {
                        signed,
                        body,
                        depth,
                        ancestors,
                    },
                );
                added.push(id);
            }
        }
        Ok(added.len())
    }

    fn heads(&self) -> Vec<OpId> {
        let mut heads: BTreeSet<OpId> = self.nodes.keys().copied().collect();
        for node in self.nodes.values() {
            for parent in &node.body.parents {
                heads.remove(parent);
            }
        }
        heads.into_iter().take(MAX_PARENTS).collect()
    }

    fn concurrent(&self, a: &OpId, b: &OpId) -> bool {
        a != b && !self.nodes[a].ancestors.contains(b) && !self.nodes[b].ancestors.contains(a)
    }

    pub fn state(&self) -> State {
        self.replay().finish()
    }

    fn replay(&self) -> Replay {
        // Pass 1: each operation judged only against its own past.
        let order = self.ordered();
        let mut valid = BTreeSet::new();
        for id in &order {
            let past = &self.nodes[id].ancestors;
            let before = order
                .iter()
                .filter(|o| past.contains(*o) && valid.contains(*o));
            let state = self.apply(before.copied());
            if self.allowed(state.as_ref(), id) {
                valid.insert(*id);
            }
        }

        // Pass 2 (GRP-3): a removal or demotion wins over that person's
        // concurrent actions. Between admins who act against each other, the
        // longer-standing one wins, so a removed admin cannot undo anything by
        // building on an old part of the log.
        let full = self.apply(order.iter().copied().filter(|id| valid.contains(id)));
        let seniority = |id: &OpId| {
            let person = &self.nodes[id].body.author.person;
            full.as_ref()
                .and_then(|s| s.seniority.get(person))
                .copied()
                .unwrap_or((u32::MAX, [0xff; 32]))
        };
        let target = |id: &OpId| match &self.nodes[id].body.action {
            Action::Remove { person, .. } => Some(*person),
            Action::SetAdmin {
                person,
                admin: false,
            } => Some(*person),
            _ => None,
        };
        let mut strikes: Vec<OpId> = valid
            .iter()
            .copied()
            .filter(|id| target(id).is_some())
            .collect();
        strikes.sort_by_key(|id| (seniority(id), self.nodes[id].depth, *id));
        let mut accepted: Vec<OpId> = Vec::new();
        for id in strikes {
            let author = self.nodes[&id].body.author.person;
            let struck = accepted
                .iter()
                .any(|s| target(s) == Some(author) && self.concurrent(s, &id));
            if struck {
                valid.remove(&id);
            } else {
                accepted.push(id);
            }
        }
        for strike in &accepted {
            let person = target(strike).expect("only strikes are accepted");
            valid.retain(|id| {
                let body = &self.nodes[id].body;
                let theirs = body.author.person == person && target(id).is_none();
                let readmits = matches!(&body.action, Action::Admit { device, .. } if device.person == person)
                    && matches!(self.nodes[strike].body.action, Action::Remove { .. });
                !((theirs || readmits) && self.concurrent(strike, id))
            });
        }

        // Pass 3: apply what is left. Operations that relied on a discarded one
        // fail here.
        self.apply(order.iter().copied().filter(|id| valid.contains(id)))
            .expect("`load` guarantees a valid Create operation")
    }

    fn allowed(&self, state: Option<&Replay>, id: &OpId) -> bool {
        let body = &self.nodes[id].body;
        let author = &body.author;
        let Some(state) = state else {
            return matches!(body.action, Action::Create { .. });
        };
        let is_admin = state
            .state
            .members
            .get(&author.person)
            .is_some_and(|m| m.admin && m.devices.iter().any(|d| d.device == author.device));
        if !is_admin {
            return false;
        }
        match &body.action {
            Action::Create { .. } => false,
            Action::Admit { device, .. } => {
                state.state.members.len() < MAX_MEMBERS
                    && !state.state.members.contains_key(&device.person)
                    && state.state.person_of(&device.device).is_none()
            }
            // The creator cannot be removed or demoted (GRP-2).
            Action::Remove { person, .. } | Action::SetAdmin { person, .. } => {
                *person != state.state.creator && state.state.members.contains_key(person)
            }
            Action::Rotate { .. } => true,
        }
    }

    fn apply(&self, ids: impl Iterator<Item = OpId>) -> Option<Replay> {
        let mut replay: Option<Replay> = None;
        for id in ids {
            if !self.allowed(replay.as_ref(), &id) {
                continue;
            }
            let node = &self.nodes[&id];
            let body = &node.body;
            let seniority = (node.depth, id);
            match &body.action {
                Action::Create {
                    name,
                    creator_name,
                    key,
                } => {
                    let creator = Member {
                        name: creator_name.clone(),
                        admin: true,
                        devices: vec![body.author.clone()],
                        seniority,
                    };
                    let mut new = Replay {
                        state: State {
                            name: name.clone(),
                            creator: body.author.person,
                            members: BTreeMap::from([(body.author.person, creator)]),
                            key_id: key.key_id,
                            needs_rotation: false,
                        },
                        holders: BTreeMap::new(),
                        seniority: BTreeMap::from([(body.author.person, seniority)]),
                    };
                    new.hold(key);
                    replay = Some(new);
                }
                action => {
                    let replay = replay.as_mut().expect("checked by `allowed`");
                    let members = &mut replay.state.members;
                    match action {
                        Action::Admit { name, device, key } => {
                            members.insert(
                                device.person,
                                Member {
                                    name: name.clone(),
                                    admin: false,
                                    devices: vec![device.clone()],
                                    seniority,
                                },
                            );
                            replay.seniority.entry(device.person).or_insert(seniority);
                            replay.hold(key);
                        }
                        Action::Remove { person, key } => {
                            members.remove(person);
                            replay.state.key_id = key.key_id;
                            replay.hold(key);
                        }
                        Action::SetAdmin { person, admin } => {
                            if let Some(member) = members.get_mut(person) {
                                member.admin = *admin;
                            }
                        }
                        Action::Rotate { key } => {
                            replay.state.key_id = key.key_id;
                            replay.hold(key);
                        }
                        Action::Create { .. } => unreachable!("only the first operation"),
                    }
                }
            }
        }
        replay
    }

    /// The group key that new messages use, if this device was given it.
    pub fn current_key(&self, identity: &Identity) -> Option<Key> {
        let wanted = self.state().key_id;
        self.nodes
            .values()
            .filter_map(|n| match &n.body.action {
                Action::Create { key, .. }
                | Action::Admit { key, .. }
                | Action::Remove { key, .. }
                | Action::Rotate { key } => (key.key_id == wanted).then_some(key),
                Action::SetAdmin { .. } => None,
            })
            .find_map(|share| share.open(identity))
    }

    /// Sign a new operation on top of everything known, and add it. Fails if
    /// the author may not do it.
    pub fn append(&mut self, identity: &Identity, action: Action) -> Result<SignedOp> {
        let body = OpBody {
            group: self.group,
            parents: self.heads(),
            nonce: crypto::random(),
            author: identity.device_cert(),
            action,
        };
        let op = SignedOp::new(identity, &body);
        let id = op.id();
        let before = self.replay();
        self.merge([op.clone()])?;
        // Judged against the current state, not only the author's past, so
        // that the caller learns about refusals.
        if !self.allowed(Some(&before), &id) {
            self.nodes.remove(&id);
            return Err(Error::NotAllowed("only admins can change the group"));
        }
        Ok(op)
    }

    /// INV-2: admit a person, giving their device the current key.
    pub fn admit(
        &mut self,
        identity: &Identity,
        name: &str,
        device: DeviceCert,
    ) -> Result<SignedOp> {
        check_name(name)?;
        device.verify()?;
        let state = self.state();
        if state.members.len() >= MAX_MEMBERS {
            return Err(Error::NotAllowed("the group is full"));
        }
        if state.members.contains_key(&device.person) {
            return Err(Error::NotAllowed("already a member"));
        }
        // The voice server tells people apart by name (ID-3).
        let taken = name.to_lowercase();
        if state
            .members
            .values()
            .any(|m| m.name.to_lowercase() == taken)
        {
            return Err(Error::NotAllowed("someone in the group has that name"));
        }
        let key = self
            .current_key(identity)
            .ok_or(Error::NotAllowed("this device lacks the group key"))?;
        let share = KeyShare::new(&key, [&device])?;
        self.append(
            identity,
            Action::Admit {
                name: name.to_owned(),
                device,
                key: share,
            },
        )
    }

    /// INV-4 and SEC-9: removal and the new key are one operation.
    pub fn remove(&mut self, identity: &Identity, person: PersonId) -> Result<SignedOp> {
        let state = self.state();
        if person == state.creator || !state.members.contains_key(&person) {
            return Err(Error::NotAllowed("that person cannot be removed"));
        }
        let remaining = state
            .members
            .iter()
            .filter(|(p, _)| **p != person)
            .flat_map(|(_, m)| &m.devices);
        let key = KeyShare::new(&crypto::random(), remaining)?;
        self.append(identity, Action::Remove { person, key })
    }

    pub fn rotate(&mut self, identity: &Identity) -> Result<SignedOp> {
        let key = KeyShare::new(&crypto::random(), self.state().devices())?;
        self.append(identity, Action::Rotate { key })
    }
}

struct Replay {
    state: State,
    /// Which devices were given each key.
    holders: BTreeMap<KeyId, BTreeSet<DeviceId>>,
    seniority: BTreeMap<PersonId, (u32, OpId)>,
}

impl Replay {
    fn hold(&mut self, share: &KeyShare) {
        self.holders
            .entry(share.key_id)
            .or_default()
            .extend(share.sealed.iter().map(|(d, _)| *d));
    }

    fn finish(mut self) -> State {
        let holders = self.holders.remove(&self.state.key_id).unwrap_or_default();
        let members: BTreeSet<DeviceId> = self.state.devices().map(|d| d.device).collect();
        self.state.needs_rotation = holders != members;
        self.state
    }
}

#[cfg(test)]
mod tests;
