//! The defend event on an instance (cosmo_defend_x360 `link_tick` / `_tick_one` / `EngineEnv` / the `_sandbox_file_beats` wrapper;
//! squad_objectives `place` / `here` / `settled`): one [`Runner`] per instance for `xdr_cosmo_defend` when the scenario is its
//! own, ticked by ONE feature timer every `tick_s` while the instance has members (the Python: every link's tick, throttled
//! to tick_s per instance). The env:
//! - present / settled: the members spawned in the event's bubble (`here` = the bubble of the last snapshot, else the reported
//!   one), settled = spawned 10 s ago and `settle_s` in that bubble (the first moment the tick saw it there);
//! - place / clear: the script's placements (bus PlaceSquads / ClearSquads: objective rows first, a new generation each,
//!   respawn never);
//! - hud / sequence: run-time beats ("defend:hud", "sequence:defend-s-N" with the sequence builder, serial per slot);
//! - alive: the squad's alive count (+0xC) from the clients' Sense rows;
//! - reward / emit / notice / waypoint: world events for the WorldServer (`defend_reward`: the first table its loot config has,
//!   rolls times) and the notice hub (`notice_show`, `notice_waypoint`) - X2's / X1's consumers;
//! - form (`after.form`, `after.delay_s` after the end while a member is present): the script's sandbox_ctl `spawn <bubble> <form>`
//!   as an instance command ([`instance_command`], Y11; the Python's `_command_spawn`).
//!
//! Other configurations ("mode": the loot cave's and THE CHAIN's runners) are not ported yet.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use frontier_instance::{
    Command, Feature, InstanceApi, InstanceEvent, LinkId, LogNote, Millis, Notice, OpaqueValue,
    Record, SlotKey, WorldEvent,
};
use serde_json::{json, Map, Value};

use crate::bus::{
    ClearSquads, PlaceSquads, SenseChange, CLEAR_SQUADS, PLACE_SQUADS, RUN_BEAT, SENSE,
};
use crate::bus::{RunBeat, SquadPlace};
use crate::cosmo::custom_event;
use crate::defend::{config, Env, Phase, Runner};
use crate::json as js;
use crate::sandbox::{base_name, OwnRespawn};
use crate::slots::{key_text, slot_key};
use crate::Shared;

const TICK: u64 = 1;
const SPAWN_SETTLE_MS: Millis = 10_000;

/// The topic of a command a feature sends to its own instance: the host actor runs it as `Input::Command` right after the
/// current event (frontier-host raid.rs `LOOPBACK` / `loopback_command`; tests/defend_after.rs there checks they agree).
pub const INSTANCE_COMMAND: &str = "instance_command";

/// A [`Command`] for this instance's own features (frontier-host raid.rs `loopback`, which this crate cannot call).
pub fn instance_command(c: Command) -> WorldEvent {
    WorldEvent::Custom {
        topic: INSTANCE_COMMAND.into(),
        data: Record::Other(OpaqueValue(Arc::new(c))),
    }
}

/// The defend configurations this instance runs (`configs()`): `xdr_cosmo_defend` (key "xdr_defend", mode-less) first, then
/// the registered events by key - THE LOOT CAVE (`xdr_cosmo_cave_event`, mode "cave", key "xdr_defend:cosmo:loot_cave", with
/// cosmo_roam's "cave" feature) - each when its scenario is this one. Other modes (THE CHAIN's "hold") are not ported.
pub fn defend_configs(
    settings: &Map<String, Value>,
    scenario: &str,
) -> Vec<(String, Map<String, Value>)> {
    let base = base_name(scenario);
    let mine = |c: &Map<String, Value>| c.get("scenario").and_then(Value::as_str) == Some(base);
    let mut out = Vec::new();
    if let Some(c) = settings.get("xdr_cosmo_defend").and_then(config) {
        if c.get("mode").is_none_or(Value::is_null) && mine(&c) {
            out.push(("xdr_defend".to_string(), c));
        }
    }
    let cave_on = crate::cosmo::CosmoCfg::from_settings(settings).is_some_and(|c| c.has("cave"));
    if let Some(c) = settings.get("xdr_cosmo_cave_event").and_then(config) {
        if cave_on && c.get("mode").and_then(Value::as_str) == Some("cave") && mine(&c) {
            out.push(("xdr_defend:cosmo:loot_cave".to_string(), c));
        }
    }
    // CROTA-E1 / CHAIN-2 moon_events_x360 `install_event("moon:<key>")`: every event of xdr_moon_events (the shared overrides applied),
    // THE CHAIN in mode "hold", the Hellmouth defend in the plain waves
    for (key, raw) in moon_events(settings.get("xdr_moon_events")) {
        if let Some(c) = config(&raw) {
            if mine(&c) {
                out.push((format!("xdr_defend:{key}"), c));
            }
        }
    }
    out
}

