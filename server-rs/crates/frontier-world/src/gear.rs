//! Talent grids, builds and item progress (items.py R116 / R134 / G3): what an item gets from the catalog when it is given
//! (item_extras), brought up to date at every 501 / 504 (refresh_extras), and the item XP block of G3 / G5 (progress_of).
//! Not ported: G5 grid locks ("off" mode clearing), G4/R206 subclass abilities from nodes, G5 ws_gear_max "equipped".

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value as Json};

use crate::catalog::Catalog;
use crate::config::int_of;
use crate::items::{
    self, node_flags, slots, subclass, ItemOptions, ARMOUR_SLOTS, NODE_BYTES, WEAPON_PERK_COUNT,
    WEAPON_SLOTS,
};

fn int_list(v: Option<&Json>) -> Vec<i64> {
    v.and_then(Json::as_array)
        .map(|a| a.iter().filter_map(int_of).collect())
        .unwrap_or_default()
}

fn dedup(v: Vec<i64>) -> Vec<i64> {
    let mut out = Vec::new();
    for x in v {
        if !out.contains(&x) {
            out.push(x);
        }
    }
    out
}

fn grid_nodes(grid: &Json) -> BTreeMap<i64, Json> {
    grid.get("nodes")
        .and_then(Json::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.parse().ok()?, v.clone())))
                .collect()
        })
        .unwrap_or_default()
}

