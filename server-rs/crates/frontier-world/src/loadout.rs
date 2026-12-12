//! Loadouts (REQUESTS R52 / R58 / R72): what a character owns and wears from ws_loadout / ws_loadout_file, applied to a new
//! character, merged into an existing one (ws_loadout_apply "merge"), or replaced ("always"); the loadout's own unlock flags; the
//! R124 ammo stock and the G4 subclass grant of the 501 / 504 pass. Ported from destiny_re/server/sre_server/items.py
//! (PRESETS, loadout_for, _custom_entries, apply_loadout, merge_loadout, reapply_loadout) and worldserver.py (_loadout_setting,
//! _ensure_loadout, _loadout_flags, _ammo_stock, _subclass_grant).

use std::collections::BTreeSet;

use serde_json::{json, Map, Value as Json};

use crate::catalog::Catalog;
use crate::config::int_of;
use crate::gear::AddItem;
use crate::items::{self, ItemOptions};
use crate::model::Account;

/// items.LOADOUT_KEYS: a description with any of these keys is one class's (else per class / "default").
pub const LOADOUT_KEYS: [&str; 10] = [
    "equipped",
    "bag",
    "stacks",
    "progressions",
    "xp",
    "level",
    "currency",
    "stats",
    "unlocks",
    "account_unlocks",
];

pub(crate) fn class_name(klass: i64) -> Option<&'static str> {
    match klass {
        0 => Some("titan"),
        1 => Some("hunter"),
        2 => Some("warlock"),
        _ => None,
    }
}

/// items.PRESETS.
fn preset(name: &str) -> Option<Json> {
    let armour = |base: i64| json!({"1": base + 11, "2": base + 5, "3": base + 7, "4": base + 13, "5": base + 9});
    let sets = [("hunter", 0), ("titan", 188), ("warlock", 376)];
    match name {
        "starter" => Some(Json::Object(
            sets.iter()
                .map(|(n, b)| {
                    let mut eq = armour(*b);
                    eq["6"] = json!({"index": 3159});
                    (n.to_string(), json!({"equipped": eq}))
                })
                .collect(),
        )),
        "starter_armour" => Some(Json::Object(
            sets.iter()
                .map(|(n, b)| (n.to_string(), json!({"equipped": armour(*b)})))
                .collect(),
        )),
        "starter_r52" => Some(json!({
            "titan": {"equipped": {"1": 11, "2": 5, "3": 7, "4": 13, "5": 9, "6": {"index": 2078, "pattern": null}}},
            "hunter": {"equipped": {"1": 199, "2": 193, "3": 195, "4": 201, "5": 197, "6": {"index": 2078, "pattern": null}}},
            "warlock": {"equipped": {"1": 387, "2": 381, "3": 383, "4": 389, "5": 385, "6": {"index": 2078, "pattern": null}}}})),
        _ => None,
    }
}

/// items.loadout_for: ws_loadout -> (the description for a character of class `klass`, problem).
pub fn loadout_for(
    setting: &Json,
    klass: i64,
    opts: &ItemOptions,
) -> (Option<Json>, Option<String>) {
    let setting = match setting {
        Json::Null => return (None, None),
        Json::String(s) if s.is_empty() => return (None, None),
        Json::String(s) => match preset(s) {
            Some(p) => p,
            None => {
                return (
                    None,
                    Some(format!(
                    "unknown loadout preset '{s}' (known: starter, starter_armour, starter_r52)"
                )),
                )
            }
        },
        Json::Object(_) => setting.clone(),
        v if !crate::config::truthy(v) => return (None, None),
        _ => {
            return (
                None,
                Some("ws_loadout is an object (or the name of a preset)".into()),
            )
        }
    };
    let name = class_name(klass);
    if LOADOUT_KEYS.iter().any(|k| setting.get(*k).is_some()) {
        return custom_entries(setting, name, opts);
    }
    for key in [
        name.map(str::to_string),
        Some(klass.to_string()),
        Some("default".to_string()),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(d) = setting.get(&key).filter(|d| d.is_object()) {
            return custom_entries(d.clone(), name, opts);
        }
    }
    (None, None)
}

