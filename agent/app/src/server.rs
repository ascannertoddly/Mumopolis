//! ARC-3: Mumble's server, started only while this PC hosts, listening only on
//! the loopback address (SEC-1).

use std::net::SocketAddr;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context};
use mumo_core::membership::State;
use rustls::pki_types::ServerName;
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};

use crate::roster::{self, Roster};

pub struct Server {
    pub address: SocketAddr,
    /// SHA-256 of the server's certificate, which members' clients check.
    pub certificate: [u8; 32],
    /// Who the server is told is connected (VOI-8).
    pub roster: Arc<Roster>,
    child: Child,
    #[cfg(windows)]
    _group: mumo_windows::KillTogether,
}

/// Each voice stream's cap in bits per second, enough for the 96 kbit/s top
/// step with packet overhead (VOI-1).
const BANDWIDTH: u32 = 134_000;

/// CHT-12: the largest avatar the server takes, which is Mumble's own limit.
/// Text messages stay at one character (SEC-7): with HTML off the server never
/// measures them against this.
const PICTURE_LIMIT: u32 = 1024 * 1024;

fn settings(dir: &Path, port: u16, password: &str) -> String {
    let database = dir.join("server.sqlite");
    format!(
        "host=127.0.0.1\n\
         port={port}\n\
         serverpassword={password}\n\
         database={}\n\
         mumopolisMembers={}\n\
         mumopolisRooms=rooms.json\n\
         bandwidth={BANDWIDTH}\n\
         users=50\n\
         allowping=false\n\
         autobanAttempts=0\n\
         registerName=\n\
         certrequired=true\n\
         textmessagelength=1\n\
         imagemessagelength={PICTURE_LIMIT}\n\
         allowhtml=false\n\
         logfile=server.log\n\
         logdays=-1\n\
         sendversion=false\n",
        database.display().to_string().replace('\\', "/"),
        roster::FILE,
    )
}

impl Server {
    /// Wait until it has gone, so that its files can be removed.
    pub async fn stop(mut self) {
        let _ = self.child.kill().await;
    }

    pub async fn start(
        program: &Path,
        dir: &Path,
        password: &str,
        group: &State,
    ) -> anyhow::Result<Self> {
        let roster = Roster::create(dir, group)?;
        take_over_rooms(dir)?;
        let port = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
        let ini = dir.join("server.ini");
        std::fs::write(&ini, settings(dir, port, password))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&ini, std::fs::Permissions::from_mode(0o600))?;
        }
        let mut command = Command::new(program);
        command
            .arg("-i")
            .arg(&ini)
            .arg("--foreground")
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        // No console window.
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let mut child = command
            .spawn()
            .context("could not start the voice server")?;
        // Without this a crashed agent would leave the server running.
        #[cfg(windows)]
        let group = {
            let group = mumo_windows::KillTogether::new()?;
            if let Some(handle) = child.raw_handle() {
                // SAFETY: the child is running and owns the handle.
                group.add(unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(handle) })?;
            }
            group
        };

        let address = SocketAddr::from(([127, 0, 0, 1], port));
        for _ in 0..100 {
            if child.try_wait()?.is_some() {
                bail!("the voice server stopped while starting");
            }
            if let Ok(certificate) = certificate(address).await {
                return Ok(Self {
                    address,
                    certificate,
                    roster,
                    child,
                    #[cfg(windows)]
                    _group: group,
                });
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        bail!("the voice server did not answer")
    }
}

/// HST-11: if another PC has hosted since we did, start a new database from its
/// copy of the rooms. Ours is out of date, and registrations come from the
/// membership list anyway.
fn take_over_rooms(dir: &Path) -> std::io::Result<()> {
    let gone = |name: &str| match std::fs::remove_file(dir.join(name)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    };
    // Written afresh by the server; an old one must not be passed on.
    gone("rooms.json")?;
    if dir.join("rooms.received").is_file() {
        for name in [
            "server.sqlite",
            "server.sqlite-journal",
            "server.sqlite-wal",
            "server.sqlite-shm",
        ] {
            gone(name)?;
        }
        std::fs::rename(dir.join("rooms.received"), dir.join("rooms.json.import"))?;
    }
    Ok(())
}

/// Read the certificate of the server we just started, over loopback.
async fn certificate(address: SocketAddr) -> anyhow::Result<[u8; 32]> {
    let tls = crate::net::pin_reader()?;
    let stream = TcpStream::connect(address).await?;
    let connector = tokio_rustls::TlsConnector::from(Arc::new(tls));
    let stream = connector
        .connect(ServerName::from(address.ip()), stream)
        .await?;
    let der = stream
        .get_ref()
        .1
        .peer_certificates()
        .and_then(<[_]>::first)
        .context("the server showed no certificate")?;
    Ok(Sha256::digest(der).into())
}
