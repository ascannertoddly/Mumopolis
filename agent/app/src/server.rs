//! ARC-3: Mumble's server, started only while this PC hosts, listening only on
//! the loopback address (SEC-1).

use std::net::SocketAddr;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context};
use rustls::pki_types::ServerName;
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};

pub struct Server {
    pub address: SocketAddr,
    /// SHA-256 of the server's certificate, which members' clients check.
    pub certificate: [u8; 32],
    _child: Child,
}

/// Each voice stream's cap in bits per second, enough for the 96 kbit/s top
/// step with packet overhead (VOI-1).
const BANDWIDTH: u32 = 134_000;

fn settings(dir: &Path, port: u16, password: &str) -> String {
    let database = dir.join("server.sqlite");
    format!(
        "host=127.0.0.1\n\
         port={port}\n\
         serverpassword={password}\n\
         database={}\n\
         bandwidth={BANDWIDTH}\n\
         users=50\n\
         allowping=false\n\
         autobanAttempts=0\n\
         registerName=\n\
         certrequired=true\n\
         textmessagelength=1\n\
         imagemessagelength=1\n\
         allowhtml=false\n\
         logfile=server.log\n\
         logdays=-1\n\
         sendversion=false\n",
        database.display().to_string().replace('\\', "/"),
    )
}

impl Server {
    pub async fn start(program: &Path, dir: &Path, password: &str) -> anyhow::Result<Self> {
        let port = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
        let ini = dir.join("server.ini");
        std::fs::write(&ini, settings(dir, port, password))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&ini, std::fs::Permissions::from_mode(0o600))?;
        }
        let mut child = Command::new(program)
            .arg("-i")
            .arg(&ini)
            .arg("--foreground")
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("could not start the voice server")?;

        let address = SocketAddr::from(([127, 0, 0, 1], port));
        for _ in 0..100 {
            if child.try_wait()?.is_some() {
                bail!("the voice server stopped while starting");
            }
            if let Ok(certificate) = certificate(address).await {
                return Ok(Self {
                    address,
                    certificate,
                    _child: child,
                });
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        bail!("the voice server did not answer")
    }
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
