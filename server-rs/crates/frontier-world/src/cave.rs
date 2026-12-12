//! The loot cave's per-character cap on the WorldServer (XeniaDestiny/server/handlers/fr7_cave_x360.py `window`, `capped_tables`,
//! `grant_table`, `count_drops`, through cosmo_roam_x360's `_loot_grant` wrapper; X6b, NOTES_X6B X6B-6).
//!
//! On when `xdr_cosmo` (with `xdr_cosmo_extra` laid over it) lists the feature "cave" and `xdr_cosmo_cave` is an object. A roll of a
//! capped table (the cave's `table`, and CAVE-E1's event `kill_table` while xdr_cosmo_cave_event is enabled) for a character that already
//! had `cap` drops in this window rolls the cold table instead (`cold`, else "squad_kill", the first the loot config has); the capped
//! table's drops count against the cap. The window number: (now - t0 + phase_s) // period_s, t0 = 0 with anchor "wall" (staging), else
//! the process start. PF8's stream mode (xdr_cosmo_cave_stream enabled) uses the stream's table / cold / cap and its period as the window.
//! The counters live in the process (the Python's STATE["used"]); entries older than two windows are dropped.
//! Y10 (AUDIT_A1 #1): the kill-table half (`install`'s loot.Config.squad_table wrapper): a squad kill of a CAVE-E1 wave squad while
//! its event runs rolls the event's `kill_table` (the instance's "squad_table" / "squad_table_drop" world events, consumed by the
//! WorldServer's route_event -> [`Cave::event_keys`] / [`Cave::event_drop`]); a kill of one of the cave's squads (the stream's
//! squads, else xdr_cosmo_cave.squads) while the window is open (the stream: always) rolls the cave's `table`. Without it no kill
//! ever rolled a capped table, so the cap, the cold table and the stream's took_part (cave_window, on with the stream on staging)
//! never fired. Through [`Cave::squad_table`], which crate::loot::LootConfig::due_with consults before the loot file's own.

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;

use serde_json::{Map, Value as Json};

#[derive(Clone, Debug, PartialEq)]
pub struct CaveCfg {
    pub period_s: f64,
    pub phase_s: f64,
    pub wall: bool,
    pub cap: i64,
    pub cold: Option<String>,
    pub tables: BTreeSet<String>,
    /// PF8's stream mode: (scenario, bubble) for the per-character cave_window
    pub stream: Option<(String, i64)>,
    /// the cave's kill table (`c["table"]`: the stream's table, else xdr_cosmo_cave.table) and its squads (`STATE["squads"]`)
    pub table: Option<String>,
    pub squads: BTreeSet<(i64, i64, i64)>,
    /// the window's length (the stream: the whole period, always open)
    pub window_s: f64,
}

