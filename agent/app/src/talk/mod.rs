//! Permanent chat (spec 03, CHT-1 to CHT-19): what is stored, what is waiting
//! and how it travels between a member's PC and the hosting PC. Nothing here
//! touches the network, so every order of arrival can be tested.
//!
//! In M2 everything goes through the host (D22). A member asks, the host
//! answers, and there is only ever one question outstanding. News is announced
//! with a `Poke`, so that what happened while away and what happens now arrive
//! by the same path.

mod db;
mod sync;
mod view;

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;

use anyhow::{bail, ensure, Context};
use mumo_core::crypto::{self, Hash};
use mumo_core::history::{
    self, BlobRef, ChannelMessage, Content, Envelope, MessageId, Post, Private, Signed,
};
use mumo_core::identity::{check_name, Identity, PersonId};
use mumo_core::membership::{ChannelId, GroupId, Log, State, MAX_MEMBERS, META};
use mumo_core::wire::Head;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

pub use db::Db;
pub use sync::Sync;
pub use view::{mentions, Conversation, MessageView, Picture, Reaction, Reply, Sticker};

/// CHT-14: how much a host holds for people who are away, unless its owner
/// says otherwise.
pub const DEFAULT_HELD_MB: u32 = 900;
/// CHT-10: a person's own limit for direct messages, in days.
pub const DEFAULT_DIRECT_DAYS: u32 = 365;
/// Private chats one member can start in a group.
const MAX_CHATS: i64 = 100;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// How long a host keeps an uploaded picture whose message has not followed.
const FRESH_MS: u64 = 60 * 60 * 1000;
/// Uploaded pictures without a message that a host takes for one group, so
/// that a member cannot fill its disk with them.
const MAX_FRESH: u64 = 100 * 1024 * 1024;

/// A conversation. `Channel` covers "general" and the channels people make.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Conv {
    Channel(ChannelId),
    Direct(PersonId),
    Chat([u8; 16]),
}

impl Conv {
    /// As the client names it.
    pub fn text(&self) -> String {
        match self {
            Self::Channel(id) => format!("c:{}", hex::encode(id)),
            Self::Direct(person) => format!("d:{}", hex::encode(person)),
            Self::Chat(id) => format!("g:{}", hex::encode(id)),
        }
    }

    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let (kind, id) = text.split_once(':').context("that is not a conversation")?;
        let mut long = [0; 32];
        let mut short = [0; 16];
        Ok(match kind {
            "c" => {
                hex::decode_to_slice(id, &mut short)?;
                Self::Channel(short)
            }
            "d" => {
                hex::decode_to_slice(id, &mut long)?;
                Self::Direct(long)
            }
            "g" => {
                hex::decode_to_slice(id, &mut short)?;
                Self::Chat(short)
            }
            _ => bail!("that is not a conversation"),
        })
    }

    pub(crate) fn key(&self) -> Vec<u8> {
        crypto::encode(self)
    }

    pub(crate) fn from_key(bytes: &[u8]) -> anyhow::Result<Self> {
        Ok(crypto::decode(bytes, 64)?)
    }

    pub(crate) fn is_private(&self) -> bool {
        !matches!(self, Self::Channel(_))
    }
}

/// Where a message of ours stands, or that it is someone else's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Received = 0,
    /// Waiting for the host.
    Queued = 1,
    /// CHT-14: the host holds as much as it may.
    HostFull = 2,
    Sent = 3,
    Delivered = 4,
    /// The channel or person is gone.
    Failed = 5,
}

/// What changed, for the client to be told.
#[derive(Debug, Default)]
pub struct Changes {
    /// Rows of messages from others that are new here.
    pub new: BTreeSet<i64>,
    pub updated: BTreeSet<i64>,
    pub gone: BTreeSet<i64>,
    /// Conversations, stickers or pictures of people changed.
    pub lists: bool,
    /// Pictures that have arrived in full.
    pub pictures: Vec<Hash>,
}

impl Changes {
    pub fn add(&mut self, other: Self) {
        self.new.extend(other.new);
        self.updated.extend(other.updated);
        self.gone.extend(other.gone);
        self.lists |= other.lists;
        self.pictures.extend(other.pictures);
    }

    pub fn is_empty(&self) -> bool {
        self.new.is_empty()
            && self.updated.is_empty()
            && self.gone.is_empty()
            && !self.lists
            && self.pictures.is_empty()
    }
}

/// A group's chat on this PC, for one operation.
pub struct Talk<'a> {
    pub db: &'a Db,
    pub log: &'a Log,
    pub me: &'a Identity,
    /// Whether this PC is the host.
    pub hosting: bool,
    /// Unix milliseconds.
    pub now: u64,
}

