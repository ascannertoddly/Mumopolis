//! Permanent chat (spec 03) as the agent runs it: the client's commands, the
//! exchange with the host, and what the client is told. The rules themselves
//! are in `talk`.

use std::path::Path;

use anyhow::{bail, ensure, Context};
use base64::prelude::{Engine, BASE64_STANDARD};
use mumo_core::history::{self, Content, MessageId, Post};
use mumo_core::identity::{check_name, Identity, PersonId};
use mumo_core::membership::{Action, META};
use mumo_core::wire::{self, Answer, Ask, ToHost, ToMember};

use super::{now, Agent, Role, Session};
use crate::control::{ChatSettings, Command, Event, PersonPicture};
use crate::media::{self, Prepared, Use};
use crate::talk::{self, Changes, Conv, Db, Talk};

fn millis() -> u64 {
    u64::try_from(now().as_millis()).unwrap_or(u64::MAX)
}

/// The chat of a running group, if we are a member of it yet.
fn talk_for<'a>(db: &'a Db, me: &'a Identity, session: &'a Session) -> Option<Talk<'a>> {
    Some(Talk {
        db,
        log: session.log.as_ref()?,
        me,
        hosting: session.group.hosting,
        now: millis(),
    })
}

/// A picture the client named by file, or passed along.
fn picture_bytes(path: Option<&str>, data: Option<&str>) -> anyhow::Result<Vec<u8>> {
    let limit = history::MAX_PICTURE as u64;
    match (path, data) {
        (Some(path), None) => {
            let size = std::fs::metadata(Path::new(path))
                .context("that file cannot be read")?
                .len();
            ensure!(size <= limit, "that picture is over 10 MB");
            std::fs::read(path).context("that file cannot be read")
        }
        (None, Some(data)) => BASE64_STANDARD
            .decode(data)
            .context("that is not a picture"),
        _ => bail!("choose one picture"),
    }
}

fn sealed(picture: &Prepared) -> anyhow::Result<(history::BlobRef, Vec<u8>)> {
    Ok(history::seal_picture(
        &picture.data,
        picture.kind,
        picture.width,
        picture.height,
    )?)
}

fn person(text: &str) -> anyhow::Result<PersonId> {
    super::id(text)
}

fn message_id(text: &str) -> anyhow::Result<MessageId> {
    super::id(text)
}

/// A post saying `content`, answering the message at `reply_to`.
fn post(talk: &Talk, reply_to: Option<i64>, content: Content) -> anyhow::Result<Post> {
    let reply_to = match reply_to {
        Some(row) => {
            let message = talk.view(row)?.context("that message is gone")?;
            ensure!(
                !message.id.is_empty(),
                "wait until that message has been sent"
            );
            Some(message_id(&message.id)?)
        }
        None => None,
    };
    let text = match &content {
        Content::Text(text) | Content::Picture { caption: text, .. } => text.as_str(),
        _ => "",
    };
    Ok(Post {
        reply_to,
        mentions: talk::mentions(text, &talk.log.state()),
        content,
    })
}

