//! The agent's one task of control. It owns all state; network tasks only read
//! and write frames and report here.

mod host;
mod permanent;
mod usage;

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, ensure, Context};
use mumo_core::identity::{check_name, DeviceCert, DeviceId, Identity};
use mumo_core::invite::{self, Invite};
use mumo_core::membership::{GroupId, Log, SignedOp};
use mumo_core::rendezvous::{self, Record, Slot};
use mumo_core::wire::{
    self, JoinRequest, Pending, Refusal, Report, Standing, Successor, ToHost, ToMember,
};
use mumo_core::{chat, crypto};
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use serde::de::DeserializeOwned;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch, Semaphore};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{sleep, timeout};

use crate::agent::host::{As, MAX_ROOMS};
use crate::control::{Command, Event, GroupSummary, MemberInfo, Network, PendingInfo};
use crate::forward::{self, LocalPort, Upstream};
use crate::lan::Lan;
use crate::lookup::Lookup;
use crate::outside::{is_private, Outside, Router};
use crate::reach::{self, Advert, Means, Target, HANDSHAKE_TIME};
use crate::server::Server;
use crate::store::{Group, IssuedInvite, Store};
use crate::talk::{self, Db};
use crate::{extip, net, stun, tunnel};

/// SEC-4 limits on peers that have not yet shown who they are.
const MAX_HANDSHAKES: usize = 8;
const MAX_PENDING: usize = 10;
const MAX_INVITES: usize = 50;
/// Chat messages a member may send in ten seconds.
const CHAT_BURST: usize = 30;
const QUEUE: usize = 256;
/// The largest history a member may show when it connects.
const MAX_KNOWN: usize = 1024 * 1024;
/// How many unused invites are watched for a knock, newest first.
const INVITES_WATCHED: usize = 5;
/// How often old messages are cleared away (CHT-10).
const EXPIRY_CHECK: Duration = Duration::from_secs(3600);
/// How often a host checks that its outside address is still the same.
const ADDRESS_CHECK: Duration = Duration::from_secs(300);

pub struct Options {
    /// Mumble's server program, needed to host.
    pub server: Option<PathBuf>,
    /// CON-1 "Local network only": nothing outside is contacted.
    pub local_only: bool,
    /// CON-4.
    pub stun_servers: Vec<String>,
    /// Where to ask for the outside address first (CON-4).
    pub ip_service: String,
    /// Extra addresses to put in invites.
    pub advertise: Vec<SocketAddr>,
    /// CON-12: the lookup network's entry nodes, empty for the public ones.
    /// `None` does without the lookup network.
    pub lookup: Option<Vec<String>>,
    /// Cloudflare's program, if not where it is usually found (CON-9).
    pub cloudflared: Option<PathBuf>,
    /// For tests: the tunnel's address is its own end on this PC.
    pub tunnel_loopback: bool,
    /// HST-1: the speed test service, or `None` to do without.
    pub speed_test: Option<String>,
}

pub(crate) enum Message {
    /// A connection to our group server that has said hello.
    Arrived {
        connection: Connection,
        device: DeviceCert,
        join: Option<JoinRequest>,
        /// A member's copy of the group's history.
        known: Vec<SignedOp>,
        send: SendStream,
        recv: RecvStream,
    },
    /// Another PC hosting this group (HST-8).
    Claim {
        connection: Connection,
        device: DeviceId,
        standing: Standing,
        at: Successor,
    },
    /// What looking for another host found.
    Other(Option<Box<reach::Other>>),
    FromMember(u64, ToHost),
    /// HST-5: an admin asked for this PC to host instead.
    Move(DeviceId),
    MemberGone(u64),
    /// We reached the host.
    Linked {
        connection: Connection,
        send: SendStream,
        recv: RecvStream,
        bridge: Option<JoinSet<()>>,
        host: DeviceId,
    },
    /// The host's record was found on the lookup network.
    HostRecord(Record),
    /// The tunnel's name, and whether it was seen in public DNS.
    TunnelUp(String, bool),
    TunnelDown(String),
    TunnelInstalled(Result<(), String>),
    PublicAddress(Ipv4Addr),
    /// With the connection it came on, by its ID.
    FromHost(usize, ToMember),
    HostGone(usize),
    /// Time to see to who hosts.
    Tick,
    /// A round of trying to reach the host failed.
    DialFailed {
        round: u32,
        someone_else_answered: bool,
    },
    SelfTest(bool),
}

/// Messages carry the number of the session they belong to, so that late ones
/// from a closed group are ignored.
#[derive(Clone)]
pub(crate) struct Inbox {
    session: u64,
    sender: mpsc::Sender<(u64, Message)>,
}

impl Inbox {
    pub(crate) async fn send(&self, message: Message) -> bool {
        self.sender.send((self.session, message)).await.is_ok()
    }
}

struct Peer {
    connection: Connection,
    out: mpsc::Sender<Vec<u8>>,
    device: DeviceCert,
    /// Waiting for approval, under this name.
    pending: Option<String>,
    /// The stream to read once they are a member.
    recv: Option<RecvStream>,
    chats: VecDeque<Instant>,
    report: Option<Report>,
}

struct Hosting {
    server: Server,
    addresses: Vec<SocketAddr>,
    peers: HashMap<u64, Peer>,
    next_peer: u64,
    outside: Outside,
    self_test_passed: bool,
    friend_reached: bool,
    /// What the lookup network is told, and where it is watched.
    advert: watch::Sender<Vec<Advert>>,
    knocks: watch::Sender<Vec<Slot>>,
    tunnel: Tunnel,
    /// HST-6, and what a caller is greeted with.
    term: u64,
    standing: watch::Sender<Standing>,
    /// HST-18: who is next, and what was last said about it.
    next: Vec<Successor>,
    sent_next: Vec<u8>,
    ranked: Instant,
    /// HST-8: looking for another host.
    probing: bool,
    probed: Instant,
    /// HST-19.
    bad_since: Option<Instant>,
    waiting_since: Option<Instant>,
    /// HST-11: the voice rooms as last sent.
    rooms: Vec<u8>,
    rooms_file: PathBuf,
    /// Members have been told who hosts after us.
    left: bool,
}

impl Hosting {
    fn standing(&self) -> Standing {
        let connected = self.peers.values().filter(|p| p.pending.is_none()).count();
        Standing {
            term: self.term,
            connected: u32::try_from(connected).unwrap_or(u32::MAX),
        }
    }

    /// HST-11: pass on the voice rooms if they have changed.
    fn send_rooms(&mut self) {
        let Ok(rooms) = std::fs::read(&self.rooms_file) else {
            return;
        };
        if rooms != self.rooms && rooms.len() <= MAX_ROOMS {
            for peer in self.peers.values().filter(|p| p.pending.is_none()) {
                peer.send(&ToMember::Rooms(rooms.clone()));
            }
            self.rooms = rooms;
        }
    }

    /// HST-7: say who hosts after us.
    fn leave(&mut self, next: Vec<Successor>) {
        if !std::mem::replace(&mut self.left, true) {
            let message = ToMember::Leaving { next };
            for peer in self.peers.values().filter(|p| p.pending.is_none()) {
                peer.send(&message);
            }
        }
    }
}

#[derive(Default)]
struct Tunnel {
    task: Option<AbortHandle>,
    /// Set while friends can use it.
    name: Option<String>,
    /// What the client was last told, to tell it again.
    state: String,
    detail: String,
}

#[derive(Default)]
struct Joined {
    host: Option<(Connection, mpsc::Sender<Vec<u8>>)>,
    pending: Vec<Pending>,
    /// The task trying to reach the host.
    dialing: Option<AbortHandle>,
    /// This end of a tunnel, while the connection goes through one.
    bridge: Option<JoinSet<()>>,
    /// The voice server's certificate, once the host has let us in.
    certificate: Option<[u8; 32]>,
    /// The PC we are connected to, or were last.
    device: Option<DeviceId>,
    /// When to host ourselves if no host has answered (HST-7, HST-20).
    takeover: Option<Instant>,
    /// The connection that was lost, and when, to tell our own drops from the
    /// host's going.
    lost: Option<(DeviceId, Instant)>,
    /// Members connected to the host, ourselves included.
    online: u32,
    reported: Option<Instant>,
    /// Packets lost and sent at the last report.
    traffic: (u64, u64),
    /// HST-17: an upload being timed.
    timing: Option<(Instant, usize)>,
    public: Option<Ipv4Addr>,
}

// One for each group that is running, so the difference in size is no matter.
#[allow(clippy::large_enum_variant)]
enum Role {
    Host(Box<Hosting>),
    Member(Joined),
}

/// A group that is running: the one in view, or one we host behind it.
struct Session {
    /// Tells this run of the group apart from every other.
    number: u64,
    group: Group,
    log: Option<Log>,
    role: Role,
    upstream: watch::Sender<Upstream>,
    local: LocalPort,
    endpoint: Endpoint,
    tasks: JoinSet<()>,
    /// Permanent chat with the host, on the current connection.
    sync: talk::Sync,
    /// Keep it running out of view: this PC has a part in hosting it.
    keep: bool,
}

pub struct Agent {
    store: Store,
    /// CHT-11: every group's permanent chat.
    db: Db,
    identity: Arc<Identity>,
    options: Options,
    events: mpsc::UnboundedSender<Event>,
    inbox: mpsc::Sender<(u64, Message)>,
    received: mpsc::Receiver<(u64, Message)>,
    sessions: u64,
    /// The group in view.
    session: Option<Session>,
    /// Groups we host that are out of view. Looking at another group must not
    /// stop a server our friends are talking on.
    behind: Vec<Session>,
    /// Set while working on a group out of view, whose news the client is not
    /// shown.
    quiet: bool,
    hosts_started: bool,
    lookup: Option<Lookup>,
    /// CON-12 c. Also in "Local network only", where it is the point.
    lan: Option<Lan>,
    usage: usage::Usage,
}

fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn id(text: &str) -> anyhow::Result<[u8; 32]> {
    let mut out = [0; 32];
    hex::decode_to_slice(text, &mut out).context("that is not an ID")?;
    Ok(out)
}

pub(crate) async fn read_frame<T: DeserializeOwned>(
    recv: &mut RecvStream,
    max: usize,
) -> anyhow::Result<T> {
    let mut header = [0; 4];
    recv.read_exact(&mut header).await?;
    let len = wire::frame_len(header, max)?;
    let mut body = vec![0; len];
    recv.read_exact(&mut body).await?;
    Ok(crypto::decode(&body, max)?)
}

