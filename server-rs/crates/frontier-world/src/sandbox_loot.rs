//! Z2 (research/playtest/pt_20261028/NOTES_RAIDLOOT_STG.md): `sandbox.ws_overrides` (destiny_re/server/sre_server/sandbox.py), which
//! worldserver.py `_cfg` lays over the WorldServer's settings whenever `ah_sandbox_file` is set: the sandbox document's "global"
//! switches and its loot assignments - the file's "loot" {"squads", "kinds"} and EVERY scenario's bubbles' "loot" maps
//! ({"B/T/I": table}) - into `ws_loot_squads` / `ws_loot_kinds`. The document is the one the activity host reads: `ah_sandbox_file`
//! with m4_earth_x360's "sandbox" feature laid over it (`xdr_earth_sandbox`, then `xdr_earth_sandbox_extra`, merged in order by
//! `merge_sandbox`; frontier-features content::earth_sandbox_paths / merge_sandbox are the instance side's copy).
//!
//! Without it the WorldServer never knew the raid bosses' tables (sandbox_raid.json: raid_sardok / raid_phogoth / raid_princes /
//! raid_crota / raid_adds) or the Cosmodrome area bosses' (sandbox_roam.json: cosmo_boss_*): cosmo_roam's own_tables found no own
//! table, so FR2 kind_loot's fr2:<stage>:<rank> table was rolled, and loot_share's "boss" copies were never made.
//!
//! Not ported (no effect on the result): `remap_slots` by a document's "index_map" - it maps slot VALUES, never dict keys, and the
//! assignments are keyed by slot with table names (or {"kind"}) as values. Scenario order: Python walks the merged document's
//! scenarios in insertion order and a later scenario's assignment of the same slot wins; serde_json's map is sorted, so a slot
//! assigned DIFFERENT tables by two scenarios is reported as a problem (none in the staging / prod compositions, Z2 VERIFIED).

use std::path::{Path, PathBuf};

use serde_json::{Map, Value as Json};

/// sandbox.GLOBAL_SETTINGS.
pub const GLOBAL_SETTINGS: [(&str, &str); 8] = [
    ("all_activities", "ws_all_activities"),
    ("level", "ws_level_progression"),
    ("start_xp", "ws_start_xp"),
    ("level_steps", "ws_level_steps"),
    ("loadout", "ws_loadout"),
    ("loadout_file", "ws_loadout_file"),
    ("loot_file", "ws_loot_file"),
    ("character_stats", "ws_character_stats"),
];

/// m4_earth_x360's default Earth sandbox, relative to the destiny_re root.
pub const EARTH_SANDBOX_DEFAULT: &str = "../XeniaDestiny/server/scenarios_earth/sandbox_earth.json";

fn one_or_many(v: Option<&Json>) -> Vec<Json> {
    match v {
        Some(Json::Array(a)) => a.clone(),
        Some(Json::Null) | None => Vec::new(),
        Some(o) => vec![o.clone()],
    }
}

/// A container path (`/rpcs3/...`) that does not exist here = beside destiny_re; a relative one = under destiny_re.
fn resolve(root: &Path, p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("/rpcs3/") {
        if !Path::new(p).exists() {
            if let Some(parent) = root.parent() {
                return parent.join(rest);
            }
        }
    }
    crate::rules::resolve_path(root, p)
}

fn read(path: &Path) -> Result<Json, String> {
    let b = std::fs::read(path).map_err(|e| format!("{}: OSError: {e}", path.display()))?;
    serde_json::from_slice(&b).map_err(|e| format!("{}: ValueError: {e}", path.display()))
}

/// The files m4_earth_x360's "sandbox" feature lays over `ah_sandbox_file`, in order (frontier-features content::earth_sandbox_paths).
pub fn earth_sandbox_paths(settings: &Map<String, Json>) -> Vec<String> {
    let listed = one_or_many(settings.get("xdr_earth_overlay"))
        .iter()
        .any(|f| f.as_str() == Some("sandbox"));
    if !listed
        || settings
            .get("ah_sandbox_file")
            .and_then(Json::as_str)
            .is_none()
    {
        return Vec::new();
    }
    let first = settings
        .get("xdr_earth_sandbox")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(EARTH_SANDBOX_DEFAULT)
        .to_string();
    let mut out = vec![first.clone()];
    for x in one_or_many(settings.get("xdr_earth_sandbox_extra")) {
        if let Some(p) = x.as_str().filter(|p| !p.is_empty() && *p != first) {
            out.push(p.to_string());
        }
    }
    out
}

