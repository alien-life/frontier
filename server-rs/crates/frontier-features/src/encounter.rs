//! (e) Encounters (`sre_server/encounters.py`, R236 / F783): a sandbox bubble section's "encounter" block, started when that
//! bubble's sandbox beat has gone out (`_encounter_event`), then driven by the Sense changes, squad wipes and player deaths of
//! the instance and by its own timer (`_encounter_tick`, `due`). Its rows go out as run-time beats `spire:<what>:...` through
//! the script (RunBeat); its success transfer as a beat's "transfer" (members "all").
//!
//! Ported: the Spire (the Vault of Glass's Waking Ruins, research/VAULT_OF_GLASS.md E1) - plates by player monitors, pillars,
//! escorts (rotation / per pillar), Praetorians (group waves, and R242's solo rules: cap, delay, every, capture "solo", the
//! player-death removal), capture "near" / "timer" / "off", F834's kill confirm, W8-21's actor deaths, progress (seconds /
//! seconds_by_active), progress objective and sequence re-sends, R240's messages and spire object, R241's plate sequences and
//! Praetorian Sense lines, success (sequence, objectives off / on, devices, transfer). Not ported: Gaze and Stages (logged when a
//! section names them), `switch_praetorian` (a sandbox_ctl command), the status `describe`.

use std::collections::BTreeMap;
use std::sync::Arc;

use frontier_instance::{Feature, InstanceApi, InstanceEvent, LogNote, Millis, SlotKey};
use serde_json::{json, Map, Value};

use crate::bus::{
    BeatFired, Orders, RunBeat, SenseChange, SquadKill, BEAT, RUN_BEAT, SENSE, SQUAD_WIPED,
};
use crate::json;
use crate::rows::OBJECT_AUTH;
use crate::sandbox;
use crate::slots::{key_text, slot_key};
use crate::Shared;

const TICK: u64 = 1;
const MONITOR_COUNT: u32 = 4;
const ACTOR_DEAD: u32 = 0x30;
const KILL_CONFIRM: f64 = 15.0;

fn slot_json(k: &SlotKey) -> Value {
    json!({"bundle": format!("{:08X}", k.bundle), "type": k.kind, "index": k.index})
}

fn key(v: Option<&Value>) -> Option<SlotKey> {
    v.and_then(slot_key)
}

#[derive(Clone, Debug, Default)]
struct Pillar {
    spec: Map<String, Value>,
    state: &'static str,
    monitor: Option<SlotKey>,
    next_escort: Option<f64>,
    next_praetorian: Option<f64>,
    deadline: Option<f64>,
    distance: Option<f64>,
    alive: Option<i64>,
    pr_live: bool,
    pr_placed_at: Option<f64>,
    pr_gone_at: Option<f64>,
    placed: bool,
    wipe_at: Option<f64>,
    wipe_generation: Option<f64>,
    wipe_actor: bool,
}

/// One action: rows as a run-time beat (`name`), or a transfer.
#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub name: String,
    pub rows: Vec<Value>,
    pub what: String,
    pub transfer: Option<Value>,
    /// the beat keys of a success block ({"loot", "loot_to", "mission_end", "chain"}: Stages `_finish`, Atheon `_complete`)
    pub beat: Option<Map<String, Value>>,
}

/// The Spire encounter (encounters.Spire), times in seconds on the instance clock.
pub struct Spire {
    spec: Map<String, Value>,
    pub bubble: u8,
    plates: Vec<(SlotKey, Option<usize>)>,
    pillars: Vec<Pillar>,
    counts: BTreeMap<SlotKey, i64>,
    sense: BTreeMap<SlotKey, BTreeMap<u32, f64>>,
    generation: BTreeMap<SlotKey, i64>,
    device_serials: BTreeMap<SlotKey, i64>,
    message_serials: BTreeMap<SlotKey, i64>,
    messages: Vec<SlotKey>,
    message_i: usize,
    next_message: Option<f64>,
    spire_mark: i64,
    next_praetorian_log: Option<f64>,
    escorts: Vec<SlotKey>,
    escort_i: usize,
    pub progress: f64,
    sent_progress: i64,
    last: f64,
    next_progress: f64,
    next_sequence: Option<f64>,
    sequence_serial: i64,
    pub done: bool,
    pub logs: Vec<LogNote>,
    /// the fields of each log line, appended through `log()`'s handle
    pending: Vec<Vec<(&'static str, String)>>,
    pub actions: Vec<Action>,
}

fn f(m: &Map<String, Value>, k: &str, d: f64) -> f64 {
    m.get(k).and_then(json::float).unwrap_or(d)
}

impl Spire {
    pub fn new(spec: Map<String, Value>, bubble: u8, now: f64) -> Spire {
        let plates = spec
            .get("plates")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| {
                let k = key(p.get("monitor").or(Some(p)))?;
                Some((k, p.get("pillar").and_then(json::int).map(|x| x as usize)))
            })
            .collect();
        let pillars = spec
            .get("pillars")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(3)
            .map(|p| Pillar {
                spec: p.as_object().cloned().unwrap_or_default(),
                state: "idle",
                ..Default::default()
            })
            .collect();
        let msg = spec
            .get("messages")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let esc = spec
            .get("escorts")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let prog = spec
            .get("progress")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut s = Spire {
            messages: msg
                .get("sequences")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(slot_key)
                .collect(),
            escorts: esc
                .get("squads")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(slot_key)
                .collect(),
            next_praetorian_log: spec
                .get("praetorian_log_every")
                .and_then(json::float)
                .map(|e| now + e),
            next_progress: now + f(&prog, "every", 10.0),
            spec,
            bubble,
            plates,
            pillars,
            counts: BTreeMap::new(),
            sense: BTreeMap::new(),
            generation: BTreeMap::new(),
            device_serials: BTreeMap::new(),
            message_serials: BTreeMap::new(),
            message_i: 0,
            next_message: None,
            spire_mark: 0,
            escort_i: 0,
            progress: 0.0,
            sent_progress: 0,
            last: now,
            next_sequence: None,
            sequence_serial: 1,
            done: false,
            logs: Vec::new(),
            pending: Vec::new(),
            actions: Vec::new(),
        };
        let plates: Vec<String> = s.plates.iter().map(|(k, _)| key_text(k)).collect();
        s.log("start").push(("plates", plates.join(",")));
        s
    }

    fn log(&mut self, what: &str) -> &mut Vec<(&'static str, String)> {
        let n = LogNote::new("vog_spire")
            .s("what", what)
            .i("progress_x10", (self.progress * 10.0).round() as i64);
        self.logs.push(n);
        // fields are appended through the returned list and folded in `take`
        self.pending.push(Vec::new());
        self.pending.last_mut().unwrap()
    }

    fn act(&mut self, name: String, rows: Vec<Value>, what: &str) {
        self.actions.push(Action {
            name,
            rows,
            what: what.into(),
            transfer: None,
            beat: None,
        });
    }

    fn solo(&self) -> bool {
        self.spec
            .get("praetorian_cap")
            .is_some_and(|c| !c.is_null())
    }

