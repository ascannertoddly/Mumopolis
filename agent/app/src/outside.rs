//! How friends outside the home can reach this PC: its outside address, the
//! router's port, and what is in the way.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use crate::portmap::{self, Mapping};
use crate::{extip, net};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Router {
    /// "Local network only": nothing was asked.
    Off,
    /// The router forwards our port because we asked.
    Opened,
    /// It did not; a rule made by hand may still work.
    Closed,
    /// This PC has its outside address itself.
    NotNeeded,
}

pub struct Outside {
    pub port: u16,
    pub lan: Option<Ipv4Addr>,
    pub public: Option<Ipv4Addr>,
    pub router: Router,
    /// Why the router is closed.
    pub problem: String,
    /// The router's own outside address is not the one the internet sees.
    pub second_router: bool,
    mapping: Option<Mapping>,
    /// What a STUN server saw, if it was asked.
    seen: Option<SocketAddr>,
}

/// An address that only means something inside a home or a provider's network.
pub fn is_private(ip: Ipv4Addr) -> bool {
    let [first, second, ..] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        // Shared by internet providers (RFC 6598).
        || (first == 100 && (64..128).contains(&second))
}

fn behind_second_router(router_says: Option<IpAddr>, internet_sees: Option<Ipv4Addr>) -> bool {
    let Some(IpAddr::V4(router)) = router_says else {
        return false;
    };
    !router.is_unspecified()
        && (is_private(router) || internet_sees.is_some_and(|seen| seen != router))
}

impl Outside {
    pub fn local_only(port: u16) -> Self {
        Self {
            port,
            lan: portmap::lan_ip(),
            public: None,
            router: Router::Off,
            problem: String::new(),
            second_router: false,
            mapping: None,
            seen: None,
        }
    }

    pub async fn look(port: u16, ip_service: &str, seen: Option<SocketAddr>) -> Self {
        let mut outside = Self::local_only(port);
        outside.seen = seen;
        outside.public = extip::public_ip(ip_service).await.or(match seen {
            Some(SocketAddr::V4(address)) => Some(*address.ip()),
            _ => None,
        });
        if outside.lan.is_some() && outside.lan == outside.public {
            outside.router = Router::NotNeeded;
            return outside;
        }
        match Mapping::open(port).await {
            Ok(mapping) => {
                outside.router = Router::Opened;
                outside.second_router = behind_second_router(mapping.external_ip, outside.public);
                outside.mapping = Some(mapping);
            }
            Err(problem) => {
                outside.router = Router::Closed;
                outside.problem = problem;
            }
        }
        outside
    }

    /// The addresses for an invite, most likely to work first.
    pub fn addresses(&self, extra: &[SocketAddr]) -> Vec<SocketAddr> {
        let mut all: Vec<SocketAddr> = extra.to_vec();
        // Port 0 in an extra address means "the port in use".
        for address in all.iter_mut().filter(|a| a.port() == 0) {
            address.set_port(self.port);
        }
        if let Some(public) = self.public {
            if let Some(mapping) = &self.mapping {
                all.push(SocketAddr::new(public.into(), mapping.external_port));
            }
            // What a rule made by hand forwards.
            all.push(SocketAddr::new(public.into(), self.port));
        }
        all.extend(self.seen);
        all.extend(net::local_addresses(self.port));
        let mut unique = Vec::new();
        for address in all {
            if !unique.contains(&address) {
                unique.push(address);
            }
        }
        unique
    }

    /// Where a connection from outside would arrive.
    pub fn front_door(&self) -> Option<SocketAddr> {
        let port = self.mapping.as_ref().map_or(self.port, |m| m.external_port);
        Some(SocketAddr::new(self.public?.into(), port))
    }

    pub async fn close(self) {
        if let Some(mapping) = self.mapping {
            mapping.close().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    #[test]
    fn con5_a_second_router_is_recognised() {
        let public = Some(ip("203.0.113.9"));
        for router in ["192.168.0.2", "10.1.1.1", "100.72.0.1", "198.51.100.1"] {
            assert!(
                behind_second_router(Some(ip(router).into()), public),
                "{router}"
            );
        }
        assert!(!behind_second_router(
            Some(ip("203.0.113.9").into()),
            public
        ));
        assert!(!behind_second_router(None, public));
        assert!(!is_private(ip("100.128.0.1")));
    }

    #[test]
    fn con3_invites_carry_the_port_a_rule_made_by_hand_would_use() {
        let mut outside = Outside::local_only(30000);
        outside.public = Some(ip("203.0.113.9"));
        outside.seen = "203.0.113.9:51000".parse().ok();
        let addresses = outside.addresses(&[]);
        assert_eq!(addresses[0], "203.0.113.9:30000".parse().unwrap());
        assert!(addresses.contains(&"203.0.113.9:51000".parse().unwrap()));
    }
}
