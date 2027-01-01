//! INV-1 and INV-2: invite links, the proof of the invite secret and the
//! comparison code.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

use crate::crypto::{self, Hash, VERSION};
use crate::identity::PersonId;
use crate::membership::GroupId;
use crate::{Error, Result};

pub const PREFIX: &str = "mumopolis://join/";
/// INV-1: 24 hours by default.
pub const LIFETIME_SECS: u64 = 24 * 60 * 60;
pub const MAX_ADDRESSES: usize = 16;
const MAX_LINK: usize = 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    pub group: GroupId,
    /// Who made the group: a host must show a group of theirs (INV-3).
    pub creator: PersonId,
    /// Single use (SEC-3). Never logged: there is no `Debug`.
    pub secret: [u8; 16],
    /// Unix seconds.
    pub expires: u64,
    pub addresses: Vec<SocketAddr>,
    /// The host of a tunnel to the inviter's PC (CON-9).
    pub tunnel: Option<String>,
}

/// A tunnel is only ever a Cloudflare quick tunnel, so that an invite or a
/// record cannot send this PC anywhere else (spec 08). An address on this PC
/// stands in for one in tests.
pub fn valid_tunnel(host: &str) -> bool {
    if let Ok(address) = host.parse::<SocketAddr>() {
        return address.ip().is_loopback();
    }
    host.strip_suffix(".trycloudflare.com").is_some_and(|name| {
        !name.is_empty()
            && name.len() <= 63
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

impl Invite {
    pub fn new(group: GroupId, creator: PersonId, now: u64, addresses: Vec<SocketAddr>) -> Self {
        Self {
            group,
            creator,
            secret: crypto::random(),
            expires: now.saturating_add(LIFETIME_SECS),
            addresses: addresses.into_iter().take(MAX_ADDRESSES).collect(),
            tunnel: None,
        }
    }

    pub fn link(&self) -> String {
        let mut bytes = vec![VERSION];
        bytes.extend(crypto::encode(self));
        format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))
    }

    /// Accepts what people actually paste: surrounding spaces, or a trailing
    /// slash added by a chat program.
    pub fn parse(link: &str) -> Result<Self> {
        let link = link.trim().trim_end_matches('/');
        if link.len() > MAX_LINK {
            return Err(Error::TooLarge);
        }
        let data = link.strip_prefix(PREFIX).ok_or(Error::Malformed)?;
        let bytes = URL_SAFE_NO_PAD.decode(data).map_err(|_| Error::Malformed)?;
        let [VERSION, rest @ ..] = bytes.as_slice() else {
            return Err(Error::Malformed);
        };
        let invite: Self = crypto::decode(rest, MAX_LINK)?;
        if invite.addresses.len() > MAX_ADDRESSES {
            return Err(Error::TooLarge);
        }
        if invite.tunnel.as_deref().is_some_and(|t| !valid_tunnel(t)) {
            return Err(Error::Malformed);
        }
        Ok(invite)
    }

    /// What the host stores instead of the secret.
    pub fn secret_id(secret: &[u8; 16]) -> Hash {
        crypto::hash("mumopolis v1 invite secret id", secret)
    }
}

/// Shows knowledge of the secret on one TLS connection only. `binding` is that
/// connection's exported keying material.
pub fn proof(secret: &[u8; 16], binding: &[u8; 32]) -> Hash {
    let key = crypto::hash("mumopolis v1 invite proof", secret);
    *blake3::keyed_hash(&key, binding).as_bytes()
}

/// INV-3: the host's side of the same, so that a newcomer knows it was told
/// about the invite.
pub fn host_proof(secret: &[u8; 16], binding: &[u8; 32]) -> Hash {
    let key = crypto::hash("mumopolis v1 invite host proof", secret);
    *blake3::keyed_hash(&key, binding).as_bytes()
}

/// Compares in constant time.
pub fn check_proof(secret: &[u8; 16], binding: &[u8; 32], given: &Hash) -> bool {
    blake3::Hash::from(proof(secret, binding)) == blake3::Hash::from(*given)
}

pub fn check_host_proof(secret: &[u8; 16], binding: &[u8; 32], given: &Hash) -> bool {
    blake3::Hash::from(host_proof(secret, binding)) == blake3::Hash::from(*given)
}

/// Six digits that the newcomer reads to the admin, so that the admin knows
/// whose request they are approving.
pub fn comparison_code(group: &GroupId, newcomer: &PersonId, device: &Hash) -> String {
    let digest = crypto::hash(
        "mumopolis v1 comparison code",
        &crypto::encode(&(group, newcomer, device)),
    );
    let number = u32::from_be_bytes(digest[..4].try_into().expect("four bytes")) % 1_000_000;
    format!("{:03} {:03}", number / 1000, number % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn inv1_a_link_round_trips_and_expires_after_a_day() {
        let invite = Invite::new(
            [1; 32],
            [2; 32],
            1000,
            vec![
                "192.168.1.2:4000".parse().unwrap(),
                "[2001:db8::1]:4000".parse().unwrap(),
            ],
        );
        assert_eq!(invite.expires, 1000 + 86400);
        let link = invite.link();
        assert!(Invite::parse(&format!("  {link}/\n")).unwrap() == invite);
        assert!(Invite::parse("mumble://example").is_err());
    }

    #[test]
    fn con9_only_a_cloudflare_quick_tunnel_is_accepted() {
        assert!(valid_tunnel("big-red-dog.trycloudflare.com"));
        assert!(valid_tunnel("127.0.0.1:4000"));
        for bad in [
            "example.com",
            "trycloudflare.com",
            ".trycloudflare.com",
            "a.b.trycloudflare.com",
            "evil.com/x.trycloudflare.com",
            "user@evil.com:1.trycloudflare.com",
            "10.0.0.1:80",
        ] {
            assert!(!valid_tunnel(bad), "{bad}");
        }
        let mut invite = Invite::new([1; 32], [2; 32], 0, Vec::new());
        invite.tunnel = Some("example.com".to_owned());
        assert!(Invite::parse(&invite.link()).is_err());
    }

    #[test]
    fn inv2_the_proof_is_bound_to_the_connection() {
        assert_ne!(proof(&[1; 16], &[1; 32]), proof(&[1; 16], &[2; 32]));
        assert_ne!(proof(&[1; 16], &[1; 32]), proof(&[2; 16], &[1; 32]));
    }

    proptest! {
        #[test]
        fn sec4_arbitrary_text_never_breaks_the_parser(data in ".{0,200}") {
            let _ = Invite::parse(&data);
            let _ = Invite::parse(&format!("{PREFIX}{data}"));
        }
    }
}
