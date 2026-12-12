//! NF-LOOT the Nightfall's completion reward (XeniaDestiny/server/handlers/nightfall_loot_x360.py; X6, NOTES_X6 X6-6): every member of
//! the instance at a Nightfall completion gets two independent rolls, a legendary and an exotic engram of the decodable second set;
//! the character's FIRST completion of the weekly reset rolls `first` (100 % / 50 %), later ones `later` (10 % / 5 %).
//!
//! ```text
//! frontier-features nightfall.rs (X5): "nightfall_complete" {character_ids, row, scenario, beat, host_id}, once per instance
//!   -> WorldService: NightfallLoot::award (the week / count per character, the rolls, the engrams written to the record as owed)
//!   -> a Tick for each member -> Session::tick -> deliver on the member's own world link (the engram's bucket through the prod
//!      add_item chain, else LOST ITEMS with the item's equip slot, else retry after retry_s); the delivery written to the record.
//! ```
//! The record: nightfall_loot<world>.json beside the account file (raid_first's rule) = {characters {id: {week, count, total, last_utc}},
//! owed [...], history [...]}. One [`NightfallLoot`] per process (the module's STATE).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Map, Value as Json};

use crate::config::{int_of, truthy};
use crate::pyrandom::PyRandom;

pub const NOTE: &str = "nightfall_loot";
pub const NIGHTFALL_ROWS: [i64; 13] =
    [10, 11, 12, 356, 359, 362, 365, 368, 371, 374, 377, 380, 383];
const COMMENT: &str = "NF-LOOT (XeniaDestiny/server/handlers/nightfall_loot_x360.py): each character's Nightfall completions this week and the engrams owed; never edited by hand";

/// `config(raw)`: DEFAULTS under `xdr_nightfall_loot` ("first" / "later" merged key by key); None while absent / not enabled, or
/// with an unknown reset (the Python's ValueError: logged, off).
pub fn config(raw: Option<&Json>) -> Option<Map<String, Json>> {
    let raw = raw?.as_object()?;
    if !raw.get("enabled").is_some_and(truthy) {
        return None;
    }
    let mut c = json!({"enabled": false, "rows": NIGHTFALL_ROWS, "beats": ["lr_end_post"], "reset": "weekly", "reset_hour_utc": 17,
                       "first": {"legendary": 100.0, "exotic": 50.0}, "later": {"legendary": 10.0, "exotic": 5.0}, "kind": "any",
                       "second_set": true, "stage": null, "lost_bucket": 20, "retry_s": 60.0, "history": 400, "state_file": null,
                       "seed": null})
    .as_object()
    .cloned()
    .unwrap_or_default();
    for (k, v) in raw {
        if v.is_null() && !["stage", "seed", "state_file"].contains(&k.as_str()) {
            continue;
        }
        match (k.as_str(), v, c.get_mut(k)) {
            ("first" | "later", Json::Object(o), Some(Json::Object(cur))) => {
                for (a, b) in o {
                    cur.insert(a.clone(), b.clone());
                }
            }
            _ => {
                c.insert(k.clone(), v.clone());
            }
        }
    }
    if !matches!(
        c.get("reset").and_then(Json::as_str),
        Some("weekly" | "never")
    ) {
        return None;
    }
    Some(c)
}

/// `weekly_reset`: Tuesday hour:00 UTC at or before `now`.
pub fn weekly_reset(now: f64, hour: i64) -> i64 {
    let secs = now.floor() as i64;
    let day = secs.div_euclid(86_400);
    let weekday = (day + 3).rem_euclid(7); // 1970-01-01 was a Thursday; Monday = 0
    let back = (weekday - 1).rem_euclid(7);
    let mut r = (day - back) * 86_400 + hour * 3600;
    if r > secs {
        r -= 7 * 86_400;
    }
    r
}

/// `week_key`
pub fn week_key(c: &Map<String, Json>, now: f64) -> i64 {
    if c.get("reset").and_then(Json::as_str) == Some("weekly") {
        weekly_reset(now, c.get("reset_hour_utc").and_then(int_of).unwrap_or(17))
    } else {
        0
    }
}

