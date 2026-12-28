//! CON-9 and ARC-8: reaching a host through a Cloudflare quick tunnel, which
//! carries WebSockets only. Each message is one packet of the same encrypted
//! connection the agents use directly, so who may do what is decided exactly
//! as on a direct path. Cloudflare sees ciphertext.

use crate::published;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context};
use futures_util::{SinkExt, StreamExt};
use rustls::RootCertStore;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader};
use tokio::net::{TcpListener, UdpSocket};
use tokio::process::{Child, Command};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{Connector, WebSocketStream};

const MAX_PACKET: usize = 65_535;
/// SEC-4: anyone who learns the tunnel's address can open a socket to it.
const MAX_SOCKETS: usize = 64;
/// A live connection sends something every few seconds.
const IDLE: Duration = Duration::from_secs(30);
const HANDSHAKE: Duration = Duration::from_secs(15);
const START_PATIENCE: Duration = Duration::from_secs(45);
const INSTALL_PATIENCE: Duration = Duration::from_secs(600);
/// How long to wait, after it names the address, for the tunnel to be joined up.
const REGISTER_PATIENCE: Duration = Duration::from_secs(20);

fn limits() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_PACKET))
        .max_frame_size(Some(MAX_PACKET))
}

/// Carry packets between a WebSocket and a UDP socket until either side stops.
async fn carry<S>(web: WebSocketStream<S>, udp: UdpSocket, mut peer: Option<SocketAddr>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut out, mut incoming) = web.split();
    let mut packet = vec![0; MAX_PACKET];
    loop {
        tokio::select! {
            message = timeout(IDLE, incoming.next()) => {
                match message {
                    Ok(Some(Ok(Message::Binary(data)))) => {
                        if let Some(to) = peer {
                            let _ = udp.send_to(&data, to).await;
                        }
                    }
                    Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
                    _ => return,
                }
            }
            received = udp.recv_from(&mut packet) => {
                // A refused packet shows up as an error; the next may work.
                let Ok((length, from)) = received else { continue };
                if !from.ip().to_canonical().is_loopback() {
                    continue;
                }
                peer = Some(from);
                let data = packet[..length].to_vec();
                if out.send(Message::binary(data)).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// The host's end: what the tunnel program forwards to. Every socket becomes
/// its own sender towards `port` on this PC.
pub async fn listen(listener: TcpListener, port: u16) {
    let room = Arc::new(Semaphore::new(MAX_SOCKETS));
    let mut sockets = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                let Ok(place) = room.clone().try_acquire_owned() else { continue };
                sockets.spawn(async move {
                    let _place = place;
                    let _ = stream.set_nodelay(true);
                    let upgrade =
                        tokio_tungstenite::accept_async_with_config(stream, Some(limits()));
                    let Ok(Ok(web)) = timeout(HANDSHAKE, upgrade).await else { return };
                    let Ok(udp) = UdpSocket::bind("127.0.0.1:0").await else { return };
                    carry(web, udp, Some(SocketAddr::from(([127, 0, 0, 1], port)))).await;
                });
            }
            Some(_) = sockets.join_next() => {}
        }
    }
}

/// CON-14: the public authorities and the operating system's store.
fn connector() -> anyhow::Result<Connector> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Connector::Rustls(Arc::new(config)))
}

/// The member's end: a local address that leads through the tunnel. It works
/// for as long as the returned set is kept.
pub async fn bridge(host: &str) -> anyhow::Result<(SocketAddr, JoinSet<()>)> {
    // Only a test's stand-in has an address for a name, and no certificate.
    let scheme = if host.parse::<SocketAddr>().is_ok() {
        "ws"
    } else {
        "wss"
    };
    let connect = tokio_tungstenite::connect_async_tls_with_config(
        format!("{scheme}://{host}"),
        Some(limits()),
        true,
        Some(connector()?),
    );
    let (web, _) = timeout(HANDSHAKE, connect)
        .await
        .context("the tunnel did not answer")??;
    let udp = UdpSocket::bind("127.0.0.1:0").await?;
    let address = udp.local_addr()?;
    let mut task = JoinSet::new();
    task.spawn(carry(web, udp, None));
    Ok((address, task))
}

