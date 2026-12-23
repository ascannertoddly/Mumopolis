//! Experiments 1, 2 and 4: voice-sized datagrams over QUIC, with plain UDP over
//! the same path as the baseline.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context};
use bytes::Bytes;
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::net::{lookup_host, UdpSocket};
use tokio::sync::mpsc;

use crate::measure::{self, is_probe, Token};
use crate::{stun, StunArgs};

const ALPN: &[u8] = b"mumo-probe/1";

/// What the caller needs: the echo token, the listener's certificate hash and
/// where it might be reached.
#[derive(Debug, PartialEq)]
struct Code {
    token: Token,
    cert: [u8; 32],
    addrs: Vec<SocketAddr>,
}

impl Code {
    fn encode(&self) -> String {
        let addrs: Vec<String> = self.addrs.iter().map(SocketAddr::to_string).collect();
        format!(
            "{}/{}/{}",
            hex::encode(self.token),
            hex::encode(self.cert),
            addrs.join(",")
        )
    }

    fn decode(text: &str) -> anyhow::Result<Self> {
        let mut parts = text.trim().split('/');
        let (Some(token), Some(cert_hex), Some(addrs), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            bail!("that is not a code printed by `listen`");
        };
        let mut cert = [0; 32];
        hex::decode_to_slice(cert_hex, &mut cert)?;
        Ok(Self {
            token: measure::parse_token(token)?,
            cert,
            addrs: addrs.split(',').map(str::parse).collect::<Result<_, _>>()?,
        })
    }
}

/// Accept exactly the certificate named in the code.
#[derive(Debug)]
struct Pinned {
    hash: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if Sha256::digest(end_entity)[..] == self.hash {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("certificate does not match".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn transport() -> Arc<quinn::TransportConfig> {
    let mut config = quinn::TransportConfig::default();
    config.keep_alive_interval(Some(Duration::from_secs(5)));
    Arc::new(config)
}

fn server_config() -> anyhow::Result<(quinn::ServerConfig, [u8; 32])> {
    let pair = rcgen::generate_simple_self_signed(vec!["mumo-probe".into()])?;
    let cert = pair.cert.der().clone();
    let hash = Sha256::digest(&cert).into();
    let key = PrivatePkcs8KeyDer::from(pair.signing_key.serialize_der());
    let mut tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key.into())?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    config.transport_config(transport());
    Ok((config, hash))
}

fn client_config(hash: [u8; 32]) -> anyhow::Result<quinn::ClientConfig> {
    let mut tls = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned {
            hash,
            provider: provider(),
        }))
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    config.transport_config(transport());
    Ok(config)
}

/// Echo plain UDP probes: the baseline, and the target for a UDP tunnel.
async fn echo_udp(socket: UdpSocket, token: Token) {
    let mut buf = [0; 2048];
    loop {
        // Errors here are ICMP reports about earlier replies; keep serving.
        if let Ok((len, from)) = socket.recv_from(&mut buf).await {
            if is_probe(&buf[..len], &token) {
                let _ = socket.send_to(&buf[..len], from).await;
            }
        }
    }
}

pub async fn listen(port: u16, args: &StunArgs) -> anyhow::Result<()> {
    let baseline_port = port.checked_add(1).context("port too high")?;
    let socket = UdpSocket::bind(("0.0.0.0", port)).await?;
    let baseline = UdpSocket::bind(("0.0.0.0", baseline_port)).await?;
    let (config, cert) = server_config()?;
    let token: Token = rand::random();

    let mut addrs = Vec::new();
    if let Some(ip) = stun::lan_ip() {
        addrs.push(SocketAddr::new(ip, port));
    }
    if !args.no_stun {
        for server in &args.stun {
            if let Some(addr) = stun::query(&socket, server).await {
                if !addrs.contains(&addr) {
                    addrs.push(addr);
                }
                break;
            }
        }
    }
    if addrs.is_empty() {
        addrs.push(SocketAddr::from(([127, 0, 0, 1], port)));
    }
    let code = Code { token, cert, addrs };
    println!("Give this code to the caller (it contains your IP address):\n");
    println!("  {}\n", code.encode());
    println!("UDP ports {port} and {baseline_port}. Press Ctrl+C to stop.");

    tokio::spawn(echo_udp(baseline, token));
    let endpoint = quinn::Endpoint::new(
        quinn::EndpointConfig::default(),
        Some(config),
        socket.into_std()?,
        Arc::new(quinn::TokioRuntime),
    )?;
    loop {
        let incoming = tokio::select! {
            incoming = endpoint.accept() => incoming,
            _ = tokio::signal::ctrl_c() => return Ok(()),
        };
        let Some(incoming) = incoming else {
            return Ok(());
        };
        tokio::spawn(async move {
            let Ok(connection) = incoming.await else {
                return;
            };
            println!("A caller connected.");
            while let Ok(datagram) = connection.read_datagram().await {
                if is_probe(&datagram, &token) {
                    let _ = connection.send_datagram(datagram);
                }
            }
            println!("The caller left.");
        });
    }
}

async fn resolve(address: &str) -> anyhow::Result<SocketAddr> {
    lookup_host(address)
        .await?
        .find(SocketAddr::is_ipv4)
        .with_context(|| "that address has no IPv4 form".to_string())
}

