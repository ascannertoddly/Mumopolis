//! `mumo-probe`: the M0 connection experiments (docs/PLAN.md, docs/experiments/).
//!
//! Test tool only, not part of the app. It carries made-up packets the size of
//! voice packets, never audio or personal data. It talks only to destinations
//! listed in spec 08: the other tester, STUN servers, the BitTorrent DHT and a
//! tunnel the tester starts.

mod dht;
mod measure;
mod punch;
mod quic;
mod relay;
mod stun;
mod ws;

use std::net::SocketAddr;

use clap::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(version, about = "Mumopolis connection experiments")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
pub struct StunArgs {
    /// STUN servers that report this PC's outside address.
    #[arg(
        long,
        value_delimiter = ',',
        default_value = "stun.l.google.com:19302,stun.cloudflare.com:3478"
    )]
    pub stun: Vec<String>,
    /// Do not contact any STUN server (local network tests).
    #[arg(long)]
    pub no_stun: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Wait for a tester and echo their packets back (experiments 1, 2, 4).
    Listen {
        /// UDP port for QUIC; the plain UDP baseline uses the next one.
        #[arg(long, default_value_t = 47800)]
        port: u16,
        #[command(flatten)]
        stun: StunArgs,
    },
    /// Measure delay and jitter to a `listen` on another PC.
    Call {
        /// The code that `listen` printed.
        code: String,
        /// Send QUIC to this address instead (a relay or a UDP tunnel).
        #[arg(long)]
        via: Option<String>,
        /// Also send plain UDP to this address (default: the listener's next port).
        #[arg(long)]
        baseline: Option<String>,
        #[arg(long, default_value_t = 30)]
        seconds: u64,
    },
    /// Forward UDP between a caller and a listener (experiment 2).
    Relay {
        #[arg(long, default_value_t = 47900)]
        port: u16,
        /// Address of the listener.
        to: SocketAddr,
    },
    /// Echo WebSocket messages on localhost, for a tunnel to expose (3, 4).
    WsListen {
        #[arg(long, default_value_t = 47810)]
        port: u16,
    },
    /// Measure delay and jitter through a tunnel to a `ws-listen`.
    WsCall {
        /// `wss://...` for Cloudflare, `ws://host:port` for Pinggy TCP.
        url: String,
        /// The token that `ws-listen` printed.
        token: String,
        #[arg(long, default_value_t = 30)]
        seconds: u64,
    },
    /// Publish and find a test record on the BitTorrent DHT (experiment 5).
    Dht {
        #[command(subcommand)]
        action: dht::Action,
    },
    /// Try UDP hole punching with another tester (experiment 6).
    Punch {
        #[command(flatten)]
        stun: StunArgs,
        /// How long to keep trying.
        #[arg(long, default_value_t = 30)]
        seconds: u64,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // The only error is "already installed".
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    match Cli::parse().command {
        Command::Listen { port, stun } => quic::listen(port, &stun).await,
        Command::Call {
            code,
            via,
            baseline,
            seconds,
        } => quic::call(&code, via.as_deref(), baseline.as_deref(), seconds).await,
        Command::Relay { port, to } => relay::run(port, to).await,
        Command::WsListen { port } => ws::listen(port).await,
        Command::WsCall {
            url,
            token,
            seconds,
        } => ws::call(&url, &token, seconds).await,
        Command::Dht { action } => dht::run(action).await,
        Command::Punch { stun, seconds } => punch::run(&stun, seconds).await,
    }
}