/// Cloudflare's program, if this PC has it.
pub fn find(chosen: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = chosen {
        return path.is_file().then(|| path.to_owned());
    }
    let name = if cfg!(windows) {
        "cloudflared.exe"
    } else {
        "cloudflared"
    };
    let path = std::env::var_os("PATH").unwrap_or_default();
    // Where its installer puts it, which a running program's PATH lacks.
    let installed = ["ProgramFiles(x86)", "ProgramFiles"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|dir| PathBuf::from(dir).join("cloudflared"));
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .chain(installed)
        .map(|dir| dir.join(name))
        .find(|file| file.is_file())
}

/// SEC-16: asked for by the person, and fetched by Windows' own installer,
/// which checks what it downloads.
pub async fn install() -> anyhow::Result<()> {
    if !cfg!(windows) {
        bail!("install cloudflared with your system's package manager");
    }
    let mut command = Command::new("winget");
    command
        .args([
            "install",
            "--id",
            "Cloudflare.cloudflared",
            "--exact",
            "--silent",
            "--disable-interactivity",
            "--accept-source-agreements",
            "--accept-package-agreements",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let status = timeout(INSTALL_PATIENCE, command.status())
        .await
        .context("installing took too long")?
        .context("Windows' installer (winget) is missing")?;
    if !status.success() {
        bail!("Windows could not install cloudflared");
    }
    Ok(())
}

pub struct Cloudflared {
    pub child: Child,
    /// The name friends connect to.
    pub host: String,
    /// Whether that name was seen in public DNS.
    pub findable: bool,
    _output: JoinSet<()>,
    #[cfg(windows)]
    _group: mumo_windows::KillTogether,
}

fn address_in(line: &str) -> Option<String> {
    let rest = &line[line.find("https://")? + "https://".len()..];
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '.'))
        .unwrap_or(rest.len());
    let host = &rest[..end];
    // Its own messages name other addresses, such as the service's API.
    (mumo_core::invite::valid_tunnel(host) && host != "api.trycloudflare.com")
        .then(|| host.to_owned())
}

/// Start a quick tunnel to `port` on this PC. `dir` is ours to write in.
pub async fn start(program: &Path, port: u16, dir: &Path) -> anyhow::Result<Cloudflared> {
    // A configuration file of the person's own would stop quick tunnels.
    let config = dir.join("cloudflared.yml");
    std::fs::write(&config, "")?;
    let mut command = Command::new(program);
    command
        .args(["tunnel", "--no-autoupdate", "--config"])
        .arg(&config)
        .arg("--url")
        .arg(format!("http://127.0.0.1:{port}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // No console window.
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().context("could not start cloudflared")?;
    #[cfg(windows)]
    let group = {
        let group = mumo_windows::KillTogether::new()?;
        if let Some(handle) = child.raw_handle() {
            // SAFETY: the child is running and owns the handle.
            group.add(unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(handle) })?;
        }
        group
    };
    let mut lines = BufReader::new(child.stderr.take().context("no output")?).lines();
    let search = async {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(host) = address_in(&line) {
                return Some(host);
            }
        }
        None
    };
    let Ok(Some(host)) = timeout(START_PATIENCE, search).await else {
        bail!("Cloudflare gave no tunnel; this network may block it");
    };
    // The address is named before it works. A friend who tries too soon can be
    // left remembering that it does not exist.
    let registered = async {
        while let Ok(Some(line)) = lines.next_line().await {
            if line.contains("Registered tunnel connection") {
                break;
            }
        }
    };
    let _ = timeout(REGISTER_PATIENCE, registered).await;
    // Its output must be read for as long as it runs. It is not kept.
    let mut output = JoinSet::new();
    output.spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
    let findable = published::wait(&host).await;
    Ok(Cloudflared {
        child,
        host,
        findable,
        _output: output,
        #[cfg(windows)]
        _group: group,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn con9_the_tunnel_address_is_read_from_the_programs_output() {
        let line = "2026-01-01T00:00:00Z INF |  https://big-red-dog.trycloudflare.com   |";
        assert_eq!(
            address_in(line).as_deref(),
            Some("big-red-dog.trycloudflare.com")
        );
        assert_eq!(address_in("see https://developers.cloudflare.com/x"), None);
        assert_eq!(
            address_in("Post \"https://api.trycloudflare.com/tunnel\": timeout"),
            None
        );
        assert_eq!(address_in("no address"), None);
    }
}
