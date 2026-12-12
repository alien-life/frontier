//! PROGRESSION (XeniaDestiny/server/handlers/progression_x360.py, research/npe/PLAN_PROGRESSION.md): earned subclasses (XP on the
//! worn subclass, the grenade / jump / Super nodes switched on as its grid level reaches them, the second subclass at second_level),
//! earned gear (an item keeps only the nodes its grid level reaches; PF5 drop_unlock), the subclass node perks (PF5), the gear node
//! words (PFX-A) and the bonus perks (PFX-B). The item-layer half; the request half (802 prices) is in crate::session.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value as Json};

use crate::catalog::Catalog;
use crate::config::int_of;
use crate::items::{self, ItemOptions, ARMOUR_SLOTS, WEAPON_PERK_COUNT, WEAPON_SLOTS};
use crate::nodes;

/// progression_x360.ROLE_ORDER: (SUBCLASSES key, ROLES index), grid level 2, 3, 4.
const ROLE_ORDER: [(&str, usize); 3] = [("grenade", 0), ("jump", 3), ("super", 1)];
pub const KILL_TRIGGERS: [&str; 2] = ["squad_kill", "incident"];

/// {node: {step: (modifier words, perks)}} of one grid row (node_words_x360.json).
pub type NodeWordsRow = BTreeMap<i64, BTreeMap<i64, (Vec<i64>, Vec<i64>)>>;

/// A subclass item's grid: (row, nodes, grid_info steps, (progression steps, repeat)).
type SubGrid = (i64, BTreeMap<i64, Json>, Json, (Vec<i64>, bool));

/// The handler's configuration (DEFAULTS + xdr_progression) and the node words table.
#[derive(Debug, Clone)]
pub struct Progression {
    pub cfg: Json,
    /// FR22-1 node_costs_file (the disc's node step prices), None when unreadable
    pub node_costs: Option<Json>,
    /// {row: {node: {step: (words, perks)}}} of server/node_words_x360.json
    pub node_words: BTreeMap<i64, NodeWordsRow>,
}

impl Progression {
    pub fn load(settings: &Map<String, Json>, xd: &std::path::Path) -> Progression {
        let mut cfg = json!({
            "second_level": 15, "kept_level": 15,
            "gear_xp": {"fodder": 500, "standard": 800, "major": 3000, "ultra": 10000}, "gear_xp_default": "standard",
            "subclass_rank_scale": 1.0, "gear_notice_s": 60,
            "costs": {"weapon": {"pick": {"1652": 1}, "capstone": {"1654": 1}}, "armour": {"pick": {"class": 1}, "capstone": {"1653": 1}}},
            "free_tiers": ["common", "basic"], "capstone_tiers": ["legendary", "exotic"],
            "drop_unlock": {"columns": 0, "tiers": ["uncommon", "rare", "legendary", "exotic"], "existing": false},
            "subclass_perks": false, "tier_costs": {}, "gear_words": false, "bonus_perks": {}, "costs_source": "server",
            "disc_skip": [917, 2545, 2546, 2809],
            "node_costs_file": xd.join("design/economy/node_costs_x360.json").display().to_string(),
        });
        if let Some(given) = settings.get("xdr_progression").and_then(Json::as_object) {
            for (k, v) in given {
                if !k.starts_with('_') {
                    cfg[k] = v.clone();
                }
            }
        }
        let words_file = cfg
            .get("node_words_file")
            .and_then(Json::as_str)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| xd.join("server/node_words_x360.json"));
        let mut node_words = BTreeMap::new();
        if let Some(rows) = std::fs::read(&words_file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Json>(&b).ok())
            .and_then(|d| d.get("rows").and_then(Json::as_object).cloned())
        {
            for (row, ns) in rows {
                let Ok(row) = row.parse::<i64>() else {
                    continue;
                };
                let mut m = BTreeMap::new();
                for (n, steps) in ns.as_object().cloned().unwrap_or_default() {
                    let Ok(n) = n.parse::<i64>() else { continue };
                    let mut sm = BTreeMap::new();
                    for (k, st) in steps.as_object().cloned().unwrap_or_default() {
                        let Ok(k) = k.parse::<i64>() else { continue };
                        let words = st
                            .get("words")
                            .and_then(Json::as_array)
                            .map(|a| a.iter().filter_map(|w| w.get(0).and_then(int_of)).collect())
                            .unwrap_or_default();
                        sm.insert(k, (words, nodes::int_list(st.get("perks"))));
                    }
                    m.insert(n, sm);
                }
                node_words.insert(row, m);
            }
        }
        let node_costs = cfg
            .get("node_costs_file")
            .and_then(Json::as_str)
            .map(|p| crate::econ::fr2::resolve(xd, p))
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice::<Json>(&b).ok());
        Progression {
            cfg,
            node_costs,
            node_words,
        }
    }

    fn int(&self, key: &str, d: i64) -> i64 {
        self.cfg.get(key).and_then(int_of).unwrap_or(d)
    }
}

/// The character's progression record (item state "progression"), None before the first login under the handler.
pub fn record(c: &Map<String, Json>) -> Option<&Map<String, Json>> {
    items::state(c)?.get("progression")?.as_object()
}

fn kept_iids(rec: Option<&Map<String, Json>>) -> BTreeSet<u64> {
    rec.and_then(|r| r.get("kept_iids"))
        .and_then(Json::as_array)
        .map(|a| a.iter().filter_map(Json::as_u64).collect())
        .unwrap_or_default()
}

fn owned_subclasses(s: &Map<String, Json>) -> Vec<(i64, u64)> {
    items::slots(s)
        .values()
        .filter(|e| e.iid != 0 && items::subclass(e.index).is_some())
        .map(|e| (e.index, e.iid))
        .collect()
}

/// items.experience: the value of the character's XP progression.
pub fn experience(c: &Map<String, Json>, cat: &Catalog) -> i64 {
    items::state(c)
        .map(items::progressions)
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.0 == cat.xp_progression)
        .map_or(0, |r| r.1)
}

/// progression _grid: (row, nodes, grid_info steps, (progression steps, repeat)) of a subclass item.
fn grid(
    cat: &Catalog,
    s: &Map<String, Json>,
    index: i64,
    iid: u64,
    opts: &ItemOptions,
) -> Option<SubGrid> {
    let row = nodes::grid_row_of(s, index, iid, opts)?;
    let g = nodes::grid_nodes(cat, row)?;
    let info = cat
        .grid_info
        .get(&row)
        .filter(|i| crate::config::truthy(i))?;
    let prog = info
        .get("progression")
        .and_then(int_of)
        .or_else(|| items::subclass(index).map(|s| s.progression))?;
    let pdef = crate::gear::progression_def(cat, prog)?;
    Some((
        row,
        g,
        info.get("steps").cloned().unwrap_or(Json::Null),
        pdef,
    ))
}