/// items._custom_entries (R245): {"custom": name} entries get the class's base index of that custom item.
fn custom_entries(
    mut d: Json,
    klass_name: Option<&str>,
    opts: &ItemOptions,
) -> (Option<Json>, Option<String>) {
    let mut problems = Vec::new();
    let mut fix = |e: &mut Json| {
        let Some(name) = e
            .get("custom")
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
        else {
            return;
        };
        match opts.econ.custom.entry(&name) {
            None => problems.push(format!("no custom item '{name}' (ws_custom_items_file)")),
            Some(entry) => {
                let base = entry.get("base");
                let idx = match base {
                    Some(Json::Object(m)) => match klass_name.and_then(|k| m.get(k)) {
                        Some(v) => int_of(v),
                        None => {
                            problems.push(format!(
                                "custom item '{name}' has no base for class {}",
                                klass_name.unwrap_or("?")
                            ));
                            None
                        }
                    },
                    Some(v) => int_of(v),
                    None => None,
                };
                if let Some(i) = idx {
                    e["index"] = json!(i);
                }
            }
        }
    };
    if let Some(eq) = d.get_mut("equipped").and_then(Json::as_object_mut) {
        for e in eq.values_mut() {
            fix(e);
        }
    }
    if let Some(bag) = d.get_mut("bag").and_then(Json::as_array_mut) {
        for e in bag.iter_mut() {
            fix(e);
        }
    }
    let p = (!problems.is_empty()).then(|| problems.join("; "));
    (Some(d), p)
}

/// The loadout entry as an object ({"index": n} for a bare number).
fn entry_obj(e: &Json) -> Map<String, Json> {
    match e {
        Json::Object(m) => m.clone(),
        v => {
            let mut m = Map::new();
            m.insert("index".into(), v.clone());
            m
        }
    }
}

/// Catalog.index_of: an entry that names its item by "index" ("hash" needs a catalog file: not ported).
fn index_of(e: &Map<String, Json>) -> Result<i64, String> {
    if let Some(i) = e.get("index").filter(|v| !v.is_null()) {
        return int_of(i).ok_or_else(|| {
            "an item needs \"index\" (or \"hash\" with a catalog file)".to_string()
        });
    }
    if e.get("hash").is_some_and(|v| !v.is_null()) {
        return Err("item hashes need ws_item_catalog_file (not ported)".into());
    }
    Err("an item needs \"index\" (or \"hash\" with a catalog file)".into())
}

fn stats_of(e: &Map<String, Json>) -> Option<std::collections::BTreeMap<i64, i64>> {
    e.get("stats").and_then(Json::as_object).map(|m| {
        m.iter()
            .filter_map(|(k, v)| Some((k.parse().ok()?, int_of(v)?)))
            .collect()
    })
}

fn add_args(e: &Map<String, Json>, equip_slot: Option<i64>, equip: bool) -> AddItem {
    AddItem {
        bucket: e.get("bucket").and_then(int_of),
        slot: e.get("slot").and_then(int_of),
        equip_slot,
        to_account: e.get("account").is_some_and(crate::config::truthy),
        equip,
        pattern: e.get("pattern").and_then(int_of),
        stats: stats_of(e),
        custom: e.get("custom").and_then(Json::as_str).map(str::to_string),
        ..Default::default()
    }
}

fn sorted_keys(m: &Map<String, Json>) -> Vec<String> {
    let mut k: Vec<(i64, String)> = m
        .keys()
        .filter_map(|x| Some((x.parse().ok()?, x.clone())))
        .collect();
    k.sort();
    k.into_iter().map(|x| x.1).collect()
}

/// The description's "stacks" as a list (+ "currency" for apply_loadout).
fn stacks_of(d: &Json, with_currency: bool) -> Vec<Map<String, Json>> {
    let mut out: Vec<Map<String, Json>> = match d.get("stacks") {
        Some(Json::Object(m)) => m
            .iter()
            .map(|(k, v)| {
                let mut e = match v {
                    Json::Object(o) => o.clone(),
                    q => {
                        let mut o = Map::new();
                        o.insert("quantity".into(), q.clone());
                        o
                    }
                };
                e.insert("index".into(), json!(k.parse::<i64>().unwrap_or(-1)));
                e
            })
            .collect(),
        Some(Json::Array(a)) => a.iter().map(entry_obj).collect(),
        _ => Vec::new(),
    };
    if with_currency {
        if let Some(Json::Object(cur)) = d.get("currency") {
            let mut e = cur.clone();
            if !e.contains_key("account") {
                e.insert("account".into(), json!(true));
            }
            out.push(e);
        }
    }
    out
}

