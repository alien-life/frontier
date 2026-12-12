//! Waves in stages (destiny_re encounters.py `Stages`, XeniaDestiny W8 R287) and the Templar's Well built on it
//! (XeniaDestiny/server/handlers/vault_well_x360.py `Well`, PLAN_LOOP V2: Confluxes, Oracles, the Relic and the Templar).
//!
//! One struct: `Stages` with `well: Some(..)` is the Python's subclass (its overrides are the `if let Some(w)` branches, in the
//! Python's call order, so the virtual dispatch of `_place` / `_mark_wiped` / `_wipe` / `_units_lost` / `_check_stage` / `_finish`
//! is kept). Rules: see the two Python docstrings. Log notes `vog_stages` / `vog_well`.

use std::collections::{BTreeMap, BTreeSet};

use frontier_instance::{LogNote, Record, SlotKey};
use serde_json::{json, Map, Value};

use crate::bus::Flat;
use crate::encounter::Action;
use crate::json as js;
use crate::rng::PyRandom;
use crate::slots::key_text;
use crate::vault_enc::{
    fnum, incident_fits, key, list, obj, rule_fires, slot_json, units, Base, IncDetail,
    AI_OBJECTIVE_AUTH_HEX,
};

type Known<'a> = &'a dyn Fn(SlotKey) -> i64;

/// the Well's start inputs: xdr_vault_well.start_phase and the recent trigger incidents (seconds ago, detail)
pub type WellStart<'a> = (Option<String>, &'a [(f64, IncDetail)]);

/// An insertion-ordered map (the Python's dict order: a reassigned key keeps its place).
#[derive(Clone, Debug, Default)]
pub struct Ordered<V>(pub Vec<(SlotKey, V)>);

