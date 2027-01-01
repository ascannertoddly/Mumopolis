//! ARC-4 and ARC-7: Mumble's control stream travels on a QUIC stream and its
//! voice packets as QUIC datagrams. The client always talks to a port on its
//! own agent.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::roster::Roster;

use bytes::{BufMut, Bytes, BytesMut};
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::watch;
use tokio::task::JoinSet;

/// Local UDP sockets one member may make the host open.
const MAX_FLOWS: usize = 4;
const MAX_PACKET: usize = 2048;

/// Voice packets longer than this carry speech; Mumble's pings are shorter.
const SPEECH: usize = 60;
static LAST_SPOKEN: AtomicU64 = AtomicU64::new(0);

fn seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn heard(packet: &[u8]) {
    if packet.len() > SPEECH {
        LAST_SPOKEN.store(seconds(), Ordering::Relaxed);
    }
}

/// Whether nobody has spoken for `span` seconds, so that a test or a change of
/// host disturbs nobody.
pub fn quiet_for(span: u64) -> bool {
    seconds() >= LAST_SPOKEN.load(Ordering::Relaxed).saturating_add(span)
}

fn tagged(flow: u16, data: &[u8]) -> Bytes {
    let mut out = BytesMut::with_capacity(data.len() + 2);
    out.put_u16(flow);
    out.put_slice(data);
    out.freeze()
}

fn untag(datagram: &Bytes) -> Option<(u16, Bytes)> {
    let flow = u16::from_be_bytes([*datagram.first()?, *datagram.get(1)?]);
    Some((flow, datagram.slice(2..)))
}

/// The voice server on this PC, as one member's traffic reaches it.
#[derive(Clone)]
pub struct Local {
    pub address: SocketAddr,
    pub roster: Arc<Roster>,
    /// The member, so that the server can be told (VOI-8).
    pub person: String,
}

impl Local {
    /// Carry one control connection to the server, saying whose it is before
    /// any of it arrives.
    async fn carry<S>(&self, from: &mut S)
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let Ok(mut server) = TcpStream::connect(self.address).await else {
            return;
        };
        let _ = server.set_nodelay(true);
        let Ok(port) = server.local_addr().map(|a| a.port()) else {
            return;
        };
        let Ok(_attached) = self.roster.attach(port, &self.person) else {
            return;
        };
        let _ = copy_bidirectional(from, &mut server).await;
    }
}

/// Where the client's traffic goes right now.
#[derive(Clone)]
pub enum Upstream {
    Offline,
    /// We are the host: the server is on this PC.
    Server(Local),
    Host(quinn::Connection),
}

/// The port the Mumble client connects to. It stays the same while the host or
/// the connection changes.
pub struct LocalPort {
    pub address: SocketAddr,
    _tasks: JoinSet<()>,
}

impl LocalPort {
    pub async fn open(upstream: watch::Receiver<Upstream>) -> anyhow::Result<Self> {
        let (tcp, udp) = bind_pair().await?;
        let address = tcp.local_addr()?;
        let mut tasks = JoinSet::new();
        tasks.spawn(accept(tcp, upstream.clone()));
        tasks.spawn(voice(Arc::new(udp), upstream));
        Ok(Self {
            address,
            _tasks: tasks,
        })
    }
}

/// Mumble uses the same port number for TCP and UDP.
async fn bind_pair() -> anyhow::Result<(TcpListener, UdpSocket)> {
    for _ in 0..200 {
        let tcp = TcpListener::bind("127.0.0.1:0").await?;
        if let Ok(udp) = UdpSocket::bind(tcp.local_addr()?).await {
            return Ok((tcp, udp));
        }
    }
    anyhow::bail!("no local port is free")
}

async fn accept(listener: TcpListener, mut upstream: watch::Receiver<Upstream>) {
    let mut streams = JoinSet::new();
    loop {
        tokio::select! {
            Ok((client, _)) = listener.accept() => {
                // A change not yet acted on is for the streams before this
                // one, which must not be dropped with them.
                if upstream.has_changed().unwrap_or(false) {
                    streams.shutdown().await;
                }
                let to = upstream.borrow_and_update().clone();
                streams.spawn(carry(client, to));
            }
            // Dropping the streams makes the client reconnect to the new host.
            Ok(()) = upstream.changed() => streams.shutdown().await,
            Some(_) = streams.join_next() => {}
            else => return,
        }
    }
}

async fn carry(mut client: TcpStream, to: Upstream) {
    let _ = client.set_nodelay(true);
    match to {
        Upstream::Offline => {}
        Upstream::Server(server) => server.carry(&mut client).await,
        Upstream::Host(connection) => {
            if let Ok((send, recv)) = connection.open_bi().await {
                let mut remote = tokio::io::join(recv, send);
                let _ = copy_bidirectional(&mut client, &mut remote).await;
            }
        }
    }
}

async fn voice(local: Arc<UdpSocket>, mut upstream: watch::Receiver<Upstream>) {
    loop {
        let to = upstream.borrow_and_update().clone();
        tokio::select! {
            () = voice_to(local.clone(), to) => return,
            changed = upstream.changed() => if changed.is_err() { return },
        }
    }
}