/// moon_events_x360 `events_of`: {"moon:<key>": the event's configuration with every top-level key other than enabled / events /
/// _what laid over it, "enabled" true, "id" defaulting to the key}; empty when the setting is off.
pub fn moon_events(raw: Option<&Value>) -> Vec<(String, Value)> {
    let Some(r) = raw
        .and_then(Value::as_object)
        .filter(|r| js::truthy(r.get("enabled")))
    else {
        return Vec::new();
    };
    let shared: Vec<(&String, &Value)> = r
        .iter()
        .filter(|(k, _)| !["enabled", "events", "_what"].contains(&k.as_str()))
        .collect();
    let mut out = Vec::new();
    for (key, ev) in r
        .get("events")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let Some(e) = ev.as_object() else { continue };
        if e.get("enabled") == Some(&Value::Bool(false)) {
            continue;
        }
        let mut c = e.clone();
        for (k, v) in &shared {
            c.insert((*k).clone(), (*v).clone());
        }
        c.insert("enabled".into(), Value::Bool(true));
        c.entry("id").or_insert_with(|| Value::String(key.clone()));
        out.push((format!("moon:{key}"), Value::Object(c)));
    }
    out
}

/// The `_sandbox_file_beats` wrapper: beat names the event switches off (the scenario's own pe_* beats).
pub fn beat_disabled(c: &Map<String, Value>, name: &str) -> bool {
    c.get("disable_beats")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|n| name.ends_with(&format!(":{n}")) || name.contains(&format!(":{n}:then")))
}

/// One configuration's event (`configs()`: the Cosmodrome's first, then the registered ones by key).
pub struct EventSlot {
    pub key: String,
    cfg: Map<String, Value>,
    runner: Runner,
    bubble: u8,
    /// warn / run at the last tick (announced as `infiltrate::DEFEND_PHASE`)
    up: bool,
}

/// CROTA-E1 `record_lost`: the units a squad's generation lost, and its last unit activity (+0x3C rows).
#[derive(Clone, Copy, Debug)]
struct Lost {
    gen: Option<i64>,
    lost: i64,
    t: Millis,
    act: Option<Millis>,
}

pub struct DefendFeature {
    sh: Arc<Shared>,
    events: Vec<EventSlot>,
    cur: usize,
    stream: Option<crate::cave::Stream>,
    lost: BTreeMap<SlotKey, Lost>,
    /// the host's latest order per squad: (generation, units asked)
    ordered: BTreeMap<SlotKey, (Option<i64>, i64, Vec<i64>)>,
    tick_ms: Millis,
    spawned_at: BTreeMap<LinkId, Millis>,
    mark: BTreeMap<LinkId, (u8, Millis)>,
    alive: BTreeMap<SlotKey, i64>,
    seq_serials: BTreeMap<SlotKey, i64>,
    serial: u64,
    /// Z1: the instance's infiltrate events that are up ("xdr_infil:<key>", from `infiltrate::INFIL_PHASE`)
    infil_up: BTreeSet<String>,
}

