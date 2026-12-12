//! ML Spinmetal nodes and loot chests in Patrol the Moon (XeniaDestiny/server/handlers/moon_loot_x360.py, setting `xdr_moon_loot`), the
//! instance's half. In moon_patrols_1 only:
//!
//! * nodes / chests: at a member's bubble entry (BubbleEntered, once per bubble change) of a bubble of `data` (moon_nodes.json) the coil
//!   slots (unless the daily node limit is reached) and `per_bubble` / `mc_per_bubble` chest slots not opened today go on (object rows,
//!   a new generation per member, as a run-time beat "moon_loot:enter:<b>");
//! * the client's [661, N] incident: the opened object's own origin (payload bit 396, three f32) names the slot (a variant within 0.75 m):
//!   a coil pays `nodes.table` (`per_day`) and comes back `respawn_s` later; a chest pays `table` / `table_mc` once per slot per day, at
//!   most `per_day`; no slot there = a golden chest, its `tables` once per chest position per week;
//! * elite: a unit kill in a Moon scenario (`elite.scenarios` prefixes) of a yellow-bar unit (label suffix or the squad census of
//!   moon_elites.json) by the player the payload names as the killer rolls `chance` for `elite.table`.
//!
//! The per-character record (items state "moon_loot": day, nodes, chests, opened, gold) is the WorldServer's: it hands it to the instance
//! as the command "moon_loot_state" [character_id, json] (at the join and after each pay); the instance applies the Python's limits on that
//! copy and publishes "moon_loot_pay" {character_id, kind, slot, tables, beat, state} - the world posts the tables and stores `state`
//! (X2's split, board 07:11Z). Log note `moon_loot`. The chest draw and the elite roll use the instance's seeded Rng (the Python's
//! unseeded module RNG).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use frontier_instance::{Feature, InstanceApi, InstanceEvent, LinkId, LogNote, Millis, SlotKey};
use serde_json::{json, Map, Value};

use crate::bus::{Orders, RunBeat, UnitKilled, RUN_BEAT, SENSE, UNIT_KILLED};
use crate::cosmo::custom_event;
use crate::json as js;
use crate::rng::Rng;
use crate::slots::{key_text, slot_key};
use crate::vault_enc::slot_json;

pub const DEFAULT_DATA: &str = "../XeniaDestiny/server/moon_loot/moon_nodes.json";
pub const DEFAULT_ELITES: &str = "../XeniaDestiny/server/moon_loot/moon_elites.json";
const YELLOW: [&str; 3] = ["_major", "_elite", "_ultra"];

/// moon_loot_x360.DEFAULTS
pub fn defaults() -> Map<String, Value> {
    json!({
        "scenario": "moon_patrols_1",
        "nodes": {"enabled": true, "table": "moon_spinmetal_node", "per_day": 30, "respawn_s": 240},
        "chests": {"enabled": true, "table": "moon_chest", "table_mc": "moon_chest_mc", "per_bubble": 2, "mc_per_bubble": 1, "per_day": 12},
        "golden": {"enabled": true, "incident": 661, "tables": ["moon_gold_chest", "moon_gold_chest_spin"]},
        "elite": {"enabled": true, "chance": 0.05, "table": "moon_elite_spinmetal", "scenarios": ["moon_", "act_moon_"]},
        "reset_hour_utc": 17,
    })
    .as_object()
    .cloned()
    .unwrap_or_default()
}

/// `config(raw)` while `enabled`, else None.
pub fn config(settings: &Map<String, Value>) -> Option<Map<String, Value>> {
    let raw = settings.get("xdr_moon_loot")?.as_object()?;
    if !js::truthy(raw.get("enabled")) {
        return None;
    }
    let mut cfg = defaults();
    for (k, v) in raw {
        match (cfg.get_mut(k), v) {
            (Some(Value::Object(base)), Value::Object(o)) => base.extend(o.clone()),
            _ => {
                cfg.insert(k.clone(), v.clone());
            }
        }
    }
    Some(cfg)
}

