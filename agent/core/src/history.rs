//! CHT-2 to CHT-19: permanent chat. Channel messages are encrypted with the
//! group key; direct messages and private group chats are sealed to each
//! person. Everything is signed by the sending device. No type here has
//! `Debug` if it can hold text or keys.

use serde::{Deserialize, Serialize};

use crate::crypto::{self, Hash, Key, Sealed};
use crate::identity::{check_name, DeviceId, Identity, PersonId};
use crate::membership::{key_id, ChannelId, GroupId, KeyId, Log, MAX_MEMBERS, META};
use crate::{Error, Result};

/// Characters a message may hold.
pub const MAX_TEXT: usize = 5000;
/// CHT-8: the largest picture, before encryption.
pub const MAX_PICTURE: usize = 10 * 1024 * 1024;
/// The largest encrypted picture.
pub const MAX_BLOB: usize = MAX_PICTURE + 64;
const MAX_POST: usize = 32 * 1024;
const MAX_HEADER: usize = 1024;
const MAX_EMOJI: usize = 32;
/// Pictures one message may bring with it.
const MAX_BLOBS: usize = 1;

/// Names a message, the same for everyone who holds it (CHT-15).
pub type MessageId = Hash;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PictureKind {
    Png,
    Jpeg,
    /// Animated pictures and stickers (CHT-19).
    Gif,
}

/// A picture, held apart from the message that shows it (CHT-8). The key is
/// only ever inside an encrypted post.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobRef {
    /// The hash of the encrypted bytes.
    pub id: Hash,
    pub key: Key,
    pub size: u32,
    pub kind: PictureKind,
    pub width: u16,
    pub height: u16,
}

const BLOB_CONTEXT: &[u8] = b"mumopolis v1 picture";

/// Encrypt a picture under a key of its own. Returns the reference to put in a
/// message and the bytes to store.
pub fn seal_picture(
    plain: &[u8],
    kind: PictureKind,
    width: u16,
    height: u16,
) -> Result<(BlobRef, Vec<u8>)> {
    if plain.is_empty() || plain.len() > MAX_PICTURE {
        return Err(Error::TooLarge);
    }
    let key: Key = crypto::random();
    let data = crypto::encrypt(&key, BLOB_CONTEXT, plain);
    let blob = BlobRef {
        id: blob_id(&data),
        key,
        size: u32::try_from(data.len()).map_err(|_| Error::TooLarge)?,
        kind,
        width,
        height,
    };
    Ok((blob, data))
}

pub fn blob_id(data: &[u8]) -> Hash {
    crypto::hash("mumopolis v1 picture id", data)
}

