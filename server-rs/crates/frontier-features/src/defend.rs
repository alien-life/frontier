//! The defend event state machine (XeniaDestiny/server/handlers/cosmo_defend_x360.py `Runner`, `config`, `hud_row`, `text_of`,
//! `tier_of`, `tier_by_time`, `marker_spec`, `waypoint_spec`): the Steppes public event DEFEND THE TRANSMISSION (`xdr_cosmo_defend`),
//! and the same machine for THE LOOT CAVE (`xdr_cosmo_cave_event`, CAVE-E1) and other registered events. Pure: the clock is an
//! argument (seconds) and everything the event does goes through [`Env`], as the Python's env object. The instance side is
//! [`crate::defend_feature`]. Parity: tests/defend.rs replays fixtures/defend_reference.json (the Python Runner's env calls).
//!
//! Rows, notices, logs and events are JSON values in the Python's own shapes, so the traces compare one to one.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};

use crate::json as js;

pub const HUD_AUTH: &str = "80802A1B";
const MARKER_ENTRIES: usize = 10;
const MARKER_STRIDE: usize = 0x40;
const NO_SLOT: &str = "$noslot";
/// NOTICE_S
const NOTICE_CLOSING: f64 = 4.0;
const NOTICE_BREACH: f64 = 4.0;
const NOTICE_END: f64 = 6.0;

fn defaults() -> Value {
    json!({"scenario": "cosmo_patrols_1", "bubble": 7, "first_after_s": 60.0, "warn_s": 20.0, "cooldown_s": 420.0, "timeout_s": 300.0,
           "wave_delay_s": 6.0, "confirm_s": 8.0, "grace_s": 40.0, "breach_s": 75.0, "fail_at": 6, "abandon_s": 20.0, "hide_after_s": 8.0,
           "settle_s": 12.0, "tick_s": 2.0, "rolls": {"gold": 2, "silver": 1, "bronze": 1},
           "tables": ["fr2:cosmo_event", "event_complete", "squad_kill"], "id": "steppes_defend", "name": "DEFEND THE TRANSMISSION",
           "structure_name": "the relay", "notices": true, "marker": false,
           "waypoint": {"label": "DEFEND", "sub": "{structure}", "ttl_s": 3.0}, "texts": {}, "close_warn_s": 20.0})
}

fn texts_default() -> Map<String, Value> {
    json!({"warn": ["{name}", "Fallen inbound. Hold {structure}."],
           "closing": ["{name}", "Fallen closing on {structure}. Stop them."],
           "breach": ["{name}", "Fallen at {structure}: {n} of {fail_at}"],
           "complete": ["{name}", "{Structure} held. {Tier} tier."],
           "fail_breached": ["{name}", "Failed. The Fallen took {structure}."],
           "fail_time": ["{name}", "Failed. Out of time."],
           "fail_no_units": null, "abandoned": null})
    .as_object()
    .cloned()
    .unwrap_or_default()
}

fn texts_sp5() -> Map<String, Value> {
    json!({"warn": ["{name}", "Event incoming: {structure}"], "closing": null,
           "breach": ["{name}: the enemy is at {structure}", "{n} of {fail_at} breached"],
           "complete": ["{name}: complete", "{structure} held ({tier})"],
           "fail_breached": ["{name}: failed", "the enemy took {structure}"],
           "fail_time": ["{name}: failed", "out of time"],
           "fail_no_units": ["{name}: failed", ""], "abandoned": null})
    .as_object()
    .cloned()
    .unwrap_or_default()
}

fn f(c: &Map<String, Value>, k: &str) -> f64 {
    c.get(k).and_then(js::float).unwrap_or(0.0)
}

fn i(c: &Map<String, Value>, k: &str) -> i64 {
    c.get(k).and_then(js::int).unwrap_or(0)
}

fn s<'a>(c: &'a Map<String, Value>, k: &str) -> &'a str {
    c.get(k).and_then(Value::as_str).unwrap_or("")
}

/// `config`: the defaults under the setting's own values (None when absent or not enabled); waves with the structure's objective,
/// respawn "never"; the marker / waypoint specs; the texts.
pub fn config(raw: &Value) -> Option<Map<String, Value>> {
    let r = raw.as_object()?;
    if !js::truthy(r.get("enabled")) {
        return None;
    }
    let mut c = defaults().as_object().cloned().unwrap_or_default();
    for (k, v) in r {
        if !v.is_null() {
            c.insert(k.clone(), v.clone());
        }
    }
    let mut rolls = defaults()["rolls"].as_object().cloned().unwrap_or_default();
    for (k, v) in r
        .get("rolls")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        rolls.insert(k.clone(), v.clone());
    }
    c.insert("rolls".into(), Value::Object(rolls));
    let st = c
        .get("structure")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut waves = Vec::new();
    for w in c
        .get("waves")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let list = match &w {
            Value::Object(o) => o.get("squads").cloned().unwrap_or(Value::Null),
            other => other.clone(),
        };
        let mut specs = Vec::new();
        for sp in list.as_array().into_iter().flatten() {
            let Some(mut sp) = sp.as_object().cloned() else {
                continue;
            };
            if !sp.contains_key("objective") && js::truthy(st.get("objective")) {
                sp.insert("objective".into(), st["objective"].clone());
                sp.entry("task")
                    .or_insert_with(|| json!(st.get("task").and_then(js::int).unwrap_or(0)));
                if js::truthy(st.get("tasks")) {
                    sp.entry("tasks").or_insert_with(|| st["tasks"].clone());
                }
            }
            sp.entry("respawn").or_insert_with(|| json!("never"));
            specs.push(Value::Object(sp));
        }
        if !specs.is_empty() {
            waves.push(Value::Array(specs));
        }
    }
    c.insert("waves".into(), Value::Array(waves));
    let m = marker_spec(&c);
    c.insert("marker".into(), m);
    let w = waypoint_spec(&c);
    c.insert("waypoint".into(), w);
    let mut texts = texts_default();
    match r.get("texts") {
        Some(Value::String(t)) if t == "sp5" => texts.extend(texts_sp5()),
        Some(Value::Object(o)) => {
            for (k, v) in o {
                texts.insert(
                    k.clone(),
                    if v.is_array() { v.clone() } else { Value::Null },
                );
            }
        }
        _ => {}
    }
    c.insert("texts".into(), Value::Object(texts));
    Some(c)
}

fn pos3(v: Option<&Value>) -> Option<[f64; 3]> {
    let a = v?.as_array()?;
    if a.len() != 3 {
        return None;
    }
    Some([js::float(&a[0])?, js::float(&a[1])?, js::float(&a[2])?])
}