impl CaveCfg {
    pub fn from_settings(s: &Map<String, Json>) -> Option<CaveCfg> {
        let mut cosmo = s.get("xdr_cosmo")?.as_object()?.clone();
        if let Some(extra) = s.get("xdr_cosmo_extra").and_then(Json::as_object) {
            cosmo.extend(extra.clone());
        }
        let wanted = cosmo
            .get("features")
            .and_then(Json::as_array)
            .is_some_and(|f| f.iter().any(|x| x.as_str() == Some("cave")));
        if !wanted {
            return None;
        }
        let cfg = s.get("xdr_cosmo_cave")?.as_object()?;
        let f =
            |m: &Map<String, Json>, k: &str, d: f64| m.get(k).and_then(Json::as_f64).unwrap_or(d);
        let text = |v: Option<&Json>| {
            v.and_then(Json::as_str)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
        };
        let stream = s
            .get("xdr_cosmo_cave_stream")
            .and_then(Json::as_object)
            .filter(|st| st.get("enabled").is_some_and(crate::config::truthy));
        let mut tables = BTreeSet::new();
        let out = match stream {
            Some(st) => {
                let table = text(st.get("table")).or_else(|| text(cfg.get("table")));
                tables.extend(table.clone());
                let period_s = f(st, "period_s", 1800.0).max(60.0);
                // stream_cfg: a squad's per-cell counts (a list, a number, or {"cells": ...}); none above 0 or unparsable -> not a squad
                let mut squads = BTreeSet::new();
                for (key, spec) in st
                    .get("squads")
                    .and_then(Json::as_object)
                    .into_iter()
                    .flatten()
                {
                    let cells = match spec {
                        Json::Object(o) => o.get("cells").cloned().unwrap_or(Json::Null),
                        v => v.clone(),
                    };
                    let cells = match cells {
                        Json::Array(a) => a,
                        v => vec![v],
                    };
                    let n: Option<Vec<i64>> = cells
                        .iter()
                        .take(8)
                        .map(|c| {
                            c.as_f64().map(|x| (x.trunc() as i64).max(0)).or_else(|| {
                                c.as_str()?.trim().parse::<i64>().ok().map(|x| x.max(0))
                            })
                        })
                        .collect();
                    let Some(n) = n else { continue };
                    if let Some(k) = crate::loot::slot_key(&Json::String(key.clone())) {
                        if n.iter().any(|c| *c > 0) {
                            squads.insert(k);
                        }
                    }
                }
                CaveCfg {
                    period_s,
                    phase_s: 0.0,
                    wall: true,
                    cap: st
                        .get("cap")
                        .or_else(|| cfg.get("cap"))
                        .and_then(Json::as_i64)
                        .unwrap_or(0),
                    cold: text(st.get("cold")).or_else(|| text(cfg.get("cold"))),
                    tables,
                    stream: Some((
                        text(st.get("scenario"))
                            .or_else(|| text(cfg.get("scenario")))
                            .unwrap_or_else(|| "cosmo_patrols_1".into()),
                        st.get("bubble")
                            .or_else(|| cfg.get("bubble"))
                            .and_then(Json::as_i64)
                            .unwrap_or(0),
                    )),
                    table,
                    squads,
                    window_s: period_s,
                }
            }
            None => {
                let table = text(cfg.get("table"));
                tables.extend(table.clone());
                let squads = cfg
                    .get("squads")
                    .and_then(Json::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(crate::loot::slot_key)
                    .collect();
                CaveCfg {
                    period_s: f(cfg, "period_s", 1800.0),
                    phase_s: f(cfg, "phase_s", 0.0),
                    wall: cfg.get("anchor").and_then(Json::as_str) == Some("wall"),
                    cap: cfg.get("cap").and_then(Json::as_i64).unwrap_or(0),
                    cold: text(cfg.get("cold")),
                    tables,
                    stream: None,
                    table,
                    squads,
                    window_s: f(cfg, "window_s", 300.0),
                }
            }
        };
        let mut out = out;
        // CAVE-E1: the event's kill table shares the cap and its counter
        if let Some(ev) = s
            .get("xdr_cosmo_cave_event")
            .and_then(Json::as_object)
            .filter(|e| e.get("enabled").is_some_and(crate::config::truthy))
        {
            out.tables.extend(text(ev.get("kill_table")));
        }
        Some(out)
    }

    /// `window(now)["n"]`
    pub fn window(&self, now: f64, t0: f64) -> i64 {
        let t0 = if self.wall { 0.0 } else { t0 };
        ((now - t0 + self.phase_s) / self.period_s).floor() as i64
    }

    /// `window(now)["open"]`
    pub fn open(&self, now: f64, t0: f64) -> bool {
        let t0 = if self.wall { 0.0 } else { t0 };
        (now - t0 + self.phase_s).rem_euclid(self.period_s) < self.window_s
    }
}

/// A squad (bundle, type, index) -> (a kill table, the deadline in unix seconds).
type EventKeys = HashMap<(i64, i64, i64), (String, f64)>;

/// The process's counters ((character, window) -> drops).
pub struct Cave {
    used: Mutex<HashMap<(u64, i64), i64>>,
    took: Mutex<std::collections::HashSet<(u64, i64)>>,
    /// CAVE-E1 `EVENT["keys"]`: a running event's wave squads -> (its kill table, the deadline in unix seconds)
    events: Mutex<EventKeys>,
    /// `EVENT["tables"]`: the event kill tables seen (they count against the cap with the cave's own)
    event_tables: Mutex<BTreeSet<String>>,
    t0: f64,
}

impl Default for Cave {
    fn default() -> Cave {
        Cave {
            used: Mutex::new(HashMap::new()),
            took: Mutex::new(std::collections::HashSet::new()),
            events: Mutex::new(HashMap::new()),
            event_tables: Mutex::new(BTreeSet::new()),
            t0: crate::actor::unix_now(),
        }
    }
}

impl Cave {
    /// `capped_tables()` has this table: the cave's own (with the event's kill table when xdr_cosmo_cave_event is on), or an event
    /// kill table a "squad_table" event named.
    pub fn capped(&self, cfg: &CaveCfg, table: &str) -> bool {
        cfg.tables.contains(table)
            || self
                .event_tables
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains(table)
    }

    /// `_event_keys(keys, table, ttl_s)`: the instance's "squad_table" world event {squads, table, ttl_s} (CAVE-E1's wave placed).
    /// The stream's own announcement (ttl_s null, source "cave stream") changes nothing: its squads are the settings' (CaveCfg).
    pub fn event_keys(&self, f: &Json, now: f64) {
        let (Some(table), Some(ttl)) = (
            f.get("table")
                .and_then(Json::as_str)
                .filter(|t| !t.is_empty()),
            f.get("ttl_s").and_then(Json::as_f64),
        ) else {
            return;
        };
        let mut ev = self.events.lock().unwrap_or_else(|p| p.into_inner());
        for k in f
            .get("squads")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(key) = crate::loot::slot_key(k) {
                ev.insert(key, (table.to_string(), now + ttl));
            }
        }
        self.event_tables
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(table.to_string());
    }

