//! The Crucible slice S4 on the match engine (XeniaDestiny/server/handlers/fr5_crucible_x360.py, work package P8;
//! research/impl/p8/NOTES_P8.md), the instance side: `events` (pvp_kill / crucible_match_end / crucible_medal on the event bus),
//! `balance` (teams by rating at join, Elo at the match end), `ironbanner` (the weekly event on rows 46 / 47), `medals`, `objects`
//! (the map's heavy / special ammo objects at the match start). The Python wrapped pvp_match_x360's module functions (`_team_of`,
//! `_arm`, `_begin`, `_bounty_kill`, `_bounty_matches`) and `Engine._row_entries`; here [`P8`] is called by
//! [`crate::pvp_engine::PvpEngine`] at the same points. Parity: tests/pvp_engine.rs (the fr5 scenarios of the same reference).
//!
//! Left out (NOTES_X3 X3-22): `stats` (`items.character_stats` / `_loot_tick`: WorldServer, X2), `host` (needs the kind-45 link
//! figures fr5_fairplay keeps; a log line + a links file, no player effect), the ratings FILE (the instance holds a snapshot loaded
//! by the content store and publishes "crucible_ratings" for the service that writes it), `force_file` (a test hook).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};

use crate::json as js;

pub const SETTING: &str = "xdr_p8";
pub const NOTE: &str = "p8";
pub const START_RATING: f64 = 1000.0;
pub const DEFAULT_RATINGS: &str = "/rpcs3/destiny_re/server/state/crucible_ratings.json";
const LOG_CAP: i64 = 600;

/// `config`: the `xdr_p8` dict when it is a non-empty dict.
pub fn config(settings: &Map<String, Value>) -> Option<Map<String, Value>> {
    settings
        .get(SETTING)
        .and_then(Value::as_object)
        .filter(|o| !o.is_empty())
        .cloned()
}

pub fn hexid(x: i64) -> String {
    format!("{:016x}", x as u64)
}

/// Python's `round(x, n)` (correctly rounded from the binary value, ties to even).
pub fn py_round(x: f64, n: usize) -> f64 {
    format!("{x:.n$}").parse().unwrap_or(x)
}

/// `assign_members`: teams for the members that just joined (the strongest new member first, each to the team with fewer players,
/// then the lower rating total, then the lower index; FFA = a team of its own index).
pub fn assign_members(
    assigned: &BTreeMap<i64, (i64, f64)>,
    new: &[(i64, f64)],
    teams: usize,
    ffa: bool,
) -> BTreeMap<i64, i64> {
    if ffa {
        return new.iter().map(|(m, _)| (*m, *m)).collect();
    }
    let teams = teams.max(1);
    let (mut sizes, mut totals) = (vec![0i64; teams], vec![0.0f64; teams]);
    for (t, r) in assigned.values() {
        if let Some(i) = usize::try_from(*t).ok().filter(|i| *i < teams) {
            sizes[i] += 1;
            totals[i] += r;
        }
    }
    let mut order = new.to_vec();
    order.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut out = BTreeMap::new();
    for (m, r) in order {
        let t = (0..teams)
            .min_by(|x, y| {
                sizes[*x]
                    .cmp(&sizes[*y])
                    .then(totals[*x].total_cmp(&totals[*y]))
                    .then(x.cmp(y))
            })
            .unwrap_or(0);
        out.insert(m, t as i64);
        sizes[t] += 1;
        totals[t] += r;
    }
    out
}