impl DefendFeature {
    pub fn new(
        sh: Arc<Shared>,
        configs: Vec<(String, Map<String, Value>)>,
        stream: Option<crate::cave::Stream>,
    ) -> DefendFeature {
        let tick_ms = configs
            .first()
            .and_then(|(_, c)| c.get("tick_s"))
            .and_then(js::float)
            .map_or(2_000, js::ms)
            .max(100);
        let events = configs
            .into_iter()
            .map(|(key, cfg)| EventSlot {
                key,
                bubble: cfg.get("bubble").and_then(js::int).unwrap_or(7) as u8,
                runner: Runner::new(cfg.clone()),
                up: false,
                cfg,
            })
            .collect();
        DefendFeature {
            sh,
            events,
            cur: 0,
            stream,
            lost: BTreeMap::new(),
            ordered: BTreeMap::new(),
            tick_ms,
            spawned_at: BTreeMap::new(),
            mark: BTreeMap::new(),
            alive: BTreeMap::new(),
            seq_serials: BTreeMap::new(),
            serial: 0,
            infil_up: BTreeSet::new(),
        }
    }

    pub fn phase(&self) -> Phase {
        self.events.first().map_or(Phase::Idle, |e| e.runner.phase)
    }

    /// the lost record of the squad's CURRENT generation (the one last ordered)
    fn lost_now(&self, k: &SlotKey) -> Option<Lost> {
        let gen = self.ordered.get(k).and_then(|o| o.0);
        self.lost
            .get(k)
            .copied()
            .filter(|r| gen.is_some() && r.gen == gen)
    }

    /// `record_lost`: a squad's Sense row (generation +0x0, units lost per cell +0x18 +0x4, unit activity +0x3C).
    fn record_lost(&mut self, ch: &SenseChange, now: Millis) {
        let v = &ch.raw;
        let g = v.int_at(&[0]);
        let mut rec = self.lost.get(&ch.key).copied().unwrap_or(Lost {
            gen: None,
            lost: 0,
            t: now,
            act: None,
        });
        let fresh = g.is_some() && g != rec.gen;
        if fresh {
            rec = Lost {
                gen: g,
                lost: 0,
                t: now,
                act: None,
            };
        }
        if v.get(0x3C).is_some() && !fresh {
            rec.act = Some(now);
        }
        if let Some(frontier_instance::Record::List(l)) = v.get(0x18).and_then(|c| c.get(4)) {
            let n: i64 = l
                .iter()
                .flatten()
                .filter_map(|x| match x {
                    frontier_instance::Record::Int(i) => Some(*i as i64),
                    _ => None,
                })
                .sum();
            if n != rec.lost {
                rec.lost = n;
                rec.t = now;
            }
        }
        self.lost.insert(ch.key, rec);
    }

    /// fr7_cave `event_active`: a cave-mode event in warn / run, or ended less than its stream_resume_s ago.
    fn cave_active(&self, now: Millis) -> bool {
        self.events.iter().any(|e| {
            e.cfg.get("mode").and_then(Value::as_str) == Some("cave")
                && (matches!(e.runner.phase, Phase::Warn | Phase::Run)
                    || e.runner.ended_at.is_some_and(|t| {
                        (now as f64 / 1000.0) - t
                            < e.cfg
                                .get("stream_resume_s")
                                .and_then(js::float)
                                .unwrap_or(0.0)
                    }))
        })
    }
}

struct Host<'a, 'b> {
    api: &'a mut InstanceApi<'b>,
    f: &'a mut DefendFeature,
}

impl Host<'_, '_> {
    fn cfg(&self, k: &str) -> Option<&Value> {
        self.f.events[self.f.cur].cfg.get(k)
    }

    fn here_members(&mut self) -> Vec<(LinkId, i64)> {
        let b = self.f.events[self.f.cur].bubble;
        self.api
            .view()
            .members()
            .into_iter()
            .filter(|m| m.spawned && m.entered_bubble.or(m.in_bubble) == Some(b))
            .map(|m| (m.link, m.identity.character_id))
            .collect()
    }

