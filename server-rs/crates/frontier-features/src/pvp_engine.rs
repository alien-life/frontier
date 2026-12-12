//! The Crucible's gametype engine (XeniaDestiny/server/handlers/pvp_match_x360.py PIECE 2, work package P7; research/pvp/NOTES_P7.md)
//! with leaver_hold_x360 (CRASH-P2). A host-side match per instance: the arm at the spawn step, the pre-match queue (`Lobby`, CQ2),
//! a count-down clock (type-17 timer row), a scoreboard (type-15 row) fed by the clients' kind-18 kill reports with the 2.5 s
//! duplicate window, the end on the score or the time limit (Lifetime 7, then Lifetime 8 after the post-game), the bounty posts
//! (B4b), test injects, and the leaver-purge hold while the match is past its end.
//!
//! The Python rode three Engine wrappers (`_script_event` spawn / incident, `tick_interval`, `on_tick`); here [`PvpEngine`] is the
//! pure state machine behind [`MatchEnv`] (clock as an argument, every effect through the env: parity in tests/pvp_engine.rs against
//! fixtures/pvp_engine_reference.json) and [`PvpMatchFeature`] is its instance adapter: rows as run-time beats of the script
//! (`bus::RunBeat`, as `Engine._run_beat`), the old match's beats dropped at a re-arm (`bus::DropBeats`, `_clear_old_beats`), the
//! lobby notices through the notice hub (`WorldEvent::notice`), bounty posts as world event "bounty_post", and
//! `InstanceApi::set_purge_hold` on every member while the phase is "post" / "over" (leaver_hold_x360.match_post_game). It is
//! registered LAST: in the Python it was the outermost wrapper.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use frontier_instance::{
    Feature, InstanceApi, InstanceEvent, LinkId, LogNote, Millis, Notice, WorldEvent,
};
use serde_json::{json, Map, Value};

use crate::bus::{DropBeats, RunBeat, DROP_BEATS, RUN_BEAT};
use crate::json as js;
use crate::Shared;

pub const NOTE: &str = "xdr_pvp_match";
pub const BEAT_PREFIX: &str = "xdr_match_";
/// two reports of the same (attacker, victim) pair within it are one kill (the victim's and the killer's console may both report)
pub const DUP_WINDOW: f64 = 2.5;
pub const LOBBY_NOTICE: &str = "crucible_lobby";
pub const DEFAULT_BASE: i64 = 16;
pub const TIMER_AUTH: &str = "80800725";
pub const SCOREBOARD_AUTH: &str = "808008D0";

/// director rows -> the mode byte of their definition (D+0x54; research/pvp/out/pvp_rows.tsv, all 133 PvP rows): `MODE_ROWS`
#[rustfmt::skip]
const MODE_ROWS: &[(&str, &[i64])] = &[
    ("07", &[44, 45, 58, 63, 68, 73, 78, 83, 88, 93, 98, 103, 108, 292, 301, 306, 311, 386, 395, 400, 405, 410, 452, 464]),
    ("08", &[46, 47, 59, 64, 69, 74, 79, 84, 89, 94, 99, 104, 109, 293, 302, 307, 312, 387, 396, 401, 406, 411]),
    ("09", &[9, 50, 51, 61, 66, 71, 76, 81, 86, 91, 96, 101, 106, 111, 295, 304, 309, 314, 389, 398, 403, 408, 413, 454, 455, 463]),
    ("0a", &[54, 55, 62, 67, 72, 77, 82, 87, 92, 97, 102, 107, 112, 298, 305, 310, 315, 392, 399, 404, 409, 414]),
    ("0b", &[48, 49, 60, 65, 70, 75, 80, 85, 90, 95, 100, 105, 110, 113, 294, 303, 308, 313, 388, 397, 402, 407, 412]),
    ("0c", &[7, 8, 465, 466]),
    ("0d", &[56, 57, 299, 300, 393, 394]),
    ("0e", &[53, 297, 391]),
    ("0f", &[52, 296, 390]),
];

fn mode_of_byte(b: &str) -> Option<&'static str> {
    Some(match b {
        "07" => "rumble",
        "08" => "clash",
        "09" | "0c" => "control",
        "0a" => "salvage",
        "0b" => "skirmish",
        "0d" => "trials",
        "0e" => "ironbanner",
        "0f" => "combined_arms",
        _ => return None,
    })
}

/// `MODE_RULES`: the launch-era rules (research/PVP_NETWORKING.md section 5)
fn mode_rules(mode: &str) -> Option<Map<String, Value>> {
    let v = match mode {
        "rumble" => {
            json!({"score_limit": 2500, "time_limit": 600, "kill": 100, "assist": 25, "teams": false, "mode_hash": 0xDC48_3E01u32})
        }
        "clash" => {
            json!({"score_limit": 10000, "time_limit": 600, "kill": 100, "assist": 50, "teams": true, "mode_hash": 0xD772_A967u32})
        }
        "skirmish" => {
            json!({"score_limit": 5000, "time_limit": 600, "kill": 100, "assist": 50, "teams": true})
        }
        "control" => {
            json!({"score_limit": 20000, "time_limit": 720, "kill": 100, "assist": 50, "teams": true})
        }
        "salvage" => {
            json!({"score_limit": 10000, "time_limit": 600, "kill": 100, "assist": 50, "teams": true})
        }
        "trials" => {
            json!({"score_limit": 5000, "time_limit": 600, "kill": 100, "assist": 50, "teams": true})
        }
        "ironbanner" => {
            json!({"score_limit": 20000, "time_limit": 720, "kill": 100, "assist": 50, "teams": true})
        }
        "combined_arms" => {
            json!({"score_limit": 10000, "time_limit": 900, "kill": 100, "assist": 50, "teams": true})
        }
        _ => return None,
    };
    v.as_object().cloned()
}

fn mode_title(mode: &str) -> String {
    match mode {
        "ironbanner" => "IRON BANNER".into(),
        "combined_arms" => "COMBINED ARMS".into(),
        "trials" => "TRIALS OF OSIRIS".into(),
        m => m.to_uppercase(),
    }
}

/// `DEFAULT_ENGINE`
fn default_engine() -> Map<String, Value> {
    json!({"mode": "auto", "rows": "pvp", "start_delay": 3.0, "post_game": 30.0, "timer": true, "timer_ring": true, "scoreboard": true,
           "end": true, "assist_incident": false, "death": 0, "mode_hash": null, "team_record_base": DEFAULT_BASE, "probe": null,
           "probe_base": 100, "inject": null, "log_cap": 300, "lobby": null,
           "columns": {"score": 21, "kills": 0, "deaths": 19, "assists": 20}, "team_columns": {"score": 0}})
    .as_object()
    .cloned()
    .unwrap_or_default()
}

/// `engine_config`: the normalised `xdr_pvp_engine` dict, None when the engine is not requested.
pub fn engine_config(settings: &Map<String, Value>) -> Option<Map<String, Value>> {
    let v = settings.get("xdr_pvp_engine")?;
    if !js::truthy(Some(v)) {
        return None;
    }
    let mut cfg = default_engine();
    if let Some(o) = v.as_object() {
        for (k, x) in o {
            match (k.as_str(), x.as_object()) {
                ("columns" | "team_columns", Some(d)) => {
                    let mut m = cfg
                        .get(k)
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    for (a, b) in d {
                        m.insert(a.clone(), json!(js::int(b).unwrap_or(0)));
                    }
                    cfg.insert(k.clone(), Value::Object(m));
                }
                _ => {
                    cfg.insert(k.clone(), x.clone());
                }
            }
        }
    }
    Some(cfg)
}

/// `mode_of_row`: the mode name of a director row, None for a row that is not a PvP row.
pub fn mode_of_row(activity_index: i64) -> Option<&'static str> {
    MODE_ROWS
        .iter()
        .find(|(_, rows)| rows.contains(&activity_index))
        .and_then(|(b, _)| mode_of_byte(b))
}