/// `elo_update` (fr5_mm_x360.update_ratings): teams {team: [ids]} (in the order given), scores {team: points}.
pub fn elo_update(
    ratings: &BTreeMap<String, f64>,
    teams: &[(i64, Vec<String>)],
    scores: &BTreeMap<i64, i64>,
    k: f64,
) -> BTreeMap<String, f64> {
    let get = |i: &String| ratings.get(i).copied().unwrap_or(START_RATING);
    let avg: BTreeMap<i64, f64> = teams
        .iter()
        .map(|(t, ids)| {
            (
                *t,
                ids.iter().map(get).sum::<f64>() / ids.len().max(1) as f64,
            )
        })
        .collect();
    let mut new = ratings.clone();
    for (t, ids) in teams {
        let others: Vec<i64> = teams.iter().map(|x| x.0).filter(|o| o != t).collect();
        if others.is_empty() || ids.is_empty() {
            continue;
        }
        let e = others
            .iter()
            .map(|o| 1.0 / (1.0 + 10f64.powf((avg[o] - avg[t]) / 400.0)))
            .sum::<f64>()
            / others.len() as f64;
        let sc = |x: &i64| scores.get(x).copied().unwrap_or(0);
        let best_other = others.iter().map(sc).max().unwrap_or(0);
        let s = match sc(t).cmp(&best_other) {
            std::cmp::Ordering::Greater => 1.0,
            std::cmp::Ordering::Equal => 0.5,
            std::cmp::Ordering::Less => 0.0,
        };
        for i in ids {
            new.insert(i.clone(), get(i) + k * (s - e));
        }
    }
    new
}

/// days since 1970-01-01 of a civil date (H. Hinnant's algorithm)
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// "%Y-%m-%dT%H:%M:%SZ" -> unix seconds
pub fn parse_utc(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    if b.len() != 20 || b[4] != b'-' || b[10] != b'T' || b[19] != b'Z' {
        return None;
    }
    let n = |a: usize, z: usize| s.get(a..z)?.parse::<i64>().ok();
    let days = days_from_civil(n(0, 4)?, n(5, 7)?, n(8, 10)?);
    Some((days * 86_400 + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)?) as f64)
}

/// `week_number`: whole weeks since `epoch` (a reset moment) at unix time `now`
pub fn week_number(now: f64, epoch: &str) -> i64 {
    let e = parse_utc(epoch).unwrap_or(0.0);
    ((now - e) / (7.0 * 86_400.0)).floor() as i64
}

/// `IB_DEFAULTS` over the setting
fn ib_cfg(cfg: &Map<String, Value>) -> Map<String, Value> {
    let mut c =
        json!({"force": false, "force_file": null, "every": 4, "phase": 0, "playlists": [46, 47],
                       "epoch": "2026-10-06T17:00:00Z", "mode_name": "ironbanner"})
        .as_object()
        .cloned()
        .unwrap_or_default();
    for (k, v) in cfg {
        c.insert(k.clone(), v.clone());
    }
    c
}

/// `ironbanner_active` (without `force_file`, a live-run test hook): forced, or this week's number mod `every` == `phase`; and `row`
/// one of its playlists.
pub fn ironbanner_active(cfg: Option<&Map<String, Value>>, now: f64, row: Option<i64>) -> bool {
    let Some(cfg) = cfg else { return false };
    let c = ib_cfg(cfg);
    let every = c.get("every").and_then(js::int).unwrap_or(4);
    let phase = c.get("phase").and_then(js::int).unwrap_or(0);
    let epoch = c
        .get("epoch")
        .and_then(Value::as_str)
        .unwrap_or("2026-10-06T17:00:00Z");
    let on = js::truthy(c.get("force"))
        || (every > 0 && week_number(now, epoch).rem_euclid(every) == phase);
    let rows: BTreeSet<i64> = c
        .get("playlists")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(js::int)
        .collect();
    on && row.is_none_or(|r| rows.contains(&r))
}

/// `Medals`: server-side medals from the counted kills of one match.
#[derive(Clone, Debug, Default)]
pub struct Medals {
    window: f64,
    streak: BTreeMap<i64, i64>,
    last_kill_t: BTreeMap<i64, f64>,
    multi: BTreeMap<i64, i64>,
    killed_by: BTreeMap<i64, i64>,
    vs: BTreeMap<(i64, i64), i64>,
    first: bool,
}

impl Medals {
    pub fn new(multi_window: f64) -> Medals {
        Medals {
            window: multi_window,
            ..Medals::default()
        }
    }