/// `record_path` (raid_first's rule with the stem nightfall_loot).
pub fn record_path(
    c: &Map<String, Json>,
    settings: &Map<String, Json>,
    default_accounts: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(p) = c.get("state_file").filter(|v| truthy(v)) {
        return Some(PathBuf::from(
            p.as_str().map_or_else(|| p.to_string(), str::to_string),
        ));
    }
    let rf = crate::raid_first::RaidFirstCfg {
        item: 0,
        raids: None,
        lost_bucket: 20,
        retry_s: 60.0,
        state_file: None,
        raw: Map::new(),
    };
    let p = crate::raid_first::record_path(&rf, settings, default_accounts)?;
    let name = p
        .file_name()?
        .to_string_lossy()
        .replacen("raid_first", "nightfall_loot", 1);
    Some(p.with_file_name(name))
}

fn empty() -> Map<String, Json> {
    json!({"characters": {}, "owed": [], "history": []})
        .as_object()
        .cloned()
        .unwrap_or_default()
}

/// `load`: a missing file = an empty record; an unreadable one is an error.
pub fn load(path: Option<&Path>) -> Result<Map<String, Json>, String> {
    let Some(path) = path.filter(|p| p.exists()) else {
        return Ok(empty());
    };
    let text = std::fs::read(path).map_err(|e| format!("OSError: {e}"))?;
    let doc: Json = serde_json::from_slice(&text).map_err(|e| format!("JSONDecodeError: {e}"))?;
    match doc {
        Json::Object(mut m)
            if m.get("characters").is_some_and(Json::is_object)
                && m.get("owed").is_some_and(Json::is_array) =>
        {
            m.entry("history").or_insert_with(|| json!([]));
            Ok(m)
        }
        _ => Err(format!(
            "ValueError: {}: no characters / owed",
            path.display()
        )),
    }
}

fn save(path: &Path, doc: &mut Map<String, Json>) -> Result<(), String> {
    doc.insert("_comment".into(), json!(COMMENT));
    let bytes = frontier_shell::store::to_json_indent1(&Json::Object(doc.clone()));
    frontier_shell::store::write_json_atomic(path, &bytes, false)
        .map_err(|e| format!("OSError: {e}"))
}

/// `roll`: the two independent rolls -> [(tier, engram index, kind)].
pub fn roll(
    c: &Map<String, Json>,
    first: bool,
    rng: &mut PyRandom,
    kinds: &BTreeMap<String, Vec<String>>,
) -> Vec<(String, i64, String)> {
    let odds = c
        .get(if first { "first" } else { "later" })
        .cloned()
        .unwrap_or(Json::Null);
    let kind = c
        .get("kind")
        .filter(|k| truthy(k))
        .cloned()
        .unwrap_or(json!("any"));
    let second = c.get("second_set").is_none_or(truthy);
    let mut out = Vec::new();
    for tier in ["legendary", "exotic"] {
        let chance = odds.get(tier).and_then(Json::as_f64).unwrap_or(0.0);
        let r = rng.random() * 100.0;
        if r < chance {
            if let Some((index, k)) = crate::loot::engram_index(tier, &kind, rng, second, kinds) {
                out.push((tier.to_string(), index, k));
            }
        }
    }
    out
}

#[derive(Default)]
struct State {
    cfg: Option<Map<String, Json>>,
    path: Option<PathBuf>,
    loaded: Option<Option<PathBuf>>,
    doc: Option<Map<String, Json>>,
    bad: Option<String>,
    installed: bool,
    retry: BTreeMap<i64, f64>,
    rng: Option<PyRandom>,
    serial: u64,
}

pub type Line = Map<String, Json>;

fn line(v: Json) -> Line {
    let mut m = v.as_object().cloned().unwrap_or_default();
    m.retain(|_, v| !v.is_null());
    m
}

/// The process's Nightfall reward state.
#[derive(Default)]
pub struct NightfallLoot {
    state: Mutex<State>,
}