/// `rules_for`: (mode name, the effective rules) for an engine config and the launched row.
pub fn rules_for(cfg: &Map<String, Value>, activity_index: i64) -> (String, Map<String, Value>) {
    let mode = match cfg.get("mode") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s == "auto" => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(other.to_string()),
    };
    let mode = mode.unwrap_or_else(|| mode_of_row(activity_index).unwrap_or("clash").to_string());
    let mut base = mode_rules(&mode)
        .or_else(|| mode_rules("clash"))
        .unwrap_or_default();
    for k in [
        "score_limit",
        "time_limit",
        "kill",
        "assist",
        "death",
        "teams",
    ] {
        if let Some(x) = cfg.get(k).filter(|x| !x.is_null()) {
            base.insert(k.into(), x.clone());
        }
    }
    let mh = match cfg.get("mode_hash") {
        Some(Value::String(s)) if s == "auto" => {
            base.get("mode_hash").cloned().unwrap_or(Value::Null)
        }
        None | Some(Value::Null) => Value::Null,
        Some(x) => js::int(x).map_or(Value::Null, |i| json!(i)),
    };
    base.insert("mode_hash".into(), mh);
    let sl = base.get("score_limit").and_then(js::int).unwrap_or(0);
    let tl = base.get("time_limit").and_then(js::float).unwrap_or(0.0);
    base.insert("score_limit".into(), json!(sl));
    base.insert("time_limit".into(), json!(tl));
    (mode, base)
}

fn rint(rules: &Map<String, Value>, k: &str) -> i64 {
    rules.get(k).and_then(js::int).unwrap_or(0)
}

/// One player of a [`Match`] (`Match.players[key]`).
#[derive(Clone, Debug, PartialEq)]
pub struct Player {
    pub team: i64,
    pub member: Option<i64>,
    pub kills: i64,
    pub deaths: i64,
    pub assists: i64,
    pub score: i64,
    /// PF4: when it came in (late-join participation)
    pub joined: Option<f64>,
    /// insertion order (the Python dict's: a stable sort's tie order)
    seq: usize,
}

/// What a death / assist report counted (`Match.death` / `Match.assist`'s dict).
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Ignored(&'static str),
    Duplicate,
    Death {
        victim: i64,
    },
    Suicide {
        victim: i64,
    },
    Betrayal {
        attacker: i64,
        victim: i64,
    },
    Kill {
        attacker: i64,
        victim: i64,
        first_blood: bool,
    },
    Assist {
        assister: i64,
        victim: i64,
    },
}

impl Outcome {
    pub fn event(&self) -> &'static str {
        match self {
            Outcome::Ignored(_) => "ignored",
            Outcome::Duplicate => "duplicate",
            Outcome::Death { .. } => "death",
            Outcome::Suicide { .. } => "suicide",
            Outcome::Betrayal { .. } => "betrayal",
            Outcome::Kill { .. } => "kill",
            Outcome::Assist { .. } => "assist",
        }
    }
}

/// `Match`: one match's score keeping (players by the 8-byte character id the kill reports name, payload 0x80803021 +0x14).
#[derive(Clone, Debug)]
pub struct Match {
    pub mode: String,
    pub rules: Map<String, Value>,
    pub started: f64,
    pub players: BTreeMap<i64, Player>,
    pub team_scores: BTreeMap<i64, i64>,
    recent: Vec<(f64, Option<i64>, i64)>,
    pub first_blood: Option<i64>,
    pub over: Option<&'static str>,
    seq: usize,
}

impl Match {
    pub fn new(mode: &str, rules: Map<String, Value>) -> Match {
        Match {
            mode: mode.into(),
            rules,
            started: 0.0,
            players: BTreeMap::new(),
            team_scores: BTreeMap::new(),
            recent: Vec::new(),
            first_blood: None,
            over: None,
            seq: 0,
        }
    }

    fn teams(&self) -> bool {
        js::truthy(self.rules.get("teams"))
    }

    pub fn add_player(&mut self, key: i64, team: i64, member: Option<i64>) {
        let seq = self.seq;
        let p = self.players.entry(key).or_insert_with(|| Player {
            team,
            member,
            kills: 0,
            deaths: 0,
            assists: 0,
            score: 0,
            joined: None,
            seq,
        });
        if p.seq == seq {
            self.seq += 1;
        } else {
            p.team = team;
            if member.is_some() {
                p.member = member;
            }
        }
        let t = p.team;
        self.team_scores.entry(t).or_insert(0);
    }

    /// `_unknown`: a player the clients named that the host did not list (FFA: a team of its own; team play: the other team than `near`).
    fn unknown(&mut self, key: i64, near: Option<i64>) {
        let team = if !self.teams() {
            self.players.values().map(|p| p.team).max().unwrap_or(-1) + 1
        } else {
            near.and_then(|n| self.players.get(&n))
                .map_or(0, |p| 1 - p.team)
        };
        self.add_player(key, team, None);
    }

    fn points(&mut self, key: i64, pts: i64) {
        if let Some(p) = self.players.get_mut(&key) {
            p.score += pts;
            *self.team_scores.entry(p.team).or_insert(0) += pts;
        }
    }

    fn duplicate(&mut self, now: f64, attacker: Option<i64>, victim: i64) -> bool {
        self.recent.retain(|r| now - r.0 <= DUP_WINDOW);
        if self.recent.iter().any(|r| r.1 == attacker && r.2 == victim) {
            return true;
        }
        self.recent.push((now, attacker, victim));
        false
    }

    /// `death`: attacker None = a unit / the world, the victim itself = a suicide.
    pub fn death(&mut self, victim: i64, attacker: Option<i64>, now: f64) -> Outcome {
        if self.over.is_some() {
            return Outcome::Ignored("match over");
        }
        if !self.players.contains_key(&victim) {
            self.unknown(victim, attacker);
        }
        if let Some(a) = attacker.filter(|a| *a != victim && !self.players.contains_key(a)) {
            self.unknown(a, Some(victim));
        }
        if self.duplicate(now, attacker, victim) {
            return Outcome::Duplicate;
        }
        if let Some(p) = self.players.get_mut(&victim) {
            p.deaths += 1;
        }
        let dp = rint(&self.rules, "death");
        if dp != 0 {
            self.points(victim, dp);
        }
        let Some(attacker) = attacker else {
            return Outcome::Death { victim };
        };
        if attacker == victim {
            return Outcome::Suicide { victim };
        }
        let (ta, tv) = (self.players[&attacker].team, self.players[&victim].team);
        if self.teams() && ta == tv {
            return Outcome::Betrayal { attacker, victim };
        }
        if let Some(p) = self.players.get_mut(&attacker) {
            p.kills += 1;
        }
        let k = rint(&self.rules, "kill");
        self.points(attacker, k);
        let first = self.first_blood.is_none();
        if first {
            self.first_blood = Some(attacker);
        }
        Outcome::Kill {
            attacker,
            victim,
            first_blood: first,
        }
    }

    pub fn assist(&mut self, assister: i64, victim: i64, _now: f64) -> Outcome {
        if self.over.is_some() {
            return Outcome::Ignored("match over");
        }
        if !self.players.contains_key(&assister) {
            self.unknown(assister, Some(victim));
        }
        if let Some(p) = self.players.get_mut(&assister) {
            p.assists += 1;
        }
        let a = rint(&self.rules, "assist");
        self.points(assister, a);
        Outcome::Assist { assister, victim }
    }

    fn time_limit(&self) -> f64 {
        self.rules
            .get("time_limit")
            .and_then(js::float)
            .unwrap_or(0.0)
    }

    pub fn remaining(&self, now: f64) -> f64 {
        (self.time_limit() - (now - self.started)).max(0.0)
    }

    /// `leader`: (best team score, team); (0, None) without teams.
    pub fn leader(&self) -> (i64, Option<i64>) {
        self.team_scores
            .iter()
            .max_by_key(|(t, s)| (**s, -**t))
            .map_or((0, None), |(t, s)| (*s, Some(*t)))
    }

    /// `check_end`: "score" | "time" | None (sets `over` once).
    pub fn check_end(&mut self, now: f64) -> Option<&'static str> {
        if self.over.is_some() {
            return self.over;
        }
        let (score, _) = self.leader();
        let limit = rint(&self.rules, "score_limit");
        if limit != 0 && score >= limit {
            self.over = Some("score");
        } else if now - self.started >= self.time_limit() {
            self.over = Some("time");
        }
        self.over
    }

    /// `standings`: by score, then kills, fewer deaths, member (the insertion order breaks the rest, as Python's stable sort).
    pub fn standings(&self) -> Vec<(i64, &Player)> {
        let mut v: Vec<(i64, &Player)> = self.players.iter().map(|(k, p)| (*k, p)).collect();
        v.sort_by_key(|(_, p)| (-p.score, -p.kills, p.deaths, p.member.unwrap_or(0), p.seq));
        v
    }

    fn scores_json(&self) -> Value {
        let mut m = Map::new();
        for (k, p) in &self.players {
            m.insert(hex_id(*k), json!([p.score, p.kills, p.deaths, p.assists]));
        }
        Value::Object(m)
    }

    fn team_scores_json(&self) -> Value {
        let mut m = Map::new();
        for (t, s) in &self.team_scores {
            m.insert(t.to_string(), json!(s));
        }
        Value::Object(m)
    }
}

