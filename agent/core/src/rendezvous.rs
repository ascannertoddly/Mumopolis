//! CON-11 to CON-13 and SEC-12: the address records friends leave for each
//! other on the public lookup network. A record is signed by the device that
//! wrote it and then encrypted, so that the nodes holding it learn nothing.

use std::net::SocketAddr;

use serde::{Deserialize, Serialize};

use crate::crypto::{self, Key};
use crate::identity::{DeviceId, Identity};
use crate::invite::valid_tunnel;
use crate::{Error, Result};

const PURPOSE: &str = "mumopolis v1 address record";
/// BEP 44 allows 1000 bytes.
pub const MAX_SEALED: usize = 1000;
pub const MAX_ADDRESSES: usize = 8;
/// A record older than this is not used.
pub const LIFETIME_SECS: u64 = 2 * 60 * 60;
/// How far ahead the writer's clock may be.
const CLOCK_SKEW_SECS: u64 = 5 * 60;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub addresses: Vec<SocketAddr>,
    /// The host of a tunnel to this PC, if it has one on.
    pub tunnel: Option<String>,
    /// Unix seconds, by the writer's clock.
    pub time: u64,
    /// A host's term and how many members it has (HST-6); zero otherwise.
    pub term: u64,
    pub connected: u32,
}

/// One place on the lookup network. Whoever knows the secret it comes from can
/// find, read and write it.
#[derive(Clone)]
pub struct Slot {
    signing: Key,
    encryption: Key,
}

impl Slot {
    fn derive(purpose: &str, secret: &[u8]) -> Self {
        Self {
            signing: crypto::hash(&format!("mumopolis v1 {purpose} slot signing"), secret),
            encryption: crypto::hash(&format!("mumopolis v1 {purpose} slot encryption"), secret),
        }
    }

    /// Where the host of a group says how to reach it. The group key changes
    /// when a member is removed, and the place with it (CON-13).
    pub fn host(group_key: &Key) -> Self {
        Self::derive("host", group_key)
    }

    /// Where a member who cannot get through says where they are.
    pub fn members(group_key: &Key) -> Self {
        Self::derive("members", group_key)
    }

    /// Where the host says how to reach it to someone who has only an invite
    /// (INV-3).
    pub fn invite_host(secret: &[u8; 16]) -> Self {
        Self::derive("invite host", secret)
    }

    /// The same for someone who has only an invite.
    pub fn invite(secret: &[u8; 16]) -> Self {
        Self::derive("invite", secret)
    }

    /// CON-12 c: what the host of this place calls itself on a home network
    /// during `hour`. It tells nothing to anyone without the secret.
    pub fn lan_name(&self, hour: u64) -> [u8; 16] {
        let mut data = self.encryption.to_vec();
        data.extend(hour.to_be_bytes());
        let hash = crypto::hash("mumopolis v1 lan name", &data);
        let mut name = [0; 16];
        name.copy_from_slice(&hash[..16]);
        name
    }

    /// The seed of the lookup network's own signing key for this place.
    pub fn signing_seed(&self) -> Key {
        self.signing
    }

    pub fn seal(&self, record: &Record, writer: &Identity) -> Result<Vec<u8>> {
        let body = crypto::encode(&(writer.device_id(), record));
        let signature = crypto::sign(&writer.device_key(), PURPOSE, &body);
        let sealed = crypto::encrypt(
            &self.encryption,
            PURPOSE.as_bytes(),
            &crypto::encode(&(body, signature)),
        );
        if record.addresses.len() > MAX_ADDRESSES || sealed.len() > MAX_SEALED {
            return Err(Error::TooLarge);
        }
        Ok(sealed)
    }

    /// The record and which device wrote it. The caller decides whether that
    /// device is one it wants to hear from.
    pub fn open(&self, data: &[u8], now: u64) -> Result<(DeviceId, Record)> {
        if data.len() > MAX_SEALED {
            return Err(Error::TooLarge);
        }
        let plain = crypto::decrypt(&self.encryption, PURPOSE.as_bytes(), data)?;
        let (body, signature): (Vec<u8>, Vec<u8>) = crypto::decode(&plain, MAX_SEALED)?;
        let (device, record): (DeviceId, Record) = crypto::decode(&body, MAX_SEALED)?;
        crypto::verify(&device, PURPOSE, &body, &signature)?;
        if record.addresses.len() > MAX_ADDRESSES {
            return Err(Error::TooLarge);
        }
        if record.tunnel.as_deref().is_some_and(|t| !valid_tunnel(t)) {
            return Err(Error::Malformed);
        }
        if record.time + LIFETIME_SECS < now || record.time > now + CLOCK_SKEW_SECS {
            return Err(Error::NotAllowed("the record is out of date"));
        }
        Ok((device, record))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn record(time: u64) -> Record {
        Record {
            addresses: vec!["203.0.113.9:4000".parse().unwrap()],
            tunnel: Some("a-b-c.trycloudflare.com".to_owned()),
            time,
            term: 3,
            connected: 2,
        }
    }

    #[test]
    fn con13_a_record_is_read_only_with_the_secret_and_only_while_fresh() {
        let writer = Identity::generate();
        let slot = Slot::host(&[1; 32]);
        let sealed = slot.seal(&record(1000), &writer).unwrap();
        assert!(!sealed.windows(5).any(|w| w == b"cloud"));
        let (device, read) = slot.open(&sealed, 1000).unwrap();
        assert!(device == writer.device_id() && read == record(1000));
        assert!(slot.open(&sealed, 1000 + LIFETIME_SECS + 1).is_err());
        assert!(slot.open(&sealed, 1000 - CLOCK_SKEW_SECS - 1).is_err());
        for other in [
            Slot::host(&[2; 32]),
            Slot::members(&[1; 32]),
            Slot::invite(&[1; 16]),
        ] {
            assert!(other.open(&sealed, 1000).is_err());
            assert_ne!(other.signing_seed(), slot.signing_seed());
        }
    }

    #[test]
    fn sec12_a_full_record_fits_and_an_altered_one_is_refused() {
        let writer = Identity::generate();
        let slot = Slot::invite(&[3; 16]);
        let mut full = record(5);
        full.addresses = vec!["[2001:db8:1:2:3:4:5:6]:65535".parse().unwrap(); MAX_ADDRESSES];
        full.tunnel = Some(format!("{}.trycloudflare.com", "a".repeat(63)));
        let mut sealed = slot.seal(&full, &writer).unwrap();
        *sealed.last_mut().unwrap() ^= 1;
        assert!(slot.open(&sealed, 5).is_err());
    }

    proptest! {
        #[test]
        fn sec4_arbitrary_records_are_refused_quietly(data in proptest::collection::vec(any::<u8>(), 0..1100)) {
            prop_assert!(Slot::host(&[0; 32]).open(&data, 0).is_err());
        }
    }
}
