//! Experiment 2: a third PC that forwards sealed packets (CON-6). It holds no
//! key, so it cannot read or change what it carries.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::time::Instant;

/// A new caller may take over after the previous one has been quiet this long.
const IDLE: Duration = Duration::from_secs(15);

pub async fn run(port: u16, to: SocketAddr) -> anyhow::Result<()> {
    let outside = UdpSocket::bind(("0.0.0.0", port)).await?;
    println!("Forwarding UDP port {port} to the listener. Press Ctrl+C to stop.");
    tokio::select! {
        result = forward(outside, to) => result,
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}

async fn forward(outside: UdpSocket, to: SocketAddr) -> anyhow::Result<()> {
    let inside = UdpSocket::bind("0.0.0.0:0").await?;
    inside.connect(to).await?;
    let mut caller: Option<(SocketAddr, Instant)> = None;
    let (mut a, mut b) = ([0; 2048], [0; 2048]);
    loop {
        tokio::select! {
            received = outside.recv_from(&mut a) => {
                let Ok((len, from)) = received else { continue };
                if caller.is_none_or(|(addr, seen)| addr == from || seen.elapsed() > IDLE) {
                    caller = Some((from, Instant::now()));
                    let _ = inside.send(&a[..len]).await;
                }
            }
            received = inside.recv(&mut b) => {
                if let (Ok(len), Some((addr, _))) = (received, caller) {
                    let _ = outside.send_to(&b[..len], addr).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SEC-14 (in small): one caller at a time, nobody else gets through.
    #[tokio::test]
    async fn sec_14_relays_for_one_caller_only() {
        let listener = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let outside = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let relay = outside.local_addr().unwrap();
        tokio::spawn(forward(outside, listener.local_addr().unwrap()));
        let first = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let second = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut buf = [0; 16];

        first.send_to(b"one", relay).await.unwrap();
        let (len, from) = listener.recv_from(&mut buf).await.unwrap();
        assert_eq!(&buf[..len], b"one");
        listener.send_to(b"back", from).await.unwrap();
        assert_eq!(first.recv(&mut buf).await.unwrap(), 4);

        second.send_to(b"two", relay).await.unwrap();
        let other = tokio::time::timeout(Duration::from_millis(200), listener.recv(&mut buf));
        assert!(other.await.is_err());
    }
}