/// `marker_spec`: {"kind", "bubble", "pos", "target"} or null.
pub fn marker_spec(c: &Map<String, Value>) -> Value {
    let Some(m) = c
        .get("marker")
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty())
    else {
        return Value::Null;
    };
    let st = c
        .get("structure")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let kind = m.get("kind").and_then(js::int).unwrap_or(1);
    if !(1..=15).contains(&kind) {
        return Value::Null;
    }
    let Some(p) = pos3(
        m.get("pos")
            .filter(|p| js::truthy(Some(p)))
            .or(st.get("centre")),
    ) else {
        return Value::Null;
    };
    let lift = m.get("lift_m").and_then(js::float).unwrap_or(0.0);
    let target = m
        .get("target")
        .filter(|t| js::truthy(Some(t)))
        .or_else(|| c.get("hud").filter(|t| js::truthy(Some(t))))
        .map(|t| {
            t.as_str()
                .map(str::to_string)
                .unwrap_or_else(|| t.to_string())
        })
        .unwrap_or_default();
    json!({"kind": kind, "bubble": m.get("bubble").and_then(js::int).unwrap_or_else(|| c.get("bubble").and_then(js::int).unwrap_or(7)),
           "pos": [p[0], p[1], p[2] + lift], "target": target})
}

fn words(c: &Map<String, Value>) -> BTreeMap<&'static str, String> {
    let sname = s(c, "structure_name").to_string();
    let mut w = BTreeMap::new();
    w.insert("name", s(c, "name").to_string());
    w.insert("Structure", capitalize_first(&sname));
    w.insert("structure", sname);
    w
}

fn capitalize_first(t: &str) -> String {
    let mut ch = t.chars();
    match ch.next() {
        Some(first) => first.to_uppercase().collect::<String>() + ch.as_str(),
        None => String::new(),
    }
}

/// str.format with named fields only; None on an unknown field or a stray brace (the Python's KeyError / ValueError).
pub(crate) fn format(template: &str, w: &BTreeMap<&'static str, String>) -> Option<String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(p) = rest.find(['{', '}']) {
        out.push_str(&rest[..p]);
        let tail = &rest[p..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            out.push_str(&tail[..1]);
            rest = &tail[2..];
            continue;
        }
        if tail.starts_with('}') {
            return None;
        }
        let end = tail.find('}')?;
        out.push_str(w.get(&tail[1..end])?);
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// `waypoint_spec`: {"id", "label", "sub", "kind", "pos", "ttl_s"} or null.
pub fn waypoint_spec(c: &Map<String, Value>) -> Value {
    let Some(w) = c.get("waypoint").and_then(Value::as_object) else {
        return Value::Null;
    };
    let st = c
        .get("structure")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let Some(p) = pos3(
        w.get("pos")
            .filter(|p| js::truthy(Some(p)))
            .or(st.get("centre")),
    ) else {
        return Value::Null;
    };
    let wd = words(c);
    let text = |k: &str, d: &str| -> String {
        w.get(k)
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| v.to_string())
            })
            .unwrap_or_else(|| d.to_string())
    };
    let (label, sub) = match (
        format(&text("label", "DEFEND"), &wd),
        format(&text("sub", ""), &wd),
    ) {
        (Some(l), Some(s)) => (l, s),
        _ => ("DEFEND".to_string(), wd["structure"].clone()),
    };
    let id = match c.get("id") {
        Some(Value::String(x)) => x.clone(),
        Some(other) => other.to_string(),
        None => "None".into(),
    };
    json!({"id": format!("defend:{id}"), "label": label, "sub": sub, "kind": "objective",
           "pos": [p[0], p[1], p[2] + w.get("lift_m").and_then(js::float).unwrap_or(0.0)],
           "ttl_s": w.get("ttl_s").and_then(js::float).unwrap_or(3.0)})
}

/// `marker_struct`: ten 0x40-byte entries, the marker first (marker null = ten unused entries).
pub fn marker_struct(marker: &Value) -> Value {
    let unused = json!({"0x0": 0, "0x1": 0, "0x4": NO_SLOT, "0xC": -1, "0x10": {"0x0": 0.0, "0x4": 0.0, "0x8": 0.0}, "0x20": NO_SLOT});
    let mut out = Map::new();
    for n in 0..MARKER_ENTRIES {
        let mut e = unused.clone();
        if n == 0 && marker.is_object() {
            let p = pos3(marker.get("pos")).unwrap_or([0.0; 3]);
            e = json!({"0x0": marker["kind"], "0x1": 0, "0xC": marker["bubble"], "0x10": {"0x0": p[0], "0x4": p[1], "0x8": p[2]},
                       "0x20": format!("$slot:{}", marker["target"].as_str().unwrap_or(""))});
        }
        out.insert(format!("0x{:X}", n * MARKER_STRIDE), e);
    }
    Value::Object(out)
}

/// The marker argument of [`hud_row`]: none (no +0x40), the structure's marker, or "clear".
#[derive(Clone, Debug)]
pub enum Mark {
    None,
    On(Value),
    Clear,
}

/// `hud_row`: the event's HUD line (Auth 0x80802A1B). `timer` = (seconds, start: an int or "$time").
pub fn hud_row(
    slot_text: &str,
    state: i64,
    count: i64,
    total: i64,
    timer: Option<(f64, Value)>,
    target: Option<&str>,
    marker: &Mark,
) -> Value {
    let parts: Vec<&str> = slot_text.split('/').collect();
    let (b, t, ix) = (
        parts.first().copied().unwrap_or(""),
        parts
            .get(1)
            .and_then(|x| x.parse::<i64>().ok())
            .unwrap_or(0),
        parts
            .get(2)
            .and_then(|x| x.parse::<i64>().ok())
            .unwrap_or(0),
    );
    let mut value = if state == 0 {
        json!({"0x0": 0, "0x2C0": -1, "0xC": 0})
    } else {
        let mut v = json!({"0x0": state, "0x2C0": -1, "0x30": count, "0x34": total, "0xC": 1});
        if let Some((secs, start)) = timer {
            let tenths = (secs * 10.0).round_ties_even() as i64;
            v["0x10"] = json!({"0x0": 1, "0x4": 0, "0x8": tenths, "0xC": 0, "0x10": tenths, "0x14": start, "0x18": 1.0});
        }
        if let Some(tg) = target.filter(|t| !t.is_empty()) {
            v["0x38"] = json!(format!("$slot:{tg}"));
        }
        v
    };
    match marker {
        Mark::None => {}
        Mark::On(m) => value["0x40"] = marker_struct(m),
        Mark::Clear => value["0x40"] = marker_struct(&Value::Null),
    }
    json!({"slot": {"bundle": b, "type": t, "index": ix}, "auth": HUD_AUTH, "has_sense": true, "value": value})
}

/// `text_of`: (title, sub) of notice `key`, or None when that notice is off.
pub fn text_of(
    c: &Map<String, Value>,
    key: &str,
    tier: Option<&str>,
    n: Option<i64>,
    fail_at: Option<i64>,
) -> Option<(String, String)> {
    let entry = c.get("texts").and_then(|t| t.get(key))?.as_array()?;
    if entry.is_empty() {
        return None;
    }
    let mut w = words(c);
    let tier = tier.unwrap_or("").to_string();
    w.insert("Tier", capitalize_first(&tier));
    w.insert("tier", tier);
    w.insert("n", n.unwrap_or(0).to_string());
    w.insert(
        "fail_at",
        fail_at
            .map(|x| x.to_string())
            .or_else(|| c.get("fail_at").map(|v| v.to_string()))
            .unwrap_or_else(|| "None".into()),
    );
    let one = |v: Option<&Value>| -> Option<String> {
        let t = v.map(|x| {
            x.as_str()
                .map(str::to_string)
                .unwrap_or_else(|| x.to_string())
        })?;
        format(&t, &w)
    };
    Some((one(entry.first())?, one(entry.get(1))?))
}