async fn measure_quic(
    addr: SocketAddr,
    code: &Code,
    seconds: u64,
) -> anyhow::Result<measure::Report> {
    let mut endpoint = quinn::Endpoint::client(SocketAddr::from(([0, 0, 0, 0], 0)))?;
    endpoint.set_default_client_config(client_config(code.cert)?);
    let connecting = endpoint.connect(addr, "mumo-probe")?;
    let connection = tokio::time::timeout(Duration::from_secs(10), connecting)
        .await
        .context("no answer within 10 seconds")??;
    let (tx, mut outgoing) = mpsc::channel::<Bytes>(64);
    let (incoming, rx) = mpsc::channel(64);
    let sender = connection.clone();
    tokio::spawn(async move {
        while let Some(packet) = outgoing.recv().await {
            let _ = sender.send_datagram(packet);
        }
    });
    let receiver = connection.clone();
    tokio::spawn(async move {
        while let Ok(datagram) = receiver.read_datagram().await {
            if incoming.send(datagram).await.is_err() {
                break;
            }
        }
    });
    let report = measure::run(code.token, tx, rx, seconds).await;
    connection.close(0u32.into(), b"done");
    endpoint.wait_idle().await;
    Ok(report)
}

async fn measure_udp(
    addr: SocketAddr,
    token: Token,
    seconds: u64,
) -> anyhow::Result<measure::Report> {
    let socket = Arc::new(UdpSocket::bind("0.0.0.0:0").await?);
    socket.connect(addr).await?;
    let (tx, mut outgoing) = mpsc::channel::<Bytes>(64);
    let (incoming, rx) = mpsc::channel(64);
    let sender = socket.clone();
    let send_task = tokio::spawn(async move {
        while let Some(packet) = outgoing.recv().await {
            let _ = sender.send(&packet).await;
        }
    });
    let receive_task = tokio::spawn(async move {
        let mut buf = [0; 2048];
        loop {
            match socket.recv(&mut buf).await {
                Ok(len) => {
                    if incoming
                        .send(Bytes::copy_from_slice(&buf[..len]))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                // ICMP "nobody there" while the path is not open.
                Err(_) => tokio::time::sleep(measure::PACKET_EVERY).await,
            }
        }
    });
    let report = measure::run(token, tx, rx, seconds).await;
    send_task.abort();
    receive_task.abort();
    Ok(report)
}

pub async fn call(
    code: &str,
    via: Option<&str>,
    baseline: Option<&str>,
    seconds: u64,
) -> anyhow::Result<()> {
    let code = Code::decode(code)?;
    let targets = match via {
        Some(via) => vec![resolve(via).await?],
        None => code.addrs.clone(),
    };
    let mut reached = None;
    for (i, addr) in targets.iter().enumerate() {
        println!("Trying address {} of {}...", i + 1, targets.len());
        match measure_quic(*addr, &code, seconds).await {
            Ok(report) => {
                reached = Some((*addr, report));
                break;
            }
            Err(error) => println!("  not reachable: {error}"),
        }
    }
    let Some((addr, quic)) = reached else {
        bail!("could not connect");
    };
    let udp_addr = match baseline {
        Some(text) => Some(resolve(text).await?),
        // Without an override, a relay or tunnel has no known second port.
        None if via.is_none() => addr
            .port()
            .checked_add(1)
            .map(|p| SocketAddr::new(addr.ip(), p)),
        None => None,
    };
    let udp = match udp_addr {
        Some(udp_addr) => Some(measure_udp(udp_addr, code.token, seconds).await?),
        None => None,
    };

    println!();
    quic.print("QUIC");
    if let Some(udp) = udp {
        udp.print("plain UDP");
        if let (Some(q), Some(u)) = (quic.percentile(50), udp.percentile(50)) {
            println!(
                "added by QUIC: p50 {:.2} ms round trip, jitter {:+.2} ms",
                q - u,
                quic.jitter() - udp.jitter()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_round_trip() {
        let code = Code {
            token: [1; 16],
            cert: [2; 32],
            addrs: vec![
                "192.168.1.5:47800".parse().unwrap(),
                "203.0.113.9:5000".parse().unwrap(),
            ],
        };
        assert_eq!(Code::decode(&code.encode()).unwrap(), code);
        assert!(Code::decode("abc").is_err());
        assert!(Code::decode(&format!("{}/x", code.encode())).is_err());
    }

    async fn serve() -> (SocketAddr, [u8; 32]) {
        let (config, cert) = server_config().unwrap();
        let endpoint =
            quinn::Endpoint::server(config, SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let addr = endpoint.local_addr().unwrap();
        tokio::spawn(async move {
            while let Some(incoming) = endpoint.accept().await {
                if let Ok(connection) = incoming.await {
                    while let Ok(datagram) = connection.read_datagram().await {
                        let _ = connection.send_datagram(datagram);
                    }
                }
            }
        });
        (addr, cert)
    }

    /// SEC-2: the caller accepts only the listener named in its code.
    #[tokio::test]
    async fn sec_2_datagrams_only_with_the_pinned_certificate() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let (addr, cert) = serve().await;
        let mut code = Code {
            token: [1; 16],
            cert,
            addrs: vec![addr],
        };
        let report = measure_quic(addr, &code, 1).await.unwrap();
        assert_eq!(report.rtts.len(), 50);
        code.cert[0] ^= 1;
        assert!(measure_quic(addr, &code, 1).await.is_err());
    }
}
