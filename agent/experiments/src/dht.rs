//! Experiment 5: how long it takes to publish a record on the BitTorrent DHT
//! and to find it from another home (CON-13). The record holds only a time.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context};
use clap::Subcommand;
use mainline::{async_dht::AsyncDht, Dht, MutableItem, SigningKey};

const SALT: &[u8] = b"mumo-probe";
const REPUBLISH: Duration = Duration::from_secs(600);

#[derive(Subcommand)]
pub enum Action {
    /// Publish a test record and keep it alive until stopped.
    Publish,
    /// Find a record published by another tester.
    Find {
        /// The code that `dht publish` printed.
        code: String,
    },
}

fn now() -> anyhow::Result<i64> {
    Ok(i64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
    )?)
}

async fn publish(dht: &AsyncDht, key: SigningKey, seq: i64) -> anyhow::Result<()> {
    let item = MutableItem::new(key, &seq.to_be_bytes(), seq, Some(SALT));
    dht.put_mutable(item, None).await?;
    Ok(())
}

async fn find(dht: &AsyncDht, public: &[u8; 32]) -> anyhow::Result<MutableItem> {
    dht.get_mutable_most_recent(public, Some(SALT))
        .await
        .context("no record found")
}

pub async fn run(action: Action) -> anyhow::Result<()> {
    let dht = Dht::client()?.as_async();
    let started = Instant::now();
    if !dht.bootstrapped().await {
        bail!("could not join the DHT; is UDP blocked on this network?");
    }
    println!(
        "Joined the DHT in {:.1} s.",
        started.elapsed().as_secs_f64()
    );
    match action {
        Action::Publish => {
            let secret: [u8; 32] = rand::random();
            let key = SigningKey::from_bytes(&secret);
            let code = hex::encode(key.verifying_key().to_bytes());
            let mut first = true;
            loop {
                let started = Instant::now();
                publish(&dht, key.clone(), now()?).await?;
                println!("Published in {:.1} s.", started.elapsed().as_secs_f64());
                if first {
                    println!("Give this code to the finder:\n\n  {code}\n");
                    println!("Leave this running. Press Ctrl+C to stop.");
                    first = false;
                }
                tokio::select! {
                    () = tokio::time::sleep(REPUBLISH) => {}
                    _ = tokio::signal::ctrl_c() => return Ok(()),
                }
            }
        }
        Action::Find { code } => {
            let mut public = [0; 32];
            hex::decode_to_slice(code.trim(), &mut public)?;
            let started = Instant::now();
            let item = find(&dht, &public).await?;
            println!(
                "Found in {:.1} s, published {} s ago.",
                started.elapsed().as_secs_f64(),
                now()? - item.seq()
            );
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mainline::Testnet;

    /// Publish and find through a private network on localhost.
    #[tokio::test]
    async fn record_round_trip() {
        let net = Testnet::builder(5).build().unwrap();
        let join = || {
            Dht::builder()
                .bootstrap(&net.bootstrap)
                // The private network is on localhost; Windows needs the bind.
                .bind_address(std::net::Ipv4Addr::LOCALHOST)
                .build()
                .unwrap()
                .as_async()
        };
        let key = SigningKey::from_bytes(&[4; 32]);
        let public = key.verifying_key().to_bytes();
        let (publisher, finder) = (join(), join());
        // As in `run`: a node that has not joined yet knows nobody to ask.
        assert!(publisher.bootstrapped().await && finder.bootstrapped().await);
        publish(&publisher, key, 1234).await.unwrap();
        assert_eq!(find(&finder, &public).await.unwrap().seq(), 1234);
    }
}
