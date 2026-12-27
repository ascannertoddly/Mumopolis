//! The agent's one task of control. It owns all state; network tasks only read
//! and write frames and report here.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, ensure, Context};
use mumo_core::identity::{check_name, DeviceCert, DeviceId, Identity, PersonId};
use mumo_core::invite::{self, Invite};
use mumo_core::membership::{GroupId, Log, SignedOp};
use mumo_core::wire::{self, JoinRequest, Pending, ToHost, ToMember};
use mumo_core::{chat, crypto};
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use serde::de::DeserializeOwned;
use tokio::sync::{mpsc, watch, Semaphore};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use crate::control::{Command, Event, GroupSummary, MemberInfo, PendingInfo};
use crate::forward::{self, LocalPort, Upstream};
use crate::portmap::Mapping;
use crate::server::Server;
use crate::store::{Group, IssuedInvite, Store};
use crate::{net, stun};

/// SEC-4 limits on peers that have not yet shown who they are.
const MAX_HANDSHAKES: usize = 8;
const HANDSHAKE_TIME: Duration = Duration::from_secs(10);
const MAX_PENDING: usize = 10;
const MAX_INVITES: usize = 50;
/// Chat messages a member may send in ten seconds.
const CHAT_BURST: usize = 30;
const QUEUE: usize = 256;

pub struct Options {
    /// Mumble's server program, needed to host.
    pub server: Option<PathBuf>,
    /// CON-1 "Local network only": nothing outside is contacted.
    pub local_only: bool,
    /// CON-4.
    pub stun_servers: Vec<String>,
    /// Extra addresses to put in invites.
    pub advertise: Vec<SocketAddr>,
}

enum Message {
    /// A connection to our group server that has said hello.
    Arrived {
        connection: Connection,
        device: DeviceCert,
        join: Option<JoinRequest>,
        send: SendStream,
        recv: RecvStream,
    },
    FromMember(u64, ToHost),
    MemberGone(u64),
    /// We reached the host.
    Linked {
        connection: Connection,
        send: SendStream,
        recv: RecvStream,
    },
    FromHost(ToMember),
    HostGone,
}

/// Messages carry the number of the session they belong to, so that late ones
/// from a closed group are ignored.
#[derive(Clone)]
struct Inbox {
    session: u64,
    sender: mpsc::Sender<(u64, Message)>,
}

impl Inbox {
    async fn send(&self, message: Message) -> bool {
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
}

struct Hosting {
    server: Server,
    addresses: Vec<SocketAddr>,
    peers: HashMap<u64, Peer>,
    next_peer: u64,
    mapping: Option<Mapping>,
}

#[derive(Default)]
struct Joined {
    host: Option<(Connection, mpsc::Sender<Vec<u8>>)>,
    pending: Vec<Pending>,
}

enum Role {
    Host(Box<Hosting>),
    Member(Joined),
}

/// The group that is open now.
struct Session {
    group: Group,
    log: Option<Log>,
    role: Role,
    upstream: watch::Sender<Upstream>,
    local: LocalPort,
    endpoint: Endpoint,
    tasks: JoinSet<()>,
}

pub struct Agent {
    store: Store,
    identity: Arc<Identity>,
    options: Options,
    events: mpsc::UnboundedSender<Event>,
    inbox: mpsc::Sender<(u64, Message)>,
    received: mpsc::Receiver<(u64, Message)>,
    sessions: u64,
    session: Option<Session>,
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

async fn read_frame<T: DeserializeOwned>(recv: &mut RecvStream, max: usize) -> anyhow::Result<T> {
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
async fn accept(endpoint: Endpoint, host: DeviceCert, inbox: Inbox) {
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
                greetings.spawn(async move {
                    let _slot = slot;
                    let _ = timeout(HANDSHAKE_TIME, greet(incoming, host, inbox)).await;
                });
            }
            Some(_) = greetings.join_next() => {}
        }
    }
}

async fn greet(incoming: quinn::Incoming, host: DeviceCert, inbox: Inbox) -> anyhow::Result<()> {
    let connection = incoming.await?;
    let (mut send, mut recv) = connection.open_bi().await?;
    send.write_all(&wire::frame(&ToMember::Hello { device: host }))
        .await?;
    let ToHost::Hello { device, join } = read_frame(&mut recv, wire::MAX_STRANGER_FRAME).await?
    else {
        bail!("no greeting");
    };
    device.verify()?;
    ensure!(
        device.device == net::peer_device(&connection)?,
        "that key is someone else's"
    );
    inbox
        .send(Message::Arrived {
            connection,
            device,
            join,
            send,
            recv,
        })
        .await;
    Ok(())
}