fn writer(tasks: &mut JoinSet<()>, mut send: SendStream) -> mpsc::Sender<Vec<u8>> {
    let (out, mut queue) = mpsc::channel::<Vec<u8>>(QUEUE);
    tasks.spawn(async move {
        while let Some(frame) = queue.recv().await {
            if send.write_all(&frame).await.is_err() {
                return;
            }
        }
        let _ = send.finish();
        let _ = send.stopped().await;
    });
    out
}

impl Peer {
    /// A peer that does not keep up is dropped rather than waited for.
    fn send(&self, message: &ToMember) {
        if self.out.try_send(wire::frame(message)).is_err() {
            self.connection.close(1u8.into(), b"too slow");
        }
    }
}

/// Say a last word, then close once it has had time to arrive.
fn dismiss(tasks: &mut JoinSet<()>, peer: Peer, message: &ToMember) {
    peer.send(message);
    tasks.spawn(async move {
        sleep(Duration::from_secs(1)).await;
        peer.connection.close(0u8.into(), b"goodbye");
    });
}

/// Members look for us on the port we had last time, so give a socket that is
/// still closing a moment before settling for another.
async fn bind_remembered(port: u16) -> anyhow::Result<std::net::UdpSocket> {
    for _ in 0..30 {
        if let Ok(socket) = net::bind(port) {
            return Ok(socket);
        }
        sleep(Duration::from_millis(100)).await;
    }
    net::bind(0)
}

/// Accept connections to the group we host.
async fn accept(
    endpoint: Endpoint,
    host: DeviceCert,
    standing: watch::Receiver<Standing>,
    inbox: Inbox,
) {
    let slots = Arc::new(Semaphore::new(MAX_HANDSHAKES));
    let mut greetings = JoinSet::new();
    loop {
        tokio::select! {
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else { return };
                // Make the caller prove its address before we spend anything.
                if !incoming.remote_address_validated() {
                    let _ = incoming.retry();
                    continue;
                }
                let Ok(slot) = slots.clone().try_acquire_owned() else {
                    incoming.refuse();
                    continue;
                };
                let (host, inbox) = (host.clone(), inbox.clone());
                let standing = standing.clone();
                greetings.spawn(async move {
                    let _slot = slot;
                    let greeting = greet(incoming, host, standing, inbox);
                    let _ = timeout(HANDSHAKE_TIME, greeting).await;
                });
            }
            Some(_) = greetings.join_next() => {}
        }
    }
}

async fn greet(
    incoming: quinn::Incoming,
    host: DeviceCert,
    standing: watch::Receiver<Standing>,
    inbox: Inbox,
) -> anyhow::Result<()> {
    let connection = incoming.await?;
    let (mut send, mut recv) = connection.open_bi().await?;
    let standing = *standing.borrow();
    let hello = ToMember::Hello {
        device: host,
        standing,
    };
    send.write_all(&wire::frame(&hello)).await?;
    let check = |device: &DeviceCert| {
        device.verify()?;
        ensure!(
            device.device == net::peer_device(&connection)?,
            "that key is someone else's"
        );
        anyhow::Ok(())
    };
    match read_frame(&mut recv, wire::MAX_STRANGER_FRAME).await? {
        ToHost::Hello { device, join } => {
            check(&device)?;
            // Someone who says they are a member shows what they know of the
            // group, in case we have missed their being let in (CHT-20).
            let known = if join.is_some() {
                Vec::new()
            } else {
                match read_frame(&mut recv, MAX_KNOWN).await? {
                    ToHost::Known(ops) => ops,
                    _ => bail!("no greeting"),
                }
            };
            inbox
                .send(Message::Arrived {
                    connection,
                    device,
                    join,
                    known,
                    send,
                    recv,
                })
                .await;
        }
        ToHost::Claim {
            device,
            standing,
            at,
        } => {
            check(&device)?;
            inbox
                .send(Message::Claim {
                    connection,
                    device: device.device,
                    standing,
                    at,
                })
                .await;
        }
        _ => bail!("no greeting"),
    }
    Ok(())
}

/// Why nothing answered, as far as the addresses tell.
fn unreachable_reason(addresses: &[SocketAddr], round: u32, someone_else: bool) -> String {
    if someone_else {
        return "another computer answered where the host should be; ask for a new invite"
            .to_owned();
    }
    let outside = addresses.iter().any(|a| match a.ip() {
        std::net::IpAddr::V4(ip) => !is_private(ip),
        std::net::IpAddr::V6(ip) => !ip.is_loopback(),
    });
    let hint = if outside {
        "check that the host is running Mumopolis; if it is, the host can turn on a Cloudflare \
         tunnel"
    } else {
        "the invite only holds home network addresses, so it works from the host's home only; \
         the host should choose Check again and send a new invite"
    };
    format!("the host did not answer (try {round}); {hint}. Still trying")
}

impl Agent {
    pub fn new(
        store: Store,
        options: Options,
        events: mpsc::UnboundedSender<Event>,
    ) -> anyhow::Result<Self> {
        let identity = Arc::new(store.identity()?);
        let db = Db::open(&store.dir().join("chat.db"), &*store.chat_key()?)?;
        let (inbox, received) = mpsc::channel(QUEUE);
        let usage = usage::Usage::start(&store)?;
        // CON-1: "Local network only" publishes nothing.
        let lookup = options
            .lookup
            .as_deref()
            .filter(|_| !options.local_only)
            .and_then(Lookup::start);
        Ok(Self {
            lookup,
            lan: Lan::start(),
            store,
            db,
            identity,
            options,
            events,
            inbox,
            received,
            sessions: 0,
            session: None,
            behind: Vec::new(),
            quiet: false,
            hosts_started: false,
            usage,
        })
    }

    fn emit(&self, event: Event) {
        if !self.quiet {
            let _ = self.events.send(event);
        }
    }

    fn inbox(&self, session: u64) -> Inbox {
        Inbox {
            session,
            sender: self.inbox.clone(),
        }
    }

    fn summaries(&self) -> Vec<GroupSummary> {
        self.store
            .groups()
            .into_iter()
            .map(|g| GroupSummary {
                group: hex::encode(g.id),
                name: match Log::load(g.id, g.ops.clone()) {
                    Ok(log) => log.state().name,
                    // Still waiting to be let in.
                    Err(_) if g.ops.is_empty() => String::new(),
                    Err(_) => "Old group (remove it and make it again)".to_owned(),
                },
                hosting: g.hosting,
                waiting: self
                    .behind
                    .iter()
                    .find(|s| s.group.id == g.id)
                    .map_or(0, Session::waiting),
            })
            .collect()
    }

    fn emit_groups(&self) {
        self.emit(Event::Groups {
            groups: self.summaries(),
            open: self.session.as_ref().map(|s| hex::encode(s.group.id)),
        });
    }

