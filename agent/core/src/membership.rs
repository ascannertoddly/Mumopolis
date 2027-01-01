//! GRP-1 to GRP-4: a group is a signed, hash-linked log of operations. The log
//! is a graph, so admins can act while apart, and every agent computes the same
//! members from the same operations in any order of arrival.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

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

/// CHT-16: live channels besides "general".
pub const MAX_CHANNELS: usize = 50;
/// Older keys handed to a new member (CHT-5), newest kept.
const MAX_EARLIER_KEYS: usize = 200;
/// CHT-10: how long history is kept unless an admin says otherwise, in days.
pub const DEFAULT_HISTORY_DAYS: u32 = 365;

pub type ChannelId = [u8; 16];
/// The channel every group has (CHT-16). A name, not a secret.
pub const GENERAL: ChannelId = *b"general\0\0\0\0\0\0\0\0\0";
/// Where news that is not a chat message goes: avatars and stickers.
pub const META: ChannelId = *b"meta\0\0\0\0\0\0\0\0\0\0\0\0";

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

// Admissions carry whole keys; there are never many of these in memory.
#[allow(clippy::large_enum_variant)]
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
        /// CHT-5: earlier group keys, sealed to the new device.
        earlier: Option<EarlierKeys>,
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
    /// CHT-16.
    CreateChannel {
        id: ChannelId,
        name: String,
    },
    RenameChannel {
        id: ChannelId,
        name: String,
    },
    DeleteChannel {
        id: ChannelId,
    },
    /// Who besides the creator may make channels.
    SetChannelMakers {
        everyone: bool,
        people: Vec<PersonId>,
    },
    /// CHT-19.
    SetStickers {
        custom: bool,
    },
    /// CHT-5 and CHT-10. Zero days keeps history for good.
    SetHistory {
        days: u32,
        share_with_new: bool,
    },
}

impl Action {
    /// Whether only an admin may take this action, so that a demotion also
    /// undoes it when the two happen apart (GRP-3).
    fn needs_admin(&self) -> bool {
        matches!(
            self,
            Self::Admit { .. } | Self::Rotate { .. } | Self::SetHistory { .. }
        )
    }
}

/// Which keys these are is public, so that a host knows what a member can read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarlierKeys {
    pub ids: Vec<KeyId>,
    sealed: Sealed,
}

impl EarlierKeys {
    const CONTEXT: &'static [u8] = b"mumopolis v1 earlier group keys";

