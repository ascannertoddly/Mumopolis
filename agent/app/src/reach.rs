//! Getting through to each other (CON-2, CON-10 to CON-13, CON-16): the host
//! leaves its address on the lookup network and answers knocks by sending to
//! the caller's router from its own port, so that the caller's packets are let
//! in; a member tries every address, a tunnel, and says where it is calling
//! from.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, ensure};
use mumo_core::identity::{DeviceCert, DeviceId, Identity};
use mumo_core::invite::{self, Invite, MAX_ADDRESSES};
use mumo_core::membership::SignedOp;
use mumo_core::rendezvous::{self, Record, Slot};
use mumo_core::wire::{self, JoinRequest, Standing, Successor, ToHost, ToMember};
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use tokio::net::lookup_host;
use tokio::sync::watch;
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{sleep, sleep_until, timeout, Instant};

use crate::agent::{read_frame, Inbox, Message};
use crate::lan::Lan;
use crate::lookup::Lookup;
use crate::outside::is_private;
use crate::{net, stun, tunnel};

pub const HANDSHAKE_TIME: Duration = Duration::from_secs(10);
pub const NOT_THE_HOST: &str = "that is not the host";
const REPUBLISH: Duration = Duration::from_secs(30 * 60);
const RETRY_PUBLISH: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_secs(2);
/// Routers forget an unused UDP path after 30 seconds or more.
const KEEP_OPEN: Duration = Duration::from_secs(20);
const PUNCHES: u32 = 30;
/// Enough to leave our own routers, a second one or the provider's included,
/// and to die before the caller's.
const SHORT_HOPS: u32 = 4;
/// How many knocks go only that far.
const SHORT_PUNCHES: u32 = 20;
const PUNCH_EVERY: Duration = Duration::from_millis(500);
/// A record holds addresses a stranger chose, so only so many are sent to.
const MAX_PUNCHED: usize = 6;
/// How long the addresses get to answer by themselves before a member says
/// where it is, when it can.
const DIRECT: Duration = Duration::from_secs(4);
/// Then, once that is said, how long the host gets to notice and open its
/// router, and how long the round goes on after that.
const HOLD: Duration = Duration::from_secs(7);
const KNOCKING: Duration = Duration::from_secs(12);
/// How long saying it may take.
const SAYING: Duration = Duration::from_secs(14);
const TRY_EVERY: Duration = Duration::from_secs(4);
/// While a host is being looked for, rounds follow each other closely for this
/// many of them, so that a new host is found at once (HST-10).
const EAGER_ROUNDS: u32 = 20;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// What the host says about itself, and where.
#[derive(Clone)]
pub struct Advert {
    pub slot: Slot,
    pub record: Record,
}

/// Host: leave our records, again whenever they change and every so often.
pub async fn publish(
    lookup: Lookup,
    identity: Arc<Identity>,
    mut adverts: watch::Receiver<Vec<Advert>>,
) {
    loop {
        let mut wait = REPUBLISH;
        let current = adverts.borrow_and_update().clone();
        for Advert { slot, mut record } in current {
            record.time = now();
            if let Ok(sealed) = slot.seal(&record, &identity) {
                if !lookup.put(&slot, &sealed).await {
                    wait = RETRY_PUBLISH;
                }
            }
        }
        tokio::select! {
            changed = adverts.changed() => if changed.is_err() { return },
            () = sleep(wait) => {}
        }
    }
}

/// The form `socket` needs to send to `address`.
fn towards(socket: &UdpSocket, address: SocketAddr) -> SocketAddr {
    match (socket.local_addr(), address) {
        (Ok(local), SocketAddr::V4(v4)) if local.is_ipv6() => {
            SocketAddr::new(IpAddr::V6(v4.ip().to_ipv6_mapped()), v4.port())
        }
        _ => address,
    }
}