fn loadout_text(d: &Json) -> String {
    crate::pyjson::dumps_sorted(d)
}

/// items.apply_loadout: replaces what the character owns by the loadout. -> (summary, problems)
pub fn apply_loadout(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    d: &Json,
    cat: &Catalog,
    opts: &ItemOptions,
) -> (Map<String, Json>, Vec<String>) {
    let cid = crate::model::char_id(c);
    let mut st = items::new_state(cid);
    st.insert("loadout".into(), json!(loadout_text(d)));
    c.insert("items".into(), Json::Object(st));
    let mut problems = Vec::new();
    let (mut eq_sum, mut bag_sum, mut st_sum, mut pr_sum) =
        (Map::new(), Vec::new(), Vec::new(), Vec::new());
    if let Some(eq) = d.get("equipped").and_then(Json::as_object) {
        for key in sorted_keys(eq) {
            let e = entry_obj(&eq[&key]);
            let slot = key.parse::<i64>().unwrap_or(-1);
            match index_of(&e) {
                Ok(index) if index < 0 => continue,
                Ok(index) => match crate::gear::add_item_with(
                    c,
                    inv,
                    cat,
                    index,
                    &add_args(&e, Some(slot), true),
                    opts,
                ) {
                    Ok((_ch, note)) => {
                        eq_sum.insert(slot.to_string(), Json::Object(note));
                    }
                    Err(x) => problems.push(format!("equipped[{key}]: {x}")),
                },
                Err(x) => problems.push(format!("equipped[{key}]: {x}")),
            }
        }
    }
    for (i, e) in d
        .get("bag")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        let e = entry_obj(e);
        let r = index_of(&e).and_then(|index| {
            if e.get("quantity").is_some_and(|v| !v.is_null())
                || e.get("stack").is_some_and(crate::config::truthy)
            {
                let slot = e
                    .get("slot")
                    .and_then(int_of)
                    .map(|s| (s, e.get("account").is_some_and(crate::config::truthy)));
                let q = e.get("quantity").and_then(int_of).unwrap_or(1);
                crate::econ::add_stack(
                    c,
                    inv,
                    cat,
                    index,
                    q,
                    e.get("bucket").and_then(int_of),
                    slot,
                    opts,
                )
            } else {
                let mut a = add_args(&e, e.get("equip_slot").and_then(int_of), false);
                if a.bucket.is_none() {
                    if let Some(es) = e.get("equip_slot").and_then(int_of) {
                        a.bucket = cat.equip_bucket.get(&es).copied();
                    }
                }
                crate::gear::add_item_with(c, inv, cat, index, &a, opts)
            }
        });
        match r {
            Ok((_ch, note)) => bag_sum.push(Json::Object(note)),
            Err(x) => problems.push(format!("bag[{i}] item {:?}: {x}", e.get("index"))),
        }
    }
    for (i, e) in stacks_of(d, true).iter().enumerate() {
        let r = index_of(e).and_then(|index| {
            let bucket = e
                .get("bucket")
                .and_then(int_of)
                .or_else(|| cat.item_get(index, "bucket").and_then(int_of));
            let mut to_account = e.get("account").is_some_and(crate::config::truthy);
            if e.get("slot").is_none_or(Json::is_null) {
                if let Some(b) = bucket {
                    to_account = cat.buckets.get(&b).is_some_and(|x| x.2 == 1);
                }
            }
            if to_account
                && items::account_slots(inv)
                    .values()
                    .any(|x| x.index == index && x.iid == 0)
            {
                return Ok((
                    items::Changes::default(),
                    json!({"index": index, "account": true, "kept": true})
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                ));
            }
            let slot = e.get("slot").and_then(int_of).map(|s| (s, to_account));
            crate::econ::add_stack(
                c,
                inv,
                cat,
                index,
                e.get("quantity").and_then(int_of).unwrap_or(1),
                bucket,
                slot,
                opts,
            )
        });
        match r {
            Ok((_ch, note)) => st_sum.push(Json::Object(note)),
            Err(x) => problems.push(format!("stacks[{i}]: {x}")),
        }
    }
    let mut rows: Vec<Json> = match d.get("progressions") {
        Some(Json::Object(m)) => m
            .iter()
            .map(|(k, v)| json!([k.parse::<i64>().unwrap_or(0), v]))
            .collect(),
        Some(Json::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    if let Some(xp) = d.get("xp").and_then(int_of) {
        rows.push(json!([cat.xp_progression, xp]));
    } else if let Some(l) = d.get("level").and_then(int_of) {
        rows.push(json!([cat.xp_progression, cat.xp_for_level(l)]));
    }
    let s = items::state_mut(c, true).expect("a state");
    for row in rows {
        let r: Vec<i64> = row
            .as_array()
            .map(|a| a.iter().filter_map(int_of).collect())
            .unwrap_or_default();
        if r.len() < 2 {
            problems.push(format!("progressions {row}: wants [index, value]"));
            continue;
        }
        if let Some(Json::Array(p)) = s.get_mut("progressions") {
            p.push(json!(r.iter().take(4).collect::<Vec<_>>()));
        }
        pr_sum.push(json!([r[0], r[1]]));
    }
    if let Some(v) = items::progressions(s)
        .into_iter()
        .find(|r| r.0 == cat.xp_progression)
    {
        s.insert("level".into(), json!(cat.level(v.1)));
    }
    if let Some(m) = d.get("stats").and_then(Json::as_object) {
        let st: Map<String, Json> = m
            .iter()
            .map(|(k, v)| (k.clone(), json!(int_of(v).unwrap_or(0))))
            .collect();
        s.insert("stats".into(), Json::Object(st));
    }
    if let Some(a) = d.get("abilities").filter(|v| !v.is_null()) {
        s.insert("abilities".into(), a.clone());
    }
    if let Some(p) = d.get("perks").filter(|v| !v.is_null()) {
        s.insert("perks".into(), p.clone());
    }
    let mut iids: Vec<u64> = items::slots(s)
        .values()
        .filter(|e| e.iid != 0)
        .map(|e| e.iid)
        .collect();
    iids.sort();
    s.insert("loadout_iids".into(), json!(iids));
    let mut summary = Map::new();
    summary.insert("equipped".into(), Json::Object(eq_sum));
    summary.insert("bag".into(), json!(bag_sum));
    summary.insert("stacks".into(), json!(st_sum));
    summary.insert("progressions".into(), json!(pr_sum));
    (summary, problems)
}

/// items.merge_loadout: the loadout laid over what the character owns, nothing taken away. -> (Changes, summary, problems)
pub fn merge_loadout(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    d: &Json,
    cat: &Catalog,
    opts: &ItemOptions,
) -> (items::Changes, Map<String, Json>, Vec<String>) {
    let mut ch = items::Changes::default();
    let mut problems = Vec::new();
    let (mut eq_sum, mut kept, mut bag_sum, mut st_sum, mut pr_sum) =
        (Map::new(), Map::new(), Vec::new(), Vec::new(), Vec::new());
    let s0 = items::state_mut(c, true).expect("a state").clone();
    let chosen: BTreeSet<i64> = crate::nodes::int_list(s0.get("player_slots"))
        .into_iter()
        .collect();
    let from_loadout: BTreeSet<u64> = s0
        .get("loadout_iids")
        .and_then(Json::as_array)
        .map(|a| a.iter().filter_map(Json::as_u64).collect())
        .unwrap_or_default();
    let mut owned: Vec<(u64, i64)> = items::slots(&s0)
        .values()
        .filter(|e| e.iid != 0)
        .map(|e| (e.iid, e.index))
        .collect();
    if d.get("replace_loadout_bag")
        .is_some_and(crate::config::truthy)
    {
        problems.push("replace_loadout_bag (play.sh --loadout presets) is not ported".into());
    }
    if let Some(eq) = d.get("equipped").and_then(Json::as_object) {
        for key in sorted_keys(eq) {
            let e = entry_obj(&eq[&key]);
            let slot = key.parse::<i64>().unwrap_or(-1);
            let index = match index_of(&e) {
                Ok(i) if i < 0 => continue,
                Ok(i) => i,
                Err(x) => {
                    problems.push(format!("equipped[{key}]: {x}"));
                    continue;
                }
            };
            let s = items::state(c).cloned().unwrap_or_default();
            let worn = items::equipped(&s).get(&slot).copied();
            if chosen.contains(&slot) {
                kept.insert(slot.to_string(), json!("the player's choice (403 / 404)"));
                continue;
            }
            if let Some(w) = worn {
                if owned.iter().any(|o| o.0 == w && o.1 == index) {
                    kept.insert(slot.to_string(), json!("already worn"));
                    continue;
                }
                if !from_loadout.contains(&w) {
                    kept.insert(
                        slot.to_string(),
                        json!("an item that did not come from a loadout (loot)"),
                    );
                    continue;
                }
            }
            let worn_all: BTreeSet<u64> = items::equipped(&s).values().copied().collect();
            if let Some(spare) = owned
                .iter()
                .find(|o| o.1 == index && !worn_all.contains(&o.0))
                .map(|o| o.0)
            {
                if let Some(st) = items::state_mut(c, true) {
                    items::wear(st, slot, spare);
                }
                ch.equipped = true;
                eq_sum.insert(slot.to_string(), json!({"index": index, "instance_id": format!("0x{spare:016X}"), "worn": "owned already"}));
                continue;
            }
            match crate::gear::add_item_with(
                c,
                inv,
                cat,
                index,
                &add_args(&e, Some(slot), true),
                opts,
            ) {
                Ok((delta, note)) => {
                    ch.merge(delta);
                    if let Some(iid) = note
                        .get("instance_id")
                        .and_then(Json::as_str)
                        .and_then(|h| u64::from_str_radix(h.trim_start_matches("0x"), 16).ok())
                    {
                        owned.push((iid, index));
                        if let Some(st) = items::state_mut(c, true) {
                            let li = st.entry("loadout_iids").or_insert_with(|| json!([]));
                            if let Some(a) = li.as_array_mut() {
                                a.push(json!(iid));
                            }
                        }
                    }
                    eq_sum.insert(slot.to_string(), Json::Object(note));
                }
                Err(x) => problems.push(format!("equipped[{key}]: {x}")),
            }
        }
    }
    for (i, e) in d
        .get("bag")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        let e = entry_obj(e);
        let Ok(index) = index_of(&e) else {
            problems.push(format!("bag[{i}]: an item needs \"index\""));
            continue;
        };
        if owned.iter().any(|o| o.1 == index)
            || e.get("quantity").is_some_and(|v| !v.is_null())
            || e.get("stack").is_some_and(crate::config::truthy)
        {
            continue;
        }
        let mut a = add_args(&e, e.get("equip_slot").and_then(int_of), false);
        a.to_account = false;
        a.slot = e.get("slot").and_then(int_of);
        if a.bucket.is_none() {
            if let Some(es) = e.get("equip_slot").and_then(int_of) {
                a.bucket = cat.equip_bucket.get(&es).copied();
            }
        }
        match crate::gear::add_item_with(c, inv, cat, index, &a, opts) {
            Ok((delta, note)) => {
                ch.merge(delta);
                if let Some(iid) = note
                    .get("instance_id")
                    .and_then(Json::as_str)
                    .and_then(|h| u64::from_str_radix(h.trim_start_matches("0x"), 16).ok())
                {
                    owned.push((iid, index));
                    if let Some(st) = items::state_mut(c, true) {
                        let li = st.entry("loadout_iids").or_insert_with(|| json!([]));
                        if let Some(a) = li.as_array_mut() {
                            a.push(json!(iid));
                        }
                    }
                }
                bag_sum.push(Json::Object(note));
            }
            Err(x) => problems.push(format!("bag[{i}] item {index}: {x}")),
        }
    }
    let have: BTreeSet<i64> = {
        let s = items::state(c).cloned().unwrap_or_default();
        items::slots(&s)
            .values()
            .chain(items::account_slots(inv).values())
            .map(|e| e.index)
            .collect()
    };
    for (i, e) in stacks_of(d, false).iter().enumerate() {
        let Ok(index) = index_of(e) else {
            problems.push(format!("stacks[{i}]: an item needs \"index\""));
            continue;
        };
        if have.contains(&index) {
            continue;
        }
        let acc = e.get("account").and_then(|v| v.as_bool()).map(|a| (0, a));
        let _ = acc;
        match crate::econ::add_stack(
            c,
            inv,
            cat,
            index,
            e.get("quantity").and_then(int_of).unwrap_or(1),
            e.get("bucket").and_then(int_of),
            None,
            opts,
        ) {
            Ok((delta, note)) => {
                ch.merge(delta);
                st_sum.push(Json::Object(note));
            }
            Err(x) => problems.push(format!("stacks[{i}]: {x}")),
        }
    }
    let wanted_xp = d
        .get("xp")
        .and_then(int_of)
        .or_else(|| d.get("level").and_then(int_of).map(|l| cat.xp_for_level(l)));
    if let Some(w) = wanted_xp {
        let have_xp = crate::econ::progression::experience(c, cat);
        if w > have_xp {
            pr_sum.push(json!([cat.xp_progression, w]));
            problems.push("merge_loadout's xp raise (items.add_xp) is not applied here".into());
        }
    }
    let rows: Vec<Json> = match d.get("progressions") {
        Some(Json::Object(m)) => m
            .iter()
            .map(|(k, v)| json!([k.parse::<i64>().unwrap_or(0), v]))
            .collect(),
        Some(Json::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    let s = items::state_mut(c, true).expect("a state");
    for row in rows {
        let r: Vec<i64> = row
            .as_array()
            .map(|a| a.iter().filter_map(int_of).collect())
            .unwrap_or_default();
        if r.len() < 2 {
            problems.push(format!("progressions {row}: wants [index, value]"));
            continue;
        }
        if !items::progressions(s).iter().any(|p| p.0 == r[0]) {
            if let Some(Json::Array(p)) = s.get_mut("progressions") {
                p.push(json!(r.iter().take(4).collect::<Vec<_>>()));
            }
            ch.progressions = true;
            pr_sum.push(json!([r[0], r[1]]));
        }
    }
    let mut summary = Map::new();
    if let Some(a) = d.get("abilities").filter(|v| !v.is_null()) {
        if s.get("abilities") != Some(a)
            && !s
                .get("abilities_from_nodes")
                .is_some_and(crate::config::truthy)
        {
            s.insert("abilities".into(), a.clone());
            summary.insert("abilities".into(), a.clone());
        }
    }
    if let Some(p) = d.get("perks").filter(|v| !v.is_null()) {
        if s.get("perks") != Some(p) {
            s.insert("perks".into(), p.clone());
            summary.insert("perks".into(), p.clone());
        }
    }
    s.insert("loadout".into(), json!(loadout_text(d)));
    summary.insert("equipped".into(), Json::Object(eq_sum));
    summary.insert("kept".into(), Json::Object(kept));
    summary.insert("bag".into(), json!(bag_sum));
    summary.insert("stacks".into(), json!(st_sum));
    summary.insert("progressions".into(), json!(pr_sum));
    summary.insert("removed".into(), json!([]));
    (ch, summary, problems)
}

/// worldserver `_loadout_flags`: the loadout's own unlock flags replace those of the loadout before it.
pub fn loadout_flags(
    acc: Option<&mut Account>,
    c: &mut Map<String, Json>,
    d: &Json,
    problems: &mut Vec<String>,
) -> (Vec<i64>, Vec<i64>) {
    let mut wanted = |key: &str| -> Map<String, Json> {
        let mut out = Map::new();
        match d.get(key) {
            Some(Json::Object(m)) => {
                for (pos, st) in m {
                    let p = crate::config::parse_int_text(pos);
                    let s = int_of(st);
                    match (p, s) {
                        (Some(p), Some(s)) if (0..1024).contains(&p) && (crate::config::FLAG_STATES.0..=crate::config::FLAG_STATES.1).contains(&s) => {
                            out.insert(p.to_string(), json!(s));
                        }
                        _ => problems.push(format!(
                            "{key}[{pos:?}]: position 0..1023, state -1..2 (a 2-bit flag with bias 1: 3 does not fit; R276)"
                        )),
                    }
                }
            }
            Some(Json::Null) | None => {}
            Some(_) => problems.push(format!("{key}: wants an object {{\"<position>\": state}}")),
        }
        out
    };
    let new_c = wanted("unlocks");
    let new_a = wanted("account_unlocks");
    let old_c = c
        .get("loadout_unlocks")
        .and_then(Json::as_object)
        .cloned()
        .unwrap_or_default();
    let touched = |old: &Map<String, Json>, new: &Map<String, Json>| -> Vec<i64> {
        let keys: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
        let mut v: Vec<i64> = keys
            .into_iter()
            .filter(|k| old.get(*k) != new.get(*k))
            .filter_map(|k| k.parse().ok())
            .collect();
        v.sort();
        v
    };
    let tc = touched(&old_c, &new_c);
    if !new_c.is_empty() || !old_c.is_empty() {
        let mut seen: BTreeSet<i64> = crate::nodes::int_list(c.get("loadout_unlock_seen"))
            .into_iter()
            .collect();
        seen.extend(new_c.keys().filter_map(|k| k.parse::<i64>().ok()));
        c.insert("loadout_unlocks".into(), Json::Object(new_c));
        c.insert("loadout_unlock_seen".into(), json!(seen));
    }
    let mut ta = Vec::new();
    if let Some(acc) = acc {
        ta = touched(&acc.loadout_unlocks, &new_a);
        let mut seen: BTreeSet<i64> = acc.loadout_unlock_seen.iter().copied().collect();
        seen.extend(new_a.keys().filter_map(|k| k.parse::<i64>().ok()));
        acc.loadout_unlocks = new_a;
        acc.loadout_unlock_seen = seen.into_iter().collect();
    }
    (tc, ta)
}

/// worldserver `_loadout_setting`: ws_loadout_file when it names a readable JSON file, else ws_loadout. -> (setting, error)
pub fn loadout_setting(
    cfg: &crate::config::WsConfig,
    root: &std::path::Path,
) -> (Json, Option<String>) {
    if let Some(p) = cfg.str("ws_loadout_file").filter(|s| !s.is_empty()) {
        let path = crate::rules::resolve_path(root, p);
        if path.exists() {
            match std::fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|b| serde_json::from_slice::<Json>(&b).map_err(|e| e.to_string()))
            {
                Ok(doc) => {
                    let v = match doc.get("ws_loadout") {
                        Some(v) if doc.is_object() => v.clone(),
                        _ => doc,
                    };
                    return (v, None);
                }
                Err(e) => {
                    return (
                        cfg.get("ws_loadout").clone(),
                        Some(format!("ws_loadout_file {}: {e}", path.display())),
                    )
                }
            }
        }
    }
    (cfg.get("ws_loadout").clone(), None)
}

/// worldserver `_ammo_stock` (R124): each ammo synthesis stack topped up to ws_ammo_stock. -> notes of what was added
pub fn ammo_stock(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    want: i64,
    opts: &ItemOptions,
) -> Vec<Json> {
    let mut added = Vec::new();
    if want <= 0 {
        return added;
    }
    for index in [780i64, 782, 784] {
        let Some(bucket) = cat.item_get(index, "bucket").and_then(int_of) else {
            continue;
        };
        crate::items::account_slots_create(inv);
        let have: i64 = {
            let s = items::state_mut(c, true)
                .map(|s| items::slots(s))
                .unwrap_or_default();
            s.values()
                .chain(items::account_slots(inv).values())
                .filter(|e| e.index == index && e.iid == 0)
                .map(|e| e.quantity)
                .sum()
        };
        if have < want {
            match crate::econ::add_stack(c, inv, cat, index, want - have, Some(bucket), None, opts)
            {
                Ok((_ch, note)) => added.push(Json::Object(note)),
                Err(e) => added.push(json!({"index": index, "error": e})),
            }
        }
    }
    added
}
