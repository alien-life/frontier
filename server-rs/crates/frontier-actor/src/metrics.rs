//! Per-actor counters, written by the actor's task and by senders (mailbox depth), read at any time through a snapshot
//! (the `*_stats` log lines of frontier-server). Relaxed atomics: each counter is exact, a snapshot is not a transaction.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

#[derive(Debug, Default)]
pub(crate) struct Metrics {
    handled: AtomicU64,
    timers_fired: AtomicU64,
    mailbox_high_water: AtomicU64,
    handle_ns_sum: AtomicU64,
    handle_ns_max: AtomicU64,
    full: AtomicU64,
}

impl Metrics {
    pub(crate) fn on_handled(&self, took: Duration, timer: bool) {
        let ns = u64::try_from(took.as_nanos()).unwrap_or(u64::MAX);
        self.handled.fetch_add(1, Relaxed);
        if timer {
            self.timers_fired.fetch_add(1, Relaxed);
        }
        self.handle_ns_sum.fetch_add(ns, Relaxed);
        self.handle_ns_max.fetch_max(ns, Relaxed);
    }

    pub(crate) fn on_depth(&self, depth: usize) {
        self.mailbox_high_water.fetch_max(depth as u64, Relaxed);
    }

    pub(crate) fn on_full(&self) {
        self.full.fetch_add(1, Relaxed);
    }

    pub(crate) fn snapshot(&self, depth: usize) -> MetricsSnapshot {
        MetricsSnapshot {
            handled: self.handled.load(Relaxed),
            timers_fired: self.timers_fired.load(Relaxed),
            mailbox_depth: depth,
            mailbox_high_water: self.mailbox_high_water.load(Relaxed),
            handle_time_sum: Duration::from_nanos(self.handle_ns_sum.load(Relaxed)),
            handle_time_max: Duration::from_nanos(self.handle_ns_max.load(Relaxed)),
            sends_refused_full: self.full.load(Relaxed),
        }
    }

    /// Snapshot, then start a new window for the high-water mark and the max (the sums and counts keep running).
    pub(crate) fn take_window(&self, depth: usize) -> MetricsSnapshot {
        let snap = self.snapshot(depth);
        self.mailbox_high_water.store(depth as u64, Relaxed);
        self.handle_ns_max.store(0, Relaxed);
        snap
    }
}

/// One actor's counters at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MetricsSnapshot {
    /// Messages handled, timer messages included.
    pub handled: u64,
    /// Of those, timer messages.
    pub timers_fired: u64,
    /// Messages in the mailbox now.
    pub mailbox_depth: usize,
    /// Most messages seen waiting in the mailbox (since spawn, or since the last `take_metrics_window`).
    pub mailbox_high_water: u64,
    /// Wall time inside `handle`, summed.
    pub handle_time_sum: Duration,
    /// Longest single `handle` (since spawn, or since the last `take_metrics_window`).
    pub handle_time_max: Duration,
    /// `try_send` calls refused because the mailbox was full.
    pub sends_refused_full: u64,
}