    /// Run until the client says quit or goes away.
    pub async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        let groups = self.summaries();
        self.emit(Event::Ready { groups });
        self.emit_hosting();
        let mut expiry = tokio::time::interval(EXPIRY_CHECK);
        let mut second = tokio::time::interval(Duration::from_secs(1));
        second.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = second.tick() => {
                    if let Err(error) = self.measure() {
                        self.emit(Event::Error { message: error.to_string() });
                    }
                    let running: Vec<u64> =
                        self.session.iter().chain(&self.behind).map(|s| s.number).collect();
                    for number in running {
                        if let Err(error) = self.deliver(number, Message::Tick).await {
                            self.emit(Event::Error { message: error.to_string() });
                        }
                    }
                }
                _ = expiry.tick() => {
                    if let Err(error) = self.expire_chats() {
                        self.emit(Event::Error { message: error.to_string() });
                    }
                }
                command = commands.recv() => match command {
                    None | Some(Command::Quit {}) => break,
                    Some(command) => {
                        let opens = matches!(
                            command,
                            Command::Open { .. }
                                | Command::CreateGroup { .. }
                                | Command::Join { .. }
                        );
                        if let Err(error) = self.command(command).await {
                            self.emit(Event::Error { message: error.to_string() });
                        }
                        // After the group asked for, so that it comes first.
                        if opens {
                            self.start_hosted().await;
                        }
                    }
                },
                Some((number, message)) = self.received.recv() => {
                    if let Err(error) = self.deliver(number, message).await {
                        self.emit(Event::Error { message: error.to_string() });
                    }
                }
            }
        }
        self.close().await;
    }

    async fn close(&mut self) {
        // A clean end is not a drop.
        let _ = self.usage.stop(&self.store);
        let behind = std::mem::take(&mut self.behind);
        for session in self.session.take().into_iter().chain(behind) {
            shut(session).await;
        }
    }

    /// Give up the view. A group we host keeps running behind; a connection to
    /// someone else's ends.
    async fn put_away(&mut self) {
        match self.session.take() {
            Some(session) if matches!(session.role, Role::Host(_)) || session.keep => {
                self.behind.push(session);
            }
            Some(session) => shut(session).await,
            None => {}
        }
    }

    /// Stop a group altogether, wherever it is.
    async fn stop(&mut self, group: GroupId) {
        if self.session.as_ref().is_some_and(|s| s.group.id == group) {
            if let Some(session) = self.session.take() {
                shut(session).await;
            }
        }
        if let Some(i) = self.behind.iter().position(|s| s.group.id == group) {
            shut(self.behind.swap_remove(i)).await;
        }
    }

    /// News from a running group. A group out of view is brought forward,
    /// silently, to deal with it.
    async fn deliver(&mut self, number: u64, message: Message) -> anyhow::Result<()> {
        if self.session.as_ref().is_some_and(|s| s.number == number) {
            return self.message(message).await;
        }
        let Some(i) = self.behind.iter().position(|s| s.number == number) else {
            // From a group that has been closed.
            return Ok(());
        };
        let other = self.behind.swap_remove(i);
        let waiting = other.waiting();
        let view = self.session.replace(other);
        self.quiet = true;
        let result = self.message(message).await;
        self.quiet = false;
        let other = std::mem::replace(&mut self.session, view);
        let now = other.as_ref().map(Session::waiting);
        self.behind.extend(other);
        // Someone asking to join is worth knowing about.
        if now != Some(waiting) {
            self.emit_groups();
        }
        result.context("in another group you host")
    }

    /// Every group this PC hosts, or last hosted, runs while the app does, in
    /// view or not.
    async fn start_hosted(&mut self) {
        if std::mem::replace(&mut self.hosts_started, true) {
            return;
        }
        for group in self.store.groups() {
            let running = self
                .session
                .iter()
                .chain(&self.behind)
                .any(|s| s.group.id == group.id);
            let hosted = group.hosting || self.store.handoff(&group.id).hosted;
            if !hosted || running {
                continue;
            }
            let view = self.session.take();
            self.quiet = true;
            let role = self.opening(&group);
            let started = self.start(group, role).await;
            self.quiet = false;
            self.behind
                .extend(std::mem::replace(&mut self.session, view));
            if let Err(error) = started {
                self.emit(Event::Error {
                    message: format!("a group you host did not start: {error}"),
                });
            }
        }
    }

    async fn command(&mut self, command: Command) -> anyhow::Result<()> {
        match command {
            Command::CreateGroup {
                group_name,
                my_name,
            } => {
                let (log, _) = Log::create(&self.identity, &group_name, &my_name)?;
                let group = Group {
                    id: log.group(),
                    ops: log.ops(),
                    my_name,
                    hosting: true,
                    host_person: self.identity.person_id(),
                    host_addresses: Vec::new(),
                    invites: Vec::new(),
                    server_password: hex::encode(crypto::random::<16>()),
                    joining: None,
                };
                self.store.save_group(&group)?;
                let opened = self.switch_to(group).await;
                // Listed even if it could not start, so it can be removed.
                self.emit_groups();
                opened
            }
            Command::Join { link, my_name } => {
                check_name(&my_name)?;
                let invite = Invite::parse(&link).context("that is not an invite link")?;
                ensure!(
                    invite.expires > now().as_secs(),
                    "that invite has expired; ask for a new one"
                );
                if let Ok(mut known) = self.store.group(&invite.group) {
                    ensure!(
                        !known.hosting,
                        "that invite is for the group this PC hosts; send it to a friend"
                    );
                    // Already a member: the invite brings newer addresses.
                    // Not yet let in: start again with the new invite.
                    if !known.ops.is_empty() {
                        ensure!(
                            known.host_person == invite.creator,
                            "that invite is for another group"
                        );
                        known.host_addresses = invite.addresses;
                        self.store.save_group(&known)?;
                        self.store
                            .set_host_tunnel(&known.id, invite.tunnel.as_deref())?;
                        let opened = self.switch_to(known).await;
                        self.emit_groups();
                        return opened;
                    }
                }
                let group = Group {
                    id: invite.group,
                    ops: Vec::new(),
                    my_name,
                    hosting: false,
                    host_person: invite.creator,
                    host_addresses: invite.addresses,
                    invites: Vec::new(),
                    server_password: String::new(),
                    joining: Some(invite.secret),
                };
                self.store.save_group(&group)?;
                self.store
                    .set_host_tunnel(&group.id, invite.tunnel.as_deref())?;
                let opened = self.switch_to(group).await;
                self.emit_groups();
                opened
            }
            Command::Open { group } => {
                let opened = self.open(id(&group)?).await;
                self.emit_groups();
                opened
            }
            Command::Leave { group } => {
                let group: GroupId = id(&group)?;
                self.stop(group).await;
                self.db.delete_group(&group)?;
                self.store.delete_group(&group)?;
                self.emit_groups();
                Ok(())
            }
            Command::Retry {} => self.retry().await,
            Command::Invite {} => self.invite(),
            Command::MoveHost { person } => self.move_to(id(&person)?).await,
            Command::HostingSettings {
                never_host,
                testing,
                upload_mbit,
            } => self.hosting_settings(never_host, testing, upload_mbit),
            Command::Approve { device } => self.approve(id(&device)?),
            Command::Refuse { device } => self.refuse(id(&device)?),
            Command::Remove { person } => {
                let person = id(&person)?;
                self.change(|log, me| log.remove(me, person))
            }
            Command::SetAdmin { person, admin } => {
                let person = id(&person)?;
                self.change(|log, me| {
                    log.append(
                        me,
                        mumo_core::membership::Action::SetAdmin { person, admin },
                    )
                })
            }
            Command::Chat { channel, text } => self.chat(channel, &text),
            Command::Tunnel { on, install } => self.set_tunnel(on, install),
            Command::Quit {} => Ok(()),
            chat => self.chat_command(chat),
        }
    }

    /// The socket, how others might reach it, and a second handle on it to
    /// send from the same port.
    async fn listen(
        &mut self,
        group: &GroupId,
    ) -> anyhow::Result<(Endpoint, Outside, std::net::UdpSocket)> {
        let port = self.store.group_port(group)?;
        let socket = bind_remembered(port).await?;
        let port = socket.local_addr()?.port();
        socket.set_nonblocking(true)?;
        let socket = tokio::net::UdpSocket::from_std(socket)?;
        let outside = if self.options.local_only {
            Outside::local_only(port)
        } else {
            let mut seen = None;
            for server in &self.options.stun_servers {
                seen = stun::query(&socket, server).await;
                if seen.is_some() {
                    break;
                }
            }
            Outside::look(port, &self.options.ip_service, seen).await
        };
        let socket = socket.into_std()?;
        let spare = socket.try_clone()?;
        let endpoint = net::endpoint(socket, &self.identity, true)?;
        Ok((endpoint, outside, spare))
    }

    fn emit_network(&self) {
        let Some(Session {
            role: Role::Host(hosting),
            ..
        }) = &self.session
        else {
            return;
        };
        let outside = &hosting.outside;
        let text = |ip: Option<std::net::Ipv4Addr>| ip.map(|i| i.to_string()).unwrap_or_default();
        self.emit(Event::Network(Network {
            port: outside.port,
            local_address: text(outside.lan),
            public_address: text(outside.public),
            router: match outside.router {
                Router::Off => "off",
                Router::Opened => "opened",
                Router::Closed => "closed",
                Router::NotNeeded => "not_needed",
            }
            .to_owned(),
            problem: outside.problem.clone(),
            second_router: outside.second_router,
            self_test_passed: hosting.self_test_passed,
            friend_reached: hosting.friend_reached,
        }));
    }

    /// Connect to our own outside address. Many routers do not allow that
    /// from inside, so only success means anything.
    fn test_front_door(&mut self) {
        let sender = self.inbox.clone();
        let me = self.identity.device_id();
        let identity = self.identity.clone();
        let Some(session) = &mut self.session else {
            return;
        };
        let Role::Host(hosting) = &session.role else {
            return;
        };
        let inbox = Inbox {
            session: session.number,
            sender,
        };
        let Some(address) = hosting.outside.front_door() else {
            return;
        };
        session.tasks.spawn(async move {
            let attempt = async {
                let endpoint = net::endpoint(net::bind(0)?, &identity, false)?;
                let to = net::dial_address(&endpoint, address);
                let connection = endpoint.connect(to, "mumopolis")?.await?;
                let ours = net::peer_device(&connection)? == me;
                connection.close(0u8.into(), b"test");
                anyhow::Ok(ours)
            };
            let passed = matches!(timeout(Duration::from_secs(4), attempt).await, Ok(Ok(true)));
            inbox.send(Message::SelfTest(passed)).await;
        });
    }

    /// Try again without restarting the app.
    async fn retry(&mut self) -> anyhow::Result<()> {
        let session = self.session.as_mut().context("open a group first")?;
        match &mut session.role {
            Role::Member(joined) => {
                if joined.host.is_none() {
                    if let Some(dialing) = joined.dialing.take() {
                        dialing.abort();
                    }
                    self.reconnect(Duration::ZERO);
                }
            }
            Role::Host(hosting) => {
                if !self.options.local_only {
                    let port = hosting.outside.port;
                    let old = std::mem::replace(&mut hosting.outside, Outside::local_only(port));
                    old.close().await;
                    hosting.outside = Outside::look(port, &self.options.ip_service, None).await;
                    hosting.addresses = hosting.outside.addresses(&self.options.advertise);
                    hosting.self_test_passed = false;
                }
                self.rendezvous();
                self.tell_addresses();
                self.emit_network();
                self.test_front_door();
            }
        }
        Ok(())
    }

    /// Bring a group into view. One that is already running is left running.
    async fn open(&mut self, group: GroupId) -> anyhow::Result<()> {
        if self.session.as_ref().is_some_and(|s| s.group.id == group) {
            return self.show_again().await;
        }
        let stored = self.store.group(&group)?;
        self.put_away().await;
        if let Some(i) = self.behind.iter().position(|s| s.group.id == group) {
            self.session = Some(self.behind.swap_remove(i));
            return self.show_again().await;
        }
        let role = self.opening(&stored);
        self.start(stored, role).await
    }

    /// Bring a new group into view, or one whose way in has changed.
    async fn switch_to(&mut self, group: Group) -> anyhow::Result<()> {
        if self
            .session
            .as_ref()
            .is_some_and(|s| s.group.id == group.id)
        {
            self.stop(group.id).await;
        }
        self.put_away().await;
        let role = self.opening(&group);
        self.start(group, role).await
    }

    /// Tell the client about the running group in view, so that it can connect
    /// to its voice again.
    async fn show_again(&mut self) -> anyhow::Result<()> {
        let session = self.session.as_ref().context("no group is open")?;
        self.emit_group();
        match &session.role {
            Role::Host(hosting) => {
                self.emit_voice(&hosting.server.certificate)?;
                self.emit_network();
                self.emit(Event::Tunnel {
                    state: hosting.tunnel.state.clone(),
                    detail: hosting.tunnel.detail.clone(),
                });
                self.tell_admins();
                Ok(())
            }
            Role::Member(joined) => match (&joined.host, joined.certificate) {
                (Some(_), Some(certificate)) => {
                    self.emit_voice(&certificate)?;
                    self.emit_pending(session.group.id, &joined.pending);
                    Ok(())
                }
                // Still waiting to be let in.
                (Some(_), None) => {
                    let code = invite::comparison_code(
                        &session.group.id,
                        &self.identity.person_id(),
                        &self.identity.device_id(),
                    );
                    self.emit(Event::Waiting { code });
                    Ok(())
                }
                (None, _) => self.retry().await,
            },
        }
    }

    /// Start running a group, in view.
    async fn start(&mut self, mut group: Group, role: As) -> anyhow::Result<()> {
        self.sessions += 1;
        let number = self.sessions;
        let inbox = self.inbox(number);
        let log = if group.ops.is_empty() {
            None
        } else {
            Some(Log::load(group.id, group.ops.clone()).context(
                "this group was made with an earlier build of Mumopolis; remove it and make it \
                 again",
            )?)
        };
        let (upstream, watching) = watch::channel(Upstream::Offline);
        let local = LocalPort::open(watching).await?;
        let mut tasks = JoinSet::new();
        let mut handoff = self.store.handoff(&group.id);
        let keep = role == As::Host || group.hosting || handoff.hosted;
        group.hosting = role == As::Host;
        if role == As::Host {
            handoff.term += 1;
            handoff.hosted = true;
        }
        let (role, endpoint) = if role == As::Host {
            let program = self
                .options
                .server
                .clone()
                .context("this PC has no voice server program")?;
            let dir = self.store.group_dir(&group.id);
            let state = log.as_ref().context("this group has no members")?.state();
            let server = Server::start(&program, &dir, &group.server_password, &state).await?;
            let (endpoint, outside, spare) = self.listen(&group.id).await?;
            let (standing, greeted) = watch::channel(Standing {
                term: handoff.term,
                connected: 0,
            });
            tasks.spawn(accept(
                endpoint.clone(),
                self.identity.device_cert(),
                greeted,
                inbox.clone(),
            ));
            let (advert, advertised) = watch::channel(Vec::new());
            let (knocks, watched) = watch::channel(Vec::new());
            let spare = Arc::new(spare);
            if !self.options.local_only {
                tasks.spawn(reach::keep_open(
                    spare.clone(),
                    self.options.stun_servers.clone(),
                ));
                tasks.spawn(watch_address(self.options.ip_service.clone(), inbox));
            }
            if let Some((lan, address)) = self.lan.clone().zip(endpoint.local_addr().ok()) {
                tasks.spawn(lan.announce(address.port(), advertised.clone()));
            }
            if let Some(lookup) = &self.lookup {
                tasks.spawn(reach::publish(
                    lookup.clone(),
                    self.identity.clone(),
                    advertised,
                ));
                tasks.spawn(reach::answer_knocks(lookup.clone(), watched, spare));
            }
            upstream.send_replace(Upstream::Server(forward::Local {
                address: server.address,
                roster: server.roster.clone(),
                person: hex::encode(self.identity.person_id()),
            }));
            let hosting = Box::new(Hosting {
                server,
                addresses: outside.addresses(&self.options.advertise),
                peers: HashMap::new(),
                next_peer: 0,
                outside,
                self_test_passed: false,
                friend_reached: false,
                advert,
                knocks,
                tunnel: Tunnel::default(),
                term: handoff.term,
                standing,
                next: Vec::new(),
                sent_next: Vec::new(),
                ranked: Instant::now(),
                probing: false,
                probed: Instant::now(),
                bad_since: None,
                waiting_since: None,
                rooms: Vec::new(),
                rooms_file: self.store.group_dir(&group.id).join("rooms.json"),
                left: false,
            });
            (Role::Host(hosting), endpoint)
        } else {
            let endpoint = net::endpoint(net::bind(0)?, &self.identity, false)?;
            let joined = Joined {
                takeover: match role {
                    As::Member { takeover } => takeover.map(|after| Instant::now() + after),
                    As::Host => None,
                },
                ..Joined::default()
            };
            if !self.options.local_only {
                let service = self.options.ip_service.clone();
                tasks.spawn(async move {
                    if let Some(address) = extip::public_ip(&service).await {
                        inbox.send(Message::PublicAddress(address)).await;
                    }
                });
            }
            (Role::Member(joined), endpoint)
        };
        if !group.ops.is_empty() {
            self.store.save_group(&group)?;
            self.store.set_handoff(&group.id, &handoff)?;
        }
        self.session = Some(Session {
            number,
            group,
            log,
            role,
            upstream,
            local,
            endpoint,
            tasks,
            sync: talk::Sync::new(),
            keep,
        });
        let session = self.session.as_ref().context("just opened")?;
        let session_id = session.group.id;
        match &session.role {
            Role::Host(hosting) => {
                let certificate = hosting.server.certificate;
                self.emit_group();
                self.emit_voice(&certificate)?;
                self.emit_network();
                self.test_front_door();
                self.rendezvous();
                let wanted = self.store.tunnel_wanted(&session_id);
                if wanted && !self.options.local_only {
                    self.set_tunnel(true, false)?;
                } else {
                    self.emit_tunnel("off", "");
                }
            }
            Role::Member(_) => {
                // What is stored here shows while the host is out of reach.
                self.emit_group();
                self.reconnect(Duration::ZERO);
            }
        }
        self.chat_started()
    }

    fn emit_voice(&self, certificate: &[u8; 32]) -> anyhow::Result<()> {
        let session = self.session.as_ref().context("no group is open")?;
        self.emit(Event::Voice {
            address: session.local.address.ip().to_string(),
            port: session.local.address.port(),
            password: session.group.server_password.clone(),
            server_certificate: hex::encode(certificate),
        });
        Ok(())
    }

    fn emit_group(&self) {
        let Some(session) = &self.session else { return };
        let Some(log) = &session.log else { return };
        let state = log.state();
        let host = match &session.role {
            Role::Host(_) => Some(self.identity.device_id()),
            Role::Member(joined) => joined.host.as_ref().and(joined.device),
        }
        .and_then(|device| Some(hex::encode(state.person_of(&device)?.0)))
        .unwrap_or_default();
        self.emit(Event::Group {
            group: hex::encode(session.group.id),
            name: state.name,
            me: hex::encode(self.identity.person_id()),
            hosting: session.group.hosting,
            host,
            members: state
                .members
                .iter()
                .map(|(person, m)| MemberInfo {
                    person: hex::encode(person),
                    name: m.name.clone(),
                    admin: m.admin,
                    creator: *person == state.creator,
                })
                .collect(),
        });
        self.emit_chat_lists();
    }

    fn emit_pending(&self, group: GroupId, pending: &[Pending]) {
        let people = pending
            .iter()
            .map(|p| PendingInfo {
                device: hex::encode(p.device.device),
                name: p.name.clone(),
                code: invite::comparison_code(&group, &p.device.person, &p.device.device),
            })
            .collect();
        self.emit(Event::Pending { people });
    }

    /// INV-3: any admin who is connected can invite, whoever hosts.
    fn invite(&mut self) -> anyhow::Result<()> {
        let me = self.identity.person_id();
        let session = self.session.as_mut().context("open a group first")?;
        let state = session.log.as_ref().context("not a member yet")?.state();
        ensure!(state.is_admin(&me), "only admins can invite");
        let time = now().as_secs();
        let (addresses, tunnel) = match &session.role {
            Role::Host(hosting) => (hosting.addresses.clone(), hosting.tunnel.name.clone()),
            Role::Member(joined) => {
                ensure!(joined.host.is_some(), "not connected to the host yet");
                (
                    session.group.host_addresses.clone(),
                    self.store.host_tunnel(&session.group.id),
                )
            }
        };
        let mut invite = Invite::new(session.group.id, state.creator, time, addresses);
        invite.tunnel = tunnel;
        let invites = &mut session.group.invites;
        invites.retain(|i| i.expires > time);
        ensure!(invites.len() < MAX_INVITES, "too many unused invites");
        invites.push(IssuedInvite {
            secret: invite.secret,
            expires: invite.expires,
            used_by: None,
        });
        self.store.save_group(&session.group)?;
        if let Role::Member(Joined {
            host: Some((_, out)),
            ..
        }) = &session.role
        {
            let _ = out.try_send(wire::frame(&ToHost::Invite {
                secret: invite.secret,
                expires: invite.expires,
            }));
        }
        self.emit(Event::Invite {
            link: invite.link(),
            expires: invite.expires,
        });
        self.rendezvous();
        Ok(())
    }

    fn approve(&mut self, device: DeviceId) -> anyhow::Result<()> {
        let session = self.session.as_ref().context("open a group first")?;
        let request = match &session.role {
            Role::Host(h) => h.peers.values().find_map(|p| {
                let name = p.pending.clone()?;
                (p.device.device == device).then(|| Pending {
                    device: p.device.clone(),
                    name,
                })
            }),
            Role::Member(j) => j
                .pending
                .iter()
                .find(|p| p.device.device == device)
                .cloned(),
        }
        .context("that person is no longer waiting")?;
        self.change(|log, me| log.admit(me, &request.name, request.device))
    }

    fn refuse(&mut self, device: DeviceId) -> anyhow::Result<()> {
        let session = self.session.as_mut().context("open a group first")?;
        let me = self.identity.person_id();
        ensure!(
            session
                .log
                .as_ref()
                .is_some_and(|l| l.state().is_admin(&me)),
            "only admins can refuse people"
        );
        match &mut session.role {
            Role::Member(joined) => {
                if let Some((_, out)) = &joined.host {
                    let _ = out.try_send(wire::frame(&ToHost::Refuse(device)));
                }
                Ok(())
            }
            Role::Host(_) => self.turn_away(device),
        }
    }

    /// Host: refuse someone who is waiting, and spend their invite.
    fn turn_away(&mut self, device: DeviceId) -> anyhow::Result<()> {
        let session = self.session.as_mut().context("open a group first")?;
        let Role::Host(hosting) = &mut session.role else {
            return Ok(());
        };
        let found = hosting
            .peers
            .iter()
            .find(|(_, p)| p.pending.is_some() && p.device.device == device)
            .map(|(n, _)| *n);
        if let Some(peer) = found.and_then(|n| hosting.peers.remove(&n)) {
            dismiss(
                &mut session.tasks,
                peer,
                &ToMember::Refused(Refusal::NotAccepted),
            );
        }
        session.group.invites.retain(|i| i.used_by != Some(device));
        self.store.save_group(&session.group)?;
        self.tell_admins();
        Ok(())
    }

    /// Host: who is waiting, to the local client and to admins elsewhere.
    fn tell_admins(&self) {
        let Some(session) = &self.session else { return };
        let (Role::Host(hosting), Some(log)) = (&session.role, &session.log) else {
            return;
        };
        let state = log.state();
        let pending: Vec<Pending> = hosting
            .peers
            .values()
            .filter_map(|p| {
                Some(Pending {
                    device: p.device.clone(),
                    name: p.pending.clone()?,
                })
            })
            .collect();
        for peer in hosting.peers.values() {
            if peer.pending.is_none() && state.is_admin(&peer.device.person) {
                peer.send(&ToMember::Pending(pending.clone()));
            }
        }
        if state.is_admin(&self.identity.person_id()) {
            self.emit_pending(session.group.id, &pending);
        }
    }

    /// Make a membership change as this person.
    fn change(
        &mut self,
        change: impl FnOnce(&mut Log, &Identity) -> mumo_core::Result<SignedOp>,
    ) -> anyhow::Result<()> {
        let session = self.session.as_mut().context("open a group first")?;
        if let Role::Member(joined) = &session.role {
            ensure!(joined.host.is_some(), "not connected to the host yet");
        }
        let log = session.log.as_mut().context("not a member yet")?;
        let op = change(log, &self.identity)?;
        session.group.ops = log.ops();
        match &session.role {
            Role::Member(joined) => {
                if let Some((_, out)) = &joined.host {
                    let _ = out.try_send(wire::frame(&ToHost::Ops(vec![op])));
                }
                self.store.save_group(&session.group)?;
                self.emit_group();
                self.chat_group_changed()
            }
            Role::Host(_) => self.changed(),
        }
    }

    /// Host: act on a changed membership log.
    fn changed(&mut self) -> anyhow::Result<()> {
        let session = self.session.as_mut().context("open a group first")?;
        let (Role::Host(hosting), Some(log)) = (&mut session.role, &mut session.log) else {
            return Ok(());
        };
        // A host that is not an admin leaves it to one.
        let state = log.state();
        if state.needs_rotation && state.is_admin(&self.identity.person_id()) {
            log.rotate(&self.identity)?;
        }
        let state = log.state();
        session.group.ops = log.ops();
        // VOI-9: before anyone new connects to it. A failure is reported at the
        // end, so that it cannot stop a removal.
        let told = hosting.server.roster.update(&state);

        let numbers: Vec<u64> = hosting.peers.keys().copied().collect();
        for number in numbers {
            let peer = &hosting.peers[&number];
            let member = state.person_of(&peer.device.device).is_some();
            match (&peer.pending, member) {
                // Still waiting.
                (Some(_), false) => {}
                // Just approved: the invite is spent.
                (Some(_), true) => {
                    let device = peer.device.device;
                    session.group.invites.retain(|i| i.used_by != Some(device));
                    let inbox = Inbox {
                        session: session.number,
                        sender: self.inbox.clone(),
                    };
                    let welcome = welcome(&session.group, hosting);
                    let server = local(&hosting.server, peer);
                    if let Some(peer) = hosting.peers.get_mut(&number) {
                        admit_peer(&mut session.tasks, number, peer, server, inbox);
                        peer.send(&welcome);
                    }
                }
                (None, true) => peer.send(&ToMember::Ops(session.group.ops.clone())),
                // INV-4: removed.
                (None, false) => {
                    if let Some(peer) = hosting.peers.remove(&number) {
                        let person = peer.device.person;
                        // They get the log, so they can see for themselves.
                        peer.send(&ToMember::Ops(session.group.ops.clone()));
                        dismiss(&mut session.tasks, peer, &ToMember::Removed(person));
                    }
                }
            }
        }
        self.store.save_group(&session.group)?;
        self.emit_group();
        self.tell_admins();
        self.rendezvous();
        self.chat_group_changed()?;
        told.context("could not tell the voice server about the change")
    }

    fn chat(&mut self, channel: u32, text: &str) -> anyhow::Result<()> {
        let session = self.session.as_ref().context("open a group first")?;
        let log = session.log.as_ref().context("not a member yet")?;
        let sent = u64::try_from(now().as_millis())?;
        let envelope = chat::write(log, &self.identity, channel, sent, text)?;
        match &session.role {
            Role::Host(hosting) => {
                for peer in hosting.peers.values().filter(|p| p.pending.is_none()) {
                    peer.send(&ToMember::Chat(envelope.clone()));
                }
            }
            Role::Member(joined) => {
                let (_, out) = joined.host.as_ref().context("not connected to the host")?;
                out.try_send(wire::frame(&ToHost::Chat(envelope.clone())))
                    .context("the connection is too slow")?;
            }
        }
        self.show(&envelope);
        Ok(())
    }

    fn show(&self, envelope: &chat::Envelope) {
        let Some(log) = self.session.as_ref().and_then(|s| s.log.as_ref()) else {
            return;
        };
        if let Ok(message) = chat::read(log, &self.identity, envelope) {
            self.emit(Event::Chat {
                from: hex::encode(message.from),
                name: message.name,
                channel: message.channel,
                sent: message.sent,
                text: message.text,
            });
        }
    }

    async fn message(&mut self, message: Message) -> anyhow::Result<()> {
        match message {
            Message::Arrived {
                connection,
                device,
                join,
                known,
                send,
                recv,
            } => self.arrived(connection, device, join, known, send, recv),
            Message::Claim {
                connection,
                device,
                standing,
                at,
            } => self.claimed(connection, device, standing, at).await,
            Message::Other(other) => self.found_other(other).await,
            Message::Tick => self.tick().await,
            Message::Move(device) => self.move_host(device).await,
            Message::FromMember(number, message) => self.member_says(number, message),
            Message::MemberGone(number) => {
                if let Some(Session {
                    role: Role::Host(hosting),
                    ..
                }) = &mut self.session
                {
                    hosting.peers.remove(&number);
                }
                self.tell_admins();
                self.rendezvous();
                Ok(())
            }
            Message::Linked {
                connection,
                send,
                recv,
                bridge,
                host,
            } => self.linked(connection, send, recv, bridge, host),
            Message::HostRecord(record) => self.found_host(record),
            Message::TunnelUp(name, findable) => {
                let note = if findable { "" } else { "unconfirmed" };
                self.tunnel_is(Some(name), note);
                Ok(())
            }
            Message::TunnelDown(problem) => {
                self.tunnel_is(None, &problem);
                Ok(())
            }
            Message::TunnelInstalled(Ok(())) => {
                if tunnel::find(self.options.cloudflared.as_deref()).is_none() {
                    self.emit_tunnel(
                        "failed",
                        "installed; restart Mumopolis and turn it on again",
                    );
                    return Ok(());
                }
                self.set_tunnel(true, false)
            }
            Message::TunnelInstalled(Err(problem)) => {
                self.emit_tunnel("failed", &problem);
                Ok(())
            }
            Message::PublicAddress(address) => {
                self.usage.seen_from(address);
                match self.session.as_mut().map(|s| &mut s.role) {
                    Some(Role::Host(hosting)) if hosting.outside.public != Some(address) => {
                        self.retry().await
                    }
                    Some(Role::Member(joined)) => {
                        joined.public = Some(address);
                        Ok(())
                    }
                    _ => Ok(()),
                }
            }
            Message::FromHost(link, message) => self.host_says(link, message),
            Message::DialFailed {
                round,
                someone_else_answered,
            } => {
                let session = self.session.as_ref().context("no group is open")?;
                let reason =
                    unreachable_reason(&session.group.host_addresses, round, someone_else_answered);
                self.emit(Event::Offline { reason });
                Ok(())
            }
            Message::SelfTest(passed) => {
                if let Some(Session {
                    role: Role::Host(hosting),
                    ..
                }) = &mut self.session
                {
                    hosting.self_test_passed = passed;
                }
                self.emit_network();
                Ok(())
            }
            Message::HostGone(link) => {
                if self.host_link() == Some(link) {
                    let after = self
                        .session
                        .as_ref()
                        .and_then(|s| self.after_losing(&s.group));
                    self.host_lost("lost the connection to the host", after, true);
                }
                Ok(())
            }
        }
    }

    /// SEC-1: decide what a connection may do from the membership log alone.
    fn arrived(
        &mut self,
        connection: Connection,
        device: DeviceCert,
        join: Option<JoinRequest>,
        known: Vec<SignedOp>,
        send: SendStream,
        recv: RecvStream,
    ) -> anyhow::Result<()> {
        let sender = self.inbox.clone();
        let session = self.session.as_mut().context("no group is open")?;
        let inbox = Inbox {
            session: session.number,
            sender,
        };
        let (Role::Host(hosting), Some(log)) = (&mut session.role, &mut session.log) else {
            return Ok(());
        };
        // CHT-20: take what they know of the group's history. From someone we
        // do not know, only if it shows that they are in it.
        let mut learned = false;
        if !known.is_empty() {
            let mut with = log.clone();
            if with.absorb(known).is_ok_and(|new| new > 0) {
                let known_here = log.state().person_of(&device.device).is_some();
                if known_here || with.state().person_of(&device.device).is_some() {
                    *log = with;
                    learned = true;
                }
            }
        }
        let state = log.state();
        let member = state
            .person_of(&device.device)
            .is_some_and(|(person, _)| *person == device.person);
        let mut refusal = Refusal::NotAccepted;
        let request = join.filter(|_| !member).and_then(|join| {
            check_name(&join.name).ok()?;
            let binding = net::binding(&connection).ok()?;
            let time = now().as_secs();
            let issued = session.group.invites.iter_mut().find(|i| {
                Invite::secret_id(&i.secret) == join.invite
                    && i.expires > time
                    && i.used_by.is_none_or(|d| d == device.device)
            })?;
            if !invite::check_proof(&issued.secret, &binding, &join.proof) {
                return None;
            }
            // Say so now, and leave the invite unused for another try.
            let wanted = join.name.to_lowercase();
            if state
                .members
                .values()
                .any(|m| m.name.to_lowercase() == wanted)
            {
                refusal = Refusal::NameTaken;
                return None;
            }
            if state.members.len() >= mumo_core::membership::MAX_MEMBERS {
                refusal = Refusal::Full;
                return None;
            }
            issued.used_by = Some(device.device);
            Some(join.name)
        });

        if member || request.is_some() {
            if let std::net::IpAddr::V4(from) = connection.remote_address().ip().to_canonical() {
                if !is_private(from) && Some(from) != hosting.outside.public {
                    hosting.friend_reached = true;
                }
            }
        }

        // A device has one connection; a newer one replaces the older.
        hosting.peers.retain(|_, p| {
            let same = p.device.device == device.device;
            if same {
                p.connection.close(0u8.into(), b"replaced");
            }
            !same
        });
        let waiting = hosting
            .peers
            .values()
            .filter(|p| p.pending.is_some())
            .count();
        let peer = Peer {
            connection: connection.clone(),
            out: writer(&mut session.tasks, send),
            device,
            pending: request,
            recv: Some(recv),
            chats: VecDeque::new(),
            report: None,
        };
        let number = hosting.next_peer;
        hosting.next_peer += 1;
        // INV-3: show a newcomer that we know their invite.
        let proof = session
            .group
            .invites
            .iter()
            .find(|i| i.used_by == Some(peer.device.device))
            .and_then(|i| {
                let binding = net::binding(&peer.connection).ok()?;
                Some(invite::host_proof(&i.secret, &binding))
            });
        if member {
            let mut peer = peer;
            peer.send(&welcome(&session.group, hosting));
            let server = local(&hosting.server, &peer);
            admit_peer(&mut session.tasks, number, &mut peer, server, inbox);
            hosting.peers.insert(number, peer);
            // Everything else is sent again, to them too.
            hosting.sent_next.clear();
            hosting.rooms.clear();
        } else if let Some(proof) =
            proof.filter(|_| peer.pending.is_some() && waiting < MAX_PENDING)
        {
            peer.send(&ToMember::Waiting(proof));
            session.tasks.spawn(async move {
                connection.closed().await;
                inbox.send(Message::MemberGone(number)).await;
            });
            hosting.peers.insert(number, peer);
            self.store.save_group(&session.group)?;
        } else {
            // Someone removed while away learns it from the signed log, up to
            // their removal and no further.
            if let Some(proof) = log.removal_of(&peer.device.device) {
                peer.send(&ToMember::Ops(proof));
            }
            dismiss(&mut session.tasks, peer, &ToMember::Refused(refusal));
        }
        hosting.standing.send_replace(hosting.standing());
        if member {
            let mut stats = self.store.stats();
            if hosting.friend_reached && !stats.reached {
                stats.reached = true;
                self.store.save_stats(&stats)?;
            }
        }
        if learned {
            return self.changed();
        }
        self.tell_admins();
        self.emit_network();
        self.rendezvous();
        Ok(())
    }

    fn member_says(&mut self, number: u64, message: ToHost) -> anyhow::Result<()> {
        let message = match message {
            ToHost::History(ask) => return self.serve_member(number, ask),
            other => other,
        };
        let session = self.session.as_mut().context("no group is open")?;
        let (Role::Host(hosting), Some(log)) = (&mut session.role, &mut session.log) else {
            return Ok(());
        };
        let Some(peer) = hosting.peers.get_mut(&number) else {
            return Ok(());
        };
        let state = log.state();
        if peer.pending.is_some() || state.person_of(&peer.device.device).is_none() {
            return Ok(());
        }
        let admin = state.is_admin(&peer.device.person);
        match message {
            ToHost::Hello { .. } | ToHost::History(_) | ToHost::Claim { .. } => {}
            ToHost::Known(ops) => {
                if log.absorb(ops).is_ok_and(|new| new > 0) {
                    return self.changed();
                }
            }
            ToHost::Report(mut report) => {
                report.addresses.truncate(rendezvous::MAX_ADDRESSES);
                // Someone new to rank is worth saying at once.
                if peer.report.replace(report).is_none() {
                    hosting.ranked = Instant::now()
                        .checked_sub(host::RANK_EVERY)
                        .unwrap_or_else(Instant::now);
                }
            }
            ToHost::Invite { secret, expires } => {
                let time = now().as_secs();
                session.group.invites.retain(|i| i.expires > time);
                let fine = admin
                    && expires > time
                    && expires <= time + invite::LIFETIME_SECS + 3600
                    && session.group.invites.len() < MAX_INVITES
                    && !session.group.invites.iter().any(|i| i.secret == secret);
                if fine {
                    session.group.invites.push(IssuedInvite {
                        secret,
                        expires,
                        used_by: None,
                    });
                    self.store.save_group(&session.group)?;
                    self.rendezvous();
                }
            }
            ToHost::MoveHost(device) => {
                if admin {
                    return self.move_then(device);
                }
            }
            ToHost::Probe(bytes) => {
                let received = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
                peer.send(&ToMember::ProbeDone(received));
            }
            ToHost::Ops(ops) => {
                let done = if admin {
                    let own = ops
                        .iter()
                        .all(|op| op.author() == Ok(peer.device.device) || log.contains(&op.id()));
                    own && log.merge(ops).is_ok()
                } else {
                    // Channel makers change channels, and nothing else.
                    log.accept(&peer.device.device, ops).is_ok()
                };
                if done {
                    return self.changed();
                }
                // Put their copy right.
                peer.send(&ToMember::Log(session.group.ops.clone()));
            }
            ToHost::Refuse(device) => {
                if admin {
                    return self.turn_away(device);
                }
            }
            ToHost::Chat(envelope) => {
                let time = Instant::now();
                peer.chats
                    .retain(|t| time.duration_since(*t) < Duration::from_secs(10));
                if peer.chats.len() >= CHAT_BURST {
                    return Ok(());
                }
                peer.chats.push_back(time);
                for (other, peer) in &hosting.peers {
                    if *other != number && peer.pending.is_none() {
                        peer.send(&ToMember::Chat(envelope.clone()));
                    }
                }
                self.show(&envelope);
            }
        }
        Ok(())
    }

    fn reconnect(&mut self, delay: Duration) {
        let sender = self.inbox.clone();
        let Some(session) = &mut self.session else {
            return;
        };
        let inbox = Inbox {
            session: session.number,
            sender,
        };
        let group = &session.group;
        let me = self.identity.device_id();
        // Any member may be the host (SEC-13).
        let hosts: Option<Vec<DeviceId>> = session.log.as_ref().map(|log| {
            log.state()
                .members
                .values()
                .flat_map(|m| m.devices.iter().map(|d| d.device))
                .filter(|d| *d != me)
                .collect()
        });
        // Where the host was, and where the next ones would be.
        let mut next = self.store.handoff(&group.id).next;
        next.retain(|s| s.device != me);
        let mut addresses = group.host_addresses.clone();
        addresses.extend(next.iter().flat_map(|s| s.addresses.iter().copied()));
        let target = Target {
            hosts: hosts.clone(),
            known: session.log.as_ref().map(Log::ops).unwrap_or_default(),
            addresses: merged(None, addresses),
            tunnel: self
                .store
                .host_tunnel(&group.id)
                .or_else(|| next.iter().find_map(|s| s.tunnel.clone())),
            me: self.identity.device_cert(),
            join: group.joining.map(|s| (group.my_name.clone(), s)),
        };
        let key = session
            .log
            .as_ref()
            .and_then(|log| log.current_key(&self.identity));
        let means = Means {
            lookup: self.lookup.clone(),
            lan: self.lan.clone(),
            stun: if self.options.local_only {
                Vec::new()
            } else {
                self.options.stun_servers.clone()
            },
            identity: self.identity.clone(),
            knock: match group.joining {
                Some(secret) => Some(Slot::invite(&secret)),
                None => key.as_ref().map(Slot::members),
            },
            host_record: match group.joining {
                Some(secret) => Some((Slot::invite_host(&secret), None)),
                None => key.as_ref().map(|key| (Slot::host(key), hosts)),
            },
        };
        let dialing = session.tasks.spawn(reach::dial(
            session.endpoint.clone(),
            target,
            means,
            inbox,
            delay,
        ));
        if let Role::Member(joined) = &mut session.role {
            joined.dialing = Some(dialing);
        }
        self.emit(Event::Connecting {});
    }

    /// Host: bring what the lookup network is told, and where it is watched for
    /// knocks, up to date (CON-11).
    fn rendezvous(&self) {
        let Some(session) = &self.session else { return };
        let (Role::Host(hosting), Some(log)) = (&session.role, &session.log) else {
            return;
        };
        let mut knocks = Vec::new();
        let mut adverts = Vec::new();
        let time = now().as_secs();
        let standing = hosting.standing();
        let mut addresses = hosting.addresses.clone();
        addresses.truncate(rendezvous::MAX_ADDRESSES);
        let record = Record {
            addresses,
            tunnel: hosting.tunnel.name.clone(),
            time: 0,
            term: standing.term,
            connected: standing.connected,
        };
        if let Some(key) = log.current_key(&self.identity) {
            let connected = hosting
                .peers
                .values()
                .filter(|p| p.pending.is_none())
                .count();
            // Nobody to wait for when everyone is here.
            if log.state().members.len() > connected + 1 {
                knocks.push(Slot::members(&key));
            }
            adverts.push(Advert {
                slot: Slot::host(&key),
                record: record.clone(),
            });
        }
        // INV-3: someone with only an invite finds us, whoever we are.
        for i in session
            .group
            .invites
            .iter()
            .rev()
            .filter(|i| i.expires > time)
            .take(INVITES_WATCHED)
        {
            knocks.push(Slot::invite(&i.secret));
            adverts.push(Advert {
                slot: Slot::invite_host(&i.secret),
                record: record.clone(),
            });
        }
        hosting.standing.send_replace(standing);
        hosting.knocks.send_replace(knocks);
        hosting.advert.send_if_modified(|current| {
            let same = current.len() == adverts.len()
                && current.iter().zip(&adverts).all(|(a, b)| {
                    a.slot.signing_seed() == b.slot.signing_seed() && a.record == b.record
                });
            if !same {
                *current = adverts;
            }
            !same
        });
    }

    /// Host: tell members who are here where to find us next time (CON-12).
    fn tell_addresses(&self) {
        let Some(session) = &self.session else { return };
        let Role::Host(hosting) = &session.role else {
            return;
        };
        for peer in hosting.peers.values().filter(|p| p.pending.is_none()) {
            peer.send(&ToMember::Addresses {
                addresses: hosting.addresses.clone(),
                tunnel: hosting.tunnel.name.clone(),
            });
        }
    }

    fn emit_tunnel(&mut self, state: &str, detail: &str) {
        if let Some(Session {
            role: Role::Host(hosting),
            ..
        }) = &mut self.session
        {
            state.clone_into(&mut hosting.tunnel.state);
            detail.clone_into(&mut hosting.tunnel.detail);
        }
        self.emit(Event::Tunnel {
            state: state.to_owned(),
            detail: detail.to_owned(),
        });
    }

    /// CON-9: the Cloudflare tunnel of the group we host.
    fn set_tunnel(&mut self, on: bool, install: bool) -> anyhow::Result<()> {
        let sender = self.inbox.clone();
        let session = self.session.as_mut().context("open a group first")?;
        let inbox = Inbox {
            session: session.number,
            sender,
        };
        let Role::Host(hosting) = &mut session.role else {
            bail!("only the PC that hosts the group can use a tunnel");
        };
        if on {
            ensure!(
                !self.options.local_only,
                "turn off \"home network only\" first"
            );
        }
        self.store.set_tunnel_wanted(&session.group.id, on)?;
        if let Some(task) = hosting.tunnel.task.take() {
            task.abort();
        }
        let was_up = hosting.tunnel.name.take().is_some();
        if !on {
            self.emit_tunnel("off", "");
        } else {
            let program = if self.options.tunnel_loopback {
                None
            } else {
                let Some(program) = tunnel::find(self.options.cloudflared.as_deref()) else {
                    if install {
                        session.tasks.spawn(async move {
                            let done = tunnel::install().await.map_err(|e| e.to_string());
                            inbox.send(Message::TunnelInstalled(done)).await;
                        });
                        self.emit_tunnel("installing", "");
                    } else {
                        self.emit_tunnel("missing", "");
                    }
                    return Ok(());
                };
                Some(program)
            };
            let port = session.endpoint.local_addr()?.port();
            let dir = self.store.group_dir(&session.group.id);
            let task = session.tasks.spawn(run_tunnel(program, port, dir, inbox));
            hosting.tunnel.task = Some(task);
            self.emit_tunnel("starting", "");
        }
        if was_up {
            self.rendezvous();
            self.tell_addresses();
        }
        Ok(())
    }

    /// Host: the tunnel came up or went away.
    fn tunnel_is(&mut self, name: Option<String>, problem: &str) {
        let Some(Session {
            role: Role::Host(hosting),
            ..
        }) = &mut self.session
        else {
            return;
        };
        let up = name.is_some();
        hosting.tunnel.name = name;
        self.rendezvous();
        self.tell_addresses();
        self.emit_tunnel(if up { "on" } else { "failed" }, problem);
    }

    /// Member: the lookup network says where the host is now.
    fn found_host(&mut self, record: Record) -> anyhow::Result<()> {
        let session = self.session.as_mut().context("no group is open")?;
        if !matches!(session.role, Role::Member(_)) {
            return Ok(());
        }
        let old = std::mem::take(&mut session.group.host_addresses);
        let mut listed = record.addresses;
        listed.extend(old);
        session.group.host_addresses = merged(None, listed);
        self.store.save_group(&session.group)?;
        self.store
            .set_host_tunnel(&session.group.id, usable(record.tunnel.as_deref()))
    }

    fn linked(
        &mut self,
        connection: Connection,
        send: SendStream,
        mut recv: RecvStream,
        bridge: Option<JoinSet<()>>,
        host: DeviceId,
    ) -> anyhow::Result<()> {
        let sender = self.inbox.clone();
        let number = self.session.as_ref().context("no group is open")?.number;
        let inbox = Inbox {
            session: number,
            sender,
        };
        let session = self.session.as_mut().context("no group is open")?;
        let Role::Member(joined) = &mut session.role else {
            return Ok(());
        };
        let link = connection.stable_id();
        joined.host = Some((connection, writer(&mut session.tasks, send)));
        joined.bridge = bridge;
        joined.certificate = None;
        joined.device = Some(host);
        joined.takeover = None;
        joined.reported = None;
        joined.traffic = (0, 0);
        joined.timing = None;
        session.tasks.spawn(async move {
            while let Ok(message) = read_frame(&mut recv, wire::MAX_MEMBER_FRAME).await {
                if !inbox.send(Message::FromHost(link, message)).await {
                    return;
                }
            }
            inbox.send(Message::HostGone(link)).await;
        });
        Ok(())
    }

    fn host_link(&self) -> Option<usize> {
        match &self.session.as_ref()?.role {
            Role::Member(joined) => joined.host.as_ref().map(|(c, _)| c.stable_id()),
            Role::Host(_) => None,
        }
    }

    /// `takeover` is how long until we host instead, and `unexpected` whether
    /// the host did not say it was going.
    fn host_lost(&mut self, reason: &str, takeover: Option<Duration>, unexpected: bool) {
        let Some(session) = &mut self.session else {
            return;
        };
        let Role::Member(joined) = &mut session.role else {
            return;
        };
        if let Some((connection, _)) = joined.host.take() {
            connection.close(0u8.into(), b"goodbye");
        }
        joined.pending.clear();
        joined.lost = joined
            .certificate
            .take()
            .filter(|_| unexpected)
            .and(joined.device)
            .map(|device| (device, Instant::now()));
        joined.takeover = takeover.map(|after| Instant::now() + after);
        if let Some(dialing) = joined.dialing.take() {
            dialing.abort();
        }
        session.sync = talk::Sync::new();
        session.upstream.send_replace(Upstream::Offline);
        self.emit(Event::Offline {
            reason: reason.to_owned(),
        });
        self.reconnect(Duration::from_secs(1));
    }

    fn host_says(&mut self, link: usize, message: ToMember) -> anyhow::Result<()> {
        let me = self.identity.person_id();
        let session = self.session.as_mut().context("no group is open")?;
        let Role::Member(joined) = &mut session.role else {
            return Ok(());
        };
        let Some((connection, out)) = joined.host.clone() else {
            return Ok(());
        };
        if connection.stable_id() != link {
            return Ok(());
        }
        match message {
            ToMember::Hello { .. } => {}
            ToMember::History(answer) => return self.host_answered(answer),
            ToMember::Poke => return self.poked(),
            ToMember::Waiting(proof) => {
                // INV-3: only a PC that was told about our invite.
                let binding = net::binding(&connection)?;
                let shown = session
                    .group
                    .joining
                    .is_some_and(|s| invite::check_host_proof(&s, &binding, &proof));
                if !shown {
                    self.host_lost("that computer is not hosting this group", None, false);
                    return Ok(());
                }
                let code =
                    invite::comparison_code(&session.group.id, &me, &self.identity.device_id());
                self.emit(Event::Waiting { code });
            }
            ToMember::Refused(refusal) => {
                let group = session.group.id;
                let joining = session.group.joining.is_some();
                session.tasks.abort_all();
                session.upstream.send_replace(Upstream::Offline);
                joined.host = None;
                joined.takeover = None;
                if joining {
                    self.store.delete_group(&group)?;
                }
                let reason = match refusal {
                    Refusal::NotAccepted => "the invite was not accepted; ask for a new one",
                    Refusal::NameTaken => {
                        "someone in the group already has your name; add the group again with \
                         another name"
                    }
                    Refusal::Full => "the group is full",
                };
                self.emit(Event::Offline {
                    reason: reason.to_owned(),
                });
                if joining {
                    self.session = None;
                    self.sessions += 1;
                    self.emit_groups();
                }
            }
            ToMember::Welcome {
                ops,
                server_password,
                server_certificate,
                addresses,
                tunnel,
                term,
            } => {
                let theirs: HashSet<[u8; 32]> = ops.iter().map(SignedOp::id).collect();
                // CHT-20: what either of us has missed, both get.
                let log = match &session.log {
                    Some(mine) => {
                        let mut log = mine.clone();
                        log.absorb(ops)?;
                        log
                    }
                    None => Log::load(session.group.id, ops)?,
                };
                let state = log.state();
                ensure!(
                    state.creator == session.group.host_person,
                    "the host sent a group that does not match the invite"
                );
                if !state.members.contains_key(&me) {
                    ensure!(session.log.is_some(), "the host sent a group without us");
                    return self.removed();
                }
                let lacking: Vec<SignedOp> = log
                    .ops()
                    .into_iter()
                    .filter(|op| !theirs.contains(&op.id()))
                    .collect();
                if !lacking.is_empty() {
                    let _ = out.try_send(wire::frame(&ToHost::Known(lacking)));
                }
                session.group.ops = log.ops();
                session.group.joining = None;
                session.group.server_password = server_password;
                joined.certificate = Some(server_certificate);
                // Keep the address that worked, whatever else the host lists.
                // One through a tunnel is only this PC's end of it.
                let worked = joined.bridge.is_none().then(|| connection.remote_address());
                session.group.host_addresses = merged(worked, addresses);
                session.log = Some(log);
                session.upstream.send_replace(Upstream::Host(connection));
                self.store.save_group(&session.group)?;
                self.store
                    .set_host_tunnel(&session.group.id, usable(tunnel.as_deref()))?;
                session.sync = talk::Sync::new();
                session.group.hosting = false;
                let mut handoff = self.store.handoff(&session.group.id);
                handoff.term = handoff.term.max(term);
                handoff.hosted = false;
                self.store.set_handoff(&session.group.id, &handoff)?;
                // The same host again so soon: the break was probably ours.
                if joined.lost.take().is_some_and(|(device, at)| {
                    joined.device == Some(device) && at.elapsed() < Duration::from_secs(120)
                }) {
                    let mut stats = self.store.stats();
                    stats.dropped(now().as_secs());
                    self.store.save_stats(&stats)?;
                }
                self.emit_group();
                self.emit_voice(&server_certificate)?;
                self.rotate_if_needed()?;
                // The host should know at once what we could do for the group.
                self.report()?;
                return self.chat_started();
            }
            ToMember::Ops(ops) => {
                if let Some(log) = &mut session.log {
                    log.merge(ops)?;
                    session.group.ops = log.ops();
                    let removed = !log.state().members.contains_key(&me);
                    self.store.save_group(&session.group)?;
                    if removed {
                        return self.removed();
                    }
                    self.emit_group();
                    self.rotate_if_needed()?;
                    return self.chat_group_changed();
                }
            }
            ToMember::Log(ops) => {
                let log = Log::load(session.group.id, ops)?;
                ensure!(
                    log.state().creator == session.group.host_person
                        && log.state().members.contains_key(&me),
                    "the host sent a group that does not match"
                );
                session.group.ops = log.ops();
                session.log = Some(log);
                self.store.save_group(&session.group)?;
                self.emit_group();
                self.emit(Event::Error {
                    message: "the host did not accept that change".to_owned(),
                });
                return self.chat_group_changed();
            }
            ToMember::Pending(pending) => {
                let pending: Vec<Pending> = pending.into_iter().take(MAX_PENDING).collect();
                joined.pending.clone_from(&pending);
                let group = session.group.id;
                self.emit_pending(group, &pending);
            }
            ToMember::Chat(envelope) => self.show(&envelope),
            // The log is the proof; this message alone removes nothing.
            ToMember::Removed(_) => {}
            ToMember::Next {
                list,
                invites,
                online,
            } => {
                joined.online = online;
                if session.log.is_some() {
                    let mut handoff = self.store.handoff(&session.group.id);
                    handoff.next = list
                        .into_iter()
                        .take(mumo_core::membership::MAX_MEMBERS)
                        .collect();
                    self.store.set_handoff(&session.group.id, &handoff)?;
                    // INV-3: in case we host next.
                    session.group.invites = invites
                        .into_iter()
                        .take(MAX_INVITES)
                        .map(|(secret, expires)| IssuedInvite {
                            secret,
                            expires,
                            used_by: None,
                        })
                        .collect();
                    self.store.save_group(&session.group)?;
                }
            }
            ToMember::Leaving { next } => return self.host_leaving(next),
            ToMember::ProbeDone(received) => return self.timed(received),
            ToMember::Rooms(rooms) => {
                if session.log.is_some() && rooms.len() <= MAX_ROOMS {
                    self.store.set_rooms(&session.group.id, &rooms)?;
                }
            }
            ToMember::Addresses { addresses, tunnel } => {
                if session.log.is_some() {
                    let worked = joined.bridge.is_none().then(|| connection.remote_address());
                    session.group.host_addresses = merged(worked, addresses);
                    self.store.save_group(&session.group)?;
                    self.store
                        .set_host_tunnel(&session.group.id, usable(tunnel.as_deref()))?;
                }
            }
        }
        Ok(())
    }

    /// HST-7: the host is going, and says who is next.
    fn host_leaving(&mut self, next: Vec<Successor>) -> anyhow::Result<()> {
        let me = self.identity.device_id();
        let can_host = self.can_host();
        let session = self.session.as_ref().context("no group is open")?;
        let id = session.group.id;
        let mut handoff = self.store.handoff(&id);
        handoff.next = next
            .into_iter()
            .take(mumo_core::membership::MAX_MEMBERS)
            .collect();
        self.store.set_handoff(&id, &handoff)?;
        // With nobody named, as if it had vanished.
        let mut takeover = self.after_losing(&session.group);
        let session = self.session.as_mut().context("no group is open")?;
        if let Some(first) = handoff.next.first() {
            let mut addresses = first.addresses.clone();
            addresses.extend(session.group.host_addresses.iter().copied());
            session.group.host_addresses = merged(None, addresses);
            self.store.save_group(&session.group)?;
            self.store
                .set_host_tunnel(&id, usable(first.tunnel.as_deref()))?;
            let turn = handoff.next.iter().position(|s| s.device == me);
            takeover = can_host.then(|| {
                let turn = turn.unwrap_or(handoff.next.len()) as u64;
                Duration::from_secs(15 * turn)
            });
        }
        self.host_lost("the host is leaving", takeover, false);
        Ok(())
    }

    /// INV-4: an admin who is a member renews the group key when the host
    /// cannot.
    fn rotate_if_needed(&mut self) -> anyhow::Result<()> {
        let me = self.identity.person_id();
        let Some(session) = &self.session else {
            return Ok(());
        };
        let due = session.log.as_ref().is_some_and(|log| {
            let state = log.state();
            state.needs_rotation && state.is_admin(&me)
        });
        if due {
            self.change(|log, me| log.rotate(me))?;
        }
        Ok(())
    }

    /// HST-5, asked of us as host by an admin elsewhere.
    fn move_then(&mut self, device: DeviceId) -> anyhow::Result<()> {
        let session = self.session.as_ref().context("no group is open")?;
        let inbox = self.inbox.clone();
        let number = session.number;
        // The handover awaits, so it comes back as a message of its own.
        tokio::spawn(async move {
            let _ = inbox.send((number, Message::Move(device))).await;
        });
        Ok(())
    }

    /// HST-1 to HST-3: the person's choices about hosting.
    fn hosting_settings(
        &mut self,
        never_host: Option<bool>,
        testing: Option<bool>,
        upload_mbit: Option<f32>,
    ) -> anyhow::Result<()> {
        let mut stats = self.store.stats();
        if let Some(never) = never_host {
            stats.never_host = never;
        }
        if let Some(testing) = testing {
            stats.no_tests = !testing;
        }
        if let Some(mbit) = upload_mbit {
            stats.set_upload_kbit = (mbit > 0.0).then(|| (mbit.min(100_000.0) * 1000.0) as u32);
        }
        self.store.save_stats(&stats)?;
        self.emit_hosting();
        Ok(())
    }

    fn emit_hosting(&self) {
        let stats = self.store.stats();
        let mbit = |kbit: Option<u32>| kbit.map_or(0.0, |k| k as f32 / 1000.0);
        self.emit(Event::Hosting {
            never_host: stats.never_host,
            testing: !stats.no_tests,
            upload_mbit: mbit(stats.set_upload_kbit),
            measured_mbit: mbit(
                stats
                    .upload_kbit()
                    .filter(|_| stats.set_upload_kbit.is_none()),
            ),
        });
    }

    /// We are no longer in the group: stop, and forget its keys.
    fn removed(&mut self) -> anyhow::Result<()> {
        let session = self.session.take().context("no group is open")?;
        self.sessions += 1;
        session.endpoint.close(0u8.into(), b"goodbye");
        self.db.delete_group(&session.group.id)?;
        self.store.delete_group(&session.group.id)?;
        self.emit(Event::Removed {});
        self.emit_groups();
        Ok(())
    }
}