/// The data / elites paths (the content store reads them once).
pub fn paths(settings: &Map<String, Value>) -> Option<(String, String)> {
    let cfg = config(settings)?;
    let data = cfg
        .get("data")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_DATA)
        .to_string();
    let elites = cfg
        .get("elite")
        .and_then(|e| e.get("data"))
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_ELITES)
        .to_string();
    Some((data, elites))
}

fn sub<'a>(cfg: &'a Map<String, Value>, k: &str) -> &'a Map<String, Value> {
    static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
    cfg.get(k)
        .and_then(Value::as_object)
        .unwrap_or_else(|| EMPTY.get_or_init(Map::new))
}

fn on(m: &Map<String, Value>) -> bool {
    js::truthy(m.get("enabled"))
}

fn int(m: &Map<String, Value>, k: &str, d: i64) -> i64 {
    m.get(k).and_then(js::int).unwrap_or(d)
}

/// `daily_reset(now, hour)`
pub fn daily_reset(now: f64, hour: i64) -> i64 {
    crate::wall::daily_reset(now, hour)
}

/// `weekly_reset(now, hour)`: Tuesday hour:00 UTC at or before now
pub fn weekly_reset(now: f64, hour: i64) -> i64 {
    let t = now.floor() as i64;
    let day = t.div_euclid(86400);
    let weekday = (day + 3).rem_euclid(7); // 1970-01-01 was a Thursday: Monday = 0
    let back = (weekday - 1).rem_euclid(7);
    let mut r = (day - back) * 86400 + hour * 3600;
    if r > t {
        r -= 7 * 86400;
    }
    r
}

/// One slot of the data file.
#[derive(Clone, Debug)]
pub struct SlotRec {
    pub kind: String,
    pub variants: Vec<[f64; 3]>,
}

/// `load_data`: bubble -> slot -> record
pub fn load_data(doc: &Value) -> BTreeMap<u8, BTreeMap<SlotKey, SlotRec>> {
    let mut out = BTreeMap::new();
    for (b, slots) in doc
        .get("bubbles")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let Some(b) = b.parse::<u8>().ok() else {
            continue;
        };
        let m: &mut BTreeMap<SlotKey, SlotRec> = out.entry(b).or_default();
        for (text, rec) in slots.as_object().into_iter().flatten() {
            let Some(k) = slot_key(&json!(text)) else {
                continue;
            };
            let kind = rec
                .get("kind")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if rec
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .starts_with("coils_")
                    {
                        "node".into()
                    } else {
                        "chest".into()
                    }
                });
            let variants = rec
                .get("variants")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| {
                    let a = v.as_array()?;
                    Some([
                        js::float(a.first()?)?,
                        js::float(a.get(1)?)?,
                        js::float(a.get(2)?)?,
                    ])
                })
                .collect();
            m.insert(k, SlotRec { kind, variants });
        }
    }
    out
}

/// `payload_position(data, bit=396)`: three big-endian f32 at that bit, None when short or not a position.
pub fn payload_position(data: &[u8], bit: usize) -> Option<[f64; 3]> {
    let n = data.len() * 8;
    if n < bit + 96 {
        return None;
    }
    let get = |o: usize| -> u32 {
        let mut w = 0u32;
        for i in 0..32 {
            let b = o + i;
            let bit = (data[b / 8] >> (7 - (b % 8))) & 1;
            w = (w << 1) | bit as u32;
        }
        w
    };
    let mut out = [0.0; 3];
    for (i, o) in [bit, bit + 32, bit + 64].into_iter().enumerate() {
        let f = f32::from_bits(get(o)) as f64;
        if f.is_nan() || f.abs() > 20000.0 {
            return None;
        }
        out[i] = f;
    }
    Some(out)
}

