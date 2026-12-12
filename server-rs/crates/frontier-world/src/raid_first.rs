//! RF-1 RAID WORLD FIRST (XeniaDestiny/server/handlers/raid_first_x360.py; X6, NOTES_X6 X6-2): the first clear of a raid on a world
//! gives every member of the instance at the last boss's death an emblem (Alchemist Cast, item 1626). Once per raid and world, ever:
//! the record is a JSON file next to the world's account file (`ws_state_file` accounts_<world>.json -> raid_first_<world>.json).
//!
//! ```text
//! frontier-host raid.rs complete_event -> "raid_complete" {character_ids, players, raid, phase, boss} on the bus
//!   -> WorldService: RaidFirst::award (record written, members owed) -> a Tick for each owed character's player actor
//!   -> Session::tick -> RaidFirst::deliver on that character's own world link: the emblem bucket, else LOST ITEMS (bucket 20),
//!      else retry after retry_s; the delivery written to the record. Owed members offline / a restart in between: at their next tick.
//! ```
//!
//! One [`RaidFirst`] per process (the Python's module STATE), shared by the service and every player actor; its state is behind a
//! mutex held only for the bookkeeping (never across an item grant). The record writes are small synchronous atomic writes (temp +
//! fsync + rename, as the Python's `save`): once per raid clear and once per delivery.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Map, Value as Json};

use crate::config::{int_of, truthy};

pub const NOTE: &str = "raid_first";
const COMMENT: &str = "RF-1 (XeniaDestiny/server/handlers/raid_first_x360.py): each raid's first clear on this world; never edited by hand";

/// `config(raw)`: DEFAULTS under `xdr_raid_first` (None-valued keys skipped); None while absent / not enabled.
#[derive(Clone, Debug, PartialEq)]
pub struct RaidFirstCfg {
    pub item: i64,
    /// the raid names that count (None = any)
    pub raids: Option<Vec<String>>,
    pub lost_bucket: i64,
    pub retry_s: f64,
    pub state_file: Option<String>,
    /// the effective configuration as the Python's dict (the "installed" line)
    pub raw: Map<String, Json>,
}

impl RaidFirstCfg {
    pub fn from_settings(s: &Map<String, Json>) -> Option<RaidFirstCfg> {
        let v = s.get("xdr_raid_first")?.as_object()?;
        if !v.get("enabled").is_some_and(truthy) {
            return None;
        }
        let mut c: Map<String, Json> =
            json!({"enabled": false, "item": 1626, "raids": null, "lost_bucket": 20,
                                              "retry_s": 60.0, "state_file": null})
            .as_object()
            .cloned()
            .unwrap_or_default();
        for (k, x) in v {
            if !x.is_null() {
                c.insert(k.clone(), x.clone());
            }
        }
        let raids = match c.get("raids") {
            Some(Json::Array(a)) if !a.is_empty() => Some(
                a.iter()
                    .map(|r| r.as_str().map_or_else(|| r.to_string(), str::to_string))
                    .collect(),
            ),
            _ => None,
        };
        Some(RaidFirstCfg {
            item: c.get("item").and_then(int_of).unwrap_or(1626),
            raids,
            lost_bucket: c.get("lost_bucket").and_then(int_of).unwrap_or(20),
            retry_s: c
                .get("retry_s")
                .and_then(Json::as_f64)
                .filter(|r| *r != 0.0)
                .unwrap_or(60.0),
            state_file: c
                .get("state_file")
                .filter(|v| truthy(v))
                .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string)),
            raw: c,
        })
    }
}