impl Agent {
    fn talk(&self) -> Option<Talk<'_>> {
        talk_for(&self.db, &self.identity, self.session.as_ref()?)
    }

    fn need_talk(&self) -> anyhow::Result<Talk<'_>> {
        ensure!(self.session.is_some(), "open a group first");
        self.talk().context("not a member yet")
    }

    /// Carry out one of the client's chat commands.
    pub(super) fn chat_command(&mut self, command: Command) -> anyhow::Result<()> {
        let changes = match command {
            Command::Messages {
                conversation,
                before,
            } => {
                let talk = self.need_talk()?;
                let conv = Conv::parse(&conversation)?;
                let (messages, more) = talk.messages(conv, before, 60)?;
                self.emit(Event::Messages {
                    conversation,
                    before,
                    messages,
                    more,
                });
                return Ok(());
            }
            Command::Say {
                conversation,
                text,
                reply_to,
            } => {
                let talk = self.need_talk()?;
                let post = post(&talk, reply_to, Content::Text(text))?;
                talk.queue(Conv::parse(&conversation)?, post, None)?
            }
            Command::SendPicture {
                conversation,
                path,
                data,
                caption,
                reply_to,
            } => {
                let talk = self.need_talk()?;
                let bytes = picture_bytes(path.as_deref(), data.as_deref())?;
                let (picture, data) = sealed(&media::prepare(&bytes, Use::Message)?)?;
                let post = post(&talk, reply_to, Content::Picture { picture, caption })?;
                talk.queue(Conv::parse(&conversation)?, post, Some(data))?
            }
            Command::SendSticker {
                conversation,
                sticker,
                path,
            } => {
                let talk = self.need_talk()?;
                let (picture, data) = match (sticker, path) {
                    (Some(sticker), None) => {
                        ensure!(
                            talk.log.state().custom_stickers,
                            "custom stickers are turned off here"
                        );
                        let picture = talk
                            .sticker(&message_id(&sticker)?)?
                            .context("that sticker is gone")?;
                        (picture, None)
                    }
                    (None, Some(path)) => {
                        let bytes = picture_bytes(Some(&path), None)?;
                        let (picture, data) = sealed(&media::prepare(&bytes, Use::Sticker)?)?;
                        (picture, Some(data))
                    }
                    _ => bail!("choose one sticker"),
                };
                let post = post(&talk, None, Content::Sticker(picture))?;
                talk.queue(Conv::parse(&conversation)?, post, data)?
            }
            Command::Edit { row, text } => {
                let talk = self.need_talk()?;
                let message = talk.view(row)?.context("that message is gone")?;
                ensure!(
                    message.mine && !message.deleted,
                    "you can only change your own"
                );
                if message.id.is_empty() {
                    talk.amend_queued(row, Some(&text))?
                } else {
                    let target = message_id(&message.id)?;
                    let content = Content::Edit { target, text };
                    let conv = Conv::parse(&message.conversation)?;
                    talk.queue(conv, post(&talk, None, content)?, None)?
                }
            }
            Command::Delete { row } => {
                let talk = self.need_talk()?;
                let message = talk.view(row)?.context("that message is gone")?;
                ensure!(message.can_delete, "you cannot delete that");
                if message.id.is_empty() {
                    talk.amend_queued(row, None)?
                } else {
                    let target = message_id(&message.id)?;
                    let conv = Conv::parse(&message.conversation)?;
                    let content = Content::Delete { target };
                    talk.queue(conv, post(&talk, None, content)?, None)?
                }
            }
            Command::React { row, emoji, on } => {
                let talk = self.need_talk()?;
                let message = talk.view(row)?.context("that message is gone")?;
                ensure!(
                    !message.id.is_empty() && !message.deleted,
                    "that message cannot be reacted to yet"
                );
                let target = message_id(&message.id)?;
                let conv = Conv::parse(&message.conversation)?;
                let content = Content::React { target, emoji, on };
                talk.queue(conv, post(&talk, None, content)?, None)?
            }
            Command::MarkRead { conversation } => {
                let talk = self.need_talk()?;
                talk.mark_read(Conv::parse(&conversation)?)?;
                self.emit_conversations();
                return Ok(());
            }
            Command::Direct { person: who } => {
                let conversation = self.need_talk()?.open_direct(person(&who)?)?.text();
                self.emit_conversations();
                self.emit(Event::Opened { conversation });
                return Ok(());
            }
            Command::StartChat { name, people } => {
                let people = people
                    .iter()
                    .map(|p| person(p))
                    .collect::<anyhow::Result<Vec<_>>>()?;
                let conversation = self.need_talk()?.start_chat(&name, &people)?.text();
                self.emit_conversations();
                self.emit(Event::Opened { conversation });
                return Ok(());
            }
            Command::CreateChannel { name } => {
                check_name(&name)
                    .ok()
                    .context("give the channel a short name")?;
                let may = self
                    .need_talk()?
                    .log
                    .state()
                    .may_make_channels(&self.identity.person_id());
                ensure!(may, "only chosen people can make channels here");
                let id = mumo_core::crypto::random();
                return self
                    .change(|log, me| log.append(me, Action::CreateChannel { id, name }))
                    .context("that channel could not be made; is the name taken?");
            }
            Command::RenameChannel { conversation, name } => {
                let Conv::Channel(id) = Conv::parse(&conversation)? else {
                    bail!("that is not a channel");
                };
                check_name(&name)
                    .ok()
                    .context("give the channel a short name")?;
                return self.change(|log, me| log.append(me, Action::RenameChannel { id, name }));
            }
            Command::DeleteChannel { conversation } => {
                let Conv::Channel(id) = Conv::parse(&conversation)? else {
                    bail!("that is not a channel");
                };
                return self.change(|log, me| log.append(me, Action::DeleteChannel { id }));
            }
            Command::ChannelMakers { everyone, people } => {
                let people = people
                    .iter()
                    .map(|p| person(p))
                    .collect::<anyhow::Result<Vec<_>>>()?;
                return self.change(|log, me| {
                    log.append(me, Action::SetChannelMakers { everyone, people })
                });
            }
            Command::CustomStickers { on } => {
                return self.change(|log, me| log.append(me, Action::SetStickers { custom: on }));
            }
            Command::History {
                days,
                share_with_new,
            } => {
                self.change(|log, me| {
                    log.append(
                        me,
                        Action::SetHistory {
                            days,
                            share_with_new,
                        },
                    )
                })?;
                self.expire_chats()?;
                return Ok(());
            }
            Command::MySettings {
                direct_days,
                held_limit_mb,
            } => {
                let talk = self.need_talk()?;
                if let Some(days) = direct_days {
                    talk.set_direct_days(days)?;
                }
                if let Some(megabytes) = held_limit_mb {
                    ensure!((1..=1_000_000).contains(&megabytes), "choose 1 MB or more");
                    talk.set_held_limit(megabytes)?;
                }
                self.expire_chats()?;
                // More room may let what waited through.
                Changes::default()
            }
            Command::Picture { id } => return self.send_picture_data(id),
            Command::AddSticker { name, path } => {
                let talk = self.need_talk()?;
                let bytes = picture_bytes(Some(&path), None)?;
                let (picture, data) = sealed(&media::prepare(&bytes, Use::Sticker)?)?;
                check_name(&name)
                    .ok()
                    .context("give the sticker a short name")?;
                let content = Content::StickerAdd { name, picture };
                let post = post(&talk, None, content)?;
                talk.queue(Conv::Channel(META), post, Some(data))?
            }
            Command::RemoveSticker { sticker } => {
                let talk = self.need_talk()?;
                let target = message_id(&sticker)?;
                let mine = talk.stickers()?;
                ensure!(
                    mine.iter().any(|s| s.id == sticker && s.can_remove),
                    "you cannot remove that sticker"
                );
                let post = post(&talk, None, Content::StickerRemove { target })?;
                talk.queue(Conv::Channel(META), post, None)?
            }
            Command::Avatar { path, this_group } => {
                let talk = self.need_talk()?;
                let picture = match path {
                    Some(path) => {
                        let bytes = picture_bytes(Some(&path), None)?;
                        Some(media::prepare(&bytes, Use::Avatar)?.data)
                    }
                    None => None,
                };
                // Choosing one for every group ends a choice for this one.
                if !this_group {
                    talk.set_profile(true, None)?;
                }
                talk.set_profile(this_group, picture.as_deref())?;
                let changes = talk.publish_profile()?;
                self.emit_my_avatar();
                changes
            }
            _ => bail!("that is not a chat command"),
        };
        self.after_chat(changes)
    }

    fn send_picture_data(&self, id: String) -> anyhow::Result<()> {
        let talk = self.need_talk()?;
        let Some(reference) = talk.find_picture(&super::id(&id)?)? else {
            return Ok(());
        };
        // Not here yet: `PictureReady` will say when it is.
        let Some(bytes) = talk.picture(&reference)? else {
            return Ok(());
        };
        let data = BASE64_STANDARD.encode(media::clean(&bytes, reference.kind)?);
        self.emit(Event::PictureData { id, data });
        Ok(())
    }

    /// Sign what waits if we may, tell the client, and let the others know.
    fn after_chat(&mut self, mut changes: Changes) -> anyhow::Result<()> {
        let Some(session) = &self.session else {
            return Ok(());
        };
        let ready = match session.role {
            Role::Host(_) => true,
            Role::Member(_) => session.sync.ready(),
        };
        if let Some(talk) = self.talk() {
            if ready {
                changes.add(talk.flush()?);
            }
        }
        self.tell_chat(&changes)?;
        self.spread()
    }

    /// Host: say there is something new. Member: ask what is next.
    fn spread(&mut self) -> anyhow::Result<()> {
        match self.session.as_ref().map(|s| &s.role) {
            Some(Role::Host(_)) => {
                self.poke_members();
                Ok(())
            }
            Some(Role::Member(_)) => self.pump(),
            None => Ok(()),
        }
    }

    fn poke_members(&self) {
        let Some(Session {
            role: Role::Host(hosting),
            ..
        }) = &self.session
        else {
            return;
        };
        for peer in hosting.peers.values().filter(|p| p.pending.is_none()) {
            peer.send(&ToMember::Poke);
        }
    }

    /// Member: ask the host the next question, if none is on its way.
    fn pump(&mut self) -> anyhow::Result<()> {
        let Some(session) = &mut self.session else {
            return Ok(());
        };
        let (Role::Member(joined), Some(log)) = (&session.role, &session.log) else {
            return Ok(());
        };
        // Only once the host has let us in on this connection.
        let (Some((connection, out)), Some(_)) = (&joined.host, joined.certificate) else {
            return Ok(());
        };
        let talk = Talk {
            db: &self.db,
            log,
            me: &self.identity,
            hosting: false,
            now: millis(),
        };
        if let Some(ask) = talk.next_ask(&mut session.sync)? {
            if out.try_send(wire::frame(&ToHost::History(ask))).is_err() {
                connection.close(1u8.into(), b"too slow");
            }
        }
        Ok(())
    }

    /// Member: the host answered.
    pub(super) fn host_answered(&mut self, answer: Answer) -> anyhow::Result<()> {
        let Some(session) = &mut self.session else {
            return Ok(());
        };
        let Some(log) = &session.log else {
            return Ok(());
        };
        let talk = Talk {
            db: &self.db,
            log,
            me: &self.identity,
            hosting: false,
            now: millis(),
        };
        let changes = talk.answered(&mut session.sync, answer)?;
        self.after_chat(changes)
    }

    /// Member: the host has something new.
    pub(super) fn poked(&mut self) -> anyhow::Result<()> {
        if let Some(session) = &mut self.session {
            session.sync.poke();
        }
        self.pump()
    }

    /// Host: a member asked something.
    pub(super) fn serve_member(&mut self, number: u64, ask: Ask) -> anyhow::Result<()> {
        let Some(session) = &self.session else {
            return Ok(());
        };
        let (Role::Host(hosting), Some(log)) = (&session.role, &session.log) else {
            return Ok(());
        };
        let Some(peer) = hosting.peers.get(&number) else {
            return Ok(());
        };
        let device = &peer.device;
        if peer.pending.is_some() || log.state().person_of(&device.device).is_none() {
            return Ok(());
        }
        let talk = talk_for(&self.db, &self.identity, session).context("no group")?;
        let (answer, changes, news) = talk.serve(device.person, device.device, ask)?;
        peer.send(&ToMember::History(answer));
        if news {
            self.poke_members();
        }
        self.tell_chat(&changes)
    }

    /// The group's membership or settings changed.
    pub(super) fn chat_group_changed(&mut self) -> anyhow::Result<()> {
        let Some(talk) = self.talk() else {
            return Ok(());
        };
        let changes = talk.members_changed()?;
        self.after_chat(changes)
    }

    /// A group has started, or the host has let us in: forget what is past its
    /// time, show our picture, and catch up.
    pub(super) fn chat_started(&mut self) -> anyhow::Result<()> {
        let Some(talk) = self.talk() else {
            return Ok(());
        };
        let mut changes = talk.expire(talk.direct_days()?)?;
        changes.add(talk.publish_profile()?);
        self.emit_my_avatar();
        self.after_chat(changes)
    }

    /// CHT-10, in every running group.
    pub(super) fn expire_chats(&mut self) -> anyhow::Result<()> {
        for session in self.session.iter().chain(&self.behind) {
            let Some(talk) = talk_for(&self.db, &self.identity, session) else {
                continue;
            };
            let changes = talk.expire(talk.direct_days()?)?;
            if self
                .session
                .as_ref()
                .is_some_and(|s| s.number == session.number)
            {
                self.tell_chat(&changes)?;
            }
        }
        Ok(())
    }

    fn tell_chat(&self, changes: &Changes) -> anyhow::Result<()> {
        if self.quiet || changes.is_empty() {
            return Ok(());
        }
        let Some(talk) = self.talk() else {
            return Ok(());
        };
        if changes.lists {
            self.emit_chat_lists();
        }
        for &row in &changes.gone {
            self.emit(Event::MessageGone { row });
        }
        let rows = changes.new.union(&changes.updated);
        for &row in rows.filter(|r| !changes.gone.contains(r)) {
            if let Some(message) = talk.view(row)? {
                let new = changes.new.contains(&row);
                self.emit(Event::Message { message, new });
            }
        }
        // Unread counts.
        if !changes.lists && !(changes.new.is_empty() && changes.gone.is_empty()) {
            self.emit_conversations();
        }
        for id in &changes.pictures {
            self.emit(Event::PictureReady {
                id: hex::encode(id),
            });
        }
        Ok(())
    }

    pub(super) fn emit_conversations(&self) {
        let (Some(talk), Some(session)) = (self.talk(), &self.session) else {
            return;
        };
        let state = talk.log.state();
        let me = self.identity.person_id();
        let result = (|| {
            anyhow::Ok(Event::Conversations {
                conversations: talk.conversations()?,
                settings: ChatSettings {
                    history_days: state.history_days,
                    share_history: state.share_history,
                    everyone_makes_channels: state.everyone_makes_channels,
                    channel_makers: state.channel_makers.iter().map(hex::encode).collect(),
                    may_make_channels: state.may_make_channels(&me),
                    custom_stickers: state.custom_stickers,
                    admin: state.is_admin(&me),
                    creator: state.creator == me,
                    hosting: session.group.hosting,
                    direct_days: talk.direct_days()?,
                    held_limit_mb: talk.held_limit_mb()?,
                },
            })
        })();
        self.emit_or_say(result);
    }

    fn emit_or_say(&self, event: anyhow::Result<Event>) {
        self.emit(event.unwrap_or_else(|error| Event::Error {
            message: format!("the chat could not be read: {error}"),
        }));
    }

    /// Conversations, stickers and people's pictures.
    pub(super) fn emit_chat_lists(&self) {
        let Some(talk) = self.talk() else {
            return;
        };
        self.emit_conversations();
        self.emit_or_say(talk.stickers().map(|stickers| Event::Stickers { stickers }));
        let people = (|| {
            talk.avatars()?
                .into_iter()
                .map(|(person, blob)| {
                    Ok(PersonPicture {
                        person: hex::encode(person),
                        picture: talk.picture_info(&blob)?,
                    })
                })
                .collect::<anyhow::Result<Vec<_>>>()
        })();
        self.emit_or_say(people.map(|people| Event::Avatars { people }));
    }

    pub(super) fn emit_my_avatar(&self) {
        let Some(talk) = self.talk() else {
            return;
        };
        self.emit_or_say(talk.profile().map(|profile| {
            let (data, this_group) = profile.unwrap_or_default();
            Event::MyAvatar {
                data: BASE64_STANDARD.encode(data),
                this_group,
            }
        }));
    }
}