fn worth_knocking(address: &SocketAddr) -> bool {
    let ip = address.ip();
    address.port() != 0
        && !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        // A private address is no use from outside, and one on our own network
        // answers without help.
        && !matches!(ip, IpAddr::V4(v4) if is_private(v4) || v4.is_broadcast())
}

/// Send small packets from our port towards a caller, so that our router lets
/// their answer in. Their agent ignores the packets themselves.
async fn punch(socket: Arc<UdpSocket>, addresses: Vec<SocketAddr>) {
    let targets: Vec<SocketAddr> = addresses
        .into_iter()
        .filter(worth_knocking)
        .take(MAX_PUNCHED)
        .map(|a| towards(&socket, a))
        .collect();
    let hops = socket.ttl().unwrap_or(64);
    for count in 0..PUNCHES {
        // A router that hears from a stranger before its own side has spoken
        // may hold that against them. At first the knocks only need to leave
        // our side, so they are not let reach theirs. The limit is the whole
        // socket's, so a packet of a call sent at this moment may be lost and
        // sent again.
        let short = count < SHORT_PUNCHES && socket.set_ttl(SHORT_HOPS).is_ok();
        for target in &targets {
            let _ = socket.send_to(&[0], target);
        }
        if short {
            let _ = socket.set_ttl(hops);
        }
        sleep(PUNCH_EVERY).await;
    }
}

/// Watch one place, and knock back at whoever says there that they are calling.
async fn watch_place(lookup: Lookup, slot: Slot, socket: Arc<UdpSocket>) {
    // What was last found, so that one call is answered once.
    let mut answered = Vec::new();
    let mut knocking = JoinSet::new();
    loop {
        if let Some(data) = lookup.get(&slot).await.filter(|d| *d != answered) {
            if let Ok((_, record)) = slot.open(&data, now()) {
                // A newer call replaces the one being answered.
                knocking.shutdown().await;
                knocking.spawn(punch(socket.clone(), record.addresses));
                answered = data;
            }
        }
        sleep(POLL).await;
    }
}

/// Host: watch the places where someone who cannot get through says where they
/// are calling from. Each is watched by itself, so that a slow answer from one
/// does not hold up the others.
pub async fn answer_knocks(
    lookup: Lookup,
    mut slots: watch::Receiver<Vec<Slot>>,
    socket: Arc<UdpSocket>,
) {
    let mut watched = JoinSet::new();
    let mut places: HashMap<[u8; 32], AbortHandle> = HashMap::new();
    loop {
        let current = slots.borrow_and_update().clone();
        places.retain(|seed, task| {
            let wanted = current.iter().any(|s| s.signing_seed() == *seed);
            if !wanted {
                task.abort();
            }
            wanted
        });
        for slot in current {
            places.entry(slot.signing_seed()).or_insert_with(|| {
                watched.spawn(watch_place(lookup.clone(), slot, socket.clone()))
            });
        }
        tokio::select! {
            changed = slots.changed() => if changed.is_err() { return },
            Some(_) = watched.join_next() => {}
        }
    }
}

/// Host: keep the router's path for our port open, so that the outside address
/// in invites stays true. The answer is not needed.
pub async fn keep_open(socket: Arc<UdpSocket>, servers: Vec<String>) {
    loop {
        for server in &servers {
            let Ok(mut found) = lookup_host(server).await else {
                continue;
            };
            if let Some(address) = found.find(SocketAddr::is_ipv4) {
                let request = stun::request(&mumo_core::crypto::random());
                let _ = socket.send_to(&request, towards(&socket, address));
                break;
            }
        }
        sleep(KEEP_OPEN).await;
    }
}

/// Who a member expects to find, and what to tell them.
#[derive(Clone)]
pub struct Target {
    /// The members' devices, any of which may host (SEC-13). `None` while we
    /// have only an invite: the host then proves it knows it (INV-3).
    pub hosts: Option<Vec<DeviceId>>,
    /// Our copy of the group's history, so that a host that has missed some
    /// of it learns it (CHT-20).
    pub known: Vec<SignedOp>,
    pub addresses: Vec<SocketAddr>,
    pub tunnel: Option<String>,
    pub me: DeviceCert,
    /// Set until we have been admitted.
    pub join: Option<(String, [u8; 16])>,
}