pub fn open_picture(blob: &BlobRef, data: &[u8]) -> Result<Vec<u8>> {
    if blob_id(data) != blob.id {
        return Err(Error::Malformed);
    }
    crypto::decrypt(&blob.key, BLOB_CONTEXT, data)
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Content {
    Text(String),
    Picture {
        picture: BlobRef,
        caption: String,
    },
    Sticker(BlobRef),
    /// CHT-17. Honoured only from the message's author.
    Edit {
        target: MessageId,
        text: String,
    },
    /// CHT-17. From the author, or in channels from an admin.
    Delete {
        target: MessageId,
    },
    React {
        target: MessageId,
        emoji: String,
        on: bool,
    },
    /// CHT-12: the sender's picture in this group.
    Avatar(Option<BlobRef>),
    /// CHT-19: add to the group's stickers.
    StickerAdd {
        name: String,
        picture: BlobRef,
    },
    StickerRemove {
        target: MessageId,
    },
}

impl Content {
    pub fn picture(&self) -> Option<&BlobRef> {
        match self {
            Self::Picture { picture, .. }
            | Self::Sticker(picture)
            | Self::StickerAdd { picture, .. } => Some(picture),
            Self::Avatar(picture) => picture.as_ref(),
            _ => None,
        }
    }

    /// Whether this is news for the whole group rather than something said.
    pub fn is_group_news(&self) -> bool {
        matches!(
            self,
            Self::Avatar(_) | Self::StickerAdd { .. } | Self::StickerRemove { .. }
        )
    }

    /// Whether this makes a line of its own in a conversation.
    pub fn is_message(&self) -> bool {
        matches!(
            self,
            Self::Text(_) | Self::Picture { .. } | Self::Sticker(_)
        )
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Post {
    pub reply_to: Option<MessageId>,
    /// CHT-18: who was mentioned.
    pub mentions: Vec<PersonId>,
    pub content: Content,
}

impl Post {
    pub fn text(text: &str) -> Self {
        Self {
            reply_to: None,
            mentions: Vec::new(),
            content: Content::Text(text.to_owned()),
        }
    }

    /// Bounds on what anyone, a member too, may put in a message.
    pub fn check(&self) -> Result<()> {
        let text_ok = |t: &str| t.chars().count() <= MAX_TEXT;
        let ok = self.mentions.len() <= MAX_MEMBERS
            && match &self.content {
                Content::Text(t) | Content::Edit { text: t, .. } => !t.is_empty() && text_ok(t),
                Content::Picture { caption, .. } => text_ok(caption),
                Content::React { emoji, .. } => {
                    !emoji.is_empty()
                        && emoji.len() <= MAX_EMOJI
                        && !emoji.chars().any(char::is_control)
                }
                Content::StickerAdd { name, .. } => check_name(name).is_ok(),
                _ => true,
            }
            && self
                .content
                .picture()
                .is_none_or(|p| p.size as usize <= MAX_BLOB && p.width <= 8192 && p.height <= 8192);
        ok.then_some(()).ok_or(Error::TooLarge)
    }
}

/// What a host can see of a channel message without the group key (ARC-11).
#[derive(Clone, Serialize, Deserialize)]
pub struct Header {
    pub group: GroupId,
    pub channel: ChannelId,
    pub device: DeviceId,
    /// This device's count of messages in this channel, from 1 (CHT-3).
    pub seq: u64,
    /// The message before it, or zero.
    pub previous: MessageId,
    pub key: KeyId,
    /// Unix milliseconds, as the sender's clock has it.
    pub sent: u64,
    /// The picture this message brings.
    pub blobs: Vec<Hash>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelMessage {
    header: Vec<u8>,
    data: Vec<u8>,
    signature: Vec<u8>,
}

const CHANNEL_PURPOSE: &str = "mumopolis channel message";

impl ChannelMessage {
    fn signed_part(&self) -> Vec<u8> {
        crypto::encode(&(&self.header, &self.data))
    }

    pub fn id(&self) -> MessageId {
        crypto::hash("mumopolis v1 channel message id", &self.signed_part())
    }

    pub fn size(&self) -> usize {
        self.header.len() + self.data.len() + self.signature.len()
    }

    /// The header, after checking that the named device wrote the message.
    pub fn header(&self) -> Result<Header> {
        if self.data.len() > MAX_POST + 128 {
            return Err(Error::TooLarge);
        }
        let header: Header = crypto::decode(&self.header, MAX_HEADER)?;
        if header.blobs.len() > MAX_BLOBS || header.seq == 0 {
            return Err(Error::Malformed);
        }
        crypto::verify(
            &header.device,
            CHANNEL_PURPOSE,
            &self.signed_part(),
            &self.signature,
        )?;
        Ok(header)
    }

    /// Decrypt with whichever group key it names.
    pub fn read(&self, log: &Log, identity: &Identity) -> Result<(Header, Post)> {
        let header = self.header()?;
        if header.group != log.group() {
            return Err(Error::Malformed);
        }
        let key = *log.keys(identity).get(&header.key).ok_or(Error::Decrypt)?;
        let plain = crypto::decrypt(&key, &channel_context(&header), &self.data)?;
        let post: Post = crypto::decode(&plain, MAX_POST)?;
        post.check()?;
        let listed: Vec<Hash> = post.content.picture().map(|p| p.id).into_iter().collect();
        if listed != header.blobs || post.content.is_group_news() != (header.channel == META) {
            return Err(Error::Malformed);
        }
        // Someone who was removed never had the current key, so anything under
        // it must come from a member.
        let state = log.state();
        if header.key == state.key_id && state.person_of(&header.device).is_none() {
            return Err(Error::NotAllowed("not a member"));
        }
        Ok((header, post))
    }
}

fn channel_context(header: &Header) -> Vec<u8> {
    crypto::encode(&(
        CHANNEL_PURPOSE,
        header.group,
        header.channel,
        header.device,
        header.seq,
        header.key,
    ))
}

/// Write to a channel. `previous` is this device's last message there.
pub fn write_channel(
    log: &Log,
    identity: &Identity,
    channel: ChannelId,
    previous: Option<(u64, MessageId)>,
    sent: u64,
    post: &Post,
) -> Result<ChannelMessage> {
    post.check()?;
    let key = log
        .current_key(identity)
        .ok_or(Error::NotAllowed("this device lacks the group key"))?;
    let (seq, previous) = previous.map_or((1, [0; 32]), |(seq, id)| (seq + 1, id));
    let header = Header {
        group: log.group(),
        channel,
        device: identity.device_id(),
        seq,
        previous,
        key: key_id(&key),
        sent,
        blobs: post.content.picture().map(|p| p.id).into_iter().collect(),
    };
    let data = crypto::encrypt(&key, &channel_context(&header), &crypto::encode(post));
    let mut message = ChannelMessage {
        header: crypto::encode(&header),
        data,
        signature: Vec::new(),
    };
    message.signature = crypto::sign(
        &identity.device_key(),
        CHANNEL_PURPOSE,
        &message.signed_part(),
    );
    Ok(message)
}

/// Where a sealed message belongs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Private {
    /// Between the sender and this person.
    Direct(PersonId),
    /// CHT-6: a private chat among a few members.
    Chat {
        id: [u8; 16],
        name: String,
        members: Vec<PersonId>,
    },
}

#[derive(Serialize, Deserialize)]
struct SealedBody {
    group: GroupId,
    device: DeviceId,
    chat: Private,
    nonce: [u8; 16],
    sent: u64,
    post: Post,
}

/// CHT-13: all a holder sees is who it is for, its size, a random ID and which
/// pictures go with it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub to: PersonId,
    pub id: [u8; 16],
    pub blobs: Vec<Hash>,
    sealed: Vec<(DeviceId, Sealed)>,
}

const SEALED_PURPOSE: &str = "mumopolis sealed message";
/// Devices of one person.
const MAX_DEVICES: usize = 8;

impl Envelope {
    pub fn size(&self) -> usize {
        crypto::encode(self).len()
    }

    pub fn check(&self) -> Result<()> {
        if self.blobs.len() > MAX_BLOBS
            || self.sealed.len() > MAX_DEVICES
            || self.size() > MAX_DEVICES * (MAX_POST + 4096)
        {
            return Err(Error::TooLarge);
        }
        Ok(())
    }

    fn context(group: &GroupId, to: &PersonId, id: &[u8; 16]) -> Vec<u8> {
        crypto::encode(&(SEALED_PURPOSE, group, to, id))
    }
}

/// A sealed message that has been opened and checked.
pub struct Opened {
    pub id: MessageId,
    pub from: PersonId,
    pub chat: Private,
    pub sent: u64,
    pub post: Post,
}

/// A signed message for a private conversation, before it is sealed to each
/// recipient, so that everyone gets the same message.
pub struct Signed {
    body: Vec<u8>,
    signature: Vec<u8>,
    blobs: Vec<Hash>,
}

impl Signed {
    pub fn id(&self) -> MessageId {
        crypto::hash("mumopolis v1 sealed message id", &self.body)
    }

    /// Everyone who should get a copy, besides the sender.
    pub fn recipients(chat: &Private, sender: &PersonId) -> Vec<PersonId> {
        match chat {
            Private::Direct(to) => vec![*to],
            Private::Chat { members, .. } => {
                members.iter().copied().filter(|p| p != sender).collect()
            }
        }
    }

    pub fn seal(&self, log: &Log, to: PersonId) -> Result<Envelope> {
        let state = log.state();
        let member = state
            .members
            .get(&to)
            .ok_or(Error::NotAllowed("that person is not in the group"))?;
        let id: [u8; 16] = crypto::random();
        let context = Envelope::context(&log.group(), &to, &id);
        let plain = crypto::encode(&(&self.body, &self.signature));
        let sealed = member
            .devices
            .iter()
            .take(MAX_DEVICES)
            .map(|d| Ok((d.device, crypto::seal(d.seal_to(), &context, &plain)?)))
            .collect::<Result<_>>()?;
        Ok(Envelope {
            to,
            id,
            blobs: self.blobs.clone(),
            sealed,
        })
    }
}

fn check_chat(chat: &Private) -> Result<()> {
    if let Private::Chat { name, members, .. } = chat {
        if members.len() < 2 || members.len() > MAX_MEMBERS {
            return Err(Error::Malformed);
        }
        check_name(name)?;
    }
    Ok(())
}

/// Sign a message for a direct or private conversation.
pub fn sign_private(
    log: &Log,
    identity: &Identity,
    chat: Private,
    sent: u64,
    post: Post,
) -> Result<Signed> {
    post.check()?;
    check_chat(&chat)?;
    if post.content.is_group_news() {
        return Err(Error::Malformed);
    }
    let blobs = post.content.picture().map(|p| p.id).into_iter().collect();
    let body = crypto::encode(&SealedBody {
        group: log.group(),
        device: identity.device_id(),
        chat,
        nonce: crypto::random(),
        sent,
        post,
    });
    let signature = crypto::sign(&identity.device_key(), SEALED_PURPOSE, &body);
    Ok(Signed {
        body,
        signature,
        blobs,
    })
}

/// Open an envelope addressed to this person and check who wrote it.
pub fn open_envelope(log: &Log, identity: &Identity, envelope: &Envelope) -> Result<Opened> {
    envelope.check()?;
    let me = identity.person_id();
    if envelope.to != me {
        return Err(Error::Decrypt);
    }
    let device = identity.device_id();
    let (_, sealed) = envelope
        .sealed
        .iter()
        .find(|(d, _)| *d == device)
        .ok_or(Error::Decrypt)?;
    let context = Envelope::context(&log.group(), &me, &envelope.id);
    let plain = crypto::open(&identity.open_with(), &context, sealed)?;
    let (body, signature): (Vec<u8>, Vec<u8>) = crypto::decode(&plain, MAX_POST + 4096)?;
    let parsed: SealedBody = crypto::decode(&body, MAX_POST + 4096)?;
    if parsed.group != log.group() {
        return Err(Error::Malformed);
    }
    crypto::verify(&parsed.device, SEALED_PURPOSE, &body, &signature)?;
    let (from, _) = log
        .person_ever(&parsed.device)
        .ok_or(Error::NotAllowed("not a member"))?;
    parsed.post.check()?;
    check_chat(&parsed.chat)?;
    // A recipient must not be able to pass a message on as if it were meant
    // for someone else.
    let meant = match &parsed.chat {
        Private::Direct(to) => *to == me,
        Private::Chat { members, .. } => members.contains(&me) && members.contains(&from),
    };
    let listed: Vec<Hash> = parsed
        .post
        .content
        .picture()
        .map(|p| p.id)
        .into_iter()
        .collect();
    if !meant || parsed.post.content.is_group_news() || listed != envelope.blobs {
        return Err(Error::Malformed);
    }
    Ok(Opened {
        id: crypto::hash("mumopolis v1 sealed message id", &body),
        from,
        chat: parsed.chat,
        sent: parsed.sent,
        post: parsed.post,
    })
}

/// CHT-13: the recipient's statement that an envelope arrived, on which every
/// holder deletes its copy.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub envelope: [u8; 16],
    pub device: DeviceId,
    signature: Vec<u8>,
}

const RECEIPT_PURPOSE: &str = "mumopolis delivery receipt";

impl Receipt {
    pub fn new(identity: &Identity, group: &GroupId, envelope: [u8; 16]) -> Self {
        let signature = crypto::sign(
            &identity.device_key(),
            RECEIPT_PURPOSE,
            &crypto::encode(&(group, envelope)),
        );
        Self {
            envelope,
            device: identity.device_id(),
            signature,
        }
    }

    /// That a device of `recipient` signed it.
    pub fn verify(&self, log: &Log, recipient: &PersonId) -> Result<()> {
        if log.person_ever(&self.device).map(|(p, _)| p) != Some(*recipient) {
            return Err(Error::NotAllowed("not the recipient"));
        }
        crypto::verify(
            &self.device,
            RECEIPT_PURPOSE,
            &crypto::encode(&(log.group(), self.envelope)),
            &self.signature,
        )
    }
}

#[cfg(test)]
mod tests;
