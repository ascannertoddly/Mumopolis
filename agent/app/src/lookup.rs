//! CON-12 d and CON-13: the public BitTorrent lookup network, used as a place
//! to leave sealed address records. The nodes see only ciphertext and the
//! writer's internet address.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use mainline::async_dht::AsyncDht;
use mainline::{Dht, MutableItem, SigningKey};
use mumo_core::rendezvous::Slot;
use tokio::time::timeout;

const SALT: &[u8] = b"mumopolis";
const PATIENCE: Duration = Duration::from_secs(12);
/// Asking every node takes seconds; after the first answer, others that are
/// coming have mostly come.
const STRAGGLERS: Duration = Duration::from_millis(500);

#[derive(Clone)]
pub struct Lookup(AsyncDht);

impl Lookup {
    /// `entry` replaces the network's public entry nodes, for tests.
    pub fn start(entry: &[String]) -> Option<Self> {
        let mut builder = Dht::builder();
        if !entry.is_empty() {
            builder.bootstrap(entry);
            let local = entry
                .iter()
                .all(|e| e.parse::<SocketAddr>().is_ok_and(|a| a.ip().is_loopback()));
            if local {
                builder.bind_address(Ipv4Addr::LOCALHOST);
            }
        }
        builder.build().ok().map(|dht| Self(dht.as_async()))
    }

    /// Leave `data` at `slot`, replacing what was there. Items expire after a
    /// couple of hours.
    pub async fn put(&self, slot: &Slot, data: &[u8]) -> bool {
        // Later writers must have higher numbers.
        let number = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|t| i64::try_from(t.as_millis()).ok())
            .unwrap_or_default();
        let key = SigningKey::from_bytes(&slot.signing_seed());
        let item = MutableItem::new(key, data, number, Some(SALT));
        let publish = async {
            self.0.bootstrapped().await;
            self.0.put_mutable(item, None).await.is_ok()
        };
        timeout(PATIENCE, publish).await.unwrap_or(false)
    }

    /// The newest thing left at `slot` that the first answers hold.
    pub async fn get(&self, slot: &Slot) -> Option<Vec<u8>> {
        let key = SigningKey::from_bytes(&slot.signing_seed());
        let public = key.verifying_key().to_bytes();
        let first = async {
            self.0.bootstrapped().await;
            let mut found = self.0.get_mutable(&public, Some(SALT), None);
            let item = found.next().await?;
            Some((item, found))
        };
        let (mut newest, mut found) = timeout(PATIENCE, first).await.ok()??;
        let _ = timeout(STRAGGLERS, async {
            while let Some(item) = found.next().await {
                if item.seq() > newest.seq() {
                    newest = item;
                }
            }
        })
        .await;
        Some(newest.value().to_vec())
    }
}