/// `record_path(c, settings)`: the setting's state_file, else beside ws_state_file (accounts<suffix>.json -> raid_first<suffix>.json;
/// a stem not starting with "accounts" -> raid_first_<stem>.json); `default_accounts` stands for gamestate.DEFAULT_FILE when
/// ws_state_file is unset.
pub fn record_path(
    c: &RaidFirstCfg,
    settings: &Map<String, Json>,
    default_accounts: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(p) = &c.state_file {
        return Some(PathBuf::from(p));
    }
    let acc: PathBuf = match settings.get("ws_state_file").filter(|v| truthy(v)) {
        Some(v) => PathBuf::from(v.as_str().map_or_else(|| v.to_string(), str::to_string)),
        None => default_accounts?.to_path_buf(),
    };
    let base = acc.file_name()?.to_string_lossy().into_owned();
    let (stem, ext) = match base.rfind('.') {
        Some(i) if i > 0 => (&base[..i], &base[i..]),
        _ => (base.as_str(), ""),
    };
    let suffix = match stem.strip_prefix("accounts") {
        Some(rest) => rest.to_string(),
        None => format!("_{stem}"),
    };
    let ext = if ext.is_empty() { ".json" } else { ext };
    let dir = acc.parent().map(Path::to_path_buf).unwrap_or_default();
    Some(dir.join(format!("raid_first{suffix}{ext}")))
}

/// `load(path)`: the record ({"raids": {name: entry}}); a missing file is an empty record; a file that cannot be read is an error
/// (award then gives nothing: an unreadable record must never become a second first).
pub fn load(path: Option<&Path>) -> Result<Map<String, Json>, String> {
    let empty = || {
        json!({"raids": {}})
            .as_object()
            .cloned()
            .unwrap_or_default()
    };
    let Some(path) = path.filter(|p| p.exists()) else {
        return Ok(empty());
    };
    let text = std::fs::read(path).map_err(|e| format!("OSError: {e}"))?;
    let doc: Json = serde_json::from_slice(&text).map_err(|e| format!("JSONDecodeError: {e}"))?;
    match doc {
        Json::Object(m) if m.get("raids").is_some_and(Json::is_object) => Ok(m),
        _ => Err(format!("ValueError: {}: no raids object", path.display())),
    }
}

/// `save(path, doc)`: the comment, `json.dump(indent=1, sort_keys=True)` shape, temp + fsync + rename.
pub fn save(path: &Path, doc: &mut Map<String, Json>) -> Result<(), String> {
    doc.insert("_comment".into(), json!(COMMENT));
    let bytes = frontier_shell::store::to_json_indent1(&Json::Object(doc.clone()));
    frontier_shell::store::write_json_atomic(path, &bytes, false)
        .map_err(|e| format!("OSError: {e}"))
}