    fn capture_mode(&self) -> String {
        self.spec
            .get("capture")
            .and_then(Value::as_str)
            .unwrap_or("near")
            .to_string()
    }

    fn confirm(&self) -> f64 {
        f(&self.spec, "kill_confirm", KILL_CONFIRM)
    }

    fn pr_spec(p: &Pillar) -> Map<String, Value> {
        let pr = p
            .spec
            .get("praetorian")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        pr
    }

    /// `_gen`: one past the highest of the encounter's own count, the host's last order and the client's report.
    fn gen(&mut self, key: SlotKey, known: i64) -> i64 {
        let reported = self
            .sense
            .get(&key)
            .and_then(|s| s.get(&0))
            .map(|v| *v as i64)
            .unwrap_or(0);
        let g = self
            .generation
            .get(&key)
            .copied()
            .unwrap_or(1)
            .max(known)
            .max(reported)
            + 1;
        self.generation.insert(key, g);
        g
    }

    fn squad_row(&mut self, key: SlotKey, entry: &Map<String, Value>, known: i64) -> Value {
        let g = self.gen(key, known);
        let counts: Vec<i64> = entry
            .get("units")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(json::int)
            .collect();
        let (value, _p) = sandbox::squad_value(&key, entry, g, &counts, &[]);
        json!({"slot": slot_json(&key), "auth": "8080071E", "has_sense": true, "value": value})
    }

    fn device_row(&mut self, key: SlotKey, value: f64) -> Value {
        let serial = self.device_serials.get(&key).copied().unwrap_or(0) + 1;
        self.device_serials.insert(key, serial);
        json!({"slot": slot_json(&key), "auth": format!("{OBJECT_AUTH:08X}"), "has_sense": true, "builder": "object",
               "args": {"exists": true, "generation": 1, "records": [{"switch": value, "serial": serial}]}})
    }

    fn objective_row(key: SlotKey, state: i64, progress: Option<i64>) -> Value {
        let mut args = json!({"state": state, "players": -1});
        if let Some(p) = progress {
            args["progress"] = json!(p);
        }
        json!({"slot": slot_json(&key), "builder": "player_objective", "args": args})
    }

    fn sequence_row(key: SlotKey, serial: i64) -> Value {
        json!({"slot": slot_json(&key), "builder": "sequence", "args": {"start": "$time", "serial": serial % 0xFF}})
    }

    pub fn active(&self) -> usize {
        self.pillars.iter().filter(|p| p.state == "active").count()
    }

    fn rate(&self) -> f64 {
        let prog = self
            .spec
            .get("progress")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let n = self.active();
        if let Some(by) = prog
            .get("seconds_by_active")
            .and_then(Value::as_array)
            .filter(|b| !b.is_empty())
        {
            if n == 0 {
                return 0.0;
            }
            let secs = json::float(&by[n.min(by.len()) - 1]).unwrap_or(120.0);
            return 100.0 / secs;
        }
        (100.0 / f(&prog, "seconds", 120.0)) * n as f64 / self.pillars.len().max(1) as f64
    }

    fn advance(&mut self, now: f64) {
        let dt = (now - self.last).max(0.0);
        self.last = now;
        if self.done || self.pillars.is_empty() {
            return;
        }
        self.progress = (self.progress + dt * self.rate()).min(100.0);
    }

    fn pillar_of(&self, key: SlotKey) -> Option<usize> {
        let fixed = self
            .plates
            .iter()
            .find(|(k, _)| *k == key)
            .and_then(|(_, f)| *f);
        if let Some(i) = self.pillars.iter().position(|p| p.monitor == Some(key)) {
            return Some(i);
        }
        if let Some(fx) =
            fixed.filter(|f| *f < self.pillars.len() && self.pillars[*f].monitor.is_none())
        {
            return Some(fx);
        }
        let reserved: Vec<usize> = self.plates.iter().filter_map(|(_, f)| *f).collect();
        self.pillars
            .iter()
            .enumerate()
            .position(|(i, p)| p.monitor.is_none() && !reserved.contains(&i))
    }

    /// `event`: "sense", "player_death", "squad_wiped".
    pub fn on_sense(&mut self, ch: &SenseChange, now: f64, known: &dyn Fn(SlotKey) -> i64) {
        if self.done {
            return;
        }
        self.advance(now);
        self.confirm_wipes(now);
        let key = ch.key;
        if !self.plates.iter().any(|(k, _)| *k == key) {
            let st = self.sense.entry(key).or_default();
            st.extend(ch.after.iter());
            let after = st.clone();
            self.praetorian_sense(key, &after, now);
            self.actor_death(key, &after, now);
            return;
        }
        let count = ch.after.get(&MONITOR_COUNT).copied().unwrap_or(0.0) as i64;
        let was = ch.before.get(&MONITOR_COUNT).copied().unwrap_or(0.0) as i64;
        self.counts.insert(key, count);
        if count >= 1 && was < 1 {
            self.held(key, now, known);
        } else if count < 1 && was >= 1 {
            self.log("plate_left").push(("plate", key_text(&key)));
        }
        self.near_check(now);
    }

    pub fn on_player_death(&mut self, now: f64, known: &dyn Fn(SlotKey) -> i64) {
        if self.done {
            return;
        }
        self.advance(now);
        self.confirm_wipes(now);
        let radius = f(&self.spec, "player_death_radius", 20.0);
        for i in 0..self.pillars.len() {
            let p = &self.pillars[i];
            if p.pr_live && p.distance.is_some_and(|d| d <= radius) {
                self.remove(i, now, "player_death", known);
            }
        }
    }

    pub fn on_squad_wiped(&mut self, key: SlotKey, now: f64) {
        if self.done {
            return;
        }
        self.advance(now);
        self.confirm_wipes(now);
        let confirm = self.confirm();
        let solo = self.solo();
        for i in 0..self.pillars.len() {
            let p = &self.pillars[i];
            let squad = key_of(&Self::pr_spec(p), "squad");
            let live = if solo {
                p.pr_live
            } else {
                p.deadline.is_some() || p.alive.unwrap_or(0) != 0
            };
            if squad != Some(key) || !live {
                continue;
            }
            if confirm <= 0.0 {
                self.killed(i, key, now, None);
            } else if self.pillars[i].wipe_at.is_none() {
                let g = self.sense.get(&key).and_then(|s| s.get(&0)).copied();
                let p = &mut self.pillars[i];
                p.wipe_at = Some(now);
                p.wipe_generation = g;
                p.wipe_actor = false;
                self.log("praetorian_wipe_seen")
                    .push(("pillar", i.to_string()));
            }
        }
    }

    fn killed(&mut self, i: usize, key: SlotKey, now: f64, wiped: Option<f64>) {
        let at = wiped.unwrap_or(now);
        let solo_live = self.pillars[i].pr_live;
        {
            let p = &mut self.pillars[i];
            p.wipe_at = None;
            p.wipe_generation = None;
            p.wipe_actor = false;
        }
        if solo_live {
            self.gone(i, at);
            self.log("praetorian_killed")
                .push(("pillar", i.to_string()));
        } else if self.pillars[i].deadline.is_some()
            || self.pillars[i].alive.unwrap_or(0) != 0
            || wiped.is_some()
        {
            let p = &mut self.pillars[i];
            p.deadline = None;
            p.alive = Some(0);
            self.log("praetorian_killed")
                .push(("squad", key_text(&key)));
        }
    }

