//! Atheon, Time's Conflux (XeniaDestiny/server/handlers/vault_atheon_x360.py `Atheon`, PLAN_LOOP V3; VAULT_OF_GLASS.md E8): idle until
//! the Throne room's monitor reports, Atheon placed `start.delay` s later, Supplicant waves, the Timestreams (`count` members into the
//! next portal, its Oracles one at a time within `window` s, the portal's `limit`), Time's Vengeance (the damage window: a death only
//! counts inside it with death_rule "window", an earlier one is rewound), the enrage wipe, the confirmed death -> the success block
//! (rows, loot, mission_end, chain), the "complete" checkpoint. Members of a portal transfer ({"random" | "first": N, "tag"} / {"tag"})
//! are resolved by the encounter driver (vault_atheon's `resolve_members`). Log note `vog_atheon`.

use std::collections::{BTreeMap, BTreeSet};

use frontier_instance::{LogNote, SlotKey};
use serde_json::{json, Map, Value};

use crate::bus::Flat;
use crate::encounter::Action;
use crate::json as js;
use crate::slots::key_text;
use crate::spire_gaze::monitor_member;
use crate::vault_enc::{fnum, key, list, obj, slot_json, units, Base, ACTOR_DEAD};

type Known<'a> = &'a dyn Fn(SlotKey) -> i64;

#[derive(Clone, Debug)]
struct Oracle {
    key: SlotKey,
    deadline: f64,
}

pub struct Atheon {
    pub b: Base,
    pub solo: bool,
    start_key: Option<SlotKey>,
    start_member: u32,
    start_min: f64,
    start_delay: f64,
    boss_squad: Option<SlotKey>,
    boss_actor: Option<SlotKey>,
    boss_entry: Map<String, Value>,
    boss_squad_death: bool,
    wave_squads: Vec<Map<String, Value>>,
    wave_first: f64,
    wave_every: f64,
    wave_cap: usize,
    wave_per: usize,
    tp_first: f64,
    tp_every: f64,
    tp_count: i64,
    tp_rule: String,
    portals: Vec<Map<String, Value>>,
    vengeance_s: f64,
    enrage_warn: Option<f64>,
    enrage_at: Option<f64>,
    pub death_rule: String,
    kill_confirm: f64,
    restart_after: f64,
    inside_fail: String,
    pub state: &'static str,
    t_spawn: Option<f64>,
    next_wave: Option<f64>,
    next_tp: Option<f64>,
    pub wave_n: i64,
    wave_i: usize,
    alive_waves: BTreeSet<SlotKey>,
    pub teleports: i64,
    pub oracles_done: i64,
    pub rewinds: i64,
    pub wipes: i64,
    portal_i: usize,
    window_until: Option<f64>,
    oracle: Option<Oracle>,
    oracle_i: usize,
    portal_until: Option<f64>,
    inside_members: Value,
    warned: bool,
    dead_at: Option<f64>,
    dead_in_window: bool,
    restart_at: Option<f64>,
    t_fight: Option<f64>,
    oracle_next: Option<f64>,
    placed_gen: BTreeMap<SlotKey, Option<i64>>,
    lost: BTreeMap<SlotKey, i64>,
    wanted: BTreeMap<SlotKey, i64>,
    /// vault_checkpoint events (encounter, checkpoint)
    pub checkpoints: Vec<(String, String)>,
}

fn optf(m: &Map<String, Value>, k: &str) -> Option<f64> {
    m.get(k).filter(|v| !v.is_null()).and_then(js::float)
}