fn hex_id(k: i64) -> String {
    format!("{:016x}", k as u64)
}

/// `timer_value` + `timer_entry`: the type-17 lifetime_timer row (Auth 0x80800725; P7-1): `total` ticks counting down from `start`.
pub fn timer_entry(total_ticks: i64, start_tick: i64, running: bool, shown: bool) -> Value {
    json!({"slot": {"type": 17, "nth": 0}, "auth": TIMER_AUTH, "has_sense": false,
           "value": {"0x0": {"0x0": running as i64, "0x4": 0, "0x8": total_ticks, "0xC": 0, "0x10": total_ticks,
                             "0x14": start_tick, "0x18": 1.0}, "0x1C": shown as i64, "0x20": 0}})
}

fn col(cols: &Map<String, Value>, k: &str) -> usize {
    cols.get(k).and_then(js::int).unwrap_or(0).max(0) as usize
}

fn width(cols: &Map<String, Value>) -> usize {
    cols.values().filter_map(js::int).max().unwrap_or(0).max(0) as usize + 1
}

/// `scoreboard_value` + `scoreboard_entry`: the scoreboard Auth (0x808008D0): one record per player in member order, one team record
/// per team (s8 = team_record_base + team); probe "columns" fills every real with a recognisable number.
pub fn scoreboard_entry(m: &Match, cfg: &Map<String, Value>, mode_hash: Option<i64>) -> Value {
    let empty = Map::new();
    let cols = cfg
        .get("columns")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let tcols = cfg
        .get("team_columns")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let base = cfg
        .get("team_record_base")
        .and_then(js::int)
        .unwrap_or(DEFAULT_BASE);
    let probe = cfg.get("probe").and_then(Value::as_str) == Some("columns");
    let probe_base = cfg.get("probe_base").and_then(js::float).unwrap_or(100.0);
    let mut order: Vec<(&i64, &Player)> = m.players.iter().collect();
    order.sort_by_key(|(k, p)| (p.member.unwrap_or(99), **k));
    let mut recs = Vec::new();
    for (key, p) in order.into_iter().take(16) {
        let reals: Vec<f64> = if probe {
            (0..48).map(|j| probe_base + j as f64).collect()
        } else {
            let mut r = vec![0.0; width(cols)];
            r[col(cols, "score")] = p.score as f64;
            r[col(cols, "kills")] = p.kills as f64;
            r[col(cols, "deaths")] = p.deaths as f64;
            r[col(cols, "assists")] = p.assists as f64;
            r.truncate(48);
            r
        };
        recs.push(json!({"0x0": *key as u64, "0x8": 1, "0xC": {"0x4": reals}}));
    }
    let mut value = Map::new();
    if !recs.is_empty() {
        value.insert("0x0".into(), json!({"0x10": recs}));
    }
    let mut teams: BTreeSet<i64> = m.team_scores.keys().copied().collect();
    if probe {
        teams.extend([0, 1]);
    }
    let teams: Vec<i64> = teams.into_iter().take(8).collect();
    if !teams.is_empty() {
        let mut rows = Vec::new();
        for t in teams {
            let reals: Vec<f64> = if probe {
                (0..12)
                    .map(|j| 200.0 + 100.0 * t as f64 + j as f64)
                    .collect()
            } else {
                let mut r = vec![0.0; width(tcols)];
                r[col(tcols, "score")] = *m.team_scores.get(&t).unwrap_or(&0) as f64;
                r.truncate(12);
                r
            };
            rows.push(json!({"0x0": base + t, "0x4": {"0x4": reals}}));
        }
        value.insert("0x3210".into(), json!({"0x4": rows}));
    }
    if let Some(mh) = mode_hash {
        value.insert("0x345C".into(), json!(mh & 0xFFFF_FFFF));
    }
    json!({"slot": {"type": 15, "nth": 0}, "auth": SCOREBOARD_AUTH, "has_sense": false, "value": value})
}

pub fn lifetime_entry(state: i64) -> Value {
    json!({"slot": {"type": 16, "nth": 0}, "builder": "lifetime", "args": {"state": state}})
}

/// `lobby_config` (`LOBBY_DEFAULTS` over the `lobby` dict): None = no queue.
#[derive(Clone, Debug, PartialEq)]
pub struct LobbyCfg {
    pub min_players: i64,
    pub countdown_s: f64,
    pub poll_s: f64,
    pub notice: bool,
    pub wait_ttl_s: f64,
    pub remind_s: f64,
    pub go_ttl_s: f64,
    raw_notice: Value,
}

impl LobbyCfg {
    pub fn from_engine(ecfg: &Map<String, Value>) -> Option<LobbyCfg> {
        let v = ecfg.get("lobby")?;
        if v.is_null() || *v == Value::Bool(false) {
            return None;
        }
        let get = |k: &str| v.get(k).filter(|x| !x.is_null());
        let f = |k: &str, d: f64| get(k).and_then(js::float).unwrap_or(d);
        Some(LobbyCfg {
            min_players: get("min_players").and_then(js::int).unwrap_or(2).max(1),
            countdown_s: f("countdown_s", 45.0),
            poll_s: f("poll_s", 1.0).max(0.1),
            notice: get("notice").is_none_or(|x| js::truthy(Some(x))),
            wait_ttl_s: f("wait_ttl_s", 10.0),
            remind_s: f("remind_s", 30.0),
            go_ttl_s: f("go_ttl_s", 4.0),
            raw_notice: get("notice").cloned().unwrap_or(Value::Bool(true)),
        })
    }

    /// the normalised dict as the Python returns it
    pub fn to_json(&self) -> Value {
        json!({"min_players": self.min_players, "countdown_s": self.countdown_s, "poll_s": self.poll_s, "notice": self.raw_notice,
               "wait_ttl_s": self.wait_ttl_s, "remind_s": self.remind_s, "go_ttl_s": self.go_ttl_s})
    }
}

/// `Lobby`: the match waits until `min_players` are in it, then counts down `countdown_s`; a join during the count restarts it, a
/// fall below the minimum stops it.
#[derive(Clone, Debug, PartialEq)]
pub struct Lobby {
    pub min_players: i64,
    pub countdown_s: f64,
    pub count: i64,
    pub since: Option<f64>,
    pub waiting_since: f64,
}

impl Lobby {
    pub fn new(min_players: i64, countdown_s: f64, now: f64) -> Lobby {
        Lobby {
            min_players,
            countdown_s,
            count: 0,
            since: None,
            waiting_since: now,
        }
    }

    /// `update`: "join" / "leave" / "start" / "restart" / "stop" / None
    pub fn update(&mut self, count: i64, now: f64) -> Option<&'static str> {
        let prev = self.count;
        self.count = count;
        if count < self.min_players {
            if self.since.is_some() {
                self.since = None;
                self.waiting_since = now;
                return Some("stop");
            }
            return if count == prev {
                None
            } else if count > prev {
                Some("join")
            } else {
                Some("leave")
            };
        }
        if self.since.is_none() {
            self.since = Some(now);
            return Some("start");
        }
        if count > prev {
            self.since = Some(now);
            return Some("restart");
        }
        (count < prev).then_some("leave")
    }

    pub fn remaining(&self, now: f64) -> Option<f64> {
        self.since.map(|s| (s + self.countdown_s - now).max(0.0))
    }

    pub fn ready(&self, now: f64) -> bool {
        self.since
            .is_some_and(|s| now >= s + self.countdown_s - 0.02)
    }
}

/// What the engine needs of its instance (the Python reached into the Engine / Instance).
pub trait MatchEnv: crate::crucible::P8Env {
    /// `_participants`: (member index, character id, console-less ghost), sorted
    fn participants(&self) -> Vec<(i64, i64, bool)>;
    /// `engine._time(cfg)`: the activity clock (ticks)
    fn activity_time(&self) -> i64;
    /// `Engine._run_beat(name, rows, why, note, delay)`
    fn run_beat(&mut self, name: &str, rows: Vec<Value>, why: Value, delay: f64, note: String);
    /// `_clear_old_beats`: the old match's beats out of the beat state
    fn clear_beats(&mut self, names: Vec<String>);
    /// one `xdr_pvp_match` log line
    fn log(&mut self, event: &str, fields: Value);
    /// `bounties.post(owner, event)` (only called when `ws_bounties_file` is set)
    fn bounty(&mut self, owner: i64, event: Value, victim: Option<i64>);
    /// `notice_x360.show_for` for one link's player
    fn notice(&mut self, link: u64, title: &str, sub: &str, countdown_s: Option<f64>, ttl_s: f64);
    /// fr5_crucible `objects`: the map's mode objects of these kinds created at the match start (the scenario's slots)
    fn objects(&mut self, _kinds: &[String]) {}
    /// fr5_fairplay rewards: the participation of each real player and the reward plan (the Python posted loot.post per table)
    fn rewards(
        &mut self,
        _mode: &str,
        _parts: Vec<(i64, String, Value)>,
        _plan: Vec<crate::crucible::RewardLine>,
    ) {
    }
    /// fr5_crucible `balance`: the ratings after a match end (the Python wrote the ratings file)
    fn save_ratings(&mut self, _ratings: Value) {}
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Wait(i64, i64),
    Count(u64, i64),
    Run,
}

