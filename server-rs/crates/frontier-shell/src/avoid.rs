//! The matchmaking avoid table (X1, wave 3): XeniaDestiny's `xdr_join_watchdog_avoid` module shared by join_watchdog_x360 (FR23-J: a
//! booted joiner skips that instance's players), drop_rejoin_x360 (ST-8 C: a dropped console skips its old host's older sessions,
//! `before_by_owner`; CB1 r33_avoid) and read by lobby_x360 `_others_for`. Keyed by the searcher's upper-case XUID. Process-wide,
//! tiny critical sections; never blocks.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub use frontier_connect::lobby::directory::Avoid;

#[derive(Clone, Default)]
pub struct AvoidTable {
    inner: Arc<Mutex<HashMap<String, (Avoid, String)>>>,
}

impl AvoidTable {
    fn with<R>(&self, f: impl FnOnce(&mut HashMap<String, (Avoid, String)>) -> R) -> R {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        f(&mut g)
    }

    /// join_watchdog `fire`: the searcher's entry replaced: skip every session of `owners` until `until` (unix s).
    pub fn set(&self, searcher: &str, owners: HashSet<String>, until: f64, why: &str) {
        let owners = owners.into_iter().map(|o| o.to_uppercase()).collect();
        self.with(|m| {
            m.insert(
                searcher.to_uppercase(),
                (
                    Avoid {
                        owners,
                        before_by_owner: HashMap::new(),
                        until,
                    },
                    why.to_string(),
                ),
            );
        })
    }

    /// drop_rejoin `mark`: merged into a live entry: skip `host`'s sessions created before `before`, for avoid_s from `now`.
    /// -> the entry after the merge.
    pub fn mark(
        &self,
        searcher: &str,
        host: &str,
        before: f64,
        avoid_s: f64,
        now: f64,
        why: &str,
    ) -> Avoid {
        let host = host.to_uppercase();
        self.with(|m| {
            let slot = m
                .entry(searcher.to_uppercase())
                .or_insert_with(|| (Avoid::default(), why.to_string()));
            if now >= slot.0.until {
                *slot = (Avoid::default(), why.to_string());
            }
            let e = &mut slot.0;
            e.owners.insert(host.clone());
            let b = e.before_by_owner.entry(host).or_insert(before);
            *b = b.max(before);
            e.until = e.until.max(now + avoid_s);
            e.clone()
        })
    }

    /// The searcher's entry while it lasts (an expired one is dropped: join_watchdog `avoided_owners`).
    pub fn get(&self, searcher: &str, now: f64) -> Option<Avoid> {
        self.with(|m| {
            let key = searcher.to_uppercase();
            let live = m.get(&key).map(|(e, _)| now < e.until)?;
            if !live {
                m.remove(&key);
                return None;
            }
            m.get(&key).map(|(e, _)| e.clone())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_mark_expire() {
        let t = AvoidTable::default();
        t.set("0009f1", ["ab".to_string()].into(), 100.0, "join watchdog");
        assert!(t.get("0009F1", 50.0).unwrap().owners.contains("AB"));
        assert!(t.get("0009F1", 100.0).is_none());
        let e = t.mark("X", "h", 10.0, 60.0, 0.0, "drop_rejoin");
        assert_eq!((e.until, e.before_by_owner["H"]), (60.0, 10.0));
        let e = t.mark("X", "h", 5.0, 60.0, 30.0, "drop_rejoin");
        assert_eq!((e.until, e.before_by_owner["H"]), (90.0, 10.0));
    }
}