impl<V: Clone> Ordered<V> {
    pub fn insert(&mut self, k: SlotKey, v: V) {
        match self.0.iter_mut().find(|(x, _)| *x == k) {
            Some(e) => e.1 = v,
            None => self.0.push((k, v)),
        }
    }
    pub fn remove(&mut self, k: &SlotKey) -> Option<V> {
        let i = self.0.iter().position(|(x, _)| x == k)?;
        Some(self.0.remove(i).1)
    }
    pub fn get(&self, k: &SlotKey) -> Option<&V> {
        self.0.iter().find(|(x, _)| x == k).map(|(_, v)| v)
    }
    pub fn contains(&self, k: &SlotKey) -> bool {
        self.get(k).is_some()
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn keys(&self) -> Vec<SlotKey> {
        self.0.iter().map(|(k, _)| *k).collect()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Clone, Debug)]
struct Cast {
    ring: Option<usize>,
    until: f64,
    blocked: bool,
    monitor: Option<SlotKey>,
}

#[derive(Clone, Debug, Default)]
struct Wave {
    n: i64,
    spots: Vec<i64>,
    place_at: f64,
    placed: bool,
    cursed: bool,
    preview: Vec<SlotKey>,
    deadline: f64,
    /// the Oracles watched (mode "objects"), in the Python's dict order
    watch: Vec<SlotKey>,
    dead: BTreeSet<SlotKey>,
    rule: Option<Value>,
    on: Vec<SlotKey>,
}

struct Fight {
    cfg: Map<String, Value>,
    cycle: i64,
    wave_n: i64,
    cast: Option<Cast>,
    wave: Option<Wave>,
    enraged: bool,
    squads: BTreeSet<SlotKey>,
    rng: PyRandom,
    next_cycle: f64,
    enrage_at: Option<f64>,
    blocked_n: i64,
    teleports: i64,
}

/// What the Well adds to Stages.
#[derive(Default)]
struct WellExt {
    arrive_at: Ordered<f64>,
    cleared: BTreeSet<SlotKey>,
    arrivals: i64,
    t_state: Option<&'static str>,
    t_actor: Option<SlotKey>,
    t_started_at: Option<f64>,
    t_fight_at: Option<f64>,
    stage_objects: Vec<SlotKey>,
    curse_at: Option<f64>,
    watch: Vec<SlotKey>,
    watch_dead: BTreeSet<SlotKey>,
    watch_rule: Option<Value>,
    f: Option<Fight>,
    by_conflux: BTreeMap<String, i64>,
    phase_seen: usize,
    conflux_of: BTreeMap<SlotKey, Option<String>>,
    started: bool,
    start_wait: Option<Map<String, Value>>,
    start_deadline: Option<f64>,
    wipe_seen: Ordered<f64>,
}

pub struct Stages {
    pub b: Base,
    phases: Vec<Map<String, Value>>,
    pub solo: bool,
    pub phase_i: usize,
    pub stage_i: i64,
    next_stage: f64,
    placed: BTreeSet<SlotKey>,
    wiped: BTreeSet<SlotKey>,
    entries: BTreeMap<SlotKey, Map<String, Value>>,
    legion_at: Option<f64>,
    deadline_at: Option<f64>,
    advance_at: Option<f64>,
    timer_at: Option<f64>,
    legions_pending: Option<Map<String, Value>>,
    phase_squads: BTreeSet<SlotKey>,
    pub sacrifices: i64,
    pub wipes: i64,
    lost: BTreeMap<SlotKey, i64>,
    wanted: BTreeMap<SlotKey, i64>,
    kills: Vec<f64>,
    generation_placed: BTreeMap<SlotKey, Option<i64>>,
    well: Option<WellExt>,
}

fn conflux_name(c: &Option<String>) -> String {
    c.clone().unwrap_or_else(|| "None".into())
}

fn sub(m: &Map<String, Value>, k: &str) -> Map<String, Value> {
    obj(m.get(k))
}

impl Stages {
    /// `Stages(spec)`; `well` = Some((xdr_vault_well start_phase, the recent trigger incidents: seconds ago + detail)) makes it the Well.
    pub fn new(
        spec: Map<String, Value>,
        bubble: u8,
        now: f64,
        well: Option<WellStart<'_>>,
    ) -> Stages {
        let note = if well.is_some() {
            "vog_well"
        } else {
            "vog_stages"
        };
        let phases: Vec<Map<String, Value>> = list(spec.get("phases"))
            .into_iter()
            .map(|p| p.as_object().cloned().unwrap_or_default())
            .collect();
        let mut s = Stages {
            solo: js::truthy(spec.get("solo")),
            next_stage: now + fnum(&spec, "start_after", 3.0),
            b: Base::new(note, spec.clone(), bubble),
            phases,
            phase_i: 0,
            stage_i: -1,
            placed: BTreeSet::new(),
            wiped: BTreeSet::new(),
            entries: BTreeMap::new(),
            legion_at: None,
            deadline_at: None,
            advance_at: None,
            timer_at: None,
            legions_pending: None,
            phase_squads: BTreeSet::new(),
            sacrifices: 0,
            wipes: 0,
            lost: BTreeMap::new(),
            wanted: BTreeMap::new(),
            kills: Vec::new(),
            generation_placed: BTreeMap::new(),
            well: None,
        };
        let names: Vec<String> = s
            .phases
            .iter()
            .map(|p| {
                p.get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        let n =
            s.b.line("start")
                .s("phases", names.join(","))
                .b("solo", s.solo);
        s.b.push(n);
        let Some((start_phase, recent)) = well else {
            return s;
        };
        let start = sub(&spec, "start");
        let mut w = WellExt {
            started: start.is_empty(),
            start_wait: (!start.is_empty()).then(|| start.clone()),
            ..Default::default()
        };
        let sp = start_phase.or_else(|| {
            spec.get("start_phase")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        if let Some(sp) = sp {
            if let Some(i) = names.iter().position(|n| *n == sp) {
                s.phase_i = i;
                w.phase_seen = i;
                let n = s.b.line("start_phase").s("phase", sp);
                s.b.push(n);
            }
        }
        if !start.is_empty() {
            let recent_s = fnum(&start, "recent_s", 20.0);
            if recent
                .iter()
                .rev()
                .any(|(ago, d)| *ago <= recent_s && incident_fits(start.get("incident"), d))
            {
                w.started = true;
            }
            w.start_deadline = Some(now + fnum(&start, "timeout", 45.0));
        }
        if !w.started {
            s.next_stage = f64::INFINITY;
            let n = s.b.line("waiting");
            s.b.push(n);
        } else if !start.is_empty() {
            let n = s.b.line("started").s("why", "recent incident");
            s.b.push(n);
        }
        s.well = Some(w);
        s
    }

    pub fn is_well(&self) -> bool {
        self.well.is_some()
    }

    fn phase(&self) -> Option<&Map<String, Value>> {
        self.phases.get(self.phase_i)
    }

    fn phase_name(&self) -> String {
        self.phase()
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    }

    fn phase_kind(&self) -> String {
        self.phase()
            .and_then(|p| p.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("stages")
            .to_string()
    }

    fn stage(&self) -> Option<Map<String, Value>> {
        let ph = self.phase()?;
        let st = list(ph.get("stages"));
        usize::try_from(self.stage_i)
            .ok()
            .and_then(|i| st.get(i).cloned())
            .map(|v| v.as_object().cloned().unwrap_or_default())
    }

    fn last_rows_extend(&mut self, extra: Vec<Value>) {
        if extra.is_empty() {
            return;
        }
        if let Some(a) = self.b.actions.last_mut() {
            a.rows.extend(extra);
        }
    }

    // ---- rows ----

    fn object_row(&mut self, k: SlotKey, on: bool, known: Known) -> Value {
        self.b.object_row(k, on, known(k))
    }

    fn clear_squads(&mut self, keys: &BTreeSet<SlotKey>, known: Known) -> Vec<Value> {
        let mut rows = Vec::new();
        for k in keys {
            let cells = self
                .entries
                .get(k)
                .map(|e| list(e.get("units")).len())
                .filter(|n| *n > 0)
                .unwrap_or(1);
            rows.push(self.b.clear_row(*k, cells, known(*k)));
        }
        rows
    }

    /// `_expand_rows`: {"object": "B/4/I", "exists"} -> an object row; a string slot -> the dict slot.
    fn expand_rows(&mut self, rows: &[Value], known: Known) -> Vec<Value> {
        let mut out = Vec::new();
        for r in rows {
            let Some(o) = r.as_object() else { continue };
            if o.contains_key("object") {
                if let Some(k) = key(o.get("object")) {
                    let ex = o.get("exists").is_none_or(|v| js::truthy(Some(v)));
                    out.push(self.object_row(k, ex, known));
                }
                continue;
            }
            let mut r = r.clone();
            if let Some(k) = o
                .get("slot")
                .filter(|s| s.is_string())
                .and_then(|s| key(Some(s)))
            {
                r["slot"] = slot_json(&k);
            }
            out.push(r);
        }
        out
    }

    fn stage_objects_off(&mut self, known: Known) -> Vec<Value> {
        let Some(w) = self.well.as_mut() else {
            return Vec::new();
        };
        let keys = std::mem::take(&mut w.stage_objects);
        keys.into_iter()
            .map(|k| self.object_row(k, false, known))
            .collect()
    }

    fn add_stage_objects(&mut self, keys: impl IntoIterator<Item = SlotKey>) {
        if let Some(w) = self.well.as_mut() {
            for k in keys {
                if !w.stage_objects.contains(&k) {
                    w.stage_objects.push(k);
                }
            }
        }
    }

    // ---- placement ----

    fn place(&mut self, entries: &[Value], now: f64, known: Known) -> Vec<Value> {
        let mut rows = Vec::new();
        for e in entries {
            let Some(k) = key(e.get("select").or(Some(e))) else {
                continue;
            };
            let em = e.as_object().cloned().unwrap_or_else(|| {
                let mut m = Map::new();
                m.insert("select".into(), e.clone());
                m
            });
            self.entries.insert(k, em.clone());
            self.placed.insert(k);
            self.phase_squads.insert(k);
            self.lost.insert(k, 0);
            self.wanted.insert(k, units(&em).iter().sum());
            let mut e2 = em.clone();
            e2.insert("units".into(), json!(units(&em)));
            rows.push(self.b.squad_row(k, &e2, known(k)));
            self.generation_placed
                .insert(k, self.b.generation.get(&k).copied());
        }
        let solo = self.solo;
        if let Some(w) = self.well.as_mut() {
            for e in entries {
                let Some(o) = e.as_object() else { continue };
                let Some(k) = key(o.get("select")) else {
                    continue;
                };
                w.cleared.remove(&k);
                if let Some(a) = o
                    .get("arrive_s")
                    .filter(|a| !a.is_null())
                    .and_then(js::float)
                {
                    let factor = if solo {
                        fnum(o, "solo_arrive_factor", 1.0)
                    } else {
                        1.0
                    };
                    w.arrive_at.insert(k, now + a * factor);
                    w.conflux_of.insert(
                        k,
                        o.get("conflux").and_then(Value::as_str).map(str::to_string),
                    );
                }
            }
        }
        rows
    }

    fn start_stage(&mut self, now: f64, known: Known) {
        let off = if self.well.is_some() {
            self.stage_objects_off(known)
        } else {
            Vec::new()
        };
        let ph = self.phase_name();
        let st = self.stage().unwrap_or_default();
        self.placed.clear();
        self.wiped.clear();
        self.entries.clear();
        self.advance_at = None;
        let mut rows = Vec::new();
        for o in list(st.get("objectives")) {
            if let Some(ok) = key(o.get("slot")) {
                let tasks: Vec<i64> = list(o.get("tasks")).iter().filter_map(js::int).collect();
                let n = o.get("n").and_then(js::int).unwrap_or(1);
                rows.push(
                    json!({"slot": slot_json(&ok), "auth": AI_OBJECTIVE_AUTH_HEX, "has_sense": true,
                                 "value": crate::vault_enc::objective_value(&tasks, Some(n))}),
                );
            }
        }
        for d in list(st.get("devices")) {
            if let Some(k) = key(Some(&d)) {
                rows.push(self.b.device_row(k, 1.0));
            }
        }
        if let Some(mk) = key(st.get("message")) {
            rows.push(self.b.message_row(mk));
        }
        rows.extend(self.place(&list(st.get("squads")), now, known));
        let leg = st.get("legions").and_then(Value::as_object).cloned();
        self.legions_pending = leg.clone().filter(|l| !list(l.get("squads")).is_empty());
        self.legion_at = self
            .legions_pending
            .as_ref()
            .map(|l| now + fnum(l, "after", 20.0));
        self.deadline_at = st
            .get("deadline")
            .filter(|d| js::truthy(Some(d)))
            .and_then(js::float)
            .map(|d| now + d);
        self.timer_at = st
            .get("timer")
            .filter(|d| js::truthy(Some(d)))
            .and_then(js::float)
            .map(|d| now + d);
        self.b
            .act(format!("stages:{ph}:{}", self.stage_i), rows, "stage");
        let n = self
            .b
            .line("stage")
            .s("phase", ph.clone())
            .i("stage", self.stage_i)
            .i("squads", self.placed.len() as i64);
        self.b.push(n);
        if self.well.is_none() {
            return;
        }
        // the Well's `_start_stage`
        let on: Vec<SlotKey> = list(st.get("objects_on"))
            .iter()
            .filter_map(|o| key(Some(o)))
            .collect();
        if self.solo {
            if let (Some(sd), Some(_)) = (
                st.get("solo_deadline")
                    .filter(|v| !v.is_null())
                    .and_then(js::float),
                self.deadline_at,
            ) {
                self.deadline_at = Some(now + sd);
            }
        }
        let wch = sub(&st, "watch");
        let watch: Vec<SlotKey> = list(wch.get("objects"))
            .iter()
            .filter_map(|o| key(Some(o)))
            .collect();
        if let Some(w) = self.well.as_mut() {
            w.stage_objects = on.clone();
            w.watch = Vec::new();
            for k in watch {
                if !w.watch.contains(&k) {
                    w.watch.push(k);
                }
            }
            w.watch_dead.clear();
            w.watch_rule = wch.get("dead").cloned();
        }
        let mut extra = off;
        for k in on {
            extra.push(self.object_row(k, true, known));
        }
        extra.extend(self.expand_rows(&list(st.get("rows")), known));
        self.last_rows_extend(extra);
    }

    // ---- wipes, stage ends ----

    fn wipe(&mut self, now: f64, reason: &str, known: Known) {
        let mut extra = Vec::new();
        if self.well.is_some() {
            let was_fight = matches!(
                self.well.as_ref().and_then(|w| w.t_state),
                Some("fight") | Some("relic")
            );
            let has_f = self.well.as_ref().is_some_and(|w| w.f.is_some());
            if let Some(w) = self.well.as_mut() {
                w.arrive_at.clear();
                w.cleared.clear();
                w.by_conflux.clear();
                w.arrivals = 0;
                w.wipe_seen.clear();
            }
            extra = if was_fight && has_f {
                self.fight_cleanup(known)
            } else {
                self.stage_objects_off(known)
            };
            let actor = self.well.as_ref().and_then(|w| w.t_actor);
            if let (true, Some(a)) = (was_fight, actor) {
                let g = self
                    .b
                    .generation
                    .get(&a)
                    .copied()
                    .unwrap_or(1)
                    .max(known(a))
                    + 1;
                self.b.generation.insert(a, g);
                extra.push(json!({"slot": slot_json(&a), "builder": "actor", "args": {"spawn": false, "generation": g, "mode": 0}}));
            }
            if let Some(w) = self.well.as_mut() {
                w.t_state = None;
                w.curse_at = None;
                w.f = None;
            }
        }
        // Stages._wipe
        self.wipes += 1;
        self.sacrifices = 0;
        let n = self
            .b
            .line("wipe")
            .s("reason", reason)
            .s("phase", self.phase_name())
            .i("stage", self.stage_i)
            .i("wipes", self.wipes);
        self.b.push(n);
        let wipe = sub(&self.b.spec, "wipe");
        let log_only = js::truthy(wipe.get("log_only"));
        if !log_only {
            let placed = self.placed.clone();
            let rows = self.clear_squads(&placed, known);
            self.placed.clear();
            self.wiped.clear();
            self.phase_squads.clear();
            self.lost.clear();
            self.wanted.clear();
            self.kills.clear();
            self.deadline_at = None;
            self.legion_at = None;
            self.timer_at = None;
            self.advance_at = None;
            self.legions_pending = None;
            self.stage_i = -1;
            self.next_stage = now + fnum(&self.b.spec, "restart_after", 12.0);
            let transfer = wipe.get("transfer").filter(|t| t.is_object()).cloned();
            self.b.act_full(
                format!("stages:wipe:{}", self.wipes),
                rows,
                "wipe",
                None,
                transfer,
            );
        }
        if self.well.is_none() {
            return;
        }
        self.last_rows_extend(extra);
        let start = sub(&self.b.spec, "start");
        if !start.is_empty() && start.get("rearm").is_none_or(|v| js::truthy(Some(v))) && !log_only
        {
            let restart = fnum(&self.b.spec, "restart_after", 12.0);
            let timeout = start
                .get("restart_timeout")
                .filter(|v| !v.is_null())
                .and_then(js::float)
                .unwrap_or(restart + fnum(&start, "timeout", 45.0));
            self.next_stage = f64::INFINITY;
            if let Some(w) = self.well.as_mut() {
                w.started = false;
                w.start_deadline = Some(now + timeout);
            }
            let n = self.b.line("waiting").s("after", "wipe");
            self.b.push(n);
        }
    }

    /// `_finish(block, name, why)` (the Well's: its rows expanded, the stage objects off with it)
    fn finish(&mut self, block: Option<&Value>, name: &str, what: &str, known: Known) {
        let has_objects = self
            .well
            .as_ref()
            .is_some_and(|w| !w.stage_objects.is_empty());
        let off = if has_objects {
            self.stage_objects_off(known)
        } else {
            Vec::new()
        };
        let before = self.b.actions.len();
        if let Some(block) = block.and_then(Value::as_object) {
            let beat = block.get("loot").filter(|l| js::truthy(Some(l))).map(|l| {
                let mut m = Map::new();
                m.insert("loot".into(), l.clone());
                m.insert(
                    "loot_to".into(),
                    block.get("loot_to").cloned().unwrap_or(json!("instance")),
                );
                m
            });
            let mut rows = list(block.get("rows"));
            if self.well.is_some() && !rows.is_empty() {
                rows = self.expand_rows(&rows, known);
            }
            let transfer = block.get("transfer").filter(|t| t.is_object()).cloned();
            if !rows.is_empty() || beat.is_some() || transfer.is_some() {
                self.b
                    .act_full(name.to_string(), rows, what, beat, transfer);
            }
        }
        if !off.is_empty() {
            if self.b.actions.len() > before {
                self.last_rows_extend(off);
            } else {
                self.b.act(format!("{name}:objects_off"), off, what);
            }
        }
    }

    fn mark_wiped(&mut self, k: SlotKey, now: f64, known: Known) {
        if let Some(w) = self.well.as_mut() {
            w.arrive_at.remove(&k);
            w.wipe_seen.remove(&k);
        }
        if self.placed.contains(&k) && !self.wiped.contains(&k) {
            self.wiped.insert(k);
            let n = self
                .b
                .line("squad_wiped")
                .s("squad", key_text(&k))
                .i("wiped", self.wiped.len() as i64)
                .i("placed", self.placed.len() as i64);
            self.b.push(n);
            self.check_stage(now, known);
        }
    }

    fn units_lost(&mut self, k: SlotKey, n: i64, now: f64, known: Known) {
        if let Some(w) = &self.well {
            if w.conflux_of.get(&k).cloned().flatten().is_none() {
                return;
            }
        }
        let window = fnum(&self.b.spec, "kill_window", 3.0);
        self.kills.retain(|t| now - t <= window);
        let sac = self
            .phase()
            .and_then(|p| p.get("sacrifice"))
            .filter(|s| js::truthy(Some(s)))
            .cloned();
        for _ in 0..n {
            if !self.kills.is_empty() {
                self.kills.remove(0);
                continue;
            }
            let Some(sac) = sac.as_ref().and_then(Value::as_object) else {
                continue;
            };
            self.sacrifices += 1;
            let limit = self.limit(sac);
            let l = self
                .b
                .line("sacrifice")
                .s("squad", key_text(&k))
                .i("sacrifices", self.sacrifices)
                .i("limit", limit);
            self.b.push(l);
            if self.sacrifices >= limit {
                self.wipe(now, "sacrifice", known);
                return;
            }
        }
    }

    fn limit(&self, sac: &Map<String, Value>) -> i64 {
        let base = sac.get("limit").and_then(js::int).unwrap_or(4);
        if self.solo {
            sac.get("solo_limit").and_then(js::int).unwrap_or(2 * base)
        } else {
            base
        }
    }

    fn check_stage(&mut self, now: f64, known: Known) {
        if self.well.is_some() {
            if self.phase_kind() == "templar" {
                self.wave_check(now, known);
                return;
            }
            let w = self.well.as_ref().unwrap();
            if !w.watch.is_empty() {
                if self.stage_i < 0 || self.legions_pending.is_some() || self.advance_at.is_some() {
                    return;
                }
                let all_dead = w.watch.iter().all(|k| w.watch_dead.contains(k));
                if (self.placed.is_empty() || self.wiped.is_superset(&self.placed)) && all_dead {
                    let pause = self.stage().map_or(2.0, |s| fnum(&s, "pause", 2.0));
                    self.advance_at = Some(now + pause);
                    self.deadline_at = None;
                    let n = self
                        .b
                        .line("stage_done")
                        .s("phase", self.phase_name())
                        .i("stage", self.stage_i);
                    self.b.push(n);
                }
                return;
            }
        }
        if self.stage_i < 0 || self.legions_pending.is_some() || self.advance_at.is_some() {
            return;
        }
        if !self.placed.is_empty() && self.wiped.is_superset(&self.placed) {
            let pause = self.stage().map_or(2.0, |s| fnum(&s, "pause", 2.0));
            self.advance_at = Some(now + pause);
            self.deadline_at = None;
            let n = self
                .b
                .line("stage_done")
                .s("phase", self.phase_name())
                .i("stage", self.stage_i);
            self.b.push(n);
        }
    }

    // ---- events ----

    pub fn on_squad_wiped(&mut self, k: SlotKey, now: f64, known: Known) {
        if self.b.done {
            return;
        }
        let confirm = fnum(&self.b.spec, "wipe_confirm", 0.0);
        if let Some(w) = self.well.as_mut().filter(|_| confirm > 0.0) {
            if self.placed.contains(&k) && !self.wiped.contains(&k) && !w.wipe_seen.contains(&k) {
                w.wipe_seen.insert(k, now);
            }
            return;
        }
        self.mark_wiped(k, now, known);
    }

    pub fn on_unit_kill(&mut self, now: f64) {
        if !self.b.done {
            self.kills.push(now);
        }
    }

    /// `event("incident")` (the Well's hand-over of every client incident)
    pub fn on_incident(&mut self, d: &IncDetail, now: f64, known: Known) {
        if self.b.done || self.well.is_none() {
            return;
        }
        let w = self.well.as_ref().unwrap();
        if !w.started
            && w.start_wait
                .as_ref()
                .is_some_and(|s| incident_fits(s.get("incident"), d))
        {
            self.begin(now, "incident");
        }
        let in_relic =
            self.phase_kind() == "templar" && self.well.as_ref().unwrap().t_state == Some("relic");
        if in_relic {
            let relic = self.phase().map(|p| sub(p, "relic")).unwrap_or_default();
            if incident_fits(relic.get("incident"), d) {
                let n = self.b.line("relic_taken");
                self.b.push(n);
                self.start_fight(now, known);
            }
        }
    }

    pub fn on_sense(
        &mut self,
        k: SlotKey,
        before: &Flat,
        after: &Flat,
        raw: &Record,
        now: f64,
        known: Known,
    ) {
        if self.b.done {
            return;
        }
        if let Some(w) = self.well.as_mut() {
            if w.cleared.contains(&k) {
                return;
            }
            if w.wipe_seen.contains(&k) && after.get(&0xC).copied().unwrap_or(0.0) >= 1.0 {
                w.wipe_seen.remove(&k);
            }
            self.well_sense(k, before, after, now, known);
        }
        if self.b.done {
            return;
        }
        // Stages.event("sense")
        let Some(cells) = raw.get(0x18).filter(|c| matches!(c, Record::Struct(_))) else {
            return;
        };
        if !self.phase_squads.contains(&k) {
            return;
        }
        if let (Some(Some(ours)), Some(now_g)) = (self.generation_placed.get(&k), after.get(&0)) {
            if *now_g as i64 != *ours {
                return;
            }
        }
        let lost = match cells.get(4) {
            Some(Record::List(l)) => Some(
                l.iter()
                    .flatten()
                    .map(|r| match r {
                        Record::Int(i) => *i as i64,
                        Record::Real(f) => *f as i64,
                        _ => 0,
                    })
                    .sum::<i64>(),
            ),
            _ => None,
        };
        let Some(lost) = lost else { return };
        let had = self.lost.get(&k).copied().unwrap_or(0);
        if lost <= had {
            return;
        }
        self.lost.insert(k, lost);
        self.units_lost(k, lost - had, now, known);
        if self.placed.contains(&k) && lost >= self.wanted.get(&k).copied().unwrap_or(1) {
            self.mark_wiped(k, now, known);
        }
    }

    /// the Well's `_on_sense`
    fn well_sense(&mut self, k: SlotKey, before: &Flat, after: &Flat, now: f64, known: Known) {
        let templar = self.phase_kind() == "templar" && self.phase().is_some();
        let t_state = self.well.as_ref().and_then(|w| w.t_state);
        if templar && t_state == Some("relic") {
            let relic = self.phase().map(|p| sub(p, "relic")).unwrap_or_default();
            let pk = sub(&relic, "pickup");
            if !pk.is_empty() && key(pk.get("object")) == Some(k) {
                let default = json!({"member": 4, "equals": 0});
                let rule = pk
                    .get("dead")
                    .filter(|d| js::truthy(Some(d)))
                    .unwrap_or(&default);
                if rule_fires(Some(rule), before, after) {
                    let n = self.b.line("relic_taken").s("via", "sense");
                    self.b.push(n);
                    self.start_fight(now, known);
                    return;
                }
            }
        }
        let w = self.well.as_mut().unwrap();
        if w.watch.contains(&k)
            && !w.watch_dead.contains(&k)
            && rule_fires(w.watch_rule.as_ref(), before, after)
        {
            w.watch_dead.insert(k);
            let n = self
                .b
                .line("oracle_dead")
                .s("object", key_text(&k))
                .i("dead", w.watch_dead.len() as i64)
                .i("of", w.watch.len() as i64);
            self.b.push(n);
            self.check_stage(now, known);
        }
        let hit = self
            .well
            .as_mut()
            .and_then(|w| w.f.as_mut())
            .and_then(|f| f.wave.as_mut())
            .filter(|wv| {
                !wv.watch.is_empty()
                    && wv.watch.contains(&k)
                    && !wv.dead.contains(&k)
                    && rule_fires(wv.rule.as_ref(), before, after)
            })
            .map(|wv| {
                wv.dead.insert(k);
                (wv.dead.len(), wv.watch.len(), wv.n)
            });
        if let Some((d, of, n)) = hit {
            let l = self
                .b
                .line("oracle_dead")
                .s("object", key_text(&k))
                .i("dead", d as i64)
                .i("of", of as i64)
                .i("wave", n);
            self.b.push(l);
            self.wave_check(now, known);
        }
        if !(templar && self.well.as_ref().and_then(|w| w.t_state) == Some("fight")) {
            return;
        }
        let fc = self.phase().map(|p| sub(p, "fight")).unwrap_or_default();
        if let Some(cast) = self
            .well
            .as_mut()
            .and_then(|w| w.f.as_mut())
            .and_then(|f| f.cast.as_mut())
        {
            if !cast.blocked && after.get(&4).is_some_and(|v| *v != 0.0) {
                let mut mons: BTreeSet<SlotKey> = list(fc.get("rings"))
                    .iter()
                    .filter_map(|r| key(r.get("monitor")))
                    .collect();
                mons.extend(list(fc.get("monitors")).iter().filter_map(|m| key(Some(m))));
                if Some(k) == cast.monitor || (cast.monitor.is_none() && mons.contains(&k)) {
                    cast.blocked = true;
                    let ring = cast.ring.map_or(-1, |r| r as i64);
                    let n = self
                        .b
                        .line("ring_held")
                        .i("ring", ring)
                        .s("monitor", key_text(&k));
                    self.b.push(n);
                }
            }
        }
        if Some(k) == self.well.as_ref().and_then(|w| w.t_actor) {
            let a = after.get(&0x30).is_some_and(|v| *v != 0.0);
            let b = before.get(&0x30).is_some_and(|v| *v != 0.0);
            if a && !b {
                self.templar_dead(now, known);
            }
        }
    }

    fn begin(&mut self, now: f64, why: &str) {
        if let Some(w) = self.well.as_mut() {
            w.started = true;
        }
        self.next_stage = now + fnum(&self.b.spec, "start_after", 3.0);
        let n = self.b.line("started").s("why", why);
        self.b.push(n);
    }

    // ---- the clock ----

    pub fn tick(&mut self, now: f64, known: Known) {
        if self.b.done {
            return;
        }
        if self.well.is_some() {
            let w = self.well.as_mut().unwrap();
            if !w.started {
                if w.start_deadline.is_some_and(|d| now >= d) {
                    self.begin(now, "timeout");
                }
                return;
            }
            if self.phase_i != w.phase_seen {
                w.phase_seen = self.phase_i;
                w.by_conflux.clear();
                w.arrivals = 0;
            }
            let confirm = fnum(&self.b.spec, "wipe_confirm", 0.0);
            let due: Vec<SlotKey> = w
                .wipe_seen
                .0
                .iter()
                .filter(|(_, t)| now - t >= confirm - 0.02)
                .map(|(k, _)| *k)
                .collect();
            for k in due {
                if let Some(w) = self.well.as_mut() {
                    w.wipe_seen.remove(&k);
                }
                self.mark_wiped(k, now, known);
            }
            let arr: Vec<SlotKey> = self
                .well
                .as_ref()
                .unwrap()
                .arrive_at
                .0
                .iter()
                .filter(|(_, t)| now >= t - 0.02)
                .map(|(k, _)| *k)
                .collect();
            for k in arr {
                self.arrive(k, now, known);
            }
            let kind = self.phase_kind();
            if let Some(c) = self.well.as_ref().unwrap().curse_at {
                if now >= c - 0.02 {
                    self.well.as_mut().unwrap().curse_at = None;
                    self.wipe(now, "deadline", known);
                    return;
                }
            }
            if kind == "stages" {
                if let Some(st) = self.stage() {
                    let cursing = st.get("curse").is_some_and(|c| js::truthy(Some(c)))
                        && self.well.as_ref().unwrap().curse_at.is_none()
                        && self.advance_at.is_none()
                        && self.deadline_at.is_some_and(|d| now >= d - 0.02);
                    if cursing {
                        let cu = sub(&st, "curse");
                        self.begin_curse(&cu, now, None, known);
                        return;
                    }
                }
                self.stages_tick(now, known);
                return;
            }
            if kind == "templar" {
                self.tick_templar(now, known);
            }
            return;
        }
        self.stages_tick(now, known);
    }

    fn stages_tick(&mut self, now: f64, known: Known) {
        if self.stage_i < 0 {
            if self.phase().is_some() && now >= self.next_stage - 0.02 {
                self.stage_i = 0;
                self.start_stage(now, known);
            }
            return;
        }
        if let (Some(leg), Some(at)) = (self.legions_pending.clone(), self.legion_at) {
            if now >= at - 0.02 {
                let sq = list(leg.get("squads"));
                let rows = self.place(&sq, now, known);
                self.legions_pending = None;
                self.legion_at = None;
                self.b
                    .act(format!("stages:legions:{}", self.stage_i), rows, "legions");
                let n = self
                    .b
                    .line("legions")
                    .i("squads", sq.len() as i64)
                    .i("placed", self.placed.len() as i64);
                self.b.push(n);
                return;
            }
        }
        if self.deadline_at.is_some_and(|d| now >= d - 0.02) && self.advance_at.is_none() {
            self.wipe(now, "deadline", known);
            return;
        }
        if self.timer_at.is_some_and(|t| now >= t - 0.02)
            && self.advance_at.is_none()
            && self.legions_pending.is_none()
        {
            self.advance_at = Some(now);
            self.timer_at = None;
        }
        if self.advance_at.is_some_and(|a| now >= a - 0.02) {
            let ph = self.phase().cloned().unwrap_or_default();
            let name = ph
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.advance_at = None;
            self.stage_i += 1;
            if self.stage_i as usize >= list(ph.get("stages")).len() {
                let n = self.b.line("phase_done").s("phase", name.clone());
                self.b.push(n);
                self.finish(
                    ph.get("success"),
                    &format!("stages:phase:{name}"),
                    "phase_done",
                    known,
                );
                self.phase_i += 1;
                self.stage_i = -1;
                self.next_stage = now + fnum(&ph, "next_after", 3.0);
                self.phase_squads.clear();
                self.sacrifices = 0;
                if self.phase_i >= self.phases.len() {
                    self.b.done = true;
                    let n = self.b.line("complete").i("wipes", self.wipes);
                    self.b.push(n);
                    let s = self.b.spec.get("success").cloned();
                    self.finish(s.as_ref(), "stages:complete", "complete", known);
                }
            } else {
                self.start_stage(now, known);
            }
        }
    }

    /// `_arrive`: the squad has had the time to walk to its Conflux: its living units are sacrificed (V2-4)
    fn arrive(&mut self, k: SlotKey, now: f64, known: Known) {
        self.well.as_mut().unwrap().arrive_at.remove(&k);
        if !self.placed.contains(&k) || self.wiped.contains(&k) {
            return;
        }
        let alive = (self.wanted.get(&k).copied().unwrap_or(1)
            - self.lost.get(&k).copied().unwrap_or(0))
        .max(0);
        let conflux = self
            .well
            .as_ref()
            .unwrap()
            .conflux_of
            .get(&k)
            .cloned()
            .flatten();
        let one: BTreeSet<SlotKey> = [k].into_iter().collect();
        let mut rows = self.clear_squads(&one, known);
        self.well.as_mut().unwrap().cleared.insert(k);
        let ph = self.phase().cloned().unwrap_or_default();
        if let Some(msg) = self.stage().and_then(|s| key(s.get("sacrifice_message"))) {
            rows.push(self.b.message_row(msg));
        }
        let cname = conflux_name(&conflux);
        let w = self.well.as_mut().unwrap();
        w.arrivals += alive;
        *w.by_conflux.entry(cname.clone()).or_insert(0) += alive;
        let (by, arrivals) = (w.by_conflux.get(&cname).copied().unwrap_or(0), w.arrivals);
        self.b.act(
            format!("well:sacrifice:{}", key_text(&k)),
            rows,
            "sacrifice",
        );
        let sac = ph
            .get("sacrifice")
            .filter(|s| js::truthy(Some(s)))
            .and_then(Value::as_object)
            .cloned();
        match sac {
            Some(sac) if alive > 0 => {
                let limit = self.limit(&sac);
                let per = sac.get("per_conflux").is_none_or(|v| js::truthy(Some(v)));
                let count = if per { by } else { arrivals };
                let n = self
                    .b
                    .line("sacrifice")
                    .s("squad", key_text(&k))
                    .i("units", alive)
                    .s("conflux", cname)
                    .s("via", "arrival")
                    .i("sacrifices", count)
                    .i("limit", limit);
                self.b.push(n);
                self.mark_wiped(k, now, known);
                if count >= limit && !self.b.done {
                    self.wipe(now, "sacrifice", known);
                }
            }
            _ => {
                let n = self
                    .b
                    .line("arrived")
                    .s("squad", key_text(&k))
                    .i("units", alive)
                    .s("conflux", cname);
                self.b.push(n);
                self.mark_wiped(k, now, known);
            }
        }
    }

    /// `_begin_curse(st, now, surviving)`
    fn begin_curse(
        &mut self,
        cu: &Map<String, Value>,
        now: f64,
        surviving: Option<Vec<SlotKey>>,
        known: Known,
    ) {
        self.deadline_at = None;
        let mut keys: Vec<SlotKey> = list(cu.get("objects"))
            .iter()
            .filter_map(|o| key(Some(o)))
            .collect();
        let pairs: Vec<(SlotKey, SlotKey)> = obj(cu.get("pairs"))
            .iter()
            .filter_map(|(a, b)| Some((key(Some(&json!(a)))?, key(Some(b))?)))
            .collect();
        if !pairs.is_empty() {
            let alive = surviving.unwrap_or_else(|| {
                let w = self.well.as_ref().unwrap();
                w.watch
                    .iter()
                    .copied()
                    .filter(|k| !w.watch_dead.contains(k))
                    .collect()
            });
            for k in alive {
                if let Some((_, c)) = pairs.iter().find(|(a, _)| *a == k) {
                    keys.push(*c);
                }
            }
            let mut seen = BTreeSet::new();
            keys.retain(|k| seen.insert(*k));
        }
        self.add_stage_objects(keys.clone());
        let rows: Vec<Value> = keys
            .iter()
            .map(|k| self.object_row(*k, true, known))
            .collect();
        self.well.as_mut().unwrap().curse_at = Some(now + fnum(cu, "ritual_s", 8.0));
        self.b.act("well:curse".into(), rows, "curse");
        let n = self.b.line("curse").i(
            "unwiped",
            self.placed.difference(&self.wiped).count() as i64,
        );
        self.b.push(n);
    }

    // ---- the Relic and the Templar ----

    fn tick_templar(&mut self, now: f64, known: Known) {
        match self.well.as_ref().unwrap().t_state {
            None => {
                if self.stage_i < 0 {
                    if now < self.next_stage - 0.02 {
                        return;
                    }
                    self.stage_i = 0;
                }
                self.enter_templar(now, known);
            }
            Some("fight") => self.fight_tick(now, known),
            _ => {}
        }
    }

    fn enter_templar(&mut self, now: f64, known: Known) {
        let ph = self.phase().cloned().unwrap_or_default();
        let relic = sub(&ph, "relic");
        let rows: Vec<Value> = list(relic.get("objects"))
            .iter()
            .filter_map(|o| key(Some(o)))
            .collect::<Vec<_>>()
            .into_iter()
            .map(|k| self.object_row(k, true, known))
            .collect();
        let w = self.well.as_mut().unwrap();
        w.t_state = Some(if relic.is_empty() { "fight" } else { "relic" });
        w.t_started_at = Some(now);
        self.b.act("well:relic".into(), rows, "relic_ready");
        let n = self.b.line("relic_ready");
        self.b.push(n);
        if relic.is_empty() {
            self.start_fight(now, known);
        }
    }

    fn start_fight(&mut self, now: f64, known: Known) {
        let ph = self.phase().cloned().unwrap_or_default();
        let actor = key(ph.get("actor"));
        let mut rows = Vec::new();
        if let Some(a) = actor {
            let g = self
                .b
                .generation
                .get(&a)
                .copied()
                .unwrap_or(1)
                .max(known(a))
                + 1;
            self.b.generation.insert(a, g);
            rows.push(json!({"slot": slot_json(&a), "builder": "actor", "args": {"spawn": true, "generation": g}}));
        }
        if let (Some(bar), Some(a)) = (key(ph.get("bar")), actor) {
            rows.push(json!({"slot": slot_json(&bar), "value": {"0x0": format!("$slot:{}", key_text(&a))}}));
        }
        let fc = sub(&ph, "fight");
        let w = self.well.as_mut().unwrap();
        w.t_state = Some("fight");
        w.t_fight_at = Some(now);
        w.t_actor = actor;
        w.f = Some(Fight {
            cycle: 0,
            wave_n: 0,
            cast: None,
            wave: None,
            enraged: false,
            squads: BTreeSet::new(),
            rng: PyRandom::new(fc.get("seed").and_then(js::int).unwrap_or(16) as u64),
            next_cycle: now + fnum(&fc, "first_cycle_s", 40.0),
            enrage_at: fc
                .get("enrage_s")
                .filter(|v| js::truthy(Some(v)))
                .and_then(js::float)
                .map(|e| now + e),
            blocked_n: 0,
            teleports: 0,
            cfg: fc,
        });
        self.b.act("well:templar".into(), rows, "templar_spawn");
        let n = self.b.line("templar_spawn");
        self.b.push(n);
    }

    fn cycle_s(f: &Fight) -> f64 {
        let en = sub(&f.cfg, "enraged");
        if f.enraged {
            en.get("cycle_s")
                .filter(|v| !v.is_null())
                .and_then(js::float)
                .unwrap_or(fnum(&f.cfg, "cycle_s", 50.0))
        } else {
            fnum(&f.cfg, "cycle_s", 50.0)
        }
    }

    fn fight_tick(&mut self, now: f64, known: Known) {
        let f = self.well.as_mut().unwrap().f.as_mut().unwrap();
        if f.enrage_at.is_some_and(|e| now >= e - 0.02) && !f.enraged {
            f.enraged = true;
            let n = self.b.line("enrage");
            self.b.push(n);
        }
        let f = self.well.as_ref().unwrap().f.as_ref().unwrap();
        if let Some(c) = &f.cast {
            if now >= c.until - 0.02 {
                self.end_cast(now, known);
            }
            return;
        }
        if let Some(wv) = f.wave.clone() {
            if !wv.placed && now >= wv.place_at - 0.02 {
                self.place_wave(now, known);
            } else if wv.placed && !wv.cursed && now >= wv.deadline - 0.02 {
                let alive: Vec<SlotKey> = if !wv.watch.is_empty() {
                    wv.watch
                        .iter()
                        .copied()
                        .filter(|k| !wv.dead.contains(k))
                        .collect()
                } else {
                    self.placed.difference(&self.wiped).copied().collect()
                };
                if !alive.is_empty() {
                    let f = self.well.as_mut().unwrap().f.as_mut().unwrap();
                    f.wave.as_mut().unwrap().cursed = true;
                    let cu = sub(&sub(&f.cfg, "oracles"), "curse");
                    if !cu.is_empty() {
                        let surviving = (!wv.watch.is_empty()).then_some(alive);
                        self.begin_curse(&cu, now, surviving, known);
                    } else {
                        self.wipe(now, "deadline", known);
                    }
                }
            }
            return;
        }
        if now >= f.next_cycle - 0.02 {
            self.begin_cast(now, known);
        }
    }

    fn ring_rows(&mut self, ring: &Map<String, Value>, on: bool, known: Known) -> Vec<Value> {
        let keys: Vec<SlotKey> = list(ring.get("objects"))
            .iter()
            .filter_map(|o| key(Some(o)))
            .collect();
        keys.into_iter()
            .map(|k| self.object_row(k, on, known))
            .collect()
    }

    fn begin_cast(&mut self, now: f64, known: Known) {
        let solo = self.solo;
        let f = self.well.as_mut().unwrap().f.as_mut().unwrap();
        let rings = list(f.cfg.get("rings"));
        let idx = (!rings.is_empty()).then(|| (f.cycle as usize) % rings.len());
        f.cycle += 1;
        let ring = idx.map(|i| obj(Some(&rings[i]))).unwrap_or_default();
        let cast_s = if solo {
            f.cfg
                .get("solo_cast_s")
                .filter(|v| !v.is_null())
                .and_then(js::float)
                .unwrap_or(fnum(&f.cfg, "cast_s", 12.0))
        } else {
            fnum(&f.cfg, "cast_s", 12.0)
        };
        f.cast = Some(Cast {
            ring: idx,
            until: now + cast_s,
            blocked: false,
            monitor: key(ring.get("monitor")),
        });
        let rows = self.ring_rows(&ring, true, known);
        self.b.act("well:cast".into(), rows, "teleport_cast");
        let n = self
            .b
            .line("teleport_cast")
            .i("ring", idx.map_or(-1, |i| i as i64));
        self.b.push(n);
    }

    fn end_cast(&mut self, now: f64, known: Known) {
        let f = self.well.as_mut().unwrap().f.as_mut().unwrap();
        let cast = f.cast.take().unwrap();
        let rings = list(f.cfg.get("rings"));
        let ring = cast.ring.map(|i| obj(Some(&rings[i]))).unwrap_or_default();
        let cycle_s = Self::cycle_s(f);
        let ring_n = cast.ring.map_or(-1, |i| i as i64);
        let mut rows = self.ring_rows(&ring, false, known);
        let f = self.well.as_mut().unwrap().f.as_mut().unwrap();
        if cast.blocked {
            f.blocked_n += 1;
            let blocked = list(sub(&f.cfg, "blocked").get("squads"));
            rows.extend(self.place_fight(&blocked, known));
            let f = self.well.as_mut().unwrap().f.as_mut().unwrap();
            f.next_cycle = now + cycle_s;
            self.b.act("well:blocked".into(), rows, "teleport_blocked");
            let n = self.b.line("teleport_blocked").i("ring", ring_n);
            self.b.push(n);
            return;
        }
        f.teleports += 1;
        let has_oracles = f.cfg.get("oracles").is_some_and(|o| js::truthy(Some(o)));
        self.b.act("well:teleport".into(), rows, "teleport");
        let n = self.b.line("teleport").i("ring", ring_n);
        self.b.push(n);
        if has_oracles {
            self.begin_wave(now, known);
        } else {
            self.well.as_mut().unwrap().f.as_mut().unwrap().next_cycle = now + cycle_s;
        }
    }

    fn place_fight(&mut self, entries: &[Value], known: Known) -> Vec<Value> {
        let mut rows = Vec::new();
        for e in entries {
            let mut em = e.as_object().cloned().unwrap_or_else(|| {
                let mut m = Map::new();
                m.insert("select".into(), e.clone());
                m
            });
            let Some(k) = key(em.get("select")) else {
                continue;
            };
            em.insert("units".into(), json!(units(&em)));
            rows.push(self.b.squad_row(k, &em, known(k)));
            self.well
                .as_mut()
                .unwrap()
                .f
                .as_mut()
                .unwrap()
                .squads
                .insert(k);
            self.entries.insert(k, em);
        }
        rows
    }

    fn begin_wave(&mut self, now: f64, known: Known) {
        let f = self.well.as_mut().unwrap().f.as_mut().unwrap();
        let oc = sub(&f.cfg, "oracles");
        let sizes: Vec<i64> = {
            let s: Vec<i64> = list(oc.get("waves")).iter().filter_map(js::int).collect();
            if s.is_empty() {
                vec![3]
            } else {
                s
            }
        };
        let n = f.wave_n;
        let extra = if f.enraged {
            sub(&f.cfg, "enraged")
                .get("extra_oracles")
                .and_then(js::int)
                .unwrap_or(0)
        } else {
            0
        };
        let size = sizes[(n as usize).min(sizes.len() - 1)] + extra;
        let spots: Vec<i64> = list(oc.get("spots")).iter().filter_map(js::int).collect();
        let mut pick = if spots.is_empty() {
            Vec::new()
        } else {
            f.rng
                .sample(&spots, (size.max(0) as usize).min(spots.len()))
        };
        pick.sort();
        let prev = obj(oc.get("preview"));
        let preview: Vec<SlotKey> = pick
            .iter()
            .flat_map(|k| {
                list(prev.get(&k.to_string()))
                    .into_iter()
                    .filter_map(|o| key(Some(&o)))
            })
            .collect();
        let objects_mode = oc.get("mode").and_then(Value::as_str) == Some("objects");
        let place_at = if objects_mode {
            now + fnum(&oc, "preview_s", 0.0)
        } else {
            now + fnum(&oc, "preview_s", 4.0)
        };
        f.wave = Some(Wave {
            n,
            spots: pick.clone(),
            place_at,
            preview: preview.clone(),
            ..Default::default()
        });
        let rows: Vec<Value> = preview
            .iter()
            .map(|k| self.object_row(*k, true, known))
            .collect();
        self.add_stage_objects(preview);
        self.b
            .act("well:oracles_preview".into(), rows, "oracles_preview");
        let l = self.b.line("oracles_preview").i("wave", n).l("spots", pick);
        self.b.push(l);
    }

    fn deadline_window(&self, oc: &Map<String, Value>) -> f64 {
        if self.solo {
            oc.get("solo_deadline")
                .filter(|v| !v.is_null())
                .and_then(js::float)
                .unwrap_or(fnum(oc, "deadline", 12.0))
        } else {
            fnum(oc, "deadline", 12.0)
        }
    }

    fn place_wave(&mut self, now: f64, known: Known) {
        let f = self.well.as_ref().unwrap().f.as_ref().unwrap();
        let oc = sub(&f.cfg, "oracles");
        let wv = f.wave.clone().unwrap();
        let window = self.deadline_window(&oc);
        if oc.get("mode").and_then(Value::as_str) == Some("objects") {
            let objs = obj(oc.get("objects"));
            let mut rows = Vec::new();
            let mut watch = Vec::new();
            let mut on = Vec::new();
            for k in &wv.spots {
                let spec = obj(objs.get(&k.to_string()));
                for o in list(spec.get("on")) {
                    if let Some(ok) = key(Some(&o)) {
                        rows.push(self.object_row(ok, true, known));
                        on.push(ok);
                    }
                }
                if let Some(ok) = key(spec.get("oracle")) {
                    if !watch.contains(&ok) {
                        watch.push(ok);
                    }
                }
            }
            self.add_stage_objects(on.clone());
            let nwatch = watch.len();
            let w = self
                .well
                .as_mut()
                .unwrap()
                .f
                .as_mut()
                .unwrap()
                .wave
                .as_mut()
                .unwrap();
            w.placed = true;
            w.deadline = now + window;
            w.watch = watch;
            w.dead.clear();
            w.rule = oc.get("dead").cloned();
            w.on = on;
            self.placed.clear();
            self.wiped.clear();
            self.b.act("well:oracles".into(), rows, "oracles");
            let n = self
                .b
                .line("oracles")
                .i("wave", wv.n)
                .l("spots", wv.spots.clone())
                .i("objects", nwatch as i64);
            self.b.push(n);
            return;
        }
        let pool = list(oc.get("squads"));
        let bundle = oc
            .get("objective_bundle")
            .and_then(Value::as_str)
            .unwrap_or("C2611D12")
            .to_string();
        let mut entries = Vec::new();
        for (i, k) in wv.spots.iter().enumerate() {
            if pool.is_empty() {
                break;
            }
            entries.push(json!({"select": pool[i % pool.len()], "objective": format!("{bundle}/3/{k}"),
                                "units": [oc.get("units").and_then(js::int).unwrap_or(2)], "i54": 1, "task": 0, "spot": k}));
        }
        self.placed.clear();
        self.wiped.clear();
        self.entries.clear();
        let mut rows: Vec<Value> = wv
            .spots
            .iter()
            .filter_map(|k| key(Some(&json!(format!("{bundle}/3/{k}")))))
            .map(|ok| {
                json!({"slot": slot_json(&ok), "auth": AI_OBJECTIVE_AUTH_HEX, "has_sense": true,
                             "value": crate::vault_enc::objective_value(&[0, 0], Some(1))})
            })
            .collect();
        rows.extend(self.place(&entries, now, known));
        let w = self
            .well
            .as_mut()
            .unwrap()
            .f
            .as_mut()
            .unwrap()
            .wave
            .as_mut()
            .unwrap();
        w.placed = true;
        w.deadline = now + window;
        self.b.act("well:oracles".into(), rows, "oracles");
        let n = self
            .b
            .line("oracles")
            .i("wave", wv.n)
            .i("squads", entries.len() as i64);
        self.b.push(n);
    }

    fn wave_check(&mut self, now: f64, known: Known) {
        let Some(f) = self.well.as_ref().and_then(|w| w.f.as_ref()) else {
            return;
        };
        let Some(wv) = f.wave.clone() else { return };
        let cycle_s = Self::cycle_s(f);
        if !wv.watch.is_empty()
            && wv.placed
            && !wv.cursed
            && wv.watch.iter().all(|k| wv.dead.contains(k))
        {
            let rows: Vec<Value> = wv
                .on
                .iter()
                .map(|k| self.object_row(*k, false, known))
                .collect();
            let f = self.well.as_mut().unwrap().f.as_mut().unwrap();
            f.wave = None;
            f.wave_n += 1;
            f.next_cycle = now + cycle_s;
            if let Some(w) = self.well.as_mut() {
                w.stage_objects.retain(|k| !wv.on.contains(k));
            }
            self.b.act("well:oracles_done".into(), rows, "oracles_done");
            let n = self.b.line("oracles_done").i("wave", wv.n);
            self.b.push(n);
            return;
        }
        if !wv.watch.is_empty()
            || !wv.placed
            || wv.cursed
            || self.placed.is_empty()
            || !self.wiped.is_superset(&self.placed)
        {
            return;
        }
        let rows: Vec<Value> = wv
            .preview
            .iter()
            .map(|k| self.object_row(*k, false, known))
            .collect();
        let f = self.well.as_mut().unwrap().f.as_mut().unwrap();
        f.wave = None;
        f.wave_n += 1;
        f.next_cycle = now + cycle_s;
        self.placed.clear();
        self.wiped.clear();
        if let Some(w) = self.well.as_mut() {
            w.stage_objects.retain(|k| !wv.preview.contains(k));
        }
        self.b.act("well:oracles_done".into(), rows, "oracles_done");
        let n = self.b.line("oracles_done").i("wave", wv.n);
        self.b.push(n);
    }

    fn fight_cleanup(&mut self, known: Known) -> Vec<Value> {
        let mut keys: BTreeSet<SlotKey> = self
            .well
            .as_ref()
            .and_then(|w| w.f.as_ref())
            .map(|f| f.squads.clone())
            .unwrap_or_default();
        keys.extend(self.placed.iter().copied());
        let mut rows = if keys.is_empty() {
            Vec::new()
        } else {
            self.clear_squads(&keys, known)
        };
        rows.extend(self.stage_objects_off(known));
        rows
    }

    fn templar_dead(&mut self, now: f64, known: Known) {
        let _ = now;
        let ph = self.phase().cloned().unwrap_or_default();
        self.well.as_mut().unwrap().t_state = Some("dead");
        let n = self.b.line("templar_dead");
        self.b.push(n);
        let rows = if self.well.as_ref().unwrap().f.is_some() {
            self.fight_cleanup(known)
        } else {
            Vec::new()
        };
        if !rows.is_empty() {
            self.b.act("well:cleanup".into(), rows, "cleanup");
        }
        self.well.as_mut().unwrap().curse_at = None;
        self.phase_i += 1;
        self.finish(
            ph.get("success"),
            "well:templar_dead",
            "templar_dead",
            known,
        );
        if self.phase_i >= self.phases.len() {
            self.b.done = true;
            let n = self.b.line("complete").i("wipes", self.wipes);
            self.b.push(n);
            let s = self.b.spec.get("success").cloned();
            self.finish(s.as_ref(), "well:complete", "complete", known);
        }
    }

    pub fn due(&self, now: f64) -> Option<f64> {
        if self.b.done {
            return None;
        }
        if let Some(w) = &self.well {
            if !w.started {
                return w.start_deadline.map(|d| (d - now).max(0.0));
            }
        }
        let mut times: Vec<f64> = [
            self.legions_pending.as_ref().and(self.legion_at),
            self.deadline_at,
            self.timer_at,
            self.advance_at,
        ]
        .into_iter()
        .flatten()
        .collect();
        if self.stage_i < 0 && self.phase().is_some() {
            times.push(self.next_stage);
        }
        if let Some(w) = &self.well {
            times.extend(w.arrive_at.0.iter().map(|(_, t)| *t));
            times.extend(w.curse_at);
            if let (Some(f), Some("fight")) = (&w.f, w.t_state) {
                if let Some(e) = f.enrage_at.filter(|_| !f.enraged) {
                    times.push(e);
                }
                if let Some(c) = &f.cast {
                    times.push(c.until);
                } else if let Some(wv) = &f.wave {
                    if !wv.placed {
                        times.push(wv.place_at);
                    } else if !wv.cursed {
                        times.push(wv.deadline);
                    }
                } else {
                    times.push(f.next_cycle);
                }
            }
            if let Some(m) = w.wipe_seen.0.iter().map(|(_, t)| *t).reduce(f64::min) {
                times.push(m + fnum(&self.b.spec, "wipe_confirm", 0.0));
            }
        }
        times
            .into_iter()
            .reduce(f64::min)
            .map(|t| (t - now).max(0.0))
    }

    pub fn take(&mut self) -> (Vec<LogNote>, Vec<Action>) {
        self.b.take()
    }
}