/// The means beyond the addresses already known.
pub struct Means {
    pub lookup: Option<Lookup>,
    /// The home network (CON-12 c).
    pub lan: Option<Lan>,
    pub stun: Vec<String>,
    pub identity: Arc<Identity>,
    /// Where we say we are calling from.
    pub knock: Option<Slot>,
    /// Where the host says where it is, and the devices we believe there, or
    /// anyone while we have only an invite.
    pub host_record: Option<(Slot, Option<Vec<DeviceId>>)>,
}

struct Link {
    connection: Connection,
    send: SendStream,
    recv: RecvStream,
    host: DeviceId,
    standing: Standing,
    tunnel: Option<String>,
    /// Keeps a tunnel's local end working.
    bridge: Option<JoinSet<()>>,
}

/// Try one address: is the host we expect there? Nothing about us is sent yet
/// but our key, as part of the handshake.
async fn attempt(
    endpoint: Endpoint,
    address: SocketAddr,
    hosts: Option<Arc<Vec<DeviceId>>>,
) -> anyhow::Result<Link> {
    let address = net::dial_address(&endpoint, address);
    let connection = endpoint.connect(address, "mumopolis")?.await?;
    let (send, mut recv) = connection.accept_bi().await?;
    let ToMember::Hello { device, standing } =
        read_frame(&mut recv, wire::MAX_STRANGER_FRAME).await?
    else {
        bail!("no greeting");
    };
    device.verify()?;
    ensure!(
        hosts.is_none_or(|h| h.contains(&device.device))
            && device.device == net::peer_device(&connection)?,
        NOT_THE_HOST
    );
    Ok(Link {
        connection,
        send,
        recv,
        host: device.device,
        standing,
        tunnel: None,
        bridge: None,
    })
}

/// The same through a tunnel.
async fn attempt_tunnel(
    endpoint: Endpoint,
    name: String,
    hosts: Option<Arc<Vec<DeviceId>>>,
) -> anyhow::Result<Link> {
    let (local, bridge) = tunnel::bridge(&name).await?;
    let mut link = timeout(HANDSHAKE_TIME, attempt(endpoint, local, hosts)).await??;
    link.bridge = Some(bridge);
    link.tunnel = Some(name);
    Ok(link)
}

/// Say who we are, on the one connection we keep. The host has one place per
/// device, so greeting it on several would have each push out the last.
async fn introduce(link: &mut Link, target: &Target) -> anyhow::Result<()> {
    let join = match &target.join {
        Some((name, secret)) => Some(JoinRequest {
            invite: Invite::secret_id(secret),
            proof: invite::proof(secret, &net::binding(&link.connection)?),
            name: name.clone(),
        }),
        None => None,
    };
    let member = join.is_none();
    let hello = ToHost::Hello {
        device: target.me.clone(),
        join,
    };
    link.send.write_all(&wire::frame(&hello)).await?;
    if member {
        let known = ToHost::Known(target.known.clone());
        link.send.write_all(&wire::frame(&known)).await?;
    }
    Ok(())
}

/// A new source port for this round (CON-16). A router remembers where an
/// unanswered packet went, and our retries would keep that memory alive past a
/// port forward added since. Returns what the outside sees of it.
async fn new_port(
    endpoint: &Endpoint,
    stun_servers: &[String],
) -> (Option<u16>, Option<SocketAddr>) {
    // If no socket can be had, the old one still works.
    let Ok(socket) = net::bind(0) else {
        return (None, None);
    };
    let port = socket.local_addr().ok().map(|a| a.port());
    let mut seen = None;
    let socket = match socket
        .set_nonblocking(true)
        .and_then(|()| tokio::net::UdpSocket::from_std(socket))
    {
        Ok(socket) => {
            for server in stun_servers {
                seen = timeout(Duration::from_millis(1500), stun::query(&socket, server))
                    .await
                    .ok()
                    .flatten();
                if seen.is_some() {
                    break;
                }
            }
            socket.into_std()
        }
        Err(error) => Err(error),
    };
    if let Ok(socket) = socket {
        let _ = endpoint.rebind(socket);
    }
    (port, seen)
}