#[derive(Clone, Debug, PartialEq, Eq, Copy)]
pub enum Phase {
    Wait,
    Run,
    Post,
    Over,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Wait => "wait",
            Phase::Run => "run",
            Phase::Post => "post",
            Phase::Over => "over",
        }
    }
}

/// The match state of an instance (`holder.__dict__["xdr_match"]`).
#[derive(Clone, Debug)]
pub struct MatchState {
    pub cfg: Map<String, Value>,
    /// the launch serves a Crucible map by its scenario (pvp_*)
    pub pvp_scenario: bool,
    pub mode: String,
    pub phase: Phase,
    pub armed: f64,
    pub m: Match,
    pub beats: BTreeSet<String>,
    pub activity: i64,
    pub post_at: Option<f64>,
    pub start_tick: Option<i64>,
    pub total_ticks: i64,
    pub ended: Option<&'static str>,
    injected: BTreeSet<usize>,
    pub lobby_cfg: Option<LobbyCfg>,
    pub lobby: Option<Lobby>,
}

/// The engine of one instance.
#[derive(Clone, Debug)]
pub struct PvpEngine {
    raw: Arc<Map<String, Value>>,
    pub st: Option<MatchState>,
    skip_said: BTreeSet<u64>,
    tokens: BTreeMap<u64, Token>,
    log_count: i64,
    bounties: bool,
    per_s: f64,
    /// fr5_crucible_x360 (`xdr_p8`)
    pub p8: Option<crate::crucible::P8>,
}

impl PvpEngine {
    pub fn new(raw: Arc<Map<String, Value>>) -> PvpEngine {
        let bounties = js::truthy(raw.get("ws_bounties_file"));
        let per_s = raw
            .get("ah_time_per_second")
            .and_then(js::float)
            .unwrap_or(10.0);
        let p8 = crate::crucible::config(&raw).map(|c| crate::crucible::P8::new(c, None));
        PvpEngine {
            raw,
            st: None,
            skip_said: BTreeSet::new(),
            tokens: BTreeMap::new(),
            log_count: 0,
            bounties,
            per_s,
            p8,
        }
    }

    pub fn phase(&self) -> Option<Phase> {
        self.st.as_ref().map(|s| s.phase)
    }

    /// leaver_hold_x360 `match_post_game`: the hold reason while the match is past its end.
    pub fn post_game_hold(&self) -> Option<String> {
        match self.phase()? {
            p @ (Phase::Post | Phase::Over) => Some(format!("crucible post-game ({})", p.name())),
            _ => None,
        }
    }

    fn say(&mut self, env: &mut dyn MatchEnv, event: &str, fields: Value) {
        let cap = self
            .st
            .as_ref()
            .and_then(|s| s.cfg.get("log_cap"))
            .and_then(js::int)
            .or_else(|| engine_config(&self.raw).and_then(|c| c.get("log_cap").and_then(js::int)))
            .unwrap_or(300);
        if self.log_count >= cap {
            return;
        }
        self.log_count += 1;
        env.log(event, fields);
    }

    /// `_team_of`: P6's ah_member_teams, else FFA = the member's own index, else the player sensor's faction.
    fn team_of(&self, member: i64, teams_rule: bool) -> i64 {
        if let Some(t) = self.raw.get("ah_member_teams").and_then(Value::as_array) {
            if !t.is_empty() {
                let i = (member.max(0) as usize).min(t.len() - 1);
                let t = js::int(&t[i]).unwrap_or(0);
                return if t >= DEFAULT_BASE {
                    t - DEFAULT_BASE
                } else {
                    t
                };
            }
        }
        if !teams_rule {
            return member;
        }
        let f = self
            .raw
            .get("ah_player_sensor")
            .and_then(|p| p.get("faction"))
            .and_then(js::int)
            .unwrap_or(0);
        if f >= DEFAULT_BASE {
            f - DEFAULT_BASE
        } else {
            f
        }
    }

    /// `_sync_players`: list new participants; -> true when the roster changed
    fn sync_players(&mut self, env: &dyn MatchEnv, now: f64) -> bool {
        let parts = env.participants();
        let Some((teams_rule, activity, pvp)) = self
            .st
            .as_ref()
            .map(|s| (s.m.teams(), s.activity, s.pvp_scenario))
        else {
            return false;
        };
        let new: Vec<(i64, i64)> = parts
            .iter()
            .filter(|p| {
                self.st
                    .as_ref()
                    .is_some_and(|s| !s.m.players.contains_key(&p.1))
            })
            .map(|p| (p.0, p.1))
            .collect();
        // fr5_crucible `_team_of`: the balanced team map first (P8 balance)
        let launch = mode_of_row(activity).is_some() || pvp;
        let raw = self.raw.clone();
        let mut teams: BTreeMap<i64, i64> = BTreeMap::new();
        for (member, _) in &new {
            let mut t = None;
            if let Some(p8) = self.p8.as_mut().filter(|p| p.balance_on(&raw, launch)) {
                let all: Vec<(i64, i64)> = parts.iter().map(|p| (p.0, p.1)).collect();
                p8.team_map(&all, !teams_rule);
                t = p8.tm.teams.get(member).copied();
            }
            teams.insert(
                *member,
                t.unwrap_or_else(|| self.team_of(*member, teams_rule)),
            );
        }
        let Some(st) = self.st.as_mut() else {
            return false;
        };
        let mut changed = false;
        for (member, cid, _) in parts {
            match st.m.players.get_mut(&cid) {
                None => {
                    let team = teams.get(&member).copied().unwrap_or(0);
                    st.m.add_player(cid, team, Some(member));
                    if let Some(p) = st.m.players.get_mut(&cid) {
                        p.joined.get_or_insert(now);
                    }
                    changed = true;
                }
                Some(p) if p.member.is_none() => p.member = Some(member),
                Some(_) => {}
            }
        }
        changed
    }

    fn beat(
        &mut self,
        env: &mut dyn MatchEnv,
        name: &str,
        rows: Vec<Value>,
        why: Value,
        delay: f64,
        note: String,
    ) {
        let full = format!("{BEAT_PREFIX}{name}");
        env.run_beat(&full, rows, why, delay, note);
        if let Some(st) = self.st.as_mut() {
            st.beats.insert(full);
        }
    }

    fn queue_board(&mut self, env: &mut dyn MatchEnv, why: Value, delay: f64) {
        let Some(st) = self.st.as_ref() else { return };
        if !js::truthy(st.cfg.get("scoreboard")) {
            return;
        }
        let mh = st.m.rules.get("mode_hash").and_then(js::int);
        let entry = scoreboard_entry(&st.m, &st.cfg, mh);
        let note = format!("P7: scoreboard of {} players", st.m.players.len());
        self.beat(env, "scoreboard", vec![entry], why, delay, note);
    }

