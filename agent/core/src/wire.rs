//! Messages between a member's agent and the host's agent. Frames are a
//! four-byte big-endian length followed by the encoded message.

use serde::{Deserialize, Serialize};

use crate::chat::Envelope;
use crate::crypto::{self, Hash};
use crate::history::{self, ChannelMessage, MessageId, Receipt};
use crate::identity::{DeviceCert, DeviceId, PersonId};
use crate::membership::ChannelId;
use crate::membership::SignedOp;
use crate::Result;

/// SEC-4: a peer that is not yet a member may only send this much at once.
pub const MAX_STRANGER_FRAME: usize = 4 * 1024;
/// Large enough for a whole membership log.
pub const MAX_MEMBER_FRAME: usize = 8 * 1024 * 1024;

/// The newest message a PC has from one device in one channel (CHT-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub channel: ChannelId,
    pub device: DeviceId,
    pub seq: u64,
    pub id: MessageId,
}

/// The largest piece of a picture sent at once (CHT-8).
pub const CHUNK: usize = 256 * 1024;

/// A member's request about permanent chat. The host gives exactly one
/// `Answer` to each, and a member sends the next only after it, so nothing
/// queues up without limit.
#[derive(Clone, Serialize, Deserialize)]
pub enum Ask {
    /// What do you have beyond this? `holding` names the envelopes I have,
    /// my own and those kept for others (CHT-13).
    Pull {
        heads: Vec<Head>,
        holding: Vec<[u8; 16]>,
    },
    /// What I have that you do not, whoever wrote it (CHT-20).
    Push {
        messages: Vec<ChannelMessage>,
        envelopes: Vec<history::Envelope>,
    },
    /// These envelopes reached their recipients.
    Ack(Vec<Receipt>),
    BlobGet {
        id: Hash,
        offset: u32,
    },
    BlobPut {
        id: Hash,
        offset: u32,
        total: u32,
        /// For a private conversation, so it counts against what a host holds.
        waiting: bool,
        data: Vec<u8>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
pub enum Answer {
    Batch {
        messages: Vec<ChannelMessage>,
        envelopes: Vec<history::Envelope>,
        /// Envelopes for other members, to keep until they are delivered.
        copies: Vec<history::Envelope>,
        /// For envelopes the member said it holds and has no need to any more.
        receipts: Vec<Receipt>,
        /// The newest of every stream the host has.
        heads: Vec<Head>,
        /// The envelopes the host holds.
        holding: Vec<[u8; 16]>,
        /// Pictures the host should have and does not.
        wanted: Vec<Hash>,
        more: bool,
    },
    Stored {
        messages: Vec<MessageId>,
        envelopes: Vec<[u8; 16]>,
        /// Not taken: the host holds as much as it may (CHT-14).
        full: Vec<[u8; 16]>,
    },
    Done,
    /// Empty when the host does not have it.
    Blob {
        id: Hash,
        offset: u32,
        total: u32,
        data: Vec<u8>,
    },
    BlobStored {
        id: Hash,
        next: u32,
        full: bool,
    },
}

#[derive(Serialize, Deserialize)]
pub struct JoinRequest {
    /// `invite::Invite::secret_id` of the invite being used.
    pub invite: Hash,
    /// `invite::proof` for this connection.
    pub proof: Hash,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub device: DeviceCert,
    pub name: String,
}

#[derive(Serialize, Deserialize)]
pub enum ToHost {
    /// Always first. `join` is set by someone who is not yet a member.
    Hello {
        device: DeviceCert,
        join: Option<JoinRequest>,
    },
    /// Membership changes made by this admin.
    Ops(Vec<SignedOp>),
    Refuse(DeviceId),
    Chat(Envelope),
    History(Ask),
}

/// Why the host said no, so that the newcomer knows what to do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// A bad, used or expired invite, or an admin said no.
    NotAccepted,
    /// Someone in the group already has the name asked for.
    NameTaken,
    Full,
}

#[derive(Serialize, Deserialize)]
pub enum ToMember {
    /// Sent first, so that the member can check who is hosting.
    Hello {
        device: DeviceCert,
    },
    /// INV-2: nothing about the group until an admin approves.
    Waiting,
    Refused(Refusal),
    /// The member's state: the whole log and how to log in to the server.
    Welcome {
        ops: Vec<SignedOp>,
        server_password: String,
        server_certificate: Hash,
        /// Where to find the host next time.
        addresses: Vec<std::net::SocketAddr>,
        tunnel: Option<String>,
    },
    Ops(Vec<SignedOp>),
    /// The whole log, to replace the member's: a change of theirs was refused.
    Log(Vec<SignedOp>),
    /// People waiting for approval. Sent to admins only.
    Pending(Vec<Pending>),
    Chat(Envelope),
    History(Answer),
    /// Something new is waiting: ask.
    Poke,
    Removed(PersonId),
    /// The host's addresses or tunnel changed (CON-10, CON-12).
    Addresses {
        addresses: Vec<std::net::SocketAddr>,
        tunnel: Option<String>,
    },
}

/// A length-prefixed frame.
pub fn frame<T: Serialize>(message: &T) -> Vec<u8> {
    let body = crypto::encode(message);
    let mut out = u32::try_from(body.len())
        .unwrap_or(u32::MAX)
        .to_be_bytes()
        .to_vec();
    out.extend(body);
    out
}

/// The length a frame header announces, if it is within `max`.
pub fn frame_len(header: [u8; 4], max: usize) -> Result<usize> {
    let len = u32::from_be_bytes(header) as usize;
    (len <= max).then_some(len).ok_or(crate::Error::TooLarge)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn sec4_an_oversized_frame_is_refused_before_it_is_read() {
        let big = u32::try_from(MAX_STRANGER_FRAME + 1).unwrap();
        assert!(frame_len(big.to_be_bytes(), MAX_STRANGER_FRAME).is_err());
    }

    proptest! {
        #[test]
        fn sec4_arbitrary_bytes_never_break_the_decoders(data in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = crypto::decode::<ToHost>(&data, MAX_STRANGER_FRAME);
            let _ = crypto::decode::<ToMember>(&data, MAX_MEMBER_FRAME);
        }
    }
}
