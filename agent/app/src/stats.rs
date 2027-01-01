//! HST-2 and HST-3: what this PC learns about its own connection from ordinary
//! use, and the person's choices about hosting. It stays on this PC, apart from
//! the few figures a host is told.

use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

const DAY: u64 = 24 * 60 * 60;
/// How far back connected time and drops count.
const DAYS: u64 = 14;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Day {
    pub day: u64,
    pub seconds: u32,
    pub drops: u32,
}

/// HST-1: the last measurement against Cloudflare.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Baseline {
    /// Unix seconds.
    pub at: u64,
    pub upload_kbit: u32,
    pub idle_ms: u32,
    pub jitter_ms: u32,
    /// Delay while uploading: how bad bufferbloat is.
    pub loaded_ms: u32,
    /// The outside address it was made from.
    pub address: Option<Ipv4Addr>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Stats {
    pub days: Vec<Day>,
    /// When the latest drops happened, in Unix seconds.
    pub recent_drops: Vec<u64>,
    /// Set while connected and cleared on quitting, so that a crash or a
    /// pulled plug counts as a drop.
    pub connected: bool,
    pub never_host: bool,
    /// The person turned measuring off.
    pub no_tests: bool,
    /// An upload figure the person entered, which is used instead.
    pub set_upload_kbit: Option<u32>,
    pub baseline: Option<Baseline>,
    /// HST-17: upload as measured to a friend, and when.
    pub friend_upload: Option<(u64, u32)>,
    /// Connections from outside reached this PC when it last hosted.
    pub reached: bool,
}

impl Stats {
    fn today(&mut self, now: u64) -> &mut Day {
        let day = now / DAY;
        self.days.retain(|d| d.day + DAYS > day && d.day <= day);
        if self.days.last().is_none_or(|d| d.day != day) {
            self.days.push(Day {
                day,
                ..Day::default()
            });
        }
        let last = self.days.len() - 1;
        &mut self.days[last]
    }

    pub fn was_connected(&mut self, now: u64, seconds: u32) {
        let day = self.today(now);
        day.seconds = day.seconds.saturating_add(seconds);
    }

    /// A connection was lost that should not have been.
    pub fn dropped(&mut self, now: u64) {
        let day = self.today(now);
        day.drops = day.drops.saturating_add(1);
        self.recent_drops.push(now);
        let from = self.recent_drops.len().saturating_sub(8);
        self.recent_drops.drain(..from);
    }

    pub fn hours(&self) -> u32 {
        self.days.iter().map(|d| d.seconds).sum::<u32>() / 3600
    }

    pub fn drops(&self) -> u32 {
        self.days.iter().map(|d| d.drops).sum()
    }

    pub fn drops_since(&self, time: u64) -> usize {
        self.recent_drops.iter().filter(|t| **t >= time).count()
    }

    /// The person's own figure, else the newest measurement.
    pub fn upload_kbit(&self) -> Option<u32> {
        let cloudflare = self.baseline.as_ref().map(|b| (b.at, b.upload_kbit));
        self.set_upload_kbit.or_else(|| {
            [cloudflare, self.friend_upload]
                .into_iter()
                .flatten()
                .max_by_key(|(at, _)| *at)
                .map(|(_, kbit)| kbit)
        })
    }

    /// HST-1: a baseline is taken after the first run, after 30 days, and when
    /// the outside address has changed and the figure is over a day old.
    pub fn baseline_due(&self, now: u64, address: Option<Ipv4Addr>) -> bool {
        if self.no_tests {
            return false;
        }
        match &self.baseline {
            None => true,
            Some(b) => {
                now >= b.at + 30 * DAY
                    || (address.is_some() && address != b.address && now >= b.at + DAY)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hst2_only_the_last_14_days_count() {
        let mut stats = Stats::default();
        stats.was_connected(100 * DAY, 7200);
        stats.dropped(100 * DAY);
        assert_eq!((stats.hours(), stats.drops()), (2, 1));
        stats.was_connected(113 * DAY, 3600);
        assert_eq!((stats.hours(), stats.drops()), (3, 1));
        stats.was_connected(114 * DAY, 60);
        assert_eq!((stats.hours(), stats.drops()), (1, 0));
    }

    #[test]
    fn hst1_a_baseline_is_repeated_after_a_month_or_a_new_address() {
        let mut stats = Stats::default();
        let (here, there) = ("203.0.113.1".parse().ok(), "203.0.113.2".parse().ok());
        assert!(stats.baseline_due(0, here));
        stats.baseline = Some(Baseline {
            at: 1000,
            upload_kbit: 5000,
            idle_ms: 20,
            jitter_ms: 2,
            loaded_ms: 80,
            address: here,
        });
        assert!(!stats.baseline_due(1000 + DAY, here));
        assert!(!stats.baseline_due(1000 + DAY / 2, there));
        assert!(stats.baseline_due(1000 + DAY, there));
        assert!(stats.baseline_due(1000 + 30 * DAY, here));
        stats.friend_upload = Some((2000, 900));
        assert_eq!(stats.upload_kbit(), Some(900));
        stats.set_upload_kbit = Some(3000);
        assert_eq!(stats.upload_kbit(), Some(3000));
        stats.no_tests = true;
        assert!(!stats.baseline_due(1000 + 90 * DAY, here));
    }
}