/// `tier_of`.
pub fn tier_of(breaches: i64, fail_at: i64, tiers: Option<&Value>) -> &'static str {
    let half = (fail_at.div_euclid(2)).max(1);
    if let Some(t) = tiers.and_then(Value::as_object).filter(|t| !t.is_empty()) {
        if breaches <= t.get("gold").and_then(js::int).unwrap_or(0) {
            return "gold";
        }
        return if breaches <= t.get("silver").and_then(js::int).unwrap_or(half) {
            "silver"
        } else {
            "bronze"
        };
    }
    if breaches <= 0 {
        "gold"
    } else if breaches <= half {
        "silver"
    } else {
        "bronze"
    }
}

/// `tier_by_time`.
pub fn tier_by_time(left_s: f64, timeout_s: f64, th: Option<&Value>) -> &'static str {
    let get = |k: &str, d: f64| th.and_then(|t| t.get(k)).and_then(js::float).unwrap_or(d);
    let frac = left_s / timeout_s.max(1e-9);
    if frac >= get("gold", 0.5) {
        "gold"
    } else if frac >= get("silver", 0.2) {
        "silver"
    } else {
        "bronze"
    }
}

/// fr7_cave `_clock_text`: m:ss.
pub fn clock_text(secs: f64) -> String {
    let s = secs.round_ties_even().max(0.0) as i64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Python's round(x, n) on a float (half to even on the decimal digits, as CPython's correctly rounded repr does for these values).
pub fn round_n(x: f64, n: i32) -> f64 {
    let p = 10f64.powi(n);
    let y = x * p;
    let r = y.round();
    let r = if (y - y.trunc()).abs() == 0.5 {
        2.0 * (y / 2.0).round()
    } else {
        r
    };
    r / p
}

/// What the event does through its host (the Python's env object).
pub trait Env {
    /// the characters of the members standing (spawned) in the event's bubble
    fn present(&mut self) -> Vec<i64>;
    fn settled(&mut self) -> bool;
    /// -> the placed squads: (squad, cells, objective, task)
    fn place(&mut self, specs: &[Value]) -> Vec<Value>;
    fn alive(&mut self, squad: &str) -> Option<i64>;
    /// CROTA-E1 count_lost: a unit of the squad's current generation died (None = the env has no such record)
    fn fought(&mut self, _squad: &str) -> Option<bool> {
        None
    }
    fn clear(&mut self, squads: &[String]);
    fn hud(&mut self, row: Value);
    fn sequence(&mut self, slots: &[String]);
    fn form(&mut self, name: &str);
    fn reward(&mut self, character: i64, tables: &Value, n: i64, tag: &str) -> Value;
    fn emit(&mut self, name: &str, fields: Value);
    fn waypoint(&mut self, spec: &Value);
    fn notice(&mut self, title: &str, sub: &str, ttl_s: f64, countdown_s: Option<f64>);
    fn activity_time(&mut self) -> Option<i64>;
    fn log(&mut self, fields: Value);
    /// CAVE-E1 (fr7_cave `_event_keys`): kills of these squads roll `table` for `ttl_s`
    fn squad_table(&mut self, _squads: &[String], _table: &str, _ttl_s: f64) {}
    /// fr7_cave `_event_drop`
    fn squad_table_drop(&mut self, _squads: &[String]) {}
    /// CHAIN-2 `_lost_now` (the env's `_lost`): the units the squad's current generation lost (None = no record)
    fn lost(&mut self, _squad: &str) -> Option<i64> {
        None
    }
}

