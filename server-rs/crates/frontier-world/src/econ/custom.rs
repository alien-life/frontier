//! Custom items, tier 1 (R245, destiny_re/server/sre_server/custom_items.py): a worn instance whose item_info carries a custom
//! name merges its table entry into the family-0 gear block. Off unless ws_custom_items_file names a table. While a table is loaded
//! the gear block's lists go out in full (items._full_lists), worn custom item or not.

use std::collections::BTreeMap;

use serde_json::{Map, Value as Json};

use crate::config::int_of;
use crate::items::{self, ItemOptions};

pub const WEAPON_PERK_MAX: usize = 16;
pub const CHAR_PERK_MAX: usize = 26;
pub const STAT_PAIRS: usize = 16;
pub const ABILITY_WORDS: usize = 32;

/// custom_items.OPTIONS: the table and the roles (the file's, then ws_stat_roles).
#[derive(Debug, Default, Clone)]
pub struct CustomItems {
    pub table: Option<Json>,
    pub roles: Map<String, Json>,
    pub problem: Option<String>,
}

impl CustomItems {
    /// custom_items.configure.
    pub fn load(cfg: &crate::config::WsConfig, root: &std::path::Path) -> CustomItems {
        let mut out = CustomItems::default();
        let Some(path) = cfg.str("ws_custom_items_file").filter(|s| !s.is_empty()) else {
            return out;
        };
        let full = crate::rules::resolve_path(root, path);
        match std::fs::read(&full)
            .map_err(|e| format!("ws_custom_items_file {}: {e}", full.display()))
            .and_then(|b| serde_json::from_slice::<Json>(&b).map_err(|e| format!("ws_custom_items_file {}: ValueError: {e}", full.display())))
        {
            Ok(doc) if doc.get("items").is_some_and(Json::is_object) => {
                out.roles = doc.get("roles").and_then(Json::as_object).cloned().unwrap_or_default();
                out.table = Some(doc);
            }
            Ok(_) => out.problem = Some(format!("ws_custom_items_file {}: ValueError: expected {{\"roles\": {{...}}, \"items\": {{name: entry}}}}", full.display())),
            Err(e) => out.problem = Some(e),
        }
        if let Some(r) = cfg.get("ws_stat_roles").as_object() {
            for (k, v) in r {
                out.roles.insert(k.clone(), v.clone());
            }
        }
        out
    }

    pub fn entry(&self, name: &str) -> Option<&Json> {
        self.table.as_ref()?.get("items")?.get(name)
    }
}

/// custom_items.worn: (slot, iid, name, entry) of the worn instances with a custom name that has an entry.
pub fn worn<'a>(s: &Map<String, Json>, opts: &'a ItemOptions) -> Vec<(i64, u64, String, &'a Json)> {
    let ci = &opts.econ.custom;
    if ci.table.is_none() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (slot, iid) in items::equipped(s) {
        let name = items::item_info(s, iid)
            .and_then(|i| i.get("custom"))
            .and_then(Json::as_str);
        if let Some(name) = name {
            if let Some(e) = ci.entry(name) {
                out.push((slot, iid, name.to_string(), e));
            }
        }
    }
    out
}

fn indices(ci: &CustomItems, key: &str) -> Vec<i64> {
    if let Ok(i) = key.parse::<i64>() {
        return vec![i];
    }
    match ci.roles.get(key) {
        None | Some(Json::Null) => Vec::new(),
        Some(Json::Array(a)) => a.iter().filter_map(int_of).collect(),
        Some(v) => int_of(v).into_iter().collect(),
    }
}

fn stats_of(ci: &CustomItems, spec: Option<&Json>) -> BTreeMap<i64, i64> {
    let mut out = BTreeMap::new();
    for (k, v) in spec.and_then(Json::as_object).cloned().unwrap_or_default() {
        for i in indices(ci, &k) {
            out.insert(i, int_of(&v).unwrap_or(0));
        }
    }
    out
}

/// custom_items.merge_stats.
pub fn merge_stats(
    s: &Map<String, Json>,
    totals: BTreeMap<i64, i64>,
    opts: &ItemOptions,
) -> BTreeMap<i64, i64> {
    let mut out = totals;
    for (_s, _i, _n, e) in worn(s, opts) {
        for (k, v) in stats_of(&opts.econ.custom, e.get("stats_set")) {
            out.insert(k, v);
        }
        for (k, v) in stats_of(&opts.econ.custom, e.get("stats_add")) {
            *out.entry(k).or_insert(0) += v;
        }
    }
    out.into_iter().take(STAT_PAIRS).collect()
}

/// custom_items.merge_level.
pub fn merge_level(s: &Map<String, Json>, level: Option<i64>, opts: &ItemOptions) -> Option<i64> {
    let floors: Vec<i64> = worn(s, opts)
        .iter()
        .filter_map(|w| w.3.get("level_min").and_then(int_of))
        .collect();
    if floors.is_empty() {
        return level;
    }
    floors.into_iter().chain([level.unwrap_or(0)]).max()
}

/// custom_items.merge_char_perks.
pub fn merge_char_perks(s: &Map<String, Json>, perks: Vec<i64>, opts: &ItemOptions) -> Vec<i64> {
    let mut out = perks;
    for (_s, _i, _n, e) in worn(s, opts) {
        out.extend(crate::nodes::int_list(e.get("char_perks")));
    }
    let mut seen = Vec::new();
    for p in out {
        if !seen.contains(&p) {
            seen.push(p);
        }
    }
    seen.truncate(CHAR_PERK_MAX);
    seen
}

