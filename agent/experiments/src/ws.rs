//! Experiment 2: the same stream as WebSocket messages, for a tunnel that
//! carries only TCP (ARC-8). This measures the path; the payload is filler, so it
//! does not add the inner TLS layer the agent will use.

use std::sync::{Arc, OnceLock};

use anyhow::Context;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, RootCertStore, SignatureScheme};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::Connector;

use crate::measure::{self, is_probe, Token};
use crate::quic::provider;

const MAX_MESSAGE: usize = 1024;

pub async fn listen(port: u16) -> anyhow::Result<()> {
    // Localhost only: the tunnel program runs on this PC.
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    let token: Token = rand::random();
    println!("Token for the caller: {}", hex::encode(token));
    println!("Now start a tunnel to localhost port {port}. Press Ctrl+C to stop.");
    tokio::select! {
        result = serve(listener, token) => result,
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}

async fn serve(listener: TcpListener, token: Token) -> anyhow::Result<()> {
    loop {
        let (stream, _) = listener.accept().await?;
        let _ = stream.set_nodelay(true);
        tokio::spawn(async move {
            let config = WebSocketConfig::default()
                .max_message_size(Some(MAX_MESSAGE))
                .max_frame_size(Some(MAX_MESSAGE));
            let Ok(mut socket) =
                tokio_tungstenite::accept_async_with_config(stream, Some(config)).await
            else {
                return;
            };
            while let Some(Ok(message)) = socket.next().await {
                if let Message::Binary(data) = message {
                    if !is_probe(&data, &token) || socket.send(Message::Binary(data)).await.is_err()
                    {
                        break;
                    }
                }
            }
        });
    }
}

/// Ordinary certificate checking that also remembers who issued the
/// certificate it was shown, so that interception on the tester's network can
/// be told apart from a fault in the tunnel.
#[derive(Debug)]
struct NoteIssuer {
    check: Arc<WebPkiServerVerifier>,
    issuer: Arc<OnceLock<String>>,
}

impl ServerCertVerifier for NoteIssuer {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if let Ok((_, cert)) = x509_parser::parse_x509_certificate(end_entity) {
            // The name comes from the network: keep it to plain printable text.
            let name = cert.issuer().to_string();
            let _ = self
                .issuer
                .set(name.chars().filter(|c| !c.is_control()).take(200).collect());
        }
        self.check
            .verify_server_cert(end_entity, intermediates, server_name, ocsp, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.check.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.check.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.check.supported_verify_schemes()
    }
}

/// Trust the public authorities and the operating system's store (CON-14).
fn connector(issuer: Arc<OnceLock<String>>) -> anyhow::Result<Connector> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    let check = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider()).build()?;
    let config = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .dangerous() // Only to add the note; `check` still decides.
        .with_custom_certificate_verifier(Arc::new(NoteIssuer { check, issuer }))
        .with_no_client_auth();
    Ok(Connector::Rustls(Arc::new(config)))
}

async fn measure_ws(url: &str, token: Token, seconds: u64) -> anyhow::Result<measure::Report> {
    let issuer = Arc::new(OnceLock::new());
    let connected = tokio_tungstenite::connect_async_tls_with_config(
        url,
        None,
        true,
        Some(connector(issuer.clone())?),
    )
    .await;
    if let Some(name) = issuer.get() {
        println!("The tunnel's certificate was issued by: {name}");
    }
    let (socket, _) = connected.context(
        "could not connect. If a certificate issuer is shown above and it is your antivirus, \
         router or internet provider, it is intercepting the connection",
    )?;
    let (mut sink, mut stream) = socket.split();
    let (tx, mut outgoing) = mpsc::channel::<Bytes>(64);
    let (incoming, rx) = mpsc::channel(64);
    let send_task = tokio::spawn(async move {
        while let Some(packet) = outgoing.recv().await {
            if sink.send(Message::Binary(packet)).await.is_err() {
                break;
            }
        }
    });
    let receive_task = tokio::spawn(async move {
        while let Some(Ok(message)) = stream.next().await {
            if let Message::Binary(data) = message {
                if incoming.send(data).await.is_err() {
                    break;
                }
            }
        }
    });
    let report = measure::run(token, tx, rx, seconds).await;
    send_task.abort();
    receive_task.abort();
    Ok(report)
}

pub async fn call(url: &str, token: &str, seconds: u64) -> anyhow::Result<()> {
    let report = measure_ws(url, measure::parse_token(token)?, seconds).await?;
    report.print("WebSocket");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CON-14: a certificate that no authority vouches for is refused.
    #[tokio::test]
    async fn con_14_refuses_an_unknown_issuer() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let pair = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(pair.signing_key.serialize_der());
        let config = rustls::ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![pair.cert.der().clone()], key.into())
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("wss://localhost:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let _ = acceptor.accept(stream).await;
            }
        });
        let error = measure_ws(&url, [5; 16], 1).await.unwrap_err();
        assert!(format!("{error:?}").contains("UnknownIssuer"), "{error:?}");
    }

    #[tokio::test]
    async fn echoes_only_with_the_token() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        tokio::spawn(serve(listener, [5; 16]));
        let good = measure_ws(&url, [5; 16], 1).await.unwrap();
        assert_eq!(good.rtts.len(), 50);
        let bad = measure_ws(&url, [6; 16], 1).await.unwrap();
        assert!(bad.rtts.is_empty());
    }
}
