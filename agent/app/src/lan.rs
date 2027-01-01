//! CON-12 c: finding the host on the home network. The host announces itself
//! over multicast DNS under a name made from the group's secret, which changes
//! every hour. Others there learn only that some Mumopolis is about.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use mumo_core::rendezvous::Slot;
use tokio::sync::watch;

use crate::reach::Advert;

const SERVICE: &str = "_mumopolis._udp.local.";
const HOUR: u64 = 3600;
/// Anyone on the network may announce, so only so much is remembered.
const MAX_NAMES: usize = 256;
const MAX_ADDRESSES: usize = 8;

fn hour() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        / HOUR
}

fn name(slot: &Slot, hour: u64) -> String {
    hex::encode(slot.lan_name(hour))
}

/// A link-local address is no use without knowing which network card it is on.
fn usable(ip: IpAddr) -> bool {
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && match ip {
            IpAddr::V4(v4) => !v4.is_link_local(),
            IpAddr::V6(v6) => v6.segments()[0] & 0xffc0 != 0xfe80,
        }
}

#[derive(Clone)]
pub struct Lan {
    daemon: ServiceDaemon,
    /// What has been announced, by name.
    found: Arc<Mutex<HashMap<String, Vec<SocketAddr>>>>,
}

/// Withdraws what was announced when the announcing stops, however it stops.
struct Announced {
    daemon: ServiceDaemon,
    names: HashSet<String>,
}

impl Announced {
    fn set(&mut self, names: HashSet<String>, port: u16) {
        for gone in self.names.difference(&names) {
            let _ = self.daemon.unregister(&format!("{gone}.{SERVICE}"));
        }
        for new in names.difference(&self.names) {
            let host = format!("{new}.local.");
            let none: &[(&str, &str)] = &[];
            if let Ok(info) = ServiceInfo::new(SERVICE, new, &host, "", port, none) {
                let _ = self.daemon.register(info.enable_addr_auto());
            }
        }
        self.names = names;
    }
}

impl Drop for Announced {
    fn drop(&mut self) {
        self.set(HashSet::new(), 0);
    }
}

impl Lan {
    /// `None` if this PC will not let us, which only loses this one way of
    /// finding each other.
    pub fn start() -> Option<Self> {
        let daemon = ServiceDaemon::new().ok()?;
        let events = daemon.browse(SERVICE).ok()?;
        let found = Arc::new(Mutex::new(HashMap::new()));
        let lan = Self { daemon, found };
        let found = lan.found.clone();
        tokio::spawn(async move {
            while let Ok(event) = events.recv_async().await {
                let mut found = lock(&found);
                match event {
                    ServiceEvent::ServiceResolved(service) => {
                        let Some((name, _)) = service.fullname.split_once('.') else {
                            continue;
                        };
                        let addresses: Vec<SocketAddr> = service
                            .addresses
                            .iter()
                            .map(|a| SocketAddr::new(a.to_ip_addr(), service.port))
                            .filter(|a| usable(a.ip()))
                            .take(MAX_ADDRESSES)
                            .collect();
                        if found.len() < MAX_NAMES || found.contains_key(name) {
                            found.insert(name.to_string(), addresses);
                        }
                    }
                    ServiceEvent::ServiceRemoved(_, fullname) => {
                        if let Some((name, _)) = fullname.split_once('.') {
                            found.remove(name);
                        }
                    }
                    _ => {}
                }
            }
        });
        Some(lan)
    }

    /// Where the host of `slot` has said it is. The hours either side are
    /// looked for too, as clocks differ.
    pub fn find(&self, slot: &Slot) -> Vec<SocketAddr> {
        let now = hour();
        let found = lock(&self.found);
        [now, now.saturating_sub(1), now + 1]
            .iter()
            .filter_map(|h| found.get(&name(slot, *h)))
            .flatten()
            .copied()
            .collect()
    }

    /// Host: announce our port under the name of each place we advertise, for
    /// as long as this runs.
    pub async fn announce(self, port: u16, mut adverts: watch::Receiver<Vec<Advert>>) {
        let mut announced = Announced {
            daemon: self.daemon,
            names: HashSet::new(),
        };
        loop {
            let now = hour();
            let names = adverts
                .borrow_and_update()
                .iter()
                .map(|a| name(&a.slot, now))
                .collect();
            announced.set(names, port);
            tokio::select! {
                changed = adverts.changed() => if changed.is_err() { return },
                () = tokio::time::sleep(Duration::from_secs(60)) => {}
            }
        }
    }
}

fn lock(
    found: &Mutex<HashMap<String, Vec<SocketAddr>>>,
) -> MutexGuard<'_, HashMap<String, Vec<SocketAddr>>> {
    found.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mumo_core::rendezvous::Record;

    /// Needs a network card that carries multicast, which not every build
    /// machine has, so it is run by hand: `cargo test -p mumo-agent --lib
    /// con12 -- --ignored`.
    #[tokio::test]
    #[ignore = "needs multicast"]
    async fn con12_a_host_is_found_on_the_home_network() {
        let (host, member) = (Lan::start().unwrap(), Lan::start().unwrap());
        let slot = Slot::host(&[7; 32]);
        let advert = Advert {
            slot: Slot::host(&[7; 32]),
            record: Record {
                addresses: Vec::new(),
                tunnel: None,
                time: 0,
                term: 1,
                connected: 0,
            },
        };
        let (adverts, watched) = watch::channel(vec![advert]);
        let announcing = tokio::spawn(host.announce(40123, watched));
        let mut seen = Vec::new();
        for _ in 0..100 {
            seen = member.find(&slot);
            if !seen.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!seen.is_empty(), "not found");
        assert!(seen.iter().all(|a| a.port() == 40123));
        assert!(member.find(&Slot::host(&[8; 32])).is_empty());
        announcing.abort();
        drop(adverts);
    }
}
