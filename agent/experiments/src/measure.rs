//! A stream shaped like Mumble voice, and what came back of it.

use std::time::Duration;

use bytes::{BufMut, Bytes, BytesMut};
use tokio::sync::mpsc;
use tokio::time::{interval, Instant, MissedTickBehavior};

/// 40 kbit/s at 20 ms per packet is 100 bytes (VOI-1).
pub const PACKET_LEN: usize = 100;
pub const PACKET_EVERY: Duration = Duration::from_millis(20);
pub const TOKEN_LEN: usize = 16;

pub type Token = [u8; TOKEN_LEN];

/// Echo servers answer only packets that carry their token, so that they are
/// of no use to anyone who does not have the code.
pub fn is_probe(packet: &[u8], token: &Token) -> bool {
    packet.len() == PACKET_LEN && packet.starts_with(token)
}

pub fn parse_token(text: &str) -> anyhow::Result<Token> {
    let mut token = Token::default();
    hex::decode_to_slice(text.trim(), &mut token)?;
    Ok(token)
}

fn packet(token: &Token, seq: u32, sent: Duration) -> Bytes {
    let mut buf = BytesMut::with_capacity(PACKET_LEN);
    buf.put_slice(token);
    buf.put_u32(seq);
    buf.put_u64(u64::try_from(sent.as_micros()).unwrap_or(u64::MAX));
    buf.resize(PACKET_LEN, 0);
    buf.freeze()
}

fn parse(packet: &[u8], token: &Token) -> Option<(u32, Duration)> {
    if !is_probe(packet, token) {
        return None;
    }
    let seq = u32::from_be_bytes(packet[16..20].try_into().ok()?);
    let micros = u64::from_be_bytes(packet[20..28].try_into().ok()?);
    Some((seq, Duration::from_micros(micros)))
}

#[derive(Debug)]
pub struct Report {
    pub sent: u32,
    /// Round-trip times in the order the packets were sent.
    pub rtts: Vec<Duration>,
}

impl Report {
    fn new(sent: u32, mut replies: Vec<(u32, Duration)>) -> Self {
        replies.sort_by_key(|r| r.0);
        replies.dedup_by_key(|r| r.0);
        Self {
            sent,
            rtts: replies.into_iter().map(|r| r.1).collect(),
        }
    }

    /// Nearest-rank percentile of the round-trip time, in milliseconds.
    pub fn percentile(&self, p: usize) -> Option<f64> {
        let mut sorted = self.rtts.clone();
        sorted.sort();
        let rank = (p * sorted.len()).div_ceil(100).max(1);
        sorted.get(rank - 1).map(|d| d.as_secs_f64() * 1000.0)
    }

    /// Mean change in round-trip time from one packet to the next, in ms.
    pub fn jitter(&self) -> f64 {
        let changes: Vec<f64> = self
            .rtts
            .windows(2)
            .map(|w| w[0].abs_diff(w[1]).as_secs_f64() * 1000.0)
            .collect();
        changes.iter().sum::<f64>() / changes.len().max(1) as f64
    }

    pub fn loss_percent(&self) -> f64 {
        let lost = self.sent.saturating_sub(self.rtts.len() as u32);
        100.0 * f64::from(lost) / f64::from(self.sent.max(1))
    }

    pub fn print(&self, name: &str) {
        match (
            self.percentile(50),
            self.percentile(95),
            self.percentile(99),
        ) {
            (Some(p50), Some(p95), Some(p99)) => println!(
                "{name:<10} round trip p50 {p50:.2} ms, p95 {p95:.2} ms, p99 {p99:.2} ms, \
                 jitter {:.2} ms, lost {:.1}% of {}",
                self.jitter(),
                self.loss_percent(),
                self.sent
            ),
            _ => println!("{name:<10} no reply to any of {} packets", self.sent),
        }
    }
}

/// Send packets for `seconds` and collect the echoes.
pub async fn run(
    token: Token,
    tx: mpsc::Sender<Bytes>,
    mut rx: mpsc::Receiver<Bytes>,
    seconds: u64,
) -> Report {
    let start = Instant::now();
    let total = u32::try_from(seconds * 1000 / PACKET_EVERY.as_millis() as u64).unwrap_or(u32::MAX);
    let mut ticker = interval(PACKET_EVERY);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut sent = 0;
    let mut replies = Vec::new();
    // After the last packet, wait this long for late echoes.
    let mut deadline = None;
    loop {
        tokio::select! {
            _ = ticker.tick(), if sent < total => {
                if tx.send(packet(&token, sent, start.elapsed())).await.is_err() {
                    break;
                }
                sent += 1;
                if sent == total {
                    deadline = Some(Instant::now() + Duration::from_secs(2));
                }
            }
            reply = rx.recv() => {
                let Some(reply) = reply else { break };
                if let Some((seq, at)) = parse(&reply, &token) {
                    replies.push((seq, start.elapsed().saturating_sub(at)));
                }
            }
            () = tokio::time::sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => break,
        }
    }
    Report::new(sent, replies)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_statistics() {
        let ms = Duration::from_millis;
        let report = Report::new(5, vec![(2, ms(14)), (0, ms(10)), (1, ms(12)), (1, ms(99))]);
        assert_eq!(report.rtts, vec![ms(10), ms(12), ms(14)]);
        assert_eq!(report.percentile(50), Some(12.0));
        assert_eq!(report.percentile(99), Some(14.0));
        assert!((report.jitter() - 2.0).abs() < 1e-9);
        assert!((report.loss_percent() - 40.0).abs() < 1e-9);
    }

    #[test]
    fn echo_needs_the_token() {
        let token = [7; TOKEN_LEN];
        let p = packet(&token, 3, Duration::from_micros(9));
        assert_eq!(parse(&p, &token), Some((3, Duration::from_micros(9))));
        assert!(!is_probe(&p, &[8; TOKEN_LEN]));
        assert!(!is_probe(&p[..99], &token));
    }
}