fn node_need(steps: &Json, node: i64) -> Option<i64> {
    steps
        .get(node.to_string())?
        .as_array()?
        .first()?
        .get(0)
        .and_then(int_of)
}

fn fresh_nodes(index: i64) -> Vec<i64> {
    let Some(sc) = items::subclass(index) else {
        return Vec::new();
    };
    let mut v = vec![sc.melee, sc.sprint, sc.base];
    v.sort();
    v.dedup();
    v
}

fn all_nodes(index: i64) -> Vec<i64> {
    let Some(sc) = items::subclass(index) else {
        return Vec::new();
    };
    let mut v = vec![sc.melee, sc.sprint, sc.base, sc.grenade, sc.jump, sc.super_];
    v.sort();
    v.dedup();
    v
}

fn role_nodes(
    cat: &Catalog,
    s: &Map<String, Json>,
    index: i64,
    iid: u64,
    chosen: &[i64],
    opts: &ItemOptions,
) -> Option<[i64; 5]> {
    let g = grid(cat, s, index, iid, opts)?;
    let active: BTreeSet<i64> = chosen.iter().copied().collect();
    Some(nodes::subclass_abilities(&g.1, &active, false).2)
}

/// progression _init_subclass: an earned subclass item's XP, its fresh nodes, their role nodes.
fn init_subclass(
    cat: &Catalog,
    s: &mut Map<String, Json>,
    index: i64,
    iid: u64,
    xp: i64,
    opts: &ItemOptions,
) {
    let info = nodes::item_info_mut(s, iid);
    info.insert("sc_xp".into(), json!(xp));
    if info.get("nodes").is_none_or(Json::is_null) {
        info.insert("nodes".into(), json!(fresh_nodes(index)));
    }
    let chosen = nodes::int_list(info.get("nodes"));
    if let Some(rn) = role_nodes(cat, s, index, iid, &chosen, opts) {
        nodes::item_info_mut(s, iid).insert("role_nodes".into(), json!(rn));
    }
}

/// progression _keep_subclass: a kept subclass item, the top XP and the old "all" set.
fn keep_subclass(
    cat: &Catalog,
    s: &mut Map<String, Json>,
    index: i64,
    iid: u64,
    opts: &ItemOptions,
) {
    let info = nodes::item_info_mut(s, iid);
    info.insert("sc_xp".into(), json!(items::SUBCLASS_MAX_XP));
    if info.get("nodes").is_none_or(Json::is_null) {
        let all = all_nodes(index);
        info.insert("nodes".into(), json!(all));
        if let Some(rn) = role_nodes(cat, s, index, iid, &all, opts) {
            nodes::item_info_mut(s, iid).insert("role_nodes".into(), json!(rn));
        }
    }
}

/// progression mapped (public for crate::econ::add_xp).
pub fn mapped_pub(xp: i64, opts: &ItemOptions) -> i64 {
    mapped(xp, opts)
}

/// progression mapped: server experience -> the 1.00 curve's value.
fn mapped(xp: i64, opts: &ItemOptions) -> i64 {
    crate::catalog::client_xp_value(opts.xp_curve.as_ref().filter(|c| c.mapped), xp)
}