/// Unix milliseconds that fit the database.
pub(crate) fn stamp(ms: u64) -> i64 {
    i64::try_from(ms).unwrap_or(i64::MAX)
}

impl<'a> Talk<'a> {
    pub(crate) fn c(&self) -> &'a Connection {
        &self.db.0
    }

    pub(crate) fn group(&self) -> GroupId {
        self.log.group()
    }

    /// CHT-15: true the first time an ID is met.
    pub(crate) fn first_time(&self, id: &MessageId) -> anyhow::Result<bool> {
        Ok(self.c().execute(
            "INSERT OR IGNORE INTO seen(grp, id) VALUES (?1, ?2)",
            params![self.group(), id],
        )? == 1)
    }

    pub(crate) fn head(
        &self,
        channel: &ChannelId,
        device: &[u8; 32],
    ) -> anyhow::Result<Option<(u64, MessageId)>> {
        Ok(self
            .c()
            .query_row(
                "SELECT seq, id FROM head WHERE grp = ?1 AND channel = ?2 AND device = ?3",
                params![self.group(), channel, device],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, MessageId>(1)?)),
            )
            .optional()?
            .map(|(seq, id)| (u64::try_from(seq).unwrap_or(0), id)))
    }

    pub(crate) fn set_head(&self, head: &Head) -> anyhow::Result<()> {
        self.c().execute(
            "INSERT INTO head(grp, channel, device, seq, id) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(grp, channel, device) DO UPDATE SET seq = ?4, id = ?5
             WHERE seq < ?4",
            params![
                self.group(),
                head.channel,
                head.device,
                stamp(head.seq),
                head.id
            ],
        )?;
        Ok(())
    }

    /// Whether a conversation exists and this person may write in it.
    fn writable(&self, conv: Conv, state: &State) -> anyhow::Result<()> {
        let me = self.me.person_id();
        ensure!(state.members.contains_key(&me), "you are not in this group");
        match conv {
            Conv::Channel(channel) => {
                ensure!(state.has_channel(&channel), "that channel no longer exists");
            }
            Conv::Direct(person) => {
                ensure!(person != me, "that is you");
                ensure!(
                    state.members.contains_key(&person),
                    "that person is no longer in the group"
                );
            }
            Conv::Chat(_) => {
                let members = self.chat_members(conv)?;
                ensure!(members.contains(&me), "you are not in that chat");
            }
        }
        Ok(())
    }

    pub(crate) fn chat_members(&self, conv: Conv) -> anyhow::Result<Vec<PersonId>> {
        let bytes: Option<Vec<u8>> = self
            .c()
            .query_row(
                "SELECT members FROM chat WHERE grp = ?1 AND conv = ?2",
                params![self.group(), conv.key()],
                |r| r.get(0),
            )
            .optional()?;
        let bytes = bytes.context("that chat is not known here")?;
        Ok(crypto::decode(&bytes, 4096)?)
    }

    pub(crate) fn save_chat(
        &self,
        conv: Conv,
        name: &str,
        members: &[PersonId],
    ) -> anyhow::Result<()> {
        self.c().execute(
            "INSERT OR IGNORE INTO chat(grp, conv, name, members) VALUES (?1, ?2, ?3, ?4)",
            params![
                self.group(),
                conv.key(),
                name,
                crypto::encode(&members.to_vec())
            ],
        )?;
        Ok(())
    }

    /// Open a direct conversation, so that it is listed before anything is said.
    pub fn open_direct(&self, person: PersonId) -> anyhow::Result<Conv> {
        let conv = Conv::Direct(person);
        self.writable(conv, &self.log.state())?;
        self.save_chat(conv, "", &[self.me.person_id(), person])?;
        Ok(conv)
    }

    /// CHT-6: a private chat among a few members.
    pub fn start_chat(&self, name: &str, others: &[PersonId]) -> anyhow::Result<Conv> {
        check_name(name)
            .ok()
            .context("give the chat a short name")?;
        let state = self.log.state();
        let me = self.me.person_id();
        let mut members: Vec<PersonId> = others.iter().copied().filter(|p| *p != me).collect();
        members.sort_unstable();
        members.dedup();
        ensure!(!members.is_empty(), "choose at least one other person");
        ensure!(
            members.iter().all(|p| state.members.contains_key(p)) && members.len() < MAX_MEMBERS,
            "everyone in the chat has to be in the group"
        );
        members.push(me);
        let count: i64 = self.c().query_row(
            "SELECT count(*) FROM chat WHERE grp = ?1",
            params![self.group()],
            |r| r.get(0),
        )?;
        ensure!(count < MAX_CHATS, "too many private chats");
        let conv = Conv::Chat(crypto::random());
        self.save_chat(conv, name, &members)?;
        Ok(conv)
    }

    fn private(&self, conv: Conv) -> anyhow::Result<Private> {
        Ok(match conv {
            Conv::Direct(person) => Private::Direct(person),
            Conv::Chat(id) => {
                let name: String = self.c().query_row(
                    "SELECT name FROM chat WHERE grp = ?1 AND conv = ?2",
                    params![self.group(), conv.key()],
                    |r| r.get(0),
                )?;
                Private::Chat {
                    id,
                    name,
                    members: self.chat_members(conv)?,
                }
            }
            Conv::Channel(_) => bail!("a channel is not private"),
        })
    }

    pub(crate) fn has_blob(&self, id: &Hash) -> anyhow::Result<bool> {
        Ok(self
            .c()
            .query_row(
                "SELECT 1 FROM blob WHERE grp = ?1 AND id = ?2",
                params![self.group(), id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub(crate) fn save_blob(&self, id: &Hash, data: &[u8], waiting: bool) -> anyhow::Result<()> {
        self.c().execute(
            "INSERT INTO blob(grp, id, data, waiting) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(grp, id) DO UPDATE SET waiting = min(waiting, ?4)",
            params![self.group(), id, data, waiting],
        )?;
        Ok(())
    }

    /// The bytes of a picture, decrypted, if it is here.
    pub fn picture(&self, blob: &BlobRef) -> anyhow::Result<Option<Vec<u8>>> {
        let data: Option<Vec<u8>> = self
            .c()
            .query_row(
                "SELECT data FROM blob WHERE grp = ?1 AND id = ?2",
                params![self.group(), blob.id],
                |r| r.get(0),
            )
            .optional()?;
        data.map(|d| history::open_picture(blob, &d).map_err(Into::into))
            .transpose()
    }

    /// Say something, or edit, delete or react. It is stored at once and signed
    /// and sealed by `flush`.
    pub fn queue(
        &self,
        conv: Conv,
        post: Post,
        picture: Option<Vec<u8>>,
    ) -> anyhow::Result<Changes> {
        let mut changes = Changes::default();
        post.check().context("that is too long")?;
        let state = self.log.state();
        let news = post.content.is_group_news();
        ensure!(
            news == (conv == Conv::Channel(META)),
            "that cannot be posted there"
        );
        self.writable(conv, &state)?;
        if matches!(post.content, Content::StickerAdd { .. }) {
            ensure!(state.custom_stickers, "custom stickers are turned off here");
        }
        if let (Some(reference), Some(data)) = (post.content.picture(), &picture) {
            ensure!(
                history::blob_id(data) == reference.id,
                "the picture does not match"
            );
            self.save_blob(&reference.id, data, false)?;
            if !self.hosting {
                self.c().execute(
                    "INSERT OR IGNORE INTO upload(grp, id, waiting) VALUES (?1, ?2, ?3)",
                    params![self.group(), reference.id, conv.is_private()],
                )?;
            }
        }
        let mut message = None;
        if post.content.is_message() {
            self.c().execute(
                "INSERT INTO message(grp, conv, sender, sent, arrived, post, state, picture)
                 VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7)",
                params![
                    self.group(),
                    conv.key(),
                    self.me.person_id(),
                    stamp(self.now),
                    crypto::encode(&post),
                    Delivery::Queued as i64,
                    post.content.picture().map(|p| p.id),
                ],
            )?;
            let row = self.c().last_insert_rowid();
            changes.updated.insert(row);
            message = Some(row);
        }
        if news {
            // Our own picture shows here at once.
            self.apply_news(&self.me.person_id(), None, self.now, &post, &mut changes)?;
        }
        self.c().execute(
            "INSERT INTO queued(grp, conv, post, sent, message) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                self.group(),
                conv.key(),
                crypto::encode(&post),
                stamp(self.now),
                message
            ],
        )?;
        Ok(changes)
    }

    /// Change or remove a message that is still waiting here.
    pub fn amend_queued(&self, row: i64, text: Option<&str>) -> anyhow::Result<Changes> {
        let mut changes = Changes::default();
        let (entry, post): (i64, Vec<u8>) = self
            .c()
            .query_row(
                "SELECT row, post FROM queued WHERE grp = ?1 AND message = ?2",
                params![self.group(), row],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .context("that message has already been sent")?;
        let mut post: Post = crypto::decode(&post, 64 * 1024)?;
        if let Some(text) = text {
            match &mut post.content {
                Content::Text(old) => text.clone_into(old),
                Content::Picture { caption, .. } => text.clone_into(caption),
                _ => bail!("that cannot be edited"),
            }
            post.check().context("that is too long")?;
            let post = crypto::encode(&post);
            self.c().execute(
                "UPDATE queued SET post = ?1 WHERE row = ?2",
                params![post, entry],
            )?;
            self.c().execute(
                "UPDATE message SET post = ?1 WHERE row = ?2",
                params![post, row],
            )?;
            changes.updated.insert(row);
        } else {
            self.c()
                .execute("DELETE FROM queued WHERE row = ?1", params![entry])?;
            self.c()
                .execute("DELETE FROM message WHERE row = ?1", params![row])?;
            changes.gone.insert(row);
        }
        Ok(changes)
    }

    /// A setting of this PC's, not of a group.
    pub fn setting(&self, name: &str, otherwise: u32) -> anyhow::Result<u32> {
        Ok(self
            .c()
            .query_row(
                "SELECT value FROM setting WHERE name = ?1",
                params![name],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(otherwise))
    }

    fn set(&self, name: &str, value: u32) -> anyhow::Result<()> {
        self.c().execute(
            "INSERT INTO setting(name, value) VALUES (?1, ?2)
             ON CONFLICT(name) DO UPDATE SET value = ?2",
            params![name, value],
        )?;
        Ok(())
    }

    /// CHT-14, in megabytes.
    pub fn held_limit_mb(&self) -> anyhow::Result<u32> {
        self.setting("held_limit_mb", DEFAULT_HELD_MB)
    }

    pub fn set_held_limit(&self, megabytes: u32) -> anyhow::Result<()> {
        self.set("held_limit_mb", megabytes)
    }

    pub(crate) fn held_limit(&self) -> anyhow::Result<u64> {
        Ok(u64::from(self.held_limit_mb()?) * 1024 * 1024)
    }

    /// CHT-10: this person's limit for direct messages.
    pub fn direct_days(&self) -> anyhow::Result<u32> {
        self.setting("direct_days", DEFAULT_DIRECT_DAYS)
    }

    pub fn set_direct_days(&self, days: u32) -> anyhow::Result<()> {
        self.set("direct_days", days)
    }

    /// Sign and seal everything waiting, now that the group is up to date.
    pub fn flush(&self) -> anyhow::Result<Changes> {
        let mut changes = Changes::default();
        type Queued = (i64, Vec<u8>, Vec<u8>, i64, Option<i64>);
        let waiting: Vec<Queued> = self
            .c()
            .prepare(
                "SELECT row, conv, post, sent, message FROM queued WHERE grp = ?1 ORDER BY row",
            )?
            .query_map(params![self.group()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<_, _>>()?;
        for (entry, conv, post, sent, message) in waiting {
            let conv = Conv::from_key(&conv)?;
            let post: Post = crypto::decode(&post, 64 * 1024)?;
            let sent = u64::try_from(sent).unwrap_or(0);
            if self.writable(conv, &self.log.state()).is_ok() {
                self.send_one(conv, &post, sent, message, &mut changes)?;
            } else if let Some(row) = message {
                self.set_delivery(row, Delivery::Failed, &mut changes)?;
            }
            self.c()
                .execute("DELETE FROM queued WHERE row = ?1", params![entry])?;
        }
        if self.hosting {
            self.hold_own(&mut changes)?;
        }
        Ok(changes)
    }

    fn send_one(
        &self,
        conv: Conv,
        post: &Post,
        sent: u64,
        message: Option<i64>,
        changes: &mut Changes,
    ) -> anyhow::Result<()> {
        let me = self.me.person_id();
        match conv {
            Conv::Channel(channel) => {
                let previous = self.head(&channel, &self.me.device_id())?;
                let wire =
                    history::write_channel(self.log, self.me, channel, previous, sent, post)?;
                let header = wire.header()?;
                let id = wire.id();
                self.keep_wire(&wire, &header)?;
                self.first_time(&id)?;
                if let Some(row) = message {
                    let state = if self.hosting {
                        Delivery::Sent
                    } else {
                        Delivery::Queued
                    };
                    self.c().execute(
                        "UPDATE message SET id = ?1, state = ?2 WHERE row = ?3",
                        params![id, state as i64, row],
                    )?;
                    changes.updated.insert(row);
                } else if !post.content.is_group_news() {
                    self.apply_effect(conv, &id, &me, sent, post, changes)?;
                } else {
                    self.apply_news(&me, Some(id), sent, post, changes)?;
                }
            }
            Conv::Direct(_) | Conv::Chat(_) => {
                let chat = self.private(conv)?;
                let state = self.log.state();
                let recipients: Vec<PersonId> = Signed::recipients(&chat, &me)
                    .into_iter()
                    .filter(|p| state.members.contains_key(p))
                    .collect();
                let signed = history::sign_private(self.log, self.me, chat, sent, post.clone())?;
                let id = signed.id();
                self.first_time(&id)?;
                for recipient in &recipients {
                    let envelope = signed.seal(self.log, *recipient)?;
                    self.c().execute(
                        "INSERT INTO unsent(grp, envelope, message, recipient, bytes, picture)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            self.group(),
                            envelope.id,
                            message.unwrap_or(0),
                            recipient,
                            crypto::encode(&envelope),
                            post.content.picture().map(|p| p.id),
                        ],
                    )?;
                }
                if let Some(row) = message {
                    let state = if recipients.is_empty() {
                        Delivery::Delivered
                    } else if self.hosting {
                        Delivery::Sent
                    } else {
                        Delivery::Queued
                    };
                    self.c().execute(
                        "UPDATE message SET id = ?1, state = ?2 WHERE row = ?3",
                        params![id, state as i64, row],
                    )?;
                    changes.updated.insert(row);
                } else {
                    self.apply_effect(conv, &id, &me, sent, post, changes)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn set_delivery(
        &self,
        row: i64,
        state: Delivery,
        changes: &mut Changes,
    ) -> anyhow::Result<()> {
        let changed = self.c().execute(
            "UPDATE message SET state = ?1 WHERE row = ?2 AND grp = ?3 AND state != ?1",
            params![state as i64, row, self.group()],
        )?;
        if changed > 0 {
            changes.updated.insert(row);
        }
        Ok(())
    }

    pub(crate) fn keep_wire(
        &self,
        message: &ChannelMessage,
        header: &history::Header,
    ) -> anyhow::Result<()> {
        self.c().execute(
            "INSERT OR IGNORE INTO wire(grp, channel, device, seq, id, key, sent, bytes, picture)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                self.group(),
                header.channel,
                header.device,
                stamp(header.seq),
                message.id(),
                header.key,
                stamp(header.sent),
                crypto::encode(message),
                header.blobs.first(),
            ],
        )?;
        self.set_head(&Head {
            channel: header.channel,
            device: header.device,
            seq: header.seq,
            id: message.id(),
        })
    }

    /// Check and store a channel message from elsewhere. False if refused.
    pub(crate) fn apply_channel(
        &self,
        message: &ChannelMessage,
        changes: &mut Changes,
    ) -> anyhow::Result<bool> {
        let Ok(header) = message.header() else {
            return Ok(false);
        };
        let state = self.log.state();
        if header.group != self.group() || !state.has_channel(&header.channel) {
            return Ok(false);
        }
        let Some((sender, _)) = self.log.person_ever(&header.device) else {
            return Ok(false);
        };
        let id = message.id();
        // CHT-3: in order, and linked. A gap is allowed: old messages expire.
        if let Some((seq, last)) = self.head(&header.channel, &header.device)? {
            if header.seq <= seq || (header.seq == seq + 1 && header.previous != last) {
                return Ok(false);
            }
        }
        let post = match message.read(self.log, self.me) {
            Ok((_, post)) => Some(post),
            // Written under a key from before we joined.
            Err(mumo_core::Error::Decrypt) => None,
            Err(_) => return Ok(false),
        };
        self.keep_wire(message, &header)?;
        if let Some(post) = post {
            if self.first_time(&id)? {
                let conv = Conv::Channel(header.channel);
                // A sender's clock that runs ahead does not put them last.
                let sent = header.sent.min(self.now);
                self.apply_post(conv, &id, &sender, sent, &post, changes)?;
            }
        }
        Ok(true)
    }

    /// Open and store a sealed message. True also for one seen before, so that
    /// it is acknowledged again.
    pub(crate) fn apply_envelope(
        &self,
        envelope: &Envelope,
        changes: &mut Changes,
    ) -> anyhow::Result<bool> {
        let Ok(opened) = history::open_envelope(self.log, self.me, envelope) else {
            return Ok(false);
        };
        if !self.first_time(&opened.id)? {
            return Ok(true);
        }
        let me = self.me.person_id();
        let conv = match &opened.chat {
            Private::Direct(to) => {
                let other = if opened.from == me { *to } else { opened.from };
                self.save_chat(Conv::Direct(other), "", &[me, other])?;
                Conv::Direct(other)
            }
            Private::Chat { id, name, members } => {
                let conv = Conv::Chat(*id);
                self.save_chat(conv, name, members)?;
                // Only those it was started with may speak in it.
                if !self.chat_members(conv)?.contains(&opened.from) {
                    return Ok(true);
                }
                conv
            }
        };
        changes.lists = true;
        let sent = opened.sent.min(self.now);
        self.apply_post(conv, &opened.id, &opened.from, sent, &opened.post, changes)?;
        Ok(true)
    }

    fn apply_post(
        &self,
        conv: Conv,
        id: &MessageId,
        sender: &PersonId,
        sent: u64,
        post: &Post,
        changes: &mut Changes,
    ) -> anyhow::Result<()> {
        if let Some(picture) = post.content.picture() {
            if !self.has_blob(&picture.id)? {
                self.c().execute(
                    "INSERT OR IGNORE INTO wanted(grp, id) VALUES (?1, ?2)",
                    params![self.group(), picture.id],
                )?;
            }
        }
        if post.content.is_group_news() {
            return self.apply_news(sender, Some(*id), sent, post, changes);
        }
        if !post.content.is_message() {
            return self.apply_effect(conv, id, sender, sent, post, changes);
        }
        self.c().execute(
            "INSERT OR IGNORE INTO message(grp, conv, id, sender, sent, arrived, post, state, picture)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8)",
            params![
                self.group(),
                conv.key(),
                id,
                sender,
                stamp(sent),
                stamp(self.now),
                crypto::encode(post),
                post.content.picture().map(|p| p.id),
            ],
        )?;
        let row = self.c().last_insert_rowid();
        if sender == &self.me.person_id() {
            changes.updated.insert(row);
        } else {
            changes.new.insert(row);
        }
        // A deletion may have got here first.
        let deleted: bool = self.c().query_row(
            "SELECT count(*) > 0 FROM effect WHERE grp = ?1 AND target = ?2 AND conv = ?3
             AND post = ?4 AND (actor = ?5 OR (by_admin AND ?6))",
            params![
                self.group(),
                id,
                conv.key(),
                crypto::encode(&deletion(*id)),
                sender,
                !conv.is_private()
            ],
            |r| r.get(0),
        )?;
        if deleted {
            self.wipe(row, id, changes)?;
        }
        Ok(())
    }

    /// CHT-17 and CHT-18: edits, deletions and reactions.
    fn apply_effect(
        &self,
        conv: Conv,
        id: &MessageId,
        actor: &PersonId,
        sent: u64,
        post: &Post,
        changes: &mut Changes,
    ) -> anyhow::Result<()> {
        let target = match &post.content {
            Content::Edit { target, .. }
            | Content::Delete { target }
            | Content::React { target, .. } => *target,
            _ => return Ok(()),
        };
        let admin = self.log.state().is_admin(actor);
        // Kept in one form for deletions, so that they are found later.
        let stored = match &post.content {
            Content::Delete { .. } => crypto::encode(&deletion(target)),
            _ => crypto::encode(post),
        };
        self.c().execute(
            "INSERT OR IGNORE INTO effect(grp, conv, id, target, actor, sent, by_admin, post)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                self.group(),
                conv.key(),
                id,
                target,
                actor,
                stamp(sent),
                admin,
                stored
            ],
        )?;
        let found: Option<(i64, PersonId)> = self
            .c()
            .query_row(
                "SELECT row, sender FROM message WHERE grp = ?1 AND id = ?2 AND conv = ?3",
                params![self.group(), target, conv.key()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((row, sender)) = found {
            changes.updated.insert(row);
            if matches!(post.content, Content::Delete { .. })
                && (sender == *actor || (admin && !conv.is_private()))
            {
                self.wipe(row, &target, changes)?;
            }
        }
        Ok(())
    }

    /// Remove what a deleted message said from this PC.
    fn wipe(&self, row: i64, id: &MessageId, changes: &mut Changes) -> anyhow::Result<()> {
        let empty = crypto::encode(&Post::text("-"));
        self.c().execute(
            "UPDATE message SET post = ?1, deleted = 1, picture = NULL WHERE row = ?2",
            params![empty, row],
        )?;
        self.c().execute(
            "DELETE FROM wire WHERE grp = ?1 AND (id = ?2 OR id IN
             (SELECT id FROM effect WHERE grp = ?1 AND target = ?2 AND post != ?3))",
            params![self.group(), id, crypto::encode(&deletion(*id))],
        )?;
        self.c().execute(
            "DELETE FROM effect WHERE grp = ?1 AND target = ?2 AND post != ?3",
            params![self.group(), id, crypto::encode(&deletion(*id))],
        )?;
        self.drop_orphans()?;
        changes.updated.insert(row);
        Ok(())
    }

    /// Avatars and stickers (CHT-12, CHT-19).
    fn apply_news(
        &self,
        sender: &PersonId,
        id: Option<MessageId>,
        sent: u64,
        post: &Post,
        changes: &mut Changes,
    ) -> anyhow::Result<()> {
        let state = self.log.state();
        match &post.content {
            Content::Avatar(picture) => {
                self.c().execute(
                    "INSERT INTO avatar(grp, person, sent, picture) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(grp, person) DO UPDATE SET sent = ?3, picture = ?4
                     WHERE sent <= ?3",
                    params![
                        self.group(),
                        sender,
                        stamp(sent),
                        picture.as_ref().map(crypto::encode)
                    ],
                )?;
            }
            Content::StickerAdd { name, picture } => {
                // Its ID comes with sealing; until then it is not listed.
                let Some(id) = id else { return Ok(()) };
                if !state.custom_stickers {
                    return Ok(());
                }
                self.c().execute(
                    "INSERT OR IGNORE INTO sticker(grp, id, name, adder, picture)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![self.group(), id, name, sender, crypto::encode(picture)],
                )?;
            }
            Content::StickerRemove { target } => {
                self.c().execute(
                    "UPDATE sticker SET removed = 1 WHERE grp = ?1 AND id = ?2
                     AND (adder = ?3 OR ?4)",
                    params![self.group(), target, sender, state.is_admin(sender)],
                )?;
            }
            _ => return Ok(()),
        }
        changes.lists = true;
        Ok(())
    }

    /// CHT-12: choose this person's picture, for this group only or for all.
    /// `None` removes the choice.
    pub fn set_profile(&self, this_group: bool, picture: Option<&[u8]>) -> anyhow::Result<()> {
        let group = if this_group { self.group() } else { [0; 32] };
        match picture {
            Some(data) => self.c().execute(
                "INSERT INTO profile(grp, data) VALUES (?1, ?2)
                 ON CONFLICT(grp) DO UPDATE SET data = ?2",
                params![group, data],
            )?,
            None => self
                .c()
                .execute("DELETE FROM profile WHERE grp = ?1", params![group])?,
        };
        Ok(())
    }

    /// The picture chosen for this group, and whether only for this one.
    pub fn profile(&self) -> anyhow::Result<Option<(Vec<u8>, bool)>> {
        for (group, only) in [(self.group(), true), ([0; 32], false)] {
            let data: Option<Vec<u8>> = self
                .c()
                .query_row(
                    "SELECT data FROM profile WHERE grp = ?1",
                    params![group],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(data) = data {
                return Ok(Some((data, only)));
            }
        }
        Ok(None)
    }

    /// Tell the group about this person's picture, if it has not the one
    /// chosen. The chosen bytes are square PNGs made by this app.
    pub fn publish_profile(&self) -> anyhow::Result<Changes> {
        let wanted = self.profile()?.map(|p| p.0);
        let shown = self
            .avatars()?
            .into_iter()
            .find(|(person, _)| *person == self.me.person_id());
        let shown = match &shown {
            Some((_, blob)) => self.picture(blob)?,
            None => None,
        };
        if wanted == shown {
            return Ok(Changes::default());
        }
        let (reference, sealed) = match wanted {
            Some(data) => {
                let (blob, sealed) =
                    history::seal_picture(&data, history::PictureKind::Png, 256, 256)?;
                (Some(blob), Some(sealed))
            }
            None => (None, None),
        };
        let post = Post {
            reply_to: None,
            mentions: Vec::new(),
            content: Content::Avatar(reference),
        };
        self.queue(Conv::Channel(META), post, sealed)
    }

    /// Uploads made before this have had their time.
    pub(crate) fn stale(&self) -> i64 {
        stamp(self.now.saturating_sub(FRESH_MS))
    }

    /// A message that shows these pictures is here.
    pub(crate) fn pictures_shown(&self, pictures: &[Hash]) -> anyhow::Result<()> {
        for id in pictures {
            self.c().execute(
                "UPDATE blob SET fresh = 0 WHERE grp = ?1 AND id = ?2",
                params![self.group(), id],
            )?;
        }
        Ok(())
    }

    /// Forget pictures that nothing refers to any more.
    pub(crate) fn drop_orphans(&self) -> anyhow::Result<()> {
        let mut kept: Vec<Hash> = Vec::new();
        for query in [
            "SELECT picture FROM message WHERE grp = ?1 AND picture IS NOT NULL",
            "SELECT picture FROM wire WHERE grp = ?1 AND picture IS NOT NULL",
            "SELECT picture FROM held WHERE grp = ?1 AND picture IS NOT NULL",
            "SELECT picture FROM unsent WHERE grp = ?1 AND picture IS NOT NULL",
        ] {
            let mut statement = self.c().prepare(query)?;
            let rows = statement.query_map(params![self.group()], |r| r.get(0))?;
            for id in rows {
                kept.push(id?);
            }
        }
        for query in [
            "SELECT picture FROM avatar WHERE grp = ?1 AND picture IS NOT NULL",
            "SELECT picture FROM sticker WHERE grp = ?1 AND NOT removed",
        ] {
            let mut statement = self.c().prepare(query)?;
            let rows = statement.query_map(params![self.group()], |r| r.get::<_, Vec<u8>>(0))?;
            for blob in rows {
                kept.push(crypto::decode::<BlobRef>(&blob?, 256)?.id);
            }
        }
        for query in ["SELECT post FROM queued WHERE grp = ?1"] {
            let mut statement = self.c().prepare(query)?;
            let rows = statement.query_map(params![self.group()], |r| r.get::<_, Vec<u8>>(0))?;
            for post in rows {
                let post: Post = crypto::decode(&post?, 64 * 1024)?;
                kept.extend(post.content.picture().map(|p| p.id));
            }
        }
        // Pictures a host was just given stay until their message is here.
        let all: Vec<Hash> = self
            .c()
            .prepare("SELECT id FROM blob WHERE grp = ?1 AND fresh < ?2")?
            .query_map(params![self.group(), self.stale()], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let kept: BTreeSet<Hash> = kept.into_iter().collect();
        for id in all.into_iter().filter(|id| !kept.contains(id)) {
            self.c().execute(
                "DELETE FROM blob WHERE grp = ?1 AND id = ?2",
                params![self.group(), id],
            )?;
            self.c().execute(
                "DELETE FROM upload WHERE grp = ?1 AND id = ?2",
                params![self.group(), id],
            )?;
        }
        Ok(())
    }

    /// CHT-10: remove what is past its time. Nothing waiting to be delivered
    /// expires, and neither does a channel's pictures of people and stickers.
    pub fn expire(&self, direct_days: u32) -> anyhow::Result<Changes> {
        let mut changes = Changes::default();
        let group_days = self.log.state().history_days;
        for (days, direct) in [(group_days, false), (direct_days, true)] {
            if days == 0 {
                continue;
            }
            let cutoff = stamp(self.now.saturating_sub(u64::from(days) * DAY_MS));
            let old: Vec<(i64, Vec<u8>)> = self
                .c()
                .prepare(
                    "SELECT row, conv FROM message WHERE grp = ?1 AND min(sent, arrived) < ?2
                     AND state NOT IN (1, 2)
                     AND row NOT IN (SELECT message FROM unsent WHERE grp = ?1)",
                )?
                .query_map(params![self.group(), cutoff], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect::<Result<_, _>>()?;
            for (row, conv) in old {
                if matches!(Conv::from_key(&conv)?, Conv::Direct(_)) == direct {
                    self.c()
                        .execute("DELETE FROM message WHERE row = ?1", params![row])?;
                    changes.gone.insert(row);
                }
            }
            if !direct {
                self.c().execute(
                    "DELETE FROM wire WHERE grp = ?1 AND sent < ?2 AND channel != ?3",
                    params![self.group(), cutoff, META],
                )?;
            }
        }
        self.c().execute(
            "DELETE FROM effect WHERE grp = ?1 AND target NOT IN
             (SELECT id FROM message WHERE grp = ?1 AND id IS NOT NULL) AND sent < ?2",
            params![
                self.group(),
                stamp(
                    self.now
                        .saturating_sub(u64::from(group_days.max(1)) * DAY_MS)
                )
            ],
        )?;
        // Uploads that were never finished.
        self.c().execute(
            "DELETE FROM partial WHERE grp = ?1 AND fresh > 0 AND fresh < ?2",
            params![self.group(), self.stale()],
        )?;
        self.drop_orphans()?;
        Ok(changes)
    }

    /// Act on a change to the group: forget what was waiting for people who are
    /// gone (CHT-13).
    pub fn members_changed(&self) -> anyhow::Result<Changes> {
        let mut changes = Changes::default();
        let state = self.log.state();
        for table_column in [
            ("held", "recipient"),
            ("receipt", "owner"),
            ("unsent", "recipient"),
        ] {
            let (table, column) = table_column;
            let people: Vec<PersonId> = self
                .c()
                .prepare(&format!(
                    "SELECT DISTINCT {column} FROM {table} WHERE grp = ?1"
                ))?
                .query_map(params![self.group()], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            for person in people {
                if state.members.contains_key(&person) {
                    continue;
                }
                if table == "unsent" {
                    let rows: Vec<i64> = self
                        .c()
                        .prepare("SELECT message FROM unsent WHERE grp = ?1 AND recipient = ?2")?
                        .query_map(params![self.group(), person], |r| r.get(0))?
                        .collect::<Result<_, _>>()?;
                    for row in rows {
                        self.set_delivery(row, Delivery::Failed, &mut changes)?;
                    }
                }
                self.c().execute(
                    &format!("DELETE FROM {table} WHERE grp = ?1 AND {column} = ?2"),
                    params![self.group(), person],
                )?;
            }
        }
        self.drop_orphans()?;
        changes.lists = true;
        Ok(changes)
    }
}

/// The one form in which a deletion is kept.
fn deletion(target: MessageId) -> Post {
    Post {
        reply_to: None,
        mentions: Vec::new(),
        content: Content::Delete { target },
    }
}