    /// `feed(t, killer, victim)` -> [(medal, character id)]
    pub fn feed(&mut self, t: f64, killer: Option<i64>, victim: i64) -> Vec<(&'static str, i64)> {
        let mut out = Vec::new();
        let Some(k) = killer.filter(|k| *k != victim) else {
            self.streak.insert(victim, 0);
            return out;
        };
        if !self.first {
            self.first = true;
            out.push(("first_blood", k));
        }
        let n = match self.last_kill_t.get(&k) {
            Some(lt) if t - lt <= self.window => self.multi.get(&k).copied().unwrap_or(1) + 1,
            _ => 1,
        };
        self.multi.insert(k, n);
        self.last_kill_t.insert(k, t);
        if n >= 2 {
            out.push((
                ["double_kill", "triple_kill", "overkill"][(n.min(4) - 2) as usize],
                k,
            ));
        }
        let s = self.streak.get(&k).copied().unwrap_or(0) + 1;
        self.streak.insert(k, s);
        if s == 5 {
            out.push(("killing_spree", k));
        } else if s == 10 {
            out.push(("rampage", k));
        }
        let revenge = self.killed_by.get(&k) == Some(&victim);
        if revenge {
            out.push(("revenge", k));
        }
        let v = self.vs.get(&(k, victim)).copied().unwrap_or(0) + 1;
        self.vs.insert((k, victim), v);
        self.vs.insert((victim, k), 0);
        if v == 3 {
            out.push(("domination", k));
        }
        if revenge {
            self.killed_by.remove(&k);
        }
        self.killed_by.insert(victim, k);
        self.streak.insert(victim, 0);
        out
    }
}

/// What the P8 hooks need of the instance (beyond the match engine's env).
pub trait P8Env {
    /// `xdr_events.emit(topic, **fields)`
    fn emit(&mut self, topic: &str, fields: Value);
    /// one `p8` log line (`_event` + fields)
    fn p8_log(&mut self, event: &str, fields: Value);
    /// unix time (`time.time()`)
    fn wall(&self) -> f64;
    /// `_scenario_name`
    fn scenario_name(&self) -> Option<String>;
}

/// The holder's team map (`xdr_p8_teams`): never moves a placed member.
#[derive(Clone, Debug, Default)]
pub struct TeamMap {
    /// `xdr_p8_teams` exists on the holder (a team map was asked for once)
    pub created: bool,
    pub teams: BTreeMap<i64, i64>,
    pub rating: BTreeMap<i64, f64>,
    pub cid: BTreeMap<i64, i64>,
}

/// The P8 state of one instance.
#[derive(Clone, Debug)]
pub struct P8 {
    pub cfg: Map<String, Value>,
    /// the ratings (hex id -> rating) as the file stood when the content was loaded, with this instance's updates on top
    pub ratings: BTreeMap<String, f64>,
    pub tm: TeamMap,
    /// per link: the (member, team) lines logged (`_p8_team_logged`, at most 16)
    team_logged: BTreeMap<u64, BTreeSet<(i64, i64)>>,
    log_count: i64,
    /// per match: (event name, medals, roster logged, objects done)
    pub event: Option<String>,
    pub medals: Option<Medals>,
    pub roster_done: bool,
    pub objects_done: bool,
    /// object generations this instance sent
    pub object_generations: BTreeMap<frontier_instance::SlotKey, i64>,
}