    fn open(&self, identity: &Identity) -> Vec<Key> {
        let Ok(plain) = crypto::open(&identity.open_with(), Self::CONTEXT, &self.sealed) else {
            return Vec::new();
        };
        crypto::decode(&plain, MAX_EARLIER_KEYS * 32 + 8).unwrap_or_default()
    }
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
            Action::Admit {
                name,
                device,
                earlier,
                ..
            } => {
                check_name(name)?;
                device.verify()?;
                if earlier
                    .as_ref()
                    .is_some_and(|e| e.ids.len() > MAX_EARLIER_KEYS)
                {
                    return Err(Error::TooLarge);
                }
            }
            Action::CreateChannel { name, .. } | Action::RenameChannel { name, .. } => {
                check_name(name)?;
            }
            Action::SetChannelMakers { people, .. } if people.len() > MAX_MEMBERS => {
                return Err(Error::TooLarge);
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
    /// Channels besides "general".
    pub channels: BTreeMap<ChannelId, ChannelInfo>,
    pub everyone_makes_channels: bool,
    pub channel_makers: BTreeSet<PersonId>,
    pub custom_stickers: bool,
    pub history_days: u32,
    pub share_history: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelInfo {
    pub name: String,
    pub maker: PersonId,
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

    /// CHT-16.
    pub fn may_make_channels(&self, person: &PersonId) -> bool {
        self.members.contains_key(person)
            && (*person == self.creator
                || self.everyone_makes_channels
                || self.channel_makers.contains(person))
    }

    /// Whether this person may rename or delete the channel.
    pub fn may_change_channel(&self, person: &PersonId, channel: &ChannelId) -> bool {
        self.channels.get(channel).is_some_and(|c| {
            self.members.contains_key(person) && (*person == self.creator || c.maker == *person)
        })
    }

    /// Whether `channel` is one that messages can be posted in.
    pub fn has_channel(&self, channel: &ChannelId) -> bool {
        *channel == GENERAL || *channel == META || self.channels.contains_key(channel)
    }

    fn name_taken(&self, name: &str, but: Option<&ChannelId>) -> bool {
        let name = name.to_lowercase();
        name == "general"
            || self
                .channels
                .iter()
                .any(|(id, c)| Some(id) != but && c.name.to_lowercase() == name)
    }

    fn devices(&self) -> impl Iterator<Item = &DeviceCert> {
        self.members.values().flat_map(|m| &m.devices)
    }
}

#[derive(Clone)]
struct Node {
    signed: SignedOp,
    body: OpBody,
    /// 0 for `Create`, otherwise one more than the deepest parent.
    depth: u32,
    ancestors: BTreeSet<OpId>,
}

#[derive(Clone)]
pub struct Log {
    group: GroupId,
    nodes: BTreeMap<OpId, Node>,
    /// Worked out once per change: every chat message asks.
    state: OnceLock<State>,
    keys: OnceLock<(DeviceId, BTreeMap<KeyId, Key>)>,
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
            state: OnceLock::new(),
            keys: OnceLock::new(),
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
            self.forget();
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

    fn forget(&mut self) {
        self.state.take();
        self.keys.take();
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
        self.state.get_or_init(|| self.replay().finish()).clone()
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
            let removal = matches!(self.nodes[strike].body.action, Action::Remove { .. });
            valid.retain(|id| {
                let body = &self.nodes[id].body;
                let theirs = body.author.person == person
                    && target(id).is_none()
                    && (removal || body.action.needs_admin());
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
        let state = &state.state;
        let Some(member) = state
            .members
            .get(&author.person)
            .filter(|m| m.devices.iter().any(|d| d.device == author.device))
        else {
            return false;
        };
        let creator = author.person == state.creator;
        match &body.action {
            Action::Create { .. } => false,
            Action::Admit { device, .. } => {
                member.admin
                    && state.members.len() < MAX_MEMBERS
                    && !state.members.contains_key(&device.person)
                    && state.person_of(&device.device).is_none()
            }
            // The creator cannot be removed or demoted (GRP-2).
            Action::Remove { person, .. } | Action::SetAdmin { person, .. } => {
                member.admin && *person != state.creator && state.members.contains_key(person)
            }
            Action::Rotate { .. } | Action::SetHistory { .. } => member.admin,
            Action::SetChannelMakers { .. } | Action::SetStickers { .. } => creator,
            Action::CreateChannel { id, name } => {
                state.may_make_channels(&author.person)
                    && !state.has_channel(id)
                    && state.channels.len() < MAX_CHANNELS
                    && !state.name_taken(name, None)
            }
            Action::RenameChannel { id, name } => {
                state.may_change_channel(&author.person, id) && !state.name_taken(name, Some(id))
            }
            Action::DeleteChannel { id } => state.may_change_channel(&author.person, id),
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
                            channels: BTreeMap::new(),
                            everyone_makes_channels: false,
                            channel_makers: BTreeSet::new(),
                            custom_stickers: true,
                            history_days: DEFAULT_HISTORY_DAYS,
                            share_history: true,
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
                        Action::Admit {
                            name,
                            device,
                            key,
                            earlier,
                        } => {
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
                            for id in earlier.iter().flat_map(|e| &e.ids) {
                                replay.holders.entry(*id).or_default().insert(device.device);
                            }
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
                        Action::CreateChannel { id, name } => {
                            replay.state.channels.insert(
                                *id,
                                ChannelInfo {
                                    name: name.clone(),
                                    maker: body.author.person,
                                },
                            );
                        }
                        Action::RenameChannel { id, name } => {
                            if let Some(channel) = replay.state.channels.get_mut(id) {
                                channel.name.clone_from(name);
                            }
                        }
                        Action::DeleteChannel { id } => {
                            replay.state.channels.remove(id);
                        }
                        Action::SetChannelMakers { everyone, people } => {
                            replay.state.everyone_makes_channels = *everyone;
                            replay.state.channel_makers = people.iter().copied().collect();
                        }
                        Action::SetStickers { custom } => {
                            replay.state.custom_stickers = *custom;
                        }
                        Action::SetHistory {
                            days,
                            share_with_new,
                        } => {
                            replay.state.history_days = *days;
                            replay.state.share_history = *share_with_new;
                        }
                        Action::Create { .. } => unreachable!("only the first operation"),
                    }
                }
            }
        }
        replay
    }

    fn shares(&self) -> impl Iterator<Item = &KeyShare> {
        self.nodes.values().filter_map(|n| match &n.body.action {
            Action::Create { key, .. }
            | Action::Admit { key, .. }
            | Action::Remove { key, .. }
            | Action::Rotate { key } => Some(key),
            _ => None,
        })
    }

    /// The group key that new messages use, if this device was given it.
    pub fn current_key(&self, identity: &Identity) -> Option<Key> {
        let wanted = self.state().key_id;
        self.shares()
            .filter(|share| share.key_id == wanted)
            .find_map(|share| share.open(identity))
    }

    /// Every group key this device was given, current and earlier (CHT-5).
    pub fn keys(&self, identity: &Identity) -> BTreeMap<KeyId, Key> {
        let device = identity.device_id();
        let (kept_for, kept) = self.keys.get_or_init(|| (device, self.open_keys(identity)));
        if *kept_for == device {
            kept.clone()
        } else {
            self.open_keys(identity)
        }
    }

    fn open_keys(&self, identity: &Identity) -> BTreeMap<KeyId, Key> {
        let mut keys: BTreeMap<KeyId, Key> = self
            .shares()
            .filter_map(|share| share.open(identity).map(|key| (share.key_id, key)))
            .collect();
        for node in self.nodes.values() {
            if let Action::Admit {
                device,
                earlier: Some(earlier),
                ..
            } = &node.body.action
            {
                if device.device == identity.device_id() {
                    keys.extend(earlier.open(identity).into_iter().map(|k| (key_id(&k), k)));
                }
            }
        }
        keys
    }

    /// Whether this device was ever given the key, so that a host need not send
    /// what a member cannot read.
    pub fn was_given(&self, device: &DeviceId, key: &KeyId) -> bool {
        self.nodes.values().any(|n| match &n.body.action {
            Action::Create { key: share, .. }
            | Action::Remove { key: share, .. }
            | Action::Rotate { key: share } => {
                share.key_id == *key && share.sealed.iter().any(|(d, _)| d == device)
            }
            Action::Admit {
                device: admitted,
                key: share,
                earlier,
                ..
            } => {
                admitted.device == *device
                    && (share.key_id == *key
                        || earlier.as_ref().is_some_and(|e| e.ids.contains(key)))
            }
            _ => false,
        })
    }

    /// Whose device this is or was, and the name they were admitted under, for
    /// reading history from someone who has since left.
    pub fn person_ever(&self, device: &DeviceId) -> Option<(PersonId, String)> {
        self.nodes.values().find_map(|n| match &n.body.action {
            Action::Create { creator_name, .. } if n.body.author.device == *device => {
                Some((n.body.author.person, creator_name.clone()))
            }
            Action::Admit {
                name, device: d, ..
            } if d.device == *device => Some((d.person, name.clone())),
            _ => None,
        })
    }

    /// The name someone was last admitted under.
    pub fn name_ever(&self, person: &PersonId) -> Option<String> {
        self.nodes.values().find_map(|n| match &n.body.action {
            Action::Create { creator_name, .. } if n.body.author.person == *person => {
                Some(creator_name.clone())
            }
            Action::Admit { name, device, .. } if device.person == *person => Some(name.clone()),
            _ => None,
        })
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
            self.forget();
            return Err(Error::NotAllowed("you may not make that change"));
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
        let earlier = if state.share_history {
            let mut keys = self.keys(identity);
            keys.remove(&state.key_id);
            let keys: Vec<Key> = keys.into_values().take(MAX_EARLIER_KEYS).collect();
            (!keys.is_empty())
                .then(|| {
                    Ok::<_, Error>(EarlierKeys {
                        ids: keys.iter().map(key_id).collect(),
                        sealed: crypto::seal(
                            device.seal_to(),
                            EarlierKeys::CONTEXT,
                            &crypto::encode(&keys),
                        )?,
                    })
                })
                .transpose()?
        } else {
            None
        };
        self.append(
            identity,
            Action::Admit {
                name: name.to_owned(),
                device,
                key: share,
                earlier,
            },
        )
    }

    /// CHT-20: add what a member knows of the group's history and we may not,
    /// whoever signed it. Each must have been allowed when it was made, or
    /// nothing is added. Returns how many were new.
    pub fn absorb(&mut self, ops: impl IntoIterator<Item = SignedOp>) -> Result<usize> {
        let fresh: Vec<SignedOp> = ops
            .into_iter()
            .filter(|op| !self.nodes.contains_key(&op.id()))
            .collect();
        let ids: BTreeSet<OpId> = fresh.iter().map(SignedOp::id).collect();
        let added = self.merge(fresh)?;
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
            } else if ids.contains(id) {
                for id in &ids {
                    self.nodes.remove(id);
                }
                self.forget();
                return Err(Error::NotAllowed(
                    "that history has a change nobody may make",
                ));
            }
        }
        Ok(added)
    }

    /// Add operations that a member sent, if each is one they may take now.
    /// Nothing is added otherwise.
    pub fn accept(&mut self, author: &DeviceId, ops: Vec<SignedOp>) -> Result<()> {
        let mut added = Vec::new();
        let result = ops.into_iter().try_for_each(|op| {
            let id = op.id();
            if self.nodes.contains_key(&id) {
                return Ok(());
            }
            if op.author()? != *author {
                return Err(Error::NotAllowed("that change is someone else's"));
            }
            let before = self.replay();
            self.merge([op])?;
            added.push(id);
            if self.allowed(Some(&before), &id) {
                Ok(())
            } else {
                Err(Error::NotAllowed("you may not make that change"))
            }
        });
        if result.is_err() {
            for id in added {
                self.nodes.remove(&id);
            }
            self.forget();
        }
        result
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
