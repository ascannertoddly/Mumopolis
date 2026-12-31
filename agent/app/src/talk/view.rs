//! What the client is shown: conversations, messages and stickers. Names and
//! text come from other people and are treated as plain text (SEC-11).

use std::collections::BTreeMap;

use mumo_core::crypto::{self, Hash};
use mumo_core::history::{BlobRef, Content, MessageId, PictureKind, Post};
use mumo_core::identity::PersonId;
use mumo_core::membership::{State, GENERAL};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use super::{Conv, Delivery, Talk};

#[derive(Debug, Clone, Serialize)]
pub struct Picture {
    pub id: String,
    pub width: u16,
    pub height: u16,
    pub animated: bool,
    /// Whether it is on this PC yet.
    pub available: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Reaction {
    pub emoji: String,
    pub count: u32,
    pub mine: bool,
    pub names: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Reply {
    pub name: String,
    pub text: String,
}

#[derive(Clone, Serialize)]
pub struct MessageView {
    pub conversation: String,
    pub row: i64,
    /// Empty while the message waits to be sent.
    pub id: String,
    pub from: String,
    pub name: String,
    pub sent: u64,
    /// "text", "picture" or "sticker".
    pub kind: &'static str,
    pub text: String,
    pub picture: Option<Picture>,
    pub reply: Option<Reply>,
    pub mine: bool,
    pub mentions_me: bool,
    pub edited: bool,
    pub deleted: bool,
    pub reactions: Vec<Reaction>,
    /// Of our own: "queued", "host_full", "sent", "delivered" or "failed".
    pub state: &'static str,
    pub can_delete: bool,
}

/// Message text is never logged, so this says only which message it is.
impl std::fmt::Debug for MessageView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MessageView(row {})", self.row)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Conversation {
    pub conversation: String,
    /// "channel", "direct" or "private".
    pub kind: &'static str,
    pub name: String,
    pub members: Vec<String>,
    pub unread: u32,
    /// Unread messages that mention this person.
    pub mentions: u32,
    /// Whether this person may rename or delete the channel.
    pub can_change: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Sticker {
    pub id: String,
    pub name: String,
    pub picture: Picture,
    pub can_remove: bool,
}

/// CHT-18: who a text mentions, by "@name".
pub fn mentions(text: &str, state: &State) -> Vec<PersonId> {
    let text = text.to_lowercase();
    state
        .members
        .iter()
        .filter(|(_, member)| {
            let wanted = format!("@{}", member.name.to_lowercase());
            text.match_indices(&wanted).any(|(at, _)| {
                !text[at + wanted.len()..]
                    .chars()
                    .next()
                    .is_some_and(char::is_alphanumeric)
            })
        })
        .map(|(person, _)| *person)
        .collect()
}

/// A line of a message, short enough to quote.
fn snippet(post: &Post) -> String {
    let text = match &post.content {
        Content::Text(text) => text,
        Content::Picture { caption, .. } if !caption.is_empty() => caption,
        Content::Picture { .. } => "Picture",
        Content::Sticker(_) => "Sticker",
        _ => "",
    };
    let line = text.lines().next().unwrap_or_default();
    let mut short: String = line.chars().take(80).collect();
    if short.len() < line.len() {
        short.push('…');
    }
    short
}

struct Stored {
    row: i64,
    conv: Conv,
    id: Option<MessageId>,
    sender: PersonId,
    sent: i64,
    post: Post,
    state: i64,
    deleted: bool,
}

const COLUMNS: &str = "row, conv, id, sender, sent, post, state, deleted";

impl Talk<'_> {
    pub(crate) fn name_of(&self, state: &State, person: &PersonId) -> String {
        if let Some(member) = state.members.get(person) {
            return member.name.clone();
        }
        self.log
            .name_ever(person)
            .map_or_else(|| "Someone".to_owned(), |name| format!("{name} (left)"))
    }

    pub(crate) fn picture_info(&self, blob: &BlobRef) -> anyhow::Result<Picture> {
        Ok(Picture {
            id: hex::encode(blob.id),
            width: blob.width,
            height: blob.height,
            animated: blob.kind == PictureKind::Gif,
            available: self.has_blob(&blob.id)?,
        })
    }

    fn rows(&self, clause: &str, values: impl rusqlite::Params) -> anyhow::Result<Vec<Stored>> {
        let mut statement = self
            .c()
            .prepare(&format!("SELECT {COLUMNS} FROM message WHERE {clause}"))?;
        let rows = statement.query_map(values, |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, Option<MessageId>>(2)?,
                r.get::<_, PersonId>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, Vec<u8>>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, bool>(7)?,
            ))
        })?;
        rows.map(|row| {
            let (row, conv, id, sender, sent, post, state, deleted) = row?;
            Ok(Stored {
                row,
                conv: Conv::from_key(&conv)?,
                id,
                sender,
                sent,
                post: crypto::decode(&post, 64 * 1024)?,
                state,
                deleted,
            })
        })
        .collect()
    }

    fn show(&self, state: &State, stored: Stored) -> anyhow::Result<MessageView> {
        let me = self.me.person_id();
        let mine = stored.sender == me;
        let channel = !stored.conv.is_private();
        let mut post = stored.post;
        let mut edited = false;
        // (person, emoji) to whether it is on.
        let mut reactions: BTreeMap<(String, PersonId), bool> = BTreeMap::new();
        if let Some(id) = stored.id.filter(|_| !stored.deleted) {
            let mut statement = self.c().prepare(
                "SELECT actor, post FROM effect WHERE grp = ?1 AND target = ?2 AND conv = ?3
                 ORDER BY sent, rowid",
            )?;
            let rows = statement.query_map(params![self.group(), id, stored.conv.key()], |r| {
                Ok((r.get::<_, PersonId>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?;
            for row in rows {
                let (actor, effect) = row?;
                let effect: Post = crypto::decode(&effect, 64 * 1024)?;
                match effect.content {
                    // CHT-17: only the author changes what a message says.
                    Content::Edit { text, .. } if actor == stored.sender => {
                        match &mut post.content {
                            Content::Text(old) => *old = text,
                            Content::Picture { caption, .. } => *caption = text,
                            _ => continue,
                        }
                        post.mentions = effect.mentions;
                        edited = true;
                    }
                    Content::React { emoji, on, .. } => {
                        reactions.insert((emoji, actor), on);
                    }
                    _ => {}
                }
            }
        }
        let mut shown: Vec<Reaction> = Vec::new();
        for ((emoji, person), _) in reactions.into_iter().filter(|(_, on)| *on) {
            let name = self.name_of(state, &person);
            match shown.iter_mut().find(|r| r.emoji == emoji) {
                Some(reaction) => {
                    reaction.count += 1;
                    reaction.mine |= person == me;
                    reaction.names.push(name);
                }
                None => shown.push(Reaction {
                    emoji,
                    count: 1,
                    mine: person == me,
                    names: vec![name],
                }),
            }
        }
        let reply = match post.reply_to {
            Some(target) => {
                let found = self
                    .rows(
                        "grp = ?1 AND id = ?2 AND conv = ?3",
                        params![self.group(), target, stored.conv.key()],
                    )?
                    .pop();
                Some(match found {
                    Some(quoted) if !quoted.deleted => Reply {
                        name: self.name_of(state, &quoted.sender),
                        text: snippet(&quoted.post),
                    },
                    _ => Reply {
                        name: String::new(),
                        text: "a message that is no longer here".to_owned(),
                    },
                })
            }
            None => None,
        };
        let (kind, text, picture) = match &post.content {
            _ if stored.deleted => ("text", String::new(), None),
            Content::Picture { picture, caption } => (
                "picture",
                caption.clone(),
                Some(self.picture_info(picture)?),
            ),
            Content::Sticker(picture) => {
                ("sticker", String::new(), Some(self.picture_info(picture)?))
            }
            Content::Text(text) => ("text", text.clone(), None),
            _ => ("text", String::new(), None),
        };
        let delivery = match stored.state {
            x if x == Delivery::Queued as i64 => "queued",
            x if x == Delivery::HostFull as i64 => "host_full",
            x if x == Delivery::Sent as i64 => "sent",
            x if x == Delivery::Delivered as i64 => "delivered",
            x if x == Delivery::Failed as i64 => "failed",
            _ => "",
        };
        Ok(MessageView {
            conversation: stored.conv.text(),
            row: stored.row,
            id: stored.id.map(hex::encode).unwrap_or_default(),
            from: hex::encode(stored.sender),
            name: self.name_of(state, &stored.sender),
            sent: u64::try_from(stored.sent).unwrap_or(0),
            kind,
            text,
            picture,
            reply,
            mine,
            mentions_me: !mine && !stored.deleted && post.mentions.contains(&me),
            edited,
            deleted: stored.deleted,
            reactions: shown,
            state: delivery,
            can_delete: !stored.deleted && (mine || (channel && state.is_admin(&me))),
        })
    }

    pub fn view(&self, row: i64) -> anyhow::Result<Option<MessageView>> {
        let state = self.log.state();
        self.rows("grp = ?1 AND row = ?2", params![self.group(), row])?
            .pop()
            .map(|stored| self.show(&state, stored))
            .transpose()
    }

    /// The row of a message by its ID.
    pub fn row_of(&self, id: &MessageId) -> anyhow::Result<Option<i64>> {
        Ok(self
            .c()
            .query_row(
                "SELECT row FROM message WHERE grp = ?1 AND id = ?2",
                params![self.group(), id],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn conversation_of(&self, row: i64) -> anyhow::Result<Option<Conv>> {
        let key: Option<Vec<u8>> = self
            .c()
            .query_row(
                "SELECT conv FROM message WHERE grp = ?1 AND row = ?2",
                params![self.group(), row],
                |r| r.get(0),
            )
            .optional()?;
        key.map(|k| Conv::from_key(&k)).transpose()
    }

    /// Messages of a conversation, oldest first, ending just before `before`.
    /// The second value says whether there are older ones.
    pub fn messages(
        &self,
        conv: Conv,
        before: Option<i64>,
        limit: u32,
    ) -> anyhow::Result<(Vec<MessageView>, bool)> {
        let limit = limit.clamp(1, 200);
        let order = format!("ORDER BY sent DESC, row DESC LIMIT {}", limit + 1);
        let mut stored = match before {
            Some(before) => self.rows(
                &format!(
                    "grp = ?1 AND conv = ?2 AND (sent, row) <
                     (SELECT sent, row FROM message WHERE row = ?3) {order}"
                ),
                params![self.group(), conv.key(), before],
            )?,
            None => self.rows(
                &format!("grp = ?1 AND conv = ?2 {order}"),
                params![self.group(), conv.key()],
            )?,
        };
        let more = stored.len() > limit as usize;
        stored.truncate(limit as usize);
        stored.reverse();
        let state = self.log.state();
        let views = stored
            .into_iter()
            .map(|s| self.show(&state, s))
            .collect::<anyhow::Result<_>>()?;
        Ok((views, more))
    }

    /// Note that everything in a conversation has been seen.
    pub fn mark_read(&self, conv: Conv) -> anyhow::Result<()> {
        self.c().execute(
            "INSERT INTO read(grp, conv, row)
             SELECT ?1, ?2, coalesce(max(row), 0) FROM message WHERE grp = ?1 AND conv = ?2
             ON CONFLICT(grp, conv) DO UPDATE SET row = excluded.row",
            params![self.group(), conv.key()],
        )?;
        Ok(())
    }

    fn conversation(
        &self,
        state: &State,
        conv: Conv,
        kind: &'static str,
        name: String,
        members: &[PersonId],
    ) -> anyhow::Result<Conversation> {
        let me = self.me.person_id();
        let unread = self.rows(
            "grp = ?1 AND conv = ?2 AND sender != ?3 AND NOT deleted AND row >
             coalesce((SELECT row FROM read WHERE grp = ?1 AND conv = ?2), 0)
             ORDER BY row DESC LIMIT 100",
            params![self.group(), conv.key(), me],
        )?;
        let can_change = match conv {
            Conv::Channel(id) => state.may_change_channel(&me, &id),
            _ => false,
        };
        Ok(Conversation {
            conversation: conv.text(),
            kind,
            name,
            members: members.iter().map(hex::encode).collect(),
            unread: u32::try_from(unread.len())?,
            mentions: u32::try_from(
                unread
                    .iter()
                    .filter(|s| s.post.mentions.contains(&me))
                    .count(),
            )?,
            can_change,
        })
    }

    /// "general", the other channels by name, then private chats and direct
    /// messages by their newest message.
    pub fn conversations(&self) -> anyhow::Result<Vec<Conversation>> {
        let state = self.log.state();
        let me = self.me.person_id();
        let mut list = vec![self.conversation(
            &state,
            Conv::Channel(GENERAL),
            "channel",
            "general".to_owned(),
            &[],
        )?];
        let mut channels: Vec<_> = state.channels.iter().collect();
        channels.sort_by_key(|(_, c)| c.name.to_lowercase());
        for (id, channel) in channels {
            list.push(self.conversation(
                &state,
                Conv::Channel(*id),
                "channel",
                channel.name.clone(),
                &[],
            )?);
        }
        let private: Vec<(Vec<u8>, String, Vec<u8>)> = self
            .c()
            .prepare(
                "SELECT c.conv, c.name, c.members FROM chat c WHERE c.grp = ?1
                 ORDER BY coalesce((SELECT max(sent) FROM message m
                 WHERE m.grp = ?1 AND m.conv = c.conv), 0) DESC, c.rowid DESC",
            )?
            .query_map(params![self.group()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        for (conv, name, members) in private {
            let conv = Conv::from_key(&conv)?;
            let members: Vec<PersonId> = crypto::decode(&members, 4096)?;
            let entry = match conv {
                Conv::Direct(other) => self.conversation(
                    &state,
                    conv,
                    "direct",
                    self.name_of(&state, &other),
                    &[me, other],
                )?,
                _ => self.conversation(&state, conv, "private", name, &members)?,
            };
            list.push(entry);
        }
        Ok(list)
    }

    /// The reference, with its key, to a picture that something here shows.
    pub fn find_picture(&self, id: &Hash) -> anyhow::Result<Option<BlobRef>> {
        if let Some(row) = self
            .rows(
                "grp = ?1 AND picture = ?2 LIMIT 1",
                params![self.group(), id],
            )?
            .pop()
        {
            return Ok(row.post.content.picture().cloned());
        }
        for query in [
            "SELECT picture FROM avatar WHERE grp = ?1 AND picture IS NOT NULL",
            "SELECT picture FROM sticker WHERE grp = ?1 AND NOT removed",
        ] {
            let mut statement = self.c().prepare(query)?;
            let rows = statement.query_map(params![self.group()], |r| r.get::<_, Vec<u8>>(0))?;
            for blob in rows {
                let blob: BlobRef = crypto::decode(&blob?, 256)?;
                if blob.id == *id {
                    return Ok(Some(blob));
                }
            }
        }
        Ok(None)
    }

    /// Who has a picture of themselves in this group.
    pub fn avatars(&self) -> anyhow::Result<Vec<(PersonId, BlobRef)>> {
        self.c()
            .prepare("SELECT person, picture FROM avatar WHERE grp = ?1 AND picture IS NOT NULL")?
            .query_map(params![self.group()], |r| {
                Ok((r.get::<_, PersonId>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?
            .map(|row| {
                let (person, blob) = row?;
                Ok((person, crypto::decode(&blob, 256)?))
            })
            .collect()
    }

    /// The group's own stickers (CHT-19).
    pub fn stickers(&self) -> anyhow::Result<Vec<Sticker>> {
        let state = self.log.state();
        if !state.custom_stickers {
            return Ok(Vec::new());
        }
        let me = self.me.person_id();
        let rows: Vec<(MessageId, String, PersonId, Vec<u8>)> = self
            .c()
            .prepare(
                "SELECT id, name, adder, picture FROM sticker WHERE grp = ?1 AND NOT removed
                 ORDER BY name",
            )?
            .query_map(params![self.group()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<Result<_, _>>()?;
        rows.into_iter()
            .map(|(id, name, adder, blob)| {
                Ok(Sticker {
                    id: hex::encode(id),
                    name,
                    picture: self.picture_info(&crypto::decode(&blob, 256)?)?,
                    can_remove: adder == me || state.is_admin(&me),
                })
            })
            .collect()
    }

    /// The reference to a group sticker, to send it.
    pub fn sticker(&self, id: &MessageId) -> anyhow::Result<Option<BlobRef>> {
        let blob: Option<Vec<u8>> = self
            .c()
            .query_row(
                "SELECT picture FROM sticker WHERE grp = ?1 AND id = ?2 AND NOT removed",
                params![self.group(), id],
                |r| r.get(0),
            )
            .optional()?;
        blob.map(|b| Ok(crypto::decode(&b, 256)?)).transpose()
    }
}