    fn confirm_wipes(&mut self, now: f64) {
        let confirm = self.confirm();
        for i in 0..self.pillars.len() {
            if let Some(w) = self.pillars[i].wipe_at {
                if now - w >= confirm {
                    let k = key_of(&Self::pr_spec(&self.pillars[i]), "squad")
                        .or_else(|| key_of(&Self::pr_spec(&self.pillars[i]), "actor"));
                    if let Some(k) = k {
                        self.killed(i, k, now, Some(w));
                    }
                }
            }
        }
    }

    fn praetorian_sense(&mut self, key: SlotKey, after: &BTreeMap<u32, f64>, now: f64) {
        for i in 0..self.pillars.len() {
            if key_of(&Self::pr_spec(&self.pillars[i]), "squad") != Some(key) {
                continue;
            }
            if let Some(d) = after.get(&0x10) {
                self.pillars[i].distance = Some(*d);
            }
            if let Some(a) = after.get(&0xC) {
                self.pillars[i].alive = Some(*a as i64);
            }
            let p = &self.pillars[i];
            if p.wipe_at.is_some() && !p.wipe_actor && after.get(&0xC).is_some_and(|a| *a >= 1.0) {
                let g = after.get(&0);
                if let (Some(wg), Some(g)) = (p.wipe_generation, g) {
                    if *g > wg {
                        let w = p.wipe_at;
                        self.killed(i, key, now, w);
                        continue;
                    }
                }
                let p = &mut self.pillars[i];
                p.wipe_at = None;
                p.wipe_generation = None;
                self.log("praetorian_wipe_withdrawn")
                    .push(("pillar", i.to_string()));
            }
            self.near_check(now);
        }
    }

    fn actor_death(&mut self, key: SlotKey, after: &BTreeMap<u32, f64>, now: f64) {
        if !json::truthy(self.spec.get("actor_death")) {
            return;
        }
        let Some(dead) = after.get(&ACTOR_DEAD).copied() else {
            return;
        };
        let confirm = self.confirm();
        let solo = self.solo();
        for i in 0..self.pillars.len() {
            let pr = Self::pr_spec(&self.pillars[i]);
            if key_of(&pr, "actor") != Some(key) {
                continue;
            }
            let squad = key_of(&pr, "squad").unwrap_or(key);
            let p = &self.pillars[i];
            let live = if solo {
                p.pr_live
            } else {
                p.deadline.is_some() || p.alive.unwrap_or(0) != 0
            };
            if dead != 0.0 {
                if !live || p.wipe_at.is_some() {
                    continue;
                }
                if confirm <= 0.0 {
                    self.killed(i, squad, now, None);
                } else {
                    let g = self.sense.get(&key).and_then(|s| s.get(&0)).copied();
                    let p = &mut self.pillars[i];
                    p.wipe_at = Some(now);
                    p.wipe_generation = g;
                    p.wipe_actor = true;
                    self.log("praetorian_wipe_seen")
                        .push(("via", "actor Sense +0x30".into()));
                }
            } else if p.wipe_at.is_some() && p.wipe_actor {
                let p = &mut self.pillars[i];
                p.wipe_at = None;
                p.wipe_generation = None;
                p.wipe_actor = false;
                self.log("praetorian_wipe_withdrawn")
                    .push(("via", "actor Sense +0x30".into()));
            }
        }
    }

    fn near_check(&mut self, now: f64) {
        if self.capture_mode() != "near" {
            return;
        }
        let radius = f(&self.spec, "capture_radius", 12.0);
        let after = f(&self.spec, "capture_after", 30.0);
        for i in 0..self.pillars.len() {
            let p = &self.pillars[i];
            if p.state != "active" || p.deadline.is_some() || !p.placed {
                continue;
            }
            let on_plate = p
                .monitor
                .and_then(|m| self.counts.get(&m))
                .copied()
                .unwrap_or(0)
                >= 1;
            if on_plate && p.distance.is_some_and(|d| d <= radius) && p.alive != Some(0) {
                self.pillars[i].deadline = Some(now + after);
                self.log("praetorian_at_plate")
                    .push(("pillar", i.to_string()));
            }
        }
    }

    fn held(&mut self, key: SlotKey, now: f64, _known: &dyn Fn(SlotKey) -> i64) {
        let Some(i) = self.pillar_of(key) else {
            self.log("plate_extra").push(("plate", key_text(&key)));
            return;
        };
        if self.pillars[i].state == "active" {
            self.log("plate_reheld").push(("pillar", i.to_string()));
            return;
        }
        let esc_every = self
            .spec
            .get("escorts")
            .and_then(|e| e.get("every"))
            .map(json::float)
            .unwrap_or(Some(45.0));
        let nxt = if self.solo() {
            let mut first = now + f(&self.spec, "praetorian_delay", 45.0);
            if let Some(g) = self.pillars[i].pr_gone_at {
                first = first.max(g + f(&self.spec, "praetorian_every", 120.0));
            }
            (!self.pillars[i].pr_live).then_some(first)
        } else {
            Some(now + f(&self.spec, "praetorian_every", 90.0))
        };
        {
            let p = &mut self.pillars[i];
            p.state = "active";
            p.monitor = Some(key);
            p.deadline = None;
            p.next_escort = esc_every.filter(|e| *e != 0.0).map(|e| now + e);
            p.next_praetorian = nxt;
        }
        let rows = match key_of(&self.pillars[i].spec, "object") {
            Some(o) => vec![self.device_row(o, 1.0)],
            None => Vec::new(),
        };
        self.act(format!("spire:plate:{i}"), rows, "plate_on");
        let prog = self
            .spec
            .get("progress")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if self.next_sequence.is_none() {
            self.next_sequence = Some(now + f(&prog, "sequence_every", 30.0));
        }
        if self.next_message.is_none() && !self.messages.is_empty() {
            let m = self
                .spec
                .get("messages")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            self.next_message = Some(now + f(&m, "every", 20.0));
        }
        let seqs: Vec<SlotKey> = self
            .spec
            .get("on_plate_sequences")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(slot_key)
            .collect();
        for (j, seq) in seqs.into_iter().enumerate() {
            let serial = self.message_serials.get(&seq).copied().unwrap_or(0) + 1;
            self.message_serials.insert(seq, serial);
            self.act(
                format!("spire:plate_message:{i}:{j}"),
                vec![Self::sequence_row(seq, serial)],
                "message",
            );
        }
        let active = self.active();
        let l = self.log("plate_on");
        l.push(("plate", key_text(&key)));
        l.push(("pillar", i.to_string()));
        l.push(("active", active.to_string()));
    }

    fn gone(&mut self, i: usize, now: f64) {
        let every = f(&self.spec, "praetorian_every", 120.0);
        let p = &mut self.pillars[i];
        p.pr_live = false;
        p.pr_gone_at = Some(now);
        p.alive = Some(0);
        p.distance = None;
        p.wipe_at = None;
        p.wipe_generation = None;
        p.next_praetorian = (p.state == "active").then_some(now + every);
    }

