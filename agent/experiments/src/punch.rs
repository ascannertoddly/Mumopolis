//! Experiment 6: can two home routers be opened from inside by both sides
//! sending at once? Testers swap codes by hand; the agent will later have a
//! member both can reach do that (CON-2).

use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{bail, Context};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UdpSocket;
use tokio::time::{interval, Instant};

use crate::{stun, StunArgs};

const PROBE: &[u8; 8] = b"mumoping";
const ACK: &[u8; 8] = b"mumopong";
type Nonce = [u8; 16];

struct Peer {
    nonce: Nonce,
    addrs: Vec<SocketAddr>,
}

fn encode(nonce: &Nonce, addrs: &[SocketAddr]) -> String {
    let addrs: Vec<String> = addrs.iter().map(SocketAddr::to_string).collect();
    format!("{}/{}", hex::encode(nonce), addrs.join(","))
}

fn decode(text: &str) -> anyhow::Result<Peer> {
    let (nonce, addrs) = text.trim().split_once('/').context("not a punch code")?;
    let addrs: Vec<SocketAddr> = addrs.split(',').map(str::parse).collect::<Result<_, _>>()?;
    if addrs.len() > 4 {
        bail!("too many addresses in that code");
    }
    Ok(Peer {
        nonce: crate::measure::parse_token(nonce)?,
        addrs,
    })
}

/// Send probes until both directions are proven or time runs out. Returns
/// whether our probe was answered.
async fn punch(socket: &UdpSocket, mine: Nonce, peer: &Peer, limit: Duration) -> bool {
    let probe = [&PROBE[..], &peer.nonce].concat();
    let ack = [&ACK[..], &peer.nonce].concat();
    let end = Instant::now() + limit;
    let mut ticker = interval(Duration::from_millis(200));
    let mut answered_until = None;
    let mut buf = [0; 64];
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                if Instant::now() >= answered_until.unwrap_or(end) {
                    return answered_until.is_some();
                }
                for addr in &peer.addrs {
                    let _ = socket.send_to(&probe, addr).await;
                }
            }
            received = socket.recv_from(&mut buf) => {
                let Ok((len, from)) = received else { continue };
                // Only the peer knows our nonce.
                if len != 24 || buf[8..24] != mine {
                    continue;
                }
                if buf[..8] == PROBE[..] {
                    let _ = socket.send_to(&ack, from).await;
                } else if buf[..8] == ACK[..] && answered_until.is_none() {
                    // Keep answering briefly so the peer also succeeds.
                    answered_until = Some(Instant::now() + Duration::from_secs(2));
                }
            }
        }
    }
}

pub async fn run(args: &StunArgs, seconds: u64) -> anyhow::Result<()> {
    let socket = UdpSocket::bind("0.0.0.0:0").await?;
    let port = socket.local_addr()?.port();
    let mut addrs = Vec::new();
    if let Some(ip) = stun::lan_ip() {
        addrs.push(SocketAddr::new(ip, port));
    }
    if !args.no_stun {
        let mut seen = Vec::new();
        for server in &args.stun {
            match stun::query(&socket, server).await {
                Some(addr) => seen.push(addr),
                None => println!("No answer from STUN server {server}."),
            }
        }
        match seen.as_slice() {
            [] => println!("Outside address unknown: UDP may be blocked."),
            [_] => println!("Only one STUN answer, so the router type is unknown."),
            [first, rest @ ..] if rest.iter().all(|a| a == first) => {
                println!("Router keeps one outside port for all destinations (good).");
            }
            _ => println!("Router changes the outside port per destination (hard to punch)."),
        }
        for addr in seen {
            if !addrs.contains(&addr) {
                addrs.push(addr);
            }
        }
    }
    let nonce: Nonce = rand::random();
    println!("\nSend this code to the other tester (it contains your IP address):\n");
    println!("  {}\n", encode(&nonce, &addrs));
    println!("Paste their code here and press Enter. Both of you should do this");
    println!("within a few seconds of each other.");
    let line = BufReader::new(tokio::io::stdin())
        .lines()
        .next_line()
        .await?
        .context("no code entered")?;
    let peer = decode(&line)?;
    println!("Trying for up to {seconds} s...");
    if punch(&socket, nonce, &peer, Duration::from_secs(seconds)).await {
        println!("SUCCESS: the two PCs can talk directly.");
    } else {
        println!("FAILED: no reply from the other PC.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn two_sockets_find_each_other_and_strangers_are_ignored() {
        let a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer =
            |s: &UdpSocket, nonce| decode(&encode(&nonce, &[s.local_addr().unwrap()])).unwrap();
        let (to_b, to_a) = (peer(&b, [2; 16]), peer(&a, [1; 16]));
        let limit = Duration::from_secs(5);
        let (left, right) = tokio::join!(
            punch(&a, [1; 16], &to_b, limit),
            punch(&b, [2; 16], &to_a, limit)
        );
        assert!(left && right);

        let wrong = peer(&b, [9; 16]);
        let (left, _) = tokio::join!(
            punch(&a, [1; 16], &wrong, Duration::from_secs(1)),
            punch(&b, [2; 16], &to_a, Duration::from_secs(1))
        );
        assert!(!left);
    }
}