/// What a round tells the host, so that it can knock back.
async fn say_where(lookup: Lookup, slot: Slot, identity: Arc<Identity>, record: Record) {
    if let Ok(sealed) = slot.seal(&record, &identity) {
        lookup.put(&slot, &sealed).await;
    }
}

async fn host_record(
    lookup: Option<Lookup>,
    place: Option<(Slot, Option<Vec<DeviceId>>)>,
) -> Option<Record> {
    let (lookup, (slot, hosts)) = (lookup?, place?);
    let data = lookup.get(&slot).await?;
    let (writer, record) = slot.open(&data, now()).ok()?;
    // SEC-13: only a member may say where the host is.
    hosts.is_none_or(|h| h.contains(&writer)).then_some(record)
}

/// Try every known way and keep the first that works. Says so after each round
/// that fails, and tries again, less often as time goes on.
///
/// A round first tries the addresses as they are. If none answers and the
/// lookup network is there, it moves to a new port, says so there, and waits
/// for the host to open its router to that port before sending from it.
pub async fn dial(
    endpoint: Endpoint,
    mut target: Target,
    means: Means,
    inbox: Inbox,
    delay: Duration,
) {
    sleep(delay).await;
    let mut wait = Duration::from_secs(2);
    let hosts = target.hosts.clone().map(Arc::new);
    for round in 1.. {
        // CON-16.
        new_port(&endpoint, &[]).await;
        // A host on the home network, wherever it was last.
        if let Some((lan, (slot, _))) = means.lan.as_ref().zip(means.host_record.as_ref()) {
            let mut addresses = lan.find(slot);
            addresses.retain(|a| !target.addresses.contains(a));
            addresses.append(&mut target.addresses);
            addresses.truncate(MAX_ADDRESSES);
            target.addresses = addresses;
        }
        let patient = means.lookup.is_some();
        let knock = means.lookup.clone().zip(means.knock.clone());
        let start = Instant::now();
        let mut knocked = false;
        let mut end = start + if patient { DIRECT } else { HANDSHAKE_TIME };
        let mut next_try = start;
        let mut tunnel_at = Some(start + Duration::from_secs(3));
        let mut direct = JoinSet::new();
        let mut through_tunnel = JoinSet::new();
        // Saying where we are calling from.
        let mut saying = JoinSet::new();
        let mut someone_else_answered = false;
        let found = host_record(means.lookup.clone(), means.host_record.clone());
        tokio::pin!(found);
        let mut looking = patient && means.host_record.is_some();
        loop {
            let try_direct = next_try < end;
            let try_tunnel = tunnel_at.is_some() && target.tunnel.is_some();
            let idle = direct.is_empty()
                && saying.is_empty()
                && through_tunnel.is_empty()
                && !try_direct
                && !try_tunnel
                && !looking;
            if idle || Instant::now() >= end {
                let Some((lookup, slot)) = knock.clone().filter(|_| !knocked) else {
                    break;
                };
                knocked = true;
                // Nothing more may leave from the new port until the host has
                // had time to send to it first: a router that remembers what
                // it turned away would hold it against the host's knock.
                direct.shutdown().await;
                sleep(Duration::from_millis(300)).await;
                let (port, seen) = new_port(&endpoint, &means.stun).await;
                if let Some(port) = port {
                    let mut addresses: Vec<SocketAddr> = seen.into_iter().collect();
                    addresses.extend(net::local_addresses(port));
                    addresses.truncate(rendezvous::MAX_ADDRESSES);
                    let record = Record {
                        addresses,
                        tunnel: None,
                        time: now(),
                        term: 0,
                        connected: 0,
                    };
                    saying.spawn(say_where(lookup, slot, means.identity.clone(), record));
                }
                // Until it is said, there is nothing to time.
                end = Instant::now() + SAYING;
                next_try = end;
                continue;
            }
            tokio::select! {
                Some(_) = saying.join_next() => {
                    next_try = Instant::now() + HOLD;
                    end = next_try + KNOCKING;
                }
                () = sleep_until(next_try), if try_direct => {
                    next_try += TRY_EVERY;
                    for address in &target.addresses {
                        let attempt = attempt(endpoint.clone(), *address, hosts.clone());
                        direct.spawn(async move { timeout(HANDSHAKE_TIME, attempt).await? });
                    }
                }
                () = sleep_until(tunnel_at.unwrap_or(end)), if try_tunnel => {
                    tunnel_at = None;
                    if let Some(name) = target.tunnel.clone() {
                        through_tunnel.spawn(attempt_tunnel(endpoint.clone(), name, hosts.clone()));
                    }
                }
                record = &mut found, if looking => {
                    looking = false;
                    if let Some(record) = record {
                        let mut addresses = record.addresses.clone();
                        addresses.extend(target.addresses.iter().copied());
                        let mut unique = Vec::new();
                        for address in addresses {
                            if !unique.contains(&address) && unique.len() < MAX_ADDRESSES {
                                unique.push(address);
                            }
                        }
                        // Somewhere new is tried at once.
                        if !knocked && unique.iter().any(|a| !target.addresses.contains(a)) {
                            next_try = Instant::now();
                        }
                        target.addresses = unique;
                        // CON-10: so is a tunnel with a new name.
                        if record.tunnel != target.tunnel {
                            tunnel_at = Some(Instant::now());
                        }
                        target.tunnel.clone_from(&record.tunnel);
                        inbox.send(Message::HostRecord(record)).await;
                    }
                }
                Some(result) = direct.join_next() => {
                    match result {
                        Ok(Ok(link)) => {
                            if let Ok(()) = welcome_in(link, &target, &inbox).await {
                                return;
                            }
                        }
                        Ok(Err(error)) => {
                            someone_else_answered |= error.to_string() == NOT_THE_HOST;
                        }
                        Err(_) => {}
                    }
                }
                Some(result) = through_tunnel.join_next() => {
                    match result {
                        Ok(Ok(link)) => {
                            if let Ok(()) = welcome_in(link, &target, &inbox).await {
                                return;
                            }
                        }
                        Ok(Err(error)) => {
                            someone_else_answered |= error.to_string() == NOT_THE_HOST;
                        }
                        Err(_) => {}
                    }
                }
                () = sleep_until(end) => {}
            }
        }
        // Nothing keeps trying between rounds.
        direct.shutdown().await;
        through_tunnel.shutdown().await;
        inbox
            .send(Message::DialFailed {
                round,
                someone_else_answered,
            })
            .await;
        sleep(wait).await;
        let most = if round < EAGER_ROUNDS { 3 } else { 30 };
        wait = (wait * 2).min(Duration::from_secs(most));
    }
}

