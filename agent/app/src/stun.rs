//! The one STUN exchange we need: "what address do you see me as?" (CON-4).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::net::{lookup_host, UdpSocket};
use tokio::time::timeout;

const COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];

pub fn request(id: &[u8; 12]) -> [u8; 20] {
    let mut msg = [0; 20];
    msg[1] = 0x01; // Binding request, no attributes.
    msg[4..8].copy_from_slice(&COOKIE);
    msg[8..].copy_from_slice(id);
    msg
}

/// Read XOR-MAPPED-ADDRESS (IPv4) from a binding success response.
fn parse(msg: &[u8], id: &[u8; 12]) -> Option<SocketAddr> {
    if msg.len() < 20 || msg[..2] != [0x01, 0x01] || msg[4..8] != COOKIE || msg[8..20] != id[..] {
        return None;
    }
    let mut rest = &msg[20..];
    while rest.len() >= 4 {
        let kind = u16::from_be_bytes([rest[0], rest[1]]);
        let len = usize::from(u16::from_be_bytes([rest[2], rest[3]]));
        let value = rest.get(4..4 + len)?;
        if kind == 0x0020 && len == 8 && value[1] == 0x01 {
            let port = u16::from_be_bytes([value[2] ^ COOKIE[0], value[3] ^ COOKIE[1]]);
            let mut ip = [0; 4];
            for (i, byte) in ip.iter_mut().enumerate() {
                *byte = value[4 + i] ^ COOKIE[i];
            }
            return Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip)), port));
        }
        rest = rest.get(4 + len.div_ceil(4) * 4..)?;
    }
    None
}

/// Ask one server, using the socket whose outside address we want to know.
pub async fn query(socket: &UdpSocket, server: &str) -> Option<SocketAddr> {
    let found = lookup_host(server).await.ok()?.find(SocketAddr::is_ipv4)?;
    // Our socket usually takes both IPv4 and IPv6. It must then be given an
    // IPv4-mapped address (Windows refuses a plain one), and it reports the
    // answer's sender the same way.
    let to = match (socket.local_addr().ok()?, found.ip()) {
        (local, IpAddr::V4(ip)) if local.is_ipv6() => {
            SocketAddr::new(IpAddr::V6(ip.to_ipv6_mapped()), found.port())
        }
        _ => found,
    };
    let id: [u8; 12] = mumo_core::crypto::random();
    let mut buf = [0; 512];
    for _ in 0..3 {
        socket.send_to(&request(&id), to).await.ok()?;
        let answer = timeout(Duration::from_secs(1), async {
            loop {
                let (len, from) = socket.recv_from(&mut buf).await.ok()?;
                if (from.ip().to_canonical(), from.port()) == (found.ip(), found.port()) {
                    if let Some(addr) = parse(&buf[..len], &id) {
                        return Some(addr);
                    }
                }
            }
        });
        if let Ok(Some(addr)) = answer.await {
            return Some(addr);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mapped_address_and_rejects_junk() {
        let id = [3; 12];
        let mut msg = request(&id).to_vec();
        msg[0] = 0x01;
        // 203.0.113.9:4660, XORed with the cookie.
        msg.extend([0, 0x20, 0, 8, 0, 1, 0x12 ^ 0x21, 0x34 ^ 0x12]);
        msg.extend([203 ^ 0x21, 0x12, 113 ^ 0xa4, 9 ^ 0x42]);
        assert_eq!(parse(&msg, &id), "203.0.113.9:4660".parse().ok());
        assert_eq!(parse(&msg, &[4; 12]), None);
        for cut in 0..msg.len() {
            assert_eq!(parse(&msg[..cut], &id), None);
        }
    }

    /// The agent's socket takes both IPv4 and IPv6, so the answer arrives
    /// from an IPv4-mapped address.
    #[tokio::test]
    async fn con4_the_outside_address_is_found_on_the_dual_stack_socket() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            let mut buf = [0; 64];
            let (_, from) = server.recv_from(&mut buf).await.unwrap();
            let mut answer = buf[..20].to_vec();
            answer[0] = 0x01;
            answer[1] = 0x01;
            answer.extend([0, 0x20, 0, 8, 0, 1, 0x12 ^ 0x21, 0x34 ^ 0x12]);
            answer.extend([203 ^ 0x21, 0x12, 113 ^ 0xa4, 9 ^ 0x42]);
            server.send_to(&answer, from).await.unwrap();
        });
        let socket = crate::net::bind(0).unwrap();
        socket.set_nonblocking(true).unwrap();
        let socket = UdpSocket::from_std(socket).unwrap();
        assert_eq!(
            query(&socket, &address).await,
            "203.0.113.9:4660".parse().ok()
        );
    }
}