async fn voice_to(local: Arc<UdpSocket>, to: Upstream) {
    let mut buf = [0; MAX_PACKET];
    match to {
        Upstream::Offline => loop {
            let _ = local.recv_from(&mut buf).await;
        },
        Upstream::Server(server) => {
            let mut flows: Flows<SocketAddr> = Flows::new(server.address);
            loop {
                if let Ok((len, client)) = local.recv_from(&mut buf).await {
                    heard(&buf[..len]);
                    let back = local.clone();
                    flows
                        .send(client, &buf[..len], move |data| {
                            let back = back.clone();
                            async move {
                                let _ = back.send_to(&data, client).await;
                            }
                        })
                        .await;
                }
            }
        }
        Upstream::Host(connection) => {
            let mut clients: Vec<SocketAddr> = Vec::new();
            loop {
                tokio::select! {
                    Ok((len, client)) = local.recv_from(&mut buf) => {
                        let flow = clients.iter().position(|c| *c == client).unwrap_or_else(|| {
                            if clients.len() == MAX_FLOWS {
                                clients.clear();
                            }
                            clients.push(client);
                            clients.len() - 1
                        });
                        heard(&buf[..len]);
                        // A packet too big for the path is lost, as on any network.
                        let _ = connection.send_datagram(tagged(flow as u16, &buf[..len]));
                    }
                    datagram = connection.read_datagram() => {
                        let Ok(datagram) = datagram else { return };
                        if let Some((flow, data)) = untag(&datagram) {
                            heard(&data);
                            if let Some(client) = clients.get(usize::from(flow)) {
                                let _ = local.send_to(&data, client).await;
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One UDP socket to the server per flow, so that the server can tell clients
/// apart.
struct Flows<K> {
    server: SocketAddr,
    sockets: HashMap<K, Arc<UdpSocket>>,
    readers: JoinSet<()>,
}

impl<K: std::hash::Hash + Eq + Copy> Flows<K> {
    fn new(server: SocketAddr) -> Self {
        Self {
            server,
            sockets: HashMap::new(),
            readers: JoinSet::new(),
        }
    }

    async fn send<F, Fut>(&mut self, flow: K, data: &[u8], reply: F)
    where
        F: Fn(Vec<u8>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send,
    {
        if !self.sockets.contains_key(&flow) {
            if self.sockets.len() == MAX_FLOWS {
                self.sockets.clear();
                self.readers.shutdown().await;
            }
            let Ok(socket) = UdpSocket::bind("127.0.0.1:0").await else {
                return;
            };
            if socket.connect(self.server).await.is_err() {
                return;
            }
            let socket = Arc::new(socket);
            let from_server = socket.clone();
            self.readers.spawn(async move {
                let mut buf = [0; MAX_PACKET];
                loop {
                    if let Ok(len) = from_server.recv(&mut buf).await {
                        reply(buf[..len].to_vec()).await;
                    }
                }
            });
            self.sockets.insert(flow, socket);
        }
        let _ = self.sockets[&flow].send(data).await;
    }
}

/// The host's side of one member's Mumble traffic. Only ever run for a
/// connection whose key is in the membership log (SEC-1).
pub async fn serve(connection: quinn::Connection, server: Local) {
    let streams = async {
        let mut tasks = JoinSet::new();
        loop {
            tokio::select! {
                stream = connection.accept_bi() => {
                    let Ok((send, recv)) = stream else { return };
                    let server = server.clone();
                    tasks.spawn(async move {
                        server.carry(&mut tokio::io::join(recv, send)).await;
                    });
                }
                Some(_) = tasks.join_next() => {}
            }
        }
    };
    let datagrams = async {
        let mut flows: Flows<u16> = Flows::new(server.address);
        while let Ok(datagram) = connection.read_datagram().await {
            if let Some((flow, data)) = untag(&datagram) {
                heard(&data);
                let back = connection.clone();
                flows
                    .send(flow, &data, move |reply| {
                        let _ = back.send_datagram(tagged(flow, &reply));
                        std::future::ready(())
                    })
                    .await;
            }
        }
    };
    tokio::join!(streams, datagrams);
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use mumo_core::identity::Identity;
    use mumo_core::membership::Log;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// ARC-4: a client that connects just as the way to the host appears must
    /// not be dropped along with the connections from before it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn arc4_a_connection_made_as_the_host_appears_is_kept() {
        let dir = std::env::temp_dir().join(format!("mumo-forward-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (log, _) = Log::create(&Identity::generate(), "Raid night", "Ann").unwrap();
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let link = Local {
            address: server.local_addr().unwrap(),
            roster: Roster::create(&dir, &log.state()).unwrap(),
            person: "ann".to_owned(),
        };
        // The choice between the two is random, so try often enough.
        for _ in 0..200 {
            let (upstream, watching) = watch::channel(Upstream::Offline);
            let local = LocalPort::open(watching).await.unwrap();
            tokio::time::sleep(Duration::from_millis(1)).await;
            // At once, with nothing in between that would let the port's own
            // task run first.
            upstream.send_replace(Upstream::Server(link.clone()));
            let client = std::net::TcpStream::connect(local.address).unwrap();
            client.set_nonblocking(true).unwrap();
            let mut client = TcpStream::from_std(client).unwrap();
            client.write_all(b"hello").await.unwrap();
            let mut heard = [0; 5];
            let answered = async {
                let (mut at_server, _) = server.accept().await.unwrap();
                at_server.read_exact(&mut heard).await.unwrap();
            };
            tokio::time::timeout(Duration::from_secs(5), answered)
                .await
                .expect("the connection was dropped");
            assert_eq!(&heard, b"hello");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
