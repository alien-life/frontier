//! CROTA-E2 INFILTRATE THE COMPOUND (XeniaDestiny/server/handlers/moon_infiltrate_x360.py, setting `xdr_moon_infiltrate`, data
//! server/moon_infiltrate/compound.json): a Moon world event in Patrol the Moon's bubble 2. Idle until a member comes within
//! `approach_m` of the target (the members' `where` reads) or `first_after_s` after the first settle; then the bubble's own
//! population is paused, the compound's Fallen are placed on their routes' first waypoints and PATROL (a task change every
//! `dwell_s`, Python `random.Random(seed).uniform` draws), and a member must HOLD the target (`radius_m` / `dz_m`) for `hold_s` of
//! fresh reads; out of time = fail, nobody in the bubble = abandoned. The end: rewards (+ the holder's), public_event per
//! participant, the event's squads taken back and the bubble's own restored later.
//!
//! [`Runner`] is the Python's Runner behind [`InfilEnv`] (parity: tests/infiltrate.rs against fixtures/infiltrate_reference.json);
//! [`InfilFeature`] is the instance env. The `where` reads are the notice hub's (X1): world event "where_poll" {account_ids,
//! period_s, owner} asks for them, Command::Feature "where" [account_id, x, y, z] (or [account_id] = no body) brings them in.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use frontier_instance::{
    Feature, InstanceApi, InstanceEvent, LinkId, LogNote, Millis, Notice, SlotKey, WorldEvent,
};
use serde_json::{json, Map, Value};

use crate::bus::{
    ClearSquads, PauseBubble, RestoreBubble, Retask, SenseChange, CLEAR_SQUADS, PAUSE_BUBBLE,
    PLACE_SQUADS, RESTORE_BUBBLE, RETASK, SENSE,
};
use crate::cosmo::custom_event;
use crate::defend::round_n;
use crate::json as js;
use crate::rng::PyRandom;
use crate::slots::slot_key;
use crate::Shared;

pub const SETTING: &str = "xdr_moon_infiltrate";
pub const NOTE: &str = "moon_infiltrate";
/// `DEFAULT_DATA` (server/moon_infiltrate/compound.json beside handlers/), relative to the destiny_re root
pub const DEFAULT_DATA: &str = "../XeniaDestiny/server/moon_infiltrate/compound.json";
const NOTICE_START: f64 = 8.0;
const NOTICE_LOST: f64 = 3.0;
const NOTICE_REMIND: f64 = 4.0;
const NOTICE_END: f64 = 6.0;

fn defaults() -> Value {
    serde_json::from_str(DEFAULTS).unwrap_or(Value::Null)
}

const DEFAULTS: &str = r#"{"scenario": "moon_patrols_1", "bubble": 2, "id": "infiltrate_the_compound", "name": "INFILTRATE THE COMPOUND",
 "data": null, "target": null, "radius_m": 5.0, "dz_m": 4.0, "hold_s": 10.0, "stale_s": 2.5,
 "approach_m": 150.0, "first_after_s": 90.0, "settle_s": 12.0, "cooldown_s": 480.0, "timeout_s": 300.0, "abandon_s": 30.0,
 "tick_s": 1.0, "poll_s": 0.5, "idle_poll_s": 2.0, "where_timeout_s": 2.0,
 "dwell_s": [20.0, 32.0], "first_dwell_s": [24.0, 36.0], "respawn_s": 45.0, "pause_population": true,
 "end_clear_s": 6.0, "restore_after_s": 60.0, "remind_s": [60.0],
 "rolls": 1, "holder_rolls": 1, "tables": [["moon_chest"], ["fr2:cosmo_event", "event_complete", "squad_kill"]],
 "notice_id": "moon_infiltrate", "notice_cls": "world", "notices": true, "log_note": "moon_infiltrate", "source": "moon infiltrate",
 "area": "patrol", "seed": 22,
 "waypoint": {"label": "INFILTRATE", "sub": "hold {hold} s", "lift_m": 1.0, "ttl_s": 3.0}, "texts": {}}"#;

fn texts_default() -> Map<String, Value> {
    json!({"start": ["{name}", "Fallen hold the compound. Reach the marker."],
           "hold": ["HOLD THE POSITION", "Stay on the marker"],
           "lost": ["POSITION LOST", "Get back to the marker"],
           "remind": ["{name}", "{left} s left"],
           "complete": ["COMPOUND INFILTRATED", "The position is held."],
           "fail_time": ["{name}", "Failed. Out of time."],
           "abandoned": null})
    .as_object()
    .cloned()
    .unwrap_or_default()
}

fn f(c: &Map<String, Value>, k: &str) -> f64 {
    c.get(k).and_then(js::float).unwrap_or(0.0)
}

fn pair(v: Option<&Value>, default: (f64, f64)) -> (f64, f64) {
    let p = match v {
        Some(Value::Array(a)) if a.len() >= 2 => js::float(&a[0]).zip(js::float(&a[1])),
        Some(x) => js::float(x).map(|x| (x, x)),
        None => None,
    };
    let (lo, hi) = p.unwrap_or(default);
    (lo.min(hi), lo.max(hi))
}