/// `find_slot(pos, tol)`: the slot whose placement variant lies within tol m (the nearest) -> (bubble, key, kind)
pub fn find_slot(
    data: &BTreeMap<u8, BTreeMap<SlotKey, SlotRec>>,
    pos: [f64; 3],
    tol: f64,
) -> Option<(u8, SlotKey, String)> {
    let mut best: Option<(u8, SlotKey, String, f64)> = None;
    for (b, slots) in data {
        for (k, rec) in slots {
            for v in &rec.variants {
                let d =
                    ((v[0] - pos[0]).powi(2) + (v[1] - pos[1]).powi(2) + (v[2] - pos[2]).powi(2))
                        .sqrt();
                if d <= tol && best.as_ref().is_none_or(|x| d < x.3) {
                    best = Some((*b, *k, rec.kind.clone(), d));
                }
            }
        }
    }
    best.map(|(b, k, kind, _)| (b, k, kind))
}

/// `yellow_bar(label, slot)` with the squad census -> (yellow, why)
pub fn yellow_bar(elites: &Value, label: Option<&str>, slot: Option<&str>) -> (bool, String) {
    if let Some(l) = label {
        if YELLOW.iter().any(|s| l.ends_with(s)) {
            return (true, "label suffix".into());
        }
    }
    let squad = slot
        .and_then(|s| elites.get("squads").and_then(|q| q.get(s)))
        .and_then(Value::as_object);
    if let Some(sq) = squad {
        if !sq.is_empty() && sq.values().all(|c| c == "yellow") {
            return (true, "squad census: every unit yellow".into());
        }
    }
    let Some(label) = label else {
        let mixed = squad.is_some_and(|sq| sq.values().any(|c| c == "yellow"));
        return (
            false,
            if mixed {
                "squad census: mixed, unknown unit label"
            } else {
                "no known unit label"
            }
            .into(),
        );
    };
    if slot.is_none() {
        return (false, "base label, no squad claimed the kill".into());
    }
    let Some(sq) = squad else {
        return (false, "base label, a squad the census does not list".into());
    };
    match sq.get(label).and_then(Value::as_str) {
        None => (
            false,
            format!(
                "the claimed squad holds no {label} (the kill paired with another squad's fall)"
            ),
        ),
        Some(c) => (c == "yellow", format!("squad census: {c}")),
    }
}

/// `char_state(char, cfg)` on the character's moon_loot record (updated in place): the day rolled over, yesterday's chests open again.
pub fn char_state(st: &mut Map<String, Value>, now: f64, cfg: &Map<String, Value>) {
    let day = daily_reset(now, int(cfg, "reset_hour_utc", 17));
    if st.get("day").and_then(js::int) != Some(day) {
        st.insert("day".into(), json!(day));
        st.insert("nodes".into(), json!(0));
        st.insert("chests".into(), json!(0));
    }
    let opened: Map<String, Value> = st
        .get("opened")
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .filter(|(_, v)| js::int(v) == Some(day))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    st.insert("opened".into(), Value::Object(opened));
    if !st.get("gold").is_some_and(Value::is_object) {
        st.insert("gold".into(), json!({}));
    }
}

/// the golden chest's key: "<scenario>:pos:x,y,z" (the position rounded half-even, as Python's round) or "<scenario>:ints-a-b"
pub fn golden_key(scenario: &str, pos: Option<[f64; 3]>, ints: &[i64]) -> String {
    let k = match pos {
        Some(p) => format!(
            "pos:{},{},{}",
            p[0].round_ties_even() as i64,
            p[1].round_ties_even() as i64,
            p[2].round_ties_even() as i64
        ),
        None => format!(
            "ints-{}",
            ints.iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join("-")
        ),
    };
    format!("{scenario}:{k}")
}

