//! A typed publish / subscribe bus (ARCHITECTURE.md section 3: WorldEvent -> titles, bounties, ops stats, peer watch).
//! `publish` never waits: each subscriber gets a `try_send`; a full subscriber loses that event and its drop counter
//! goes up; a subscriber whose actor ended is removed.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use crate::addr::{Recipient, SendError};

type Filter<E> = Box<dyn Fn(&E) -> bool + Send + Sync>;

struct Sub<E> {
    id: u64,
    recipient: Recipient<E>,
    filter: Option<Filter<E>>,
    counters: Arc<Counters>,
}

#[derive(Default)]
struct Counters {
    delivered: AtomicU64,
    dropped: AtomicU64,
}

/// A subscription's counters (keep it to read them; dropping it does not unsubscribe).
#[derive(Clone)]
pub struct Subscription {
    pub id: u64,
    counters: Arc<Counters>,
}

impl Subscription {
    pub fn delivered(&self) -> u64 {
        self.counters.delivered.load(Relaxed)
    }
    pub fn dropped(&self) -> u64 {
        self.counters.dropped.load(Relaxed)
    }
}

/// What one `publish` did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PublishReport {
    pub delivered: usize,
    /// Subscribers whose mailbox was full (the event is lost for them).
    pub dropped: usize,
    /// Subscribers found ended and removed.
    pub removed: usize,
}

/// One subscriber's counters, for a stats line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriberStats {
    pub id: u64,
    pub name: String,
    pub delivered: u64,
    pub dropped: u64,
}

pub struct EventBus<E> {
    subs: Arc<Mutex<Vec<Sub<E>>>>,
    next: Arc<AtomicU64>,
}

impl<E> Clone for EventBus<E> {
    fn clone(&self) -> Self {
        EventBus {
            subs: self.subs.clone(),
            next: self.next.clone(),
        }
    }
}

impl<E> Default for EventBus<E> {
    fn default() -> Self {
        EventBus {
            subs: Arc::new(Mutex::new(Vec::new())),
            next: Arc::new(AtomicU64::new(1)),
        }
    }
}

impl<E> fmt::Debug for EventBus<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.subs.lock().map(|s| s.len()).unwrap_or(0);
        write!(f, "EventBus({n} subscribers)")
    }
}

impl<E: Clone + Send + 'static> EventBus<E> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every event goes to `recipient`.
    pub fn subscribe(&self, recipient: Recipient<E>) -> Subscription {
        self.add(recipient, None)
    }

    /// Only events for which `filter` is true go to `recipient` (the filter runs on the publisher's thread: keep it cheap).
    pub fn subscribe_filtered<F>(&self, recipient: Recipient<E>, filter: F) -> Subscription
    where
        F: Fn(&E) -> bool + Send + Sync + 'static,
    {
        self.add(recipient, Some(Box::new(filter)))
    }

    fn add(&self, recipient: Recipient<E>, filter: Option<Filter<E>>) -> Subscription {
        let id = self.next.fetch_add(1, Relaxed);
        let counters = Arc::new(Counters::default());
        if let Ok(mut subs) = self.subs.lock() {
            subs.push(Sub {
                id,
                recipient,
                filter,
                counters: counters.clone(),
            });
        }
        Subscription { id, counters }
    }

    pub fn unsubscribe(&self, id: u64) -> bool {
        match self.subs.lock() {
            Ok(mut subs) => {
                let before = subs.len();
                subs.retain(|s| s.id != id);
                subs.len() != before
            }
            Err(_) => false,
        }
    }

    /// Hands `event` to every matching subscriber without waiting.
    pub fn publish(&self, event: E) -> PublishReport {
        let mut report = PublishReport::default();
        let Ok(mut subs) = self.subs.lock() else {
            return report;
        };
        subs.retain(|sub| {
            if sub.filter.as_ref().is_some_and(|f| !f(&event)) {
                return true;
            }
            match sub.recipient.try_send(event.clone()) {
                Ok(()) => {
                    sub.counters.delivered.fetch_add(1, Relaxed);
                    report.delivered += 1;
                    true
                }
                Err(SendError::Full(_)) => {
                    sub.counters.dropped.fetch_add(1, Relaxed);
                    report.dropped += 1;
                    true
                }
                Err(SendError::Closed(_)) => {
                    report.removed += 1;
                    false
                }
            }
        });
        report
    }

    pub fn subscribers(&self) -> usize {
        self.subs.lock().map(|s| s.len()).unwrap_or(0)
    }

    pub fn stats(&self) -> Vec<SubscriberStats> {
        let Ok(subs) = self.subs.lock() else {
            return Vec::new();
        };
        subs.iter()
            .map(|s| SubscriberStats {
                id: s.id,
                name: s.recipient.name().to_string(),
                delivered: s.counters.delivered.load(Relaxed),
                dropped: s.counters.dropped.load(Relaxed),
            })
            .collect()
    }
}
