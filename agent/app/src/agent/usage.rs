//! HST-1 and HST-2: keeping count of how long this PC is connected and how
//! often that breaks, and taking the baseline when one is due.

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use tokio::task::JoinHandle;

use super::{now, Agent, Session};
use crate::forward;
use crate::speed::{self, Measured};
use crate::stats::Baseline;
use crate::store::Store;

/// How often the count is written down.
const SAVE_EVERY: u32 = 60;
/// A test that failed is not tried again for this long.
const AGAIN: Duration = Duration::from_secs(6 * 60 * 60);
/// Time for the app to settle before a test.
const SETTLE: Duration = Duration::from_secs(20);

pub(super) struct Usage {
    connected: bool,
    seconds: u32,
    started: Instant,
    address: Option<Ipv4Addr>,
    test: Option<JoinHandle<anyhow::Result<Measured>>>,
    failed: Option<Instant>,
    checked: Option<Instant>,
}

impl Usage {
    pub(super) fn start(store: &Store) -> anyhow::Result<Self> {
        let mut stats = store.stats();
        // Last time ended without a goodbye: a crash or a pulled plug.
        if stats.connected {
            stats.connected = false;
            stats.dropped(now().as_secs());
            store.save_stats(&stats)?;
        }
        Ok(Self {
            connected: false,
            seconds: 0,
            started: Instant::now(),
            address: None,
            test: None,
            failed: None,
            checked: None,
        })
    }

    pub(super) fn seen_from(&mut self, address: Ipv4Addr) {
        self.address = Some(address);
    }

    pub(super) fn stop(&mut self, store: &Store) -> anyhow::Result<()> {
        if let Some(test) = self.test.take() {
            test.abort();
        }
        let mut stats = store.stats();
        stats.was_connected(now().as_secs(), std::mem::take(&mut self.seconds));
        stats.connected = false;
        store.save_stats(&stats)
    }
}

impl Agent {
    /// Once a second.
    pub(super) fn measure(&mut self) -> anyhow::Result<()> {
        let connected = self
            .session
            .iter()
            .chain(&self.behind)
            .any(Session::connected);
        let changed = std::mem::replace(&mut self.usage.connected, connected) != connected;
        self.usage.seconds += u32::from(connected);
        if changed || self.usage.seconds >= SAVE_EVERY {
            let mut stats = self.store.stats();
            stats.was_connected(now().as_secs(), std::mem::take(&mut self.usage.seconds));
            stats.connected = connected;
            self.store.save_stats(&stats)?;
        }
        self.baseline()
    }

    fn baseline(&mut self) -> anyhow::Result<()> {
        if let Some(test) = &self.usage.test {
            if !test.is_finished() {
                // Never while people are talking.
                if !forward::quiet_for(2) {
                    test.abort();
                    self.usage.test = None;
                }
                return Ok(());
            }
        }
        if let Some(test) = self.usage.test.take() {
            // Finished, so this does not wait.
            match futures_util::FutureExt::now_or_never(test) {
                Some(Ok(Ok(m))) => {
                    let mut stats = self.store.stats();
                    stats.baseline = Some(Baseline {
                        at: now().as_secs(),
                        upload_kbit: m.upload_kbit,
                        idle_ms: m.idle_ms,
                        jitter_ms: m.jitter_ms,
                        loaded_ms: m.loaded_ms,
                        address: self.usage.address,
                    });
                    self.store.save_stats(&stats)?;
                    self.emit_hosting();
                }
                _ => self.usage.failed = Some(Instant::now()),
            }
            return Ok(());
        }
        let Some(service) = self.options.speed_test.clone() else {
            return Ok(());
        };
        let wait = self.options.local_only
            || self.usage.started.elapsed() < SETTLE
            || self.usage.failed.is_some_and(|t| t.elapsed() < AGAIN)
            || self
                .usage
                .checked
                .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
            || !forward::quiet_for(30);
        if wait {
            return Ok(());
        }
        self.usage.checked = Some(Instant::now());
        if self
            .store
            .stats()
            .baseline_due(now().as_secs(), self.usage.address)
        {
            self.usage.test = Some(tokio::spawn(async move { speed::measure(&service).await }));
        }
        Ok(())
    }
}