/// A pay decision (`pay_node`, `pay_chest`, the golden chest): -> Ok(tables, slot / chest key) or Err(what = capped | locked)
pub fn pay(
    st: &mut Map<String, Value>,
    cfg: &Map<String, Value>,
    kind: &str,
    key: &str,
    week: i64,
) -> Result<Vec<String>, &'static str> {
    let n = |st: &Map<String, Value>, k: &str| st.get(k).and_then(js::int).unwrap_or(0);
    match kind {
        "node" => {
            let nc = sub(cfg, "nodes");
            if n(st, "nodes") >= int(nc, "per_day", 30) {
                return Err("capped");
            }
            st.insert("nodes".into(), json!(n(st, "nodes") + 1));
            Ok(vec![nc
                .get("table")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()])
        }
        "chest" | "chest_mc" => {
            let cc = sub(cfg, "chests");
            if st.get("opened").and_then(|o| o.get(key)).is_some() {
                return Err("locked");
            }
            if n(st, "chests") >= int(cc, "per_day", 12) {
                return Err("capped");
            }
            st.insert("chests".into(), json!(n(st, "chests") + 1));
            let day = st.get("day").cloned().unwrap_or(Value::Null);
            if let Some(o) = st.get_mut("opened").and_then(Value::as_object_mut) {
                o.insert(key.to_string(), day);
            }
            let t = if kind == "chest_mc" {
                "table_mc"
            } else {
                "table"
            };
            Ok(vec![cc
                .get(t)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()])
        }
        _ => {
            let gold = st.get("gold").and_then(|g| g.get(key)).and_then(js::int);
            if gold == Some(week) {
                return Err("locked");
            }
            if let Some(o) = st.get_mut("gold").and_then(Value::as_object_mut) {
                o.insert(key.to_string(), json!(week));
            }
            Ok(sub(cfg, "golden")
                .get("tables")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect())
        }
    }
}

#[derive(Default)]
struct LinkState {
    last_bubble: Option<u8>,
    active: BTreeMap<SlotKey, String>,
    gen: BTreeMap<SlotKey, i64>,
    consumed: BTreeSet<SlotKey>,
}

pub struct MoonLoot {
    cfg: Map<String, Value>,
    data: Arc<BTreeMap<u8, BTreeMap<SlotKey, SlotRec>>>,
    elites: Arc<Value>,
    scenario: String,
    in_moon_patrol: bool,
    states: BTreeMap<i64, Map<String, Value>>,
    links: BTreeMap<LinkId, LinkState>,
    orders: Orders,
    sense_gen: BTreeMap<SlotKey, i64>,
    rng: Rng,
}

/// The feature when `xdr_moon_loot` is on and this is a Moon scenario (the patrol for nodes / chests, any elite scenario).
pub fn feature(
    settings: &Map<String, Value>,
    scenario: &str,
    data: Option<Arc<Value>>,
    elites: Option<Arc<Value>>,
    seed: u64,
) -> Option<MoonLoot> {
    let cfg = config(settings)?;
    let base = scenario
        .split('@')
        .next()
        .unwrap_or("")
        .split('#')
        .next()
        .unwrap_or("")
        .to_string();
    let in_patrol = cfg.get("scenario").and_then(Value::as_str) == Some(base.as_str());
    let elite_prefixes: Vec<String> = sub(&cfg, "elite")
        .get("scenarios")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(str::to_string))
        .collect();
    if !in_patrol && !elite_prefixes.iter().any(|p| base.starts_with(p.as_str())) {
        return None;
    }
    Some(MoonLoot {
        data: Arc::new(data.map(|d| load_data(&d)).unwrap_or_default()),
        elites: elites.unwrap_or_else(|| Arc::new(json!({}))),
        scenario: base,
        in_moon_patrol: in_patrol,
        cfg,
        states: BTreeMap::new(),
        links: BTreeMap::new(),
        orders: Orders::default(),
        sense_gen: BTreeMap::new(),
        rng: Rng::new(seed ^ 0x300D_1007),
    })
}

impl MoonLoot {
    fn now_s(api: &InstanceApi<'_>) -> f64 {
        api.view().wall_ms() as f64 / 1000.0
    }

