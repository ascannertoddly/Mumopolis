//! Thin wrappers over audited libraries (spec 03). Every signed or encrypted
//! object carries a version and a purpose label. No primitives of our own.

use aws_lc_rs::kem::{Ciphertext, DecapsulationKey, EncapsulationKey, ML_KEM_768};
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

/// Lengths of ML-KEM-768 keys and ciphertexts (FIPS 203).
pub const KEM_PUBLIC: usize = 1184;
pub const KEM_SECRET: usize = 2400;
const KEM_CIPHERTEXT: usize = 1088;

/// CRY-2: what something is sealed to. An attacker has to break both X25519
/// and ML-KEM-768, so a future quantum computer is not enough.
#[derive(Clone, Copy)]
pub struct SealTo<'a> {
    pub x25519: &'a Hash,
    pub ml_kem: &'a [u8],
}

/// The private half. No `Debug`: keys are never logged.
pub struct OpenWith<'a> {
    pub x25519: StaticSecret,
    pub ml_kem_secret: &'a [u8],
    pub ml_kem_public: &'a [u8],
}

/// A new ML-KEM-768 key pair: the secret, then the public half.
pub fn kem_keys() -> (Vec<u8>, Vec<u8>) {
    // Failure means the library or the random source is broken.
    let secret = DecapsulationKey::generate(&ML_KEM_768).expect("ML-KEM key generation failed");
    let public = secret
        .encapsulation_key()
        .expect("a new key has a public half");
    let secret = secret.key_bytes().expect("a new key can be saved");
    let public = public.key_bytes().expect("a public key can be saved");
    (secret.as_ref().to_vec(), public.as_ref().to_vec())
}

/// Something only the holder of both private keys can open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sealed {
    ephemeral: Hash,
    kem: Vec<u8>,
    data: Vec<u8>,
}

fn shared_key(
    secret: &StaticSecret,
    other: &Hash,
    kem_shared: &[u8],
    transcript: [&[u8]; 4],
) -> Result<Key> {
    let shared = secret.diffie_hellman(&PublicKey::from(*other));
    if !shared.was_contributory() {
        return Err(Error::Decrypt);
    }
    // Both secrets, then everything that was sent or addressed. All but the
    // last two parts have fixed lengths, and those are fixed by ML-KEM-768.
    let mut material = Vec::new();
    material.extend_from_slice(shared.as_bytes());
    material.extend_from_slice(kem_shared);
    for part in transcript {
        material.extend_from_slice(part);
    }
    let key = hash("mumopolis v2 hybrid sealed box", &material);
    material.zeroize();
    Ok(key)
}

pub fn seal(to: SealTo<'_>, context: &[u8], plain: &[u8]) -> Result<Sealed> {
    if to.ml_kem.len() != KEM_PUBLIC {
        return Err(Error::Malformed);
    }
    let recipient = EncapsulationKey::new(&ML_KEM_768, to.ml_kem).map_err(|_| Error::Malformed)?;
    let (ciphertext, kem_shared) = recipient.encapsulate().map_err(|_| Error::Malformed)?;
    let secret = StaticSecret::from(random::<32>());
    let ephemeral = PublicKey::from(&secret).to_bytes();
    let key = shared_key(
        &secret,
        to.x25519,
        kem_shared.as_ref(),
        [&ephemeral, to.x25519, ciphertext.as_ref(), to.ml_kem],
    )?;
    Ok(Sealed {
        ephemeral,
        kem: ciphertext.as_ref().to_vec(),
        data: encrypt(&key, context, plain),
    })
}

pub fn open(with: &OpenWith<'_>, context: &[u8], sealed: &Sealed) -> Result<Vec<u8>> {
    if sealed.kem.len() != KEM_CIPHERTEXT || with.ml_kem_secret.len() != KEM_SECRET {
        return Err(Error::Decrypt);
    }
    let secret =
        DecapsulationKey::new(&ML_KEM_768, with.ml_kem_secret).map_err(|_| Error::Decrypt)?;
    let kem_shared = secret
        .decapsulate(Ciphertext::from(sealed.kem.as_slice()))
        .map_err(|_| Error::Decrypt)?;
    let to = PublicKey::from(&with.x25519).to_bytes();
    let key = shared_key(
        &with.x25519,
        &sealed.ephemeral,
        kem_shared.as_ref(),
        [&sealed.ephemeral, &to, &sealed.kem, with.ml_kem_public],
    )?;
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
    fn cry2_sealed_data_needs_both_private_keys_and_cannot_be_altered() {
        let x = StaticSecret::from(random::<32>());
        let public = PublicKey::from(&x).to_bytes();
        let (secret, kem_public) = kem_keys();
        assert_eq!((secret.len(), kem_public.len()), (KEM_SECRET, KEM_PUBLIC));
        let to = SealTo {
            x25519: &public,
            ml_kem: &kem_public,
        };
        let sealed = seal(to, b"ctx", b"hello").unwrap();
        let with = |x25519: StaticSecret, ml_kem_secret| OpenWith {
            x25519,
            ml_kem_secret,
            ml_kem_public: &kem_public,
        };
        let right = with(x.clone(), &secret);
        assert_eq!(open(&right, b"ctx", &sealed).unwrap(), b"hello");
        assert!(open(&right, b"other", &sealed).is_err());
        // Either private key alone is not enough.
        let (other, _) = kem_keys();
        assert!(open(&with(x.clone(), &other), b"ctx", &sealed).is_err());
        let stranger = StaticSecret::from(random::<32>());
        assert!(open(&with(stranger, &secret), b"ctx", &sealed).is_err());
        for part in 0..2 {
            let mut altered = sealed.clone();
            let bytes = if part == 0 {
                &mut altered.data
            } else {
                &mut altered.kem
            };
            *bytes.last_mut().unwrap() ^= 1;
            assert!(open(&right, b"ctx", &altered).is_err());
        }
        assert!(decrypt(&random(), b"", &[1, 2, 3]).is_err());
    }
}