    fn removal_rows(
        &mut self,
        pr: &Map<String, Value>,
        known: &dyn Fn(SlotKey) -> i64,
    ) -> Vec<Value> {
        if let Some(actor) = key_of(pr, "actor") {
            let g = self.gen(actor, known(actor));
            return vec![
                json!({"slot": slot_json(&actor), "builder": "actor", "args": {"generation": g, "spawn": false, "mode": 0}}),
            ];
        }
        if let Some(squad) = key_of(pr, "squad") {
            let cells = pr
                .get("cells")
                .and_then(Value::as_array)
                .map_or(1, Vec::len);
            let g = self.gen(squad, known(squad));
            let mut e = Map::new();
            e.insert("seed".into(), json!(false));
            let (value, _p) = sandbox::squad_value(&squad, &e, g, &vec![0; cells], &[]);
            return vec![
                json!({"slot": slot_json(&squad), "auth": "8080071E", "has_sense": true, "value": value}),
            ];
        }
        Vec::new()
    }

    fn remove(&mut self, i: usize, now: f64, why: &str, known: &dyn Fn(SlotKey) -> i64) {
        let pr = Self::pr_spec(&self.pillars[i]);
        let rows = self.removal_rows(&pr, known);
        self.act(
            format!("spire:praetorian_remove:{i}"),
            rows,
            "praetorian_removed",
        );
        self.gone(i, now);
        let l = self.log("praetorian_removed");
        l.push(("pillar", i.to_string()));
        l.push(("why", why.into()));
    }