    fn state(&mut self, cid: i64, now: f64) -> &mut Map<String, Value> {
        let st = self.states.entry(cid).or_default();
        char_state(st, now, &self.cfg);
        st
    }

    fn row(&mut self, link: LinkId, k: SlotKey) -> Value {
        let known = self
            .orders
            .generation(&k)
            .unwrap_or(0)
            .max(self.sense_gen.get(&k).copied().unwrap_or(0));
        let ls = self.links.entry(link).or_default();
        let g = ls.gen.get(&k).copied().unwrap_or(0).max(known) + 1;
        ls.gen.insert(k, g);
        json!({"slot": slot_json(&k), "auth": "808007D9", "has_sense": true, "builder": "object",
               "args": {"exists": true, "generation": g}})
    }

    fn run_beat(
        api: &mut InstanceApi<'_>,
        name: String,
        rows: Vec<Value>,
        delay_ms: Millis,
        see: String,
    ) {
        api.raise_any(
            RUN_BEAT,
            Arc::new(RunBeat {
                name,
                rows,
                delay_ms,
                why: "moon_loot".into(),
                see: Some(see),
                extra: None,
            }),
        );
    }

    /// `choose` + `place`
    fn place(&mut self, link: LinkId, bubble: u8, api: &mut InstanceApi<'_>) {
        let now = Self::now_s(api);
        let cid = api.view().member(link).map(|m| m.identity.character_id);
        let Some(slots) = self.data.get(&bubble).cloned() else {
            return;
        };
        let (nodes, opened) = match cid {
            Some(c) => {
                let st = self.state(c, now);
                (
                    st.get("nodes").and_then(js::int).unwrap_or(0),
                    st.get("opened")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default(),
                )
            }
            None => (0, Map::new()),
        };
        let mut want: Vec<(SlotKey, String)> = Vec::new();
        let nc = sub(&self.cfg, "nodes").clone();
        if on(&nc) && nodes < int(&nc, "per_day", 30) {
            want.extend(
                slots
                    .iter()
                    .filter(|(_, r)| r.kind == "node")
                    .map(|(k, _)| (*k, "node".to_string())),
            );
        }
        let cc = sub(&self.cfg, "chests").clone();
        let chests = cid
            .and_then(|c| self.states.get(&c))
            .and_then(|s| s.get("chests"))
            .and_then(js::int)
            .unwrap_or(0);
        if on(&cc) && chests < int(&cc, "per_day", 12) {
            for (kind, n) in [
                ("chest", int(&cc, "per_bubble", 2)),
                ("chest_mc", int(&cc, "mc_per_bubble", 1)),
            ] {
                let free: Vec<SlotKey> = slots
                    .iter()
                    .filter(|(k, r)| r.kind == kind && !opened.contains_key(&key_text(k)))
                    .map(|(k, _)| *k)
                    .collect();
                let picks = self
                    .rng
                    .sample(free.len(), (n.max(0) as usize).min(free.len()));
                let mut chosen: Vec<SlotKey> = picks.into_iter().map(|i| free[i]).collect();
                chosen.sort();
                want.extend(chosen.into_iter().map(|k| (k, kind.to_string())));
            }
        }
        let rows: Vec<Value> = want.iter().map(|(k, _)| self.row(link, *k)).collect();
        let ls = self.links.entry(link).or_default();
        for (k, kind) in &want {
            ls.active.insert(*k, kind.clone());
        }
        let n = rows.len();
        if n > 0 {
            Self::run_beat(
                api,
                format!("moon_loot:enter:{bubble}"),
                rows,
                0,
                format!("moon_loot: {n} object row(s) of bubble {bubble} (nodes and chests on)"),
            );
        }
        let mut line = LogNote::new("moon_loot")
            .s("what", "placed")
            .i("bubble", bubble as i64)
            .i("rows", n as i64)
            .at(link);
        if let Some(c) = cid {
            line = line.i("character_id", c);
        }
        api.log(line);
    }