    /// `_arm`: the spawn step of `link` (launched on `activity`; `pvp_scenario`: the scenario is a Crucible map, pvp_*).
    pub fn arm(
        &mut self,
        now: f64,
        link: u64,
        activity: i64,
        pvp_scenario: bool,
        env: &mut dyn MatchEnv,
    ) {
        let Some(ecfg) = engine_config(&self.raw) else {
            return;
        };
        if matches!(self.phase(), Some(Phase::Wait | Phase::Run)) {
            return;
        }
        let rows_all = ecfg.get("rows").and_then(Value::as_str) == Some("all");
        if !rows_all && mode_of_row(activity).is_none() && !pvp_scenario {
            if self.skip_said.insert(link) {
                self.say(env, "skip", json!({"activity": activity, "why": "not a Crucible launch (no PvP row, no pvp_* scenario)"}));
            }
            return;
        }
        let (mode, rules) = rules_for(&ecfg, activity);
        let lcfg = LobbyCfg::from_engine(&ecfg);
        if let Some(old) = self.st.take() {
            env.clear_beats(old.beats.into_iter().collect());
        }
        let mut log_rules = rules.clone();
        log_rules.remove("mode_hash");
        let fields = json!({"mode": mode, "activity": activity, "rules": log_rules, "start_delay": ecfg.get("start_delay"),
                            "post_game": ecfg.get("post_game"), "probe": ecfg.get("probe"),
                            "lobby": lcfg.as_ref().map(|l| json!({"min_players": l.min_players, "countdown_s": l.countdown_s}))});
        self.st = Some(MatchState {
            lobby: lcfg
                .as_ref()
                .map(|l| Lobby::new(l.min_players, l.countdown_s, now)),
            lobby_cfg: lcfg,
            m: Match::new(&mode, rules),
            cfg: ecfg,
            mode,
            phase: Phase::Wait,
            armed: now,
            beats: BTreeSet::new(),
            activity,
            pvp_scenario,
            post_at: None,
            start_tick: None,
            total_ticks: 0,
            ended: None,
            injected: BTreeSet::new(),
        });
        self.say(env, "armed", fields);
        if let Some(p8) = self.p8.as_mut() {
            p8.armed(activity, env);
        }
    }