    fn note(&self) -> &'static str {
        match self.cfg("log_note").and_then(Value::as_str) {
            Some("cosmo_cave_event") => "cosmo_cave_event",
            _ => "cosmo_defend",
        }
    }
}

impl Env for Host<'_, '_> {
    fn present(&mut self) -> Vec<i64> {
        self.here_members().into_iter().map(|(_, c)| c).collect()
    }

    fn settled(&mut self) -> bool {
        let now = self.api.now();
        let settle = js::ms(self.cfg("settle_s").and_then(js::float).unwrap_or(12.0));
        let mut ok = false;
        for (link, _) in self.here_members() {
            let spawned = self.f.spawned_at.get(&link).copied();
            if spawned.is_none_or(|t| now.saturating_sub(t) < SPAWN_SETTLE_MS) {
                continue;
            }
            let e = self
                .f
                .mark
                .entry(link)
                .or_insert((self.f.events[self.f.cur].bubble, now));
            if e.0 != self.f.events[self.f.cur].bubble {
                *e = (self.f.events[self.f.cur].bubble, now);
            }
            if now.saturating_sub(e.1) >= settle {
                ok = true;
            }
        }
        ok
    }

    fn place(&mut self, specs: &[Value]) -> Vec<Value> {
        let source = self
            .cfg("source")
            .and_then(Value::as_str)
            .unwrap_or("steppes defend")
            .to_string();
        let (msg, out) = place_message(&self.f.sh, self.f.events[self.f.cur].bubble, specs, source);
        self.api.raise_any(PLACE_SQUADS, Arc::new(msg));
        out
    }

    fn alive(&mut self, squad: &str) -> Option<i64> {
        let k = slot_key(&json!(squad))?;
        let n = self.f.alive.get(&k).copied();
        if !js::truthy(self.cfg("count_lost")) || n.unwrap_or(0) > 0 {
            return n;
        }
        // CROTA-E1: a squad placed over its resident generation never counts its new units up; its living units are the units
        // asked minus the units lost while it shows activity within grace_s
        let Some(rec) = self.f.lost_now(&k) else {
            return n;
        };
        if rec.lost <= 0 && rec.act.is_none() {
            return n;
        }
        let asked = self.f.ordered.get(&k).map_or(0, |o| o.1);
        let rest = asked - rec.lost;
        let last = (if rec.lost > 0 { rec.t } else { 0 }).max(rec.act.unwrap_or(0));
        let grace = js::ms(self.cfg("grace_s").and_then(js::float).unwrap_or(40.0));
        Some(if rest > 0 && self.api.now().saturating_sub(last) < grace {
            rest
        } else {
            0
        })
    }

    /// CHAIN-2 `_lost` (any member's record of the squad's current generation; not gated by count_lost)
    fn lost(&mut self, squad: &str) -> Option<i64> {
        let k = slot_key(&json!(squad))?;
        self.f.lost_now(&k).map(|r| r.lost)
    }

    fn fought(&mut self, squad: &str) -> Option<bool> {
        if !js::truthy(self.cfg("count_lost")) {
            return None;
        }
        let k = slot_key(&json!(squad))?;
        Some(
            self.f
                .lost_now(&k)
                .is_some_and(|r| r.lost > 0 || r.act.is_some()),
        )
    }

    fn squad_table(&mut self, squads: &[String], table: &str, ttl_s: f64) {
        self.api.publish(custom_event(
            "squad_table",
            json!({"squads": squads, "table": table, "ttl_s": ttl_s, "source": self.cfg("id")}),
        ));
    }

    fn squad_table_drop(&mut self, squads: &[String]) {
        self.api
            .publish(custom_event("squad_table_drop", json!({"squads": squads})));
    }

    fn clear(&mut self, squads: &[String]) {
        let keys: Vec<SlotKey> = squads.iter().filter_map(|t| slot_key(&json!(t))).collect();
        self.api.raise_any(
            CLEAR_SQUADS,
            Arc::new(ClearSquads {
                bubble: self.f.events[self.f.cur].bubble,
                keys,
                why: self.note().into(),
            }),
        );
    }