    fn solo_tick(&mut self, now: f64, known: &dyn Fn(SlotKey) -> i64) {
        let after = f(&self.spec, "capture_after", 75.0);
        let solo_capture = self.capture_mode() == "solo";
        for i in 0..self.pillars.len() {
            let p = &self.pillars[i];
            let on_plate = p
                .monitor
                .and_then(|m| self.counts.get(&m))
                .copied()
                .unwrap_or(0)
                >= 1;
            if p.state == "active"
                && p.pr_live
                && p.pr_placed_at.is_some_and(|t| now - t >= after)
                && p.wipe_at.is_none()
                && !on_plate
                && solo_capture
            {
                let pr = Self::pr_spec(p);
                self.pillars[i].state = "lost";
                self.pillars[i].next_escort = None;
                self.progress = (self.progress - f(&self.spec, "capture_penalty", 10.0)).max(0.0);
                let mut rows = match key_of(&self.pillars[i].spec, "object") {
                    Some(o) => vec![self.device_row(o, 0.0)],
                    None => Vec::new(),
                };
                rows.extend(self.removal_rows(&pr, known));
                self.act(format!("spire:plate:{i}"), rows, "plate_lost");
                self.gone(i, now);
                self.log("plate_lost").push(("pillar", i.to_string()));
            }
        }
        let mut live = self.pillars.iter().filter(|p| p.pr_live).count();
        let cap = self
            .spec
            .get("praetorian_cap")
            .and_then(json::int)
            .unwrap_or(1)
            .max(0) as usize;
        let mut due: Vec<(f64, usize)> = self
            .pillars
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                p.state == "active" && !p.pr_live && p.next_praetorian.is_some_and(|t| now >= t)
            })
            .map(|(i, p)| (p.next_praetorian.unwrap_or(now), i))
            .collect();
        due.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        for (_t, i) in due {
            if live >= cap {
                break;
            }
            let pr = Self::pr_spec(&self.pillars[i]);
            let (Some(squad), actor) = (key_of(&pr, "squad"), key_of(&pr, "actor")) else {
                continue;
            };
            let cells = if actor.is_none() {
                pr.get("cells").cloned().filter(|c| !c.is_null())
            } else {
                None
            };
            let mut entry = Map::new();
            entry.insert(
                "objective".into(),
                self.pillars[i]
                    .spec
                    .get("objective")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            entry.insert("i54".into(), pr.get("i54").cloned().unwrap_or(json!(1)));
            entry.insert(
                "task".into(),
                self.pillars[i]
                    .spec
                    .get("task")
                    .cloned()
                    .unwrap_or(json!(0)),
            );
            entry.insert("units".into(), cells.clone().unwrap_or(Value::Null));
            let mut row = self.squad_row(squad, &entry, known(squad));
            if let Some(ai) = self.spec.get("praetorian_ai_mode").and_then(json::int) {
                row["value"]["64"] = json!(ai); // +0x40
            }
            let mut rows = vec![row];
            if let Some(a) = actor {
                let g = self.gen(a, known(a));
                rows.push(json!({"slot": slot_json(&a), "builder": "actor", "args": {"generation": g, "spawn": true}}));
            }
            self.act(format!("spire:praetorian:{i}"), rows, "praetorian");
            let p = &mut self.pillars[i];
            p.pr_live = true;
            p.pr_placed_at = Some(now);
            p.next_praetorian = None;
            p.distance = None;
            p.alive = None;
            p.placed = true;
            live += 1;
            let l = self.log("praetorian");
            l.push(("pillar", i.to_string()));
            l.push(("squad", key_text(&squad)));
        }
    }

    pub fn tick(&mut self, now: f64, known: &dyn Fn(SlotKey) -> i64) {
        if self.done {
            return;
        }
        self.advance(now);
        self.confirm_wipes(now);
        let prog = self
            .spec
            .get("progress")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if self.capture_mode() == "off" {
            for p in self.pillars.iter_mut() {
                p.deadline = None;
            }
        }
        let esc = self
            .spec
            .get("escorts")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for i in 0..self.pillars.len() {
            if self.pillars[i].state != "active" {
                continue;
            }
            if self.pillars[i].deadline.is_some_and(|d| now >= d)
                && self.pillars[i].wipe_at.is_none()
            {
                let p = &mut self.pillars[i];
                p.state = "lost";
                p.deadline = None;
                p.next_escort = None;
                p.next_praetorian = None;
                self.progress = (self.progress - f(&self.spec, "capture_penalty", 10.0)).max(0.0);
                let rows = match key_of(&self.pillars[i].spec, "object") {
                    Some(o) => vec![self.device_row(o, 0.0)],
                    None => Vec::new(),
                };
                self.act(format!("spire:plate:{i}"), rows, "plate_lost");
                self.log("plate_lost").push(("pillar", i.to_string()));
                continue;
            }
            if self.pillars[i].next_escort.is_some_and(|t| now >= t) && !self.escorts.is_empty() {
                let mut k = self.escorts[self.escort_i % self.escorts.len()];
                self.escort_i += 1;
                let mut entry: Map<String, Value> = ["objective", "i54", "task", "units"]
                    .iter()
                    .filter_map(|n| esc.get(*n).map(|v| (n.to_string(), v.clone())))
                    .collect();
                if json::truthy(esc.get("per_pillar")) {
                    k = self.escorts[i % self.escorts.len()];
                    entry.insert(
                        "objective".into(),
                        self.pillars[i]
                            .spec
                            .get("objective")
                            .cloned()
                            .unwrap_or(Value::Null),
                    );
                    entry.insert(
                        "task".into(),
                        esc.get("task")
                            .or(self.pillars[i].spec.get("task"))
                            .cloned()
                            .unwrap_or(json!(0)),
                    );
                }
                let row = self.squad_row(k, &entry, known(k));
                self.act(
                    format!("spire:escort:{}", key_text(&k)),
                    vec![row],
                    "escort",
                );
                self.log("escort").push(("squad", key_text(&k)));
                self.pillars[i].next_escort = Some(now + f(&esc, "every", 45.0));
            }
            let pr = Self::pr_spec(&self.pillars[i]);
            if !self.solo() && self.pillars[i].next_praetorian.is_some_and(|t| now >= t) {
                if let Some(squad) = key_of(&pr, "squad") {
                    let mut entry = Map::new();
                    entry.insert(
                        "objective".into(),
                        self.pillars[i]
                            .spec
                            .get("objective")
                            .cloned()
                            .unwrap_or(Value::Null),
                    );
                    entry.insert("i54".into(), pr.get("i54").cloned().unwrap_or(json!(1)));
                    entry.insert(
                        "task".into(),
                        self.pillars[i]
                            .spec
                            .get("task")
                            .cloned()
                            .unwrap_or(json!(1)),
                    );
                    entry.insert("units".into(), Value::Null);
                    let mut rows = vec![self.squad_row(squad, &entry, known(squad))];
                    if let Some(a) = key_of(&pr, "actor") {
                        let g = self.gen(a, known(a));
                        rows.push(json!({"slot": slot_json(&a), "builder": "actor", "args": {"generation": g, "spawn": true}}));
                    }
                    self.act(format!("spire:praetorian:{i}"), rows, "praetorian");
                    let timer = self.capture_mode() == "timer";
                    let ca = f(&self.spec, "capture_after", 30.0);
                    let every = f(&self.spec, "praetorian_every", 90.0);
                    let p = &mut self.pillars[i];
                    p.deadline = timer.then_some(now + ca);
                    p.placed = true;
                    p.distance = None;
                    p.alive = None;
                    p.next_praetorian = Some(now + every);
                    self.log("praetorian").push(("squad", key_text(&squad)));
                }
            }
        }
        if self.solo() {
            self.solo_tick(now, known);
        }
        if self.next_praetorian_log.is_some_and(|t| now >= t) {
            self.next_praetorian_log = Some(now + f(&self.spec, "praetorian_log_every", 10.0));
            for i in 0..self.pillars.len() {
                if let Some(sq) = key_of(&Self::pr_spec(&self.pillars[i]), "squad") {
                    let alive = self
                        .sense
                        .get(&sq)
                        .and_then(|s| s.get(&0xC))
                        .map(|v| *v as i64);
                    let l = self.log("praetorian_sense");
                    l.push(("pillar", i.to_string()));
                    l.push(("alive", format!("{alive:?}")));
                }
            }
        }
        let spire = self
            .spec
            .get("spire_object")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(obj) = key_of(&spire, "object") {
            let step = Some(f(&spire, "step", 10.0))
                .filter(|s| *s != 0.0)
                .unwrap_or(10.0);
            let mark = (self.progress.min(100.0) / step).floor() as i64;
            if mark != self.spire_mark {
                self.spire_mark = mark;
                let value = ((mark as f64 * step / 100.0).min(1.0) * 1000.0).round() / 1000.0;
                let row = self.device_row(obj, value);
                self.act("spire:object".into(), vec![row], "spire_object");
                self.log("spire_object").push(("value", value.to_string()));
            }
        }
        let msg = self
            .spec
            .get("messages")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if !self.messages.is_empty() && self.next_message.is_some_and(|t| now >= t) {
            self.next_message = Some(now + f(&msg, "every", 20.0));
            if self.active() > 0 {
                let k = self.messages[self.message_i % self.messages.len()];
                self.message_i += 1;
                let serial = self.message_serials.get(&k).copied().unwrap_or(0) + 1;
                self.message_serials.insert(k, serial);
                self.act(
                    "spire:message".into(),
                    vec![Self::sequence_row(k, serial)],
                    "message",
                );
                self.log("message").push(("slot", key_text(&k)));
            }
        }
        if self.progress >= 100.0 {
            self.complete();
            return;
        }
        if let Some(objective) = key_of(&prog, "objective") {
            if now >= self.next_progress {
                self.next_progress = now + f(&prog, "every", 10.0);
                let pct = self.progress as i64;
                if pct != self.sent_progress {
                    self.sent_progress = pct;
                    self.act(
                        "spire:progress".into(),
                        vec![Self::objective_row(objective, 3, Some(pct))],
                        "progress",
                    );
                    self.log("progress").push(("percent", pct.to_string()));
                }
            }
        }
        if let Some(seq) = key_of(&prog, "sequence") {
            if self.next_sequence.is_some_and(|t| now >= t) {
                self.next_sequence = Some(now + f(&prog, "sequence_every", 30.0));
                if self.active() > 0 {
                    self.sequence_serial += 1;
                    let s = self.sequence_serial;
                    self.act(
                        "spire:sequence".into(),
                        vec![Self::sequence_row(seq, s)],
                        "sequence",
                    );
                    self.log("sequence")
                        .push(("serial", (s % 0xFF).to_string()));
                }
            }
        }
    }

    fn complete(&mut self) {
        self.done = true;
        self.progress = 100.0;
        let suc = self
            .spec
            .get("success")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut rows = Vec::new();
        if let Some(s) = key_of(&suc, "sequence") {
            rows.push(Self::sequence_row(s, 1));
        }
        let list = |k: &str| -> Vec<SlotKey> {
            suc.get(k)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(slot_key)
                .collect()
        };
        for k in list("off") {
            rows.push(Self::objective_row(k, 0, None));
        }
        for k in list("on") {
            rows.push(Self::objective_row(k, 3, None));
        }
        for k in list("devices") {
            let r = self.device_row(k, 1.0);
            rows.push(r);
        }
        let n = rows.len();
        self.act("spire:complete".into(), rows, "complete");
        self.log("complete").push(("rows", n.to_string()));
        if let Some(t) = suc
            .get("transfer")
            .filter(|t| t.get("bubble").is_some_and(|b| !b.is_null()))
        {
            self.actions.push(Action {
                name: "spire:transfer".into(),
                rows: Vec::new(),
                what: "transfer".into(),
                transfer: Some(t.clone()),
                beat: None,
            });
            self.log("transfer");
        }
    }

    /// seconds until `tick` has something to do (None = nothing)
    pub fn due(&self, now: f64) -> Option<f64> {
        if self.done {
            return None;
        }
        // (the Python listed next_progress / next_sequence even with no objective / sequence configured: those stay in the past
        // and due() was 0 for ever - a busy tick hidden by its tick interval; here only what tick() will move is a wake)
        let prog = self
            .spec
            .get("progress")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut times = Vec::new();
        if key_of(&prog, "objective").is_some() {
            times.push(self.next_progress);
        }
        let active = self.active() > 0;
        if active {
            if key_of(&prog, "sequence").is_some() {
                times.extend(self.next_sequence);
            }
            if !self.messages.is_empty() {
                times.extend(self.next_message);
            }
        }
        times.extend(self.next_praetorian_log);
        for p in &self.pillars {
            if p.state == "active" {
                times.extend(
                    [p.next_escort, p.next_praetorian, p.deadline]
                        .into_iter()
                        .flatten(),
                );
            }
            if let Some(w) = p.wipe_at {
                times.push(w + self.confirm());
            }
            if p.pr_live {
                if let Some(t) = p.pr_placed_at {
                    times.push(t + f(&self.spec, "capture_after", 30.0));
                }
            }
        }
        if active && !self.pillars.is_empty() && self.rate() > 0.0 {
            times.push(now + ((100.0 - self.progress) / self.rate()).max(0.0));
        }
        times
            .into_iter()
            .reduce(f64::min)
            .map(|t| (t - now).max(0.0))
    }

    /// the log lines and actions gathered since the last call
    pub fn take(&mut self) -> (Vec<LogNote>, Vec<Action>) {
        let logs = std::mem::take(&mut self.logs)
            .into_iter()
            .zip(std::mem::take(&mut self.pending))
            .map(|(n, fields)| fields.into_iter().fold(n, |n, (k, v)| n.s(k, v)))
            .collect();
        (logs, std::mem::take(&mut self.actions))
    }
}

