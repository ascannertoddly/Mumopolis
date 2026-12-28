//! A private lookup network for tests/router_sim.py: a few nodes on one
//! address, the first of which others join by. Runs until stopped.

use std::net::Ipv4Addr;

use mainline::Dht;

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let address: Ipv4Addr = args
        .next()
        .and_then(|a| a.parse().ok())
        .expect("usage: lookup_nodes <address> <port>");
    let port: u16 = args
        .next()
        .and_then(|a| a.parse().ok())
        .expect("usage: lookup_nodes <address> <port>");
    let first = Dht::builder()
        .server_mode()
        .bind_address(address)
        .port(port)
        .no_bootstrap()
        .build()?;
    let entry = [format!("{address}:{port}")];
    let mut others = Vec::new();
    for _ in 0..4 {
        let node = Dht::builder()
            .server_mode()
            .bind_address(address)
            .bootstrap(&entry)
            .build()?;
        others.push(node);
    }
    loop {
        std::thread::park();
        let _ = (&first, &others);
    }
}