    fn hud(&mut self, mut row: Value) {
        if !js::truthy(self.cfg("hud_sense")) {
            row["has_sense"] = json!(false);
        }
        let name = self
            .cfg("hud_beat")
            .and_then(Value::as_str)
            .unwrap_or("defend:hud")
            .to_string();
        self.api.raise_any(
            RUN_BEAT,
            Arc::new(RunBeat {
                name,
                rows: vec![row],
                delay_ms: 0,
                why: self.note().into(),
                see: Some("SP5: the defend event's HUD line".into()),
                extra: None,
            }),
        );
    }

    fn sequence(&mut self, slots: &[String]) {
        let mut rows = Vec::new();
        for t in slots {
            let Some(k) = slot_key(&json!(t)).filter(|k| k.kind == 5) else {
                continue;
            };
            let s = self.f.seq_serials.entry(k).or_insert(0);
            *s = (*s + 1) % 0xFF;
            rows.push(json!({"slot": {"bundle": format!("{:08X}", k.bundle), "type": 5, "index": k.index}, "builder": "sequence",
                             "args": {"start": "$time", "serial": *s}}));
        }
        self.f.serial += 1;
        self.api.raise_any(
            RUN_BEAT,
            Arc::new(RunBeat {
                name: format!("sequence:defend-s-{}", self.f.serial),
                rows,
                delay_ms: 0,
                why: "command".into(),
                see: Some("sequence command (R242)".into()),
                extra: None,
            }),
        );
    }

    /// `EngineEnv.form` = `Engine._command_spawn(cfg, log, mod, host, {"args": [bubble, name]})`: the sandbox_ctl `spawn <bubble>
    /// <form>` command of the script (a named form of the sandbox file as run-time beats, sandbox_ctl.rs `cmd_form`), run by a
    /// present member's link. It goes in as an instance command (the host actor runs it right after this event; frontier-host
    /// raid.rs `loopback` is the same event); its result is the script's `sandbox_result` line.
    fn form(&mut self, name: &str) {
        let note = self.note();
        let bubble = self.f.events[self.f.cur].bubble;
        let runner = self
            .here_members()
            .first()
            .map(|(_, c)| c.to_string())
            .unwrap_or_default();
        self.f.serial += 1;
        let serial = format!("defend-f-{}", self.f.serial);
        self.api.publish(instance_command(Command::Feature {
            name: "sandbox_ctl".into(),
            args: vec![runner, "spawn".into(), bubble.to_string(), name.to_string()],
        }));
        self.api.log(
            LogNote::new(note)
                .s("phase", "after")
                .s("form", name)
                .i("bubble", bubble as i64)
                .s("serial", serial),
        );
    }

    fn reward(&mut self, character: i64, tables: &Value, n: i64, tag: &str) -> Value {
        self.api.publish(custom_event(
            "defend_reward",
            json!({"character_id": character, "tables": tables, "rolls": n, "tag": tag}),
        ));
        tables.get(0).cloned().unwrap_or(Value::Null)
    }

    fn emit(&mut self, name: &str, fields: Value) {
        self.api.publish(custom_event(name, fields));
    }

    fn waypoint(&mut self, spec: &Value) {
        let chars = self.present();
        self.api.publish(custom_event(
            "notice_waypoint",
            json!({"character_ids": chars, "owner": self.cfg("waypoint").and_then(|w| w.get("id")).cloned(), "spec": spec,
                   "host_id": self.api.view().host_id()}),
        ));
    }

    fn notice(&mut self, title: &str, sub: &str, ttl_s: f64, countdown_s: Option<f64>) {
        if !js::truthy(self.cfg("notices")) {
            return;
        }
        let nid = self
            .cfg("notice_id")
            .and_then(Value::as_str)
            .unwrap_or("cosmo_defend")
            .to_string();
        let here: Vec<LinkId> = self.here_members().into_iter().map(|(l, _)| l).collect();
        for l in here {
            let Some(account_id) = self.api.view().member(l).map(|m| m.identity.account_id) else {
                continue;
            };
            // notice_x360.show_for per member present (id "cosmo_defend": NT's class "world")
            self.api.publish(WorldEvent::notice(Notice {
                account_id,
                nid: nid.clone(),
                title: title.into(),
                sub: sub.into(),
                countdown_s,
                ttl_s,
                cls: None,
                cancel: false,
            }));
        }
    }