/// custom_items.merge_weapon_perks.
pub fn merge_weapon_perks(
    s: &Map<String, Json>,
    perks: BTreeMap<i64, Vec<i64>>,
    opts: &ItemOptions,
) -> BTreeMap<i64, Vec<i64>> {
    let adds: Vec<i64> = worn(s, opts)
        .iter()
        .flat_map(|w| crate::nodes::int_list(w.3.get("weapon").and_then(|x| x.get("perks_add"))))
        .collect();
    if adds.is_empty() {
        return perks;
    }
    let mut out = perks;
    for slot in items::equipped(s).keys() {
        if items::WEAPON_SLOTS.contains(slot) {
            let mut l = out.get(slot).cloned().unwrap_or_default();
            for p in &adds {
                if !l.contains(p) {
                    l.push(*p);
                }
            }
            l.truncate(WEAPON_PERK_MAX);
            out.insert(*slot, l);
        }
    }
    out
}

/// custom_items.merge_weapon_stats.
pub fn merge_weapon_stats(
    s: &Map<String, Json>,
    stats: BTreeMap<i64, BTreeMap<i64, i64>>,
    opts: &ItemOptions,
) -> BTreeMap<i64, BTreeMap<i64, i64>> {
    let mut sets = BTreeMap::new();
    for (_s, _i, _n, e) in worn(s, opts) {
        sets.extend(stats_of(
            &opts.econ.custom,
            e.get("weapon").and_then(|w| w.get("stats_set")),
        ));
    }
    if sets.is_empty() {
        return stats;
    }
    let mut out = stats;
    for slot in items::equipped(s).keys() {
        if items::WEAPON_SLOTS.contains(slot) {
            let mut m = out.get(slot).cloned().unwrap_or_default();
            m.extend(sets.iter().map(|(k, v)| (*k, *v)));
            out.insert(*slot, m.into_iter().take(STAT_PAIRS).collect());
        }
    }
    out
}

/// custom_items.ability_words (the worn custom items' words, each once, at most 32).
pub fn core_ability_words(s: &Map<String, Json>, opts: &ItemOptions) -> Vec<i64> {
    let mut words = Vec::new();
    for (_s, _i, _n, e) in worn(s, opts) {
        for w in e
            .get("ability_words")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let v = match &w {
                Json::String(t) => i64::from_str_radix(t.trim_start_matches("0x"), 16).ok(),
                v => int_of(v),
            };
            if let Some(v) = v {
                if !words.contains(&v) {
                    words.push(v);
                }
            }
        }
    }
    words.truncate(ABILITY_WORDS);
    words
}

/// custom_items.boosts (R245): [(boost slot, expiry)] of the worn custom items; the expiry is fixed when the instance is first seen
/// worn (item_info "custom_boosts"; [`fix_boosts`] writes it) - read here without writing: an unfixed one is now + seconds.
pub fn boosts(s: &Map<String, Json>, opts: &ItemOptions, now: i64) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    for (_slot, iid, _n, e) in worn(s, opts) {
        let fixed = items::item_info(s, iid).and_then(|i| i.get("custom_boosts"));
        for b in e
            .get("boosts")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            let Some(slot) = b.get("slot").and_then(int_of) else {
                continue;
            };
            let end = fixed
                .and_then(|f| f.get(slot.to_string()))
                .and_then(int_of)
                .unwrap_or(now + b.get("seconds").and_then(int_of).unwrap_or(0));
            out.push((slot, end));
        }
    }
    out
}

/// The write half of custom_items.boosts' `setdefault`: the missing expiries of the worn custom items fixed at `now`. -> changed
pub fn fix_boosts(c: &mut Map<String, Json>, opts: &ItemOptions, now: i64) -> bool {
    let Some(s) = items::state(c) else {
        return false;
    };
    let want: Vec<(u64, String, i64)> = worn(s, opts)
        .into_iter()
        .flat_map(|(_slot, iid, _n, e)| {
            let fixed = items::item_info(s, iid)
                .and_then(|i| i.get("custom_boosts"))
                .cloned();
            e.get("boosts")
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(move |b| {
                    let slot = b.get("slot").and_then(int_of)?.to_string();
                    if fixed.as_ref().is_some_and(|f| f.get(&slot).is_some()) {
                        return None;
                    }
                    Some((
                        iid,
                        slot,
                        now + b.get("seconds").and_then(int_of).unwrap_or(0),
                    ))
                })
        })
        .collect();
    if want.is_empty() {
        return false;
    }
    let Some(info) = c
        .get_mut("items")
        .and_then(Json::as_object_mut)
        .and_then(|s| s.get_mut("item_info"))
        .and_then(Json::as_object_mut)
    else {
        return false;
    };
    for (iid, slot, end) in want {
        if let Some(Json::Object(i)) = info.get_mut(&iid.to_string()) {
            if let Json::Object(f) = i
                .entry("custom_boosts")
                .or_insert_with(|| Json::Object(Map::new()))
            {
                f.entry(slot).or_insert(Json::from(end));
            }
        }
    }
    true
}

/// items.timed_on's custom half: a worn custom item with boosts.
pub fn wears_boosts(s: &Map<String, Json>, opts: &ItemOptions) -> bool {
    worn(s, opts)
        .iter()
        .any(|(_, _, _, e)| e.get("boosts").is_some_and(crate::config::truthy))
}