    fn begin(&mut self, now: f64, env: &mut dyn MatchEnv) {
        let tick = env.activity_time();
        {
            let Some(st) = self.st.as_mut() else { return };
            st.phase = Phase::Run;
            st.m.started = now;
            st.start_tick = Some(tick);
        }
        self.sync_players(env, now);
        let per_s = self.per_s;
        let Some(st) = self.st.as_mut() else { return };
        st.total_ticks = (st.m.time_limit() * per_s).round_ties_even() as i64;
        let (total, timer, ring) = (
            st.total_ticks,
            js::truthy(st.cfg.get("timer")),
            st.cfg.get("timer_ring").is_none_or(|v| js::truthy(Some(v))),
        );
        let why = json!({"event": "xdr_match", "what": "start"});
        if timer {
            self.beat(
                env,
                "timer",
                vec![timer_entry(total, tick, true, ring)],
                why.clone(),
                0.0,
                format!("P7: clock {total} ticks from activity time {tick}"),
            );
        }
        self.queue_board(env, why, 0.2);
        let Some(st) = self.st.as_ref() else { return };
        let fields = json!({"mode": st.mode, "players": st.m.players.len(), "total_ticks": total, "start_tick": tick,
                            "limit_score": rint(&st.m.rules, "score_limit"), "timer_ring": if timer { json!(ring) } else { Value::Null }});
        let mode = st.mode.clone();
        self.say(env, "start", fields);
        if let Some(p8) = self.p8.as_mut() {
            p8.begun(&mode, env);
            let kinds: Vec<String> = p8
                .cfg
                .get("objects")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|k| k.as_str().map(str::to_string))
                .collect();
            if !kinds.is_empty() && !p8.objects_done {
                p8.objects_done = true;
                env.objects(&kinds);
            }
        }
    }

    fn finish(&mut self, now: f64, reason: &'static str, env: &mut dyn MatchEnv) {
        let time = env.activity_time();
        let Some(st) = self.st.as_mut() else { return };
        st.phase = Phase::Post;
        st.ended = Some(reason);
        let why = json!({"event": "xdr_match", "what": "end", "reason": reason});
        let timer = js::truthy(st.cfg.get("timer"));
        let ring = st.cfg.get("timer_ring").is_none_or(|v| js::truthy(Some(v)));
        let end = js::truthy(st.cfg.get("end"));
        let post_game = st.cfg.get("post_game").and_then(js::float).unwrap_or(30.0);
        let (total, start) = (st.total_ticks, st.start_tick);
        if timer && reason == "score" {
            if let Some(start) = start {
                let left = (total - (time - start).max(0)).max(0);
                self.beat(
                    env,
                    "timer",
                    vec![timer_entry(left, start, false, ring)],
                    why.clone(),
                    0.0,
                    format!("P7: clock stopped with {left} ticks left"),
                );
            }
        }
        self.queue_board(env, why.clone(), 0.0);
        if end {
            self.beat(
                env,
                "lifetime7",
                vec![lifetime_entry(7)],
                why,
                0.7,
                format!("P7: match over ({reason}): Lifetime 7, post game"),
            );
        }
        let Some(st) = self.st.as_mut() else { return };
        st.post_at = Some(now + post_game);
        let standings: Vec<Value> = st
            .m
            .standings()
            .into_iter()
            .map(|(k, p)| json!({"id": hex_id(k), "team": p.team, "kills": p.kills, "deaths": p.deaths, "assists": p.assists, "score": p.score}))
            .collect();
        let fields = json!({"reason": reason, "mode": st.mode, "team_scores": st.m.team_scores_json(), "standings": standings,
                            "elapsed": ((now - st.m.started) * 10.0).round() / 10.0});
        self.say(env, "end", fields);
        self.bounty_matches(now, env);
    }

    fn real_ids(env: &dyn MatchEnv) -> BTreeSet<i64> {
        env.participants()
            .into_iter()
            .filter(|p| !p.2)
            .map(|p| p.1)
            .collect()
    }

    fn bounty_matches(&mut self, now: f64, env: &mut dyn MatchEnv) {
        self.bounty_posts(env);
        self.rewards(now, env);
        // fr5_crucible's `_bounty_matches` wrapper (it ran whether the bounties are on or not)
        let Some(st) = self.st.as_ref() else { return };
        let real = Self::real_ids(env);
        let players: Vec<(i64, i64, i64, i64, i64)> =
            st.m.players
                .iter()
                .filter(|(c, _)| real.contains(c))
                .map(|(c, p)| (*c, p.team, p.kills, p.deaths, p.score))
                .collect();
        let (ts, n, mode, row) = (
            st.m.team_scores.clone(),
            st.m.players.len(),
            st.mode.clone(),
            st.activity,
        );
        if let Some(p8) = self.p8.as_mut() {
            if let Some(r) = p8.match_end(&players, &ts, n, &mode, row, env) {
                env.save_ratings(r);
            }
        }
    }

    /// fr5_fairplay's `_bounty_matches` wrapper, the rewards part (`xdr_fr5_rewards`): one plan line per real player, the
    /// participation tiers (PF4) when asked; the WorldServer picks the first table of each list its loot file has.
    fn rewards(&mut self, now: f64, env: &mut dyn MatchEnv) {
        let Some(cfg) = crate::crucible::rewards_config(&self.raw) else {
            return;
        };
        let Some(st) = self.st.as_ref() else { return };
        let real = Self::real_ids(env);
        let (best, team) = st.m.leader();
        let tied = st.m.team_scores.values().filter(|s| **s == best).count() > 1;
        let results: Vec<(i64, String)> =
            st.m.players
                .iter()
                .filter(|(c, _)| real.contains(c))
                .map(|(c, p)| {
                    let r = if tied {
                        "draw"
                    } else if Some(p.team) == team {
                        "win"
                    } else {
                        "loss"
                    };
                    (*c, r.to_string())
                })
                .collect();
        let mode = self
            .p8
            .as_ref()
            .and_then(|p| p.event.clone())
            .unwrap_or_else(|| st.mode.clone());
        let mut parts = Vec::new();
        let tiers = crate::crucible::participation_config(&cfg).map(|pc| {
            let top = st.m.players.values().map(|p| p.score).max().unwrap_or(0);
            let mut t = BTreeMap::new();
            for (cid, _) in &results {
                let p = &st.m.players[cid];
                let part =
                    crate::crucible::participation(st.m.started, p.joined, p.score, top, now);
                let tier = crate::crucible::participation_tier(&pc, &part).to_string();
                parts.push((*cid, tier.clone(), part));
                t.insert(*cid, tier);
            }
            t
        });
        let plan = crate::crucible::reward_plan(&cfg, Some(&mode), &results, None, tiers.as_ref());
        env.rewards(&mode, parts, plan);
    }

    fn bounty_posts(&mut self, env: &mut dyn MatchEnv) {
        if !self.bounties {
            return;
        }
        let Some(st) = self.st.as_ref() else { return };
        let (best, team) = st.m.leader();
        let tied = st.m.team_scores.values().filter(|s| **s == best).count() > 1;
        let posts: Vec<(i64, bool)> = Self::real_ids(env)
            .into_iter()
            .filter_map(|cid| {
                let p = st.m.players.get(&cid)?;
                Some((cid, !tied && team == Some(p.team)))
            })
            .collect();
        let mode = st.mode.clone();
        for (cid, won) in posts {
            env.bounty(
                cid,
                json!({"kind": "pvp_match", "won": won, "mode": mode}),
                None,
            );
        }
    }

    /// `_incident`: one kind-18 report. `names` = the incident rule names; `seen` = those plus the definition names of its integers;
    /// `victim` / `attacker` = the parties' character ids (None = an AI unit / no party).
    pub fn incident(
        &mut self,
        now: f64,
        names: &[String],
        seen: &BTreeSet<String>,
        victim: Option<i64>,
        attacker: Option<i64>,
        env: &mut dyn MatchEnv,
    ) {
        let Some(st) = self.st.as_ref() else { return };
        if st.phase != Phase::Run {
            return;
        }
        let has = |l: &[&str]| l.iter().any(|n| seen.contains(*n));
        let kill_like = has(&[
            "player_death",
            "player_died",
            "kill",
            "any_kill",
            "suicide",
            "betrayal",
        ]);
        let assist_like = js::truthy(st.cfg.get("assist_incident"))
            && has(&["assist_damage", "pvp_score_assist"]);
        if !(kill_like || assist_like) {
            return;
        }
        let Some(vkey) = victim.filter(|v| *v != 0) else {
            return;
        };
        let akey = attacker.filter(|a| *a != 0);
        let names6: Vec<String> = names.iter().take(6).cloned().collect();
        let Some(st) = self.st.as_mut() else { return };
        let res = if assist_like && !kill_like {
            match akey {
                Some(a) => st.m.assist(a, vkey, now),
                None => Outcome::Ignored("assist without a player"),
            }
        } else {
            st.m.death(vkey, akey, now)
        };
        let ev = res.event();
        match res {
            Outcome::Ignored(why) => {
                self.say(env, ev, json!({"names": names6, "why": why}));
                return;
            }
            Outcome::Duplicate => {
                self.say(env, ev, json!({"names": names6}));
                return;
            }
            _ => {}
        }
        self.sync_players(env, now);
        let Some(st) = self.st.as_ref() else { return };
        let first = matches!(
            res,
            Outcome::Kill {
                first_blood: true,
                ..
            }
        );
        let fields = json!({"attacker": akey.map(hex_id), "victim": hex_id(vkey), "names": names6,
                            "team_scores": st.m.team_scores_json(), "scores": st.m.scores_json(),
                            "first_blood": if first { json!(true) } else { Value::Null }});
        self.say(env, ev, fields);
        self.queue_board(env, json!({"event": "xdr_match", "what": ev}), 0.05);
        if ev == "kill" {
            self.bounty_kill(env, akey, vkey);
            if let (Some(a), Some(p8)) = (akey, self.p8.as_mut()) {
                let mode = self.st.as_ref().map(|s| s.mode.clone()).unwrap_or_default();
                p8.kill(now, a, vkey, &mode, env);
            }
        }
        let Some(st) = self.st.as_mut() else { return };
        let reason = st.m.check_end(now);
        let end = js::truthy(st.cfg.get("end"));
        if let (Some(r), true) = (reason, end) {
            self.finish(now, r, env);
        }
    }

    fn bounty_kill(&mut self, env: &mut dyn MatchEnv, akey: Option<i64>, vkey: i64) {
        let Some(a) = akey else { return };
        if !self.bounties || !Self::real_ids(env).contains(&a) {
            return;
        }
        let mode = self.st.as_ref().map(|s| s.mode.clone()).unwrap_or_default();
        // victim_class: the WorldServer knows the victim's character (the Python read it from a live member's link)
        env.bounty(
            a,
            json!({"kind": "pvp_kill", "victim_class": null, "weapon_type": null, "precision": null, "ability": null, "mode": mode}),
            Some(vkey),
        );
    }

    fn inject_id(env: &dyn MatchEnv, who: Option<&Value>) -> Option<i64> {
        match who? {
            Value::Null => None,
            Value::String(s) if s.is_empty() || s == "none" => None,
            Value::String(s) if s == "me" => env.participants().first().map(|p| p.1),
            Value::String(s) if s.starts_with("bot") => {
                let n = if s.len() > 3 {
                    js::int_text(&s[3..])?
                } else {
                    1
                };
                Some(0x7000_0000_0000_0000 + n)
            }
            v => js::int(v),
        }
    }

    fn inject_due(st: &MatchState) -> Option<(f64, usize)> {
        let spec = st.cfg.get("inject").and_then(Value::as_array)?;
        let mut best: Option<(f64, usize)> = None;
        for (i, e) in spec.iter().enumerate() {
            if st.injected.contains(&i) {
                continue;
            }
            let due = st.m.started + e.get("after").and_then(js::float).unwrap_or(0.0);
            if best.is_none_or(|b| due < b.0) {
                best = Some((due, i));
            }
        }
        best
    }

    fn inject_run(&mut self, now: f64, env: &mut dyn MatchEnv) {
        for _ in 0..10_000 {
            let Some(st) = self.st.as_mut() else { return };
            let Some((due, i)) = Self::inject_due(st) else {
                return;
            };
            if due > now + 0.02 || st.phase != Phase::Run {
                return;
            }
            st.injected.insert(i);
            let e = st.cfg["inject"][i].clone();
            let victim = Self::inject_id(env, e.get("victim"));
            let attacker = Self::inject_id(env, e.get("attacker"));
            for (who, team) in [
                (attacker, e.get("attacker_team")),
                (victim, e.get("victim_team")),
            ] {
                if let (Some(w), Some(t)) = (who, team.and_then(js::int)) {
                    st.m.add_player(w, t, None);
                }
            }
            let res = if e.get("assist").is_some_and(|a| !a.is_null()) {
                match (Self::inject_id(env, e.get("assist")), victim) {
                    (Some(a), Some(v)) => st.m.assist(a, v, now),
                    _ => Outcome::Ignored("bad inject"),
                }
            } else {
                match victim {
                    Some(v) => st.m.death(v, attacker, now),
                    None => Outcome::Ignored("bad inject"),
                }
            };
            let fields = json!({"index": i, "team_scores": st.m.team_scores_json(), "scores": st.m.scores_json()});
            self.say(env, &format!("inject:{}", res.event()), fields);
            self.queue_board(env, json!({"event": "xdr_match", "what": "inject"}), 0.05);
            let Some(st) = self.st.as_mut() else { return };
            let reason = st.m.check_end(now);
            if let (Some(r), true) = (reason, js::truthy(st.cfg.get("end"))) {
                self.finish(now, r, env);
                return;
            }
        }
    }

    /// `_due_in`: seconds until the engine wants a tick (the Python's per-link "notice now" nudge is the adapter's).
    pub fn due_in(&self, now: f64) -> Option<f64> {
        let st = self.st.as_ref()?;
        match st.phase {
            Phase::Wait => match (&st.lobby, &st.lobby_cfg) {
                (Some(lob), Some(l)) => Some(match lob.remaining(now) {
                    None => l.poll_s,
                    Some(left) => l.poll_s.min(left),
                }),
                _ => {
                    let d = st.cfg.get("start_delay").and_then(js::float).unwrap_or(3.0);
                    Some((st.armed + d - now).max(0.0))
                }
            },
            Phase::Run => {
                if st.m.over.is_some() || !js::truthy(st.cfg.get("end")) {
                    return None;
                }
                let mut due = st.m.started + st.m.time_limit();
                if let Some((d, _)) = Self::inject_due(st) {
                    due = due.min(d);
                }
                Some((due - now).max(0.0))
            }
            Phase::Post => st.post_at.map(|p| (p - now).max(0.0)),
            Phase::Over => None,
        }
    }

    /// `_tick` of one link: -> false when it returned before the lobby notice (an inject ended the match)
    fn step(&mut self, now: f64, env: &mut dyn MatchEnv) -> bool {
        let Some(st) = self.st.as_mut() else {
            return false;
        };
        let start_delay = st.cfg.get("start_delay").and_then(js::float).unwrap_or(3.0);
        match st.phase {
            Phase::Wait if st.lobby.is_some() => {
                let count = env.participants().iter().filter(|p| !p.2).count() as i64;
                let Some(lob) = st.lobby.as_mut() else {
                    return true;
                };
                let change = lob.update(count, now);
                let (cnt, minp, counting) = (lob.count, lob.min_players, lob.since.is_some());
                let ready = lob.ready(now);
                let cd = lob.countdown_s;
                let waited = ((now - st.armed) * 10.0).round() / 10.0;
                if let Some(c) = change {
                    self.say(env, "lobby", json!({"change": c, "players": cnt, "min_players": minp,
                                                  "countdown_s": if counting { json!(cd) } else { Value::Null }}));
                }
                if ready {
                    self.say(
                        env,
                        "lobby",
                        json!({"change": "go", "players": cnt, "waited": waited}),
                    );
                    self.begin(now, env);
                }
            }
            Phase::Wait => {
                if now >= st.armed + start_delay - 0.02 {
                    self.begin(now, env);
                }
            }
            Phase::Run => {
                self.inject_run(now, env);
                if self.phase() != Some(Phase::Run) {
                    return false;
                }
                if self.sync_players(env, now) {
                    self.queue_board(env, json!({"event": "xdr_match", "what": "roster"}), 0.05);
                }
                let Some(st) = self.st.as_mut() else {
                    return true;
                };
                let reason = st.m.check_end(now);
                if let (Some(r), true) = (reason, js::truthy(st.cfg.get("end"))) {
                    self.finish(now, r, env);
                }
            }
            Phase::Post => {
                if st.post_at.is_some_and(|p| now >= p - 0.02) {
                    st.phase = Phase::Over;
                    let end = js::truthy(st.cfg.get("end"));
                    let after = st.cfg.get("post_game").cloned().unwrap_or(Value::Null);
                    if end {
                        self.beat(
                            env,
                            "lifetime8",
                            vec![lifetime_entry(8)],
                            json!({"event": "xdr_match", "what": "leave"}),
                            0.0,
                            "P7: post game over: Lifetime 8, leave".into(),
                        );
                    }
                    self.say(env, "leave", json!({"after": after}));
                }
            }
            Phase::Over => {}
        }
        true
    }

    /// `_lobby_notice` for one link
    fn lobby_notice(&mut self, link: u64, now: f64, env: &mut dyn MatchEnv) {
        let Some(st) = self.st.as_ref() else { return };
        let (Some(l), Some(lob)) = (&st.lobby_cfg, &st.lobby) else {
            return;
        };
        if !l.notice {
            return;
        }
        let prev = self.tokens.get(&link);
        let (token, title, sub, countdown, ttl) = if st.phase == Phase::Wait {
            match lob.since {
                None => {
                    let n = if l.remind_s > 0.0 {
                        ((now - lob.waiting_since) / l.remind_s).floor() as i64
                    } else {
                        0
                    };
                    (
                        Token::Wait(lob.count, n),
                        "WAITING FOR GUARDIANS".to_string(),
                        format!("{} / {} TO START", lob.count, lob.min_players),
                        None,
                        l.wait_ttl_s,
                    )
                }
                Some(since) => {
                    let left = lob.remaining(now).unwrap_or(0.0);
                    (
                        Token::Count(since.to_bits(), lob.count),
                        "MATCH STARTS IN".to_string(),
                        format!("{} GUARDIANS", lob.count),
                        Some(left),
                        left + 0.5,
                    )
                }
            }
        } else if prev.is_some_and(|t| *t != Token::Run) {
            (
                Token::Run,
                mode_title(&st.mode),
                "THE MATCH HAS STARTED".to_string(),
                None,
                l.go_ttl_s,
            )
        } else {
            return;
        };
        if prev == Some(&token) {
            return;
        }
        self.tokens.insert(link, token);
        env.notice(link, &title, &sub, countdown, ttl);
    }

    /// Every link's tick at `now`, in member order (`links`): the state step, then the link's lobby notice.
    pub fn tick(&mut self, now: f64, links: &[u64], env: &mut dyn MatchEnv) {
        for &l in links {
            if self.st.is_none() {
                return;
            }
            let notices = self.step(now, env);
            if notices && self.st.as_ref().is_some_and(|s| s.lobby.is_some()) {
                self.lobby_notice(l, now, env);
            }
        }
    }

    /// A link is gone: its notice token goes with it.
    /// fr5_crucible's `_row_entries` wrapper: the teams (factions) of the members' player sensor rows built for `link`;
    /// empty when balance is off or the launch is not a Crucible one.
    pub fn row_teams(
        &mut self,
        link: u64,
        activity: i64,
        pvp_scenario: bool,
        env: &mut dyn MatchEnv,
    ) -> Vec<(i64, i64)> {
        let launch = mode_of_row(activity).is_some() || pvp_scenario;
        let raw = self.raw.clone();
        let parts: Vec<(i64, i64)> = env.participants().iter().map(|p| (p.0, p.1)).collect();
        let Some(p8) = self.p8.as_mut().filter(|p| p.balance_on(&raw, launch)) else {
            return Vec::new();
        };
        let mode = mode_of_row(activity).unwrap_or("clash");
        let ffa = !mode_rules(mode).is_some_and(|r| js::truthy(r.get("teams")));
        p8.row_teams(link, &parts, mode, ffa, env)
    }

    pub fn forget(&mut self, link: u64) {
        if let Some(p8) = self.p8.as_mut() {
            p8.forget_link(link);
        }
        self.tokens.remove(&link);
        self.skip_said.remove(&link);
    }
}