impl P8 {
    pub fn new(cfg: Map<String, Value>, ratings: Option<&Value>) -> P8 {
        let ratings = ratings
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter(|(_, v)| v.is_number())
                    .filter_map(|(k, v)| Some((k.clone(), v.as_f64()?)))
                    .collect()
            })
            .unwrap_or_default();
        P8 {
            cfg,
            ratings,
            tm: TeamMap::default(),
            team_logged: BTreeMap::new(),
            log_count: 0,
            event: None,
            medals: None,
            roster_done: false,
            objects_done: false,
            object_generations: BTreeMap::new(),
        }
    }

    /// the ratings file the setting names (`balance.ratings`)
    pub fn ratings_path(settings: &Map<String, Value>) -> Option<String> {
        let c = config(settings)?;
        let bal = c.get("balance")?;
        if !js::truthy(Some(bal)) {
            return None;
        }
        Some(
            bal.get("ratings")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_RATINGS)
                .to_string(),
        )
    }

    pub fn say(&mut self, env: &mut dyn P8Env, event: &str, fields: Value) {
        if self.log_count >= LOG_CAP {
            return;
        }
        self.log_count += 1;
        env.p8_log(event, fields);
    }

    fn bal(&self) -> Option<Map<String, Value>> {
        let b = self.cfg.get("balance")?;
        if !js::truthy(Some(b)) {
            return None;
        }
        Some(b.as_object().cloned().unwrap_or_default())
    }

    /// balance applies: set, a PvP launch, and not `respect_static` over a static `ah_member_teams`
    pub fn balance_on(&self, raw: &Map<String, Value>, pvp_launch: bool) -> bool {
        let Some(b) = self.bal() else { return false };
        pvp_launch
            && !(js::truthy(raw.get("ah_member_teams")) && js::truthy(b.get("respect_static")))
    }

    pub fn rating(&self, cid: i64) -> f64 {
        self.ratings
            .get(&hexid(cid))
            .copied()
            .unwrap_or(START_RATING)
    }

    /// `_team_map`: fill the map for every participant (member, character id)
    pub fn team_map(&mut self, parts: &[(i64, i64)], ffa: bool) {
        let teams = self
            .bal()
            .and_then(|b| b.get("teams").and_then(js::int))
            .unwrap_or(2)
            .max(1) as usize;
        self.tm.created = true;
        let mut new = Vec::new();
        for (member, cid) in parts {
            self.tm.cid.insert(*member, *cid);
            if !self.tm.teams.contains_key(member) {
                let r = self.rating(*cid);
                self.tm.rating.insert(*member, r);
                new.push((*member, r));
            }
        }
        if !new.is_empty() {
            let live: BTreeSet<i64> = parts.iter().map(|p| p.0).collect();
            let assigned: BTreeMap<i64, (i64, f64)> = self
                .tm
                .teams
                .iter()
                .filter(|(m, _)| live.contains(m))
                .map(|(m, t)| {
                    (
                        *m,
                        (*t, self.tm.rating.get(m).copied().unwrap_or(START_RATING)),
                    )
                })
                .collect();
            let got = assign_members(&assigned, &new, teams, ffa);
            self.tm.teams.extend(got);
        }
    }

    /// The `_row_entries` wrapper for one link's rows: the team (faction) of each member's player sensor, with its "team" lines.
    pub fn row_teams(
        &mut self,
        link: u64,
        parts: &[(i64, i64)],
        mode: &str,
        ffa: bool,
        env: &mut dyn P8Env,
    ) -> Vec<(i64, i64)> {
        self.team_map(parts, ffa);
        let mut out = Vec::new();
        for (k, _) in parts {
            let Some(team) = self.tm.teams.get(k).copied() else {
                continue;
            };
            out.push((*k, team));
            let seen = self.team_logged.entry(link).or_default();
            if !seen.contains(&(*k, team)) && seen.len() < 16 {
                seen.insert((*k, team));
                let fields = json!({"member": k, "team": team,
                                    "rating": py_round(self.tm.rating.get(k).copied().unwrap_or(START_RATING), 1),
                                    "character": hexid(self.tm.cid.get(k).copied().unwrap_or(0)), "mode": mode});
                self.say(env, "team", fields);
            }
        }
        out
    }

    pub fn forget_link(&mut self, link: u64) {
        self.team_logged.remove(&link);
    }

    /// the `_arm` wrapper (a new match): the Iron Banner event and the medals
    pub fn armed(&mut self, activity: i64, env: &mut dyn P8Env) {
        self.event = None;
        self.medals = None;
        self.roster_done = false;
        self.objects_done = false;
        let ib = self.cfg.get("ironbanner").cloned();
        if js::truthy(ib.as_ref()) {
            let c = ib
                .as_ref()
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if ironbanner_active(Some(&c), env.wall(), Some(activity)) {
                let name = ib_cfg(&c)
                    .get("mode_name")
                    .and_then(Value::as_str)
                    .unwrap_or("ironbanner")
                    .to_string();
                self.event = Some(name.clone());
                self.say(env, "event", json!({"name": name, "activity": activity}));
            }
        }
        if js::truthy(self.cfg.get("medals")) {
            self.medals = Some(Medals::new(4.0));
        }
    }

    /// the `_begin` wrapper's roster line (the objects are the adapter's: they need the scenario's slot names)
    pub fn begun(&mut self, mode: &str, env: &mut dyn P8Env) {
        if !self.tm.created || self.roster_done {
            return;
        }
        self.roster_done = true;
        let mut teams = Map::new();
        let mut ratings = Map::new();
        for (k, t) in &self.tm.teams {
            let h = hexid(self.tm.cid.get(k).copied().unwrap_or(0));
            teams.insert(h.clone(), json!(t));
            ratings.insert(
                h,
                json!(py_round(
                    self.tm.rating.get(k).copied().unwrap_or(START_RATING),
                    1
                )),
            );
        }
        self.say(
            env,
            "roster",
            json!({"teams": teams, "ratings": ratings, "mode": mode}),
        );
    }

    /// the `_bounty_kill` wrapper: pvp_kill and the medals of a counted kill
    pub fn kill(&mut self, now: f64, akey: i64, vkey: i64, mode: &str, env: &mut dyn P8Env) {
        if self.cfg.get("events").is_none_or(|v| js::truthy(Some(v))) {
            let sc = env.scenario_name();
            env.emit(
                "pvp_kill",
                json!({"character_id": akey, "victim_character_id": vkey, "scenario": sc, "bubble": 0, "zone": null, "mode": mode}),
            );
            self.say(
                env,
                "pvp_kill",
                json!({"killer": hexid(akey), "victim": hexid(vkey), "scenario": sc, "mode": mode}),
            );
        }
        if let Some(md) = self.medals.as_mut() {
            let got = md.feed(now, Some(akey), vkey);
            for (medal, who) in got {
                env.emit(
                    "crucible_medal",
                    json!({"character_id": who, "medal": medal, "mode": mode, "victim_character_id": vkey}),
                );
                self.say(
                    env,
                    "medal",
                    json!({"medal": medal, "character": hexid(who)}),
                );
            }
        }
    }

    /// the `_bounty_matches` wrapper: the summary, crucible_match_end per real player, the ratings update.
    /// `players`: (character id, team, kills, deaths, score) of the real players in the match; `team_scores` of the match.
    #[allow(clippy::too_many_arguments)]
    pub fn match_end(
        &mut self,
        players: &[(i64, i64, i64, i64, i64)],
        team_scores: &BTreeMap<i64, i64>,
        n_players: usize,
        mode: &str,
        row: i64,
        env: &mut dyn P8Env,
    ) -> Option<Value> {
        let best = team_scores.iter().max_by_key(|(t, s)| (**s, -**t));
        let (best_score, team) = best.map_or((0, None), |(t, s)| (*s, Some(*t)));
        let tied = team_scores.values().filter(|s| **s == best_score).count() > 1;
        let result = |t: i64| {
            if tied {
                "draw"
            } else if Some(t) == team {
                "win"
            } else {
                "loss"
            }
        };
        let mut results = Map::new();
        for p in players {
            results.insert(hexid(p.0), json!(result(p.1)));
        }
        self.say(
            env,
            "summary",
            json!({"results": results, "stats_hits": 0, "match_event": self.event, "mode": mode, "players": n_players}),
        );
        if self.cfg.get("events").is_none_or(|v| js::truthy(Some(v))) {
            let m = self.event.clone().unwrap_or_else(|| mode.to_string());
            for p in players {
                env.emit(
                    "crucible_match_end",
                    json!({"character_id": p.0, "mode": m, "result": result(p.1), "kills": p.2, "deaths": p.3, "score": p.4, "row": row}),
                );
            }
        }
        let bal = self.bal()?;
        let mut teams: Vec<(i64, Vec<String>)> = Vec::new();
        for p in players {
            match teams.iter_mut().find(|t| t.0 == p.1) {
                Some(t) => t.1.push(hexid(p.0)),
                None => teams.push((p.1, vec![hexid(p.0)])),
            }
        }
        if teams.len() < 2 {
            return None;
        }
        let scores: BTreeMap<i64, i64> = teams
            .iter()
            .map(|(t, _)| (*t, team_scores.get(t).copied().unwrap_or(0)))
            .collect();
        let k = bal.get("k").and_then(js::float).unwrap_or(24.0);
        let cur = self.ratings.clone();
        let new = elo_update(&cur, &teams, &scores, k);
        let mut changed = Map::new();
        for (i, v) in &new {
            let old = cur.get(i).copied();
            if old.is_none() || (v - old.unwrap_or(START_RATING)).abs() > 1e-9 {
                let a = old.unwrap_or(START_RATING);
                changed.insert(i.clone(), json!([py_round(a, 1), py_round(*v, 1)]));
            }
        }
        // the file keeps 2 decimals and the Python re-read it: later reads see the rounded values
        self.ratings = new
            .iter()
            .map(|(i, v)| (i.clone(), py_round(*v, 2)))
            .collect();
        let sc: Map<String, Value> = scores
            .iter()
            .map(|(t, s)| (t.to_string(), json!(s)))
            .collect();
        let ids: Vec<String> = changed.keys().cloned().collect();
        self.say(env, "ratings", json!({"changed": changed, "scores": sc}));
        // X6's writer takes only the entries this match set (a concurrent instance's players are not reverted)
        Some(json!({"ratings": self.ratings, "changed": ids}))
    }
}