/// progression classify: the first login under the handler, "kept" or "earned".
pub fn classify(
    p: &Progression,
    c: &mut Map<String, Json>,
    inv: Option<&Map<String, Json>>,
    cat: &Catalog,
    now: i64,
    opts: &ItemOptions,
    log: &mut Vec<(&'static str, Json)>,
) {
    if record(c).is_some() {
        return;
    }
    let level = items::character_level(c).unwrap_or(1);
    let exp = experience(c, cat);
    let cid = crate::model::char_id(c);
    let Some(s) = items::state_mut(c, true) else {
        return;
    };
    let owned = owned_subclasses(s);
    let kept = owned.len() >= 2 || level >= p.int("kept_level", 15);
    let mut rec = json!({"v": 1, "mode": if kept { "kept" } else { "earned" }, "since": now});
    if kept {
        for (index, iid) in &owned {
            keep_subclass(cat, s, *index, *iid, opts);
        }
        let mut iids: BTreeSet<u64> = items::slots(s)
            .values()
            .filter(|e| e.iid != 0)
            .map(|e| e.iid)
            .collect();
        if let Some(inv) = inv {
            iids.extend(
                items::account_slots(inv)
                    .values()
                    .filter(|e| e.iid != 0)
                    .map(|e| e.iid),
            );
        }
        rec["kept_iids"] = json!(iids);
        s.insert("progression".into(), rec.clone());
    } else {
        s.insert("progression".into(), rec.clone());
        let worn = items::equipped(s).get(&0).copied();
        for (index, iid) in &owned {
            if items::item_info(s, *iid).is_none_or(|i| !i.contains_key("sc_xp")) {
                let xp = if Some(*iid) == worn {
                    mapped(exp, opts).min(items::SUBCLASS_MAX_XP)
                } else {
                    0
                };
                init_subclass(cat, s, *index, *iid, xp, opts);
            }
        }
        if let Some(w) = worn {
            if items::subclass(nodes::index_of_iid(s, w)).is_some() {
                nodes::switch_subclass_abilities(c, cat, w, opts);
            }
        }
    }
    log.push(("progression", json!({"character_id": cid, "classified": rec["mode"], "level": level,
                                    "subclasses": owned.iter().map(|o| o.0).collect::<Vec<_>>(),
                                    "kept_items": rec.get("kept_iids").and_then(Json::as_array).map(|a| a.len()).filter(|n| *n > 0)})));
}

/// progression autopick: the worn subclass's grenade / jump / Super node once its grid level allows. -> (Changes, [role])
pub fn autopick(
    c: &mut Map<String, Json>,
    cat: &Catalog,
    opts: &ItemOptions,
    log: &mut Vec<(&'static str, Json)>,
) -> (items::Changes, Vec<&'static str>) {
    let mut ch = items::Changes::default();
    let mut picked = Vec::new();
    let Some(s) = items::state(c) else {
        return (ch, picked);
    };
    let Some(iid) = items::equipped(s).get(&0).copied() else {
        return (ch, picked);
    };
    let index = nodes::index_of_iid(s, iid);
    let Some(sc) = items::subclass(index) else {
        return (ch, picked);
    };
    let Some(xp) = items::item_info(s, iid)
        .and_then(|i| i.get("sc_xp"))
        .and_then(int_of)
    else {
        return (ch, picked);
    };
    let Some(g) = grid(cat, s, index, iid, opts) else {
        return (ch, picked);
    };
    let level = crate::gear::level_for_xp(&g.3 .0, g.3 .1, xp);
    for (key, role) in ROLE_ORDER {
        let s = items::state(c).cloned().unwrap_or_default();
        let active = nodes::active_nodes(&s, index, iid, opts);
        let (_ab, found, _rn, _w) = nodes::subclass_abilities(&g.1, &active, false);
        if found[role] >= 0 {
            continue;
        }
        let node = match key {
            "grenade" => sc.grenade,
            "jump" => sc.jump,
            _ => sc.super_,
        };
        let Some(need) = node_need(&g.2, node) else {
            continue;
        };
        if need > level {
            continue;
        }
        match nodes::select_node(c, cat, iid, node, opts.node_modifier_words, opts) {
            Ok((delta, note)) => {
                ch.merge(delta);
                picked.push(key);
                log.push(("progression", json!({"character_id": crate::model::char_id(c), "autopick": key, "subclass": sc.name,
                                                "node": node, "grid_level": level, "abilities": note.get("abilities")})));
            }
            Err(e) => log.push(("progression", json!({"character_id": crate::model::char_id(c), "autopick": key, "node": node, "error": e}))),
        }
    }
    (ch, picked)
}

/// progression NOTICE_DELAY_S: the ability / subclass notices wait for the game's own LEVEL UP banner.
pub const NOTICE_DELAY_S: f64 = 4.0;

/// progression grant_second: the class's other subclass at second_level, fresh.
pub fn grant_second(
    p: &Progression,
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    opts: &ItemOptions,
    log: &mut Vec<(&'static str, Json)>,
) -> (items::Changes, Vec<i64>) {
    let level = items::character_level(c);
    if level.is_none_or(|l| l < p.int("second_level", 15)) {
        return (items::Changes::default(), Vec::new());
    }
    let (mut ch, given) = nodes::grant_subclasses(c, inv, cat, "all", opts);
    for index in &given {
        let Some(s) = items::state_mut(c, true) else {
            continue;
        };
        let iid = owned_subclasses(s)
            .into_iter()
            .find(|o| o.0 == *index)
            .map(|o| o.1);
        if let Some(iid) = iid {
            init_subclass(cat, s, *index, iid, 0, opts);
            ch.items.push((iid, false));
        }
        log.push(("progression", json!({"character_id": crate::model::char_id(c), "granted": items::subclass(*index).map(|s| s.name),
                                        "index": index, "level": level})));
        // progression_x360 grant_second's notice (Y10, AUDIT_A1 LOW): after the game's LEVEL UP banner (NOTICE_DELAY_S 4)
        if let Some(name) = items::subclass(*index).map(|s| s.name) {
            crate::econ::queue_notice(crate::econ::QueuedNotice {
                character_id: crate::model::char_id(c),
                nid: format!("prog_subclass_{index}"),
                title: format!("NEW SUBCLASS: {}", name.to_uppercase()),
                sub: "Wear it from the Character screen's Subclass slot. It starts fresh.".into(),
                ttl_s: 10.0,
                delay_s: NOTICE_DELAY_S,
            });
        }
    }
    (ch, given)
}

/// PF5 perk_column_levels: the grid levels at which the row's perk columns open.
fn perk_column_levels(cat: &Catalog, row: i64) -> Vec<i64> {
    let g = nodes::grid_nodes(cat, row).unwrap_or_default();
    let locks = crate::gear::blocker_nodes(cat, row);
    let mut out = BTreeSet::new();
    for (n, nd) in &g {
        let st = nodes::node_info_steps(cat, row, *n);
        if nd.get("hidden").is_some_and(crate::config::truthy)
            || locks.contains(n)
            || st.is_empty()
            || !(0..items::NODE_BYTES).contains(n)
        {
            continue;
        }
        let first = st[0].get(0).and_then(int_of).unwrap_or(0);
        if st
            .iter()
            .any(|x| x.get(2).is_some_and(crate::config::truthy))
            && first > 0
        {
            out.insert(first);
        }
    }
    out.into_iter().collect()
}

fn drop_unlock_level(p: &Progression, cat: &Catalog, index: i64, row: i64) -> Option<i64> {
    let du = p.cfg.get("drop_unlock").cloned().unwrap_or(Json::Null);
    let cols = du.get("columns").and_then(int_of).unwrap_or(0);
    if cols <= 0 {
        return None;
    }
    let tiers: Vec<String> = du
        .get("tiers")
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Json::as_str)
                .map(str::to_lowercase)
                .collect()
        })
        .unwrap_or_else(|| {
            ["uncommon", "rare", "legendary", "exotic"]
                .iter()
                .map(|s| s.to_string())
                .collect()
        });
    let tier = cat
        .item_get(index, "tier")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_lowercase();
    if !tiers.contains(&tier) {
        return None;
    }
    let levels = perk_column_levels(cat, row);
    if levels.is_empty() {
        return None;
    }
    Some(levels[(cols as usize).min(levels.len()) - 1])
}

fn drop_unlock_xp(
    p: &Progression,
    cat: &Catalog,
    s: &mut Map<String, Json>,
    iid: u64,
    index: i64,
    prog: (i64, i64, i64, i64),
    opts: &ItemOptions,
) -> Option<(i64, i64, i64, i64)> {
    let (xp, pr, level, row) = prog;
    let want = drop_unlock_level(p, cat, index, row)?;
    if level >= want {
        return None;
    }
    let (steps, repeat) = crate::gear::progression_def(cat, pr)?;
    let need = crate::gear::xp_for_level(&steps, repeat, want)?;
    if need <= xp {
        return None;
    }
    nodes::item_info_mut(s, iid).insert("xp".into(), json!(need));
    crate::gear::progress_of(cat, s, iid, index, opts)
}

/// progression _set_perks: an item's gear-block perks from its active nodes.
#[allow(clippy::too_many_arguments)]
fn set_perks(
    cat: &Catalog,
    s: &mut Map<String, Json>,
    iid: u64,
    index: i64,
    row: i64,
    active: &BTreeSet<i64>,
    states: &BTreeMap<i64, i64>,
    opts: &ItemOptions,
) {
    let slot = crate::gear::item_slot(cat, s, iid, index);
    let perks = nodes::perks_with_build(
        cat,
        index,
        slot,
        row,
        nodes::node_perks(cat, row, active, states),
        opts,
    );
    let info = nodes::item_info_mut(s, iid);
    if slot.is_some_and(|x| ARMOUR_SLOTS.contains(&x)) {
        info.insert("char_perks".into(), json!(perks));
    } else {
        info.insert(
            "perks".into(),
            json!(perks
                .into_iter()
                .take(WEAPON_PERK_COUNT)
                .collect::<Vec<_>>()),
        );
    }
}

fn steps_map(states: &BTreeMap<i64, i64>, keep: &BTreeSet<i64>) -> Option<Json> {
    let m: Map<String, Json> = states
        .iter()
        .filter(|(n, v)| **v > 1 && keep.contains(n))
        .map(|(n, v)| (n.to_string(), json!(v)))
        .collect();
    (!m.is_empty()).then_some(Json::Object(m))
}