    /// `_event_drop(keys)`: the "squad_table_drop" world event {squads} (the event finished).
    pub fn event_drop(&self, f: &Json) {
        let mut ev = self.events.lock().unwrap_or_else(|p| p.into_inner());
        for k in f
            .get("squads")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(key) = crate::loot::slot_key(k) {
                ev.remove(&key);
            }
        }
    }

    /// fr7_cave `install`'s loot.Config.squad_table wrapper, before the loot file's own (None = not the cave's: the original applies).
    /// "kill" only: a running event's wave squad -> its kill table; a cave squad while the window is open -> the cave's table.
    /// `has` = the loot config has that table.
    pub fn squad_table(
        &self,
        cfg: Option<&CaveCfg>,
        slot: Option<(i64, i64, i64)>,
        what: &str,
        now: f64,
        has: impl Fn(&str) -> bool,
    ) -> Option<String> {
        if what != "kill" {
            return None;
        }
        let slot = slot?;
        {
            let mut ev = self.events.lock().unwrap_or_else(|p| p.into_inner());
            if let Some((table, until)) = ev.get(&slot).cloned() {
                if now >= until {
                    ev.remove(&slot);
                } else if has(&table) {
                    return Some(table);
                }
            }
        }
        let cfg = cfg?;
        let table = cfg.table.as_deref()?;
        (cfg.squads.contains(&slot) && cfg.open(now, self.t0) && has(table))
            .then(|| table.to_string())
    }

    /// `grant_table(table, char, config)` -> (the table to roll, capped?). `has` = the loot config has that table.
    pub fn grant_table(
        &self,
        cfg: &CaveCfg,
        table: &str,
        cid: u64,
        now: f64,
        has: impl Fn(&str) -> bool,
    ) -> (String, bool) {
        if !self.capped(cfg, table) || cfg.cap <= 0 {
            return (table.to_string(), false);
        }
        let n = cfg.window(now, self.t0);
        let used = self
            .used
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&(cid, n))
            .copied()
            .unwrap_or(0);
        if used < cfg.cap {
            return (table.to_string(), false);
        }
        for name in cfg.cold.iter().map(String::as_str).chain(["squad_kill"]) {
            if has(name) {
                return (name.to_string(), true);
            }
        }
        (table.to_string(), false)
    }

    /// `count_drops(char, drops)`: `n` drops of a capped table.
    pub fn count(&self, cfg: &CaveCfg, cid: u64, now: f64, n: i64) {
        if n <= 0 {
            return;
        }
        let w = cfg.window(now, self.t0);
        let mut used = self.used.lock().unwrap_or_else(|p| p.into_inner());
        *used.entry((cid, w)).or_insert(0) += n;
        used.retain(|k, _| k.1 >= w - 2);
    }

    /// `took_part(char)` (PF8, stream mode only): the first capped roll of this character in this period -> the world event
    /// "cave_window" {state "open", scenario, bubble, window, character_id, stream: true} (a bounty's "take part in a loot cave").
    pub fn took_part(&self, cfg: &CaveCfg, cid: u64, now: f64) -> Option<Json> {
        let (scenario, bubble) = cfg.stream.as_ref()?;
        if cid == 0 {
            return None;
        }
        let w = cfg.window(now, self.t0);
        let mut took = self.took.lock().unwrap_or_else(|p| p.into_inner());
        if !took.insert((cid, w)) {
            return None;
        }
        took.retain(|k| k.1 >= w - 2);
        Some(
            serde_json::json!({"state": "open", "scenario": scenario, "bubble": bubble, "window": w,
                                "character_id": cid, "stream": true}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cave_squads_roll_the_cave_tables() {
        let s = json!({"xdr_cosmo": {"features": ["cave"]},
                       "xdr_cosmo_cave": {"period_s": 3600, "window_s": 600, "anchor": "wall", "table": "cosmo_cave_hot",
                                          "squads": ["34E80EED/1/15"]},
                       "xdr_cosmo_cave_stream": {"enabled": true, "table": "cosmo_cave_stream", "period_s": 1800,
                                                 "squads": {"34E80EED/1/15": [2, 2, 1], "34E80EED/1/17": {"cells": [1, 3]},
                                                            "34E80EED/1/19": [0], "34E80EED/1/21": "x"}}});
        let cfg = CaveCfg::from_settings(s.as_object().unwrap()).unwrap();
        let k = |i| Some((0x34E8_0EEDi64, 1i64, i as i64));
        assert_eq!(cfg.squads.len(), 2);
        let cave = Cave::default();
        let all = |_: &str| true;
        assert_eq!(
            cave.squad_table(Some(&cfg), k(15), "kill", 5000.0, all)
                .as_deref(),
            Some("cosmo_cave_stream")
        );
        assert_eq!(
            cave.squad_table(Some(&cfg), k(17), "kill", 9999.0, all)
                .as_deref(),
            Some("cosmo_cave_stream")
        );
        assert_eq!(
            cave.squad_table(Some(&cfg), k(19), "kill", 5000.0, all),
            None
        );
        assert_eq!(
            cave.squad_table(Some(&cfg), k(15), "wiped", 5000.0, all),
            None
        );
        assert_eq!(
            cave.squad_table(Some(&cfg), k(15), "kill", 5000.0, |t: &str| t
                != "cosmo_cave_stream"),
            None
        );
        // CAVE-E1: a wave squad rolls the event's kill table until its deadline or the drop
        cave.event_keys(&json!({"squads": ["34E80EED/1/15", "AB/1/2"], "table": "cosmo_cave_event", "ttl_s": 100.0}), 5000.0);
        assert!(cave.capped(&cfg, "cosmo_cave_event"));
        assert_eq!(
            cave.squad_table(Some(&cfg), k(15), "kill", 5050.0, all)
                .as_deref(),
            Some("cosmo_cave_event")
        );
        assert_eq!(
            cave.squad_table(None, Some((0xAB, 1, 2)), "kill", 5050.0, all)
                .as_deref(),
            Some("cosmo_cave_event")
        );
        assert_eq!(
            cave.squad_table(Some(&cfg), k(15), "kill", 5100.0, all)
                .as_deref(),
            Some("cosmo_cave_stream")
        );
        cave.event_keys(
            &json!({"squads": ["AB/1/2"], "table": "cosmo_cave_event", "ttl_s": 100.0}),
            6000.0,
        );
        cave.event_drop(&json!({"squads": ["AB/1/2"]}));
        assert_eq!(
            cave.squad_table(None, Some((0xAB, 1, 2)), "kill", 6001.0, all),
            None
        );
        // the stream's own announcement (ttl_s null) keys nothing
        cave.event_keys(
            &json!({"squads": ["AB/1/2"], "table": "cosmo_cave_stream", "ttl_s": null}),
            6000.0,
        );
        assert_eq!(
            cave.squad_table(None, Some((0xAB, 1, 2)), "kill", 6001.0, all),
            None
        );
        // the timed window (no stream): its squads only while the window is open
        let mut s2 = s.clone();
        s2.as_object_mut().unwrap().remove("xdr_cosmo_cave_stream");
        let w = CaveCfg::from_settings(s2.as_object().unwrap()).unwrap();
        assert_eq!(
            cave.squad_table(Some(&w), k(15), "kill", 3600.0 * 5.0 + 10.0, all)
                .as_deref(),
            Some("cosmo_cave_hot")
        );
        assert_eq!(
            cave.squad_table(Some(&w), k(15), "kill", 3600.0 * 5.0 + 700.0, all),
            None
        );
    }

    #[test]
    fn the_cap_swaps_to_the_cold_table() {
        let s = json!({"xdr_cosmo": {"features": ["cave"]},
                       "xdr_cosmo_cave": {"period_s": 3600, "window_s": 600, "anchor": "wall", "table": "cosmo_cave_hot", "cap": 3,
                                          "cold": "cosmo_cave_cold"},
                       "xdr_cosmo_cave_event": {"enabled": true, "kill_table": "cosmo_cave_event"}});
        let cfg = CaveCfg::from_settings(s.as_object().unwrap()).unwrap();
        assert!(cfg.tables.contains("cosmo_cave_event"));
        let cave = Cave::default();
        let has = |t: &str| t == "cosmo_cave_cold" || t == "squad_kill";
        let now = 7200.0 * 1000.0 + 10.0;
        assert_eq!(
            cave.grant_table(&cfg, "cosmo_cave_hot", 1, now, has),
            ("cosmo_cave_hot".into(), false)
        );
        cave.count(&cfg, 1, now, 2);
        cave.count(&cfg, 1, now, 1);
        assert_eq!(
            cave.grant_table(&cfg, "cosmo_cave_event", 1, now, has),
            ("cosmo_cave_cold".into(), true)
        );
        assert!(!cave.grant_table(&cfg, "cosmo_cave_hot", 2, now, has).1);
        // the next window starts again
        assert!(
            !cave
                .grant_table(&cfg, "cosmo_cave_hot", 1, now + 3600.0, has)
                .1
        );
        // not composed: no cave
        assert!(CaveCfg::from_settings(
            json!({"xdr_cosmo": {"features": []}, "xdr_cosmo_cave": {}})
                .as_object()
                .unwrap()
        )
        .is_none());
    }
}
