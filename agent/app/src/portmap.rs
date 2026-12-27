//! CON-2 step 3 and CON-3: ask the router to forward our port, by PCP or
//! NAT-PMP, otherwise UPnP. Mappings are leases, renewed while we run and
//! removed when the group closes.

use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU16;
use std::time::Duration;

use crab_nat::{InternetProtocol, PortMapping, PortMappingOptions, TimeoutConfig};
use igd_next::aio::tokio::Tokio;
use igd_next::aio::Gateway;
use igd_next::{PortMappingProtocol, SearchOptions};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

const LEASE: u32 = 3600;
const RENEW: Duration = Duration::from_secs(1800);
const ATTEMPT: Duration = Duration::from_secs(4);
const DESCRIPTION: &str = "Mumopolis";

enum Kind {
    Pcp(PortMapping),
    Upnp {
        gateway: Box<Gateway<Tokio>>,
        local: SocketAddr,
        external_port: u16,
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
            } => {
                let _ = gateway
                    .add_port(
                        PortMappingProtocol::UDP,
                        *external_port,
                        *local,
                        LEASE,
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

pub struct Mapping {
    pub external_port: u16,
    /// The router's outside address, when it says.
    pub external_ip: Option<IpAddr>,
    stop: tokio::sync::oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Mapping {
    /// `None` if no router agreed to forward the port.
    pub async fn open(port: u16) -> Option<Self> {
        let number = NonZeroU16::new(port)?;
        let local = netdev::get_default_interface().ok()?;
        let client = IpAddr::V4(local.ipv4.first()?.addr());
        let (kind, external_port, external_ip) = match pcp(client, number).await {
            Some(found) => found,
            None => upnp(SocketAddr::new(client, port)).await?,
        };
        let (stop, mut stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let mut kind = kind;
            loop {
                tokio::select! {
                    () = sleep(RENEW) => kind.renew().await,
                    _ = &mut stopped => break,
                }
            }
            kind.remove().await;
        });
        Some(Self {
            external_port,
            external_ip,
            stop,
            task,
        })
    }

    pub async fn close(self) {
        let _ = self.stop.send(());
        let _ = timeout(ATTEMPT, self.task).await;
    }
}

async fn pcp(client: IpAddr, port: NonZeroU16) -> Option<(Kind, u16, Option<IpAddr>)> {
    let router = netdev::get_default_gateway().ok()?;
    let router = IpAddr::V4(*router.ipv4.first()?);
    let options = PortMappingOptions {
        external_port: Some(port),
        lifetime_seconds: Some(LEASE),
        timeout_config: Some(TimeoutConfig {
            initial_timeout: Duration::from_millis(250),
            max_retries: 2,
            max_retry_timeout: None,
        }),
    };
    let request = PortMapping::new(router.into(), client, InternetProtocol::Udp, port, options);
    let mapping = timeout(ATTEMPT, request).await.ok()?.ok()?;
    let external = mapping.external_port().get();
    Some((Kind::Pcp(mapping), external, None))
}

async fn upnp(local: SocketAddr) -> Option<(Kind, u16, Option<IpAddr>)> {
    let mut options = SearchOptions::default();
    options.timeout = Some(Duration::from_secs(3));
    let attempt = async {
        let gateway = igd_next::aio::tokio::search_gateway(options).await.ok()?;
        let port = local.port();
        gateway
            .add_port(PortMappingProtocol::UDP, port, local, LEASE, DESCRIPTION)
            .await
            .ok()?;
        let ip = gateway.get_external_ip().await.ok();
        let kind = Kind::Upnp {
            gateway: Box::new(gateway),
            local,
            external_port: port,
        };
        Some((kind, port, ip))
    };
    timeout(ATTEMPT, attempt).await.ok()?
}