/// Another host of the group, found by a PC that hosts it too (HST-8).
pub struct Other {
    pub device: DeviceId,
    pub standing: Standing,
    pub at: Successor,
    connection: Connection,
    send: SendStream,
    _bridge: Option<JoinSet<()>>,
}

impl Other {
    /// Tell it that we have the better claim, and let it read that.
    pub async fn claim(mut self, me: DeviceCert, standing: Standing, at: Successor) {
        let claim = ToHost::Claim {
            device: me,
            standing,
            at,
        };
        if self.send.write_all(&wire::frame(&claim)).await.is_ok() {
            let _ = self.send.finish();
            // It closes once it has read it.
            let _ = timeout(Duration::from_secs(2), self.connection.closed()).await;
        }
    }
}

/// Look for another host at the places a member might host from. `hosts` are
/// the other members' devices.
pub async fn probe(
    endpoint: Endpoint,
    places: Vec<Successor>,
    hosts: Vec<DeviceId>,
) -> Option<Other> {
    let hosts = Some(Arc::new(hosts));
    let mut attempts = JoinSet::new();
    let mut seen = Vec::new();
    for place in places {
        for address in &place.addresses {
            if !seen.contains(address) && seen.len() < MAX_ADDRESSES * 4 {
                seen.push(*address);
                let found = attempt(endpoint.clone(), *address, hosts.clone());
                attempts.spawn(async move { timeout(HANDSHAKE_TIME, found).await? });
            }
        }
        if let Some(name) = place.tunnel.clone() {
            attempts.spawn(attempt_tunnel(endpoint.clone(), name, hosts.clone()));
        }
    }
    while let Some(result) = attempts.join_next().await {
        if let Ok(Ok(link)) = result {
            let address = link.connection.remote_address();
            return Some(Other {
                device: link.host,
                standing: link.standing,
                at: Successor {
                    device: link.host,
                    addresses: if link.bridge.is_none() {
                        vec![address]
                    } else {
                        Vec::new()
                    },
                    tunnel: link.tunnel,
                },
                connection: link.connection,
                send: link.send,
                _bridge: link.bridge,
            });
        }
    }
    None
}