// ---- the instance adapter ------------------------------------------------------------------------------------------------------

const TICK: u64 = 1;

/// pvp_match_x360 piece 2 + leaver_hold_x360 on an instance (registered last in `for_instance`).
pub struct PvpMatchFeature {
    sh: Arc<Shared>,
    engine: PvpEngine,
    /// the purge holds this feature set, per member
    held: BTreeMap<LinkId, String>,
    hold_on: bool,
    gens: BTreeMap<frontier_instance::SlotKey, i64>,
    ratings_path: String,
}

/// `xdr_pvp_engine` or `xdr_p8` requested -> the feature (`ratings`: fr5_crucible's ratings file as the content store loaded it).
pub fn feature(
    sh: Arc<Shared>,
    settings: &Arc<Map<String, Value>>,
    ratings: Option<Arc<Value>>,
) -> Option<PvpMatchFeature> {
    if engine_config(settings).is_none() && crate::crucible::config(settings).is_none() {
        return None;
    }
    let mut engine = PvpEngine::new(settings.clone());
    if let Some(p8) = engine.p8.as_mut() {
        *p8 = crate::crucible::P8::new(p8.cfg.clone(), ratings.as_deref());
    }
    Some(PvpMatchFeature {
        sh,
        engine,
        gens: BTreeMap::new(),
        ratings_path: crate::crucible::P8::ratings_path(settings).unwrap_or_default(),
        held: BTreeMap::new(),
        hold_on: settings
            .get("ah_leaver_purge_hold")
            .is_none_or(|v| js::truthy(Some(v))),
    })
}

struct Host<'a, 'b> {
    api: &'a mut InstanceApi<'b>,
    sh: &'a Shared,
    /// fr5_crucible objects: the generations this instance sent (`object_generations`)
    gens: &'a mut BTreeMap<frontier_instance::SlotKey, i64>,
    ratings_path: &'a str,
}

impl crate::crucible::P8Env for Host<'_, '_> {
    fn emit(&mut self, topic: &str, fields: Value) {
        self.api.publish(crate::cosmo::custom_event(topic, fields));
    }

    fn p8_log(&mut self, event: &str, fields: Value) {
        self.api.log(
            LogNote::new(crate::crucible::NOTE)
                .s("event", event)
                .s("fields", fields.to_string()),
        );
    }

    fn wall(&self) -> f64 {
        self.api.view().wall_ms() as f64 / 1000.0
    }

    fn scenario_name(&self) -> Option<String> {
        Some(self.api.view().scenario().name.clone())
    }
}

impl MatchEnv for Host<'_, '_> {
    fn participants(&self) -> Vec<(i64, i64, bool)> {
        let mut v: Vec<(i64, i64, bool)> = self
            .api
            .view()
            .members()
            .into_iter()
            .map(|m| (m.index as i64, m.identity.character_id, false))
            .collect();
        v.sort();
        v
    }

    fn activity_time(&self) -> i64 {
        self.api.view().activity_time() as i64
    }

    fn run_beat(&mut self, name: &str, rows: Vec<Value>, why: Value, delay: f64, _note: String) {
        let what = why
            .get("what")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.api.raise_any(
            RUN_BEAT,
            Arc::new(RunBeat {
                name: name.into(),
                rows,
                delay_ms: js::ms(delay),
                why: why.to_string(),
                see: Some(format!("xdr_match:{what}")),
                extra: None,
            }),
        );
    }

    fn clear_beats(&mut self, names: Vec<String>) {
        self.api
            .raise_any(DROP_BEATS, Arc::new(DropBeats { names }));
    }

