//! ARC-6 and SEC-2: QUIC with TLS 1.3 where both sides present their device
//! key. TLS proves possession of the key; whether that key may do anything is
//! decided afterwards from the membership log.

use std::net::{IpAddr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context};
use mumo_core::identity::{DeviceId, Identity};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};

const ALPN: &[u8] = b"mumopolis/1";

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// Accepts any certificate whose key really signed the handshake. The key is
/// then checked against the membership log or the invite.
#[derive(Debug)]
struct AnyKey(Arc<CryptoProvider>);

impl AnyKey {
    fn tls13(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn tls12(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

impl ServerCertVerifier for AnyKey {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls12(m, c, d)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls13(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

impl ClientCertVerifier for AnyKey {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls12(m, c, d)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls13(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

/// A TLS client that accepts whatever certificate the server on this PC shows,
/// only to read that certificate.
pub(crate) fn pin_reader() -> anyhow::Result<rustls::ClientConfig> {
    #[derive(Debug)]
    struct Read(Arc<CryptoProvider>);
    impl ServerCertVerifier for Read {
        fn verify_server_cert(
            &self,
            _end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp: &[u8],
            _now: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn verify_tls13_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }
    Ok(rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Read(provider())))
        .with_no_client_auth())
}

/// A self-signed certificate whose key is the device key.
fn certificate(
    identity: &Identity,
) -> anyhow::Result<(CertificateDer<'static>, PrivatePkcs8KeyDer<'static>)> {
    // The standard PKCS #8 wrapping of an Ed25519 key (RFC 8410).
    let mut der = vec![
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    der.extend_from_slice(identity.device_key().as_bytes());
    let der = PrivatePkcs8KeyDer::from(der);
    let pair = rcgen::KeyPair::from_pkcs8_der_and_sign_algo(&der, &rcgen::PKCS_ED25519)?;
    let params = rcgen::CertificateParams::new(vec!["mumopolis".to_owned()])?;
    Ok((params.self_signed(&pair)?.der().clone(), der))
}

fn transport() -> Arc<quinn::TransportConfig> {
    let mut config = quinn::TransportConfig::default();
    // HST-7: a host that has vanished is noticed within about 10 seconds.
    config.keep_alive_interval(Some(Duration::from_secs(3)));
    config.max_idle_timeout(Some(
        Duration::from_secs(10).try_into().expect("short timeout"),
    ));
    // SEC-4: the few streams we use, and small buffers.
    config.max_concurrent_bidi_streams(8u8.into());
    config.max_concurrent_uni_streams(0u8.into());
    config.stream_receive_window((1024u32 * 1024).into());
    config.receive_window((4 * 1024u32 * 1024).into());
    Arc::new(config)
}

/// For the SEC-2 test: a client that shows no key of its own.
#[doc(hidden)]
pub fn keyless_client() -> quinn::ClientConfig {
    let mut tls = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("TLS 1.3 is supported")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyKey(provider())))
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let tls = QuicClientConfig::try_from(tls).expect("TLS 1.3 suits QUIC");
    quinn::ClientConfig::new(Arc::new(tls))
}

/// Bind the one port this PC uses, for both IPv4 and IPv6 (CON-3).
pub fn bind(port: u16) -> anyhow::Result<UdpSocket> {
    let dual = || -> std::io::Result<UdpSocket> {
        let socket = socket2::Socket::new(socket2::Domain::IPV6, socket2::Type::DGRAM, None)?;
        socket.set_only_v6(false)?;
        socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into())?;
        Ok(socket.into())
    };
    dual()
        .or_else(|_| UdpSocket::bind(("0.0.0.0", port)))
        .context("could not open the network port")
}

/// An endpoint on `socket` that can dial and, if `listen`, accept.
pub fn endpoint(
    socket: UdpSocket,
    identity: &Identity,
    listen: bool,
) -> anyhow::Result<quinn::Endpoint> {
    socket.set_nonblocking(true)?;
    let verifier = Arc::new(AnyKey(provider()));
    let (cert, key) = certificate(identity)?;

    let server = if listen {
        let mut tls = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(verifier.clone())
            .with_single_cert(vec![cert.clone()], key.clone_key().into())?;
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let mut config =
            quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
        config.transport_config(transport());
        Some(config)
    } else {
        None
    };

    let mut tls = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![cert], key.into())?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut client = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    client.transport_config(transport());

    let mut endpoint = quinn::Endpoint::new(
        quinn::EndpointConfig::default(),
        server,
        socket,
        Arc::new(quinn::TokioRuntime),
    )?;
    endpoint.set_default_client_config(client);
    Ok(endpoint)
}

/// The device key the other side proved it holds.
pub fn peer_device(connection: &quinn::Connection) -> anyhow::Result<DeviceId> {
    let chain = connection
        .peer_identity()
        .and_then(|i| i.downcast::<Vec<CertificateDer<'static>>>().ok())
        .context("the other side showed no key")?;
    let der = chain.first().context("the other side showed no key")?;
    let (_, cert) = x509_parser::parse_x509_certificate(der)
        .map_err(|_| anyhow!("the other side's certificate is damaged"))?;
    cert.public_key()
        .subject_public_key
        .data
        .as_ref()
        .try_into()
        .context("the other side's key is of the wrong kind")
}

/// Keying material unique to this connection, for the invite proof.
pub fn binding(connection: &quinn::Connection) -> anyhow::Result<[u8; 32]> {
    let mut out = [0; 32];
    connection
        .export_keying_material(&mut out, b"mumopolis invite", b"")
        .map_err(|_| anyhow!("could not bind to the connection"))?;
    Ok(out)
}

/// An IPv4 address as a dual-stack socket wants it.
pub fn dial_address(endpoint: &quinn::Endpoint, address: SocketAddr) -> SocketAddr {
    match (endpoint.local_addr(), address.ip()) {
        (Ok(local), IpAddr::V4(ip)) if local.is_ipv6() => {
            SocketAddr::new(IpAddr::V6(ip.to_ipv6_mapped()), address.port())
        }
        _ => address,
    }
}

/// This PC's addresses that another PC might reach: IPv4 on local networks and
/// routable IPv6 (CON-2 steps 1 and 2).
pub fn local_addresses(port: u16) -> Vec<SocketAddr> {
    let mut addresses: Vec<SocketAddr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .map(|i| i.ip())
        .filter(|ip| match ip {
            IpAddr::V4(ip) => !ip.is_link_local(),
            // Global unicast only (2000::/3).
            IpAddr::V6(ip) => ip.segments()[0] & 0xe000 == 0x2000,
        })
        .map(|ip| SocketAddr::new(ip, port))
        .collect();
    addresses.sort_by_key(|a| a.is_ipv6());
    addresses.truncate(8);
    addresses
}