impl NightfallLoot {
    pub fn new() -> NightfallLoot {
        NightfallLoot::default()
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `install(settings)`: the configuration of the newest settings; a new record path (or an unread record) reloads it.
    pub fn configure(
        &self,
        settings: &Map<String, Json>,
        default_accounts: Option<&Path>,
    ) -> Vec<Line> {
        let mut out = Vec::new();
        let c = config(settings.get("xdr_nightfall_loot"));
        let mut st = self.st();
        if let (Some(new), Some(old)) = (&c, &st.cfg) {
            if new.get("seed") != old.get("seed") {
                st.rng = None;
            }
        }
        st.cfg = c.clone();
        let Some(c) = c else { return out };
        let path = record_path(&c, settings, default_accounts);
        if Some(&path) != st.loaded.as_ref() || st.doc.is_none() {
            st.path = path.clone();
            match load(path.as_deref()) {
                Ok(d) => {
                    st.doc = Some(d);
                    st.bad = None;
                    st.loaded = Some(path);
                }
                Err(e) => {
                    out.push(line(json!({"error": format!("record {} unreadable at install ({e}): no Nightfall engram is given or delivered until it reads",
                                                          path.as_deref().map(|p| p.display().to_string()).unwrap_or_default())})));
                    st.doc = None;
                    st.bad = Some(e);
                }
            }
        }
        if !st.installed {
            st.installed = true;
            let owed = st
                .doc
                .as_ref()
                .and_then(|d| d.get("owed"))
                .and_then(Json::as_array)
                .map_or(0, Vec::len);
            out.push(line(json!({"installed": true, "config": c, "record": st.path.as_ref().map(|p| p.display().to_string()),
                                  "owed": if owed == 0 { Json::Null } else { json!(owed) }})));
        }
        out
    }

    fn persist(st: &mut State, why: &str, lines: &mut Vec<Line>) -> Option<String> {
        let path = st.path.clone()?;
        let doc = st.doc.as_mut()?;
        match save(&path, doc) {
            Ok(()) => Some(path.display().to_string()),
            Err(e) => {
                lines.push(line(json!({"error": format!("record {} not written at {why} ({e})", path.display())})));
                None
            }
        }
    }

    /// `award(ev)` at unix time `now` -> ({character: [owed entries]}, the log lines).
    /// `kinds`: fr2 engram_kinds (Rules.loot.engram_kinds; items.engram_index is wrapped process-wide in the Python)
    pub fn award(
        &self,
        ev: &Json,
        now: f64,
        kinds: &BTreeMap<String, Vec<String>>,
    ) -> (BTreeMap<i64, Vec<Json>>, Vec<Line>) {
        let mut st = self.st();
        let Some(c) = st.cfg.clone() else {
            return (BTreeMap::new(), Vec::new());
        };
        let mut ids: Vec<i64> = Vec::new();
        for x in ev
            .get("character_ids")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(i) = int_of(x) {
                if !ids.contains(&i) {
                    ids.push(i);
                }
            }
        }
        let row = ev.get("row").cloned().unwrap_or(Json::Null);
        if ids.is_empty() {
            return (
                BTreeMap::new(),
                vec![line(
                    json!({"skipped": true, "row": row, "why": "nobody in the instance"}),
                )],
            );
        }
        if st.doc.is_none() {
            let p = st
                .path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "None".into());
            return (
                BTreeMap::new(),
                vec![line(
                    json!({"error": format!("record {p} unreadable ({}): nothing given", st.bad.clone().unwrap_or_default()),
                                                        "row": row, "character_ids": ids}),
                )],
            );
        }
        let wk = week_key(&c, now);
        let mut rng = st
            .rng
            .take()
            .unwrap_or_else(|| match c.get("seed").and_then(int_of) {
                Some(s) => PyRandom::new(i128::from(s)),
                None => PyRandom::unseeded(),
            });
        let utc = crate::raid_first::utc_text(now);
        let mut out = BTreeMap::new();
        let mut summary = Vec::new();
        let mut serial = st.serial;
        if let Some(doc) = st.doc.as_mut() {
            for cid in &ids {
                let chars = doc.entry("characters").or_insert_with(|| json!({}));
                let ch = chars
                    .as_object_mut()
                    .map(|m| m.entry(cid.to_string()).or_insert_with(|| json!({})));
                let Some(Json::Object(ch)) = ch else { continue };
                let first = ch.get("week").and_then(Json::as_i64) != Some(wk)
                    || !ch.get("count").is_some_and(truthy);
                if first {
                    ch.insert("week".into(), json!(wk));
                    ch.insert("count".into(), json!(0));
                }
                let count = ch.get("count").and_then(int_of).unwrap_or(0) + 1;
                ch.insert("count".into(), json!(count));
                let total = ch.get("total").and_then(int_of).unwrap_or(0) + 1;
                ch.insert("total".into(), json!(total));
                ch.insert("last_utc".into(), json!(utc));
                let mut got = Vec::new();
                for (tier, index, kind) in roll(&c, first, &mut rng, kinds) {
                    serial += 1;
                    let id = format!(
                        "{:08x}{:08x}",
                        (now as u64) & 0xFFFF_FFFF,
                        serial & 0xFFFF_FFFF
                    );
                    got.push(json!({"id": id, "character_id": cid, "index": index, "tier": tier, "kind": kind, "first": first,
                                    "week": wk, "row": row, "utc": utc}));
                }
                if let Some(Json::Array(owed)) = doc.get_mut("owed") {
                    owed.extend(got.iter().cloned());
                }
                summary.push(json!({"character_id": cid, "first": first, "count_this_week": count,
                                    "engrams": got.iter().map(|e| json!([e["tier"], e["index"]])).collect::<Vec<_>>()}));
                out.insert(*cid, got);
            }
        }
        st.serial = serial;
        st.rng = Some(rng);
        let mut lines = Vec::new();
        let saved = Self::persist(&mut st, "award", &mut lines);
        lines.push(line(json!({"awarded": true, "row": row, "scenario": ev.get("scenario"), "host_id": ev.get("host_id"), "week": wk,
                               "members": summary, "record": saved})));
        (out, lines)
    }

    /// `owed_for`
    pub fn owed_for(&self, cid: i64) -> Vec<Json> {
        let st = self.st();
        st.doc
            .as_ref()
            .and_then(|d| d.get("owed"))
            .and_then(Json::as_array)
            .map(|a| {
                a.iter()
                    .filter(|e| e.get("character_id").and_then(int_of) == Some(cid))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn retry_until(&self, cid: i64) -> f64 {
        self.st().retry.get(&cid).copied().unwrap_or(0.0)
    }

    fn set_retry(&self, cid: i64, now: f64) -> Json {
        let mut st = self.st();
        let r = st
            .cfg
            .as_ref()
            .and_then(|c| c.get("retry_s"))
            .and_then(Json::as_f64)
            .filter(|r| *r != 0.0)
            .unwrap_or(60.0);
        st.retry.insert(cid, now + r);
        json!(r)
    }

    fn cfg(&self) -> Option<Map<String, Json>> {
        self.st().cfg.clone()
    }

    /// `_mark_delivered` -> (the record written, error lines)
    pub fn mark_delivered(
        &self,
        entry: &Json,
        into: &str,
        instance_id: Option<&Json>,
        now: f64,
    ) -> (Option<String>, Vec<Line>) {
        let mut st = self.st();
        let keep = st
            .cfg
            .as_ref()
            .and_then(|c| c.get("history"))
            .and_then(int_of)
            .unwrap_or(400)
            .max(0) as usize;
        let Some(doc) = st.doc.as_mut() else {
            return (None, Vec::new());
        };
        if let Some(Json::Array(owed)) = doc.get_mut("owed") {
            owed.retain(|e| e.get("id") != entry.get("id"));
        }
        let mut done = entry.clone();
        done["delivered_utc"] = json!(crate::raid_first::utc_text(now));
        done["into"] = json!(into);
        done["instance_id"] = instance_id.cloned().unwrap_or(Json::Null);
        if let Some(Json::Array(h)) = doc.get_mut("history") {
            h.push(done);
            if h.len() > keep {
                h.drain(..h.len() - keep);
            }
        }
        let mut lines = Vec::new();
        let p = Self::persist(&mut st, "delivery", &mut lines);
        (p, lines)
    }
}

/// `deliver(engine, cfg, log)`: the engrams this session's character is owed -> the session's Outs; notes to `cx`.
pub fn deliver(
    nl: &NightfallLoot,
    session: &mut crate::session::Session,
    cx: &mut crate::session::Cx,
) -> Vec<crate::session::Out> {
    let Some(c) = nl.cfg() else { return Vec::new() };
    let Some(cid) = session.character else {
        return Vec::new();
    };
    let owed = nl.owed_for(cid as i64);
    if owed.is_empty() || cx.now < nl.retry_until(cid as i64) {
        return Vec::new();
    }
    let rules = cx.rules;
    let lost = rules
        .opts
        .econ
        .postmaster_first
        .unwrap_or_else(|| c.get("lost_bucket").and_then(int_of).unwrap_or(20));
    let stage = c
        .get("stage")
        .filter(|s| truthy(s))
        .map(|s| s.as_str().map_or_else(|| s.to_string(), str::to_string));
    let mut out = Vec::new();
    for entry in owed {
        let index = entry.get("index").and_then(int_of).unwrap_or(0);
        let Some(acc) = cx.account.as_ref() else {
            break;
        };
        let Some(mut ch) = acc.character(cid).cloned() else {
            break;
        };
        let mut inv = acc.inventory.clone();
        let (changes, into, note) = match crate::raid_first::grant(
            &mut ch,
            &mut inv,
            &rules.catalog,
            &rules.opts,
            index,
            lost,
        ) {
            Ok((changes, into, note)) => {
                let into = match (into, note.get("overflow").and_then(Json::as_str)) {
                    ("inventory", Some(o)) => o.to_string(),
                    (i, _) => i.to_string(),
                };
                (changes, into, note)
            }
            Err((why, true)) => {
                let r = nl.set_retry(cid as i64, cx.now);
                cx.log(NOTE, json!({"delivered": false, "character_id": cid, "index": index, "tier": entry.get("tier"), "why": why, "retry_s": r}));
                break;
            }
            Err((why, false)) => {
                cx.log(NOTE, json!({"error": format!("deliver ValueError: {why}")}));
                break;
            }
        };
        // `_stamp_stage`: an FR2 item-level stage on the engram
        if let (Some(stage), Some(iid)) = (&stage, note.get("instance_id").and_then(Json::as_str)) {
            if let Ok(iid) = u64::from_str_radix(iid, 16) {
                if let Some(Json::Object(i)) = ch
                    .get_mut("items")
                    .and_then(|s| s.get_mut("item_info"))
                    .and_then(|i| i.get_mut(iid.to_string()))
                {
                    i.insert("fr2_stage".into(), json!(stage));
                }
            }
        }
        if let Some(a) = cx.account.as_mut() {
            a.inventory = inv;
            if let Some(slot) = a.character_mut(cid) {
                *slot = ch;
            }
        }
        cx.dirty = true;
        let name = rules
            .catalog
            .item_get(index, "name")
            .cloned()
            .unwrap_or(Json::Null);
        let shown = name
            .as_str()
            .filter(|n| !n.is_empty())
            .map_or_else(|| index.to_string(), str::to_string);
        let purpose = format!(
            "nightfall: {} engram ({shown})",
            entry.get("tier").and_then(Json::as_str).unwrap_or("")
        );
        let pushes = match session.items_push(cx, cid, &changes, &purpose) {
            Ok((o, p)) => {
                out.extend(o);
                if p.is_empty() {
                    Json::Null
                } else {
                    json!(p)
                }
            }
            Err(e) => {
                cx.log(
                    "bap_error",
                    json!({"error": e, "where": "nightfall_loot deliver"}),
                );
                Json::Null
            }
        };
        let (record, errs) = nl.mark_delivered(&entry, &into, note.get("instance_id"), cx.now);
        for e in errs {
            cx.log(NOTE, Json::Object(e));
        }
        cx.log(
            NOTE,
            json!({"delivered": true, "character_id": cid, "index": index, "tier": entry.get("tier"), "first": entry.get("first"),
                   "into": into, "name": name, "instance_id": note.get("instance_id"), "pushes": pushes, "record": record}),
        );
    }
    out
}
