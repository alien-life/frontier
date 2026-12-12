//! XeniaDestiny handlers/instance_fireteam_x360.py's BEACON_FT-9 private chain end and ENTER-1 launch watch (X1e, NOTES_X1 X1-33 /
//! X1-34). Sans-IO: [`private_end`] is the `_command` wrapper's decision, [`Enter1`] the watch / relaunch / Lifetime hold over an
//! [`Enter1Env`]; crate::beacon::feature wires both to the live host (HostService::command and BeaconFeature).
//!
//! BEACON_FT-9: in a shared instance with consoles outside the fireteam, the chain_end of this module's chains (and of the beacon's /
//! the raid layer's "beacon:enter:" chains, ST-8's rescue, ENTER-1's relaunch) is a Lifetime 8 on the chained link ONLY; the shared
//! beat "lifetime:chain_end" went to every member and sent the strangers to orbit (`_install_private_end`, `_outsiders`).
//!
//! ENTER-1 (research/playtest/pt_20261025/NOTES_ENTER1.md; prod 2026-10-25 01:31:32Z, a console that never took its launch): a watched
//! chain_end arms (a) a Lifetime hold from the Lifetime 8's time for `lifetime_hold_s` (no time-of-day row, snapshots carry state 8)
//! and (b) a check `relaunch_after_s` later: still in its activity -> one more `chain <row>` (serial "enter1:retry:<row>:<seq>", the
//! record's chain mark reset), at most `relaunch_tries`; while the console's own bubble transfer runs it waits (2 s steps, at most
//! `relaunch_settle_s`); then `launch_lost` (`_watch_launch`, `_launch_check`, `relaunch`, `_install_lifetime_hold`, `_test_drop`).

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value as J};

/// CHAIN_PREFIXES: the serials whose chain_end may be private (chain_end's "parent")
pub const CHAIN_PREFIXES: [&str; 4] = [
    "pt5d:enter:",
    "beacon:enter:",
    "st8:rescue:",
    "enter1:retry:",
];
pub const RETRY_PREFIX: &str = "enter1:retry:";
pub const RESCUE_PREFIX: &str = "st8:rescue:";
/// WATCH_PREFIXES: the entry chains whose launch is watched (not ST-8's rescue)
pub const WATCH_PREFIXES: [&str; 3] = ["pt5d:enter:", "beacon:enter:", RETRY_PREFIX];

pub fn private_parent(parent: &str) -> bool {
    CHAIN_PREFIXES.iter().any(|p| parent.starts_with(p))
}

pub fn watched_parent(parent: &str) -> bool {
    WATCH_PREFIXES.iter().any(|p| parent.starts_with(p))
}

/// The ENTER-1 / BEACON_FT-9 settings of xdr_fireteam_instance (DEFAULTS).
#[derive(Clone, Debug, PartialEq)]
pub struct Enter1Cfg {
    pub private_chain_end: bool,
    pub chain_s: f64,
    pub relaunch_after_s: f64,
    pub relaunch_tries: i64,
    pub relaunch_settle_s: f64,
    pub lifetime_hold_s: f64,
    pub test_drop_lifetime8: i64,
}

impl Default for Enter1Cfg {
    fn default() -> Enter1Cfg {
        Enter1Cfg::from_raw(&Map::new())
    }
}

impl Enter1Cfg {
    pub fn from_raw(raw: &Map<String, J>) -> Enter1Cfg {
        // the Python's `float(cfg.get(k) or 0)`: null / 0 / absent-after-merge all read 0; absent = the default
        let f = |k: &str, d: f64| match raw.get(k) {
            None => d,
            Some(v) => v.as_f64().unwrap_or(0.0),
        };
        Enter1Cfg {
            private_chain_end: match raw.get("private_chain_end") {
                None => true,
                Some(v) => v.as_bool().unwrap_or(!v.is_null()),
            },
            chain_s: f("chain_s", 3.0),
            relaunch_after_s: f("relaunch_after_s", 8.0),
            relaunch_tries: f("relaunch_tries", 1.0) as i64,
            relaunch_settle_s: f("relaunch_settle_s", 30.0),
            lifetime_hold_s: f("lifetime_hold_s", 40.0),
            test_drop_lifetime8: f("test_drop_lifetime8", 0.0) as i64,
        }
    }
}