/// `config`: the defaults under the data under the setting; None (not enabled / no target / no squads).
pub fn config(raw: &Value, data: Option<&Value>) -> Option<Map<String, Value>> {
    let r = raw.as_object()?;
    if !js::truthy(r.get("enabled")) {
        return None;
    }
    let null = Value::Null;
    let data = data.unwrap_or(&null);
    let mut c = defaults().as_object().cloned().unwrap_or_default();
    for k in ["scenario", "bubble", "target"] {
        if let Some(v) = data.get(k).filter(|v| !v.is_null()) {
            c.insert(k.into(), v.clone());
        }
    }
    for (k, v) in r {
        if !v.is_null() && k != "waypoint" {
            c.insert(k.clone(), v.clone());
        }
    }
    let wp = if r.get("waypoint") == Some(&Value::Bool(false)) {
        Value::Null
    } else {
        let mut w = defaults()["waypoint"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        for (k, v) in r
            .get("waypoint")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            w.insert(k.clone(), v.clone());
        }
        Value::Object(w)
    };
    c.insert("waypoint".into(), wp);
    let merged = |k: &str| {
        let mut m = data
            .get(k)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (a, b) in r.get(k).and_then(Value::as_object).into_iter().flatten() {
            m.insert(a.clone(), b.clone());
        }
        m
    };
    let wps = merged("waypoints");
    let objectives = merged("objectives");
    let mut squads: Vec<Value> = match r.get("squads") {
        Some(Value::Array(a)) => a.clone(),
        _ => data
            .get("squads")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    };
    if let Some(only) = r.get("only_squads").and_then(Value::as_array) {
        squads.retain(|s| s.get("squad").is_some_and(|q| only.contains(q)));
    }
    let mut out_sq = Vec::new();
    for s in &squads {
        let route: Vec<Value> = s
            .get("route")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|w| w.as_str().is_some_and(|w| wps.contains_key(w)))
            .cloned()
            .collect();
        let cells: Vec<i64> = match s
            .get("cells")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
        {
            Some(a) => a.iter().map(|x| js::int(x).unwrap_or(0)).collect(),
            None => vec![1],
        };
        let Some(sq) = s
            .get("squad")
            .and_then(Value::as_str)
            .filter(|q| !q.is_empty())
        else {
            continue;
        };
        if route.is_empty() || !cells.iter().any(|x| *x != 0) {
            continue;
        }
        let cells: Vec<i64> = cells.iter().map(|x| (*x).max(0)).take(8).collect();
        out_sq.push(json!({"squad": sq.to_uppercase(), "cells": cells, "route": route,
                           "kinds": s.get("kinds").cloned().unwrap_or(Value::Null), "spawn": s.get("spawn").cloned().unwrap_or(Value::Null)}));
    }
    let dwell = pair(c.get("dwell_s"), (20.0, 32.0));
    let first = pair(c.get("first_dwell_s"), dwell);
    c.insert("dwell_s".into(), json!([dwell.0, dwell.1]));
    c.insert("first_dwell_s".into(), json!([first.0, first.1]));
    let target: Vec<f64> = c
        .get("target")
        .and_then(Value::as_array)
        .filter(|t| t.len() == 3)
        .map(|t| t.iter().filter_map(js::float).collect())
        .unwrap_or_default();
    if target.len() != 3 || out_sq.is_empty() {
        return None;
    }
    c.insert("target".into(), json!(target));
    let units: i64 = out_sq
        .iter()
        .map(|s| {
            s["cells"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_i64)
                .sum::<i64>()
        })
        .sum();
    c.insert("waypoints".into(), Value::Object(wps));
    c.insert("objectives".into(), Value::Object(objectives));
    c.insert("squads".into(), Value::Array(out_sq));
    let mut texts = texts_default();
    if let Some(t) = r.get("texts").and_then(Value::as_object) {
        for (k, v) in t {
            texts.insert(
                k.clone(),
                if v.is_array() { v.clone() } else { Value::Null },
            );
        }
    }
    c.insert("texts".into(), Value::Object(texts));
    c.insert("units".into(), json!(units));
    Some(c)
}

/// `events_of`: {event key: its raw configuration with the shared top-level overrides, "enabled" true, "key"}; empty when off.
pub fn events_of(raw: Option<&Value>) -> Vec<(String, Value)> {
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
        c.entry("key").or_insert_with(|| Value::String(key.clone()));
        out.push((key.clone(), Value::Object(c)));
    }
    out
}

