//! The Crucible's instance side (XeniaDestiny/server/handlers/pvp_match_x360.py). Ported: PIECE 1, the player spawns (P5-1 .. P5-6):
//! a PvP row's player sensor rows carry faction = `team_faction_base` (16) + team, so the client's spawn method 2 finds its team's
//! landing points (team byte + 0x10 == the player's faction, PS3 0x35B444 / 360 0x826A4108). The Python wrapped
//! `Engine._resolve_row` for every `player_sensor` entry; here [`crate::Shared::base_facts`] carries the base as the fact
//! "pvp_faction_base" when the setting applies to the instance's activity row, and `rows::resolve_row` applies [`remap_faction`].
//! Parity: tests/pvp.rs against fixtures/pvp_match_reference.json.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Map, Value};

pub const DEFAULT_BASE: i64 = 16;
/// the fact that carries the base into row resolution
pub const FACT: &str = "pvp_faction_base";
/// `pvp_rows`' default root, relative to the destiny_re root
pub const DEFAULT_ROOT: &str = "../XeniaDestiny/server/scenarios_pvp";

/// `config(raw)["rows"]`
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rows {
    Pvp,
    All,
    List(BTreeSet<i64>),
}

/// `config`: (team_faction_base, rows), None when `xdr_pvp_match` is absent / false.
pub fn config(settings: &Map<String, Value>) -> Option<(i64, Rows)> {
    let v = settings.get("xdr_pvp_match")?;
    if !crate::json::truthy(Some(v)) {
        return None;
    }
    let (mut base, mut rows) = (DEFAULT_BASE, Rows::Pvp);
    if let Some(o) = v.as_object() {
        if let Some(b) = o.get("team_faction_base").and_then(crate::json::int) {
            base = b;
        }
        match o.get("rows") {
            Some(Value::String(s)) if s == "all" => rows = Rows::All,
            Some(Value::Array(a)) => {
                rows = Rows::List(a.iter().filter_map(crate::json::int).collect())
            }
            _ => {}
        }
    }
    Some((base, rows))
}

/// `team_faction`: a team 0..base-1 -> base + team (at most 60); a value already >= base (or negative) stays.
pub fn team_faction(team: i64, base: i64) -> i64 {
    if team < 0 || team >= base {
        return team;
    }
    (base + team).min(60)
}

/// `pvp_rows`: the playlist rows of variants.json ("activities" keys) and every scenario directory's scenario.json "activities".
pub fn pvp_rows(root: &Path) -> BTreeSet<i64> {
    let mut rows = BTreeSet::new();
    let read = |p: &Path| -> Option<Value> { serde_json::from_slice(&std::fs::read(p).ok()?).ok() };
    if let Some(v) = read(&root.join("variants.json")) {
        for k in v
            .get("activities")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|m| m.0)
        {
            if let Ok(n) = k.parse() {
                rows.insert(n);
            }
        }
    }
    let mut names: Vec<_> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    names.sort();
    for d in names {
        if let Some(s) = read(&d.join("scenario.json")) {
            rows.extend(
                s.get("activities")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(crate::json::int),
            );
        }
    }
    rows
}

/// `_applies`
pub fn applies(rows: &Rows, pvp: Option<&BTreeSet<i64>>, activity_index: i64) -> bool {
    match rows {
        Rows::All => true,
        Rows::List(l) => l.contains(&activity_index),
        Rows::Pvp => pvp.is_some_and(|p| p.contains(&activity_index)),
    }
}

/// The `_resolve_row` wrapper on a player_sensor entry's args: an integer faction (absent = 0; a bool or a "$fact" is left alone)
/// becomes `team_faction(faction, base)`.
pub fn remap_faction(args: &mut Value, base: i64) {
    let f = match args.get("faction") {
        None => Some(0),
        Some(Value::Number(n)) => n.as_i64(),
        _ => None,
    };
    let Some(f) = f else { return };
    let new = team_faction(f, base);
    if new != f {
        if let Some(o) = args.as_object_mut() {
            o.insert("faction".into(), Value::from(new));
        } else if args.is_null() {
            let mut o = Map::new();
            o.insert("faction".into(), Value::from(new));
            *args = Value::Object(o);
        }
    }
}