/// CHAIN-2 HoldRunner defaults (moon_events_x360 `HOLD`).
fn hold_default(k: &str) -> f64 {
    match k {
        "hold_s" => 150.0,
        "respawn_s" => 8.0,
        "stream_grace_s" => 25.0,
        "retry_s" => 10.0,
        "max_fails" => 4.0,
        "wipe_confirm_s" => 3.0,
        "rebreach_s" => 15.0,
        "quiet_end_s" => 12.0,
        "closing_every_s" => 25.0,
        _ => 0.0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamState {
    Wait,
    Up,
    Dropped,
}

/// One stream of THE CHAIN's hold (`cur["streams"][key]`).
#[derive(Clone, Debug)]
struct Stream {
    spec: Value,
    lane: String,
    state: StreamState,
    next_at: f64,
    t: f64,
    seen: bool,
    fails: i64,
    zero_since: Option<f64>,
    breach_next: Option<f64>,
    n: i64,
    lost: i64,
    closing: bool,
}

fn text_of_value(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

#[derive(Clone, Debug)]
struct Placement {
    t: f64,
    keys: Vec<String>,
    closing: bool,
}

#[derive(Clone, Debug)]
struct Cur {
    warn_until: f64,
    t0: Option<f64>,
    wave: i64,
    placed: BTreeMap<i64, Placement>,
    seen: BTreeSet<String>,
    gave_up: Vec<String>,
    breaches: i64,
    breached: BTreeSet<String>,
    who: BTreeSet<i64>,
    wave_done_at: Option<f64>,
    t_act: Option<i64>,
    hide_at: Option<f64>,
    /// CAVE-E1: wave 1's time (first_wave_delay_s after the start)
    first_at: Option<f64>,
    /// CHAIN-2 hold: the streams, the placement serial, the last closing notice, the units lost
    streams: BTreeMap<String, Stream>,
    serial: i64,
    last_closing: Option<f64>,
    kills: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Warn,
    Run,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Warn => "warn",
            Phase::Run => "run",
        }
    }
}

/// `Runner`: one shared instance's (or one solo console's) event.
pub struct Runner {
    pub cfg: Map<String, Value>,
    pub phase: Phase,
    since: Option<f64>,
    next_at: Option<f64>,
    cur: Option<Cur>,
    after_at: Option<f64>,
    away_since: Option<f64>,
    /// another event of the same owner is up (one event at a time per instance)
    pub hold: bool,
    /// (result, reason, tier) of the events run
    pub done: Vec<(String, Option<String>, Option<String>)>,
    /// the clock of the last end (fr7_cave event_active's stream_resume_s)
    pub ended_at: Option<f64>,
}

impl Runner {
    pub fn new(cfg: Map<String, Value>) -> Runner {
        Runner {
            cfg,
            phase: Phase::Idle,
            since: None,
            next_at: None,
            cur: None,
            after_at: None,
            away_since: None,
            hold: false,
            done: Vec::new(),
            ended_at: None,
        }
    }

    fn waves(&self) -> Vec<Vec<Value>> {
        self.cfg
            .get("waves")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|w| w.as_array().cloned().unwrap_or_default())
            .collect()
    }

    pub fn total(&self) -> i64 {
        self.waves().len() as i64
    }

    fn mark(&self, on: bool) -> Mark {
        match self.cfg.get("marker") {
            Some(m) if js::truthy(Some(m)) => {
                if on {
                    Mark::On(m.clone())
                } else {
                    Mark::Clear
                }
            }
            _ => Mark::None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn say(
        &self,
        env: &mut dyn Env,
        key: &str,
        ttl: f64,
        countdown: Option<f64>,
        tier: Option<&str>,
        n: Option<i64>,
        fail_at: Option<i64>,
    ) {
        if let Some((t, sub)) = text_of(&self.cfg, key, tier, n, fail_at) {
            match countdown.filter(|c| *c != 0.0) {
                Some(c) => env.notice(&t, &sub, ttl, Some(c)),
                None => env.notice(&t, &sub, ttl, None),
            }
        }
    }

    fn hud(&self, env: &mut dyn Env, state: i64, count: i64, total: i64, marker: Mark) {
        if js::truthy(self.cfg.get("hud")) {
            env.hud(hud_row(
                s(&self.cfg, "hud"),
                state,
                count,
                total,
                None,
                None,
                &marker,
            ));
        }
    }

    pub fn tick(&mut self, now: f64, env: &mut dyn Env) -> Phase {
        if self.after_at.is_some_and(|a| now >= a) {
            self.after_at = None;
            let form = self
                .cfg
                .get("after")
                .and_then(|x| x.get("form"))
                .filter(|x| js::truthy(Some(x)))
                .map(|x| {
                    x.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| x.to_string())
                });
            if !env.present().is_empty() {
                if let Some(form) = form {
                    env.form(&form);
                }
            }
        }
        if self
            .cur
            .as_ref()
            .and_then(|c| c.hide_at)
            .is_some_and(|h| now >= h)
        {
            self.hud(env, 0, 0, 1, self.mark(false));
            self.cur = None;
        }
        let present = !env.present().is_empty();
        if matches!(self.phase, Phase::Warn | Phase::Run) {
            if present {
                self.away_since = None;
            } else {
                let away = *self.away_since.get_or_insert(now);
                if now - away >= f(&self.cfg, "abandon_s") {
                    self.finish(now, "abandoned", None, env);
                    return self.phase;
                }
            }
        }
        match self.phase {
            Phase::Idle => {
                if !present || !env.settled() {
                    if !present {
                        self.since = None;
                    }
                    return self.phase;
                }
                if self.since.is_none() {
                    self.since = Some(now);
                    let first = now + f(&self.cfg, "first_after_s");
                    self.next_at = Some(self.next_at.unwrap_or(0.0).max(first));
                }
                if self.next_at.is_some_and(|n| now >= n) && self.total() > 0 && !self.hold {
                    self.announce(now, env);
                }
            }
            Phase::Warn => {
                if self.cur.as_ref().is_some_and(|c| now >= c.warn_until) {
                    self.start(now, env);
                }
            }
            Phase::Run => {
                self.participants(env);
                if self.hold_mode() {
                    self.hold_run(now, env);
                } else {
                    self.run(now, env);
                }
            }
        }
        if matches!(self.phase, Phase::Warn | Phase::Run) && js::truthy(self.cfg.get("waypoint")) {
            let w = self.waypoint_spec(now);
            env.waypoint(&w);
        }
        self.phase
    }

    fn hold_mode(&self) -> bool {
        self.cfg.get("mode").and_then(Value::as_str) == Some("hold")
    }

    /// `_hv`: a hold value (the event's, else HOLD's)
    fn hv(&self, k: &str) -> f64 {
        self.cfg
            .get(k)
            .filter(|v| !v.is_null())
            .and_then(js::float)
            .unwrap_or_else(|| hold_default(k))
    }

    /// `_hold_say`: hold_texts (else HOLD_TEXTS) with name / structure / Structure
    fn hold_say(&self, env: &mut dyn Env, key: &str, ttl: f64, countdown: Option<f64>) {
        let entry = match self.cfg.get("hold_texts").and_then(|t| t.get(key)) {
            Some(e) => e.clone(),
            None => match key {
                "hold" => json!(["{name}", "Hold {structure}."]),
                "phase" => json!(["{name}", "More Hive inbound."]),
                _ => Value::Null,
            },
        };
        let Some(e) = entry.as_array().filter(|e| e.len() >= 2) else {
            return;
        };
        let w = words(&self.cfg);
        let one = |v: &Value| format(&text_of_value(Some(v)), &w);
        if let (Some(t), Some(sub)) = (one(&e[0]), one(&e[1])) {
            env.notice(&t, &sub, ttl, countdown.filter(|c| *c != 0.0));
        }
    }

    /// HoldRunner `_start`
    fn hold_start(&mut self, now: f64, env: &mut dyn Env) {
        let t_act = env.activity_time();
        if let Some(c) = self.cur.as_mut() {
            c.t0 = Some(now);
            c.t_act = t_act;
            c.streams.clear();
            c.serial = 0;
            c.last_closing = None;
            c.kills = 0;
        }
        self.phase = Phase::Run;
        self.participants(env);
        let hold = self.hv("hold_s");
        let who: Vec<i64> = self
            .cur
            .as_ref()
            .map(|c| c.who.iter().copied().collect())
            .unwrap_or_default();
        env.log(json!({"phase": "start", "event_id": self.cfg.get("id"), "mode": "hold", "hold_s": hold,
                       "structure": self.cfg.get("structure").and_then(|s| s.get("objective")).cloned().unwrap_or(Value::Null),
                       "participants": who, "phases": self.total(), "fail_at": i(&self.cfg, "fail_at")}));
        let tb: Vec<String> = self
            .cfg
            .get("take_back")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|v| text_of_value(Some(v)))
            .collect();
        if !tb.is_empty() {
            env.clear(&tb);
            env.log(json!({"phase": "take_back", "squads": tb,
                           "hint": "CHAIN-2: residents on the streams' spawn areas taken back for the hold (back at the next entry)"}));
        }
        self.hold_say(env, "hold", 6.0, Some(hold));
        self.hold_run(now, env);
    }

    /// HoldRunner `_phase_in`
    fn phase_in(&mut self, now: f64, k: i64, env: &mut dyn Env) {
        let specs = self.waves().get(k as usize).cloned().unwrap_or_default();
        let hold = self.hv("hold_s");
        let Some(c) = self.cur.as_mut() else { return };
        c.wave = k;
        let mut joined = Vec::new();
        for sp in &specs {
            let key = text_of_value(sp.get("squad"));
            let st = c.streams.entry(key.clone()).or_insert_with(|| Stream {
                spec: Value::Null,
                lane: String::new(),
                state: StreamState::Wait,
                next_at: now + sp.get("delay_s").and_then(js::float).unwrap_or(0.0),
                t: now,
                seen: false,
                fails: 0,
                zero_since: None,
                breach_next: None,
                n: 0,
                lost: 0,
                closing: false,
            });
            st.spec = sp.clone();
            st.lane = match sp.get("lane").filter(|l| js::truthy(Some(l))) {
                Some(l) => text_of_value(Some(l)),
                None => key.clone(),
            };
            if st.state == StreamState::Dropped {
                st.state = StreamState::Wait;
                st.fails = 0;
                st.next_at = now;
            }
            joined.push(key);
        }
        let t0 = c.t0.unwrap_or(now);
        let squads: Vec<Value> = specs
            .iter()
            .map(|sp| {
                json!([
                    sp.get("squad"),
                    sp.get("cells"),
                    sp.get("objective"),
                    sp.get("task")
                ])
            })
            .collect();
        env.log(json!({"phase": "wave", "event_id": self.cfg.get("id"), "wave": k, "mode": "hold", "joined": joined,
                       "at_s": round_n(now - t0, 1), "squads": squads}));
        if k > 0 {
            self.hold_say(env, "phase", 5.0, Some((hold - (now - t0)).max(1.0)));
        }
    }

    /// HoldRunner `_stream`: an "up" stream seen / wiped / given up
    fn stream(&mut self, now: f64, key: &str, env: &mut dyn Env) {
        let n = Self::alive(env, key);
        let (confirm, grace, retry, max_fails, respawn) = (
            self.hv("wipe_confirm_s"),
            self.hv("stream_grace_s"),
            self.hv("retry_s"),
            self.hv("max_fails") as i64,
            self.hv("respawn_s"),
        );
        let Some(c) = self.cur.as_mut() else { return };
        let Some(st) = c.streams.get_mut(key) else {
            return;
        };
        if n.is_some_and(|n| n > 0) {
            st.seen = true;
            st.zero_since = None;
            c.seen.insert(key.to_string());
            return;
        }
        if !st.seen && env.fought(key) == Some(true) {
            st.seen = true;
            c.seen.insert(key.to_string());
        }
        if st.seen {
            let z = match st.zero_since {
                Some(z) if z != 0.0 => z,
                _ => now,
            };
            st.zero_since = Some(z);
            if now - z >= confirm {
                let lost = env.lost(key);
                if let Some(l) = lost.filter(|l| *l != 0) {
                    st.lost += l;
                    c.kills += l;
                }
                st.state = StreamState::Wait;
                st.next_at = now
                    + st.spec
                        .get("respawn_s")
                        .and_then(js::float)
                        .filter(|r| *r != 0.0)
                        .unwrap_or(respawn);
                st.zero_since = None;
                env.log(
                    json!({"phase": "wiped", "squad": key, "placement": st.n, "lost": lost,
                               "up_s": round_n(now - st.t, 1), "kills": c.kills}),
                );
            }
            return;
        }
        if now - st.t >= grace {
            st.fails += 1;
            env.clear(&[key.to_string()]);
            if !c.gave_up.iter().any(|g| g == key) {
                c.gave_up.push(key.to_string());
            }
            if st.fails >= max_fails {
                st.state = StreamState::Dropped;
            } else {
                st.state = StreamState::Wait;
                st.next_at = now + retry;
            }
            env.log(json!({"phase": "gave_up", "squad": key, "placement": st.n, "fails": st.fails,
                           "dropped": st.state == StreamState::Dropped,
                           "hint": "CHAIN-2: no unit of this placement showed within stream_grace_s: taken back, tried again retry_s later"}));
        }
    }

    /// HoldRunner `_breach_streams`
    fn breach_streams(&mut self, now: f64, env: &mut dyn Env) {
        let (bs, rb) = (f(&self.cfg, "breach_s"), self.hv("rebreach_s"));
        let close = self
            .cfg
            .get("close_warn_s")
            .and_then(js::float)
            .unwrap_or(0.0);
        let every = self.hv("closing_every_s");
        let fail_at = i(&self.cfg, "fail_at");
        let keys: Vec<String> = self
            .cur
            .as_ref()
            .map(|c| c.streams.keys().cloned().collect())
            .unwrap_or_default();
        for key in keys {
            let Some(st) = self.cur.as_ref().and_then(|c| c.streams.get(&key)).cloned() else {
                continue;
            };
            if st.state != StreamState::Up {
                continue;
            }
            let age = now - st.t;
            if age < bs {
                if close > 0.0 && age >= bs - close && st.seen && !st.closing {
                    let c = self.cur.as_mut().expect("cur");
                    if let Some(x) = c.streams.get_mut(&key) {
                        x.closing = true;
                    }
                    if c.last_closing.is_none_or(|l| now - l >= every) {
                        c.last_closing = Some(now);
                        self.say(env, "closing", NOTICE_CLOSING, None, None, None, None);
                        env.log(
                            json!({"phase": "closing", "squad": key, "in_s": round_n(bs - age, 1)}),
                        );
                    }
                }
                continue;
            }
            if now < st.breach_next.unwrap_or(0.0) {
                continue;
            }
            let Some(n) = Self::alive(env, &key).filter(|n| *n > 0) else {
                continue;
            };
            let total = {
                let c = self.cur.as_mut().expect("cur");
                c.breaches += n;
                c.breached.insert(key.clone());
                if let Some(x) = c.streams.get_mut(&key) {
                    x.breach_next = Some(if rb > 0.0 { now + rb } else { f64::INFINITY });
                }
                c.breaches
            };
            self.say(
                env,
                "breach",
                NOTICE_BREACH,
                None,
                None,
                Some(total.min(fail_at)),
                Some(fail_at),
            );
            env.log(json!({"phase": "breach", "squad": key, "placement": st.n, "alive": n, "breaches": total, "fail_at": fail_at,
                           "age_s": round_n(age, 1),
                           "hint": "CHAIN-2: a placement alive breach_s after it went out (and every rebreach_s after) counts its units"}));
        }
    }

    /// HoldRunner `_run`
    fn hold_run(&mut self, now: f64, env: &mut dyn Env) {
        let Some(t0) = self.cur.as_ref().and_then(|c| c.t0) else {
            return;
        };
        let el = now - t0;
        let hold = self.hv("hold_s");
        let at: Vec<f64> = self
            .cfg
            .get("phase_at_s")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|v| js::float(v).unwrap_or(0.0))
            .collect();
        let total = self.total();
        for _ in 0..64 {
            let k = self.cur.as_ref().map_or(total, |c| c.wave) + 1;
            if k >= total {
                break;
            }
            let start = at
                .get(k as usize)
                .copied()
                .unwrap_or(hold * k as f64 / total as f64);
            if el < start {
                break;
            }
            self.phase_in(now, k, env);
        }
        let ups: Vec<String> = self
            .cur
            .as_ref()
            .map(|c| {
                c.streams
                    .iter()
                    .filter(|(_, s)| s.state == StreamState::Up)
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default();
        for key in ups {
            self.stream(now, &key, env);
        }
        self.breach_streams(now, env);
        if self
            .cur
            .as_ref()
            .is_some_and(|c| c.breaches >= i(&self.cfg, "fail_at"))
        {
            self.finish(now, "fail", Some("breached"), env);
            return;
        }
        if el >= hold {
            self.finish(now, "complete", None, env);
            return;
        }
        if hold - el < self.hv("quiet_end_s") {
            return;
        }
        let Some(c) = self.cur.as_mut() else { return };
        let mut busy: BTreeSet<String> = c
            .streams
            .values()
            .filter(|s| s.state == StreamState::Up)
            .map(|s| s.lane.clone())
            .collect();
        let mut order: Vec<(f64, String)> = c
            .streams
            .iter()
            .map(|(k, s)| (s.next_at, k.clone()))
            .collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let mut due = Vec::new();
        for (_, key) in order {
            let st = &c.streams[&key];
            if st.state != StreamState::Wait || now < st.next_at || busy.contains(&st.lane) {
                continue;
            }
            busy.insert(st.lane.clone());
            due.push(key);
        }
        if due.is_empty() {
            return;
        }
        let specs: Vec<Value> = due.iter().map(|k| c.streams[k].spec.clone()).collect();
        let placed = env.place(&specs);
        let got: BTreeMap<String, Value> = placed
            .iter()
            .filter_map(|p| {
                p.get("squad")
                    .and_then(Value::as_str)
                    .map(|s| (s.to_string(), p.clone()))
            })
            .collect();
        let c = self.cur.as_mut().expect("cur");
        c.serial += 1;
        let mut squads = Vec::new();
        for key in &due {
            if let Some(st) = c.streams.get_mut(key) {
                st.state = StreamState::Up;
                st.t = now;
                st.seen = false;
                st.zero_since = None;
                st.closing = false;
                st.breach_next = None;
                st.n += 1;
                let g = got.get(key);
                squads.push(json!([
                    key,
                    g.and_then(|g| g.get("cells")),
                    g.and_then(|g| g.get("generation")),
                    st.n
                ]));
            }
        }
        c.placed.insert(
            c.serial,
            Placement {
                t: now,
                keys: due.clone(),
                closing: false,
            },
        );
        let serial = c.serial;
        env.log(json!({"phase": "place", "event_id": self.cfg.get("id"), "at_s": round_n(el, 1), "serial": serial, "squads": squads}));
    }

    fn cave(&self) -> bool {
        self.cfg.get("mode").and_then(Value::as_str) == Some("cave")
    }

    fn left(&self, now: f64) -> f64 {
        let t = f(&self.cfg, "timeout_s");
        match self.cur.as_ref().and_then(|c| c.t0) {
            Some(t0) => (t - (now - t0)).max(0.0),
            None => t,
        }
    }

    /// `_waypoint_spec` (CaveRunner: the run's sub line "wave {k} of {n}  {left}")
    fn waypoint_spec(&self, now: f64) -> Value {
        let wp = self.cfg.get("waypoint").cloned().unwrap_or(Value::Null);
        let fmt = self
            .cfg
            .get("waypoint_sub_run")
            .filter(|v| js::truthy(Some(v)))
            .and_then(Value::as_str);
        let (Some(fmt), true, Some(c)) = (
            fmt,
            self.cave() && self.phase == Phase::Run,
            self.cur.as_ref(),
        ) else {
            return wp;
        };
        if c.t0.is_none() {
            return wp;
        }
        let mut w = words(&self.cfg);
        w.remove("name");
        w.insert("k", (c.wave.max(0) + 1).to_string());
        w.insert("n", self.total().to_string());
        w.insert("left", clock_text(self.left(now)));
        match format(fmt, &w) {
            Some(sub) => {
                let mut wp = wp;
                wp["sub"] = json!(sub);
                wp
            }
            None => wp,
        }
    }

    fn participants(&mut self, env: &mut dyn Env) {
        let here = env.present();
        if let Some(c) = self.cur.as_mut() {
            c.who.extend(here);
        }
    }

    fn announce(&mut self, now: f64, env: &mut dyn Env) {
        self.cur = Some(Cur {
            warn_until: now + f(&self.cfg, "warn_s"),
            t0: None,
            wave: -1,
            placed: BTreeMap::new(),
            seen: BTreeSet::new(),
            gave_up: Vec::new(),
            breaches: 0,
            breached: BTreeSet::new(),
            who: BTreeSet::new(),
            wave_done_at: None,
            t_act: None,
            hide_at: None,
            first_at: None,
            streams: BTreeMap::new(),
            serial: 0,
            last_closing: None,
            kills: 0,
        });
        self.phase = Phase::Warn;
        if js::truthy(self.cfg.get("waypoint")) {
            let w = self.waypoint_spec(now);
            env.waypoint(&w);
        }
        self.hud(env, 1, 0, self.total(), self.mark(true));
        if let Some(st) = self
            .cfg
            .get("seq")
            .and_then(|q| q.get("start"))
            .filter(|x| js::truthy(Some(x)))
        {
            env.sequence(&[st.as_str().unwrap_or("").to_string()]);
        }
        let warn = f(&self.cfg, "warn_s");
        self.say(env, "warn", warn, Some(warn), None, None, None);
        env.log(json!({"phase": "warn", "event_id": self.cfg.get("id"), "waves": self.total(), "warn_s": self.cfg.get("warn_s")}));
    }

    fn line(&self, env: &mut dyn Env, cleared: i64, k: i64) {
        if !js::truthy(self.cfg.get("hud")) {
            return;
        }
        let Some(c) = self.cur.as_ref() else { return };
        let waves = self.waves();
        let mut target = None;
        if 0 <= k
            && k < self.total()
            && (js::truthy(self.cfg.get("line_target")) || !js::truthy(self.cfg.get("marker")))
        {
            target = waves[k as usize]
                .first()
                .and_then(|w| w.get("squad"))
                .and_then(Value::as_str)
                .map(str::to_string);
        }
        let timed = self
            .cfg
            .get("hud_timer")
            .is_none_or(|v| js::truthy(Some(v)));
        let timer = timed.then(|| {
            (
                f(&self.cfg, "timeout_s"),
                c.t_act.map_or(json!("$time"), |t| json!(t)),
            )
        });
        let mut row = hud_row(
            s(&self.cfg, "hud"),
            3,
            cleared,
            self.total(),
            timer,
            target.as_deref(),
            &self.mark(true),
        );
        if !timed {
            if let Some(v) = row["value"].as_object_mut() {
                v.remove("0xC");
            }
        }
        env.hud(row);
    }

    fn start(&mut self, now: f64, env: &mut dyn Env) {
        if self.hold_mode() {
            self.hold_start(now, env);
            return;
        }
        let t_act = env.activity_time();
        if let Some(c) = self.cur.as_mut() {
            c.t0 = Some(now);
            c.t_act = t_act;
        }
        self.phase = Phase::Run;
        self.participants(env);
        if self.cave() {
            // CaveRunner._start: take the stream's squads back, wave 1 first_wave_delay_s later
            let tb: Vec<String> = self
                .cfg
                .get("take_back")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| v.to_string())
                })
                .collect();
            if !tb.is_empty() {
                env.clear(&tb);
            }
            let first = now
                + self
                    .cfg
                    .get("first_wave_delay_s")
                    .and_then(js::float)
                    .unwrap_or(3.0);
            if let Some(c) = self.cur.as_mut() {
                c.first_at = Some(first);
            }
            let who: Vec<i64> = self
                .cur
                .as_ref()
                .map(|c| c.who.iter().copied().collect())
                .unwrap_or_default();
            env.log(json!({"phase": "start", "event_id": self.cfg.get("id"), "mode": "cave", "participants": who, "waves": self.total(),
                           "timeout_s": f(&self.cfg, "timeout_s"), "take_back": if tb.is_empty() { Value::Null } else { json!(tb) },
                           "tier_by": self.cfg.get("tier_by")}));
            if now >= first {
                self.place(now, 0, env);
            }
            return;
        }
        self.line(env, 0, 0);
        let who: Vec<i64> = self
            .cur
            .as_ref()
            .map(|c| c.who.iter().copied().collect())
            .unwrap_or_default();
        env.log(json!({"phase": "start", "event_id": self.cfg.get("id"),
                       "structure": self.cfg.get("structure").and_then(|s| s.get("objective")).cloned().unwrap_or(Value::Null),
                       "participants": who}));
        self.place(now, 0, env);
    }

    fn place(&mut self, now: f64, k: i64, env: &mut dyn Env) {
        let specs = self.waves().get(k as usize).cloned().unwrap_or_default();
        if let Some(c) = self.cur.as_mut() {
            c.wave = k;
            c.wave_done_at = None;
        }
        let placed = env.place(&specs);
        let mut keys: Vec<String> = placed
            .iter()
            .filter_map(|p| p.get("squad").and_then(Value::as_str).map(str::to_string))
            .collect();
        if keys.is_empty() {
            keys = specs
                .iter()
                .map(|sp| {
                    sp.get("squad")
                        .and_then(Value::as_str)
                        .unwrap_or("None")
                        .to_string()
                })
                .collect();
        }
        if let Some(c) = self.cur.as_mut() {
            c.placed.insert(
                k,
                Placement {
                    t: now,
                    keys,
                    closing: false,
                },
            );
        }
        if k > 0 {
            self.line(env, k, k);
        }
        let squads: Vec<Value> = placed
            .iter()
            .map(|p| {
                json!([
                    p.get("squad"),
                    p.get("cells"),
                    p.get("objective"),
                    p.get("task")
                ])
            })
            .collect();
        env.log(
            json!({"phase": "wave", "event_id": self.cfg.get("id"), "wave": k, "squads": squads}),
        );
        if self.cave() {
            let keys = self
                .cur
                .as_ref()
                .and_then(|c| c.placed.get(&k))
                .map(|p| p.keys.clone())
                .unwrap_or_default();
            if let Some(t) = self
                .cfg
                .get("kill_table")
                .filter(|t| js::truthy(Some(t)))
                .and_then(Value::as_str)
            {
                if !keys.is_empty() {
                    env.squad_table(&keys, t, f(&self.cfg, "timeout_s") + 120.0);
                }
            }
            let entry = self
                .cfg
                .get("cave_texts")
                .and_then(|t| t.get("wave"))
                .cloned()
                .unwrap_or_else(|| json!(["{objective}", "Wave {k} of {n}"]));
            if let Some(e) = entry.as_array().filter(|e| e.len() >= 2) {
                let mut w = BTreeMap::new();
                w.insert("name", s(&self.cfg, "name").to_string());
                w.insert("objective", s(&self.cfg, "objective").to_string());
                w.insert("structure", s(&self.cfg, "structure_name").to_string());
                w.insert("k", (k + 1).to_string());
                w.insert("n", self.total().to_string());
                let one = |v: &Value| format(v.as_str().unwrap_or(""), &w);
                if let (Some(t), Some(sub)) = (one(&e[0]), one(&e[1])) {
                    let ttl = self
                        .cfg
                        .get("wave_notice_s")
                        .and_then(js::float)
                        .unwrap_or(6.0);
                    env.notice(&t, &sub, ttl, Some(self.left(now).max(1.0)));
                }
            }
        }
    }

    fn alive(env: &mut dyn Env, key: &str) -> Option<i64> {
        env.alive(key)
    }

    /// -> wiped?
    fn wave_state(&mut self, now: f64, k: i64, env: &mut dyn Env) -> bool {
        let grace = f(&self.cfg, "grace_s");
        let Some(c) = self.cur.as_mut() else {
            return false;
        };
        let Some(p) = c.placed.get(&k).cloned() else {
            return false;
        };
        let (mut wiped, mut gave_up) = (true, Vec::new());
        for key in &p.keys {
            if c.gave_up.contains(key) {
                continue;
            }
            let n = Self::alive(env, key);
            if n.is_some_and(|n| n > 0) {
                c.seen.insert(key.clone());
                wiped = false;
            } else if !c.seen.contains(key) && env.fought(key) == Some(true) {
                c.seen.insert(key.clone());
            } else if !c.seen.contains(key) {
                if now - p.t < grace {
                    wiped = false;
                } else {
                    c.gave_up.push(key.clone());
                    gave_up.push(key.clone());
                }
            }
        }
        if !gave_up.is_empty() {
            env.clear(&gave_up);
            env.log(json!({"phase": "gave_up", "wave": k, "squads": gave_up,
                           "hint": "the client reported no units for these squads within grace_s: taken back"}));
        }
        wiped
    }

    fn breach(&mut self, now: f64, k: i64, env: &mut dyn Env) {
        let breach_s = f(&self.cfg, "breach_s");
        let fail_at = i(&self.cfg, "fail_at");
        let Some(p) = self.cur.as_ref().and_then(|c| c.placed.get(&k)).cloned() else {
            return;
        };
        if now - p.t < breach_s {
            let close = self
                .cfg
                .get("close_warn_s")
                .and_then(js::float)
                .unwrap_or(0.0);
            if close > 0.0 && now - p.t >= breach_s - close && !p.closing {
                let gave = self
                    .cur
                    .as_ref()
                    .map(|c| c.gave_up.clone())
                    .unwrap_or_default();
                let mut any = false;
                for key in p.keys.iter().filter(|k| !gave.contains(k)) {
                    if Self::alive(env, key).unwrap_or(0) > 0 {
                        any = true;
                        break;
                    }
                }
                if any {
                    if let Some(pl) = self.cur.as_mut().and_then(|c| c.placed.get_mut(&k)) {
                        pl.closing = true;
                    }
                    self.say(env, "closing", NOTICE_CLOSING, None, None, None, None);
                    env.log(json!({"phase": "closing", "wave": k, "in_s": round_n(breach_s - (now - p.t), 1)}));
                }
            }
            return;
        }
        for key in &p.keys {
            let skip = self
                .cur
                .as_ref()
                .is_some_and(|c| c.breached.contains(key) || c.gave_up.contains(key));
            if skip {
                continue;
            }
            let n = Self::alive(env, key);
            if let Some(n) = n.filter(|n| *n > 0) {
                let total = {
                    let c = self.cur.as_mut().expect("cur");
                    c.breached.insert(key.clone());
                    c.breaches += n;
                    c.breaches
                };
                self.say(
                    env,
                    "breach",
                    NOTICE_BREACH,
                    None,
                    None,
                    Some(total.min(fail_at)),
                    Some(fail_at),
                );
                env.log(json!({"phase": "breach", "wave": k, "squad": key, "alive": n, "breaches": total, "fail_at": fail_at,
                               "hint": "a wave squad alive breach_s after its placement counts as having reached the structure (the server sees no positions)"}));
            }
        }
    }

    fn run(&mut self, now: f64, env: &mut dyn Env) {
        let Some((t0, k)) = self.cur.as_ref().map(|c| (c.t0.unwrap_or(now), c.wave)) else {
            return;
        };
        if self.cave() && k < 0 {
            let first = self.cur.as_ref().and_then(|c| c.first_at).unwrap_or(now);
            if now - t0 > f(&self.cfg, "timeout_s") {
                self.finish(now, "fail", Some("time"), env);
            } else if now >= first {
                self.place(now, 0, env);
            }
            return;
        }
        if now - t0 > f(&self.cfg, "timeout_s") {
            self.finish(now, "fail", Some("time"), env);
            return;
        }
        if self.cfg.get("breaches") != Some(&Value::Bool(false)) {
            self.breach(now, k, env);
        }
        if self
            .cur
            .as_ref()
            .is_some_and(|c| c.breaches >= i(&self.cfg, "fail_at"))
        {
            self.finish(now, "fail", Some("breached"), env);
            return;
        }
        if !self.wave_state(now, k, env) {
            if let Some(c) = self.cur.as_mut() {
                c.wave_done_at = None;
            }
            return;
        }
        let done_at = {
            let c = self.cur.as_mut().expect("cur");
            *c.wave_done_at.get_or_insert(now)
        };
        if k + 1 < self.total() {
            if now - done_at >= f(&self.cfg, "wave_delay_s").max(f(&self.cfg, "confirm_s")) {
                self.place(now, k + 1, env);
            }
        } else if now - done_at >= f(&self.cfg, "confirm_s") {
            self.finish(now, "complete", None, env);
        }
    }

    fn time_left(&self, now: f64, c: &Cur) -> f64 {
        match c.t0 {
            Some(t0) => (f(&self.cfg, "timeout_s") - (c.wave_done_at.unwrap_or(now) - t0)).max(0.0),
            None => 0.0,
        }
    }

    fn tier(&self, now: f64, c: &Cur) -> &'static str {
        if s(&self.cfg, "tier_by") == "time_left" {
            return tier_by_time(
                self.time_left(now, c),
                f(&self.cfg, "timeout_s"),
                self.cfg.get("time_tiers"),
            );
        }
        tier_of(c.breaches, i(&self.cfg, "fail_at"), self.cfg.get("tiers"))
    }

    fn end_extra(&self, now: f64, c: &Cur, result: &str) -> Map<String, Value> {
        let mut m = Map::new();
        if s(&self.cfg, "tier_by") != "time_left" || c.t0.is_none() {
            return m;
        }
        let left = if result == "complete" {
            self.time_left(now, c)
        } else {
            0.0
        };
        m.insert("time_left_s".into(), json!(round_n(left, 1)));
        m.insert(
            "time_left_frac".into(),
            json!(round_n(left / f(&self.cfg, "timeout_s").max(1e-9), 3)),
        );
        m
    }

    fn finish(&mut self, now: f64, result: &str, reason: Option<&str>, env: &mut dyn Env) {
        let Some(c) = self.cur.clone() else { return };
        self.finish_base(now, result, reason, &c, env);
        if self.cave() {
            let keys: Vec<String> = c.placed.values().flat_map(|p| p.keys.clone()).collect();
            env.squad_table_drop(&keys);
        }
    }

    fn finish_base(
        &mut self,
        now: f64,
        result: &str,
        reason: Option<&str>,
        c: &Cur,
        env: &mut dyn Env,
    ) {
        let c = c.clone();
        let (mut result, mut reason) = (result.to_string(), reason.map(str::to_string));
        if result == "complete" && c.seen.is_empty() {
            result = "fail".into();
            reason = Some("no_units".into());
        }
        let used = c.t0.map_or(0.0, |t0| now - t0);
        let tier = (result == "complete").then(|| self.tier(now, &c));
        let ext = self.end_extra(now, &c, &result);
        let seq = |t: &str| {
            self.cfg
                .get("seq")
                .and_then(|q| q.get(t))
                .filter(|x| js::truthy(Some(x)))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        if result == "complete" {
            self.hud(env, 3, self.total(), self.total(), self.mark(false));
            if let Some(cur) = self.cur.as_mut() {
                cur.hide_at = Some(now + f(&self.cfg, "hide_after_s"));
            }
            if let Some(sq) = tier.and_then(seq) {
                env.sequence(&[sq]);
            }
        } else {
            self.hud(env, 0, 0, 1, self.mark(false));
            if result == "fail" {
                if let Some(sq) = seq("fail") {
                    env.sequence(&[sq]);
                }
            }
        }
        if js::truthy(self.cfg.get("waypoint")) {
            env.waypoint(&Value::Null);
        }
        let keys: Vec<String> = c.placed.values().flat_map(|p| p.keys.clone()).collect();
        if !keys.is_empty() {
            env.clear(&keys);
        }
        let mut paid = Map::new();
        if result == "complete" {
            let n = self
                .cfg
                .get("rolls")
                .and_then(|r| r.get(tier.unwrap_or("")))
                .and_then(js::int)
                .unwrap_or(1);
            let tag = format!(
                "{}:{}",
                self.cfg.get("id").and_then(Value::as_str).unwrap_or(""),
                tier.unwrap_or("")
            );
            let tables = self.cfg.get("tables").cloned().unwrap_or(Value::Null);
            for cid in &c.who {
                let got = env.reward(*cid, &tables, n, &tag);
                paid.insert(cid.to_string(), got);
            }
        }
        let who: Vec<Option<i64>> = if c.who.is_empty() {
            vec![None]
        } else {
            c.who.iter().copied().map(Some).collect()
        };
        for cid in who {
            let mut kw = json!({"character_ids": cid.map_or(vec![], |c| vec![c]), "id": self.cfg.get("id"), "scenario": self.cfg.get("scenario"),
                                "bubble": i(&self.cfg, "bubble"), "result": if result == "complete" { "complete" } else { "fail" },
                                "reason": reason, "tier": tier, "area": self.cfg.get("area").cloned().unwrap_or(json!("patrol")),
                                "title": self.cfg.get("name"), "breaches": c.breaches, "duration_s": round_n(used, 1)});
            if let Some(o) = kw.as_object_mut() {
                o.extend(ext.clone());
            }
            env.emit("public_event", kw);
        }
        let key = if result == "complete" {
            "complete"
        } else if result == "abandoned" {
            "abandoned"
        } else {
            match reason.as_deref() {
                Some("breached") => "fail_breached",
                Some("time") => "fail_time",
                _ => "fail_no_units",
            }
        };
        self.say(env, key, NOTICE_END, None, tier, None, None);
        let mut kw = json!({"phase": "end", "event_id": self.cfg.get("id"), "result": result, "reason": reason, "tier": tier,
                            "breaches": c.breaches, "duration_s": round_n(used, 1),
                            "waves_cleared": c.wave + i64::from(result == "complete"),
                            "participants": c.who.iter().collect::<Vec<_>>(),
                            "paid": if paid.is_empty() { Value::Null } else { Value::Object(paid) }});
        if let Some(o) = kw.as_object_mut() {
            o.extend(ext);
        }
        env.log(kw);
        self.done
            .push((result.clone(), reason, tier.map(str::to_string)));
        self.ended_at = Some(now);
        if result != "complete" {
            self.cur = None;
        }
        self.phase = Phase::Idle;
        self.since = None;
        self.away_since = None;
        self.next_at = Some(now + f(&self.cfg, "cooldown_s"));
        if let Some(after) = self.cfg.get("after").filter(|a| js::truthy(a.get("form"))) {
            self.after_at = Some(now + after.get("delay_s").and_then(js::float).unwrap_or(20.0));
        }
    }
}
