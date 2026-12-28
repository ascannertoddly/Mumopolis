//! CON-9: a new tunnel's name takes a moment to appear in public DNS. Whoever
//! looks it up too soon is told it does not exist, and their resolver can go on
//! saying so for half an hour. So no friend is told the name until it is there,
//! and finding that out must not ask any resolver that would remember a "no":
//! only the servers in charge of the name are asked.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{ensure, Context};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{lookup_host, TcpStream, UdpSocket};
use tokio::time::{sleep, timeout, Instant};

use crate::extip::tls;

/// Asked over HTTPS which servers are in charge of a zone.
const DIRECTORY: &str = "cloudflare-dns.com";
const DIRECTORY_PATIENCE: Duration = Duration::from_secs(6);
const ANSWER_PATIENCE: Duration = Duration::from_secs(1);
/// How long a name is waited for.
const PATIENCE: Duration = Duration::from_secs(60);
/// For the servers' other sites to catch up with the one that answered.
const SPREAD: Duration = Duration::from_secs(3);
/// The wait when nobody can be asked.
const BLIND: Duration = Duration::from_secs(20);
const MAX_SERVERS: usize = 4;

/// Wait until `name` can be found. `false` if that could not be confirmed.
pub async fn wait(name: &str) -> bool {
    let servers = match name.split_once('.') {
        Some((_, zone)) => authorities(zone).await.unwrap_or_default(),
        None => Vec::new(),
    };
    if !servers.is_empty() && appears(name, &servers, PATIENCE).await {
        sleep(SPREAD).await;
        return true;
    }
    if servers.is_empty() {
        sleep(BLIND).await;
    }
    false
}

/// Ask `servers` until one of them has an address for `name`.
async fn appears(name: &str, servers: &[SocketAddr], patience: Duration) -> bool {
    let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await else {
        return false;
    };
    let end = Instant::now() + patience;
    let mut answer = [0; 1500];
    while Instant::now() < end {
        let id = u16::from_be_bytes(mumo_core::crypto::random());
        let Some(query) = query(id, name) else {
            return false;
        };
        let next = Instant::now() + ANSWER_PATIENCE;
        for server in servers {
            let _ = socket.send_to(&query, server).await;
        }
        let heard = async {
            loop {
                let Ok((length, from)) = socket.recv_from(&mut answer).await else {
                    // An earlier send was refused; others may still answer.
                    continue;
                };
                if servers.contains(&from) && found(id, &answer[..length]) {
                    return;
                }
            }
        };
        if tokio::time::timeout_at(next, heard).await.is_ok() {
            return true;
        }
    }
    false
}

/// A DNS question for the IPv4 address of `name`, not asking the server to go
/// and find out from anyone else.
fn query(id: u16, name: &str) -> Option<Vec<u8>> {
    let mut out = id.to_be_bytes().to_vec();
    // No flags; one question.
    out.extend([0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.trim_end_matches('.').split('.') {
        let length = u8::try_from(label.len())
            .ok()
            .filter(|l| (1..64).contains(l))?;
        out.push(length);
        out.extend(label.as_bytes());
    }
    // End of the name; type A, class IN.
    out.extend([0, 0, 1, 0, 1]);
    Some(out)
}

/// Whether this answers our question with at least one record. Only the header
/// is read.
fn found(id: u16, answer: &[u8]) -> bool {
    let Some(header) = answer.first_chunk::<12>() else {
        return false;
    };
    let ours = header[..2] == id.to_be_bytes();
    let is_answer = header[2] & 0x80 != 0;
    let no_error = header[3] & 0x0f == 0;
    let records = u16::from_be_bytes([header[6], header[7]]);
    ours && is_answer && no_error && records > 0
}

/// The addresses of the servers in charge of `zone`.
async fn authorities(zone: &str) -> anyhow::Result<Vec<SocketAddr>> {
    let body = timeout(DIRECTORY_PATIENCE, ask_directory(zone)).await??;
    let mut servers = Vec::new();
    for host in name_servers(&body) {
        if let Ok(addresses) = lookup_host((host.as_str(), 53)).await {
            servers.extend(addresses.filter(SocketAddr::is_ipv4).take(1));
        }
        if servers.len() >= MAX_SERVERS {
            break;
        }
    }
    Ok(servers)
}

async fn ask_directory(zone: &str) -> anyhow::Result<Vec<u8>> {
    let tcp = TcpStream::connect((DIRECTORY, 443)).await?;
    let connector = tokio_rustls::TlsConnector::from(Arc::new(tls()?));
    let mut stream = connector
        .connect(ServerName::try_from(DIRECTORY)?, tcp)
        .await?;
    // HTTP/1.0 keeps the answer in one piece.
    let request = format!(
        "GET /dns-query?name={zone}&type=NS HTTP/1.0\r\nHost: {DIRECTORY}\r\n\
         Accept: application/dns-json\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await?;
    let mut answer = Vec::new();
    // Some servers close without a proper TLS goodbye; keep what arrived.
    let _ = stream.take(16 * 1024).read_to_end(&mut answer).await;
    let end = answer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .context("not an answer")?;
    ensure!(answer.get(9..12) == Some(b"200"), "the directory refused");
    Ok(answer.split_off(end + 4))
}

/// The name servers listed in a DNS answer written as JSON.
fn name_servers(body: &[u8]) -> Vec<String> {
    const NS: u64 = 2;
    let Ok(answer) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    answer["Answer"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|record| record["type"].as_u64() == Some(NS))
        .filter_map(|record| record["data"].as_str())
        .map(|host| host.trim_end_matches('.').to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn con9_a_tunnel_name_is_waited_for_until_its_servers_have_it() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap();
        let answering = tokio::spawn(async move {
            let mut packet = [0; 512];
            // "No such name" twice, then an address.
            for round in 0..3 {
                let (length, from) = server.recv_from(&mut packet).await.unwrap();
                let mut reply = packet[..length].to_vec();
                reply[2] = 0x84;
                if round < 2 {
                    reply[3] = 3;
                } else {
                    reply[7] = 1;
                }
                server.send_to(&reply, from).await.unwrap();
            }
        });
        let name = "big-red-dog.trycloudflare.com";
        assert!(appears(name, &[address], Duration::from_secs(10)).await);
        answering.await.unwrap();
        assert!(!appears(name, &[address], Duration::from_millis(100)).await);
    }

    #[test]
    fn con9_name_servers_are_read_from_the_directorys_answer() {
        let body = br#"{"Status":0,"Answer":[
            {"name":"example.com","type":2,"data":"a.ns.example.net."},
            {"name":"example.com","type":46,"data":"signature"}]}"#;
        assert_eq!(name_servers(body), ["a.ns.example.net"]);
        assert!(name_servers(b"<html>blocked</html>").is_empty());
        assert!(query(1, "a..b").is_none());
    }
}