/// progression earn_item: a weapon or armour piece keeps only the nodes its grid level reaches (PF5: starts at its drop level).
pub fn earn_item(
    p: &Progression,
    cat: &Catalog,
    s: &mut Map<String, Json>,
    iid: u64,
    index: i64,
    rec: Option<&Map<String, Json>>,
    opts: &ItemOptions,
) -> Option<Json> {
    let info = items::item_info(s, iid).filter(|i| !i.is_empty())?;
    if info.get("nodes").is_some_and(|n| !n.is_null()) || items::subclass(index).is_some() {
        return None;
    }
    if kept_iids(rec).contains(&iid) {
        return None;
    }
    let mut prog = crate::gear::progress_of(cat, s, iid, index, opts)?;
    if cat.grids.contains_key(&prog.3) {
        prog = drop_unlock_xp(p, cat, s, iid, index, prog, opts).unwrap_or(prog);
    }
    let (_xp, _p, level, row) = prog;
    if !cat.grids.contains_key(&row) {
        return None;
    }
    let build = nodes::active_nodes(s, index, iid, opts);
    let (full, states) = nodes::fill_nodes(cat, row, &build, &BTreeMap::new());
    let mut keep = BTreeSet::new();
    let mut kstates = BTreeMap::new();
    for n in &full {
        let st = nodes::node_info_steps(cat, row, *n);
        if st
            .first()
            .and_then(|x| x.get(0))
            .and_then(int_of)
            .is_some_and(|l| l > level)
        {
            continue;
        }
        keep.insert(*n);
        if let Some(v) = states.get(n) {
            let reached = st
                .iter()
                .filter(|x| x.get(0).and_then(int_of).unwrap_or(0) <= level)
                .count() as i64;
            if reached > 1 {
                kstates.insert(*n, reached.min(*v));
            }
        }
    }
    for n in nodes::roll_nodes(row, opts) {
        if keep.contains(&n) && !kstates.contains_key(&n) {
            kstates.insert(
                n,
                nodes::item_roll(iid, n, nodes::roll_node_steps(row, n, opts)),
            );
        }
    }
    {
        let info = nodes::item_info_mut(s, iid);
        info.insert("nodes".into(), json!(keep));
        match steps_map(
            &kstates,
            &keep
                .iter()
                .copied()
                .chain(kstates.keys().copied())
                .collect(),
        ) {
            Some(m) => {
                info.insert("node_steps".into(), m);
            }
            None => {
                info.remove("node_steps");
            }
        }
    }
    set_perks(cat, s, iid, index, row, &keep, &kstates, opts);
    let paid: Vec<String> = {
        let mut v: Vec<String> = keep
            .iter()
            .flat_map(|n| (1..=*kstates.get(n).unwrap_or(&1)).map(move |k| format!("{n}:{k}")))
            .collect();
        v.sort();
        v
    };
    let info = nodes::item_info_mut(s, iid);
    info.insert("earned".into(), json!(true));
    info.insert("paid".into(), json!(paid));
    let xp = info.get("xp").and_then(int_of).unwrap_or(0);
    let left: Vec<i64> = full.difference(&keep).copied().collect();
    let left = if left.is_empty() {
        Json::Null
    } else {
        json!(left)
    };
    let xp = if xp != 0 { json!(xp) } else { Json::Null };
    Some(
        json!({"index": index, "instance_id": format!("0x{iid:016X}"), "level": level, "kept": keep.len(), "of": full.len(),
                "left_out": left, "xp": xp}),
    )
}

/// progression unlock_existing (PF5 drop_unlock "existing").
fn unlock_existing(
    p: &Progression,
    cat: &Catalog,
    s: &mut Map<String, Json>,
    iid: u64,
    index: i64,
    rec: Option<&Map<String, Json>>,
    opts: &ItemOptions,
) -> Option<Json> {
    let du = p.cfg.get("drop_unlock").cloned().unwrap_or(Json::Null);
    let info = items::item_info(s, iid)?;
    if !du.get("existing").is_some_and(crate::config::truthy)
        || !info.get("earned").is_some_and(crate::config::truthy)
        || info.get("nodes").is_none_or(Json::is_null)
        || items::subclass(index).is_some()
    {
        return None;
    }
    if kept_iids(rec).contains(&iid) {
        return None;
    }
    let prog = crate::gear::progress_of(cat, s, iid, index, opts)?;
    if !cat.grids.contains_key(&prog.3) {
        return None;
    }
    let (_xp, _p, level, row) = drop_unlock_xp(p, cat, s, iid, index, prog, opts)?;
    let info = items::item_info(s, iid).cloned().unwrap_or_default();
    let have: BTreeSet<i64> = nodes::int_list(info.get("nodes")).into_iter().collect();
    let mut states = nodes::node_steps(Some(&info));
    let (full, fstates) = nodes::fill_nodes(cat, row, &have, &states);
    let mut added = Vec::new();
    for n in full.difference(&have) {
        let st = nodes::node_info_steps(cat, row, *n);
        if st
            .first()
            .and_then(|x| x.get(0))
            .and_then(int_of)
            .is_some_and(|l| l > level)
        {
            continue;
        }
        added.push(*n);
        if let Some(v) = fstates.get(n) {
            let reached = st
                .iter()
                .filter(|x| x.get(0).and_then(int_of).unwrap_or(0) <= level)
                .count() as i64;
            if reached > 1 {
                states.insert(*n, reached.min(*v));
            }
        }
    }
    let all: BTreeSet<i64> = have.iter().copied().chain(added.iter().copied()).collect();
    {
        let i = nodes::item_info_mut(s, iid);
        i.insert("nodes".into(), json!(all));
        match steps_map(&states, &all) {
            Some(m) => {
                i.insert("node_steps".into(), m);
            }
            None => {
                i.remove("node_steps");
            }
        }
    }
    let kst: BTreeMap<i64, i64> = states
        .iter()
        .filter(|(n, _)| all.contains(n))
        .map(|(n, v)| (*n, *v))
        .collect();
    set_perks(cat, s, iid, index, row, &all, &kst, opts);
    let i = nodes::item_info_mut(s, iid);
    if let Some(Json::Array(paid)) = i.get("paid").cloned() {
        let mut set: BTreeSet<String> = paid
            .iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect();
        for n in &added {
            for k in 1..=*states.get(n).unwrap_or(&1) {
                set.insert(format!("{n}:{k}"));
            }
        }
        i.insert("paid".into(), json!(set));
    }
    Some(
        json!({"index": index, "instance_id": format!("0x{iid:016X}"), "level": level, "xp": i.get("xp"),
                "added": if added.is_empty() { Json::Null } else { json!(added) }}),
    )
}

/// progression earn_owned: earn_item (or unlock_existing) over everything in the character's slots.
pub fn earn_owned(
    p: &Progression,
    cat: &Catalog,
    c: &mut Map<String, Json>,
    opts: &ItemOptions,
) -> Vec<Json> {
    let rec = record(c).cloned();
    let Some(s) = items::state_mut(c, false) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in items::slots(s).into_values() {
        if e.iid == 0 {
            continue;
        }
        if let Some(n) = earn_item(p, cat, s, e.iid, e.index, rec.as_ref(), opts)
            .or_else(|| unlock_existing(p, cat, s, e.iid, e.index, rec.as_ref(), opts))
        {
            out.push(n);
        }
    }
    out
}

