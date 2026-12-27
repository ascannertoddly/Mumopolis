//! Thin wrappers over audited libraries (spec 03). Every signed or encrypted
//! object carries a version and a purpose label. No primitives of our own.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroize;

use crate::{Error, Result};

pub type Hash = [u8; 32];
pub type Key = [u8; 32];

/// Version of every object in this crate. Purpose labels include it.
pub const VERSION: u8 = 1;

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    // Without a working random source nothing here is safe to continue.
    getrandom::fill(&mut bytes).expect("the operating system's random source failed");
    bytes
}

pub fn hash(purpose: &str, data: &[u8]) -> Hash {
    let mut hasher = blake3::Hasher::new_derive_key(purpose);
    hasher.update(data);
    *hasher.finalize().as_bytes()
}

pub fn encode<T: Serialize>(value: &T) -> Vec<u8> {
    postcard::to_stdvec(value).expect("our own types always serialise")
}

/// Strict decoding of untrusted bytes: bounded size and nothing left over.
pub fn decode<T: DeserializeOwned>(bytes: &[u8], max: usize) -> Result<T> {
    if bytes.len() > max {
        return Err(Error::TooLarge);
    }
    match postcard::take_from_bytes(bytes) {
        Ok((value, [])) => Ok(value),
        _ => Err(Error::Malformed),
    }
}

fn labelled(purpose: &str, body: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(purpose.len() + 2 + body.len());
    message.extend_from_slice(purpose.as_bytes());
    message.push(0);
    message.push(VERSION);
    message.extend_from_slice(body);
    message
}

pub fn sign(key: &SigningKey, purpose: &str, body: &[u8]) -> Vec<u8> {
    key.sign(&labelled(purpose, body)).to_bytes().to_vec()
}

pub fn verify(public: &Hash, purpose: &str, body: &[u8], signature: &[u8]) -> Result<()> {
    let key = VerifyingKey::from_bytes(public).map_err(|_| Error::BadSignature)?;
    let signature = Signature::from_slice(signature).map_err(|_| Error::BadSignature)?;
    key.verify_strict(&labelled(purpose, body), &signature)
        .map_err(|_| Error::BadSignature)
}

/// XChaCha20-Poly1305 with a random nonce, which is prefixed to the result.
pub fn encrypt(key: &Key, context: &[u8], plain: &[u8]) -> Vec<u8> {
    let nonce: [u8; 24] = random();
    let cipher = XChaCha20Poly1305::new(&(*key).into());
    let mut out = nonce.to_vec();
    out.extend(
        cipher
            .encrypt(
                &nonce.into(),
                Payload {
                    msg: plain,
                    aad: context,
                },
            )
            .expect("encrypting in memory cannot fail for these sizes"),
    );
    out
}

pub fn decrypt(key: &Key, context: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let (nonce, body) = data.split_at_checked(24).ok_or(Error::Decrypt)?;
    let nonce: [u8; 24] = nonce.try_into().map_err(|_| Error::Decrypt)?;
    XChaCha20Poly1305::new(&(*key).into())
        .decrypt(
            &nonce.into(),
            Payload {
                msg: body,
                aad: context,
            },
        )
        .map_err(|_| Error::Decrypt)
}

/// Something only the holder of one X25519 key can open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sealed {
    ephemeral: Hash,
    data: Vec<u8>,
}

fn shared_key(secret: &StaticSecret, other: &Hash, ephemeral: &Hash, to: &Hash) -> Result<Key> {
    let shared = secret.diffie_hellman(&PublicKey::from(*other));
    if !shared.was_contributory() {
        return Err(Error::Decrypt);
    }
    let mut material = [0; 96];
    material[..32].copy_from_slice(shared.as_bytes());
    material[32..64].copy_from_slice(ephemeral);
    material[64..].copy_from_slice(to);
    let key = hash("mumopolis v1 sealed box", &material);
    material.zeroize();
    Ok(key)
}

pub fn seal(to: &Hash, context: &[u8], plain: &[u8]) -> Result<Sealed> {
    let secret = StaticSecret::from(random::<32>());
    let ephemeral = PublicKey::from(&secret).to_bytes();
    let key = shared_key(&secret, to, &ephemeral, to)?;
    Ok(Sealed {
        ephemeral,
        data: encrypt(&key, context, plain),
    })
}

pub fn open(secret: &StaticSecret, context: &[u8], sealed: &Sealed) -> Result<Vec<u8>> {
    let to = PublicKey::from(secret).to_bytes();
    let key = shared_key(secret, &sealed.ephemeral, &sealed.ephemeral, &to)?;
    decrypt(&key, context, &sealed.data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_are_bound_to_their_purpose() {
        let key = SigningKey::from_bytes(&random());
        let public = key.verifying_key().to_bytes();
        let signature = sign(&key, "a", b"body");
        assert_eq!(verify(&public, "a", b"body", &signature), Ok(()));
        assert!(verify(&public, "b", b"body", &signature).is_err());
        assert!(verify(&public, "a", b"other", &signature).is_err());
    }

    #[test]
    fn sealed_and_encrypted_data_cannot_be_altered_or_opened_by_others() {
        let secret = StaticSecret::from(random::<32>());
        let public = PublicKey::from(&secret).to_bytes();
        let mut sealed = seal(&public, b"ctx", b"hello").unwrap();
        assert_eq!(open(&secret, b"ctx", &sealed).unwrap(), b"hello");
        assert!(open(&secret, b"other", &sealed).is_err());
        assert!(open(&StaticSecret::from(random::<32>()), b"ctx", &sealed).is_err());
        *sealed.data.last_mut().unwrap() ^= 1;
        assert!(open(&secret, b"ctx", &sealed).is_err());
        assert!(decrypt(&[0; 32], b"", &[1, 2, 3]).is_err());
    }
}
