//! ID-1: a person key, and device keys that the person key certifies.

use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::crypto::{self, Hash};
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
    /// X25519 key that group keys are sealed to.
    pub box_key: Hash,
    signature: Vec<u8>,
}

impl DeviceCert {
    const PURPOSE: &'static str = "mumopolis device certificate";

    fn body(person: &PersonId, device: &DeviceId, box_key: &Hash) -> Vec<u8> {
        crypto::encode(&(person, device, box_key))
    }

    pub fn verify(&self) -> Result<()> {
        crypto::verify(
            &self.person,
            Self::PURPOSE,
            &Self::body(&self.person, &self.device, &self.box_key),
            &self.signature,
        )
    }
}

/// The private keys of one person on one device (SEC-5: the caller stores
/// these protected, and they are never logged; there is no `Debug`).
#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct Identity {
    person_secret: Hash,
    device_secret: Hash,
    box_secret: Hash,
}

impl Identity {
    pub fn generate() -> Self {
        Self {
            person_secret: crypto::random(),
            device_secret: crypto::random(),
            box_secret: crypto::random(),
        }
    }

    pub fn person_key(&self) -> SigningKey {
        SigningKey::from_bytes(&self.person_secret)
    }

    pub fn device_key(&self) -> SigningKey {
        SigningKey::from_bytes(&self.device_secret)
    }

    pub fn box_secret(&self) -> StaticSecret {
        StaticSecret::from(self.box_secret)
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
        let box_key = PublicKey::from(&self.box_secret()).to_bytes();
        let signature = crypto::sign(
            &self.person_key(),
            DeviceCert::PURPOSE,
            &DeviceCert::body(&person, &device, &box_key),
        );
        DeviceCert {
            person,
            device,
            box_key,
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
}
