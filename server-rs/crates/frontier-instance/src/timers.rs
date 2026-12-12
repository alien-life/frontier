//! The instance's own timer queue. The actor runtime keeps ONE wake-up per instance ([`crate::Instance::next_wake`]); due timers
//! fire in (time, insertion) order, so equal deadlines are deterministic. Setting a timer that is already set moves it;
//! cancelling one that is not set is a no-op; a cancelled timer never fires.

use std::collections::{BTreeMap, BTreeSet};

use crate::types::{LinkId, Millis};

/// The core's timers (what the Python checked in `tick_interval` / `on_tick` on every link).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CoreTimer {
    /// the idle sensor_auth_update (`ah_tick_interval`) of a member: lazy, checks the member's last send when it fires
    Idle(LinkId),
    /// the member's silence deadline (`ah_member_timeout`, `_reap`): lazy, checks the last receive
    Silence(LinkId),
    /// CRASH-P2 pending leaver claims of a member (`_leaver_claim_tick`)
    LeaverClaims(LinkId),
    /// the member's transfer order (queued due, state 1 arrival limit, state 3 settle)
    Transfer(LinkId),
    /// `ah_spawn_delay` after the first real snapshot
    Spawn(LinkId),
    /// `ah_snapshot_wait`
    SnapshotWait(LinkId),
    /// R159 batched claims flushed when no other client message came
    ClaimBatch(LinkId),
    /// `ah_reservation_ttl` (the earliest reservation)
    Reservations,
}

impl CoreTimer {
    /// The member link a core timer is about (None: the instance's own).
    pub fn link(&self) -> Option<LinkId> {
        match self {
            CoreTimer::Idle(l)
            | CoreTimer::Silence(l)
            | CoreTimer::LeaverClaims(l)
            | CoreTimer::Transfer(l)
            | CoreTimer::Spawn(l)
            | CoreTimer::SnapshotWait(l)
            | CoreTimer::ClaimBatch(l) => Some(*l),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TimerId {
    Core(CoreTimer),
    /// a feature's own timer: (feature slot, the feature's key)
    Feature(usize, u64),
}

#[derive(Clone, Debug, Default)]
pub struct TimerQueue {
    seq: u64,
    by_id: BTreeMap<TimerId, (Millis, u64)>,
    queue: BTreeSet<(Millis, u64, TimerId)>,
}

impl TimerQueue {
    pub fn set(&mut self, id: TimerId, at: Millis) {
        self.cancel(id);
        self.seq += 1;
        self.by_id.insert(id, (at, self.seq));
        self.queue.insert((at, self.seq, id));
    }

    /// Set unless already set to fire earlier or at the same time.
    pub fn set_min(&mut self, id: TimerId, at: Millis) {
        if self.by_id.get(&id).is_some_and(|(t, _)| *t <= at) {
            return;
        }
        self.set(id, at);
    }

    pub fn cancel(&mut self, id: TimerId) {
        if let Some((at, seq)) = self.by_id.remove(&id) {
            self.queue.remove(&(at, seq, id));
        }
    }

    pub fn is_set(&self, id: TimerId) -> bool {
        self.by_id.contains_key(&id)
    }

    pub fn deadline(&self, id: TimerId) -> Option<Millis> {
        self.by_id.get(&id).map(|e| e.0)
    }

    pub fn next(&self) -> Option<Millis> {
        self.queue.first().map(|e| e.0)
    }

    /// The earliest timer due at `now`, removed.
    pub fn pop_due(&mut self, now: Millis) -> Option<TimerId> {
        let first = *self.queue.first()?;
        if first.0 > now {
            return None;
        }
        self.queue.remove(&first);
        self.by_id.remove(&first.2);
        Some(first.2)
    }

    /// Cancel every timer of a link (it left).
    pub fn cancel_link(&mut self, link: LinkId) {
        let ids: Vec<TimerId> = self
            .by_id
            .keys()
            .filter(|id| match id {
                TimerId::Core(
                    CoreTimer::Idle(l)
                    | CoreTimer::Silence(l)
                    | CoreTimer::LeaverClaims(l)
                    | CoreTimer::Transfer(l)
                    | CoreTimer::Spawn(l)
                    | CoreTimer::SnapshotWait(l)
                    | CoreTimer::ClaimBatch(l),
                ) => *l == link,
                _ => false,
            })
            .copied()
            .collect();
        for id in ids {
            self.cancel(id);
        }
    }

    pub fn all(&self) -> Vec<(TimerId, Millis)> {
        self.by_id.iter().map(|(id, (t, _))| (*id, *t)).collect()
    }

    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_reset_and_cancel() {
        let mut q = TimerQueue::default();
        let a = TimerId::Feature(0, 1);
        let b = TimerId::Feature(0, 2);
        q.set(a, 100);
        q.set(b, 100);
        q.set(a, 50);
        assert_eq!(q.next(), Some(50));
        assert_eq!(q.pop_due(40), None);
        assert_eq!(q.pop_due(100), Some(a));
        q.set_min(b, 200);
        assert_eq!(q.deadline(b), Some(100));
        q.cancel(b);
        assert_eq!(q.pop_due(1000), None);
        assert!(q.is_empty());
    }
}