/// Who a member expects to find, and what to tell them.
#[derive(Clone)]
struct Target {
    host: PersonId,
    addresses: Vec<SocketAddr>,
    me: DeviceCert,
    /// Set until we have been admitted.
    join: Option<(String, [u8; 16])>,
}

/// Try one address. Nothing about us is sent until the other side has shown it
/// is the host we expect.
async fn attempt(
    endpoint: Endpoint,
    address: SocketAddr,
    target: Target,
) -> anyhow::Result<(Connection, SendStream, RecvStream)> {
    let address = net::dial_address(&endpoint, address);
    let connection = endpoint.connect(address, "mumopolis")?.await?;
    let (mut send, mut recv) = connection.accept_bi().await?;
    let ToMember::Hello { device } = read_frame(&mut recv, wire::MAX_STRANGER_FRAME).await? else {
        bail!("no greeting");
    };
    device.verify()?;
    ensure!(
        device.person == target.host && device.device == net::peer_device(&connection)?,
        "that is not the host"
    );
    let join = match &target.join {
        Some((name, secret)) => Some(JoinRequest {
            invite: Invite::secret_id(secret),
            proof: invite::proof(secret, &net::binding(&connection)?),
            name: name.clone(),
        }),
        None => None,
    };
    let hello = ToHost::Hello {
        device: target.me,
        join,
    };
    send.write_all(&wire::frame(&hello)).await?;
    Ok((connection, send, recv))
}

/// Try every known address at once and keep the first that works.
async fn dial(endpoint: Endpoint, target: Target, inbox: Inbox, delay: Duration) {
    sleep(delay).await;
    let mut wait = Duration::from_secs(2);
    loop {
        let mut attempts = JoinSet::new();
        for address in &target.addresses {
            let attempt = attempt(endpoint.clone(), *address, target.clone());
            attempts.spawn(timeout(HANDSHAKE_TIME, attempt));
        }
        while let Some(result) = attempts.join_next().await {
            if let Ok(Ok(Ok((connection, send, recv)))) = result {
                inbox
                    .send(Message::Linked {
                        connection,
                        send,
                        recv,
                    })
                    .await;
                return;
            }
        }
        sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(30));
    }
}