impl Session {
    /// Whether anyone is with us, or we with them.
    fn connected(&self) -> bool {
        match &self.role {
            Role::Host(hosting) => hosting.standing().connected > 0,
            Role::Member(joined) => joined.host.is_some() && joined.certificate.is_some(),
        }
    }

    /// How many people are waiting for the host to let them in.
    fn waiting(&self) -> u32 {
        match &self.role {
            Role::Host(hosting) => {
                let pending = hosting.peers.values().filter(|p| p.pending.is_some());
                u32::try_from(pending.count()).unwrap_or(u32::MAX)
            }
            Role::Member(_) => 0,
        }
    }
}

/// End a running group.
async fn shut(mut session: Session) {
    if let Role::Host(hosting) = &mut session.role {
        if hosting.standing().connected > 0 {
            // HST-11: the rooms as they are now, once the server has written
            // them down.
            sleep(Duration::from_millis(1100)).await;
            hosting.send_rooms();
            // HST-7: say who hosts next.
            let next = hosting.next.clone();
            hosting.leave(next);
            host::let_it_leave().await;
        }
    }
    session.endpoint.close(0u8.into(), b"goodbye");
    let _ = timeout(Duration::from_secs(1), session.endpoint.wait_idle()).await;
    // Let go of the port before anything opens it again.
    let mut tasks = session.tasks;
    tasks.shutdown().await;
    drop(session.endpoint);
    if let Role::Host(hosting) = session.role {
        hosting.server.stop().await;
        hosting.outside.close().await;
    }
}