// ---- fr5_fairplay_x360's match-end rewards (xdr_fr5_rewards, PF4 participation) ----------------------------------------------------

/// `rewards_config`: REWARD_DEFAULTS over `xdr_fr5_rewards` (known keys only); None when unset.
pub fn rewards_config(settings: &Map<String, Value>) -> Option<Map<String, Value>> {
    let v = settings.get("xdr_fr5_rewards")?;
    if !js::truthy(Some(v)) {
        return None;
    }
    let mut cfg = json!({"win": "crucible_win", "loss": "crucible_loss", "draw": "crucible_draw", "per_mode": true,
                         "tie_counts_as": "draw", "bonus": false, "gear": false, "after": 0, "participation": false})
    .as_object()
    .cloned()
    .unwrap_or_default();
    if let Some(o) = v.as_object() {
        for (k, x) in o {
            if cfg.contains_key(k) {
                cfg.insert(k.clone(), x.clone());
            }
        }
    }
    Some(cfg)
}

/// `participation_config`: PARTICIPATION_DEFAULTS over `participation` (known keys only); None when unset / false.
pub fn participation_config(cfg: &Map<String, Value>) -> Option<Map<String, Value>> {
    let v = cfg.get("participation")?;
    if !js::truthy(Some(v)) {
        return None;
    }
    let mut out = json!({"full": 0.5, "partial": 0.2, "floor": "main"})
        .as_object()
        .cloned()
        .unwrap_or_default();
    if let Some(o) = v.as_object() {
        for (k, x) in o {
            if out.contains_key(k) {
                out.insert(k.clone(), x.clone());
            }
        }
    }
    Some(out)
}