    fn log(&mut self, event: &str, fields: Value) {
        self.api.log(
            LogNote::new(NOTE)
                .s("event", event)
                .s("fields", fields.to_string()),
        );
    }

    fn bounty(&mut self, owner: i64, event: Value, victim: Option<i64>) {
        self.api.publish(crate::cosmo::custom_event(
            "bounty_post",
            json!({"character_id": owner, "event": event, "victim_character_id": victim}),
        ));
    }

    fn objects(&mut self, kinds: &[String]) {
        // fr5_crucible `_scenario_objects` + `_command_objects`: type-4 slots of bubble 0 named "<kind>[n]", exists 1 with a new
        // generation each, one run-time beat "objects:p8"
        let keys: Vec<frontier_instance::SlotKey> = self
            .sh
            .slots
            .all()
            .iter()
            .filter(|s| s.key.kind == 4 && s.bubble == 0)
            .filter(|s| {
                self.sh
                    .slots
                    .name(&s.key)
                    .is_some_and(|n| kinds.iter().any(|k| n.contains(&format!("{k}["))))
            })
            .map(|s| s.key)
            .collect();
        let log = |api: &mut InstanceApi<'_>, f: Value| {
            api.log(
                LogNote::new(crate::crucible::NOTE)
                    .s("event", "objects")
                    .s("fields", f.to_string()),
            )
        };
        if keys.is_empty() {
            log(
                self.api,
                json!({"created": 0, "why": "the scenario lists no such object (ah_sensors_file)"}),
            );
            return;
        }
        let mut rows = Vec::new();
        let mut gens = Vec::new();
        let mut texts = Vec::new();
        for k in &keys {
            let g = self.gens.get(k).copied().unwrap_or(0) + 1;
            self.gens.insert(*k, g);
            gens.push(g);
            let text = format!("{:08X}/{}/{}", k.bundle, k.kind, k.index);
            rows.push(json!({"slot": {"bundle": format!("{:08X}", k.bundle), "type": k.kind, "index": k.index},
                             "builder": "object", "has_sense": true, "args": {"exists": 1, "generation": g}}));
            texts.push(text);
        }
        self.api.raise_any(
            RUN_BEAT,
            Arc::new(RunBeat {
                name: "objects:p8".into(),
                rows,
                delay_ms: 0,
                why: "command".into(),
                see: Some("fr5_crucible objects".into()),
                extra: None,
            }),
        );
        texts.truncate(12);
        log(
            self.api,
            json!({"created": keys.len(), "keys": texts, "result": {"exists": true, "generations": gens}}),
        );
    }

    fn rewards(
        &mut self,
        mode: &str,
        parts: Vec<(i64, String, Value)>,
        plan: Vec<crate::crucible::RewardLine>,
    ) {
        for (cid, tier, part) in parts {
            let mut f = part;
            f["character"] = json!(crate::crucible::hexid(cid));
            f["tier"] = json!(tier);
            self.api.log(
                LogNote::new("fr5_fair")
                    .s("event", "participation")
                    .s("fields", f.to_string()),
            );
        }
        for l in plan {
            // the WorldServer posts the first table of each list its loot file has (loot.post {source table, beat xdr_match_end*})
            self.api.publish(crate::cosmo::custom_event(
                "crucible_reward",
                json!({"character_id": l.character, "result": l.result, "mode": mode, "tier": l.tier,
                       "tables": l.tried, "bonus": l.bonus_tried, "gear": l.gear_tried,
                       "table_dropped": l.table.is_none()}),
            ));
        }
    }

    fn save_ratings(&mut self, ratings: Value) {
        let path = self.ratings_path.to_string();
        self.api.publish(crate::cosmo::custom_event(
            "crucible_ratings",
            json!({"path": path, "ratings": ratings["ratings"], "changed": ratings["changed"]}),
        ));
    }

    fn notice(&mut self, link: u64, title: &str, sub: &str, countdown_s: Option<f64>, ttl_s: f64) {
        let Some(m) = self.api.view().member(LinkId(link)) else {
            return;
        };
        self.api.publish(WorldEvent::notice(Notice {
            account_id: m.identity.account_id,
            nid: LOBBY_NOTICE.into(),
            title: title.into(),
            sub: sub.into(),
            countdown_s,
            ttl_s,
            cls: None,
            cancel: false,
        }));
    }
}

fn secs(ms: Millis) -> f64 {
    ms as f64 / 1000.0
}

impl PvpMatchFeature {
    pub fn engine(&self) -> &PvpEngine {
        &self.engine
    }

    fn links(api: &InstanceApi<'_>) -> Vec<u64> {
        api.view().members().into_iter().map(|m| m.link.0).collect()
    }

    fn tick(&mut self, api: &mut InstanceApi<'_>) {
        let now = secs(api.now());
        let links = Self::links(api);
        self.engine.tick(
            now,
            &links,
            &mut Host {
                api,
                sh: &self.sh,
                gens: &mut self.gens,
                ratings_path: &self.ratings_path,
            },
        );
    }

    /// after every event: the next tick and the leaver-purge holds
    fn settle(&mut self, api: &mut InstanceApi<'_>) {
        let now = secs(api.now());
        match self.engine.due_in(now) {
            Some(d) => api.schedule_in(TICK, js::ms(d.max(0.05))),
            None => api.cancel(TICK),
        }
        let want = if self.hold_on {
            self.engine.post_game_hold()
        } else {
            None
        };
        for m in api.view().members() {
            let have = self.held.get(&m.link).cloned();
            if have != want {
                api.set_purge_hold(m.link, want.clone());
                match &want {
                    Some(w) => self.held.insert(m.link, w.clone()),
                    None => self.held.remove(&m.link),
                };
            }
        }
    }
}

impl Feature for PvpMatchFeature {
    fn name(&self) -> &'static str {
        "pvp_match"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::Spawned { link, .. } => {
                let view = api.view();
                let activity = view
                    .member(*link)
                    .map_or(self.sh.activity_index, |m| m.activity_index)
                    as i64;
                let pvp = self.sh.scenario.starts_with("pvp_")
                    || view.scenario().name.starts_with("pvp_");
                let now = secs(api.now());
                self.engine.arm(
                    now,
                    link.0,
                    activity,
                    pvp,
                    &mut Host {
                        api,
                        sh: &self.sh,
                        gens: &mut self.gens,
                        ratings_path: &self.ratings_path,
                    },
                );
                // the first tick of the new match's links (the Python's next link tick)
                self.tick(api);
            }
            InstanceEvent::Incident { incident, .. } => {
                let names = incident.names.clone();
                let mut seen: BTreeSet<String> = names.iter().cloned().collect();
                if let Some(first) = incident.records.first() {
                    seen.extend(self.sh.words.names(first));
                }
                let party = |p: &Option<frontier_instance::Party>| {
                    p.as_ref().and_then(|p| p.player).filter(|c| *c != 0)
                };
                let (victim, attacker) = (party(&incident.victim), party(&incident.killer));
                let now = secs(api.now());
                self.engine.incident(
                    now,
                    &names,
                    &seen,
                    victim,
                    attacker,
                    &mut Host {
                        api,
                        sh: &self.sh,
                        gens: &mut self.gens,
                        ratings_path: &self.ratings_path,
                    },
                );
            }
            InstanceEvent::MemberJoined {
                link,
                activity_index,
                ..
            } => {
                // fr5_crucible balance (`_row_entries`): the teams before the member's first snapshot
                let pvp = self.sh.scenario.starts_with("pvp_")
                    || api.view().scenario().name.starts_with("pvp_");
                let teams = self.engine.row_teams(
                    link.0,
                    *activity_index as i64,
                    pvp,
                    &mut Host {
                        api,
                        sh: &self.sh,
                        gens: &mut self.gens,
                        ratings_path: &self.ratings_path,
                    },
                );
                if !teams.is_empty() {
                    api.raise_any(
                        crate::bus::PVP_TEAMS,
                        Arc::new(crate::bus::PvpTeams {
                            teams: teams.into_iter().map(|(m, t)| (m as u8, t)).collect(),
                        }),
                    );
                }
                // the Python's links tick at their base interval: a roster / queue change is seen within one tick
                self.tick(api);
            }
            InstanceEvent::MemberLeft { link, .. } => {
                self.engine.forget(link.0);
                self.held.remove(link);
                self.tick(api);
            }
            InstanceEvent::Timer { key } if *key == TICK => self.tick(api),
            _ => return,
        }
        self.settle(api);
    }
}
