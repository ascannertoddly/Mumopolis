//! CON-2 step 3 and CON-3: ask the router to forward our port, by PCP or
//! NAT-PMP, otherwise UPnP. Mappings are leases, renewed while we run and
//! removed when the group closes.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroU16;
use std::time::Duration;

use crab_nat::{InternetProtocol, PortMapping, PortMappingOptions, PortMappingType, TimeoutConfig};
use igd_next::aio::tokio::Tokio;
use igd_next::aio::Gateway;
use igd_next::{AddPortError, PortMappingProtocol, SearchOptions};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

const LEASE: u32 = 3600;
const RENEW: Duration = Duration::from_secs(1800);
/// Some routers take several seconds to answer.
const PCP_PATIENCE: Duration = Duration::from_secs(3);
const UPNP_PATIENCE: Duration = Duration::from_secs(10);
const DESCRIPTION: &str = "Mumopolis";

/// This PC's address on the home network: the one to forward a port to.
pub fn lan_ip() -> Option<Ipv4Addr> {
    let interface = netdev::get_default_interface().ok()?;
    Some(interface.ipv4.first()?.addr())
}

fn router_ip() -> Option<Ipv4Addr> {
    netdev::get_default_gateway().ok()?.ipv4.first().copied()
}

enum Kind {
    Pcp(PortMapping),
    Upnp {
        gateway: Box<Gateway<Tokio>>,
        local: SocketAddr,
        external_port: u16,
        lease: u32,
    },
}

impl Kind {
    async fn renew(&mut self) {
        match self {
            Kind::Pcp(mapping) => {
                let _ = mapping.renew().await;
            }
            Kind::Upnp {
                gateway,
                local,
                external_port,
                lease,
            } => {
                let _ = gateway
                    .add_port(
                        PortMappingProtocol::UDP,
                        *external_port,
                        *local,
                        *lease,
                        DESCRIPTION,
                    )
                    .await;
            }
        }
    }

    async fn remove(self) {
        match self {
            Kind::Pcp(mapping) => {
                let _ = mapping.try_drop().await;
            }
            Kind::Upnp {
                gateway,
                external_port,
                ..
            } => {
                let _ = gateway
                    .remove_port(PortMappingProtocol::UDP, external_port)
                    .await;
            }
        }
    }
}

struct Found {
    kind: Kind,
    external_port: u16,
    external_ip: Option<IpAddr>,
}

pub struct Mapping {
    pub external_port: u16,
    /// The router's outside address, when it says.
    pub external_ip: Option<IpAddr>,
    stop: tokio::sync::oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Mapping {
    /// The error says, in plain words, why no port was opened.
    pub async fn open(port: u16) -> Result<Self, String> {
        let number = NonZeroU16::new(port).ok_or("there is no port to open")?;
        let local = lan_ip().ok_or("this PC has no home network address")?;
        let found = match pcp(IpAddr::V4(local), number).await {
            Some(found) => found,
            None => upnp(SocketAddr::new(IpAddr::V4(local), port)).await?,
        };
        let Found {
            mut kind,
            external_port,
            external_ip,
        } = found;
        let (stop, mut stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = sleep(RENEW) => kind.renew().await,
                    _ = &mut stopped => break,
                }
            }
            kind.remove().await;
        });
        Ok(Self {
            external_port,
            external_ip,
            stop,
            task,
        })
    }

    pub async fn close(self) {
        let _ = self.stop.send(());
        let _ = timeout(PCP_PATIENCE, self.task).await;
    }
}

fn quick() -> TimeoutConfig {
    TimeoutConfig {
        initial_timeout: Duration::from_millis(250),
        max_retries: 2,
        max_retry_timeout: None,
    }
}

async fn pcp(client: IpAddr, port: NonZeroU16) -> Option<Found> {
    let router = router_ip()?;
    let options = PortMappingOptions {
        external_port: Some(port),
        lifetime_seconds: Some(LEASE),
        timeout_config: Some(quick()),
    };
    let request = PortMapping::new(
        IpAddr::V4(router).into(),
        client,
        InternetProtocol::Udp,
        port,
        options,
    );
    let mapping = timeout(PCP_PATIENCE, request).await.ok()?.ok()?;
    let external_ip = match mapping.mapping_type() {
        PortMappingType::Pcp { external_ip, .. } => Some(external_ip.to_canonical()),
        PortMappingType::NatPmp => {
            let ask = crab_nat::natpmp::external_address(IpAddr::V4(router).into(), Some(quick()));
            let answer = timeout(PCP_PATIENCE, ask).await.ok();
            answer.and_then(Result::ok).map(IpAddr::V4)
        }
    };
    Some(Found {
        external_port: mapping.external_port().get(),
        external_ip,
        kind: Kind::Pcp(mapping),
    })
}

async fn upnp(local: SocketAddr) -> Result<Found, String> {
    let mut options = SearchOptions::default();
    // Search from the home network adapter. Left to itself, Windows may send
    // the question out of a virtual adapter, where no router hears it.
    options.bind_addr = SocketAddr::new(local.ip(), 0);
    options.timeout = Some(Duration::from_secs(5));
    let attempt = async {
        let gateway = igd_next::aio::tokio::search_gateway(options)
            .await
            .map_err(|_| {
                "your router did not answer (UPnP and NAT-PMP may be turned off)".to_owned()
            })?;
        let port = local.port();
        let add =
            |lease| gateway.add_port(PortMappingProtocol::UDP, port, local, lease, DESCRIPTION);
        let mut lease = LEASE;
        let mut result = add(lease).await;
        // Some routers only keep permanent rules. We still remove ours.
        if matches!(result, Err(AddPortError::OnlyPermanentLeasesSupported)) {
            lease = 0;
            result = add(lease).await;
        }
        match result {
            Ok(()) => {}
            Err(AddPortError::PortInUse) => {
                return Err("your router already uses that port for another device".to_owned())
            }
            Err(AddPortError::ActionNotAuthorized) => {
                return Err("your router does not let programs open ports".to_owned())
            }
            Err(_) => return Err("your router refused to open the port".to_owned()),
        }
        let external_ip = gateway.get_external_ip().await.ok();
        Ok(Found {
            external_port: port,
            external_ip,
            kind: Kind::Upnp {
                gateway: Box::new(gateway.clone()),
                local,
                external_port: port,
                lease,
            },
        })
    };
    timeout(UPNP_PATIENCE, attempt)
        .await
        .map_err(|_| "your router took too long to answer".to_owned())?
}