/// m4_earth_x360.merge_sandbox, the parts the loot assignments read: extra's scenario sections replace the base's of the same
/// name ("ambient_from" / "ambient_bubbles" copy the base's bubbles of another scenario for the bubbles the section does not fill);
/// "forms", "loot", "content", "squads", "kinds" are merged key by key.
pub fn merge_sandbox(base: &Json, extra: &Json) -> Json {
    let mut out = base.as_object().cloned().unwrap_or_default();
    let mut scen = out
        .get("scenarios")
        .and_then(Json::as_object)
        .cloned()
        .unwrap_or_default();
    for (name, section) in extra
        .get("scenarios")
        .and_then(Json::as_object)
        .into_iter()
        .flatten()
    {
        let mut section = section.as_object().cloned().unwrap_or_default();
        let source = section.remove("ambient_from");
        let wanted = section.remove("ambient_bubbles");
        if let Some(src) = source
            .as_ref()
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
        {
            let theirs = base
                .get("scenarios")
                .and_then(|s| s.get(src))
                .and_then(|s| s.get("bubbles"))
                .and_then(Json::as_object)
                .cloned()
                .unwrap_or_default();
            let mut bubbles = section
                .get("bubbles")
                .and_then(Json::as_object)
                .cloned()
                .unwrap_or_default();
            for b in wanted
                .as_ref()
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
            {
                let k = match b {
                    Json::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if !bubbles.contains_key(&k) {
                    if let Some(v) = theirs.get(&k) {
                        bubbles.insert(k, v.clone());
                    }
                }
            }
            if !bubbles.is_empty() {
                section.insert("bubbles".into(), Json::Object(bubbles));
            }
        }
        scen.insert(name.clone(), Json::Object(section));
    }
    out.insert("scenarios".into(), Json::Object(scen));
    for key in ["forms", "loot", "content", "squads", "kinds"] {
        if let Some(x) = extra.get(key).and_then(Json::as_object) {
            let mut merged = out
                .get(key)
                .and_then(Json::as_object)
                .cloned()
                .unwrap_or_default();
            for (k, v) in x {
                merged.insert(k.clone(), v.clone());
            }
            out.insert(key.into(), Json::Object(merged));
        }
    }
    if extra.get("default_units").is_some() && !out.contains_key("default_units") {
        out.insert("default_units".into(), extra["default_units"].clone());
    }
    Json::Object(out)
}

/// sandbox.load + m4_earth's load wrapper: -> (the document, problems). A missing / unreadable base = {}; a missing / unreadable
/// overlay file = the base alone (the wrapper returns the unmerged document then).
pub fn load(settings: &Map<String, Json>, root: &Path) -> (Json, Vec<String>) {
    let Some(base) = settings
        .get("ah_sandbox_file")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
    else {
        return (Json::Object(Map::new()), Vec::new());
    };
    let mut problems = Vec::new();
    let doc = match read(&crate::rules::resolve_path(root, base)) {
        Ok(d) if d.is_object() => d,
        Ok(_) => {
            problems.push(format!(
                "ah_sandbox_file {base}: ValueError: expected an object"
            ));
            Json::Object(Map::new())
        }
        Err(e) => {
            problems.push(format!("ah_sandbox_file {e}"));
            Json::Object(Map::new())
        }
    };
    let mut merged = doc.clone();
    for p in earth_sandbox_paths(settings) {
        match read(&resolve(root, &p)) {
            Ok(extra) => merged = merge_sandbox(&merged, &extra),
            Err(e) => {
                problems.push(format!("xdr_earth_sandbox {e}"));
                return (doc, problems);
            }
        }
    }
    (merged, problems)
}

type Assignments = (Map<String, Json>, Map<String, Json>);

/// sandbox.loot_assignments: -> ({"B/T/I": {"kill": table} | {...}}, {kind: {...}}) from the file's "loot" and every bubble's,
/// plus the problems (a slot two scenarios assign different tables: Python's winner is the later scenario in file order).
pub fn loot_assignments(doc: &Json) -> (Assignments, Vec<String>) {
    let mut problems = Vec::new();
    let mut squads = Map::new();
    let mut kinds = Map::new();
    let mut sections: Vec<Json> = vec![doc.get("loot").cloned().unwrap_or(Json::Null)];
    for scenario in doc
        .get("scenarios")
        .and_then(Json::as_object)
        .into_iter()
        .flatten()
        .map(|(_, s)| s)
    {
        for bubble in scenario
            .get("bubbles")
            .and_then(Json::as_object)
            .into_iter()
            .flatten()
            .map(|(_, b)| b)
        {
            if let Some(l) = bubble.get("loot").filter(|l| l.is_object()) {
                sections.push(serde_json::json!({"squads": l}));
            }
        }
    }
    let norm = |e: &Json| match e {
        Json::String(s) => serde_json::json!({"kill": s}),
        o => o.clone(),
    };
    for (i, section) in sections.iter().enumerate() {
        for (key, entry) in section
            .get("squads")
            .and_then(Json::as_object)
            .into_iter()
            .flatten()
        {
            let e = norm(entry);
            if i > 0 {
                if let Some(prev) = squads.get(key).filter(|p| **p != e) {
                    problems.push(format!(
                        "sandbox loot: squad {key} is assigned {prev} and {e} by two scenarios (the Python takes the later one in file order)"
                    ));
                }
            }
            squads.insert(key.clone(), e);
        }
        for (key, entry) in section
            .get("kinds")
            .and_then(Json::as_object)
            .into_iter()
            .flatten()
        {
            kinds.insert(key.clone(), norm(entry));
        }
    }
    ((squads, kinds), problems)
}

/// sandbox.ws_overrides over these settings: the settings to lay over them (empty without `ah_sandbox_file`, as worldserver.py
/// `_cfg` applies it only then), and the problems that make the result differ from the Python's (a slot two scenarios assign
/// different tables). The document's load problems are dropped, as ws_overrides drops them (`doc, _problems = load(cfg)`).
pub fn ws_overrides(settings: &Map<String, Json>, root: &Path) -> (Map<String, Json>, Vec<String>) {
    let mut out = Map::new();
    if !settings
        .get("ah_sandbox_file")
        .is_some_and(crate::config::truthy)
    {
        return (out, Vec::new());
    }
    let (doc, _load_problems) = load(settings, root);
    if let Some(g) = doc.get("global").and_then(Json::as_object) {
        for (key, setting) in GLOBAL_SETTINGS {
            if let Some(v) = g.get(key) {
                out.insert(setting.into(), v.clone());
            }
        }
    }
    let ((squads, kinds), problems) = loot_assignments(&doc);
    for (setting, add) in [("ws_loot_squads", squads), ("ws_loot_kinds", kinds)] {
        if add.is_empty() {
            continue;
        }
        let mut m = settings
            .get(setting)
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default();
        m.extend(add);
        out.insert(setting.into(), Json::Object(m));
    }
    (out, problems)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bubble_loot_maps_become_squad_tables() {
        let doc = json!({"loot": {"squads": {"AAAAAAAA/1/1": "a"}, "kinds": {"dreg": "k"}},
                         "scenarios": {"s1": {"bubbles": {"8": {"loot": {"879F48FA/1/26": "raid_sardok"}}}},
                                       "s2": {"bubbles": {"3": {"loot": {"7AE7A451/1/4": {"kill": "raid_phogoth"}}}, "4": {}}}}});
        let ((squads, kinds), problems) = loot_assignments(&doc);
        assert!(problems.is_empty());
        assert_eq!(squads["AAAAAAAA/1/1"], json!({"kill": "a"}));
        assert_eq!(squads["879F48FA/1/26"], json!({"kill": "raid_sardok"}));
        assert_eq!(squads["7AE7A451/1/4"], json!({"kill": "raid_phogoth"}));
        assert_eq!(kinds["dreg"], json!({"kill": "k"}));
    }

    #[test]
    fn conflicting_scenarios_are_reported() {
        let doc = json!({"scenarios": {"a": {"bubbles": {"1": {"loot": {"X/1/1": "t1"}}}},
                                       "b": {"bubbles": {"1": {"loot": {"X/1/1": "t2"}}}}}});
        let (_, problems) = loot_assignments(&doc);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn no_sandbox_file_no_overrides() {
        let (o, p) = ws_overrides(&Map::new(), Path::new("."));
        assert!(o.is_empty() && p.is_empty());
    }
}