/// `participation`: {in_s, elapsed_s, time_share, score_share, share} of one player (`joined` None = from the start).
pub fn participation(started: f64, joined: Option<f64>, score: i64, top: i64, now: f64) -> Value {
    let started = if started != 0.0 { started } else { now };
    let elapsed = (now - started).max(1.0);
    let in_s = (now - joined.unwrap_or(started).max(started)).max(0.0);
    let time_share = (in_s / elapsed).min(1.0);
    let score_share = if top > 0 {
        (score as f64 / top as f64).min(1.0)
    } else {
        0.0
    };
    json!({"in_s": py_round(in_s, 1), "elapsed_s": py_round(elapsed, 1), "time_share": py_round(time_share, 3),
           "score_share": py_round(score_share, 3), "share": py_round(time_share.max(score_share), 3)})
}

/// `participation_tier`: "full" | "partial" | "floor"
pub fn participation_tier(pcfg: &Map<String, Value>, part: &Value) -> &'static str {
    let share = part.get("share").and_then(Value::as_f64).unwrap_or(0.0);
    let f = |k: &str, d: f64| pcfg.get(k).and_then(js::float).unwrap_or(d);
    if share >= f("full", 0.5) {
        "full"
    } else if share >= f("partial", 0.2) {
        "partial"
    } else {
        "floor"
    }
}