fn welcome(group: &Group, hosting: &Hosting) -> ToMember {
    ToMember::Welcome {
        ops: group.ops.clone(),
        server_password: group.server_password.clone(),
        server_certificate: hosting.server.certificate,
        addresses: hosting.addresses.clone(),
        tunnel: hosting.tunnel.name.clone(),
        term: hosting.term,
    }
}

/// The voice server as this member's traffic reaches it.
fn local(server: &Server, peer: &Peer) -> forward::Local {
    forward::Local {
        address: server.address,
        roster: server.roster.clone(),
        person: hex::encode(peer.device.person),
    }
}

/// The host's addresses as we keep them: the one that worked, then the rest.
fn merged(worked: Option<SocketAddr>, listed: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let mut known = Vec::new();
    for address in worked.into_iter().chain(listed) {
        if !known.contains(&address) && known.len() < invite::MAX_ADDRESSES {
            known.push(address);
        }
    }
    known
}

fn usable(tunnel: Option<&str>) -> Option<&str> {
    tunnel.filter(|t| invite::valid_tunnel(t))
}

/// Say when the outside address may have changed.
async fn watch_address(service: String, inbox: Inbox) {
    loop {
        sleep(ADDRESS_CHECK).await;
        if let Some(address) = extip::public_ip(&service).await {
            inbox.send(Message::PublicAddress(address)).await;
        }
    }
}