    fn activity_time(&mut self) -> Option<i64> {
        Some(self.api.view().activity_time() as i64)
    }

    fn log(&mut self, fields: Value) {
        let note = self.note();
        let mut n = LogNote::new(note);
        if let Some(p) = fields.get("phase").and_then(Value::as_str) {
            n = n.s("phase", p);
        }
        if let Some(r) = fields.get("result").and_then(Value::as_str) {
            n = n.s("result", r);
        }
        self.api.log(n.s("fields", fields.to_string()));
    }
}

impl Feature for DefendFeature {
    fn name(&self) -> &'static str {
        "cosmo_defend"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::MemberJoined { .. } => {
                if !api.is_scheduled(TICK) {
                    api.schedule_in(TICK, self.tick_ms);
                }
            }
            InstanceEvent::Spawned { link, .. } => {
                self.spawned_at.entry(*link).or_insert(api.now());
            }
            InstanceEvent::MemberLeft { link, .. } => {
                self.spawned_at.remove(link);
                self.mark.remove(link);
            }
            InstanceEvent::Custom { topic, .. } if topic == SENSE => {
                if let Some((_, ch)) = ev.payload::<SenseChange>() {
                    if ch.key.kind == 1 {
                        if let Some(a) = ch.after.get(&0xC) {
                            self.alive.insert(ch.key, *a as i64);
                        }
                        let ch = ch.clone();
                        self.record_lost(&ch, api.now());
                    }
                }
            }
            InstanceEvent::Custom { topic, .. } if topic == crate::infiltrate::INFIL_PHASE => {
                if let Some((_, d)) = ev.payload::<crate::infiltrate::DefendPhase>() {
                    if d.up {
                        self.infil_up.insert(d.key.clone());
                    } else {
                        self.infil_up.remove(&d.key);
                    }
                }
            }
            InstanceEvent::RowsSent { rows, .. } => {
                for r in rows.iter().filter(|r| r.auth == crate::rows::SQUAD_AUTH) {
                    if let frontier_instance::RowBody::Value(v) = &r.body {
                        let cells: Option<Vec<i64>> = match v.get(0x2C).and_then(|w| w.get(4)) {
                            Some(frontier_instance::Record::List(l)) => Some(
                                l.iter()
                                    .flatten()
                                    .filter_map(|c| match c {
                                        frontier_instance::Record::Int(x) => Some(*x as i64),
                                        _ => None,
                                    })
                                    .collect(),
                            ),
                            _ => None,
                        };
                        let e = self.ordered.entry(r.slot).or_insert((None, 0, Vec::new()));
                        if let Some(g) = v.int_at(&[0x44]) {
                            e.0 = Some(g);
                        }
                        if let Some(c) = cells {
                            e.1 = c.iter().sum();
                            e.2 = c;
                        }
                    }
                }
            }
            InstanceEvent::Timer { key } if *key == TICK => {
                let now_s = api.now() as f64 / 1000.0;
                for i in 0..self.events.len() {
                    // one event at a time per instance ("hold": another event of this owner is up: another defend event, or
                    // moon_infiltrate's INFILTRATE THE COMPOUND, "xdr_infil:<key>" - Z1, the Python's `_tick_one` counts both)
                    let hold = !self.infil_up.is_empty()
                        || self.events.iter().enumerate().any(|(j, e)| {
                            j != i && matches!(e.runner.phase, Phase::Warn | Phase::Run)
                        });
                    self.cur = i;
                    let mut runner =
                        std::mem::replace(&mut self.events[i].runner, Runner::new(Map::new()));
                    runner.hold = hold;
                    {
                        let mut host = Host { api, f: self };
                        runner.tick(now_s, &mut host);
                    }
                    let up = matches!(runner.phase, Phase::Warn | Phase::Run);
                    let was = self.events[i].up;
                    self.events[i].runner = runner;
                    if up != was {
                        // moon_infiltrate's `busy`: another event of this owner is up in its bubble
                        self.events[i].up = up;
                        let e = &self.events[i];
                        api.raise_any(
                            crate::infiltrate::DEFEND_PHASE,
                            Arc::new(crate::infiltrate::DefendPhase {
                                key: e.key.clone(),
                                name: e
                                    .cfg
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                                scenario: e
                                    .cfg
                                    .get("scenario")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                                bubble: e.bubble as i64,
                                up,
                            }),
                        );
                    }
                }
                if self.stream.is_some() {
                    let held = self.cave_active(api.now());
                    let mut st = self.stream.take();
                    if let Some(st) = st.as_mut() {
                        st.tick(held, &self.sh, &self.ordered, &self.spawned_at, api);
                    }
                    self.stream = st;
                }
                if !api.view().members().is_empty() {
                    api.schedule_in(TICK, self.tick_ms);
                }
            }
            _ => {}
        }
    }
}

