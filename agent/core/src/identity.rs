//! ID-1: a person key, and device keys that the person key certifies.

use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::crypto::{self, Hash, OpenWith, SealTo};
use crate::{Error, Result};

/// A person's public signing key.
pub type PersonId = Hash;
/// A device's public signing key. It is also its TLS identity (ARC-6).
pub type DeviceId = Hash;

pub const MAX_NAME: usize = 64;

/// A display name that is safe to show: short, with no control characters.
pub fn check_name(name: &str) -> Result<()> {
    let ok = !name.trim().is_empty()
        && name.trim() == name
        && name.len() <= MAX_NAME
        && !name
            .chars()
            .any(|c| c.is_control() || is_direction_override(c));
    ok.then_some(()).ok_or(Error::Malformed)
}

fn is_direction_override(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// The person key's statement that a device belongs to them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCert {
    pub person: PersonId,
    pub device: DeviceId,
    /// X25519 and ML-KEM-768 keys that secrets are sealed to (CRY-2).
    pub box_key: Hash,
    pub kem_key: Vec<u8>,
    signature: Vec<u8>,
}

impl DeviceCert {
    const PURPOSE: &'static str = "mumopolis device certificate";

    fn body(person: &PersonId, device: &DeviceId, box_key: &Hash, kem_key: &[u8]) -> Vec<u8> {
        crypto::encode(&(person, device, box_key, kem_key))
    }

    pub fn verify(&self) -> Result<()> {
        if self.kem_key.len() != crypto::KEM_PUBLIC {
            return Err(Error::Malformed);
        }
        crypto::verify(
            &self.person,
            Self::PURPOSE,
            &Self::body(&self.person, &self.device, &self.box_key, &self.kem_key),
            &self.signature,
        )
    }

    pub fn seal_to(&self) -> SealTo<'_> {
        SealTo {
            x25519: &self.box_key,
            ml_kem: &self.kem_key,
        }
    }
}

/// The private keys of one person on one device (SEC-5: the caller stores
/// these protected, and they are never logged; there is no `Debug`).
#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct Identity {
    person_secret: Hash,
    device_secret: Hash,
    box_secret: Hash,
    kem_secret: Vec<u8>,
    kem_public: Vec<u8>,
}

/// The keys as builds before M2 stored them.
#[derive(Deserialize)]
struct Earlier {
    person_secret: Hash,
    device_secret: Hash,
    box_secret: Hash,
}

impl Identity {
    pub fn generate() -> Self {
        let (kem_secret, kem_public) = crypto::kem_keys();
        Self {
            person_secret: crypto::random(),
            device_secret: crypto::random(),
            box_secret: crypto::random(),
            kem_secret,
            kem_public,
        }
    }

    /// The same person and device, from keys saved by an earlier build, with
    /// the post-quantum key added.
    pub fn upgrade(stored: &[u8]) -> Result<Self> {
        let old: Earlier = crypto::decode(stored, 256)?;
        let (kem_secret, kem_public) = crypto::kem_keys();
        Ok(Self {
            person_secret: old.person_secret,
            device_secret: old.device_secret,
            box_secret: old.box_secret,
            kem_secret,
            kem_public,
        })
    }

    pub fn person_key(&self) -> SigningKey {
        SigningKey::from_bytes(&self.person_secret)
    }

    pub fn device_key(&self) -> SigningKey {
        SigningKey::from_bytes(&self.device_secret)
    }

    pub fn open_with(&self) -> OpenWith<'_> {
        OpenWith {
            x25519: StaticSecret::from(self.box_secret),
            ml_kem_secret: &self.kem_secret,
            ml_kem_public: &self.kem_public,
        }
    }

    pub fn person_id(&self) -> PersonId {
        self.person_key().verifying_key().to_bytes()
    }

    pub fn device_id(&self) -> DeviceId {
        self.device_key().verifying_key().to_bytes()
    }

    pub fn device_cert(&self) -> DeviceCert {
        let person = self.person_id();
        let device = self.device_id();
        let box_key = PublicKey::from(&StaticSecret::from(self.box_secret)).to_bytes();
        let kem_key = self.kem_public.clone();
        let signature = crypto::sign(
            &self.person_key(),
            DeviceCert::PURPOSE,
            &DeviceCert::body(&person, &device, &box_key, &kem_key),
        );
        DeviceCert {
            person,
            device,
            box_key,
            kem_key,
            signature,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id1_device_certificates_name_the_person_who_signed() {
        let cert = Identity::generate().device_cert();
        assert_eq!(cert.verify(), Ok(()));
        let mut forged = cert.clone();
        forged.device = Identity::generate().device_id();
        assert!(forged.verify().is_err());
        forged = cert;
        forged.person = Identity::generate().person_id();
        assert!(forged.verify().is_err());
    }

    #[test]
    fn names_with_control_or_direction_characters_are_refused() {
        assert!(check_name("Ann Ω").is_ok());
        for bad in ["", " a", "a\n", "a\u{202e}b", &"x".repeat(65)] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn cry2_keys_from_an_earlier_build_gain_a_post_quantum_key() {
        let stored = crypto::encode(&([1u8; 32], [2u8; 32], [3u8; 32]));
        let identity = Identity::upgrade(&stored).unwrap();
        assert_eq!(
            identity.person_id(),
            SigningKey::from_bytes(&[1; 32]).verifying_key().to_bytes()
        );
        assert_eq!(identity.device_cert().verify(), Ok(()));
        // What is saved afterwards is read as it is.
        assert!(crypto::decode::<Identity>(&stored, 8192).is_err());
        let again: Identity = crypto::decode(&crypto::encode(&identity), 8192).unwrap();
        assert_eq!(again.device_cert().kem_key, identity.device_cert().kem_key);
    }
}