/// Introduce ourselves on the connection that won, and hand it over.
async fn welcome_in(mut link: Link, target: &Target, inbox: &Inbox) -> anyhow::Result<()> {
    introduce(&mut link, target).await?;
    inbox
        .send(Message::Linked {
            connection: link.connection,
            send: link.send,
            recv: link.recv,
            bridge: link.bridge,
            host: link.host,
        })
        .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PC that says it is the group's host, whoever it is.
    async fn says_it_hosts() -> (SocketAddr, DeviceId) {
        let identity = Identity::generate();
        let endpoint = net::endpoint(net::bind(0).unwrap(), &identity, true).unwrap();
        let port = endpoint.local_addr().unwrap().port();
        let device = identity.device_cert();
        let id = identity.device_id();
        tokio::spawn(async move {
            while let Some(incoming) = endpoint.accept().await {
                let connection = incoming.await.unwrap();
                let (mut send, _recv) = connection.open_bi().await.unwrap();
                let hello = ToMember::Hello {
                    device: device.clone(),
                    standing: Standing {
                        term: 9,
                        connected: 9,
                    },
                };
                send.write_all(&wire::frame(&hello)).await.unwrap();
                connection.closed().await;
            }
        });
        (SocketAddr::from(([127, 0, 0, 1], port)), id)
    }

    #[tokio::test]
    async fn sec13_only_a_member_is_believed_to_be_the_host() {
        let (address, device) = says_it_hosts().await;
        let identity = Identity::generate();
        let endpoint = net::endpoint(net::bind(0).unwrap(), &identity, false).unwrap();
        let members = |d: DeviceId| Some(Arc::new(vec![d]));

        let refused = attempt(endpoint.clone(), address, members(identity.device_id())).await;
        assert_eq!(refused.err().unwrap().to_string(), NOT_THE_HOST);
        assert!(attempt(endpoint, address, members(device)).await.is_ok());
    }

    #[test]
    fn con2_only_addresses_that_can_be_elsewhere_are_knocked_on() {
        for good in ["203.0.113.9:4000", "[2001:db8::1]:4000"] {
            assert!(worth_knocking(&good.parse().unwrap()), "{good}");
        }
        for bad in [
            "127.0.0.1:4000",
            "192.168.1.2:4000",
            "100.64.0.1:4000",
            "0.0.0.0:4000",
            "224.0.0.1:4000",
            "255.255.255.255:4000",
            "203.0.113.9:0",
            "[::1]:4000",
        ] {
            assert!(!worth_knocking(&bad.parse().unwrap()), "{bad}");
        }
    }
}