/// `squad_objectives.normalise` + `place`'s rows: specs {"squad", "cells", "objective", "task", "i54", "tasks", "n", "respawn"} ->
/// the script's [`PlaceSquads`] (objective rows first, one per objective) and what went out (squad, cells, objective, task).
pub fn place_message(
    sh: &Shared,
    bubble: u8,
    specs: &[Value],
    source: String,
) -> (PlaceSquads, Vec<Value>) {
    let mut objectives: Vec<(String, Value)> = Vec::new();
    let mut squads = Vec::new();
    let mut out = Vec::new();
    for sp in specs {
        let Some(key) = sp.get("squad").and_then(slot_key) else {
            continue;
        };
        let cells: Vec<i64> = js::one_or_many(sp.get("cells"))
            .iter()
            .filter_map(|x| js::int(x))
            .collect();
        let objective = sp.get("objective").and_then(slot_key).map(|k| key_text(&k));
        let task = sp.get("task").and_then(js::int).unwrap_or(0);
        let i54 = sp.get("i54").and_then(js::int).unwrap_or(1);
        let mut entry = Map::new();
        if let Some(o) = &objective {
            entry.insert("objective".into(), json!(o));
            entry.insert("task".into(), json!(task));
            entry.insert("i54".into(), json!(i54));
            if !objectives.iter().any(|(t, _)| t == o) {
                let n = sp.get("n").and_then(js::int).unwrap_or(1);
                let tasks: Vec<i64> = match sp.get("tasks").and_then(Value::as_array) {
                    Some(a) => a.iter().filter_map(js::int).collect(),
                    None => vec![n, n],
                };
                let ok = slot_key(&json!(o)).unwrap_or(key);
                let mut tv = Map::new();
                for (ix, t) in tasks.iter().enumerate() {
                    tv.insert(ix.to_string(), json!(t));
                }
                let has_sense = sh.slots.get(&ok).is_none_or(|s| s.sense.is_some());
                objectives.push((
                        o.clone(),
                        json!({"slot": {"bundle": format!("{:08X}", ok.bundle), "type": ok.kind, "index": ok.index},
                               "auth": format!("{:08X}", crate::rows::AI_OBJECTIVE_AUTH), "has_sense": has_sense,
                               "value": {"0": Value::Object(tv), "24": n}}),
                    ));
            }
        }
        squads.push(SquadPlace {
            key,
            cells: cells.clone(),
            entry,
            respawn: OwnRespawn::from_json(sp.get("respawn")),
        });
        out.push(json!({"squad": key_text(&key), "cells": cells, "objective": objective, "task": objective.as_ref().map(|_| task)}));
    }
    (
        PlaceSquads {
            bubble,
            objectives,
            squads,
            source,
        },
        out,
    )
}