/// progression _w_subclass_grant: the login pass (classify, earn, init, second subclass, auto-picks). -> whether to save
pub fn login(
    p: &Progression,
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    now: i64,
    opts: &ItemOptions,
    log: &mut Vec<(&'static str, Json)>,
) -> bool {
    let fresh = record(c).is_none();
    classify(p, c, Some(inv), cat, now, opts, log);
    let earned = earn_owned(p, cat, c, opts);
    if !earned.is_empty() {
        log.push((
            "progression",
            json!({"character_id": crate::model::char_id(c), "earn_items": earned}),
        ));
    }
    if let Some(s) = items::state_mut(c, true) {
        for (index, iid) in owned_subclasses(s) {
            if items::item_info(s, iid).is_none_or(|i| !i.contains_key("sc_xp")) {
                init_subclass(cat, s, index, iid, 0, opts);
            }
        }
    }
    let (_c1, given) = grant_second(p, c, inv, cat, opts, log);
    let (_c2, picked) = autopick(c, cat, opts, log);
    fresh || !given.is_empty() || !picked.is_empty() || !earned.is_empty()
}

/// _w_add_item: a weapon or armour piece the character gets from now on keeps only what its level reaches.
pub fn after_add_item(
    p: &Progression,
    c: &mut Map<String, Json>,
    cat: &Catalog,
    index: i64,
    note: &Map<String, Json>,
    opts: &ItemOptions,
    log: &mut Vec<(&'static str, Json)>,
) {
    let Some(rec) = record(c).cloned() else {
        return;
    };
    let Some(iid) = note
        .get("instance_id")
        .and_then(Json::as_str)
        .and_then(|h| u64::from_str_radix(h.trim_start_matches("0x"), 16).ok())
    else {
        return;
    };
    let Some(s) = items::state_mut(c, true) else {
        return;
    };
    if let Some(n) = earn_item(p, cat, s, iid, index, Some(&rec), opts) {
        log.push((
            "progression",
            json!({"character_id": crate::model::char_id(c), "earn_item": n}),
        ));
    }
}

/// _w_refresh_extras (after the refresh): an earned item's perks follow its nodes.
pub fn after_refresh(c: &mut Map<String, Json>, cat: &Catalog, opts: &ItemOptions) {
    let Some(s) = items::state_mut(c, false) else {
        return;
    };
    for e in items::slots(s).into_values() {
        if e.iid == 0 {
            continue;
        }
        let info = items::item_info(s, e.iid).cloned().unwrap_or_default();
        let row = info
            .get("build")
            .and_then(|b| b.get("grid_row"))
            .and_then(int_of);
        if info.get("earned").is_some_and(crate::config::truthy)
            && info.get("nodes").is_some_and(|n| !n.is_null())
        {
            if let Some(row) = row.filter(|r| cat.grids.contains_key(r)) {
                let active: BTreeSet<i64> =
                    nodes::int_list(info.get("nodes")).into_iter().collect();
                set_perks(
                    cat,
                    s,
                    e.iid,
                    e.index,
                    row,
                    &active,
                    &nodes::node_steps(Some(&info)),
                    opts,
                );
            }
        }
    }
}

/// _w_item_values: a subclass item's instance XP is its own (sc_xp).
pub fn item_values(s: &Map<String, Json>, out: &mut [(u64, frontier_codec::Value)]) {
    use frontier_codec::Value;
    for (iid, value) in out.iter_mut() {
        let Some(xp) = items::item_info(s, *iid)
            .and_then(|i| i.get("sc_xp"))
            .and_then(int_of)
        else {
            continue;
        };
        if let Value::Struct(m) = value {
            if let Some(Value::Struct(inst)) = m.get_mut(&items::ITEM_INSTANCE) {
                if let Some(Value::Struct(x)) = inst.get_mut(&0) {
                    x.insert(0, Value::int(xp));
                }
            }
        }
    }
}

/// PF5 subclass_node_perks: the perks of the worn subclass's active visible nodes.
fn subclass_node_perks(s: &Map<String, Json>, cat: &Catalog, opts: &ItemOptions) -> Vec<i64> {
    let Some(iid) = items::equipped(s).get(&0).copied() else {
        return Vec::new();
    };
    let index = nodes::index_of_iid(s, iid);
    if items::subclass(index).is_none() {
        return Vec::new();
    }
    let Some(row) = nodes::grid_row_of(s, index, iid, opts) else {
        return Vec::new();
    };
    let g = nodes::grid_nodes(cat, row).unwrap_or_default();
    if g.is_empty() {
        return Vec::new();
    }
    let visible: BTreeSet<i64> = nodes::active_nodes(s, index, iid, opts)
        .into_iter()
        .filter(|n| {
            !g.get(n)
                .and_then(|d| d.get("hidden"))
                .is_some_and(crate::config::truthy)
        })
        .collect();
    nodes::node_perks(cat, row, &visible, &BTreeMap::new())
}

/// _w_character_perks: the worn subclass's node perks first (subclass_perks).
pub fn character_perks(
    p: &Progression,
    s: &Map<String, Json>,
    out: Vec<i64>,
    cat: &Catalog,
    opts: &ItemOptions,
) -> Vec<i64> {
    if !p
        .cfg
        .get("subclass_perks")
        .is_some_and(crate::config::truthy)
    {
        return out;
    }
    let extra = subclass_node_perks(s, cat, opts);
    if extra.is_empty() {
        return out;
    }
    let mut v = Vec::new();
    for x in extra.into_iter().chain(out) {
        if !v.contains(&x) {
            v.push(x);
        }
    }
    v.truncate(items::GEAR_PERK_COUNT);
    v
}

/// PFX-A gear_node_words: the worn gear's active node steps' modifier words (armour 1-5, weapons 6-8).
fn gear_node_words(
    p: &Progression,
    s: &Map<String, Json>,
    cat: &Catalog,
    opts: &ItemOptions,
) -> Vec<i64> {
    if p.node_words.is_empty() {
        return Vec::new();
    }
    let mut wperks: Option<BTreeMap<i64, Vec<i64>>> = None;
    let mut out = Vec::new();
    for (slot, iid) in items::equipped(s) {
        if !(ARMOUR_SLOTS.contains(&slot) || WEAPON_SLOTS.contains(&slot)) || iid == 0 {
            continue;
        }
        let index = nodes::index_of_iid(s, iid);
        if index < 0 {
            continue;
        }
        let (row, states) = crate::stats::instance_grid_state(s, iid, index, opts);
        let Some(table) = row.and_then(|r| p.node_words.get(&r)) else {
            continue;
        };
        let row = row.unwrap_or(-1);
        let sent: BTreeSet<i64> = if WEAPON_SLOTS.contains(&slot) {
            let w = wperks.get_or_insert_with(|| crate::econ::weapon_perks_raw(s, cat, opts));
            w.get(&slot)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect()
        } else if let Some(f) = opts.econ.fr2.as_ref().filter(|f| f.on("armour_rolls")) {
            crate::econ::fr2::armour_sent_perks(f, s, iid, cat)
                .into_iter()
                .collect()
        } else {
            nodes::int_list(items::item_info(s, iid).and_then(|i| i.get("char_perks")))
                .into_iter()
                .collect()
        };
        let g = nodes::grid_nodes(cat, row).unwrap_or_default();
        for (n, steps) in table {
            if g.get(n)
                .and_then(|d| d.get("random"))
                .is_some_and(crate::config::truthy)
            {
                for (words, perks) in steps.values() {
                    if !perks.is_empty() && perks.iter().all(|x| sent.contains(x)) {
                        out.extend(words.iter().copied());
                    }
                }
                continue;
            }
            let have = *states.get(n).unwrap_or(&0);
            for (k, (words, _perks)) in steps {
                if *k < have {
                    out.extend(words.iter().copied());
                }
            }
        }
    }
    let mut v = Vec::new();
    for w in out {
        if !v.contains(&w) {
            v.push(w);
        }
    }
    v
}

/// _w_ability_words: the custom items' words, then the worn gear's node words (gear_words), at most 32.
pub fn ability_words(
    p: &Progression,
    s: &Map<String, Json>,
    out: Vec<i64>,
    cat: &Catalog,
    opts: &ItemOptions,
) -> Vec<i64> {
    if !p.cfg.get("gear_words").is_some_and(crate::config::truthy) {
        return out;
    }
    let extra = gear_node_words(p, s, cat, opts);
    if extra.is_empty() {
        return out;
    }
    let mut v = Vec::new();
    for w in out.into_iter().chain(extra) {
        if !v.contains(&w) {
            v.push(w);
        }
    }
    v.truncate(crate::econ::custom::ABILITY_WORDS);
    v
}

/// PFX-B bonus_perks_for: the bonus perks of a worn weapon whose configured nodes are active.
fn bonus_perks_for(
    p: &Progression,
    s: &Map<String, Json>,
    index: i64,
    iid: u64,
    opts: &ItemOptions,
) -> Vec<i64> {
    let Some(table) = p
        .cfg
        .get("bonus_perks")
        .and_then(|b| b.get(index.to_string()))
        .and_then(Json::as_object)
    else {
        return Vec::new();
    };
    let active = nodes::active_nodes(s, index, iid, opts);
    let mut rows: Vec<(i64, Vec<i64>)> = table
        .iter()
        .filter_map(|(k, v)| Some((k.parse().ok()?, nodes::int_list(Some(v)))))
        .collect();
    rows.sort_by_key(|r| r.0);
    let mut out = Vec::new();
    for (node, perks) in rows {
        if active.contains(&node) {
            for x in perks {
                if !out.contains(&x) {
                    out.push(x);
                }
            }
        }
    }
    out
}

/// _w_weapon_perks: a worn weapon's own list + its active nodes' bonus perks.
pub fn weapon_perks(
    p: &Progression,
    s: &Map<String, Json>,
    out: &mut BTreeMap<i64, Vec<i64>>,
    opts: &ItemOptions,
) {
    if !p.cfg.get("bonus_perks").is_some_and(crate::config::truthy) {
        return;
    }
    for (slot, iid) in items::equipped(s) {
        if !WEAPON_SLOTS.contains(&slot) || iid == 0 {
            continue;
        }
        let index = nodes::index_of_iid(s, iid);
        let extra = bonus_perks_for(p, s, index, iid, opts);
        if !extra.is_empty() {
            let mut own = out.get(&slot).cloned().unwrap_or_default();
            for x in extra {
                if !own.contains(&x) {
                    own.push(x);
                }
            }
            own.truncate(WEAPON_PERK_COUNT);
            out.insert(slot, own);
        }
    }
}

/// progression add_sub_xp: `amount` (1.00 units) to the worn subclass, capped at its top, then the auto-picks.
pub fn add_sub_xp(
    c: &mut Map<String, Json>,
    cat: &Catalog,
    amount: i64,
    opts: &ItemOptions,
    log: &mut Vec<(&'static str, Json)>,
) -> items::Changes {
    let mut ch = items::Changes::default();
    if amount <= 0 || record(c).is_none() {
        return ch;
    }
    let Some(s) = items::state_mut(c, false) else {
        return ch;
    };
    let Some(iid) = items::equipped(s).get(&0).copied() else {
        return ch;
    };
    let Some(have) = items::item_info(s, iid)
        .and_then(|i| i.get("sc_xp"))
        .and_then(int_of)
    else {
        return ch;
    };
    let new = items::SUBCLASS_MAX_XP.min(have + amount);
    if new == have {
        return ch;
    }
    nodes::item_info_mut(s, iid).insert("sc_xp".into(), json!(new));
    ch.items.push((iid, false));
    let (delta, _picked) = autopick(c, cat, opts, log);
    ch.merge(delta);
    ch
}

/// progression kill_rank: a kill table's rank (an FR2 table names it; a walker / boss table; else gear_xp_default).
pub fn kill_rank(p: &Progression, table: &str) -> String {
    let parts: Vec<&str> = table.split(':').collect();
    if parts.len() == 3
        && parts[0] == "fr2"
        && p.cfg.get("gear_xp").and_then(|g| g.get(parts[2])).is_some()
    {
        return parts[2].to_string();
    }
    let name = table.to_lowercase();
    if name.contains("walker") {
        return "ultra".into();
    }
    if name.contains("boss") {
        return "major".into();
    }
    p.cfg
        .get("gear_xp_default")
        .and_then(Json::as_str)
        .unwrap_or("standard")
        .to_string()
}

/// progression gear_xp: a kill's gear XP to the worn weapons and armour and, from the curve's end on, the worn subclass.
pub fn gear_xp(
    p: &Progression,
    c: &mut Map<String, Json>,
    cat: &Catalog,
    rank: &str,
    opts: &ItemOptions,
    log: &mut Vec<(&'static str, Json)>,
) -> items::Changes {
    let amount = p
        .cfg
        .get("gear_xp")
        .and_then(|g| g.get(rank))
        .and_then(int_of)
        .unwrap_or(0);
    let mut ch = items::Changes::default();
    if amount <= 0 {
        return ch;
    }
    let (delta, _notes) = items::add_gear_xp(c, cat, amount, opts);
    ch.merge(delta);
    let end = opts
        .xp_curve
        .as_ref()
        .filter(|cv| !cv.steps.is_empty() && !cv.repeat)
        .map(|cv| cv.steps.len() as i64);
    if let (Some(end), Some(level)) = (end, items::character_level(c)) {
        if level >= end {
            let scale = p
                .cfg
                .get("subclass_rank_scale")
                .and_then(Json::as_f64)
                .unwrap_or(0.0);
            ch.merge(add_sub_xp(
                c,
                cat,
                (amount as f64 * scale) as i64,
                opts,
                log,
            ));
        }
    }
    ch
}

/// progression CLASS_MATERIAL: Plasteel Plating (Titan), Sapphire Wire (Hunter), Hadronic Essence (Warlock).
fn class_material(klass: i64) -> Option<i64> {
    match klass {
        0 => Some(1649),
        1 => Some(1650),
        2 => Some(1651),
        _ => None,
    }
}

/// progression _paid: the item's paid node steps ("n:s"), made from its active nodes at the first touch; "all" for a kept one.
fn paid(
    rec: Option<&Map<String, Json>>,
    s: &mut Map<String, Json>,
    iid: u64,
    index: i64,
    opts: &ItemOptions,
) -> Json {
    if let Some(p) = items::item_info(s, iid).and_then(|i| i.get("paid")) {
        return p.clone();
    }
    if kept_iids(rec).contains(&iid) {
        nodes::item_info_mut(s, iid).insert("paid".into(), json!("all"));
        return json!("all");
    }
    let have = nodes::node_steps(items::item_info(s, iid));
    let mut v: Vec<String> = nodes::active_nodes(s, index, iid, opts)
        .into_iter()
        .flat_map(|n| (1..=*have.get(&n).unwrap_or(&1)).map(move |k| format!("{n}:{k}")))
        .collect();
    v.sort();
    nodes::item_info_mut(s, iid).insert("paid".into(), json!(v));
    json!(v)
}

/// FR22-1 seed_picked_step: the 1-based step the client shows for a seed-picked node of an item with seeds.
fn seed_picked_step(
    opts: &ItemOptions,
    row: i64,
    node: i64,
    info: &Map<String, Json>,
) -> Option<i64> {
    let seeds = crate::stats::seeds_of(Some(info)).filter(|s| !s.is_empty())?;
    let f = opts.econ.fr2.as_ref()?;
    let (idx, steps) = f
        .weapon_seed_nodes
        .get(&row)
        .and_then(|m| m.get(&node))
        .or_else(|| f.armour_seed_nodes.get(&row).and_then(|m| m.get(&node)))
        .copied()?;
    if idx < 0 || idx as usize >= seeds.len() || steps <= 0 {
        return None;
    }
    Some(seeds[idx as usize].rem_euclid(steps) + 1)
}

/// FR22-1 disc_step_cost: {item: count} the client's tooltip lists for grid `row` node `node` step `step`.
fn disc_step_cost(
    p: &Progression,
    row: i64,
    node: i64,
    step: i64,
    variant: i64,
) -> BTreeMap<i64, i64> {
    let mut cost = BTreeMap::new();
    let Some(doc) = p.node_costs.as_ref() else {
        return cost;
    };
    let steps = doc
        .get("rows")
        .and_then(|r| r.get(row.to_string()))
        .and_then(|r| r.get(node.to_string()))
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();
    if steps.is_empty() {
        return cost;
    }
    let k = (step.max(1) as usize).min(steps.len()) - 1;
    let idxs = nodes::int_list(Some(&steps[k]));
    if idxs.is_empty() {
        return cost;
    }
    let pick = if idxs.len() > 1 && variant >= 0 && (variant as usize) < idxs.len() {
        variant as usize
    } else {
        0
    };
    for e in doc
        .get("sets")
        .and_then(|s| s.get(idxs[pick].to_string()))
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default()
    {
        if let (Some(it), Some(n)) = (e.get(0).and_then(int_of), e.get(1).and_then(int_of)) {
            if n > 0 {
                *cost.entry(it).or_insert(0) += n;
            }
        }
    }
    cost
}

/// progression upgrade_plan: what an 801 / 802 on (iid, node) costs, or None (free / not priced here).
pub fn upgrade_plan(
    p: &Progression,
    c: &mut Map<String, Json>,
    cat: &Catalog,
    iid: u64,
    node: i64,
    opts: &ItemOptions,
) -> Option<Json> {
    let rec = record(c).cloned();
    let klass = crate::model::char_int(c, "class");
    let s = items::state_mut(c, false)?;
    let index = nodes::index_of_iid(s, iid);
    if index < 0 || items::subclass(index).is_some() {
        return None;
    }
    let kind = crate::gear::item_action_kind(cat, s, index, iid);
    let kind_name = kind
        .get("kind")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string();
    let tier = kind
        .get("tier")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_lowercase();
    let disc = p
        .cfg
        .get("costs_source")
        .and_then(Json::as_str)
        .unwrap_or("server")
        == "disc";
    let free: Vec<String> = p
        .cfg
        .get("free_tiers")
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Json::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if !(kind_name == "weapon" || kind_name == "armour")
        || (!disc && (tier.is_empty() || free.contains(&tier)))
    {
        return None;
    }
    let row = nodes::grid_row_of(s, index, iid, opts)?;
    let g = nodes::grid_nodes(cat, row)?;
    let nd = g.get(&node)?.clone();
    nodes::item_info_mut(s, iid);
    let paid = paid(rec.as_ref(), s, iid, index, opts);
    if paid.as_str() == Some("all") {
        return None;
    }
    let active = nodes::active_nodes(s, index, iid, opts);
    let info = items::item_info(s, iid).cloned().unwrap_or_default();
    let have = *nodes::node_steps(Some(&info)).get(&node).unwrap_or(&1);
    let n_steps = nd
        .get("steps")
        .and_then(int_of)
        .filter(|v| *v != 0)
        .unwrap_or(1);
    let random = nd.get("random").is_some_and(crate::config::truthy);
    let multi = !random && n_steps > 1;
    if crate::gear::blocker_nodes(cat, row).contains(&node)
        && (active.contains(&node) || nodes::grid_locks_mode(opts) == "off")
    {
        return None;
    }
    let step = if active.contains(&node) {
        if !multi || have >= n_steps {
            return None;
        }
        have + 1
    } else {
        1
    };
    let key = format!("{node}:{step}");
    if paid
        .as_array()
        .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(key.as_str())))
    {
        return None;
    }
    if disc {
        let shown = if random {
            seed_picked_step(opts, row, node, &info)
        } else {
            None
        };
        let variant = info.get("cost_variant").and_then(int_of).unwrap_or(0);
        let skip: Vec<i64> = nodes::int_list(p.cfg.get("disc_skip"));
        let cost: BTreeMap<i64, i64> = disc_step_cost(p, row, node, shown.unwrap_or(step), variant)
            .into_iter()
            .filter(|(i, _)| !skip.contains(i))
            .collect();
        if cost.is_empty() {
            return None;
        }
        return Some(
            json!({"cost": cost.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<Map<_, _>>(), "key": key,
                           "index": index, "kind": kind_name, "tier": tier, "node": node, "step": step, "capstone": null, "source": "disc"}),
        );
    }
    let mut cost: BTreeMap<i64, i64> = BTreeMap::new();
    let tier_pick = p
        .cfg
        .get("tier_costs")
        .and_then(|t| t.get(&tier))
        .and_then(|t| t.get(&kind_name))
        .and_then(|t| t.get("pick"))
        .cloned();
    let pick = tier_pick.unwrap_or_else(|| {
        p.cfg["costs"]
            .get(&kind_name)
            .and_then(|k| k.get("pick"))
            .cloned()
            .unwrap_or(Json::Null)
    });
    for (k, n) in pick.as_object().cloned().unwrap_or_default() {
        let mat = if k == "class" {
            class_material(klass)
        } else {
            k.parse().ok()
        };
        if let Some(m) = mat {
            *cost.entry(m).or_insert(0) += int_of(&n).unwrap_or(0);
        }
    }
    let steps_of = nodes::node_info_steps(cat, row, node);
    let need = (!steps_of.is_empty())
        .then(|| {
            steps_of[(step as usize).min(steps_of.len()) - 1]
                .get(0)
                .and_then(int_of)
        })
        .flatten();
    let top = crate::gear::grid_max_level(cat, row);
    let cap_tiers: Vec<String> = p
        .cfg
        .get("capstone_tiers")
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Json::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let capstone = matches!((need, top), (Some(n), Some(t)) if n >= t) && cap_tiers.contains(&tier);
    if capstone {
        for (k, n) in p.cfg["costs"]
            .get(&kind_name)
            .and_then(|k| k.get("capstone"))
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default()
        {
            if let Ok(m) = k.parse::<i64>() {
                *cost.entry(m).or_insert(0) += int_of(&n).unwrap_or(0);
            }
        }
    }
    if cost.is_empty() {
        return None;
    }
    Some(
        json!({"cost": cost.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<Map<_, _>>(), "key": key, "index": index,
                "kind": kind_name, "tier": tier, "node": node, "step": step, "capstone": if capstone { json!(true) } else { Json::Null }}),
    )
}

/// progression _applied: the planned step is in place after the 801.
pub fn applied(c: &Map<String, Json>, iid: u64, plan: &Json, opts: &ItemOptions) -> bool {
    let Some(s) = items::state(c) else {
        return false;
    };
    let node = plan["node"].as_i64().unwrap_or(-1);
    let index = plan["index"].as_i64().unwrap_or(-1);
    if !nodes::active_nodes(s, index, iid, opts).contains(&node) {
        return false;
    }
    let step = plan["step"].as_i64().unwrap_or(1);
    step == 1
        || *nodes::node_steps(items::item_info(s, iid))
            .get(&node)
            .unwrap_or(&1)
            >= step
}

/// progression MATERIAL_NAMES.
pub fn material_name(index: i64) -> String {
    match index {
        1649 => "Plasteel Plating",
        1650 => "Sapphire Wire",
        1651 => "Hadronic Essence",
        1652 => "Weapon Parts",
        1653 => "Ascendant Shards",
        1654 => "Ascendant Energy",
        899 => "Glimmer",
        1639 => "Spirit Bloom",
        1640 => "Relic Iron",
        1641 => "Helium Filaments",
        1642 => "Spinmetal",
        917 => "Glass Shards",
        2545 => "Radiant Shards",
        2546 => "Radiant Energy",
        1643 => "Epoch Splinter",
        _ => return format!("item {index}"),
    }
    .to_string()
}

/// progression `_cost_text`: "n Name, ..." by index.
pub fn cost_text(cost: &[(i64, i64)]) -> String {
    let mut c = cost.to_vec();
    c.sort_unstable();
    c.iter()
        .map(|(i, n)| format!("{n} {}", material_name(*i)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// progression `_w_node_select`'s refusal notice (Y10, AUDIT_A1 #8): (title "NEED <cost>", sub with where the short materials come
/// from). `short` = the cost's indexes the character has too few of.
pub fn need_notice(plan: &Json, cost: &[(i64, i64)], short: &[i64]) -> (String, String) {
    let weapon = plan.get("kind").and_then(Json::as_str) == Some("weapon");
    let short: BTreeSet<i64> = short.iter().copied().collect();
    let mut place = if weapon {
        "dismantle spare weapons".to_string()
    } else {
        "dismantle spare armour".to_string()
    };
    if short.contains(&1653) || short.contains(&1654) {
        place = format!(
            "dismantle Legendary or Exotic {}",
            if weapon { "weapons" } else { "armour" }
        );
    }
    let glimmer_only = short.len() == 1 && short.contains(&899);
    let other: Vec<i64> = short
        .iter()
        .copied()
        .filter(|i| ![899, 1652, 1653, 1654].contains(i))
        .collect();
    if glimmer_only {
        place = "earn Glimmer from kills, events and chests".into();
    } else if short.contains(&1642) {
        place = "Spinmetal comes from the Moon (coils, chests, elite kills)".into();
    } else if plan.get("source").and_then(Json::as_str) == Some("disc") && !other.is_empty() {
        place = format!(
            "earn more {}",
            other
                .iter()
                .map(|i| material_name(*i))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let title = format!("NEED {}", cost_text(cost).to_uppercase());
    let sub = if glimmer_only {
        format!("This upgrade costs Glimmer: {place}.")
    } else {
        format!("Upgrades cost materials: {place} (hold X on an item in your inventory).")
    };
    (title, sub)
}

#[cfg(test)]
mod y10_notice_tests {
    use super::*;

    #[test]
    fn need_notice_texts() {
        let plan = json!({"kind": "weapon", "source": "disc"});
        let (t, s) = need_notice(&plan, &[(1652, 2), (899, 500)], &[1652]);
        assert_eq!(t, "NEED 500 GLIMMER, 2 WEAPON PARTS");
        assert_eq!(s, "Upgrades cost materials: dismantle spare weapons (hold X on an item in your inventory).");
        let (_, s) = need_notice(&plan, &[(899, 500)], &[899]);
        assert_eq!(
            s,
            "This upgrade costs Glimmer: earn Glimmer from kills, events and chests."
        );
        let armour = json!({"kind": "armour", "source": "disc"});
        let (t, s) = need_notice(&armour, &[(1642, 3), (1653, 1)], &[1642, 1653]);
        assert_eq!(t, "NEED 3 SPINMETAL, 1 ASCENDANT SHARDS");
        assert_eq!(s, "Upgrades cost materials: Spinmetal comes from the Moon (coils, chests, elite kills) (hold X on an item in your inventory).");
        let (_, s) = need_notice(&armour, &[(1653, 1)], &[1653]);
        assert_eq!(s, "Upgrades cost materials: dismantle Legendary or Exotic armour (hold X on an item in your inventory).");
        let (_, s) = need_notice(&armour, &[(1640, 4), (1650, 1)], &[1640, 1650]);
        assert_eq!(s, "Upgrades cost materials: earn more Relic Iron, Sapphire Wire (hold X on an item in your inventory).");
    }
}