impl Atheon {
    /// `Atheon(spec)`; `v3` = xdr_vault_v3 (its "solo" when the block names none)
    pub fn new(spec: Map<String, Value>, bubble: u8, v3: &Map<String, Value>) -> Atheon {
        let solo = match spec.get("solo").filter(|v| !v.is_null()) {
            Some(v) => js::truthy(Some(v)),
            None => js::truthy(v3.get("solo")),
        };
        let st = obj(spec.get("start"));
        let b = obj(spec.get("boss"));
        let w = obj(spec.get("waves"));
        let tp = obj(spec.get("teleport"));
        let vg = obj(spec.get("vengeance"));
        let en = obj(spec.get("enrage"));
        let mut entry = Map::new();
        for k in ["objective", "i54", "task"] {
            if let Some(v) = b.get(k) {
                entry.insert(k.into(), v.clone());
            }
        }
        let vengeance_s = if solo {
            optf(&vg, "solo_seconds").unwrap_or(fnum(&vg, "seconds", 30.0))
        } else {
            fnum(&vg, "seconds", 30.0)
        };
        let death_rule = spec
            .get("death_rule")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| if solo { "any".into() } else { "window".into() });
        let mut a = Atheon {
            solo,
            start_key: key(st.get("monitor")),
            start_member: monitor_member(Some(st.get("member").unwrap_or(&json!("any"))), 0),
            start_min: fnum(&st, "at_least", 1.0),
            start_delay: fnum(&st, "delay", 5.0),
            boss_squad: key(b.get("squad")),
            boss_actor: key(b.get("actor")),
            boss_entry: entry,
            boss_squad_death: js::truthy(b.get("squad_death")),
            wave_squads: list(w.get("squads"))
                .into_iter()
                .map(|e| match e {
                    Value::Object(o) => o,
                    other => {
                        let mut m = Map::new();
                        m.insert("select".into(), other);
                        m
                    }
                })
                .collect(),
            wave_first: fnum(&w, "first", 30.0),
            wave_every: fnum(&w, "every", 45.0),
            wave_cap: w.get("cap").and_then(js::int).unwrap_or(10).max(0) as usize,
            wave_per: w.get("per_wave").and_then(js::int).unwrap_or(3).max(0) as usize,
            tp_first: fnum(&tp, "first", 60.0),
            tp_every: fnum(&tp, "every", 150.0),
            tp_count: tp.get("count").and_then(js::int).unwrap_or(3),
            tp_rule: tp
                .get("rule")
                .and_then(Value::as_str)
                .unwrap_or("random")
                .to_string(),
            portals: list(spec.get("portals"))
                .into_iter()
                .map(|p| p.as_object().cloned().unwrap_or_default())
                .collect(),
            vengeance_s,
            enrage_warn: optf(&en, "warn"),
            enrage_at: optf(&en, "at"),
            death_rule,
            kill_confirm: fnum(&spec, "kill_confirm", 6.0),
            restart_after: fnum(&spec, "restart_after", 15.0),
            inside_fail: spec
                .get("inside_fail")
                .and_then(Value::as_str)
                .unwrap_or("return")
                .to_string(),
            state: "idle",
            t_spawn: None,
            next_wave: None,
            next_tp: None,
            wave_n: 0,
            wave_i: 0,
            alive_waves: BTreeSet::new(),
            teleports: 0,
            oracles_done: 0,
            rewinds: 0,
            wipes: 0,
            portal_i: 0,
            window_until: None,
            oracle: None,
            oracle_i: 0,
            portal_until: None,
            inside_members: Value::Null,
            warned: false,
            dead_at: None,
            dead_in_window: false,
            restart_at: None,
            t_fight: None,
            oracle_next: None,
            placed_gen: BTreeMap::new(),
            lost: BTreeMap::new(),
            wanted: BTreeMap::new(),
            checkpoints: Vec::new(),
            b: Base::new("vog_atheon", spec, bubble),
        };
        let n = a
            .line("start")
            .s("death_rule", a.death_rule.clone())
            .b("solo", solo);
        a.b.push(n);
        a
    }

    fn line(&self, what: &str) -> LogNote {
        self.b.line(what).s("state", self.state)
    }

    fn push(&mut self, what: &str) {
        let n = self.line(what);
        self.b.push(n);
    }

    // ---- placement ----

    fn boss_rows(&mut self, known: Known) -> Vec<Value> {
        let mut rows = Vec::new();
        if let Some(sq) = self.boss_squad {
            let mut e = self.boss_entry.clone();
            e.insert("units".into(), Value::Null);
            rows.push(self.b.squad_row(sq, &e, known(sq)));
        }
        if let Some(ac) = self.boss_actor {
            let g = self.b.gen(ac, known(ac));
            rows.push(json!({"slot": slot_json(&ac), "builder": "actor", "args": {"generation": g, "spawn": true}}));
        }
        rows
    }

    fn remove_rows(&mut self, keys: &[SlotKey], known: Known) -> Vec<Value> {
        keys.iter()
            .map(|k| self.b.clear_row(*k, 1, known(*k)))
            .collect()
    }

    fn clear_boss_rows(&mut self, known: Known) -> Vec<Value> {
        let mut rows = Vec::new();
        if let Some(ac) = self.boss_actor {
            let g = self.b.gen(ac, known(ac));
            rows.push(json!({"slot": slot_json(&ac), "builder": "actor", "args": {"generation": g, "spawn": false, "mode": 0}}));
        }
        if let Some(sq) = self.boss_squad {
            rows.extend(self.remove_rows(&[sq], known));
        }
        rows
    }

    fn place(
        &mut self,
        entries: &[Map<String, Value>],
        known: Known,
    ) -> (Vec<Value>, Vec<SlotKey>) {
        let (mut rows, mut keys) = (Vec::new(), Vec::new());
        for e in entries {
            let Some(k) = key(e.get("select")) else {
                continue;
            };
            keys.push(k);
            self.lost.insert(k, 0);
            self.wanted.insert(k, units(e).iter().sum());
            let mut e2 = e.clone();
            e2.insert("units".into(), json!(units(e)));
            rows.push(self.b.squad_row(k, &e2, known(k)));
            self.placed_gen
                .insert(k, self.b.generation.get(&k).copied());
        }
        (rows, keys)
    }

    fn portal(&self) -> Option<&Map<String, Value>> {
        (!self.portals.is_empty()).then(|| &self.portals[self.portal_i % self.portals.len()])
    }

    fn transfer(bubble: i64, zone: Option<&Value>, members: Value, delay: f64) -> Value {
        json!({"bubble": bubble, "zone": zone.cloned().unwrap_or(Value::Null), "members": members, "delay": delay})
    }

    // ---- events ----

    pub fn on_sense(&mut self, k: SlotKey, after: &Flat, raw_cells_lost: Option<i64>, now: f64) {
        if self.b.done {
            return;
        }
        if Some(k) == self.start_key && self.state == "idle" {
            if after.get(&self.start_member).copied().unwrap_or(0.0) >= self.start_min {
                self.state = "intro";
                self.t_spawn = Some(now + self.start_delay);
                let n = self.line("intro").s("monitor", key_text(&k));
                self.b.push(n);
            }
            return;
        }
        self.b.sense.entry(k).or_default().extend(after.iter());
        let fighting = matches!(self.state, "fight" | "portal" | "vengeance");
        if Some(k) == self.boss_actor
            && fighting
            && after.get(&ACTOR_DEAD).is_some_and(|v| *v != 0.0)
        {
            self.boss_down(now, "actor Sense +0x30");
        } else if Some(k) == self.boss_actor
            && after.get(&ACTOR_DEAD).copied().unwrap_or(1.0) == 0.0
            && self.dead_at.is_some()
        {
            self.dead_at = None;
            self.push("boss_back");
        }
        if let (Some(lost), Some(o)) = (raw_cells_lost, self.oracle.clone()) {
            if k == o.key {
                let ours = self.placed_gen.get(&k).copied().flatten();
                let gen_ok = match (ours, after.get(&0)) {
                    (Some(g), Some(n)) => *n as i64 == g,
                    _ => true,
                };
                if gen_ok && lost >= self.wanted.get(&k).copied().unwrap_or(1) {
                    self.oracle_down(now);
                }
            }
        }
    }

    pub fn on_squad_wiped(&mut self, k: SlotKey, now: f64) {
        if self.b.done {
            return;
        }
        if self.oracle.as_ref().is_some_and(|o| o.key == k) {
            self.oracle_down(now);
        } else if self.alive_waves.contains(&k) {
            self.alive_waves.remove(&k);
        } else if Some(k) == self.boss_squad
            && self.boss_squad_death
            && matches!(self.state, "fight" | "portal" | "vengeance")
        {
            self.boss_down(now, "leader squad wiped");
        }
    }

    /// `poll(sense_state)`: an idle encounter reads the start monitor's held state (it may have reported before the encounter was made)
    pub fn poll(&mut self, held: &BTreeMap<SlotKey, Flat>, now: f64) {
        if self.b.done || self.state != "idle" {
            return;
        }
        let Some(sk) = self.start_key else { return };
        if let Some(h) = held.get(&sk) {
            if h.get(&self.start_member).copied().unwrap_or(0.0) >= self.start_min {
                let h = h.clone();
                self.on_sense(sk, &h, None, now);
            }
        }
    }

    fn boss_down(&mut self, now: f64, via: &str) {
        if self.dead_at.is_some() {
            return;
        }
        self.dead_at = Some(now);
        self.dead_in_window = self.window_until.is_some_and(|w| now <= w);
        let n = self
            .line("boss_dead")
            .s("via", via)
            .b("in_window", self.dead_in_window);
        self.b.push(n);
    }

    fn oracle_down(&mut self, now: f64) {
        if self.oracle.take().is_none() {
            return;
        }
        self.oracles_done += 1;
        self.oracle_i += 1;
        let n = self.line("oracle_done").i("oracle", self.oracle_i as i64);
        self.b.push(n);
        let pause = self.portal().map_or(2.0, |p| fnum(p, "pause", 2.0));
        self.oracle_next = Some(now + pause);
    }

    // ---- the clock ----

    pub fn tick(&mut self, now: f64, known: Known) {
        if self.b.done || self.state == "idle" {
            return;
        }
        if self.state == "intro" {
            if self.t_spawn.is_some_and(|t| now >= t - 0.02) {
                let rows = self.boss_rows(known);
                self.state = "fight";
                self.t_fight = Some(now);
                self.next_wave = (!self.wave_squads.is_empty()).then_some(now + self.wave_first);
                self.next_tp = (!self.portals.is_empty()).then_some(now + self.tp_first);
                self.b.act("atheon:spawn".into(), rows, "spawn");
                self.push("spawn");
            }
            return;
        }
        if let Some(r) = self.restart_at {
            if now >= r - 0.02 {
                self.restart_at = None;
                let rows = self.boss_rows(known);
                self.state = "fight";
                self.t_fight = Some(now);
                self.next_wave = (!self.wave_squads.is_empty()).then_some(now + self.wave_first);
                self.next_tp = (!self.portals.is_empty()).then_some(now + self.tp_first);
                self.warned = false;
                self.b.act("atheon:respawn".into(), rows, "respawn");
                self.push("spawn");
            }
            return;
        }
        if self
            .dead_at
            .is_some_and(|d| now - d >= self.kill_confirm - 0.02)
        {
            self.confirm_death(now, known);
            if self.b.done {
                return;
            }
        }
        if let (Some(at), true) = (
            self.enrage_at,
            matches!(self.state, "fight" | "portal" | "vengeance"),
        ) {
            let el = now - self.t_fight.unwrap_or(now);
            if self
                .enrage_warn
                .is_some_and(|w| !self.warned && el >= w - 0.02)
            {
                self.warned = true;
                self.push("enrage_warn");
            }
            if el >= at - 0.02 {
                self.wipe(now, "enrage", known);
                return;
            }
        }
        if self.window_until.is_some_and(|w| now >= w - 0.02) {
            self.window_until = None;
            self.state = "fight";
            self.next_tp = (!self.portals.is_empty()).then_some(now + self.tp_every);
            self.push("vengeance_end");
        }
        if self.state == "portal" {
            self.portal_tick(now, known);
            if self.state == "portal" {
                return;
            }
        }
        if self.state == "fight" {
            if self.next_wave.is_some_and(|w| now >= w - 0.02) {
                self.next_wave = Some(now + self.wave_every);
                if self.alive_waves.len() < self.wave_cap {
                    let n = self.wave_per.min(self.wave_squads.len());
                    let picks: Vec<Map<String, Value>> = (0..n)
                        .map(|j| {
                            self.wave_squads[(self.wave_i + j) % self.wave_squads.len()].clone()
                        })
                        .collect();
                    self.wave_i += picks.len();
                    let (mut rows, keys) = self.place(&picks, known);
                    if let Some(msg) = key(obj(self.b.spec.get("waves")).get("message")) {
                        rows.push(self.b.message_row(msg));
                    }
                    self.alive_waves.extend(keys.iter().copied());
                    self.wave_n += 1;
                    self.b
                        .act(format!("atheon:wave:{}", self.wave_n), rows, "wave");
                    let l = self
                        .line("wave")
                        .i("n", self.wave_n)
                        .i("squads", keys.len() as i64);
                    self.b.push(l);
                }
            }
            if self.next_tp.is_some_and(|t| now >= t - 0.02) && self.window_until.is_none() {
                self.teleport(now);
            }
        }
    }

    fn teleport(&mut self, now: f64) {
        let Some(p) = self.portal().cloned() else {
            return;
        };
        self.teleports += 1;
        self.state = "portal";
        self.oracle_i = 0;
        self.oracle = None;
        self.oracle_next = Some(now + fnum(&p, "start_after", 3.0));
        let limit = if self.solo {
            optf(&p, "solo_limit").unwrap_or(fnum(&p, "limit", 160.0))
        } else {
            fnum(&p, "limit", 160.0)
        };
        self.portal_until = Some(now + limit);
        self.next_tp = None;
        let members = if self.solo || self.tp_rule == "all" {
            json!("all")
        } else {
            let k = if self.tp_rule == "first" {
                "first"
            } else {
                "random"
            };
            json!({k: self.tp_count, "tag": "portal"})
        };
        self.inside_members = members.clone();
        let bubble = p
            .get("bubble")
            .and_then(js::int)
            .unwrap_or(self.b.bubble as i64);
        let t = Self::transfer(bubble, p.get("zone"), members, fnum(&p, "delay", 0.0));
        self.b.act_full(
            format!("atheon:teleport:{}", self.teleports),
            Vec::new(),
            "teleport",
            None,
            Some(t),
        );
        let l = self.line("teleport").i("n", self.teleports);
        self.b.push(l);
    }

    fn portal_tick(&mut self, now: f64, known: Known) {
        let p = self.portal().cloned().unwrap_or_default();
        let ors = list(p.get("oracles"));
        if self.portal_until.is_some_and(|u| now >= u - 0.02) {
            self.inside_fail_now(now, "limit", known);
            return;
        }
        if let Some(o) = &self.oracle {
            if now >= o.deadline - 0.02 {
                self.inside_fail_now(now, "deadline", known);
            }
            return;
        }
        if self.oracle_i >= ors.len() {
            self.portal_done(now);
            return;
        }
        if self.oracle_next.is_none_or(|t| now >= t - 0.02) {
            let e = ors[self.oracle_i].as_object().cloned().unwrap_or_default();
            let (rows, keys) = self.place(std::slice::from_ref(&e), known);
            let win = if self.solo {
                optf(&p, "solo_window").unwrap_or(fnum(&p, "window", 20.0))
            } else {
                fnum(&p, "window", 20.0)
            };
            if let Some(k) = keys.first() {
                self.oracle = Some(Oracle {
                    key: *k,
                    deadline: now + win,
                });
            }
            self.b.act(
                format!("atheon:oracle:{}", self.oracle_i + 1),
                rows,
                "oracle",
            );
            let l = self.line("oracle").i("n", self.oracle_i as i64 + 1);
            self.b.push(l);
        }
    }

    fn return_transfer(&self, p: &Map<String, Value>) -> Value {
        let r = p
            .get("return")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(|| {
                let mut m = Map::new();
                m.insert("bubble".into(), json!(self.b.bubble));
                m.insert(
                    "zone".into(),
                    obj(self.b.spec.get("throne"))
                        .get("zone")
                        .cloned()
                        .unwrap_or(Value::Null),
                );
                m
            });
        let members = if self.inside_members.is_object() {
            json!({"tag": "portal"})
        } else if self.inside_members.is_null() || self.inside_members == json!("") {
            json!("all")
        } else {
            self.inside_members.clone()
        };
        Self::transfer(
            r.get("bubble")
                .and_then(js::int)
                .unwrap_or(self.b.bubble as i64),
            r.get("zone"),
            members,
            0.0,
        )
    }

    fn portal_done(&mut self, now: f64) {
        let p = self.portal().cloned().unwrap_or_default();
        self.state = "vengeance";
        self.window_until = Some(now + self.vengeance_s);
        self.portal_i += 1;
        self.portal_until = None;
        let vg = obj(self.b.spec.get("vengeance"));
        let mut rows = list(vg.get("rows"));
        if let Some(msg) = key(vg.get("message")) {
            rows.push(self.b.message_row(msg));
        }
        let t = self.return_transfer(&p);
        self.b.act_full(
            format!("atheon:vengeance:{}", self.teleports),
            rows,
            "vengeance",
            None,
            Some(t),
        );
        self.push("vengeance");
    }

    fn inside_fail_now(&mut self, now: f64, why: &str, known: Known) {
        let p = self.portal().cloned().unwrap_or_default();
        let keys: Vec<SlotKey> = self.oracle.iter().map(|o| o.key).collect();
        let rows = self.remove_rows(&keys, known);
        self.oracle = None;
        self.oracle_i = 0;
        self.portal_until = None;
        self.portal_i += 1;
        let l = self
            .line("inside_fail")
            .s("reason", why)
            .s("mode", self.inside_fail.clone());
        self.b.push(l);
        if self.inside_fail == "wipe" {
            self.b.act("atheon:inside_fail".into(), rows, "inside_fail");
            self.wipe(now, "inside", known);
            return;
        }
        self.state = "fight";
        self.next_tp = Some(now + self.tp_every);
        let t = self.return_transfer(&p);
        self.b.act_full(
            "atheon:inside_fail".into(),
            rows,
            "inside_fail",
            None,
            Some(t),
        );
    }

    fn wipe(&mut self, now: f64, why: &str, known: Known) {
        self.wipes += 1;
        let mut rows = self.clear_boss_rows(known);
        // (the Python listed a set: the wave squads' order is the set's; compared as a set)
        let mut keys: Vec<SlotKey> = self.alive_waves.iter().copied().collect();
        keys.extend(self.oracle.iter().map(|o| o.key));
        rows.extend(self.remove_rows(&keys, known));
        self.alive_waves.clear();
        self.oracle = None;
        self.oracle_i = 0;
        self.window_until = None;
        self.portal_until = None;
        self.next_wave = None;
        self.next_tp = None;
        self.dead_at = None;
        let wipe = obj(self.b.spec.get("wipe"));
        self.state = "wiped";
        self.restart_at = Some(now + self.restart_after);
        let l = self
            .line(if why == "enrage" { "enrage" } else { "wipe" })
            .s("reason", why)
            .i("wipes", self.wipes);
        self.b.push(l);
        let t = wipe.get("transfer").filter(|t| t.is_object()).cloned();
        self.b
            .act_full(format!("atheon:wipe:{}", self.wipes), rows, "wipe", None, t);
    }

    fn confirm_death(&mut self, now: f64, known: Known) {
        let counts = self.death_rule == "any" || self.dead_in_window;
        self.dead_at = None;
        if counts {
            self.complete(now, known);
            return;
        }
        self.rewinds += 1;
        let rows = self.boss_rows(known);
        self.b
            .act(format!("atheon:rewind:{}", self.rewinds), rows, "rewind");
        let l = self.line("rewind").i("rewinds", self.rewinds);
        self.b.push(l);
    }

    fn complete(&mut self, _now: f64, known: Known) {
        self.b.done = true;
        self.state = "won";
        let suc = obj(self.b.spec.get("success"));
        let mut beat = Map::new();
        if let Some(l) = suc.get("loot").filter(|l| js::truthy(Some(l))) {
            beat.insert("loot".into(), l.clone());
            beat.insert(
                "loot_to".into(),
                suc.get("loot_to").cloned().unwrap_or(json!("instance")),
            );
        }
        if js::truthy(suc.get("mission_end")) {
            beat.insert("mission_end".into(), json!(true));
        }
        if let Some(c) = suc.get("chain").filter(|c| c.is_object()) {
            beat.insert("chain".into(), c.clone());
        }
        let mut rows = list(suc.get("rows"));
        let waves: Vec<SlotKey> = self.alive_waves.iter().copied().collect();
        rows.extend(self.remove_rows(&waves, known));
        let t = suc.get("transfer").filter(|t| t.is_object()).cloned();
        let l = self
            .line("complete")
            .s(
                "loot",
                suc.get("loot").and_then(Value::as_str).unwrap_or(""),
            )
            .i("teleports", self.teleports)
            .i("rewinds", self.rewinds)
            .i("wipes", self.wipes);
        self.b.push(l);
        self.b.act_full(
            "atheon:complete".into(),
            rows,
            "complete",
            (!beat.is_empty()).then_some(beat),
            t,
        );
        self.checkpoints.push(("atheon".into(), "complete".into()));
    }

    pub fn due(&self, now: f64) -> Option<f64> {
        if self.b.done {
            return None;
        }
        if self.state == "idle" {
            return Some(1.0);
        }
        let mut times = Vec::new();
        if self.state == "intro" {
            times.extend(self.t_spawn);
        }
        times.extend(self.restart_at);
        if matches!(self.state, "fight" | "portal" | "vengeance") {
            if self.state == "fight" {
                times.extend(self.next_wave);
            }
            if self.window_until.is_none() {
                times.extend(self.next_tp);
            }
            times.extend(self.window_until);
            times.extend(self.portal_until);
            times.extend(self.oracle.as_ref().map(|o| o.deadline));
            if self.state == "portal" && self.oracle.is_none() {
                times.extend(self.oracle_next);
            }
            if let Some(d) = self.dead_at {
                times.push(d + self.kill_confirm);
            }
            if let (Some(at), Some(tf)) = (self.enrage_at, self.t_fight) {
                times.push(tf + at);
                if let Some(w) = self.enrage_warn.filter(|_| !self.warned) {
                    times.push(tf + w);
                }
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
