//! The per-actor timer queue: a heap of (deadline, serial) plus the pending messages by serial. Cancel removes the
//! message, so a cancelled timer never fires; its heap entry is skipped when it comes up. Equal deadlines fire in the
//! order they were scheduled.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use tokio::time::Instant;

/// Names one scheduled timer of one actor (for `Ctx::cancel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TimerKey(u64);

pub(crate) struct Timers<M> {
    heap: BinaryHeap<Reverse<(Instant, u64)>>,
    pending: HashMap<u64, M>,
    next: u64,
}

impl<M> Timers<M> {
    pub(crate) fn new() -> Self {
        Timers {
            heap: BinaryHeap::new(),
            pending: HashMap::new(),
            next: 0,
        }
    }

    pub(crate) fn insert(&mut self, at: Instant, msg: M) -> TimerKey {
        let id = self.next;
        self.next += 1;
        self.heap.push(Reverse((at, id)));
        self.pending.insert(id, msg);
        TimerKey(id)
    }

    pub(crate) fn cancel(&mut self, key: TimerKey) -> bool {
        self.pending.remove(&key.0).is_some()
    }

    pub(crate) fn len(&self) -> usize {
        self.pending.len()
    }

    /// The earliest live deadline (cancelled entries at the top are dropped on the way).
    pub(crate) fn next_deadline(&mut self) -> Option<Instant> {
        while let Some(Reverse((at, id))) = self.heap.peek().copied() {
            if self.pending.contains_key(&id) {
                return Some(at);
            }
            self.heap.pop();
        }
        None
    }

    /// The next timer whose deadline is at or before `now`.
    pub(crate) fn pop_due(&mut self, now: Instant) -> Option<M> {
        loop {
            let at = self.next_deadline()?;
            if at > now {
                return None;
            }
            let Reverse((_, id)) = self.heap.pop()?;
            if let Some(msg) = self.pending.remove(&id) {
                return Some(msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn due_order_and_cancel() {
        let t0 = Instant::now();
        let mut t = Timers::new();
        t.insert(t0 + Duration::from_millis(30), "c");
        let b = t.insert(t0 + Duration::from_millis(20), "b");
        t.insert(t0 + Duration::from_millis(10), "a1");
        t.insert(t0 + Duration::from_millis(10), "a2");
        assert!(t.cancel(b));
        assert!(!t.cancel(b));
        assert_eq!(t.pop_due(t0 + Duration::from_millis(5)), None);
        let fired: Vec<_> =
            std::iter::from_fn(|| t.pop_due(t0 + Duration::from_millis(100))).collect();
        assert_eq!(fired, ["a1", "a2", "c"]);
        assert_eq!(t.len(), 0);
        assert_eq!(t.next_deadline(), None);
    }
}

/// One re-armable wake-up timer (the InstanceActor's contract with frontier-instance: exactly ONE runtime timer at
/// `instance.next_wake()`, re-armed after every `handle`; ORCH 2026-10-28 01:03Z, NOTES_W5 W5-1..W5-4). `rearm` cancels the
/// previous timer unless the deadline is unchanged, and schedules the new one (None = nothing to wake for).
#[derive(Debug, Default)]
pub struct WakeSlot {
    armed: Option<(TimerKey, Instant)>,
}

impl WakeSlot {
    pub fn new() -> Self {
        Self::default()
    }

    /// The deadline armed now.
    pub fn deadline(&self) -> Option<Instant> {
        self.armed.map(|(_, at)| at)
    }

    /// Call after every `handle` with the wanted deadline. `msg` builds the wake message only when a timer is set.
    pub fn rearm<A: crate::Actor>(
        &mut self,
        ctx: &mut crate::Ctx<A>,
        at: Option<Instant>,
        msg: impl FnOnce() -> A::Msg,
    ) {
        if self.armed.map(|(_, cur)| cur) == at {
            return;
        }
        if let Some((key, _)) = self.armed.take() {
            ctx.cancel(key);
        }
        if let Some(at) = at {
            self.armed = Some((ctx.schedule_at(at, msg()), at));
        }
    }

    /// The armed timer fired (call when its message arrives, before `rearm`).
    pub fn fired(&mut self) {
        self.armed = None;
    }
}