/// `_command`'s BEACON_FT-9 decision for a chain_end: `outsiders` = `_outsiders(self)` (the accounts of the live members of the link's
/// instance outside its fireteam, None for a member without one); `in_instance` = the link has an instance.
/// -> Some(the mark's outsiders) when the Lifetime 8 goes to this link only, None for the shared beat.
pub fn private_end(
    cfg: &Enter1Cfg,
    parent: &str,
    own_account: Option<i64>,
    in_instance: bool,
    outsiders: Vec<Option<i64>>,
) -> Option<Vec<Option<i64>>> {
    if !cfg.private_chain_end || !private_parent(parent) {
        return None;
    }
    let mut out = outsiders;
    if out.is_empty()
        && (parent.starts_with(RESCUE_PREFIX) || (parent.starts_with(RETRY_PREFIX) && in_instance))
    {
        out = vec![own_account]; // ST-8 / ENTER-1: a rescue's / relaunch's Lifetime 8 is this link's own
    }
    (!out.is_empty()).then_some(out)
}

/// `_row_from_serial`: "<prefix><row>:<seq>" -> row
pub fn row_from_serial(serial: &str) -> Option<i64> {
    let mut it = serial.rsplitn(3, ':');
    let _seq = it.next()?;
    it.next()?.parse().ok()
}

/// What [`Enter1::chain_end`] decided.
#[derive(Clone, Debug, PartialEq)]
pub enum EndRoute {
    /// `_test_drop`: not run (live tests only)
    Dropped,
    /// the Lifetime 8 on this link only, `delay` s from now
    Private {
        delay: f64,
        outsiders: Vec<Option<i64>>,
    },
    /// the shared beat (every member)
    Shared,
}

/// One link's watch (`xdr_enter_watch`).
#[derive(Clone, Debug, PartialEq)]
pub struct Watch {
    pub row: Option<i64>,
    pub parent: String,
    /// wall time of the Lifetime 8 (chain_end + its delay)
    pub t: f64,
    pub tries: i64,
    pub n: i64,
    pub waited: bool,
    /// identity of this watch (the Python compared the dict object)
    pub id: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum E1Job {
    /// `_launch_check(link, w)`
    Check { link: u64, id: u64 },
}

pub trait Enter1Env {
    /// time.monotonic() (the hold)
    fn mono(&self) -> f64;
    /// time.time() (the watch)
    fn wall(&self) -> f64;
    fn later(&mut self, delay_s: f64, job: E1Job);
    /// `launch_taken(link)`
    fn launch_taken(&self, link: u64) -> bool;
    /// `_client_transfer_busy(link)`
    fn transfer_busy(&self, link: u64) -> bool;
    /// (`_cid`, `_aid`)
    fn ids(&self, link: u64) -> (Option<i64>, Option<i64>);
    /// `_reset_chained(link)` -> the row it was chained to
    fn reset_chained(&mut self, link: u64) -> Option<J>;
    /// STATE["seq"] += 1 (shared with the fleet's serials)
    fn next_seq(&mut self) -> u64;
    /// `_queue({"cmd": "chain", "args": [row, chain_s], "player": cid, "serial", "from_beat"})`
    fn chain(&mut self, character: i64, row: i64, chain_s: f64, serial: &str, from_beat: &str);
    /// BEACON_FT-14 CHAINED[aid]
    fn chained(&mut self, account: i64);
    /// `_log(what, **fields)` (fireteam_instance)
    fn log(&mut self, what: &str, fields: J);
}

/// What `_launch_check` decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Stale,
    Taken,
    Waiting,
    Relaunched,
    GaveUp,
    Failed,
}

impl Check {
    pub fn as_str(self) -> &'static str {
        match self {
            Check::Stale => "stale",
            Check::Taken => "taken",
            Check::Waiting => "waiting",
            Check::Relaunched => "relaunched",
            Check::GaveUp => "gave_up",
            Check::Failed => "failed",
        }
    }
}

fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// The Python's "%g" of a float (chain_s 3.0 -> "3", 2.5 -> "2.5").
pub fn fmt_g(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// ENTER-1's state: the watches, the holds (`xdr_lifetime8_hold`), `xdr_tod_held`, the test drops.
#[derive(Debug, Default)]
pub struct Enter1 {
    pub cfg: Enter1Cfg,
    watches: HashMap<u64, Watch>,
    holds: HashMap<u64, (f64, f64)>,
    tod_held: HashSet<u64>,
    test_dropped: i64,
    next_id: u64,
}

impl Enter1 {
    pub fn new(cfg: Enter1Cfg) -> Enter1 {
        Enter1 {
            cfg,
            ..Enter1::default()
        }
    }

    pub fn watch_of(&self, link: u64) -> Option<&Watch> {
        self.watches.get(&link)
    }

    /// `_hold_until(link)`: the end of the link's hold while it is on
    pub fn hold_until(&self, link: u64, mono: f64) -> Option<f64> {
        let (a, b) = *self.holds.get(&link)?;
        (a <= mono && mono < b).then_some(b)
    }

    /// The hold window (start, end) in monotonic seconds, for the instance core's time-of-day guard.
    pub fn hold_window(&self, link: u64) -> Option<(f64, f64)> {
        self.holds.get(&link).copied()
    }

    /// `_end_hold`
    pub fn end_hold(&mut self, link: u64) {
        self.holds.remove(&link);
        self.tod_held.remove(&link);
    }

    /// The link left its instance for good (its actor stopped): nothing more to watch on this instance.
    pub fn forget(&mut self, link: u64) {
        self.end_hold(link);
    }

    /// `_test_drop(command)` -> true when this chain_end is not run (live tests only)
    pub fn test_drop(&mut self, env: &mut dyn Enter1Env, serial: &str, parent: &str) -> bool {
        let n = self.cfg.test_drop_lifetime8;
        let done = self.test_dropped;
        if done >= n || parent.starts_with(RETRY_PREFIX) {
            return false;
        }
        self.test_dropped = done + 1;
        env.log(
            "test_drop",
            json!({"serial": serial, "parent": parent, "left": n - done - 1,
                   "hint": "ENTER-1 live test: this Lifetime 8 is not sent (a lost launch)"}),
        );
        true
    }

    /// `_install_private_end`'s `_command` + `_run_beat` for a chain_end of `link` (BEACON_FT-9 and ENTER-1's watch): the watch is armed
    /// for a watched parent (the live-test drop may then swallow it), then the Lifetime 8 is private (logged queued) or the shared beat.
    #[allow(clippy::too_many_arguments)]
    pub fn chain_end(
        &mut self,
        env: &mut dyn Enter1Env,
        link: u64,
        seconds: Option<&str>,
        activity: Option<i64>,
        parent: &str,
        in_instance: bool,
        outsiders: Vec<Option<i64>>,
    ) -> EndRoute {
        let (cid, aid) = env.ids(link);
        let mark = private_end(&self.cfg, parent, aid, in_instance, outsiders);
        if watched_parent(parent) {
            self.watch(env, link, seconds, parent, activity);
            if self.test_drop(env, &format!("{parent}/end"), parent) {
                return EndRoute::Dropped;
            }
        }
        let Some(out) = mark else {
            return EndRoute::Shared;
        };
        let delay = seconds
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(2.0);
        env.log(
            "private_end",
            json!({"queued": true, "delay": delay, "parent": parent, "outsiders": out, "character_id": cid,
                   "hint": "BEACON_FT-9: the chain's Lifetime 8 on this link only; the strangers of the shared instance stay"}),
        );
        EndRoute::Private {
            delay,
            outsiders: out,
        }
    }

    /// `_private_send`'s fire: `present` = the link is still in its instance (then the caller sends the Lifetime 8 row).
    pub fn private_fired(
        &mut self,
        env: &mut dyn Enter1Env,
        link: u64,
        present: bool,
        parent: &str,
        outsiders: &[Option<i64>],
    ) {
        let (cid, aid) = env.ids(link);
        if !present {
            env.log(
                "private_end",
                json!({"sent": false, "why": "the link left first", "character_id": cid}),
            );
            return;
        }
        env.log(
            "private_end",
            json!({"sent": true, "character_id": cid, "account_id": aid, "why": {"parent": parent, "outsiders": outsiders}, "rows": 1}),
        );
    }

    /// `_watch_launch(link, command)`: `args` = the chain_end's args ([seconds, ...]), `activity` = its "activity"
    pub fn watch(
        &mut self,
        env: &mut dyn Enter1Env,
        link: u64,
        seconds: Option<&str>,
        parent: &str,
        activity: Option<i64>,
    ) {
        let delay = match seconds {
            None => 2.0,
            Some(s) => s.trim().parse::<f64>().unwrap_or(2.0),
        };
        let hold = self.cfg.lifetime_hold_s;
        if hold > 0.0 {
            let start = env.mono() + delay;
            self.holds.insert(link, (start, start + hold));
            self.tod_held.remove(&link);
        }
        let after = self.cfg.relaunch_after_s;
        if after <= 0.0 {
            return;
        }
        let row = activity.or_else(|| row_from_serial(parent));
        let old = self.watches.get(&link);
        let tries = old.filter(|o| o.row == row).map_or(0, |o| o.tries);
        let n = old.map_or(1, |o| o.n + 1);
        self.next_id += 1;
        let w = Watch {
            row,
            parent: parent.to_string(),
            t: env.wall() + delay,
            tries,
            n,
            waited: false,
            id: self.next_id,
        };
        let id = w.id;
        self.watches.insert(link, w);
        env.later(delay + after, E1Job::Check { link, id });
    }

    pub fn run(&mut self, env: &mut dyn Enter1Env, job: E1Job) -> Check {
        match job {
            E1Job::Check { link, id } => self.check(env, link, Some(id)),
        }
    }

    /// `_launch_check(link, w)`
    pub fn check(&mut self, env: &mut dyn Enter1Env, link: u64, id: Option<u64>) -> Check {
        let Some(w) = self.watches.get(&link).cloned() else {
            return Check::Stale;
        };
        if id.is_some_and(|i| i != w.id) {
            return Check::Stale; // a newer chain_end re-armed the watch (its own timer looks)
        }
        let (cid, aid) = env.ids(link);
        if env.launch_taken(link) {
            self.watches.remove(&link);
            self.end_hold(link);
            if w.tries > 0 {
                env.log(
                    "relaunch_ok",
                    json!({"character_id": cid, "account_id": aid, "row": w.row, "tries": w.tries,
                           "after_s": r2(env.wall() - w.t)}),
                );
            }
            return Check::Taken;
        }
        let settle = self.cfg.relaunch_settle_s;
        if env.transfer_busy(link) && env.wall() - w.t < self.cfg.relaunch_after_s + settle {
            if !w.waited {
                if let Some(x) = self.watches.get_mut(&link) {
                    x.waited = true;
                }
                env.log(
                    "relaunch_wait",
                    json!({"character_id": cid, "account_id": aid, "row": w.row,
                           "hint": "ENTER-1: the console's own bubble transfer is under way: the relaunch waits for it (at most relaunch_settle_s)"}),
                );
            }
            env.later(2.0, E1Job::Check { link, id: w.id });
            return Check::Waiting;
        }
        if w.tries >= self.cfg.relaunch_tries || w.row.is_none() {
            self.watches.remove(&link);
            self.end_hold(link);
            let was = env.reset_chained(link); // RAID-CH1: the console stays in this activity: its record must take the next chain
            env.log(
                "launch_lost",
                json!({"character_id": cid, "account_id": aid, "row": w.row, "parent": w.parent, "tries": w.tries,
                       "after_s": r2(env.wall() - w.t), "record_was_chained": was,
                       "hint": "ENTER-1: the console stayed in its activity after the Lifetime 8; nothing more is sent (the beacon's next hold enters again)"}),
            );
            return Check::GaveUp;
        }
        if let Some(x) = self.watches.get_mut(&link) {
            x.tries += 1;
        }
        self.end_hold(link);
        let why = format!(
            "no leave {:.1} s after the Lifetime 8 ({})",
            env.wall() - w.t,
            w.parent
        );
        if self.relaunch(env, link, w.row, &why) {
            Check::Relaunched
        } else {
            Check::Failed
        }
    }

    /// `relaunch(link, row, why)`: one more `chain <row>` for the link's character (its record's chain mark reset first)
    pub fn relaunch(
        &mut self,
        env: &mut dyn Enter1Env,
        link: u64,
        row: Option<i64>,
        why: &str,
    ) -> bool {
        let (cid, aid) = env.ids(link);
        let (Some(cid), Some(row)) = (cid, row) else {
            env.log(
                "relaunch",
                json!({"sent": false, "why": "no character / row", "account_id": aid, "row": row}),
            );
            return false;
        };
        let was = env.reset_chained(link);
        let serial = format!("{RETRY_PREFIX}{row}:{}", env.next_seq());
        if let Some(a) = aid {
            env.chained(a);
        }
        env.chain(cid, row, self.cfg.chain_s, &serial, "enter1_relaunch");
        env.log(
            "relaunch",
            json!({"sent": true, "character_id": cid, "account_id": aid, "row": row, "serial": serial, "record_was_chained": was,
                   "why": why,
                   "hint": "ENTER-1: the console did not take its launch; the chain once more (record reset, Lifetime 8 on this link only)"}),
        );
        true
    }

    /// `_time_of_day_change` under the hold: true = no time-of-day row for this link now (logs tod_held once per hold)
    pub fn tod_suppressed(&mut self, env: &mut dyn Enter1Env, link: u64) -> bool {
        if self.hold_until(link, env.mono()).is_none() {
            return false;
        }
        if self.tod_held.insert(link) {
            let (cid, aid) = env.ids(link);
            env.log(
                "tod_held",
                json!({"character_id": cid, "account_id": aid,
                       "hint": "ENTER-1: no time-of-day Lifetime row (state 3) after this link's Lifetime 8 until it leaves (or the watch ends)"}),
            );
        }
        true
    }

    /// `_snapshot` under the hold: true = this snapshot's Lifetime carries state 8 (logs snapshot_held)
    pub fn snapshot_held(
        &mut self,
        env: &mut dyn Enter1Env,
        link: u64,
        bubble: Option<i64>,
    ) -> bool {
        if self.hold_until(link, env.mono()).is_none() {
            return false;
        }
        let (cid, _) = env.ids(link);
        env.log(
            "snapshot_held",
            json!({"character_id": cid, "bubble": bubble,
                   "hint": "ENTER-1: this link's snapshot carries Lifetime state 8 (its launch is under way)"}),
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_and_serials() {
        let c = Enter1Cfg::default();
        assert_eq!(row_from_serial("pt5d:enter:346:9"), Some(346));
        assert_eq!(row_from_serial("beacon:enter:raid:186:4"), Some(186));
        assert_eq!(row_from_serial("x"), None);
        assert_eq!(
            private_end(&c, "pt5d:enter:145:9", Some(1), true, vec![Some(3)]),
            Some(vec![Some(3)])
        );
        assert_eq!(
            private_end(&c, "pt5d:enter:145:9", Some(1), true, vec![]),
            None
        );
        assert_eq!(
            private_end(&c, "mm_regroup:0:1", Some(1), true, vec![Some(3)]),
            None
        );
        assert_eq!(
            private_end(&c, "enter1:retry:145:3", Some(1), true, vec![]),
            Some(vec![Some(1)])
        );
        assert_eq!(
            private_end(&c, "enter1:retry:145:3", Some(1), false, vec![]),
            None
        );
        assert_eq!(
            private_end(&c, "st8:rescue:40:2", Some(1), false, vec![]),
            Some(vec![Some(1)])
        );
        let off = Enter1Cfg::from_raw(json!({"private_chain_end": false}).as_object().unwrap());
        assert_eq!(
            private_end(&off, "pt5d:enter:145:9", Some(1), true, vec![Some(3)]),
            None
        );
        assert_eq!(fmt_g(3.0), "3");
        assert_eq!(fmt_g(2.5), "2.5");
    }
}