fn key_of(m: &Map<String, Value>, k: &str) -> Option<SlotKey> {
    m.get(k).and_then(slot_key)
}

/// The running encounter of an instance (`Engine.__dict__["encounter"]`: one at a time; encounters.TYPES + the Vault handlers'
/// registered types).
pub enum Enc {
    Spire(Box<Spire>),
    /// "gaze" (encounters.Gaze) and "labyrinth" (vault_atheon_x360 Labyrinth)
    Gaze(Box<crate::spire_gaze::Gaze>),
    /// "stages" (encounters.Stages) and "well" (vault_well_x360 Well)
    Stages(Box<crate::vault_well::Stages>),
    /// "atheon" (vault_atheon_x360 Atheon)
    Atheon(Box<crate::vault_atheon::Atheon>),
}

impl Enc {
    pub fn bubble(&self) -> u8 {
        match self {
            Enc::Spire(s) => s.bubble,
            Enc::Gaze(g) => g.b.bubble,
            Enc::Stages(s) => s.b.bubble,
            Enc::Atheon(a) => a.b.bubble,
        }
    }

    pub fn done(&self) -> bool {
        match self {
            Enc::Spire(s) => s.done,
            Enc::Gaze(g) => g.b.done,
            Enc::Stages(s) => s.b.done,
            Enc::Atheon(a) => a.b.done,
        }
    }

    fn note(&self) -> &'static str {
        match self {
            Enc::Spire(_) => "vog_spire",
            Enc::Gaze(g) => g.b.note,
            Enc::Stages(s) => s.b.note,
            Enc::Atheon(a) => a.b.note,
        }
    }

    fn take(&mut self) -> (Vec<LogNote>, Vec<Action>) {
        match self {
            Enc::Spire(s) => s.take(),
            Enc::Gaze(g) => g.take(),
            Enc::Stages(s) => s.take(),
            Enc::Atheon(a) => a.take(),
        }
    }

    fn due(&self, now: f64) -> Option<f64> {
        match self {
            Enc::Spire(s) => s.due(now),
            Enc::Gaze(g) => g.due(now),
            Enc::Stages(s) => s.due(now),
            Enc::Atheon(a) => a.due(now),
        }
    }

    fn tick(&mut self, now: f64, known: &dyn Fn(SlotKey) -> i64) {
        match self {
            Enc::Spire(s) => s.tick(now, known),
            Enc::Gaze(g) => g.tick(now, known),
            Enc::Stages(s) => s.tick(now, known),
            Enc::Atheon(a) => a.tick(now, known),
        }
    }

    fn sense(&mut self, ch: &SenseChange, now: f64, known: &dyn Fn(SlotKey) -> i64) {
        match self {
            Enc::Spire(s) => s.on_sense(ch, now, known),
            Enc::Gaze(g) => g.on_sense(ch.key, &ch.before, &ch.after, now),
            Enc::Stages(s) => s.on_sense(ch.key, &ch.before, &ch.after, &ch.raw, now, known),
            Enc::Atheon(a) => a.on_sense(ch.key, &ch.after, cells_lost(&ch.raw), now),
        }
    }

    fn squad_wiped(&mut self, k: SlotKey, now: f64, known: &dyn Fn(SlotKey) -> i64) {
        match self {
            Enc::Spire(s) => s.on_squad_wiped(k, now),
            Enc::Gaze(g) => g.on_squad_wiped(k, now),
            Enc::Stages(s) => s.on_squad_wiped(k, now, known),
            Enc::Atheon(a) => a.on_squad_wiped(k, now),
        }
    }

    fn unit_kill(&mut self, now: f64) {
        if let Enc::Stages(s) = self {
            s.on_unit_kill(now);
        }
    }

    /// vault_well's hand-over of every client incident to a running Well
    fn incident(
        &mut self,
        d: &crate::vault_enc::IncDetail,
        now: f64,
        known: &dyn Fn(SlotKey) -> i64,
    ) {
        if let Enc::Stages(s) = self {
            if s.is_well() {
                s.on_incident(d, now, known);
            }
        }
    }

    fn player_death(&mut self, now: f64, known: &dyn Fn(SlotKey) -> i64) {
        if let Enc::Spire(s) = self {
            s.on_player_death(now, known);
        }
    }

    /// vault_checkpoint events raised since the last call (encounter, checkpoint)
    fn checkpoints(&mut self) -> Vec<(String, String)> {
        match self {
            Enc::Gaze(g) => std::mem::take(&mut g.checkpoints),
            Enc::Atheon(a) => std::mem::take(&mut a.checkpoints),
            Enc::Spire(_) | Enc::Stages(_) => Vec::new(),
        }
    }
}

/// Stages / Atheon `_member(raw, 0x18)` then member 4: the units lost per cell, summed (None when the row has none)
pub fn cells_lost(raw: &frontier_instance::Record) -> Option<i64> {
    use frontier_instance::Record;
    match raw.get(0x18)?.get(4)? {
        Record::List(l) => Some(
            l.iter()
                .flatten()
                .map(|r| match r {
                    Record::Int(i) => *i as i64,
                    Record::Real(f) => *f as i64,
                    _ => 0,
                })
                .sum(),
        ),
        _ => None,
    }
}

/// EC9 (vault_atheon_x360 ENCOUNTER_CLEARS): the Vault clears that are a boss_kill for every character of the party.
const ENCOUNTER_CLEARS: &[(&str, &str, &str)] = &[
    ("vog_spire", "complete", "spire"),
    ("vog_well", "complete", "well"),
    ("vog_labyrinth", "exit", "gorgons"),
];