/// Keep a tunnel to our port running. Without a program, for tests, the
/// tunnel's address is our own end of it.
async fn run_tunnel(program: Option<PathBuf>, port: u16, dir: PathBuf, inbox: Inbox) {
    let listener = TcpListener::bind("127.0.0.1:0").await;
    let Ok((address, listener)) = listener.and_then(|l| Ok((l.local_addr()?, l))) else {
        inbox
            .send(Message::TunnelDown("no local port is free".to_owned()))
            .await;
        return;
    };
    let mut end = JoinSet::new();
    end.spawn(tunnel::listen(listener, port));
    let Some(program) = program else {
        inbox
            .send(Message::TunnelUp(address.to_string(), true))
            .await;
        let _ = end.join_next().await;
        return;
    };
    let mut wait = Duration::from_secs(5);
    loop {
        match tunnel::start(&program, address.port(), &dir).await {
            Ok(mut running) => {
                inbox
                    .send(Message::TunnelUp(running.host.clone(), running.findable))
                    .await;
                let _ = running.child.wait().await;
                let stopped = "the tunnel stopped; starting it again".to_owned();
                inbox.send(Message::TunnelDown(stopped)).await;
                wait = Duration::from_secs(5);
            }
            Err(error) => {
                inbox.send(Message::TunnelDown(error.to_string())).await;
            }
        }
        sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(300));
    }
}

/// Start reading a member's messages and carrying their voice.
fn admit_peer(
    tasks: &mut JoinSet<()>,
    number: u64,
    peer: &mut Peer,
    server: forward::Local,
    inbox: Inbox,
) {
    peer.pending = None;
    let Some(mut recv) = peer.recv.take() else {
        return;
    };
    let connection = peer.connection.clone();
    tasks.spawn(async move {
        let carry = forward::serve(connection.clone(), server);
        let read = async {
            while let Ok(message) = read_frame(&mut recv, wire::MAX_MEMBER_FRAME).await {
                if !inbox.send(Message::FromMember(number, message)).await {
                    break;
                }
            }
        };
        tokio::select! {
            () = carry => {}
            () = read => {}
            _ = connection.closed() => {}
        }
        inbox.send(Message::MemberGone(number)).await;
    });
}