    fn publish_pay(
        &self,
        api: &mut InstanceApi<'_>,
        cid: i64,
        kind: &str,
        key: &str,
        tables: &[String],
        beat: &str,
    ) {
        api.publish(custom_event(
            "moon_loot_pay",
            json!({"character_id": cid, "kind": kind, "slot": key, "tables": tables, "beat": beat,
                   "state": self.states.get(&cid)}),
        ));
    }

    /// `incident(engine, cfg, detail)` for a [661, N]
    fn incident(&mut self, link: LinkId, ints: &[i64], data: &[u8], api: &mut InstanceApi<'_>) {
        let Some(cid) = api.view().member(link).map(|m| m.identity.character_id) else {
            api.log(LogNote::new("moon_loot").s("what", "no_character").at(link));
            return;
        };
        let now = Self::now_s(api);
        let pos = payload_position(data, 396);
        let hit = pos.and_then(|p| find_slot(&self.data, p, 0.75));
        self.state(cid, now);
        let week = weekly_reset(now, int(&self.cfg, "reset_hour_utc", 17));
        let (kind, key, bubble) = match &hit {
            Some((b, k, kind)) => {
                let ls = self.links.entry(link).or_default();
                let was = ls.active.remove(k).is_some();
                ls.consumed.insert(*k);
                (kind.clone(), key_text(k), Some((*b, *k, was)))
            }
            None => {
                let scen = self
                    .cfg
                    .get("scenario")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                ("golden".to_string(), golden_key(&scen, pos, ints), None)
            }
        };
        let block = match kind.as_str() {
            "node" => "nodes",
            "golden" => "golden",
            _ => "chests",
        };
        if !on(sub(&self.cfg, block)) {
            return;
        }
        let cfg = self.cfg.clone();
        let st = self.states.entry(cid).or_default();
        let res = pay(st, &cfg, &kind, &key, week);
        match res {
            Err(what) => {
                api.log(
                    LogNote::new("moon_loot")
                        .s("what", what)
                        .s("kind", kind.clone())
                        .s("slot", key.clone())
                        .i("character_id", cid)
                        .at(link),
                );
            }
            Ok(tables) => {
                let beat = match kind.as_str() {
                    "node" => "moon_loot_node",
                    "golden" => "moon_loot_golden",
                    _ => "moon_loot_chest",
                };
                self.publish_pay(api, cid, &kind, &key, &tables, beat);
                api.log(
                    LogNote::new("moon_loot")
                        .s(
                            "what",
                            if kind == "chest_mc" {
                                "chest"
                            } else {
                                kind.as_str()
                            },
                        )
                        .b("paid", true)
                        .s("slot", key.clone())
                        .i("character_id", cid)
                        .at(link),
                );
            }
        }
        // a coil comes back respawn_s later (another variant) while the daily limit is not reached
        if let (Some((b, k, true)), "node") = (bubble, kind.as_str()) {
            let nodes = self
                .states
                .get(&cid)
                .and_then(|s| s.get("nodes"))
                .and_then(js::int)
                .unwrap_or(0);
            let nc = sub(&self.cfg, "nodes").clone();
            let respawn = nc.get("respawn_s").and_then(js::float).filter(|s| *s > 0.0);
            if let (Some(s), true) = (respawn, nodes < int(&nc, "per_day", 30)) {
                let row = self.row(link, k);
                self.links
                    .entry(link)
                    .or_default()
                    .active
                    .insert(k, "node".into());
                Self::run_beat(
                    api,
                    format!("moon_loot:respawn:{}", key_text(&k)),
                    vec![row],
                    js::ms(s),
                    format!("moon_loot: coil {} back (bubble {b})", key_text(&k)),
                );
                api.log(
                    LogNote::new("moon_loot")
                        .s("what", "respawn")
                        .s("slot", key_text(&k)),
                );
            }
        }
    }

