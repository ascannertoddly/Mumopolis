use std::io::BufRead;
use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use mumo_agent::agent::{Agent, Options};
use mumo_agent::control::{Command, Event, MAX_LINE};
use mumo_agent::store::{system_protector, Store};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

/// The Mumopolis background process. The client starts it and talks to it over
/// standard input and output.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Where keys and groups are kept.
    #[arg(long)]
    data: PathBuf,
    /// Mumble's server program, needed to host a group.
    #[arg(long)]
    server: Option<PathBuf>,
    /// Contact nothing outside the local network.
    #[arg(long)]
    local_only: bool,
    /// Servers that report this PC's outside address.
    #[arg(long, default_values_t = [
        "stun.l.google.com:19302".to_owned(),
        "stun.cloudflare.com:3478".to_owned(),
    ])]
    stun: Vec<String>,
    /// The web service that reports this PC's outside address.
    #[arg(long, default_value = "https://api.ipify.org")]
    ip_service: String,
    /// An extra address to put in invites.
    #[arg(long)]
    advertise: Vec<SocketAddr>,
    /// An entry node of the lookup network, instead of the public ones.
    #[arg(long)]
    dht_entry: Vec<String>,
    /// The speed test service used to measure the connection (HST-1); empty
    /// for none.
    #[arg(long, default_value = "https://speed.cloudflare.com")]
    speed_test: String,
    /// Do not use the lookup network.
    #[arg(long)]
    no_lookup: bool,
    /// Cloudflare's program, if not in its usual place.
    #[arg(long)]
    cloudflared: Option<PathBuf>,
    /// For tests: a tunnel that is only its own end on this PC.
    #[arg(long, hide = true)]
    tunnel_loopback: bool,
}

fn read_commands(commands: &mpsc::Sender<Command>, events: &mpsc::UnboundedSender<Event>) {
    let mut input = std::io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = std::io::Read::take(&mut input, MAX_LINE as u64).read_until(b'\n', &mut line);
        if !matches!(read, Ok(n) if n > 0) {
            return;
        }
        match serde_json::from_slice(&line) {
            Ok(command) => {
                if commands.blocking_send(command).is_err() {
                    return;
                }
            }
            // The line is not echoed: it may hold an invite or chat text.
            Err(_) => {
                let _ = events.send(Event::Error {
                    message: "not understood".to_owned(),
                });
            }
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let store = Store::open(&args.data, system_protector())?;
    let options = Options {
        server: args.server,
        local_only: args.local_only,
        stun_servers: args.stun,
        ip_service: args.ip_service,
        advertise: args.advertise,
        lookup: (!args.no_lookup).then_some(args.dht_entry),
        cloudflared: args.cloudflared,
        tunnel_loopback: args.tunnel_loopback,
        speed_test: (!args.speed_test.is_empty()).then_some(args.speed_test),
    };
    let (events, mut outgoing) = mpsc::unbounded_channel();
    let (commands, incoming) = mpsc::channel(16);
    let agent = Agent::new(store, options, events.clone())?;
    std::thread::spawn(move || read_commands(&commands, &events));
    let printer = tokio::spawn(async move {
        let mut out = tokio::io::stdout();
        while let Some(event) = outgoing.recv().await {
            let mut line = serde_json::to_vec(&event).unwrap_or_default();
            line.push(b'\n');
            if out.write_all(&line).await.is_err() || out.flush().await.is_err() {
                return;
            }
        }
    });
    tokio::select! {
        () = agent.run(incoming) => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), printer).await;
    Ok(())
}