impl Agent {
    pub fn new(
        store: Store,
        options: Options,
        events: mpsc::UnboundedSender<Event>,
    ) -> anyhow::Result<Self> {
        let identity = Arc::new(store.identity()?);
        let (inbox, received) = mpsc::channel(QUEUE);
        Ok(Self {
            store,
            identity,
            options,
            events,
            inbox,
            received,
            sessions: 0,
            session: None,
        })
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    /// Run until the client says quit or goes away.
    pub async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        let groups = self
            .store
            .groups()
            .into_iter()
            .map(|g| GroupSummary {
                group: hex::encode(g.id),
                name: Log::load(g.id, g.ops.clone())
                    .map(|l| l.state().name)
                    .unwrap_or_default(),
                hosting: g.hosting,
            })
            .collect();
        self.emit(Event::Ready { groups });
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    None | Some(Command::Quit {}) => break,
                    Some(command) => {
                        if let Err(error) = self.command(command).await {
                            self.emit(Event::Error { message: error.to_string() });
                        }
                    }
                },
                Some((session, message)) = self.received.recv() => {
                    if session == self.sessions {
                        if let Err(error) = self.message(message) {
                            self.emit(Event::Error { message: error.to_string() });
                        }
                    }
                }
            }
        }
        self.close().await;
    }

    async fn close(&mut self) {
        if let Some(session) = self.session.take() {
            session.endpoint.close(0u8.into(), b"goodbye");
            let _ = timeout(Duration::from_secs(1), session.endpoint.wait_idle()).await;
            // Let go of the port before anything opens it again.
            let mut tasks = session.tasks;
            tasks.shutdown().await;
            drop(session.endpoint);
            if let Role::Host(hosting) = session.role {
                if let Some(mapping) = hosting.mapping {
                    mapping.close().await;
                }
            }
        }
        self.sessions += 1;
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
                self.open(group).await
            }
            Command::Join { link, my_name } => {
                check_name(&my_name)?;
                let invite = Invite::parse(&link).context("that is not an invite link")?;
                ensure!(
                    invite.expires > now().as_secs(),
                    "that invite has expired; ask for a new one"
                );
                ensure!(
                    self.store.group(&invite.group).is_err(),
                    "you already have that group"
                );
                let group = Group {
                    id: invite.group,
                    ops: Vec::new(),
                    my_name,
                    hosting: false,
                    host_person: invite.inviter,
                    host_addresses: invite.addresses,
                    invites: Vec::new(),
                    server_password: String::new(),
                    joining: Some(invite.secret),
                };
                self.store.save_group(&group)?;
                self.open(group).await
            }
            Command::Open { group } => {
                let group = self.store.group(&id(&group)?)?;
                self.open(group).await
            }
            Command::Leave { group } => {
                let group: GroupId = id(&group)?;
                if self.session.as_ref().is_some_and(|s| s.group.id == group) {
                    self.close().await;
                }
                self.store.delete_group(&group)
            }
            Command::Invite {} => self.invite(),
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
            Command::Quit {} => Ok(()),
        }
    }

    /// The socket, and the addresses others might reach it on.
    async fn listen(&self) -> anyhow::Result<(Endpoint, Vec<SocketAddr>, Option<Mapping>)> {
        let port = self.store.port()?;
        let socket = bind_remembered(port).await?;
        let port = socket.local_addr()?.port();
        let mut addresses = self.options.advertise.clone();
        // Port 0 in an extra address means "the port in use".
        for address in addresses.iter_mut().filter(|a| a.port() == 0) {
            address.set_port(port);
        }
        addresses.extend(net::local_addresses(port));
        socket.set_nonblocking(true)?;
        let socket = tokio::net::UdpSocket::from_std(socket)?;
        let mut mapping = None;
        if !self.options.local_only {
            let mut outside = None;
            for server in &self.options.stun_servers {
                outside = stun::query(&socket, server).await;
                if outside.is_some() {
                    break;
                }
            }
            mapping = Mapping::open(port).await;
            if let Some(mapping) = &mapping {
                // The forwarded port on the router's outside address.
                let ip = mapping.external_ip.or(outside.map(|a| a.ip()));
                addresses.extend(ip.map(|ip| SocketAddr::new(ip, mapping.external_port)));
            }
            addresses.extend(outside);
        }
        addresses.dedup();
        let endpoint = net::endpoint(socket.into_std()?, &self.identity, true)?;
        Ok((endpoint, addresses, mapping))
    }

    async fn open(&mut self, group: Group) -> anyhow::Result<()> {
        self.close().await;
        let inbox = Inbox {
            session: self.sessions,
            sender: self.inbox.clone(),
        };
        let log = if group.ops.is_empty() {
            None
        } else {
            Some(Log::load(group.id, group.ops.clone())?)
        };
        let (upstream, watching) = watch::channel(Upstream::Offline);
        let local = LocalPort::open(watching).await?;
        let mut tasks = JoinSet::new();
        let (role, endpoint) = if group.hosting {
            let program = self
                .options
                .server
                .clone()
                .context("this PC has no voice server program")?;
            let dir = self.store.group_dir(&group.id);
            let server = Server::start(&program, &dir, &group.server_password).await?;
            let (endpoint, addresses, mapping) = self.listen().await?;
            tasks.spawn(accept(endpoint.clone(), self.identity.device_cert(), inbox));
            upstream.send_replace(Upstream::Server(server.address));
            let hosting = Box::new(Hosting {
                server,
                addresses,
                peers: HashMap::new(),
                next_peer: 0,
                mapping,
            });
            (Role::Host(hosting), endpoint)
        } else {
            let endpoint = net::endpoint(net::bind(0)?, &self.identity, false)?;
            (Role::Member(Joined::default()), endpoint)
        };
        self.session = Some(Session {
            group,
            log,
            role,
            upstream,
            local,
            endpoint,
            tasks,
        });
        let session = self.session.as_ref().context("just opened")?;
        match &session.role {
            Role::Host(hosting) => {
                self.emit(Event::Network {
                    port: session.endpoint.local_addr()?.port(),
                    router_opened: hosting.mapping.is_some(),
                });
                self.emit_group();
                self.emit_voice(&hosting.server.certificate)?;
            }
            Role::Member(_) => self.reconnect(Duration::ZERO),
        }
        Ok(())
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
        self.emit(Event::Group {
            group: hex::encode(session.group.id),
            name: state.name,
            me: hex::encode(self.identity.person_id()),
            hosting: session.group.hosting,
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

    fn invite(&mut self) -> anyhow::Result<()> {
        let session = self.session.as_mut().context("open a group first")?;
        let Role::Host(hosting) = &session.role else {
            bail!("for now, only the PC that hosts the group can invite");
        };
        let time = now().as_secs();
        let invite = Invite::new(
            session.group.id,
            self.identity.person_id(),
            time,
            hosting.addresses.clone(),
        );
        let invites = &mut session.group.invites;
        invites.retain(|i| i.expires > time);
        ensure!(invites.len() < MAX_INVITES, "too many unused invites");
        invites.push(IssuedInvite {
            secret: invite.secret,
            expires: invite.expires,
            used_by: None,
        });
        self.store.save_group(&session.group)?;
        self.emit(Event::Invite {
            link: invite.link(),
            expires: invite.expires,
        });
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
            dismiss(&mut session.tasks, peer, &ToMember::Refused);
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
                Ok(())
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
        if log.state().needs_rotation {
            log.rotate(&self.identity)?;
        }
        let state = log.state();
        session.group.ops = log.ops();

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
                        session: self.sessions,
                        sender: self.inbox.clone(),
                    };
                    let welcome = welcome(&session.group, hosting);
                    let server = hosting.server.address;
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
        Ok(())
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

    fn message(&mut self, message: Message) -> anyhow::Result<()> {
        match message {
            Message::Arrived {
                connection,
                device,
                join,
                send,
                recv,
            } => self.arrived(connection, device, join, send, recv),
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
                Ok(())
            }
            Message::Linked {
                connection,
                send,
                recv,
            } => self.linked(connection, send, recv),
            Message::FromHost(message) => self.host_says(message),
            Message::HostGone => {
                self.host_lost("lost the connection to the host");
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
        send: SendStream,
        recv: RecvStream,
    ) -> anyhow::Result<()> {
        let inbox = Inbox {
            session: self.sessions,
            sender: self.inbox.clone(),
        };
        let session = self.session.as_mut().context("no group is open")?;
        let (Role::Host(hosting), Some(log)) = (&mut session.role, &session.log) else {
            return Ok(());
        };
        let state = log.state();
        let member = state
            .person_of(&device.device)
            .is_some_and(|(person, _)| *person == device.person);
        let request = join.filter(|_| !member).and_then(|join| {
            check_name(&join.name).ok()?;
            let binding = net::binding(&connection).ok()?;
            let time = now().as_secs();
            let issued = session.group.invites.iter_mut().find(|i| {
                Invite::secret_id(&i.secret) == join.invite
                    && i.expires > time
                    && i.used_by.is_none_or(|d| d == device.device)
            })?;
            invite::check_proof(&issued.secret, &binding, &join.proof).then(|| {
                issued.used_by = Some(device.device);
                join.name
            })
        });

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
        };
        let number = hosting.next_peer;
        hosting.next_peer += 1;
        if member {
            let mut peer = peer;
            peer.send(&welcome(&session.group, hosting));
            admit_peer(
                &mut session.tasks,
                number,
                &mut peer,
                hosting.server.address,
                inbox,
            );
            hosting.peers.insert(number, peer);
        } else if peer.pending.is_some() && waiting < MAX_PENDING {
            peer.send(&ToMember::Waiting);
            session.tasks.spawn(async move {
                connection.closed().await;
                inbox.send(Message::MemberGone(number)).await;
            });
            hosting.peers.insert(number, peer);
            self.store.save_group(&session.group)?;
        } else {
            dismiss(&mut session.tasks, peer, &ToMember::Refused);
        }
        self.tell_admins();
        Ok(())
    }

    fn member_says(&mut self, number: u64, message: ToHost) -> anyhow::Result<()> {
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
            ToHost::Hello { .. } => {}
            ToHost::Ops(ops) => {
                let own = ops
                    .iter()
                    .all(|op| op.author() == Ok(peer.device.device) || log.contains(&op.id()));
                if admin && own && log.merge(ops).is_ok() {
                    return self.changed();
                }
                // Put their copy right.
                peer.send(&ToMember::Ops(session.group.ops.clone()));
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
        let inbox = Inbox {
            session: self.sessions,
            sender: self.inbox.clone(),
        };
        let Some(session) = &mut self.session else {
            return;
        };
        let group = &session.group;
        let target = Target {
            host: group.host_person,
            addresses: group.host_addresses.clone(),
            me: self.identity.device_cert(),
            join: group.joining.map(|s| (group.my_name.clone(), s)),
        };
        session
            .tasks
            .spawn(dial(session.endpoint.clone(), target, inbox, delay));
        self.emit(Event::Connecting {});
    }

    fn linked(
        &mut self,
        connection: Connection,
        send: SendStream,
        mut recv: RecvStream,
    ) -> anyhow::Result<()> {
        let inbox = Inbox {
            session: self.sessions,
            sender: self.inbox.clone(),
        };
        let session = self.session.as_mut().context("no group is open")?;
        let Role::Member(joined) = &mut session.role else {
            return Ok(());
        };
        joined.host = Some((connection, writer(&mut session.tasks, send)));
        session.tasks.spawn(async move {
            while let Ok(message) = read_frame(&mut recv, wire::MAX_MEMBER_FRAME).await {
                if !inbox.send(Message::FromHost(message)).await {
                    return;
                }
            }
            inbox.send(Message::HostGone).await;
        });
        Ok(())
    }

    fn host_lost(&mut self, reason: &str) {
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
        session.upstream.send_replace(Upstream::Offline);
        self.emit(Event::Offline {
            reason: reason.to_owned(),
        });
        self.reconnect(Duration::from_secs(2));
    }

    fn host_says(&mut self, message: ToMember) -> anyhow::Result<()> {
        let me = self.identity.person_id();
        let session = self.session.as_mut().context("no group is open")?;
        let Role::Member(joined) = &mut session.role else {
            return Ok(());
        };
        let Some((connection, _)) = joined.host.clone() else {
            return Ok(());
        };
        match message {
            ToMember::Hello { .. } => {}
            ToMember::Waiting => {
                let code =
                    invite::comparison_code(&session.group.id, &me, &self.identity.device_id());
                self.emit(Event::Waiting { code });
            }
            ToMember::Refused => {
                let group = session.group.id;
                let joining = session.group.joining.is_some();
                session.tasks.abort_all();
                session.upstream.send_replace(Upstream::Offline);
                joined.host = None;
                if joining {
                    self.store.delete_group(&group)?;
                }
                self.emit(Event::Offline {
                    reason: "the invite was not accepted; ask for a new one".to_owned(),
                });
            }
            ToMember::Welcome {
                ops,
                server_password,
                server_certificate,
                addresses,
            } => {
                let log = Log::load(session.group.id, ops)?;
                let state = log.state();
                ensure!(
                    state.creator == session.group.host_person && state.members.contains_key(&me),
                    "the host sent a group that does not match the invite"
                );
                session.group.ops = log.ops();
                session.group.joining = None;
                session.group.server_password = server_password;
                // Keep the address that worked, whatever else the host lists.
                let mut known = vec![connection.remote_address()];
                known.extend(addresses.into_iter().take(invite::MAX_ADDRESSES));
                known.dedup();
                session.group.host_addresses = known;
                session.log = Some(log);
                session.upstream.send_replace(Upstream::Host(connection));
                self.store.save_group(&session.group)?;
                self.emit_group();
                self.emit_voice(&server_certificate)?;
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
                }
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
        }
        Ok(())
    }

    /// We are no longer in the group: stop, and forget its keys.
    fn removed(&mut self) -> anyhow::Result<()> {
        let session = self.session.take().context("no group is open")?;
        self.sessions += 1;
        session.endpoint.close(0u8.into(), b"goodbye");
        self.store.delete_group(&session.group.id)?;
        self.emit(Event::Removed {});
        Ok(())
    }
}

fn welcome(group: &Group, hosting: &Hosting) -> ToMember {
    ToMember::Welcome {
        ops: group.ops.clone(),
        server_password: group.server_password.clone(),
        server_certificate: hosting.server.certificate,
        addresses: hosting.addresses.clone(),
    }
}

/// Start reading a member's messages and carrying their voice.
fn admit_peer(
    tasks: &mut JoinSet<()>,
    number: u64,
    peer: &mut Peer,
    server: SocketAddr,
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