    /// `on_kill`: the elite roll
    fn on_kill(&mut self, k: &UnitKilled, api: &mut InstanceApi<'_>) {
        let ec = sub(&self.cfg, "elite").clone();
        if !on(&ec) {
            return;
        }
        let prefixes: Vec<&str> = ec
            .get("scenarios")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !prefixes.iter().any(|p| self.scenario.starts_with(p)) {
            return;
        }
        let Some(owner) = k.character.filter(|o| k.killer == Some(*o)) else {
            return;
        };
        let label = k.victim.and_then(crate::combat::unit_label).map(|l| l.0);
        let slot = k.slot.as_ref().map(key_text);
        let (yellow, why) = yellow_bar(&self.elites, label.as_deref(), slot.as_deref());
        if !yellow {
            if why.starts_with("squad census: mixed") {
                api.log(
                    LogNote::new("moon_loot")
                        .s("what", "elite_unsure")
                        .s("rule", why)
                        .i("character_id", owner),
                );
            }
            return;
        }
        let roll = self.rng.random();
        let paid = roll < ec.get("chance").and_then(js::float).unwrap_or(0.05);
        if paid {
            let table = ec
                .get("table")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.publish_pay(
                api,
                owner,
                "elite",
                slot.as_deref().unwrap_or(""),
                &[table],
                "moon_loot_elite",
            );
        }
        api.log(
            LogNote::new("moon_loot")
                .s("what", "elite")
                .b("paid", paid)
                .s("rule", why)
                .i("character_id", owner),
        );
    }
}

impl Feature for MoonLoot {
    fn name(&self) -> &'static str {
        "moon_loot"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::RowsSent { rows, .. } => {
                for r in rows.iter() {
                    self.orders.note(r);
                }
            }
            InstanceEvent::Command { name, args } if name == "moon_loot_state" => {
                if let Some(c) = args.first().and_then(|s| js::int_text(s)) {
                    let st = args
                        .get(1)
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .and_then(|v| v.as_object().cloned())
                        .unwrap_or_default();
                    self.states.insert(c, st);
                }
            }
            InstanceEvent::BubbleEntered { link, bubble, .. } if self.in_moon_patrol => {
                let ls = self.links.entry(*link).or_default();
                if ls.last_bubble != Some(*bubble) {
                    ls.last_bubble = Some(*bubble);
                    if self.data.contains_key(bubble) {
                        self.place(*link, *bubble, api);
                    }
                }
            }
            InstanceEvent::Incident { link, incident } if self.in_moon_patrol => {
                let n = sub(&self.cfg, "golden")
                    .get("incident")
                    .and_then(js::int)
                    .unwrap_or(661);
                for record in &incident.records {
                    let ints: Vec<i64> = record.iter().map(|v| *v as i64).collect();
                    if ints.contains(&n) {
                        self.incident(*link, &ints, &incident.data, api);
                    }
                }
            }
            InstanceEvent::Custom { .. } => {
                if let Some((UNIT_KILLED, k)) = ev.payload::<UnitKilled>() {
                    let k = k.clone();
                    self.on_kill(&k, api);
                } else if let Some((SENSE, ch)) = ev.payload::<crate::bus::SenseChange>() {
                    if let Some(g) = ch.after.get(&0) {
                        self.sense_gen.insert(ch.key, *g as i64);
                    }
                    // `consumed`: an object of ours reported exists 1 -> 0 (bookkeeping only; the incident pays)
                    if ch.key.kind == 4 && self.in_moon_patrol {
                        let gone = ch.after.get(&4) == Some(&0.0)
                            && ch.before.get(&4).is_some_and(|v| *v != 0.0);
                        if gone {
                            for (l, ls) in self.links.iter_mut() {
                                if let Some(kind) = ls.active.remove(&ch.key) {
                                    api.log(
                                        LogNote::new("moon_loot")
                                            .s("what", "sense_consumed")
                                            .s("slot", key_text(&ch.key))
                                            .s("kind", kind)
                                            .b("paid_by_incident", ls.consumed.contains(&ch.key))
                                            .at(*l),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}