/// `reward_tables`: crucible_<mode>_<result> (per_mode) then crucible_<result>
pub fn reward_tables(cfg: &Map<String, Value>, mode: Option<&str>, result: &str) -> Vec<String> {
    let base = cfg
        .get(result)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut names = Vec::new();
    if let (true, Some(m)) = (
        js::truthy(cfg.get("per_mode")),
        mode.filter(|m| !m.is_empty()),
    ) {
        names.push(match base.strip_prefix("crucible_") {
            Some(rest) => format!("crucible_{m}_{rest}"),
            None => format!("{base}_{m}"),
        });
    }
    names.push(base);
    names
}

pub fn bonus_tables(mode: Option<&str>, result: &str) -> Vec<String> {
    let mut names = Vec::new();
    if let Some(m) = mode.filter(|m| !m.is_empty()) {
        names.push(format!("crucible_bonus_{m}_{result}"));
    }
    names.push(format!("crucible_bonus_{result}"));
    names
}

pub fn gear_tables(mode: Option<&str>, result: &str) -> Vec<String> {
    let mut names = Vec::new();
    if mode == Some("ironbanner") {
        names.push(format!("crucible_gear_ironbanner_{result}"));
    }
    names.push(format!("crucible_gear_{result}"));
    names
}

/// One player's line of the `_reward_plan`: the table names in preference order (`table` / `bonus` / `gear` = what the Python picked
/// against the loot file's tables; None = no table of the list exists, or the tier drops it).
#[derive(Clone, Debug, PartialEq)]
pub struct RewardLine {
    pub character: i64,
    pub result: String,
    pub tried: Vec<String>,
    pub table: Option<String>,
    pub bonus: Option<String>,
    pub bonus_tried: Vec<String>,
    pub gear: Option<String>,
    pub gear_tried: Vec<String>,
    pub tier: String,
}

/// `_reward_plan` (`known` = the loot file's tables, None = unknown: the first name is taken)
pub fn reward_plan(
    cfg: &Map<String, Value>,
    mode: Option<&str>,
    results: &[(i64, String)],
    known: Option<&BTreeSet<String>>,
    tiers: Option<&BTreeMap<i64, String>>,
) -> Vec<RewardLine> {
    let floor = participation_config(cfg)
        .and_then(|p| p.get("floor").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "main".into());
    let pick = |names: &[String]| {
        names
            .iter()
            .find(|n| known.is_none_or(|k| k.contains(*n)))
            .cloned()
    };
    results
        .iter()
        .map(|(cid, result)| {
            let tier = tiers
                .and_then(|t| t.get(cid))
                .cloned()
                .unwrap_or_else(|| "full".into());
            let tried = reward_tables(cfg, mode, result);
            let mut table = pick(&tried);
            let bonus_tried = if js::truthy(cfg.get("bonus")) && tier != "floor" {
                bonus_tables(mode, result)
            } else {
                Vec::new()
            };
            let gear_tried = if js::truthy(cfg.get("gear")) && tier == "full" {
                gear_tables(mode, result)
            } else {
                Vec::new()
            };
            if tier == "floor" && floor == "none" {
                table = None;
            }
            RewardLine {
                character: *cid,
                result: result.clone(),
                table,
                bonus: pick(&bonus_tried),
                bonus_tried,
                gear: pick(&gear_tried),
                gear_tried,
                tried,
                tier,
            }
        })
        .collect()
}