/// items.blocker_nodes.
pub fn blocker_nodes(cat: &Catalog, row: i64) -> BTreeSet<i64> {
    let named: BTreeSet<String> = cat
        .grid_info
        .get(&row)
        .and_then(|i| i.get("steps"))
        .and_then(Json::as_object)
        .map(|m| {
            m.values()
                .filter_map(Json::as_array)
                .flatten()
                .filter_map(|st| {
                    st.get(1)
                        .filter(|v| crate::config::truthy(v))
                        .map(|v| v.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    if named.is_empty() {
        return BTreeSet::new();
    }
    cat.grids
        .get(&row)
        .map(grid_nodes)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, nd)| {
            nd.get("group")
                .is_some_and(|g| named.contains(&g.to_string()))
        })
        .map(|(n, _)| n)
        .collect()
}

/// items.grid_progression.
pub fn grid_progression(cat: &Catalog, row: i64) -> Option<i64> {
    let p = cat
        .grid_info
        .get(&row)
        .and_then(|i| i.get("progression"))
        .and_then(Json::as_i64)
        .filter(|p| *p >= 0);
    p.or_else(|| {
        cat.weapon_grids
            .get(&row)
            .and_then(|w| w.get("progression_100"))
            .and_then(Json::as_i64)
            .filter(|p| *p >= 0)
    })
}

/// items.progression_def -> (steps, repeat).
pub fn progression_def(cat: &Catalog, prog: i64) -> Option<(Vec<i64>, bool)> {
    let p = cat.grid_progressions.get(&prog)?;
    let steps = int_list(p.get("steps"));
    if steps.is_empty() {
        return None;
    }
    Some((steps, p.get("repeat").is_some_and(crate::config::truthy)))
}

/// items.level_for_xp (sub_B599A0).
pub fn level_for_xp(steps: &[i64], repeat: bool, xp: i64) -> i64 {
    let (mut value, mut level, mut k, n) = (xp, 0i64, 0usize, steps.len());
    while k < n && level < 100_000 {
        if value < steps[k] {
            break;
        }
        if repeat && k + 1 >= n && steps[k] <= 0 {
            break;
        }
        value -= steps[k];
        level += 1;
        k += 1;
        if repeat && k + 1 > n {
            k = n - 1;
        }
    }
    level
}

/// items.xp_for_level.
pub fn xp_for_level(steps: &[i64], repeat: bool, level: i64) -> Option<i64> {
    let (mut total, mut k) = (0i64, 0usize);
    for _ in 0..level.max(0) {
        if k >= steps.len() {
            if !repeat {
                return None;
            }
            k = steps.len() - 1;
        }
        total += steps[k];
        k += 1;
        if repeat && k + 1 > steps.len() {
            k = steps.len() - 1;
        }
    }
    Some(total)
}

/// items.grid_max_level.
pub fn grid_max_level(cat: &Catalog, row: i64) -> Option<i64> {
    cat.grid_info
        .get(&row)
        .and_then(|i| i.get("steps"))
        .and_then(Json::as_object)
        .and_then(|m| {
            m.values()
                .filter_map(Json::as_array)
                .flatten()
                .filter_map(|st| st.get(0).and_then(int_of))
                .max()
        })
}

/// items.weapon_xp_cap.
pub fn weapon_xp_cap(cat: &Catalog, row: i64) -> Option<i64> {
    let prog = grid_progression(cat, row)?;
    let top = grid_max_level(cat, row)?;
    let (steps, repeat) = progression_def(cat, prog)?;
    xp_for_level(&steps, repeat, top)
}

fn progress_mode(opts: &ItemOptions, slot: Option<i64>) -> &str {
    match slot {
        Some(s) if WEAPON_SLOTS.contains(&s) => &opts.weapon_progress,
        Some(s) if ARMOUR_SLOTS.contains(&s) => &opts.armour_progress,
        _ => "off",
    }
}

pub fn progress_on(opts: &ItemOptions) -> bool {
    ["earn", "max"].contains(&opts.weapon_progress.as_str())
        || ["earn", "max"].contains(&opts.armour_progress.as_str())
}

/// items.item_slot.
pub fn item_slot(cat: &Catalog, s: &Map<String, Json>, iid: u64, index: i64) -> Option<i64> {
    items::item_info(s, iid)
        .and_then(|i| i.get("equip_slot"))
        .and_then(int_of)
        .or_else(|| cat.item_get(index, "equip_slot").and_then(int_of))
}

/// items.progress_of -> (xp, progression, level, row) of an item with the instance XP block (G3 / G5).
pub fn progress_of(
    cat: &Catalog,
    s: &Map<String, Json>,
    iid: u64,
    index: i64,
    opts: &ItemOptions,
) -> Option<(i64, i64, i64, i64)> {
    if !progress_on(opts) || subclass(index).is_some() {
        return None;
    }
    let info = items::item_info(s, iid)?;
    let row = info.get("build")?.get("grid_row").and_then(int_of)?;
    let mode = progress_mode(opts, item_slot(cat, s, iid, index));
    if mode != "earn" && mode != "max" {
        return None;
    }
    let prog = grid_progression(cat, row)?;
    let (steps, repeat) = progression_def(cat, prog)?;
    let mut xp = info.get("xp").and_then(int_of).unwrap_or(0);
    if mode == "max" {
        xp = xp.max(weapon_xp_cap(cat, row).unwrap_or(0));
    }
    Some((xp, prog, level_for_xp(&steps, repeat, xp), row))
}

/// items.default_nodes -> (nodes, perks).
pub fn default_nodes(grid: &Json) -> (Vec<i64>, Vec<i64>) {
    let nodes = grid_nodes(grid);
    let (mut active, mut sets, mut extra) = (Vec::new(), Vec::<String>::new(), Vec::new());
    for (k, n) in &nodes {
        if n.get("random").is_some_and(crate::config::truthy) {
            if n.get("steps")
                .and_then(int_of)
                .filter(|s| *s != 0)
                .unwrap_or(1)
                <= 1
            {
                extra.extend(int_list(n.get("perks")));
            }
            continue;
        }
        let group = n
            .get("group")
            .filter(|g| !g.is_null())
            .map(|g| g.to_string());
        match group {
            None => active.push(*k),
            Some(g) if !sets.contains(&g) => {
                active.push(*k);
                sets.push(g);
            }
            _ => {}
        }
    }
    let mut perks: Vec<i64> = active
        .iter()
        .flat_map(|k| int_list(nodes.get(k).and_then(|n| n.get("perks"))))
        .collect();
    perks.extend(extra);
    (
        active,
        dedup(perks.into_iter().filter(|p| *p >= 0).collect()),
    )
}

/// items.item_grid_row.
pub fn item_grid_row(cat: &Catalog, index: i64) -> Option<i64> {
    if let Some(r) = cat
        .item_get(index, "build")
        .and_then(|b| b.get("grid_row"))
        .and_then(int_of)
    {
        return Some(r);
    }
    if let Some(r) = cat.item_grid_rows.get(&index) {
        return Some(*r);
    }
    let h = cat
        .item_get(index, "talent_grid_hash")
        .and_then(int_of)
        .filter(|h| *h != 0)
        .or_else(|| {
            cat.research
                .get(&index)
                .and_then(|r| r.get("talent_grid_hash"))
                .and_then(int_of)
        })?;
    cat.grid_rows.get(&h).copied()
}

/// items.sandbox_build -> (nodes, perks, source, missing perk hashes).
pub fn sandbox_build(
    cat: &Catalog,
    row: i64,
    opts: &ItemOptions,
) -> (Vec<i64>, Vec<i64>, Option<String>, Vec<i64>) {
    let wg = cat.weapon_grids.get(&row).cloned().unwrap_or(Json::Null);
    let mut b100 = wg.get("build_100").filter(|b| b.is_object()).cloned();
    let wp_on = ["earn", "max"].contains(&opts.weapon_progress.as_str());
    let mut from_disc = false;
    if wg.is_object() && b100.is_none() && wp_on {
        b100 = cat.weapon_builds.get(&row).cloned();
        from_disc = true;
    }
    if let Some(b) = b100
        .as_ref()
        .filter(|b| b.get("instance_nodes").is_some_and(Json::is_array))
    {
        let all = int_list(b.get("instance_nodes"));
        let mut keep: BTreeSet<i64> = node_flags(&all).into_keys().collect();
        let dropped: Vec<i64> = all
            .iter()
            .copied()
            .filter(|n| !(0..NODE_BYTES).contains(n))
            .collect();
        if wp_on {
            for n in blocker_nodes(cat, row) {
                keep.remove(&n);
            }
        }
        let mut src = if from_disc {
            "talent_grids.json weapon_builds (360 disc)".to_string()
        } else {
            "game/weapon_grids.json build_100".to_string()
        };
        if !dropped.is_empty() {
            src += &format!(
                "; nodes {dropped:?} left out (the instance holds {NODE_BYTES} node bytes, then the random seeds: R274 / F742)"
            );
        }
        let perks = int_list(b.get("perk_indices"))
            .into_iter()
            .filter(|p| *p >= 0)
            .collect();
        return (keep.into_iter().collect(), perks, Some(src), Vec::new());
    }
    if let Some(grid) = cat.grids.get(&row) {
        let disc = grid.get("origin").and_then(Json::as_str) == Some("360 disc");
        if !wg.is_object() && (!disc || opts.armour_nodes) {
            let (n, p) = default_nodes(grid);
            return (
                n,
                p,
                Some("talent_grids.json (default_nodes)".into()),
                Vec::new(),
            );
        }
    }
    let mut perks = Vec::new();
    let mut missing = Vec::new();
    for h in int_list(wg.get("build_2015").and_then(|b| b.get("perk_hashes"))) {
        match cat.perk_index.get(&h) {
            Some(i) => perks.push(*i),
            None => missing.push(h),
        }
    }
    (
        Vec::new(),
        dedup(perks),
        Some("game/weapon_grids.json build_2015 perks (no 1.00 grid dumped)".into()),
        missing,
    )
}

/// items.item_extras: "build", "perks", "char_perks", "def_stats", "missing_perks" of an item from the catalog.
pub fn item_extras(
    cat: &Catalog,
    index: i64,
    equip_slot: Option<i64>,
    opts: &ItemOptions,
) -> Map<String, Json> {
    let mut out = Map::new();
    let slot = equip_slot.or_else(|| cat.item_get(index, "equip_slot").and_then(int_of));
    if let Some(build) = cat
        .item_get(index, "build")
        .filter(|b| crate::config::truthy(b))
    {
        let row = build.get("grid_row").and_then(int_of);
        let grid = row.and_then(|r| cat.grids.get(&r));
        let mut nodes_100: Option<Vec<i64>> = None;
        let node_hashes = int_list(build.get("node_hashes"));
        if let (Some(g), false) = (grid, node_hashes.is_empty()) {
            let by_hash: BTreeMap<i64, i64> = grid_nodes(g)
                .iter()
                .filter_map(|(k, n)| Some((n.get("hash").and_then(int_of)?, *k)))
                .collect();
            let set: BTreeSet<i64> = node_hashes
                .iter()
                .filter_map(|h| by_hash.get(h).copied())
                .collect();
            nodes_100 = Some(set.into_iter().collect());
        }
        if let Some(r) = row {
            let checked = build.get("instance_nodes_100").filter(|v| v.is_array());
            let usef = opts.build_nodes == "file" && checked.is_some();
            let nodes: Vec<i64> = if usef {
                int_list(checked)
                    .into_iter()
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect()
            } else {
                Vec::new()
            };
            let mut b = json!({"grid_row": r, "nodes": nodes});
            if usef {
                b["nodes_from"] =
                    json!("game/arsenal.json instance_nodes_100 (make_arsenal.py --apply-grids)");
            }
            out.insert("build".into(), b);
        }
        let mut indices = int_list(build.get("perk_indices"));
        let mut missing = Vec::new();
        let mut unmatched: Option<BTreeSet<usize>> = None;
        if let (Some(n100), Some(g)) = (nodes_100.as_ref().filter(|v| !v.is_empty()), grid) {
            let gn = grid_nodes(g);
            for k in n100 {
                indices.extend(int_list(gn.get(k).and_then(|n| n.get("perks"))));
            }
            let hashes: BTreeSet<i64> = gn
                .values()
                .filter_map(|n| n.get("hash").and_then(int_of))
                .collect();
            unmatched = Some(
                node_hashes
                    .iter()
                    .enumerate()
                    .filter(|(_, h)| !hashes.contains(h))
                    .map(|(i, _)| i)
                    .collect(),
            );
        }
        let groups: Vec<Vec<i64>> = match build.get("node_perk_hashes").and_then(Json::as_array) {
            Some(a) if !a.is_empty() => a.iter().map(|x| int_list(Some(x))).collect(),
            _ => int_list(build.get("perk_hashes"))
                .into_iter()
                .map(|h| vec![h])
                .collect(),
        };
        let has_perk_indices = !int_list(build.get("perk_indices")).is_empty();
        for (i, hashes) in groups.iter().enumerate() {
            if unmatched.as_ref().is_some_and(|u| !u.contains(&i)) {
                continue;
            }
            for h in hashes {
                if let Some(p) = cat.perk_index.get(h) {
                    indices.push(*p);
                } else if !cat.perk_index.is_empty() || !has_perk_indices {
                    missing.push(*h);
                }
            }
        }
        let indices = dedup(indices);
        if slot.is_some_and(|s| WEAPON_SLOTS.contains(&s)) && !indices.is_empty() {
            out.insert(
                "perks".into(),
                json!(indices.iter().take(WEAPON_PERK_COUNT).collect::<Vec<_>>()),
            );
        } else if slot.is_some_and(|s| ARMOUR_SLOTS.contains(&s)) && !indices.is_empty() {
            out.insert("char_perks".into(), json!(indices));
        }
        if !missing.is_empty() {
            out.insert("missing_perks".into(), json!(dedup(missing)));
        }
    }
    let mode = opts.item_grids.as_str();
    if (mode == "row" || mode == "default") && subclass(index).is_none() {
        let row = item_grid_row(cat, index);
        let (nodes, perks, source, missing) = match row {
            Some(r) if mode == "default" => sandbox_build(cat, r, opts),
            _ => (Vec::new(), Vec::new(), None, Vec::new()),
        };
        if !missing.is_empty() {
            let mut m = int_list(out.get("missing_perks"));
            m.extend(missing);
            out.insert("missing_perks".into(), json!(dedup(m)));
        }
        if let (Some(r), false) = (row, out.contains_key("build")) {
            let mut b = json!({"grid_row": r, "nodes": nodes});
            if !nodes.is_empty() {
                b["nodes_from"] = json!(source);
            } else {
                b["nodes_from"] = Json::Null;
            }
            out.insert("build".into(), b);
            if !perks.is_empty() && slot.is_some_and(|s| WEAPON_SLOTS.contains(&s)) {
                out.insert(
                    "perks".into(),
                    json!(perks.iter().take(WEAPON_PERK_COUNT).collect::<Vec<_>>()),
                );
            } else if !perks.is_empty() && slot.is_some_and(|s| ARMOUR_SLOTS.contains(&s)) {
                out.insert("char_perks".into(), json!(perks));
            }
        } else if let Some(b) = out.get_mut("build") {
            if !nodes.is_empty() && int_list(b.get("nodes")).is_empty() {
                b["nodes"] = json!(nodes);
                b["nodes_from"] = json!(source);
            }
        }
        if let Some(b) = out.get_mut("build").and_then(Json::as_object_mut) {
            if b.get("nodes_from").is_some_and(Json::is_null) {
                b.remove("nodes_from");
            }
        }
    }
    if let Some(st) = cat
        .item_get(index, "stats")
        .filter(|s| crate::config::truthy(s))
    {
        out.insert("def_stats".into(), st.clone());
    }
    out
}

/// items.refresh_extras (the R116 part: patterns and extras of every owned item; G4 / G5 passes not ported).
/// -> the number of items refreshed when the state changed, else None
pub fn refresh_extras(
    c: &mut Map<String, Json>,
    cat: &Catalog,
    opts: &ItemOptions,
) -> Option<usize> {
    let before_c = items::state(c)?.clone();
    crate::nodes::clear_grid_locks(c, cat, opts);
    crate::nodes::refresh_node_abilities(c, cat, opts);
    let s = items::state_mut(c, false)?;
    let before = before_c;
    let worn: Vec<(i64, u64)> = items::equipped(s).into_iter().collect();
    let mut count = 0;
    for (_slot, e) in slots(s) {
        if e.iid == 0 || subclass(e.index).is_some() {
            continue;
        }
        let key = e.iid.to_string();
        let mut info = s
            .get("item_info")
            .and_then(|m| m.get(&key))
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default();
        let src = cat
            .item_get(e.index, "pattern_source")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        if let Some(p) = cat.item_get(e.index, "pattern").and_then(int_of) {
            let tag = "built-in table: read from the item's tag in run H27 (F339)";
            let disc = "built-in table: the definition's equip block in the 360 disc's item table (item_table_x360.tsv)";
            if (src.contains("live (item definition") || src == tag || src == disc)
                && info.get("pattern").and_then(int_of) != Some(p)
            {
                info.insert("pattern".into(), json!(p));
                info.insert("pattern_source".into(), json!(src));
                for (slot, iid) in &worn {
                    if *iid == e.iid {
                        if !s.get("patterns").is_some_and(Json::is_object) {
                            s.insert("patterns".into(), json!({}));
                        }
                        if let Some(Json::Object(pm)) = s.get_mut("patterns") {
                            pm.insert(slot.to_string(), json!(p));
                        }
                    }
                }
            }
        }
        let equip_slot = info.get("equip_slot").and_then(int_of);
        let extras = item_extras(cat, e.index, equip_slot, opts);
        for key2 in ["build", "perks", "char_perks", "def_stats"] {
            match extras.get(key2) {
                Some(v) => {
                    info.insert(key2.into(), v.clone());
                }
                None if key2 != "def_stats" => {
                    info.remove(key2);
                }
                None => {}
            }
        }
        if info.get("nodes").is_some_and(|n| !n.is_null())
            && info
                .get("build")
                .and_then(|b| b.get("grid_row"))
                .is_some_and(|r| !r.is_null())
            && progress_on(opts)
        {
            // G3: the player's own node choices keep their perks (node_perks / perks_with_build: not ported - the
            // stored perks stay as the last Python run wrote them)
            if let Some(old) = before
                .get("item_info")
                .and_then(|m| m.get(&key))
                .and_then(Json::as_object)
            {
                for k in ["perks", "char_perks"] {
                    if let Some(v) = old.get(k) {
                        info.insert(k.into(), v.clone());
                    }
                }
            }
        }
        if !s.get("item_info").is_some_and(Json::is_object) {
            s.insert("item_info".into(), json!({}));
        }
        if let Some(Json::Object(m)) = s.get_mut("item_info") {
            m.insert(key, Json::Object(info));
        }
        count += 1;
    }
    let changed = *s != before;
    let (_ch, maxed) = crate::nodes::max_worn_gear(c, cat, opts);
    (changed || !maxed.is_empty()).then_some(count)
}

/// items.add_item's keyword arguments.
#[derive(Clone, Debug, Default)]
pub struct AddItem {
    pub bucket: Option<i64>,
    /// a named slot (with `to_account`): that slot exactly
    pub slot: Option<i64>,
    pub equip_slot: Option<i64>,
    pub to_account: bool,
    pub equip: bool,
    pub equip_if_empty: bool,
    pub pattern: Option<i64>,
    pub stats: Option<BTreeMap<i64, i64>>,
    pub pattern_source: Option<String>,
    pub custom: Option<String>,
    /// fr2's CTX at the creation: the loot table's ilvl_stage / the purchase stage
    pub stage: Option<String>,
    /// fr2's CTX.purchase: (vendor row, offer)
    pub purchase: Option<(i64, i64)>,
}

#[allow(clippy::too_many_arguments)] // (items.add_item's keyword arguments)
/// items.add_item (the old short form): one INSTANCED item for the character (or the account's vault).
pub fn add_item(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    index: i64,
    bucket: Option<i64>,
    equip_slot: Option<i64>,
    pattern: Option<i64>,
    pattern_source: Option<String>,
    opts: &ItemOptions,
) -> Result<(items::Changes, Map<String, Json>), String> {
    let args = AddItem {
        bucket,
        equip_slot,
        pattern,
        pattern_source,
        ..Default::default()
    };
    add_item_with(c, inv, cat, index, &args, opts)
}

/// The error text of a full bucket (items.BucketFull): fr2's engram_room overflow reacts to it.
pub const BUCKET_FULL: &str = "is full:";

/// items.add_item with every keyword, then the XeniaDestiny wrappers of the prod stack (crate::econ: FR2 engram_room /
/// ilvl stamp, progression earn_item) in their wrapping order. -> (Changes, note)
pub fn add_item_with(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    index: i64,
    args: &AddItem,
    opts: &ItemOptions,
) -> Result<(items::Changes, Map<String, Json>), String> {
    crate::econ::add_item(c, inv, cat, index, args, opts)
}

/// items.add_item itself (no wrapper).
pub fn add_item_core(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    index: i64,
    args: &AddItem,
    opts: &ItemOptions,
) -> Result<(items::Changes, Map<String, Json>), String> {
    let s = items::state_mut(c, true).ok_or("no state")?;
    let (slot, to_account) = match args.slot {
        None => {
            let mut bucket = args.bucket;
            if bucket.is_none() {
                if let Some(e) = args.equip_slot {
                    bucket = cat.equip_bucket.get(&e).copied();
                }
            }
            if bucket.is_none() {
                bucket = cat.item_get(index, "bucket").and_then(int_of);
            }
            let bucket = bucket.ok_or_else(|| {
                format!("the bucket of item {index} is not known: name \"bucket\" or \"slot\" in the entry, list the item under \"items\", or give ws_item_catalog_file")
            })?;
            let (first, count, scope) = *cat
                .buckets
                .get(&bucket)
                .ok_or_else(|| format!("bucket {bucket} is not in the bucket table"))?;
            let used: BTreeSet<i64> = if scope == 1 {
                items::account_slots(inv).into_keys().collect()
            } else {
                slots(s).into_keys().collect()
            };
            let slot = (first..first + count)
                .find(|x| !used.contains(x))
                .ok_or_else(|| {
                    format!(
                        "bucket {bucket} (slots {first}-{}) {BUCKET_FULL} {count} of {count} slots used",
                        first + count - 1
                    )
                })?;
            (slot, scope == 1)
        }
        Some(sl) => {
            let used = if args.to_account {
                items::account_slots(inv).contains_key(&sl)
            } else {
                slots(s).contains_key(&sl)
            };
            if used {
                return Err(format!(
                    "{} slot {sl} is already in use",
                    if args.to_account {
                        "account"
                    } else {
                        "character"
                    }
                ));
            }
            (sl, args.to_account)
        }
    };
    let iid = s.get("next_iid").and_then(|v| v.as_u64()).unwrap_or(0);
    s.insert("next_iid".into(), json!(iid + 1));
    let entry = items::Entry {
        index,
        iid,
        quantity: 1,
    };
    let mut ch = items::Changes::default();
    let ej = json!([index, iid, 1]);
    if to_account {
        if !inv.get("slots").is_some_and(Json::is_object) {
            inv.insert("slots".into(), json!({}));
        }
        if let Some(Json::Object(m)) = inv.get_mut("slots") {
            m.insert(slot.to_string(), ej);
        }
        ch.account_slots.insert(slot, Some(entry));
    } else {
        if !s.get("slots").is_some_and(Json::is_object) {
            s.insert("slots".into(), json!({}));
        }
        if let Some(Json::Object(m)) = s.get_mut("slots") {
            m.insert(slot.to_string(), ej);
        }
        ch.char_slots.insert(slot, Some(entry));
    }
    ch.items.push((iid, to_account));
    let (pattern, pattern_source) = match args.pattern {
        Some(p) => (
            Some(p),
            Some(
                args.pattern_source
                    .clone()
                    .unwrap_or_else(|| "given with the entry".into()),
            ),
        ),
        None => {
            let p = cat.item_get(index, "pattern").and_then(int_of);
            let ps = cat
                .item_get(index, "pattern_source")
                .and_then(Json::as_str)
                .map(str::to_string)
                .or_else(|| p.map(|_| cat.source.clone()));
            (p, ps)
        }
    };
    let target = args
        .equip_slot
        .or_else(|| cat.item_get(index, "equip_slot").and_then(int_of));
    let mut info = Map::new();
    if let Some(p) = pattern {
        info.insert("pattern".into(), json!(p));
        if let Some(ps) = &pattern_source {
            info.insert("pattern_source".into(), json!(ps));
        }
    }
    if let Some(st) = args.stats.as_ref().filter(|m| !m.is_empty()) {
        let m: Map<String, Json> = st.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
        info.insert("stats".into(), Json::Object(m));
    }
    if let Some(t) = target {
        info.insert("equip_slot".into(), json!(t));
    }
    if let Some(st) = cat
        .item_get(index, "stats")
        .filter(|v| crate::config::truthy(v))
    {
        info.insert("def_stats".into(), st.clone());
    }
    if subclass(index).is_none() {
        for (k, v) in item_extras(cat, index, target, opts) {
            if k != "missing_perks" {
                info.insert(k, v);
            }
        }
    }
    if let Some(name) = &args.custom {
        info.insert("custom".into(), json!(name));
    }
    if !s.get("item_info").is_some_and(Json::is_object) {
        s.insert("item_info".into(), json!({}));
    }
    if let Some(Json::Object(m)) = s.get_mut("item_info") {
        m.insert(iid.to_string(), Json::Object(info));
    }
    let mut worn = None;
    if !to_account {
        if let Some(t) = target {
            if args.equip || (args.equip_if_empty && !items::equipped(s).contains_key(&t)) {
                if !(0..items::EQUIPMENT_SLOTS).contains(&t) {
                    return Err(format!("equipment slot {t} out of range"));
                }
                items::wear(s, t, iid);
                ch.equipped = true;
                worn = Some(t);
            }
        }
    }
    let mut note = Map::new();
    note.insert("index".into(), json!(index));
    note.insert("instance_id".into(), json!(format!("0x{iid:016X}")));
    note.insert("slot".into(), json!(slot));
    if to_account {
        note.insert("account".into(), json!(true));
    }
    if let Some(w) = worn {
        note.insert("equipped_in".into(), json!(w));
    }
    if let Some(p) = pattern {
        note.insert("pattern".into(), json!(p));
        note.insert("pattern_source".into(), json!(pattern_source));
    }
    Ok((ch, note))
}

/// items.add_stack: a stack item (currency, materials) added to the stack of that index in its bucket, or a new one;
/// `slot` given = that slot exactly. -> (Changes, note)
#[allow(clippy::too_many_arguments)]
pub fn add_stack(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    index: i64,
    quantity: i64,
    bucket: Option<i64>,
    slot: Option<(i64, bool)>,
) -> Result<(items::Changes, Map<String, Json>), String> {
    let s = items::state_mut(c, true).ok_or("no state")?;
    let (slot, to_account) = match slot {
        Some((sl, acc)) => {
            let have = if acc {
                items::account_slots(inv)
            } else {
                slots(s)
            };
            if let Some(e) = have.get(&sl) {
                if e.index != index || e.iid != 0 {
                    return Err(format!(
                        "{} slot {sl} holds another item",
                        if acc { "account" } else { "character" }
                    ));
                }
            }
            (sl, acc)
        }
        None => {
            let bucket = bucket
                .or_else(|| cat.item_get(index, "bucket").and_then(int_of))
                .ok_or_else(|| format!("the bucket of stack item {index} is not known: name \"bucket\" or \"slot\" in the entry, list the item under \"items\", or give ws_item_catalog_file"))?;
            let (first, count, scope) = *cat
                .buckets
                .get(&bucket)
                .ok_or_else(|| format!("bucket {bucket} is not in the bucket table"))?;
            let acc = scope == 1;
            let have = if acc {
                items::account_slots(inv)
            } else {
                slots(s)
            };
            let sl = (first..first + count)
                .find(|x| have.get(x).is_some_and(|e| e.index == index && e.iid == 0))
                .or_else(|| (first..first + count).find(|x| !have.contains_key(x)))
                .ok_or_else(|| {
                    format!(
                        "bucket {bucket} (slots {first}-{}) is full: {count} of {count} slots used",
                        first + count - 1
                    )
                })?;
            (sl, acc)
        }
    };
    let have = if to_account {
        items::account_slots(inv)
    } else {
        slots(s)
    };
    let old = have.get(&slot).map_or(0, |e| e.quantity);
    let total = (old + quantity).max(0);
    let mut ch = items::Changes::default();
    let target: &mut Map<String, Json> = if to_account {
        if !inv.get("slots").is_some_and(Json::is_object) {
            inv.insert("slots".into(), json!({}));
        }
        inv.get_mut("slots")
            .and_then(Json::as_object_mut)
            .ok_or("no slots")?
    } else {
        s.get_mut("slots")
            .and_then(Json::as_object_mut)
            .ok_or("no slots")?
    };
    let changed = if total != 0 {
        target.insert(slot.to_string(), json!([index, 0, total]));
        Some(items::Entry {
            index,
            iid: 0,
            quantity: total,
        })
    } else {
        target.remove(&slot.to_string());
        None
    };
    if to_account {
        ch.account_slots.insert(slot, changed);
    } else {
        ch.char_slots.insert(slot, changed);
    }
    let mut note = Map::new();
    note.insert("index".into(), json!(index));
    note.insert("slot".into(), json!(slot));
    if to_account {
        note.insert("account".into(), json!(true));
    }
    note.insert("quantity".into(), json!(quantity));
    note.insert("total".into(), json!(total));
    Ok((ch, note))
}

pub const VAULT_VENDOR: i64 = 27;

/// items.VAULT_BUCKETS (F755 / F740): source bucket -> destination (-1 = the item's own bucket).
pub fn vault_buckets() -> BTreeMap<i64, i64> {
    [
        (2, 24),
        (3, 24),
        (4, 24),
        (7, 22),
        (8, 22),
        (9, 22),
        (10, 22),
        (11, 22),
        (1, 23),
        (5, 23),
        (12, 23),
        (13, 23),
        (14, 23),
        (25, 23),
        (27, 23),
        (22, -1),
        (23, -1),
        (24, -1),
    ]
    .into_iter()
    .collect()
}

/// items.own_bucket over an item_info map.
fn own_bucket(cat: &Catalog, info: Option<&Map<String, Json>>, index: i64) -> Option<i64> {
    if let Some(b) = info
        .and_then(|i| i.get("equip_slot"))
        .and_then(int_of)
        .and_then(|sl| cat.equip_bucket.get(&sl).copied())
    {
        return Some(b);
    }
    if let Some(b) = cat.item_get(index, "bucket").and_then(int_of) {
        return Some(b);
    }
    cat.item_get(index, "equip_slot")
        .and_then(int_of)
        .and_then(|sl| cat.equip_bucket.get(&sl).copied())
}

/// items.transfer_item (WorldServer 405 on the vault).
#[allow(clippy::too_many_arguments)]
pub fn transfer_item(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    vendor: i64,
    source_bucket: i64,
    iid: u64,
    index: i64,
    quantity: i64,
    vault_map: Option<&Json>,
) -> Result<(items::Changes, Map<String, Json>), String> {
    if vendor != VAULT_VENDOR {
        return Err(format!(
            "vendor row {vendor} is not the vault ({VAULT_VENDOR})"
        ));
    }
    let map: BTreeMap<i64, i64> = match vault_map.and_then(Json::as_object) {
        Some(m) => m
            .iter()
            .filter_map(|(k, v)| Some((k.parse().ok()?, int_of(v)?)))
            .collect(),
        None => vault_buckets(),
    };
    let src = source_bucket;
    let (first, count, scope) = *cat
        .buckets
        .get(&src)
        .ok_or_else(|| format!("bucket {src} is not in the bucket table"))?;
    items::state_mut(c, true).ok_or("no state")?;
    let s = items::state(c).cloned().unwrap_or_default();
    let src_slots = if scope == 1 {
        items::account_slots(inv)
    } else {
        slots(&s)
    };
    let mut index = index;
    let slot = if iid != 0 {
        let sl = (first..first + count)
            .find(|x| src_slots.get(x).is_some_and(|e| e.iid == iid))
            .ok_or_else(|| {
                format!(
                    "instance {iid:#x} is not in bucket {src} (slots {first}-{})",
                    first + count - 1
                )
            })?;
        index = src_slots[&sl].index;
        if scope == 0 && items::equipped(&s).values().any(|v| *v == iid) {
            return Err("the item is worn".into());
        }
        if subclass(index).is_some() {
            return Err("a subclass does not go into the vault".into());
        }
        sl
    } else {
        (first..first + count)
            .find(|x| {
                src_slots
                    .get(x)
                    .is_some_and(|e| e.index == index && e.iid == 0)
            })
            .ok_or_else(|| format!("no stack of item {index} in bucket {src}"))?
    };
    let mut dest = *map
        .get(&src)
        .ok_or_else(|| format!("the vault takes nothing from bucket {src} (ws_vault_buckets)"))?;
    if !inv.get("item_info").is_some_and(Json::is_object) {
        inv.insert("item_info".into(), json!({}));
    }
    let key = iid.to_string();
    if dest < 0 {
        let info = if scope == 1 {
            inv.get("item_info")
                .and_then(|m| m.get(&key))
                .and_then(Json::as_object)
                .cloned()
        } else {
            items::item_info(&s, iid).cloned()
        };
        dest = own_bucket(cat, if iid != 0 { info.as_ref() } else { None }, index)
            .ok_or_else(|| format!("the bucket item {index} belongs in is not known"))?;
    }
    let (d_first, d_count, d_scope) = *cat
        .buckets
        .get(&dest)
        .ok_or_else(|| format!("destination bucket {dest} is not in the bucket table"))?;
    let mut note = Map::new();
    for (k, v) in [
        ("vendor", json!(vendor)),
        ("from_bucket", json!(src)),
        ("from_slot", json!(slot)),
        ("to_bucket", json!(dest)),
        ("index", json!(index)),
        ("to_account", json!(d_scope == 1)),
    ] {
        note.insert(k.into(), v);
    }
    let mut ch = items::Changes::default();
    if iid != 0 {
        let d_slots = if d_scope == 1 {
            items::account_slots(inv)
        } else {
            slots(&s)
        };
        let to_slot = (d_first..d_first + d_count)
            .find(|x| !d_slots.contains_key(x))
            .ok_or_else(|| {
                format!(
                    "bucket {dest} (slots {d_first}-{}) is full: {d_count} of {d_count} slots used",
                    d_first + d_count - 1
                )
            })?;
        let entry = src_slots[&slot];
        let st = items::state_mut(c, true).ok_or("no state")?;
        // take it out
        let raw_entry = {
            let from: &mut Map<String, Json> = if scope == 1 {
                inv.get_mut("slots")
                    .and_then(Json::as_object_mut)
                    .ok_or("no slots")?
            } else {
                st.get_mut("slots")
                    .and_then(Json::as_object_mut)
                    .ok_or("no slots")?
            };
            from.remove(&slot.to_string()).unwrap_or(json!([
                entry.index,
                entry.iid,
                entry.quantity
            ]))
        };
        if scope == 1 {
            ch.account_slots.insert(slot, None);
        } else {
            ch.char_slots.insert(slot, None);
        }
        {
            if d_scope == 1 && !inv.get("slots").is_some_and(Json::is_object) {
                inv.insert("slots".into(), json!({}));
            }
            let to: &mut Map<String, Json> = if d_scope == 1 {
                inv.get_mut("slots")
                    .and_then(Json::as_object_mut)
                    .ok_or("no slots")?
            } else {
                st.get_mut("slots")
                    .and_then(Json::as_object_mut)
                    .ok_or("no slots")?
            };
            to.insert(to_slot.to_string(), raw_entry);
        }
        if d_scope == 1 {
            ch.account_slots.insert(to_slot, Some(entry));
        } else {
            ch.char_slots.insert(to_slot, Some(entry));
        }
        ch.items.push((iid, d_scope == 1));
        let info = if scope == 1 {
            // (the Python's `vault_info.pop(str(iid)) or vault_info.pop(iid)`: an EMPTY record is falsy and is lost here)
            inv.get_mut("item_info")
                .and_then(Json::as_object_mut)
                .and_then(|m| m.remove(&key))
                .filter(|v| v.as_object().is_none_or(|o| !o.is_empty()))
        } else {
            st.get_mut("item_info")
                .and_then(Json::as_object_mut)
                .and_then(|m| m.remove(&key))
        };
        if let Some(info) = info {
            if d_scope == 1 {
                if let Some(m) = inv.get_mut("item_info").and_then(Json::as_object_mut) {
                    m.insert(key.clone(), info);
                }
            } else if let Some(m) = st.get_mut("item_info").and_then(Json::as_object_mut) {
                m.insert(key.clone(), info);
            }
        }
        if d_scope == 1 {
            let kept: Vec<Json> = st
                .get("loadout_iids")
                .and_then(Json::as_array)
                .map(|a| {
                    a.iter()
                        .filter(|v| v.as_u64() != Some(iid))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            st.insert("loadout_iids".into(), Json::Array(kept));
        }
        note.insert("instance_id".into(), json!(format!("0x{iid:016X}")));
        note.insert("to_slot".into(), json!(to_slot));
        note.insert("quantity".into(), json!(1));
        return Ok((ch, note));
    }
    let have = src_slots[&slot].quantity;
    let n = if quantity > 0 {
        have.min(quantity)
    } else {
        have
    };
    let (d1, added) = add_stack(c, inv, cat, index, n, Some(dest), None)?;
    ch.merge(d1);
    let (d2, _) = add_stack(c, inv, cat, index, -n, None, Some((slot, scope == 1)))?;
    ch.merge(d2);
    note.insert("quantity".into(), json!(n));
    note.insert(
        "to_slot".into(),
        added.get("slot").cloned().unwrap_or(Json::Null),
    );
    note.insert(
        "total".into(),
        added.get("total").cloned().unwrap_or(Json::Null),
    );
    Ok((ch, note))
}

/// items.engram_of: an engram index -> (kind, tier).
pub fn engram_of(index: i64) -> Option<(&'static str, &'static str)> {
    for second in [0, crate::content::ENGRAM_SECOND_SET] {
        for (kind, base, _) in crate::content::ENGRAM_KINDS {
            let off = index - base - second;
            if let Some((tier, _)) = crate::content::ENGRAM_TIERS.iter().find(|t| t.1 == off) {
                return Some((kind, tier));
            }
        }
    }
    None
}

/// items.stack_total: the owned stacks of an index (character and account).
pub fn stack_total(c: &Map<String, Json>, inv: &Map<String, Json>, index: i64) -> i64 {
    let s = items::state(c).cloned().unwrap_or_default();
    slots(&s)
        .values()
        .chain(items::account_slots(inv).values())
        .filter(|e| e.index == index && e.iid == 0)
        .map(|e| e.quantity)
        .sum()
}

/// items.take_items: `amount` of an index from its stacks (the account's first, then the character's) or the character's
/// unworn instanced items of that index.
pub fn take_items(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    index: i64,
    amount: i64,
) -> Result<items::Changes, String> {
    let mut ch = items::Changes::default();
    let mut left = amount;
    for to_account in [true, false] {
        let have = if to_account {
            items::account_slots(inv)
        } else {
            items::state(c).map(slots).unwrap_or_default()
        };
        for (slot, e) in have {
            if left <= 0 {
                break;
            }
            if e.index != index {
                continue;
            }
            if e.iid != 0 {
                // an instanced item of the character that is not worn (a bounty's reward item, an engram price)
                let worn = items::state(c)
                    .is_some_and(|s| items::equipped(s).values().any(|v| *v == e.iid));
                if !to_account && !worn {
                    let buckets: BTreeSet<i64> = bucket_of_slot(cat, slot).into_iter().collect();
                    let only: BTreeSet<u64> = [e.iid].into_iter().collect();
                    let (d, _) = remove_unequipped(c, cat, &buckets, Some(&only));
                    ch.merge(d);
                    left -= 1;
                }
                continue;
            }
            let n = left.min(e.quantity);
            let (d, _) = add_stack(c, inv, cat, index, -n, None, Some((slot, to_account)))?;
            ch.merge(d);
            left -= n;
        }
    }
    if left > 0 {
        return Err(format!(
            "item {index}: {amount} needed, {} owned",
            amount - left
        ));
    }
    Ok(ch)
}

/// items.consume_item: one taken from the character's (or the account's) stack of a consumable.
pub fn consume_item(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    index: i64,
) -> Result<(items::Changes, Map<String, Json>), String> {
    if !cat
        .item_get(index, "consumable")
        .is_some_and(crate::config::truthy)
    {
        return Err(format!(
            "item {index} is not a consumable this server knows"
        ));
    }
    for to_account in [false, true] {
        let have = if to_account {
            items::account_slots(inv)
        } else {
            items::state(c).map(slots).unwrap_or_default()
        };
        for (slot, e) in have {
            if e.index == index && e.iid == 0 && e.quantity > 0 {
                let (d, mut note) =
                    add_stack(c, inv, cat, index, -1, None, Some((slot, to_account)))?;
                note.insert("consumed".into(), json!(1));
                note.insert(
                    "ammo".into(),
                    cat.item_get(index, "ammo").cloned().unwrap_or(Json::Null),
                );
                return Ok((d, note));
            }
        }
    }
    Err(format!("no stack of item {index} is owned"))
}

/// items.item_action_kind.
pub fn item_action_kind(
    cat: &Catalog,
    s: &Map<String, Json>,
    index: i64,
    iid: u64,
) -> Map<String, Json> {
    let research = cat.research.get(&index).cloned().unwrap_or(Json::Null);
    let tier = cat
        .item_get(index, "tier")
        .and_then(Json::as_str)
        .map(str::to_lowercase)
        .or_else(|| {
            research
                .get("tier")
                .and_then(Json::as_str)
                .map(str::to_lowercase)
        })
        .filter(|t| !t.is_empty());
    let mut out = Map::new();
    let engram = engram_of(index);
    if cat
        .item_get(index, "engram")
        .is_some_and(crate::config::truthy)
        || engram.is_some()
        || research.get("item_type").and_then(int_of) == Some(8)
    {
        out.insert("action".into(), json!("discard"));
        out.insert("kind".into(), json!("engram"));
        out.insert(
            "tier".into(),
            json!(tier.or_else(|| engram.map(|e| e.1.to_string()))),
        );
        return out;
    }
    if iid == 0 {
        let material = cat
            .item_get(index, "material")
            .is_some_and(crate::config::truthy)
            || research.get("bucket_name").and_then(Json::as_str) == Some("BUCKET_MATERIALS");
        out.insert("action".into(), json!("discard"));
        out.insert(
            "kind".into(),
            json!(if material { "material" } else { "stack" }),
        );
        out.insert("tier".into(), json!(tier));
        return out;
    }
    let slot = items::item_info(s, iid)
        .and_then(|i| i.get("equip_slot"))
        .and_then(int_of)
        .or_else(|| cat.item_get(index, "equip_slot").and_then(int_of))
        .or_else(|| {
            let (slot, _) = slots(s).into_iter().find(|(_, e)| e.iid == iid)?;
            cat.buckets
                .iter()
                .find(|(_, (f, n, sc))| *sc == 0 && (*f..f + n).contains(&slot))
                .and_then(|(b, _)| {
                    cat.equip_bucket
                        .iter()
                        .find(|(_, eb)| *eb == b)
                        .map(|(e, _)| *e)
                })
        });
    let kind = match slot {
        Some(0) => Some("subclass"),
        Some(6..=8) => Some("weapon"),
        Some(9) => Some("ship"),
        Some(10) => Some("sparrow"),
        Some(11) => Some("ghost"),
        Some(12) => Some("emblem"),
        Some(13) => Some("shader"),
        Some(s) if ARMOUR_SLOTS.contains(&s) => Some("armour"),
        _ => None,
    };
    let kind = kind.unwrap_or(match research.get("item_type").and_then(int_of) {
        Some(3) => "weapon",
        Some(2) => "armour",
        _ => "item",
    });
    let action = if ["weapon", "armour", "item"].contains(&kind) {
        "dismantle"
    } else {
        "discard"
    };
    out.insert("action".into(), json!(action));
    out.insert("kind".into(), json!(kind));
    out.insert("tier".into(), json!(tier));
    out.insert("equip_slot".into(), json!(slot));
    out
}

/// items.discard_item (402 with ws_item_discard): the item or `quantity` of a stack taken away.
pub fn discard_item(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    instanced: bool,
    iid: u64,
    index: i64,
    quantity: Option<i64>,
) -> Result<(items::Changes, Map<String, Json>), String> {
    items::state_mut(c, true).ok_or("no state")?;
    let s = items::state(c).cloned().unwrap_or_default();
    let mut ch = items::Changes::default();
    if instanced {
        let found = slots(&s)
            .into_iter()
            .find(|(_, e)| e.iid == iid)
            .map(|(sl, e)| (false, sl, e))
            .or_else(|| {
                items::account_slots(inv)
                    .into_iter()
                    .find(|(_, e)| e.iid == iid)
                    .map(|(sl, e)| (true, sl, e))
            });
        let (where_acc, slot, entry) = found.ok_or_else(|| {
            format!("the character does not own an item with instance id {iid:#x}")
        })?;
        if items::equipped(&s).values().any(|v| *v == iid) {
            return Err("the item is worn".into());
        }
        if subclass(entry.index).is_some() {
            return Err("a subclass is not discarded".into());
        }
        let mut note = item_action_kind(cat, &s, entry.index, iid);
        let st = items::state_mut(c, true).ok_or("no state")?;
        if where_acc {
            if let Some(m) = inv.get_mut("slots").and_then(Json::as_object_mut) {
                m.remove(&slot.to_string());
            }
            ch.account_slots.insert(slot, None);
        } else {
            if let Some(m) = st.get_mut("slots").and_then(Json::as_object_mut) {
                m.remove(&slot.to_string());
            }
            ch.char_slots.insert(slot, None);
            let kept: Vec<Json> = st
                .get("loadout_iids")
                .and_then(Json::as_array)
                .map(|a| {
                    a.iter()
                        .filter(|v| v.as_u64() != Some(iid))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            st.insert("loadout_iids".into(), Json::Array(kept));
        }
        if let Some(m) = st.get_mut("item_info").and_then(Json::as_object_mut) {
            m.remove(&iid.to_string());
        }
        note.insert("index".into(), json!(entry.index));
        note.insert(
            "index_sent".into(),
            if index != entry.index {
                json!(index)
            } else {
                Json::Null
            },
        );
        note.insert("instance_id".into(), json!(format!("0x{iid:016X}")));
        note.insert("slot".into(), json!(slot));
        note.insert(
            "account".into(),
            if where_acc { json!(true) } else { Json::Null },
        );
        note.insert("quantity".into(), json!(1));
        return Ok((ch, note));
    }
    let owned = stack_total(c, inv, index);
    if owned <= 0 {
        return Err(format!("no stack of item {index} is owned"));
    }
    let n = match quantity {
        Some(q) if q > 0 => owned.min(q),
        _ => 1,
    };
    let ch = take_items(c, inv, cat, index, n)?;
    let s2 = items::state(c).cloned().unwrap_or_default();
    let mut note = item_action_kind(cat, &s2, index, 0);
    note.insert("index".into(), json!(index));
    note.insert("quantity".into(), json!(n));
    note.insert("left".into(), json!(owned - n));
    Ok((ch, note))
}

/// items.dismantle_tables.
pub fn dismantle_tables(kind: Option<&str>, tier: Option<&str>, prefix: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let (Some(k), Some(t)) = (kind, tier) {
        out.push(format!("{prefix}:{k}:{t}"));
    }
    if let Some(k) = kind {
        out.push(format!("{prefix}:{k}"));
    }
    out.push(prefix.to_string());
    out
}

/// items._bucket_of_slot: the character-scope bucket whose range holds an inventory slot.
pub fn bucket_of_slot(cat: &Catalog, slot: i64) -> Option<i64> {
    cat.buckets
        .iter()
        .find(|(_, (first, count, scope))| *scope == 0 && *first <= slot && slot < first + count)
        .map(|(b, _)| *b)
}

/// items.free_slot: the first free slot of a bucket's range -> (slot, scope), else the BucketFull text.
pub fn free_slot(cat: &Catalog, bucket: i64, used: &BTreeSet<i64>) -> Result<(i64, i64), String> {
    let (first, count, scope) = *cat
        .buckets
        .get(&bucket)
        .ok_or_else(|| format!("bucket {bucket} is not in the bucket table"))?;
    (first..first + count)
        .find(|s| !used.contains(s))
        .map(|s| (s, scope))
        .ok_or_else(|| {
            format!(
                "bucket {bucket} (slots {first}-{}) {BUCKET_FULL} {count} of {count} slots used",
                first + count - 1
            )
        })
}

/// items.remove_unequipped: every unworn instanced item of these buckets (only: these instance ids) out of the character's
/// slots, its item_info and loadout id gone. -> (Changes, [removed: {slot, index, instance_id}])
pub fn remove_unequipped(
    c: &mut Map<String, Json>,
    cat: &Catalog,
    buckets: &BTreeSet<i64>,
    only: Option<&BTreeSet<u64>>,
) -> (items::Changes, Vec<Json>) {
    let mut ch = items::Changes::default();
    let mut removed = Vec::new();
    let Some(s) = items::state_mut(c, true) else {
        return (ch, removed);
    };
    let worn: BTreeSet<u64> = items::equipped(s).values().copied().collect();
    let mut gone = BTreeSet::new();
    for (slot, e) in slots(s) {
        if e.iid == 0
            || worn.contains(&e.iid)
            || !bucket_of_slot(cat, slot).is_some_and(|b| buckets.contains(&b))
            || subclass(e.index).is_some()
            || only.is_some_and(|o| !o.contains(&e.iid))
        {
            continue;
        }
        if let Some(m) = s.get_mut("slots").and_then(Json::as_object_mut) {
            m.remove(&slot.to_string());
        }
        if let Some(m) = s.get_mut("item_info").and_then(Json::as_object_mut) {
            m.remove(&e.iid.to_string());
        }
        ch.char_slots.insert(slot, None);
        gone.insert(e.iid);
        removed.push(
            json!({"slot": slot, "index": e.index, "instance_id": format!("0x{:016X}", e.iid)}),
        );
    }
    if !gone.is_empty() {
        let kept: Vec<Json> = s
            .get("loadout_iids")
            .and_then(Json::as_array)
            .map(|a| {
                a.iter()
                    .filter(|v| !v.as_u64().is_some_and(|i| gone.contains(&i)))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        s.insert("loadout_iids".into(), Json::Array(kept));
    }
    (ch, removed)
}