/// "%Y-%m-%dT%H:%M:%SZ" of unix seconds (time.strftime(..., time.gmtime(t))).
pub fn utc_text(t: f64) -> String {
    let secs = t.floor() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // civil from days (H. Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[derive(Debug, Default)]
struct State {
    cfg: Option<RaidFirstCfg>,
    path: Option<PathBuf>,
    loaded: Option<Option<PathBuf>>,
    installed: bool,
    /// raid -> its entry (this process never gives a second first, whatever the file does)
    memory: BTreeMap<String, Json>,
    /// character -> raid
    owed: BTreeMap<i64, String>,
    delivered: BTreeSet<i64>,
    /// character -> unix time before which a full-bucket delivery is not tried again
    retry: BTreeMap<i64, f64>,
}

/// A log line (note "raid_first").
pub type Line = Map<String, Json>;

fn line(v: Json) -> Line {
    let mut m = v.as_object().cloned().unwrap_or_default();
    m.retain(|_, v| !v.is_null());
    m
}

/// The process's world-first state.
#[derive(Debug, Default)]
pub struct RaidFirst {
    state: Mutex<State>,
}

impl RaidFirst {
    pub fn new() -> RaidFirst {
        RaidFirst::default()
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `install(settings)`: the configuration of the newest settings (a change reaches the next clear); a new record path reloads
    /// what it owes. -> the log lines (the "installed" line once, a reload error)
    pub fn configure(
        &self,
        settings: &Map<String, Json>,
        default_accounts: Option<&Path>,
    ) -> Vec<Line> {
        let mut out = Vec::new();
        let mut st = self.st();
        st.cfg = RaidFirstCfg::from_settings(settings);
        let Some(c) = st.cfg.clone() else {
            return out;
        };
        let path = record_path(&c, settings, default_accounts);
        if Some(&path) != st.loaded.as_ref() {
            st.path = path.clone();
            match load(path.as_deref()) {
                Ok(doc) => {
                    Self::reload(&mut st, &doc);
                    st.loaded = Some(path);
                }
                Err(e) => out.push(line(json!({"error": format!("record {} unreadable at install ({e}): nothing owed is delivered until it reads",
                                                                path.as_deref().map(|p| p.display().to_string()).unwrap_or_default())}))),
            }
        }
        if !st.installed {
            st.installed = true;
            let owed: Vec<i64> = st.owed.keys().copied().collect();
            out.push(line(json!({"installed": true, "config": c.raw,
                                  "record": st.path.as_ref().map(|p| p.display().to_string()),
                                  "owed": if owed.is_empty() { Json::Null } else { json!(owed) }})));
        }
        out
    }

    /// `_reload` / `_owe_from`: the record's raids into memory, its undelivered members owed.
    fn reload(st: &mut State, doc: &Map<String, Json>) {
        let raids = doc
            .get("raids")
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default();
        for (raid, entry) in &raids {
            st.memory.insert(raid.clone(), entry.clone());
        }
        for (raid, entry) in &raids {
            let done: BTreeSet<i64> = entry
                .get("delivered")
                .and_then(Json::as_object)
                .map(|d| d.keys().filter_map(|k| k.parse().ok()).collect())
                .unwrap_or_default();
            for cid in entry
                .get("character_ids")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .filter_map(int_of)
            {
                if !done.contains(&cid) && !st.delivered.contains(&cid) {
                    st.owed.insert(cid, raid.clone());
                }
            }
        }
    }

    pub fn enabled(&self) -> bool {
        self.st().cfg.is_some()
    }

    /// The characters owed an emblem now (what the service ticks after an award).
    pub fn owed(&self) -> Vec<i64> {
        self.st().owed.keys().copied().collect()
    }

    pub fn is_owed(&self, cid: i64) -> bool {
        self.st().owed.contains_key(&cid)
    }

    /// `award(ev)`: one raid_complete event at unix time `now` -> (the characters now owed, the log lines).
    pub fn award(&self, ev: &Json, now: f64) -> (Vec<i64>, Vec<Line>) {
        let mut st = self.st();
        let Some(c) = st.cfg.clone() else {
            return (Vec::new(), Vec::new());
        };
        let raid = match ev.get("raid").filter(|r| truthy(r)) {
            Some(Json::String(s)) => s.clone(),
            Some(other) => other.to_string(),
            None => "raid".into(),
        };
        if let Some(rs) = &c.raids {
            if !rs.contains(&raid) {
                return (
                    Vec::new(),
                    vec![line(
                        json!({"skipped": true, "raid": raid, "why": "not in xdr_raid_first.raids"}),
                    )],
                );
            }
        }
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
        if ids.is_empty() {
            return (
                Vec::new(),
                vec![line(
                    json!({"skipped": true, "raid": raid, "why": "nobody in the instance"}),
                )],
            );
        }
        let already = |first: &Json| {
            line(
                json!({"already": true, "raid": raid, "first_utc": first.get("utc"),
                        "first_characters": first.get("character_ids"), "now_characters": ids}),
            )
        };
        if let Some(first) = st.memory.get(&raid) {
            return (Vec::new(), vec![already(first)]);
        }
        let path = st.path.clone();
        let mut doc = match load(path.as_deref()) {
            Ok(d) => d,
            Err(e) => {
                let p = path
                    .as_deref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "None".into());
                return (
                    Vec::new(),
                    vec![line(
                        json!({"error": format!("record {p} unreadable ({e}): nothing given"),
                                                       "raid": raid, "character_ids": ids}),
                    )],
                );
            }
        };
        if let Some(first) = doc.get("raids").and_then(|r| r.get(&raid)).cloned() {
            st.memory.insert(raid.clone(), first.clone());
            return (Vec::new(), vec![already(&first)]);
        }
        let players = ev
            .get("players")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default();
        let entry = json!({"utc": utc_text(now), "t": now, "character_ids": ids, "players": players,
                           "phase": ev.get("phase"), "boss": ev.get("boss"), "item": c.item, "delivered": {}});
        st.memory.insert(raid.clone(), entry.clone());
        if let Some(Json::Object(r)) = doc.get_mut("raids") {
            r.insert(raid.clone(), entry);
        }
        let mut lines = Vec::new();
        let mut saved = None;
        if let Some(p) = &path {
            match save(p, &mut doc) {
                Ok(()) => saved = Some(p.display().to_string()),
                Err(e) => lines.push(line(json!({"error": format!("record {} not written ({e}): the emblem goes out, this process remembers the first", p.display())}))),
            }
        }
        for cid in &ids {
            st.owed.insert(*cid, raid.clone());
        }
        lines.push(line(json!({"awarded": true, "raid": raid, "item": c.item, "character_ids": ids, "players": players,
                               "record": saved,
                               "hint": "RF-1: the world's first clear of the raid; every member of the instance is owed the emblem (given on their own world link)"})));
        (ids, lines)
    }

    /// What `deliver` needs before the grant: (raid, item, lost bucket) when `cid` is owed and not waiting for a retry.
    pub fn due(&self, cid: i64, now: f64) -> Option<(String, i64, i64)> {
        let st = self.st();
        let c = st.cfg.as_ref()?;
        let raid = st.owed.get(&cid)?.clone();
        if now < st.retry.get(&cid).copied().unwrap_or(0.0) {
            return None;
        }
        Some((raid, c.item, c.lost_bucket))
    }

    /// Both buckets full: try again after retry_s. -> the line
    pub fn retry_later(&self, cid: i64, raid: &str, why: &str, now: f64) -> Line {
        let mut st = self.st();
        let r = st.cfg.as_ref().map_or(60.0, |c| c.retry_s);
        st.retry.insert(cid, now + r);
        line(
            json!({"delivered": false, "raid": raid, "character_id": cid, "why": why, "retry_s": r}),
        )
    }

    /// `_mark_delivered`: the delivery in memory and in the record. -> (the record path written, an error line)
    pub fn mark_delivered(
        &self,
        cid: i64,
        raid: &str,
        into: &str,
        now: f64,
    ) -> (Option<String>, Option<Line>) {
        let mut st = self.st();
        st.owed.remove(&cid);
        st.delivered.insert(cid);
        let stamp = json!({"utc": utc_text(now), "into": into});
        if let Some(Json::Object(mem)) = st.memory.get_mut(raid) {
            if let Json::Object(d) = mem.entry("delivered").or_insert_with(|| json!({})) {
                d.insert(cid.to_string(), stamp.clone());
            }
        }
        let Some(path) = st.path.clone() else {
            return (None, None);
        };
        let err = |e: String| {
            Some(line(
                json!({"error": format!("delivery of {cid} not written to {} ({e})", path.display())}),
            ))
        };
        let mut doc = match load(Some(&path)) {
            Ok(d) => d,
            Err(e) => return (None, err(e)),
        };
        let Some(Json::Object(entry)) = doc.get_mut("raids").and_then(|r| r.get_mut(raid)) else {
            return (None, None);
        };
        if let Json::Object(d) = entry.entry("delivered").or_insert_with(|| json!({})) {
            d.insert(cid.to_string(), stamp);
        }
        match save(&path, &mut doc) {
            Ok(()) => (Some(path.display().to_string()), None),
            Err(e) => (None, err(e)),
        }
    }

    /// (tests) the in-memory record of a raid
    pub fn memory(&self, raid: &str) -> Option<Json> {
        self.st().memory.get(raid).cloned()
    }
}

/// A grant's (changes, where it went, the add note).
pub type Granted = (crate::items::Changes, &'static str, Map<String, Json>);

/// The grant of `deliver`: the emblem into the character's bucket, else LOST ITEMS with the item's equip slot (items.add_item through
/// the prod wrappers). -> (changes, "inventory" | "lost items", the add note), or Err((why, retry)): retry = both buckets full (the
/// Python's BucketFull then ValueError); any other error leaves the emblem owed without a retry delay (the wrapper's except).
pub fn grant(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &crate::catalog::Catalog,
    opts: &crate::items::ItemOptions,
    item: i64,
    lost_bucket: i64,
) -> Result<Granted, (String, bool)> {
    use crate::gear::{add_item_with, AddItem, BUCKET_FULL};
    let (c0, inv0) = (c.clone(), inv.clone());
    match add_item_with(c, inv, cat, item, &AddItem::default(), opts) {
        Ok((ch, note)) => Ok((ch, "inventory", note)),
        Err(full) if full.contains(BUCKET_FULL) => {
            // (the failed attempt changed nothing the Python kept: start from the state before it)
            *c = c0;
            *inv = inv0;
            let args = AddItem {
                bucket: Some(lost_bucket),
                equip_slot: cat.item_get(item, "equip_slot").and_then(int_of),
                ..Default::default()
            };
            match add_item_with(c, inv, cat, item, &args, opts) {
                Ok((ch, note)) => Ok((ch, "lost items", note)),
                Err(e) => Err((format!("{full}; LOST ITEMS: {e}"), true)),
            }
        }
        Err(e) => Err((e, false)),
    }
}

/// `deliver(engine, cfg, log)`: from the world link's tick, the emblem to this session's character when it is owed one. -> the
/// session's Outs (the family-4 / family-0 deltas of `items_push`); the notes go to `cx`.
pub fn deliver(
    rf: &RaidFirst,
    session: &mut crate::session::Session,
    cx: &mut crate::session::Cx,
) -> Vec<crate::session::Out> {
    let Some(cid) = session.character else {
        return Vec::new();
    };
    let Some((raid, item, lost)) = rf.due(cid as i64, cx.now) else {
        return Vec::new();
    };
    let Some(acc) = cx.account.as_ref() else {
        return Vec::new();
    };
    let Some(mut c) = acc.character(cid).cloned() else {
        return Vec::new();
    };
    let mut inv = acc.inventory.clone();
    let rules = cx.rules;
    let fields = |m: Line| Json::Object(m);
    match grant(&mut c, &mut inv, &rules.catalog, &rules.opts, item, lost) {
        Err((why, true)) => {
            let l = rf.retry_later(cid as i64, &raid, &why, cx.now);
            cx.log(NOTE, fields(l));
            Vec::new()
        }
        Err((why, false)) => {
            cx.log(NOTE, json!({"error": format!("deliver ValueError: {why}")}));
            Vec::new()
        }
        Ok((changes, into, note)) => {
            if let Some(a) = cx.account.as_mut() {
                a.inventory = inv;
                if let Some(slot) = a.character_mut(cid) {
                    *slot = c;
                }
            }
            cx.dirty = true;
            let name = rules
                .catalog
                .item_get(item, "name")
                .and_then(|n| n.as_str().map(str::to_string))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| item.to_string());
            let purpose = format!("raid first: {name} ({raid})");
            let (outs, pushes) = match session.items_push(cx, cid, &changes, &purpose) {
                Ok((o, p)) => (o, json!(p)),
                Err(e) => {
                    cx.log(
                        "bap_error",
                        json!({"error": e, "where": "raid_first deliver"}),
                    );
                    (Vec::new(), Json::Null)
                }
            };
            let (record, err) = rf.mark_delivered(cid as i64, &raid, into, cx.now);
            if let Some(e) = err {
                cx.log(NOTE, fields(e));
            }
            let pushes = match pushes {
                Json::Array(a) if a.is_empty() => Json::Null,
                p => p,
            };
            cx.log(
                NOTE,
                json!({"delivered": true, "raid": raid, "character_id": cid, "item": item, "into": into,
                       "add_note": note, "pushes": pushes, "record": record}),
            );
            outs
        }
    }
}