pub struct Encounters {
    sh: Arc<Shared>,
    running: Option<Enc>,
    orders: Orders,
    sense_gen: BTreeMap<SlotKey, i64>,
    /// `xdr_vault_v3` (vault_atheon_x360: the labyrinth / atheon types, the EC9 clears, the members rule)
    v3: Option<Map<String, Value>>,
    /// vault_well_x360 RECENT: the client's trigger incidents (instance seconds, detail), the last 40
    recent: Vec<(f64, crate::vault_enc::IncDetail)>,
    /// the held Sense state (`sense_state`) Atheon's `poll` reads
    held: BTreeMap<SlotKey, crate::bus::Flat>,
    /// vault_atheon PORTAL: the characters a {"random" | "first": N, "tag"} transfer chose, by tag
    portal_tags: BTreeMap<String, Vec<i64>>,
    rng: crate::rng::Rng,
    /// (bubble, type) of the encounter blocks seen
    pub seen: Vec<(u8, String)>,
}

impl Encounters {
    pub fn new(sh: Arc<Shared>) -> Encounters {
        let seed = sh.seed;
        Encounters {
            v3: sh.vault_v3.clone(),
            sh,
            running: None,
            orders: Orders::default(),
            sense_gen: BTreeMap::new(),
            recent: Vec::new(),
            held: BTreeMap::new(),
            portal_tags: BTreeMap::new(),
            rng: crate::rng::Rng::new(seed ^ 0xA7E0_0000),
            seen: Vec::new(),
        }
    }

    pub fn spire(&self) -> Option<&Spire> {
        match &self.running {
            Some(Enc::Spire(s)) => Some(s),
            _ => None,
        }
    }

    pub fn running(&self) -> Option<&Enc> {
        self.running.as_ref()
    }

    /// `_encounter_event` for a beat: the bubble's sandbox beat starts its encounter.
    fn start(&mut self, b: &BeatFired, now: f64, api: &mut InstanceApi<'_>) {
        let Some(sd) = &self.sh.sandbox else { return };
        let prefix = format!("sandbox:{}:", self.sh.scenario);
        let Some(bubble) = b
            .name
            .strip_prefix(&prefix)
            .and_then(|r| r.parse::<u8>().ok())
        else {
            return;
        };
        let section = sandbox::bubble_section(&sd.doc, &self.sh.scenario, bubble as i64);
        let Some(mut spec) = section.get("encounter").and_then(Value::as_object).cloned() else {
            return;
        };
        if let Some(cur) = &self.running {
            // the running encounter stays unless the new one is another bubble's and the old is done or "replace"d
            if !(cur.bubble() != bubble && (cur.done() || json::truthy(spec.get("replace")))) {
                return;
            }
        }
        let kind = spec
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("spire")
            .to_string();
        self.seen.push((bubble, kind.clone()));
        if self.sh.settings.spire_actor_death && !spec.contains_key("actor_death") {
            spec.insert("actor_death".into(), Value::Bool(true));
        }
        let made = match kind.as_str() {
            "spire" => Some(Enc::Spire(Box::new(Spire::new(spec, bubble, now)))),
            "gaze" => Some(Enc::Gaze(Box::new(crate::spire_gaze::Gaze::new(
                spec, bubble, None,
            )))),
            "stages" => Some(Enc::Stages(Box::new(crate::vault_well::Stages::new(
                spec, bubble, now, None,
            )))),
            // vault_well_x360 registers "well" (the Vault layers always load it)
            "well" => {
                let recent: Vec<(f64, crate::vault_enc::IncDetail)> = self
                    .recent
                    .iter()
                    .map(|(t, d)| (now - t, d.clone()))
                    .collect();
                Some(Enc::Stages(Box::new(crate::vault_well::Stages::new(
                    spec,
                    bubble,
                    now,
                    Some((self.sh.well_start_phase.clone(), &recent)),
                ))))
            }
            "atheon" => self.v3.as_ref().map(|v3| {
                let mut a = crate::vault_atheon::Atheon::new(spec, bubble, v3);
                a.poll(&self.held, now);
                Enc::Atheon(Box::new(a))
            }),
            // registered by vault_atheon_x360's install (xdr_vault_v3); unregistered = encounters.make's None
            "labyrinth" => self.v3.as_ref().map(|v3| {
                Enc::Gaze(Box::new(crate::spire_gaze::Gaze::new(
                    spec,
                    bubble,
                    Some(v3),
                )))
            }),
            _ => {
                api.log(
                    LogNote::new("vog_spire_error")
                        .s(
                            "error",
                            format!("encounter type {kind:?} is not ported to the Rust server"),
                        )
                        .i("bubble", bubble as i64),
                );
                None
            }
        };
        if let Some(m) = made {
            self.running = Some(m);
        }
    }

    /// vault_atheon_x360 `resolve_members`: {"random" | "first": N [, "tag"]} -> N live members' characters (random: a shuffle, first:
    /// the lowest member indices), remembered under the tag; {"tag"} -> the remembered ones, else "all".
    fn resolve_members(&mut self, members: &Value, api: &mut InstanceApi<'_>) -> Value {
        let tag = members
            .get("tag")
            .and_then(Value::as_str)
            .map(str::to_string);
        let n = members.get("random").or(members.get("first"));
        let Some(n) = n else {
            return match tag
                .and_then(|t| self.portal_tags.get(&t).cloned())
                .filter(|l| !l.is_empty())
            {
                Some(l) => json!(l),
                None => json!("all"),
            };
        };
        let mut pool: Vec<(u8, i64)> = api
            .view()
            .members()
            .iter()
            .map(|m| (m.index, m.identity.character_id))
            .collect();
        pool.sort();
        if members.get("random").is_some() {
            for i in (1..pool.len()).rev() {
                let j = self.rng.below(i + 1);
                pool.swap(i, j);
            }
        }
        let n = json::int(n).filter(|x| *x != 0).unwrap_or(1).max(1) as usize;
        let chosen: Vec<i64> = pool.iter().take(n.min(pool.len())).map(|p| p.1).collect();
        if let Some(t) = tag {
            self.portal_tags.insert(t, chosen.clone());
        }
        if chosen.is_empty() {
            json!("all")
        } else {
            json!(chosen)
        }
    }

