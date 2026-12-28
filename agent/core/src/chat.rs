//! CHT-7 and SEC-7: temporary channel chat. Signed by the sending device and
//! encrypted with the group key, so whoever forwards it cannot read it. It is
//! never written to disk.

use serde::{Deserialize, Serialize};

use crate::crypto::{self};
use crate::identity::{Identity, PersonId};
use crate::membership::{key_id, KeyId, Log};
use crate::{Error, Result};

/// Characters a message may hold.
pub const MAX_TEXT: usize = 5000;
const MAX_BODY: usize = MAX_TEXT * 4 + 256;
const PURPOSE: &str = "mumopolis temporary chat";

#[derive(Serialize, Deserialize)]
struct Body {
    id: [u8; 16],
    device: [u8; 32],
    channel: u32,
    /// Unix milliseconds, as the sender's clock has it.
    sent: u64,
    text: String,
}

/// What travels through the host: nothing readable but the key's name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    key: KeyId,
    data: Vec<u8>,
}

/// A verified, decrypted message. No `Debug`: text is never logged.
pub struct Message {
    pub id: [u8; 16],
    pub from: PersonId,
    pub name: String,
    pub channel: u32,
    pub sent: u64,
    pub text: String,
}

fn context(log: &Log, key: &KeyId) -> Vec<u8> {
    crypto::encode(&(PURPOSE, log.group(), key))
}

pub fn write(
    log: &Log,
    identity: &Identity,
    channel: u32,
    sent: u64,
    text: &str,
) -> Result<Envelope> {
    if text.is_empty() || text.chars().count() > MAX_TEXT {
        return Err(Error::TooLarge);
    }
    let key = log
        .current_key(identity)
        .ok_or(Error::NotAllowed("this device lacks the group key"))?;
    let body = crypto::encode(&Body {
        id: crypto::random(),
        device: identity.device_id(),
        channel,
        sent,
        text: text.to_owned(),
    });
    let signature = crypto::sign(&identity.device_key(), PURPOSE, &body);
    let plain = crypto::encode(&(body, signature));
    let id = key_id(&key);
    Ok(Envelope {
        key: id,
        data: crypto::encrypt(&key, &context(log, &id), &plain),
    })
}

/// Only messages under the current key, from a current member, are shown.
pub fn read(log: &Log, identity: &Identity, envelope: &Envelope) -> Result<Message> {
    let state = log.state();
    let key = log
        .current_key(identity)
        .filter(|k| key_id(k) == envelope.key && state.key_id == envelope.key)
        .ok_or(Error::Decrypt)?;
    let plain = crypto::decrypt(&key, &context(log, &envelope.key), &envelope.data)?;
    let (body, signature): (Vec<u8>, Vec<u8>) = crypto::decode(&plain, MAX_BODY)?;
    let parsed: Body = crypto::decode(&body, MAX_BODY)?;
    let (from, member) = state
        .person_of(&parsed.device)
        .ok_or(Error::NotAllowed("not a member"))?;
    crypto::verify(&parsed.device, PURPOSE, &body, &signature)?;
    if parsed.text.chars().count() > MAX_TEXT {
        return Err(Error::TooLarge);
    }
    Ok(Message {
        id: parsed.id,
        from: *from,
        name: member.name.clone(),
        channel: parsed.channel,
        sent: parsed.sent,
        text: parsed.text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sec7_only_members_read_chat_and_removal_cuts_them_off() {
        let (ann, bob) = (Identity::generate(), Identity::generate());
        let (mut log, _) = Log::create(&ann, "g", "Ann").unwrap();
        log.admit(&ann, "Bob", bob.device_cert()).unwrap();
        let envelope = write(&log, &ann, 0, 1, "secret plans").unwrap();
        assert!(!envelope.data.windows(6).any(|w| w == b"secret"));
        let message = read(&log, &bob, &envelope).unwrap();
        assert_eq!(
            (message.name.as_str(), message.text.as_str()),
            ("Ann", "secret plans")
        );
        assert!(read(&log, &Identity::generate(), &envelope).is_err());

        log.remove(&ann, bob.person_id()).unwrap();
        let later = write(&log, &ann, 0, 2, "without Bob").unwrap();
        assert!(read(&log, &bob, &later).is_err());
        assert!(write(&log, &bob, 0, 3, "still here?").is_err());
    }
}
