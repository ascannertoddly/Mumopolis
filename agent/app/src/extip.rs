//! CON-4: ask a web service what address the internet sees. The service learns
//! the address and nothing else: the request carries no identifier.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{ensure, Context};
use rustls::pki_types::ServerName;
use rustls::RootCertStore;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

const PATIENCE: Duration = Duration::from_secs(6);
const MAX_ANSWER: u64 = 4096;

/// Public authorities and the operating system's store, so that PCs with web
/// scanning software can connect too (as CON-14).
pub(crate) fn tls() -> anyhow::Result<rustls::ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

async fn ask(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    host: &str,
) -> anyhow::Result<Ipv4Addr> {
    // HTTP/1.0 keeps the answer in one piece.
    let request = format!("GET / HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut answer = Vec::new();
    // Some servers close without a proper TLS goodbye; keep what arrived.
    let _ = stream.take(MAX_ANSWER).read_to_end(&mut answer).await;
    parse(&answer).context("the answer was not an address")
}

fn parse(answer: &[u8]) -> Option<Ipv4Addr> {
    let text = std::str::from_utf8(answer).ok()?;
    let (head, body) = text.split_once("\r\n\r\n")?;
    let status = head.lines().next()?.split_whitespace().nth(1)?;
    (status == "200").then(|| body.trim().parse().ok())?
}

async fn fetch(service: &str) -> anyhow::Result<Ipv4Addr> {
    let (secure, rest) = match service.split_once("://") {
        Some(("https", rest)) => (true, rest),
        Some(("http", rest)) => (false, rest),
        _ => (true, service),
    };
    let host = rest.trim_end_matches('/');
    ensure!(!host.is_empty() && !host.contains('/'), "not a service");
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => (name, port.parse()?),
        None => (host, if secure { 443 } else { 80 }),
    };
    let tcp = TcpStream::connect((name, port)).await?;
    if secure {
        let connector = tokio_rustls::TlsConnector::from(Arc::new(tls()?));
        let stream = connector
            .connect(ServerName::try_from(name.to_owned())?, tcp)
            .await?;
        ask(stream, host).await
    } else {
        ask(tcp, host).await
    }
}

/// `None` if the service cannot be reached or answers with something else.
pub async fn public_ip(service: &str) -> Option<Ipv4Addr> {
    timeout(PATIENCE, fetch(service)).await.ok()?.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn con4_only_a_plain_address_in_a_good_answer_is_accepted() {
        let good = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\n203.0.113.9";
        assert_eq!(parse(good), "203.0.113.9".parse().ok());
        for bad in [
            &b"HTTP/1.1 500 No\r\n\r\n203.0.113.9"[..],
            b"HTTP/1.1 200 OK\r\n\r\n<html>blocked</html>",
            b"203.0.113.9",
            b"",
        ] {
            assert_eq!(parse(bad), None);
        }
    }

    /// Needs the internet, so CI asks for it by name.
    #[tokio::test]
    #[ignore = "contacts api.ipify.org"]
    async fn con4_ipify_answers() {
        assert!(public_ip("https://api.ipify.org").await.is_some());
    }
}