    fn flush(&mut self, api: &mut InstanceApi<'_>) {
        let Some(enc) = self.running.as_mut() else {
            return;
        };
        let note = enc.note();
        let (logs, actions) = enc.take();
        let checkpoints = enc.checkpoints();
        let now_ms = api.now();
        let due = enc.due(now_ms as f64 / 1000.0);
        let party: Vec<i64> = api
            .view()
            .members()
            .iter()
            .map(|m| m.identity.character_id)
            .collect();
        for n in logs {
            // EC9: a Vault clear is a boss_kill for every character of the party (only with xdr_vault_v3, as its wrapper)
            if self.v3.is_some() {
                let what = n.fields.iter().find_map(|(k, v)| match (k, v) {
                    (&"what", frontier_instance::LogValue::S(s)) => Some(s.clone()),
                    _ => None,
                });
                if note == "vog_atheon" && what.as_deref() == Some("complete") {
                    api.log(
                        LogNote::new("ah_activity_complete")
                            .s("scenario", self.sh.scenario.clone())
                            .s("boss", "atheon")
                            .l("characters", party.clone()),
                    );
                    for c in &party {
                        api.publish(crate::cosmo::custom_event(
                            "boss_kill",
                            json!({"character_id": c, "boss": "atheon", "area": "vault_of_glass", "scenario": self.sh.scenario}),
                        ));
                        api.publish(crate::cosmo::custom_event(
                            "activity_complete",
                            json!({"character_id": c, "activity": 121, "scenario": self.sh.scenario}),
                        ));
                    }
                }
                if let Some((_, _, boss)) = ENCOUNTER_CLEARS
                    .iter()
                    .find(|(nn, w, _)| *nn == note && Some(*w) == what.as_deref())
                {
                    for c in &party {
                        api.publish(crate::cosmo::custom_event(
                            "boss_kill",
                            json!({"character_id": c, "boss": boss, "area": "vault_of_glass", "scenario": self.sh.scenario}),
                        ));
                    }
                    api.log(
                        LogNote::new("vault_v3")
                            .s("what", "vault_clear")
                            .s("encounter", *boss)
                            .l("characters", party.clone()),
                    );
                }
            }
            api.log(n);
        }
        for (encounter, checkpoint) in checkpoints {
            api.publish(crate::cosmo::custom_event(
                "vault_checkpoint",
                json!({"encounter": encounter, "checkpoint": checkpoint, "scenario": self.sh.scenario}),
            ));
        }
        for a in actions {
            let mut extra = a.beat.clone();
            if let Some(mut t) = a.transfer {
                if t.get("members").is_none() {
                    t["members"] = json!("all");
                }
                if t["members"].is_object() {
                    t["members"] = self.resolve_members(&t["members"], api);
                }
                extra
                    .get_or_insert_with(Map::new)
                    .insert("transfer".into(), t);
            }
            api.raise_any(
                RUN_BEAT,
                Arc::new(RunBeat {
                    name: a.name,
                    rows: a.rows,
                    delay_ms: 0,
                    why: "spire".into(),
                    see: Some(format!("R236 spire encounter: {}", a.what)),
                    extra,
                }),
            );
        }
        match due {
            Some(d) => api.schedule_at(TICK, now_ms + (d * 1000.0).ceil() as Millis),
            None => api.cancel(TICK),
        }
    }
}

impl Feature for Encounters {
    fn name(&self) -> &'static str {
        "encounters"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        let now = api.now() as f64 / 1000.0;
        match ev {
            InstanceEvent::RowsSent { rows, .. } => {
                for r in rows.iter() {
                    self.orders.note(r);
                }
                return;
            }
            InstanceEvent::Timer { key } if *key == TICK => {
                let orders = &self.orders;
                let sense_gen = &self.sense_gen;
                let known = |k: SlotKey| {
                    orders
                        .generation(&k)
                        .unwrap_or(0)
                        .max(sense_gen.get(&k).copied().unwrap_or(0))
                };
                if let Some(e) = self.running.as_mut() {
                    if let Enc::Atheon(a) = e {
                        a.poll(&self.held, now);
                    }
                    e.tick(now, &known);
                }
            }
            InstanceEvent::Incident { incident, .. } => {
                let names: Vec<String> = incident
                    .records
                    .iter()
                    .flat_map(|r| self.sh.words.names(r))
                    .collect();
                let orders = &self.orders;
                let sense_gen = &self.sense_gen;
                let known = |k: SlotKey| {
                    orders
                        .generation(&k)
                        .unwrap_or(0)
                        .max(sense_gen.get(&k).copied().unwrap_or(0))
                };
                // per record, as `_script_event("incident", ...)`: vault_well's hand-over first, then `_encounter_event`
                let mut slots = crate::incident::incident_slots(&incident.data, &self.sh.slots);
                for s in &incident.slots {
                    if !slots.contains(s) {
                        slots.push(*s);
                    }
                }
                let data_hex: String = incident.data.iter().map(|b| format!("{b:02x}")).collect();
                for (i, record) in incident.records.iter().enumerate() {
                    let rn = self.sh.words.names(record);
                    let mut s = slots.clone();
                    if i == 0 && rn.iter().any(|n| n == "trigger") {
                        if let Some(t) = crate::incident::trigger_slot(&incident.data) {
                            if !s.contains(&t) {
                                s.insert(0, t);
                            }
                        }
                    }
                    let d = crate::vault_enc::IncDetail {
                        ints: record.iter().map(|x| *x as i64).collect(),
                        names: rn.clone(),
                        slots: s,
                        data_hex: data_hex.clone(),
                    };
                    if rn.iter().any(|n| n == "trigger") {
                        self.recent.push((now, d.clone()));
                        let extra = self.recent.len().saturating_sub(40);
                        self.recent.drain(..extra);
                    }
                    if let Some(e) = self.running.as_mut().filter(|e| !e.done()) {
                        e.incident(&d, now, &known);
                    }
                    if rn.iter().any(|n| n == "unit_death") {
                        if let Some(e) = self.running.as_mut() {
                            e.unit_kill(now);
                        }
                    } else if rn.iter().any(|n| n == "player_death") {
                        if let Some(e) = self.running.as_mut() {
                            e.player_death(now, &known);
                        }
                    }
                }
                let _ = names;
            }
            InstanceEvent::Custom { .. } => {
                if let InstanceEvent::Custom { topic, .. } = ev {
                    if topic == crate::vault_spine::SPIRE_DONE {
                        // vault_spine `_restore`: a Spire still waiting in bubble 28 is not played again
                        if let Some(Enc::Spire(s)) = self.running.as_mut() {
                            if s.bubble == 28 && !s.done {
                                s.done = true;
                            }
                        }
                        return;
                    }
                }
                if let Some((BEAT, b)) = ev.payload::<BeatFired>() {
                    self.start(b, now, api);
                } else if let Some((SENSE, ch)) = ev.payload::<SenseChange>() {
                    if let Some(g) = ch.after.get(&0) {
                        self.sense_gen.insert(ch.key, *g as i64);
                    }
                    self.held.insert(ch.key, ch.after.clone());
                    let orders = &self.orders;
                    let sense_gen = &self.sense_gen;
                    let known = |k: SlotKey| {
                        orders
                            .generation(&k)
                            .unwrap_or(0)
                            .max(sense_gen.get(&k).copied().unwrap_or(0))
                    };
                    if let Some(e) = self.running.as_mut() {
                        e.sense(ch, now, &known);
                    }
                } else if let Some((SQUAD_WIPED, k)) = ev.payload::<SquadKill>() {
                    let orders = &self.orders;
                    let sense_gen = &self.sense_gen;
                    let known = |k: SlotKey| {
                        orders
                            .generation(&k)
                            .unwrap_or(0)
                            .max(sense_gen.get(&k).copied().unwrap_or(0))
                    };
                    if let Some(e) = self.running.as_mut() {
                        e.squad_wiped(k.slot, now, &known);
                    }
                } else {
                    return;
                }
            }
            _ => return,
        }
        self.flush(api);
    }
}