/// The data files the setting names (absent "data" = DEFAULT_DATA).
pub fn data_paths(settings: &Map<String, Value>) -> Vec<String> {
    let mut out: Vec<String> = events_of(settings.get(SETTING))
        .iter()
        .map(|(_, e)| {
            e.get("data")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_DATA)
                .to_string()
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

fn py_round(x: f64) -> i64 {
    x.round_ties_even() as i64
}

fn words(c: &Map<String, Value>, left: i64) -> BTreeMap<&'static str, String> {
    let mut w = BTreeMap::new();
    w.insert(
        "name",
        c.get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    );
    w.insert("hold", py_round(f(c, "hold_s")).to_string());
    w.insert("left", left.to_string());
    w
}

/// `waypoint_spec`: the target's overlay waypoint, or Null.
pub fn waypoint_spec(c: &Map<String, Value>) -> Value {
    let Some(w) = c.get("waypoint").and_then(Value::as_object) else {
        return Value::Null;
    };
    let t: Vec<f64> = c["target"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(js::float)
        .collect();
    let mut wd = words(c, 0);
    wd.remove("left");
    let label = crate::defend::format(
        w.get("label")
            .and_then(Value::as_str)
            .unwrap_or("INFILTRATE"),
        &wd,
    );
    let sub = crate::defend::format(w.get("sub").and_then(Value::as_str).unwrap_or(""), &wd);
    let (label, sub) = match (label, sub) {
        (Some(l), Some(s)) => (l, s),
        _ => ("INFILTRATE".into(), String::new()),
    };
    let lift = w.get("lift_m").and_then(js::float).unwrap_or(0.0);
    json!({"id": format!("infil:{}", c.get("id").and_then(Value::as_str).unwrap_or("")), "label": label, "sub": sub, "kind": "objective",
           "pos": [t[0], t[1], t[2] + lift], "ttl_s": w.get("ttl_s").and_then(js::float).unwrap_or(3.0)})
}

/// `text_of`
pub fn text_of(c: &Map<String, Value>, key: &str, left: i64) -> Option<(String, String)> {
    let e = c
        .get("texts")
        .and_then(|t| t.get(key))
        .and_then(Value::as_array)?;
    if e.len() < 2 {
        return None;
    }
    let w = words(c, left);
    let one = |v: &Value| {
        crate::defend::format(
            &v.as_str().map_or_else(|| v.to_string(), str::to_string),
            &w,
        )
    };
    Some((one(&e[0])?, one(&e[1])?))
}

fn dist2(a: &[f64], b: &[f64]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// `inside`: (inside?, horizontal distance)
pub fn inside(c: &Map<String, Value>, pos: &[f64; 3]) -> (bool, f64) {
    let t: Vec<f64> = c["target"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(js::float)
        .collect();
    let d = dist2(pos, &t);
    (
        d <= f(c, "radius_m") && (pos[2] - t[2]).abs() <= f(c, "dz_m"),
        d,
    )
}

/// The Runner's world (the Python's EngineEnv).
pub trait InfilEnv {
    /// the characters of the members standing (spawned) in the bubble
    fn present(&mut self) -> Vec<i64>;
    /// the present members' player keys (the notice hub's), in member order
    fn players(&mut self) -> Vec<String>;
    fn player_cid(&mut self, player: &str) -> Option<i64>;
    fn settled(&mut self) -> bool;
    /// another event of this bubble that is up -> its name
    fn busy(&mut self) -> Option<String>;
    fn poll(&mut self, players: &[String], period_s: f64);
    /// the bubble's own placements taken back -> their slot texts
    fn pause(&mut self) -> Vec<String>;
    /// the pause is done by the script (its texts unknown here): the restore is scheduled anyway
    fn pause_deferred(&self) -> bool {
        false
    }
    fn objectives(&mut self);
    fn place(&mut self, specs: &[Value]) -> Vec<Value>;
    fn retask(&mut self, squad: &str, wp: &Value);
    fn alive(&mut self, squad: &str) -> Option<i64>;
    fn clear(&mut self, squads: &[String]);
    fn restore(&mut self, saved: &[String]) -> String;
    fn notice(
        &mut self,
        title: &str,
        sub: &str,
        ttl_s: f64,
        countdown_s: Option<f64>,
        players: Option<&[String]>,
    );
    fn waypoint(&mut self, spec: &Value);
    fn reward(&mut self, character: i64, groups: &Value, n: i64, tag: &str) -> Value;
    fn emit(&mut self, name: &str, fields: Value);
    fn log(&mut self, fields: Value);
}

#[derive(Clone, Debug)]
struct SquadSt {
    route: Vec<String>,
    i: usize,
    next: f64,
    seen: bool,
    moves: i64,
}

#[derive(Clone, Debug)]
struct Cur {
    t0: f64,
    who: BTreeSet<i64>,
    /// insertion order (the Python dict)
    hold: Vec<(String, f64)>,
    squads: Vec<(String, SquadSt)>,
    reminded: Vec<f64>,
    paused: Vec<String>,
    away_since: Option<f64>,
}

#[derive(Clone, Debug)]
enum Pending {
    Clear(Vec<String>),
    Restore(Vec<String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Run,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Run => "run",
        }
    }
}

/// `Runner`: one owner's event.
pub struct Runner {
    pub cfg: Map<String, Value>,
    pub phase: Phase,
    since: Option<f64>,
    next_at: Option<f64>,
    cur: Option<Cur>,
    pending: Vec<(f64, Pending)>,
    /// (result, reason) of the events run
    pub done: Vec<(String, Option<String>)>,
    reads: BTreeMap<String, (f64, Option<[f64; 3]>)>,
    rng: PyRandom,
    busy_noted: Option<String>,
}

impl Runner {
    pub fn new(cfg: Map<String, Value>) -> Runner {
        let seed = cfg.get("seed").and_then(js::int).unwrap_or(22);
        Runner {
            rng: PyRandom::new(seed.unsigned_abs()),
            cfg,
            phase: Phase::Idle,
            since: None,
            next_at: None,
            cur: None,
            pending: Vec::new(),
            done: Vec::new(),
            reads: BTreeMap::new(),
            busy_noted: None,
        }
    }

    fn id(&self) -> String {
        self.cfg
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    }

    fn target(&self) -> Vec<f64> {
        self.cfg["target"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(js::float)
            .collect()
    }

    /// `on_read`: a `where` answer (None: no body / no answer), judged at once in the run.
    pub fn on_read(&mut self, player: &str, t: f64, pos: Option<[f64; 3]>, env: &mut dyn InfilEnv) {
        self.reads.insert(player.to_string(), (t, pos));
        if self.phase == Phase::Run && self.cur.is_some() {
            self.judge(player, t, pos, env);
        }
    }

    pub fn tick(&mut self, now: f64, env: &mut dyn InfilEnv) -> Phase {
        self.run_pending(now, env);
        let present = env.present();
        if self.phase == Phase::Run {
            self.run(now, &present, env);
            return self.phase;
        }
        if present.is_empty() {
            self.since = None;
            return self.phase;
        }
        if !env.settled() {
            return self.phase;
        }
        let since = *self.since.get_or_insert(now);
        let players = env.players();
        let am = f(&self.cfg, "approach_m");
        if am > 0.0 {
            env.poll(&players, f(&self.cfg, "idle_poll_s"));
        }
        if self.next_at.is_some_and(|n| now < n) {
            return self.phase;
        }
        let mut why = None;
        let fa = f(&self.cfg, "first_after_s");
        if fa > 0.0 && now - since >= fa {
            why = Some("timer".to_string());
        }
        if am > 0.0 {
            let fresh = 6.0f64.max(3.0 * f(&self.cfg, "idle_poll_s"));
            let t = self.target();
            for p in &players {
                if let Some((rt, Some(pos))) = self.reads.get(p) {
                    if now - rt <= fresh {
                        let d = dist2(pos, &t);
                        if d <= am {
                            why = Some(format!("approach {p} {d:.0} m"));
                            break;
                        }
                    }
                }
            }
        }
        let Some(why) = why else {
            return self.phase;
        };
        if let Some(busy) = env.busy().filter(|b| !b.is_empty()) {
            if self.busy_noted.as_deref() != Some(busy.as_str()) {
                self.busy_noted = Some(busy.clone());
                env.log(json!({"phase": "held", "why": busy, "hint": "another event runs in this bubble: this one waits (one event at a time)"}));
            }
            return self.phase;
        }
        self.start(now, &why, env);
        self.phase
    }

    fn run_pending(&mut self, now: f64, env: &mut dyn InfilEnv) {
        let all = std::mem::take(&mut self.pending);
        for (t, what) in all {
            if now < t {
                self.pending.push((t, what));
                continue;
            }
            match what {
                Pending::Clear(keys) => {
                    env.clear(&keys);
                    env.log(json!({"phase": "taken_back", "squads": keys}));
                }
                Pending::Restore(saved) => {
                    let how = env.restore(&saved);
                    let mut s = saved.clone();
                    s.sort();
                    env.log(json!({"phase": "restored", "squads": s, "how": how}));
                }
            }
        }
    }

    fn say(
        &self,
        env: &mut dyn InfilEnv,
        key: &str,
        ttl: f64,
        players: Option<&[String]>,
        countdown: Option<f64>,
        left: i64,
    ) {
        if let Some((t, sub)) = text_of(&self.cfg, key, left) {
            env.notice(&t, &sub, ttl, countdown, players);
        }
    }

    fn start(&mut self, now: f64, why: &str, env: &mut dyn InfilEnv) {
        self.phase = Phase::Run;
        self.reads.clear();
        self.cur = Some(Cur {
            t0: now,
            who: BTreeSet::new(),
            hold: Vec::new(),
            squads: Vec::new(),
            reminded: Vec::new(),
            paused: Vec::new(),
            away_since: None,
        });
        let pause = self
            .cfg
            .get("pause_population")
            .is_none_or(|v| js::truthy(Some(v)));
        let mut paused = Vec::new();
        let mut deferred = false;
        if pause {
            paused = env.pause();
            deferred = env.pause_deferred();
        }
        env.objectives();
        let wps = self.cfg.get("waypoints").cloned().unwrap_or(Value::Null);
        let objectives = self.cfg.get("objectives").cloned().unwrap_or(Value::Null);
        let squads = self
            .cfg
            .get("squads")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let fd = pair(self.cfg.get("first_dwell_s"), (20.0, 32.0));
        let respawn = f(&self.cfg, "respawn_s");
        let mut specs = Vec::new();
        let mut states = Vec::new();
        for s in &squads {
            let route: Vec<String> = s["route"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            let wp = &wps[route[0].as_str()];
            let o = wp["objective"].as_str().unwrap_or("").to_string();
            let n_tasks = objectives
                .get(&o)
                .and_then(|x| x.get("tasks"))
                .and_then(js::int)
                .filter(|n| *n != 0)
                .unwrap_or(2);
            specs.push(json!({"squad": s["squad"], "cells": s["cells"], "objective": o, "task": js::int(&wp["task"]).unwrap_or(0),
                              "i54": wp.get("c").and_then(js::int).filter(|c| *c != 0).unwrap_or(1), "n": 1,
                              "tasks": vec![1; n_tasks.max(0) as usize], "respawn": {"after": "wipe", "seconds": respawn}}));
            let next = now + self.rng.uniform(fd.0, fd.1);
            states.push((
                s["squad"].as_str().unwrap_or("").to_string(),
                SquadSt {
                    route,
                    i: 0,
                    next,
                    seen: false,
                    moves: 0,
                },
            ));
        }
        if let Some(c) = self.cur.as_mut() {
            c.squads = states;
            c.paused = paused.clone();
        }
        let placed = env.place(&specs);
        self.participants(env);
        let spec = waypoint_spec(&self.cfg);
        env.waypoint(&spec);
        self.say(env, "start", NOTICE_START, None, None, 0);
        let sq: Vec<Value> = if placed.is_empty() {
            specs.iter().map(|s| s["squad"].clone()).collect()
        } else {
            placed
                .iter()
                .map(|p| {
                    json!([
                        p.get("squad"),
                        p.get("cells"),
                        p.get("objective"),
                        p.get("task")
                    ])
                })
                .collect()
        };
        let mut ps = paused;
        ps.sort();
        let who: Vec<i64> = self
            .cur
            .as_ref()
            .map(|c| c.who.iter().copied().collect())
            .unwrap_or_default();
        env.log(json!({"phase": "start", "event_id": self.cfg.get("id"), "why": why, "target": self.cfg.get("target"),
                       "radius_m": self.cfg.get("radius_m"), "hold_s": self.cfg.get("hold_s"), "squads": sq,
                       "units": self.cfg.get("units"), "paused": ps, "participants": who}));
        if deferred {
            if let Some(c) = self.cur.as_mut() {
                c.paused = vec!["*".into()];
            }
        }
        let players = env.players();
        env.poll(&players, f(&self.cfg, "poll_s"));
    }

    fn participants(&mut self, env: &mut dyn InfilEnv) {
        let here = env.present();
        if let Some(c) = self.cur.as_mut() {
            c.who.extend(here);
        }
    }

    fn run(&mut self, now: f64, present: &[i64], env: &mut dyn InfilEnv) {
        let Some(t0) = self.cur.as_ref().map(|c| c.t0) else {
            return;
        };
        if !present.is_empty() {
            if let Some(c) = self.cur.as_mut() {
                c.away_since = None;
            }
        } else {
            let away = {
                let c = self.cur.as_mut().expect("cur");
                match c.away_since {
                    Some(a) if a != 0.0 => a,
                    _ => {
                        c.away_since = Some(now);
                        now
                    }
                }
            };
            if now - away >= f(&self.cfg, "abandon_s") {
                self.finish(now, "abandoned", None, None, env);
                return;
            }
        }
        let timeout = f(&self.cfg, "timeout_s");
        if now - t0 >= timeout {
            self.finish(now, "fail", Some("time"), None, env);
            return;
        }
        let left = timeout - (now - t0);
        let reminds: Vec<f64> = self
            .cfg
            .get("remind_s")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(js::float)
            .collect();
        for r in reminds {
            let done = self.cur.as_ref().is_some_and(|c| c.reminded.contains(&r));
            if left <= r && !done {
                if let Some(c) = self.cur.as_mut() {
                    c.reminded.push(r);
                }
                self.say(env, "remind", NOTICE_REMIND, None, None, py_round(left));
            }
        }
        self.participants(env);
        let players = env.players();
        env.poll(&players, f(&self.cfg, "poll_s"));
        let stale = f(&self.cfg, "stale_s");
        let holding: Vec<String> = self
            .cur
            .as_ref()
            .map(|c| c.hold.iter().map(|h| h.0.clone()).collect())
            .unwrap_or_default();
        for p in holding {
            let r = self.reads.get(&p).copied();
            let inn = players.contains(&p);
            if !inn || r.is_none_or(|r| now - r.0 > stale) {
                self.brk(&p, now, if inn { "stale" } else { "left the bubble" }, env);
            }
        }
        self.patrol(now, env);
        if self
            .cfg
            .get("waypoint")
            .is_some_and(|w| js::truthy(Some(w)))
        {
            let spec = waypoint_spec(&self.cfg);
            env.waypoint(&spec);
        }
    }

    fn patrol(&mut self, now: f64, env: &mut dyn InfilEnv) {
        let (lo, hi) = pair(self.cfg.get("dwell_s"), (20.0, 32.0));
        let wps = self.cfg.get("waypoints").cloned().unwrap_or(Value::Null);
        let n_squads = self.cur.as_ref().map_or(0, |c| c.squads.len());
        for ix in 0..n_squads {
            let (key, next) = {
                let c = self.cur.as_ref().expect("cur");
                (c.squads[ix].0.clone(), c.squads[ix].1.next)
            };
            if now < next {
                continue;
            }
            let n = env.alive(&key);
            let Some(n) = n.filter(|n| *n > 0) else {
                self.cur.as_mut().expect("cur").squads[ix].1.next = now + 4.0;
                continue;
            };
            let (wname, wp) = {
                let st = &mut self.cur.as_mut().expect("cur").squads[ix].1;
                st.seen = true;
                st.i = (st.i + 1) % st.route.len();
                let w = st.route[st.i].clone();
                (w.clone(), wps[w.as_str()].clone())
            };
            env.retask(&key, &wp);
            let d = self.rng.uniform(lo, hi);
            let moves = {
                let st = &mut self.cur.as_mut().expect("cur").squads[ix].1;
                st.moves += 1;
                st.next = now + d;
                st.moves
            };
            env.log(json!({"phase": "patrol", "squad": key, "waypoint": wname, "objective": wp.get("objective"), "task": wp.get("task"),
                           "i54": wp.get("c"), "alive": n, "moves": moves}));
        }
    }

    fn judge(&mut self, player: &str, t: f64, pos: Option<[f64; 3]>, env: &mut dyn InfilEnv) {
        let holding = self
            .cur
            .as_ref()
            .and_then(|c| c.hold.iter().find(|h| h.0 == player).map(|h| h.1));
        let Some(pos) = pos else {
            if holding.is_some() {
                self.brk(player, t, "no body", env);
            }
            return;
        };
        let (ok, d) = inside(&self.cfg, &pos);
        if !ok {
            if holding.is_some() {
                self.brk(player, t, &format!("left the marker ({d:.1} m)"), env);
            }
            return;
        }
        let hold_s = f(&self.cfg, "hold_s");
        let Some(start) = holding else {
            if let Some(c) = self.cur.as_mut() {
                c.hold.push((player.to_string(), t));
            }
            let pl = [player.to_string()];
            self.say(env, "hold", hold_s + 0.5, Some(&pl), Some(hold_s), 0);
            env.log(
                json!({"phase": "hold_start", "player": player, "dist_m": round_n(d, 2),
                           "pos": pos.iter().map(|v| round_n(*v, 2)).collect::<Vec<_>>()}),
            );
            return;
        };
        if t - start >= hold_s {
            env.log(json!({"phase": "hold_done", "player": player, "held_s": round_n(t - start, 2), "dist_m": round_n(d, 2)}));
            self.finish(t, "complete", None, Some(player.to_string()), env);
        }
    }

    fn brk(&mut self, player: &str, t: f64, why: &str, env: &mut dyn InfilEnv) {
        let Some(c) = self.cur.as_mut() else { return };
        let Some(ix) = c.hold.iter().position(|h| h.0 == player) else {
            return;
        };
        let (_, start) = c.hold.remove(ix);
        let pl = [player.to_string()];
        self.say(env, "lost", NOTICE_LOST, Some(&pl), None, 0);
        env.log(json!({"phase": "hold_broken", "player": player, "why": why, "held_s": round_n(t - start, 2)}));
    }

    fn finish(
        &mut self,
        now: f64,
        result: &str,
        reason: Option<&str>,
        holder: Option<String>,
        env: &mut dyn InfilEnv,
    ) {
        if self.cur.is_none() {
            return;
        }
        let used = now - self.cur.as_ref().map_or(now, |c| c.t0);
        if result != "abandoned" {
            self.participants(env);
        }
        env.waypoint(&Value::Null);
        let key = match result {
            "complete" => "complete".to_string(),
            "abandoned" => "abandoned".to_string(),
            _ => format!("fail_{}", reason.unwrap_or("time")),
        };
        self.say(env, &key, NOTICE_END, None, None, 0);
        let c = self.cur.clone().expect("cur");
        let id = self.id();
        let mut paid = Map::new();
        if result == "complete" {
            let hp = holder.as_deref().and_then(|h| env.player_cid(h));
            let groups = self.cfg.get("tables").cloned().unwrap_or(Value::Null);
            let n = self.cfg.get("rolls").and_then(js::int).unwrap_or(1);
            let hr = self.cfg.get("holder_rolls").and_then(js::int).unwrap_or(0);
            for cid in &c.who {
                let got = env.reward(*cid, &groups, n, &format!("{id}:complete"));
                paid.insert(cid.to_string(), got);
                if hp == Some(*cid) && hr > 0 {
                    let first = match groups.get(0) {
                        Some(g) if g.is_array() => json!([g]),
                        Some(g) => json!([g]),
                        None => json!([]),
                    };
                    env.reward(*cid, &first, hr, &format!("{id}:holder"));
                }
            }
        }
        let who: Vec<Option<i64>> = if c.who.is_empty() {
            vec![None]
        } else {
            c.who.iter().copied().map(Some).collect()
        };
        let rsn: Value = match (reason, result) {
            (Some(r), _) => json!(r),
            (None, "complete") => Value::Null,
            (None, r) => json!(r),
        };
        for cid in who {
            env.emit("public_event", json!({"character_ids": cid.map_or(vec![], |c| vec![c]), "id": self.cfg.get("id"),
                "scenario": self.cfg.get("scenario"), "bubble": self.cfg.get("bubble").and_then(js::int),
                "result": if result == "complete" { "complete" } else { "fail" }, "reason": rsn,
                "area": self.cfg.get("area").cloned().unwrap_or(json!("patrol")), "title": self.cfg.get("name"),
                "duration_s": round_n(used, 1), "holder": holder}));
        }
        let keys: Vec<String> = c.squads.iter().map(|s| s.0.clone()).collect();
        let clear_at = if result == "complete" {
            now + f(&self.cfg, "end_clear_s")
        } else {
            now
        };
        self.pending.push((clear_at, Pending::Clear(keys)));
        if !c.paused.is_empty() {
            let at = now + f(&self.cfg, "end_clear_s").max(f(&self.cfg, "restore_after_s"));
            self.pending.push((at, Pending::Restore(c.paused.clone())));
        }
        let moves: Map<String, Value> = c
            .squads
            .iter()
            .map(|(k, s)| (k.clone(), json!(s.moves)))
            .collect();
        env.log(json!({"phase": "end", "event_id": self.cfg.get("id"), "result": result, "reason": reason, "holder": holder,
                       "duration_s": round_n(used, 1), "participants": c.who.iter().collect::<Vec<_>>(),
                       "paid": if paid.is_empty() { Value::Null } else { Value::Object(paid) }, "patrol_moves": moves}));
        self.done
            .push((result.to_string(), reason.map(str::to_string)));
        self.phase = Phase::Idle;
        self.cur = None;
        self.since = None;
        self.next_at = Some(now + f(&self.cfg, "cooldown_s"));
        self.run_pending(now, env);
    }
}

// ---- the instance env ----

const TICK: u64 = 1;
const SPAWN_SETTLE_MS: Millis = 10_000;

/// Another defend-machine event's phase (raised by DefendFeature for `busy`).
pub const DEFEND_PHASE: &str = "defend_phase";

/// An infiltrate event's phase (raised by [`InfilFeature`] when a slot goes up / down; payload [`DefendPhase`] with key
/// "xdr_infil:<key>"): Z1, cosmo_defend_x360 `_tick_one`'s `run.hold`, which counts the owner's "xdr_infil:<key>" runners in warn / run,
/// so a defend holds its announce while the infiltrate runs (one event at a time per console / instance).
pub const INFIL_PHASE: &str = "infil_phase";

#[derive(Clone, Debug, PartialEq)]
pub struct DefendPhase {
    pub key: String,
    pub name: String,
    pub scenario: String,
    pub bubble: i64,
    pub up: bool,
}

struct Slot {
    key: String,
    bubble: u8,
    /// the event's configuration for the env (Z1: the runner is taken out of its slot while it runs, so the env must not read
    /// `runner.cfg` - it read an empty map: no notices, no busy, an owner "infil:" without the id)
    cfg: Arc<Map<String, Value>>,
    runner: Runner,
    polled: Option<(Vec<String>, String)>,
    /// run at the last announce (as [`INFIL_PHASE`])
    up: bool,
}

/// moon_infiltrate_x360 on an instance (one Runner per event of this scenario; the instance's members are the owner).
pub struct InfilFeature {
    sh: Arc<Shared>,
    slots: Vec<Slot>,
    tick_ms: Millis,
    alive: BTreeMap<SlotKey, i64>,
    spawned_at: BTreeMap<LinkId, Millis>,
    mark: BTreeMap<LinkId, (u8, Millis)>,
    defend: BTreeMap<String, DefendPhase>,
}

/// The instance's infiltrate events (None when the setting names none for this scenario).
pub fn feature(
    sh: Arc<Shared>,
    settings: &Map<String, Value>,
    scenario: &str,
    data: &dyn Fn(&str) -> Option<Arc<Value>>,
) -> Option<InfilFeature> {
    let base = scenario.split(['@', '#']).next().unwrap_or(scenario);
    let mut slots = Vec::new();
    for (key, ev) in events_of(settings.get(SETTING)) {
        let path = ev
            .get("data")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_DATA)
            .to_string();
        let doc = data(&path);
        let Some(c) = config(&ev, doc.as_deref()) else {
            continue;
        };
        if c.get("scenario").and_then(Value::as_str) != Some(base) {
            continue;
        }
        let bubble = c.get("bubble").and_then(js::int).unwrap_or(2) as u8;
        slots.push(Slot {
            key,
            bubble,
            cfg: Arc::new(c.clone()),
            runner: Runner::new(c),
            polled: None,
            up: false,
        });
    }
    if slots.is_empty() {
        return None;
    }
    let tick_ms = slots
        .iter()
        .map(|s| js::ms(f(&s.runner.cfg, "tick_s").max(0.1)))
        .min()
        .unwrap_or(1000);
    Some(InfilFeature {
        sh,
        slots,
        tick_ms,
        alive: BTreeMap::new(),
        spawned_at: BTreeMap::new(),
        mark: BTreeMap::new(),
        defend: BTreeMap::new(),
    })
}

struct Host<'a, 'b> {
    api: &'a mut InstanceApi<'b>,
    f: &'a mut InfilFeature,
    i: usize,
    deferred_pause: bool,
}

impl Host<'_, '_> {
    fn cfg(&self, k: &str) -> Option<&Value> {
        self.f.slots[self.i].cfg.get(k)
    }

    fn here(&self) -> Vec<(LinkId, i64, i64)> {
        let b = self.f.slots[self.i].bubble;
        self.api
            .view()
            .members()
            .into_iter()
            .filter(|m| m.spawned && m.entered_bubble.or(m.in_bubble) == Some(b))
            .map(|m| (m.link, m.identity.character_id, m.identity.account_id))
            .collect()
    }

    fn event_keys(&self) -> Vec<SlotKey> {
        self.cfg("squads")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|s| s.get("squad").and_then(slot_key))
            .collect()
    }
}

impl InfilEnv for Host<'_, '_> {
    fn present(&mut self) -> Vec<i64> {
        self.here().into_iter().map(|h| h.1).collect()
    }
    fn players(&mut self) -> Vec<String> {
        self.here().into_iter().map(|h| h.2.to_string()).collect()
    }
    fn player_cid(&mut self, player: &str) -> Option<i64> {
        self.here()
            .into_iter()
            .find(|h| h.2.to_string() == player)
            .map(|h| h.1)
    }
    fn settled(&mut self) -> bool {
        let now = self.api.now();
        let settle = js::ms(self.cfg("settle_s").and_then(js::float).unwrap_or(12.0));
        let b = self.f.slots[self.i].bubble;
        self.here().iter().any(|(l, _, _)| {
            self.f
                .spawned_at
                .get(l)
                .is_some_and(|t| now.saturating_sub(*t) >= SPAWN_SETTLE_MS)
                && self
                    .f
                    .mark
                    .get(l)
                    .is_some_and(|(mb, since)| *mb == b && now.saturating_sub(*since) >= settle)
        })
    }
    fn busy(&mut self) -> Option<String> {
        let b = self.f.slots[self.i].bubble as i64;
        let scen = self
            .cfg("scenario")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        for d in self.f.defend.values() {
            if d.up && d.bubble == b && d.scenario == scen {
                return Some(format!("{} ({})", d.key, d.name));
            }
        }
        for (j, s) in self.f.slots.iter().enumerate() {
            if j != self.i && s.runner.phase == Phase::Run && s.bubble as i64 == b {
                return Some(format!(
                    "xdr_infil:{} ({})",
                    s.key,
                    s.cfg.get("name").and_then(Value::as_str).unwrap_or("")
                ));
            }
        }
        None
    }
    fn poll(&mut self, players: &[String], period_s: f64) {
        let want = (players.to_vec(), format!("{period_s}"));
        if self.f.slots[self.i].polled.as_ref() == Some(&want) {
            return;
        }
        self.f.slots[self.i].polled = Some(want);
        let accounts: Vec<i64> = players.iter().filter_map(|p| p.parse().ok()).collect();
        let owner = format!(
            "infil:{}",
            self.cfg("id").and_then(Value::as_str).unwrap_or("")
        );
        self.api.publish(custom_event(
            "where_poll",
            json!({"account_ids": accounts, "period_s": period_s, "owner": owner,
            "timeout_s": self.cfg("where_timeout_s").and_then(js::float).unwrap_or(2.0)}),
        ));
    }
    fn pause(&mut self) -> Vec<String> {
        let keep = self.event_keys();
        let tag = format!("infil:{}", self.f.slots[self.i].key);
        self.api.raise_any(
            PAUSE_BUBBLE,
            Arc::new(PauseBubble {
                bubble: self.f.slots[self.i].bubble,
                keep,
                tag,
            }),
        );
        self.deferred_pause = true;
        Vec::new()
    }
    fn pause_deferred(&self) -> bool {
        self.deferred_pause
    }
    /// the route objectives' rows: `place` sends each spec's objective row first (the same beat name, "sqobj:obj:<o>")
    fn objectives(&mut self) {}
    fn place(&mut self, specs: &[Value]) -> Vec<Value> {
        let source = self
            .cfg("source")
            .and_then(Value::as_str)
            .unwrap_or("moon infiltrate")
            .to_string();
        let (msg, out) = crate::defend_feature::place_message(
            &self.f.sh,
            self.f.slots[self.i].bubble,
            specs,
            source,
        );
        self.api.raise_any(PLACE_SQUADS, Arc::new(msg));
        out
    }
    fn retask(&mut self, squad: &str, wp: &Value) {
        let (Some(key), Some(objective)) = (
            slot_key(&json!(squad)),
            wp.get("objective").and_then(slot_key),
        ) else {
            return;
        };
        self.api.raise_any(
            RETASK,
            Arc::new(Retask {
                key,
                objective,
                task: wp.get("task").and_then(js::int).unwrap_or(0),
                i54: wp
                    .get("c")
                    .and_then(js::int)
                    .filter(|c| *c != 0)
                    .unwrap_or(1),
                why: NOTE.into(),
            }),
        );
    }
    fn alive(&mut self, squad: &str) -> Option<i64> {
        slot_key(&json!(squad)).and_then(|k| self.f.alive.get(&k).copied())
    }
    fn clear(&mut self, squads: &[String]) {
        let keys: Vec<SlotKey> = squads.iter().filter_map(|t| slot_key(&json!(t))).collect();
        self.api.raise_any(
            CLEAR_SQUADS,
            Arc::new(ClearSquads {
                bubble: self.f.slots[self.i].bubble,
                keys,
                why: NOTE.into(),
            }),
        );
    }
    fn restore(&mut self, _saved: &[String]) -> String {
        let present = !self.here().is_empty();
        let tag = format!("infil:{}", self.f.slots[self.i].key);
        self.api.raise_any(
            RESTORE_BUBBLE,
            Arc::new(RestoreBubble {
                bubble: self.f.slots[self.i].bubble,
                tag,
                present,
            }),
        );
        if present { "placed" } else { "left_cleared" }.into()
    }
    fn notice(
        &mut self,
        title: &str,
        sub: &str,
        ttl_s: f64,
        countdown_s: Option<f64>,
        players: Option<&[String]>,
    ) {
        if !js::truthy(self.cfg("notices")) {
            return;
        }
        let nid = self
            .cfg("notice_id")
            .and_then(Value::as_str)
            .unwrap_or(NOTE)
            .to_string();
        let cls = self
            .cfg("notice_cls")
            .and_then(Value::as_str)
            .map(str::to_string);
        for (_, _, account_id) in self.here() {
            if players.is_some_and(|p| !p.contains(&account_id.to_string())) {
                continue;
            }
            self.api.publish(WorldEvent::notice(Notice {
                account_id,
                nid: nid.clone(),
                title: title.into(),
                sub: sub.into(),
                countdown_s,
                ttl_s,
                cls: cls.clone(),
                cancel: false,
            }));
        }
    }
    fn waypoint(&mut self, spec: &Value) {
        let chars: Vec<i64> = self.here().into_iter().map(|h| h.1).collect();
        let owner = format!(
            "infil:{}",
            self.cfg("id").and_then(Value::as_str).unwrap_or("")
        );
        self.api.publish(custom_event(
            "notice_waypoint",
            json!({"character_ids": chars, "owner": owner, "spec": spec, "host_id": self.api.view().host_id()}),
        ));
    }
    fn reward(&mut self, character: i64, groups: &Value, n: i64, tag: &str) -> Value {
        self.api.publish(custom_event(
            "defend_reward",
            json!({"character_id": character, "tables": groups, "rolls": n, "tag": tag}),
        ));
        groups.get(0).cloned().unwrap_or(Value::Null)
    }
    fn emit(&mut self, name: &str, fields: Value) {
        self.api.publish(custom_event(name, fields));
    }
    fn log(&mut self, fields: Value) {
        let mut n = LogNote::new(NOTE);
        if let Some(p) = fields.get("phase").and_then(Value::as_str) {
            n = n.s("phase", p);
        }
        self.api.log(n.s("fields", fields.to_string()));
    }
}

impl InfilFeature {
    fn with_host(
        &mut self,
        i: usize,
        api: &mut InstanceApi<'_>,
        go: impl FnOnce(&mut Runner, &mut Host<'_, '_>),
    ) {
        let mut runner = std::mem::replace(&mut self.slots[i].runner, Runner::new(Map::new()));
        {
            let mut host = Host {
                api,
                f: self,
                i,
                deferred_pause: false,
            };
            go(&mut runner, &mut host);
        }
        let up = runner.phase == Phase::Run;
        self.slots[i].runner = runner;
        if up != self.slots[i].up {
            // Z1: the defend machine's `hold` sees this event (a phase change in a tick or in a read's judge)
            self.slots[i].up = up;
            let s = &self.slots[i];
            api.raise_any(
                INFIL_PHASE,
                Arc::new(DefendPhase {
                    key: format!("xdr_infil:{}", s.key),
                    name: s
                        .cfg
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    scenario: s
                        .cfg
                        .get("scenario")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    bubble: s.bubble as i64,
                    up,
                }),
            );
        }
    }
}

impl Feature for InfilFeature {
    fn name(&self) -> &'static str {
        "moon_infiltrate"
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
                    }
                }
            }
            InstanceEvent::Custom { topic, .. } if topic == DEFEND_PHASE => {
                if let Some((_, d)) = ev.payload::<DefendPhase>() {
                    self.defend.insert(d.key.clone(), d.clone());
                }
            }
            InstanceEvent::Command { name, args } if name == "where" => {
                let Some(player) = args.first().cloned() else {
                    return;
                };
                let pos = (args.len() >= 4)
                    .then(|| {
                        let v: Vec<f64> =
                            args[1..4].iter().filter_map(|a| a.parse().ok()).collect();
                        (v.len() == 3).then(|| [v[0], v[1], v[2]])
                    })
                    .flatten();
                let now = api.now() as f64 / 1000.0;
                for i in 0..self.slots.len() {
                    let p = player.clone();
                    self.with_host(i, api, |r, h| r.on_read(&p, now, pos, h));
                }
            }
            InstanceEvent::Timer { key } if *key == TICK => {
                let now = api.now();
                for m in api.view().members() {
                    if let Some(b) = m.entered_bubble.or(m.in_bubble) {
                        let e = self.mark.entry(m.link).or_insert((b, now));
                        if e.0 != b {
                            *e = (b, now);
                        }
                    }
                }
                let now_s = now as f64 / 1000.0;
                for i in 0..self.slots.len() {
                    self.with_host(i, api, |r, h| {
                        r.tick(now_s, h);
                    });
                }
                if !api.view().members().is_empty() {
                    api.schedule_in(TICK, self.tick_ms);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_needs_target_and_squads() {
        let raw = json!({"enabled": true, "target": [1.0, 2.0, 3.0], "squads": [{"squad": "a/1/2", "route": ["w"]}],
                         "waypoints": {"w": {"objective": "A/3/1", "task": 0}}});
        let c = config(&raw, None).unwrap();
        assert_eq!(c["squads"][0]["squad"], "A/1/2");
        assert_eq!(c["units"], 1);
        assert!(config(&json!({"enabled": true, "target": [1, 2, 3]}), None).is_none());
    }
}
