//! Talent nodes of owned items (X2, wave 3): the items.py functions behind subclass abilities (G4 / R206), node choices
//! (801 / 802 `select_node`), the subclass grant (G4 `grant_subclasses`) and the G5 grid locks. Each function cites the Python
//! function it mirrors (destiny_re/server/sre_server/items.py).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value as Json};

use crate::catalog::Catalog;
use crate::config::int_of;
use crate::items::{self, subclass, ItemOptions, ARMOUR_SLOTS, NODE_BYTES, WEAPON_PERK_COUNT};

/// items.ROLES: the five ability entries of the peer gear block, in order.
pub const ROLES: [&str; 5] = ["grenade", "super", "melee", "jump", "sprint"];

/// items.STARTING_SUBCLASS (F496, F505): Titan Striker, Hunter Gunslinger, Warlock Voidwalker.
pub fn starting_subclass(klass: i64) -> Option<i64> {
    match klass {
        0 => Some(776),
        1 => Some(775),
        2 => Some(779),
        _ => None,
    }
}

pub(crate) fn int_list(v: Option<&Json>) -> Vec<i64> {
    v.and_then(Json::as_array)
        .map(|a| a.iter().filter_map(int_of).collect())
        .unwrap_or_default()
}

/// The nodes of a catalog grid row by index (talent_grids.json keeps them under string keys).
pub fn grid_nodes(cat: &Catalog, row: i64) -> Option<BTreeMap<i64, Json>> {
    let grid = cat.grids.get(&row)?;
    Some(
        grid.get("nodes")
            .and_then(Json::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| Some((k.parse().ok()?, v.clone())))
                    .collect()
            })
            .unwrap_or_default(),
    )
}

/// grid_info steps of a node: [[level, group, [perks], ...], ...] (empty when unknown).
pub fn node_info_steps(cat: &Catalog, row: i64, node: i64) -> Vec<Json> {
    cat.grid_info
        .get(&row)
        .and_then(|i| i.get("steps"))
        .and_then(|s| s.get(node.to_string()))
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default()
}

/// items._index_of_iid: the definition index of an owned instance (-1 when not owned).
pub fn index_of_iid(s: &Map<String, Json>, iid: u64) -> i64 {
    items::slots(s)
        .values()
        .find(|e| e.iid == iid && iid != 0)
        .map_or(-1, |e| e.index)
}

/// items._grid_row_of: a subclass's row (ws_subclass_grid_rows, else SUBCLASSES), else the build's.
pub fn grid_row_of(s: &Map<String, Json>, index: i64, iid: u64, opts: &ItemOptions) -> Option<i64> {
    if let Some(sc) = subclass(index) {
        return match opts.grid_rows.get(&index) {
            Some(Json::Null) | Some(Json::Bool(false)) => None,
            Some(Json::String(t)) if t == "none" => None,
            Some(v) => int_of(v),
            None => Some(sc.grid_row),
        };
    }
    items::item_info(s, iid)
        .and_then(|i| i.get("build"))
        .filter(|b| crate::config::truthy(b))
        .and_then(|b| b.get("grid_row"))
        .and_then(int_of)
}

/// items.node_steps: {node: steps activated} of item_info "node_steps".
pub fn node_steps(info: Option<&Map<String, Json>>) -> BTreeMap<i64, i64> {
    info.and_then(|i| i.get("node_steps"))
        .and_then(Json::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.parse().ok()?, int_of(v)?)))
                .collect()
        })
        .unwrap_or_default()
}

/// items.active_nodes: the player's choices, else a subclass's nodes of ws_subclass_unlock, else the build's.
pub fn active_nodes(
    s: &Map<String, Json>,
    index: i64,
    iid: u64,
    opts: &ItemOptions,
) -> BTreeSet<i64> {
    let info = items::item_info(s, iid);
    if let Some(n) = info.and_then(|i| i.get("nodes")).filter(|n| !n.is_null()) {
        return int_list(Some(n)).into_iter().collect();
    }
    if subclass(index).is_some() {
        return items::subclass_instance(index, opts)
            .and_then(|inst| inst.get(&0x22).cloned())
            .map(|v| match v {
                frontier_codec::Value::Struct(m) => m.keys().map(|k| i64::from(*k)).collect(),
                _ => BTreeSet::new(),
            })
            .unwrap_or_default();
    }
    info.and_then(|i| i.get("build"))
        .map(|b| int_list(b.get("nodes")).into_iter().collect())
        .unwrap_or_default()
}

/// (entries as stored in state["abilities"], ability per role, node per role, {ability: modifier words}).
pub type SubclassAbilities = (Vec<Json>, [i64; 5], [i64; 5], BTreeMap<i64, Vec<i64>>);

/// items.subclass_abilities -> (entries as stored in state["abilities"], ability per role, node per role, {ability: words}).
pub fn subclass_abilities(
    nodes: &BTreeMap<i64, Json>,
    active: &BTreeSet<i64>,
    modifiers: bool,
) -> SubclassAbilities {
    let (mut found, mut role_nodes) = ([-1i64; 5], [-1i64; 5]);
    let mut words: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for n in active {
        let nd = nodes.get(n);
        for pair in nd
            .and_then(|d| d.get("abilities"))
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let ability = pair.get(0).and_then(int_of).unwrap_or(-1);
            let mut role = pair.get(1).and_then(int_of).unwrap_or(-1);
            if (ability, role) == (0, 0) {
                role = 3; // G4 [INFERRED]: Blink (grids 130 node 13 / 138 node 8) is a jump
            }
            if (0..5).contains(&role) {
                found[role as usize] = ability;
                role_nodes[role as usize] = *n;
            }
        }
        for pair in nd
            .and_then(|d| d.get("modifiers"))
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default()
        {
            if let (Some(h), Some(a)) = (pair.get(0).and_then(int_of), pair.get(1).and_then(int_of))
            {
                words.entry(a).or_default().push(h);
            }
        }
    }
    let mut abilities = Vec::new();
    for f in found {
        let mods = if modifiers && f >= 0 {
            words.get(&f).filter(|w| !w.is_empty())
        } else {
            None
        };
        abilities.push(match mods {
            Some(w) => json!({"index": f, "words": w.iter().take(8).collect::<Vec<_>>()}),
            None => json!(f),
        });
    }
    (abilities, found, role_nodes, words)
}

/// items.node_perks: the perks of the steps the active nodes reached (a random node: step 0).
pub fn node_perks(
    cat: &Catalog,
    row: i64,
    active: &BTreeSet<i64>,
    states: &BTreeMap<i64, i64>,
) -> Vec<i64> {
    let nodes = grid_nodes(cat, row).unwrap_or_default();
    let mut perks: Vec<i64> = Vec::new();
    for n in active {
        let node = nodes.get(n);
        let steps = node_info_steps(cat, row, *n);
        if steps.is_empty() {
            perks.extend(int_list(node.and_then(|d| d.get("perks"))));
            continue;
        }
        let random = node
            .and_then(|d| d.get("random"))
            .is_some_and(crate::config::truthy);
        let reached = if random {
            1
        } else {
            (*states.get(n).unwrap_or(&1))
                .min(steps.len() as i64)
                .max(1)
        };
        for st in steps.iter().take(reached as usize) {
            perks.extend(int_list(st.get(2)));
        }
    }
    let mut out = Vec::new();
    for p in perks {
        if p >= 0 && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// items.perks_with_build: the node perks plus the build perks no step of the grid gives (G5).
pub fn perks_with_build(
    cat: &Catalog,
    index: i64,
    slot: Option<i64>,
    row: i64,
    perks: Vec<i64>,
    opts: &ItemOptions,
) -> Vec<i64> {
    let mut on_grid: BTreeSet<i64> = BTreeSet::new();
    if let Some(steps) = cat
        .grid_info
        .get(&row)
        .and_then(|i| i.get("steps"))
        .and_then(Json::as_object)
    {
        for st in steps.values().filter_map(Json::as_array).flatten() {
            on_grid.extend(int_list(st.get(2)));
        }
    }
    for nd in grid_nodes(cat, row).unwrap_or_default().values() {
        on_grid.extend(int_list(nd.get("perks")));
    }
    let extras = crate::gear::item_extras(cat, index, slot, opts);
    let key = if slot.is_some_and(|s| ARMOUR_SLOTS.contains(&s)) {
        "char_perks"
    } else {
        "perks"
    };
    let build = int_list(extras.get(key));
    let mut out = Vec::new();
    for p in perks
        .into_iter()
        .chain(build.into_iter().filter(|p| !on_grid.contains(p)))
    {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

fn info_mut(s: &mut Map<String, Json>, iid: u64) -> &mut Map<String, Json> {
    if !s.get("item_info").is_some_and(Json::is_object) {
        s.insert("item_info".into(), json!({}));
    }
    let m = s
        .get_mut("item_info")
        .and_then(Json::as_object_mut)
        .expect("item_info is an object");
    let e = m.entry(iid.to_string()).or_insert_with(|| json!({}));
    if !e.is_object() {
        *e = json!({});
    }
    e.as_object_mut().expect("an object")
}

/// item_info of an instance, created when missing (Python `state["item_info"].setdefault(iid, {})`).
pub fn item_info_mut(s: &mut Map<String, Json>, iid: u64) -> &mut Map<String, Json> {
    info_mut(s, iid)
}

/// items.switch_subclass_abilities: the ability entries follow the worn subclass's active nodes (G4). -> note or None
pub fn switch_subclass_abilities(
    c: &mut Map<String, Json>,
    cat: &Catalog,
    iid: u64,
    opts: &ItemOptions,
) -> Option<Json> {
    let s = items::state_mut(c, true)?;
    let index = index_of_iid(s, iid);
    subclass(index)?;
    let row = grid_row_of(s, index, iid, opts);
    let Some(nodes) = row.and_then(|r| grid_nodes(cat, r)) else {
        return Some(json!({"index": index, "grid_row": row, "abilities": null,
                           "reason": format!("grid row {row:?} is not in the talent-grid file")}));
    };
    let active = active_nodes(s, index, iid, opts);
    let (abilities, found, role_nodes, _w) =
        subclass_abilities(&nodes, &active, opts.node_modifier_words);
    s.insert("abilities".into(), Json::Array(abilities));
    s.insert("abilities_from_nodes".into(), json!(true));
    info_mut(s, iid).insert("role_nodes".into(), json!(role_nodes));
    let by_role: Map<String, Json> = ROLES
        .iter()
        .zip(found)
        .map(|(r, f)| (r.to_string(), json!(f)))
        .collect();
    Some(json!({"index": index, "grid_row": row, "active": active, "abilities": by_role}))
}

/// items.refresh_node_abilities (R206 2 b): a worn subclass whose abilities follow its node choices gets them again.
pub fn refresh_node_abilities(
    c: &mut Map<String, Json>,
    cat: &Catalog,
    opts: &ItemOptions,
) -> Option<Vec<Json>> {
    let s = items::state_mut(c, false)?;
    if !s
        .get("abilities_from_nodes")
        .is_some_and(crate::config::truthy)
    {
        return None;
    }
    let iid = items::equipped(s).get(&0).copied()?;
    let index = index_of_iid(s, iid);
    subclass(index)?;
    let chosen = items::item_info(s, iid)
        .and_then(|i| i.get("nodes"))
        .filter(|n| !n.is_null())
        .map(|n| int_list(Some(n)))?;
    let row = grid_row_of(s, index, iid, opts)?;
    let nodes = grid_nodes(cat, row)?;
    let active: BTreeSet<i64> = chosen.into_iter().collect();
    let (abilities, _f, role_nodes, _w) =
        subclass_abilities(&nodes, &active, opts.node_modifier_words);
    if s.get("abilities") == Some(&Json::Array(abilities.clone())) {
        return None;
    }
    s.insert("abilities".into(), Json::Array(abilities.clone()));
    info_mut(s, iid).insert("role_nodes".into(), json!(role_nodes));
    Some(abilities)
}

/// items.grid_locks_mode.
pub fn grid_locks_mode(opts: &ItemOptions) -> &str {
    match opts.grid_locks.as_str() {
        m @ ("toggle" | "off" | "on") => m,
        _ => "toggle",
    }
}

/// items.clear_grid_locks (G5, ws_grid_locks "off"). -> notes of the items changed
pub fn clear_grid_locks(c: &mut Map<String, Json>, cat: &Catalog, opts: &ItemOptions) -> Vec<Json> {
    let mut out = Vec::new();
    if grid_locks_mode(opts) != "off" {
        return out;
    }
    let Some(s) = items::state_mut(c, false) else {
        return out;
    };
    for e in items::slots(s).into_values() {
        let info = if e.iid != 0 {
            items::item_info(s, e.iid)
        } else {
            None
        };
        let Some(chosen) = info
            .and_then(|i| i.get("nodes"))
            .filter(|n| !n.is_null())
            .map(|n| int_list(Some(n)))
        else {
            continue;
        };
        let Some(row) = grid_row_of(s, e.index, e.iid, opts).filter(|r| cat.grids.contains_key(r))
        else {
            continue;
        };
        let chosen: BTreeSet<i64> = chosen.into_iter().collect();
        let locks: BTreeSet<i64> = crate::gear::blocker_nodes(cat, row)
            .intersection(&chosen)
            .copied()
            .collect();
        if locks.is_empty() {
            continue;
        }
        let info = info_mut(s, e.iid);
        info.insert(
            "nodes".into(),
            json!(chosen.difference(&locks).collect::<Vec<_>>()),
        );
        if let Some(Json::Object(ns)) = info.get_mut("node_steps") {
            ns.retain(|k, _| !k.parse::<i64>().is_ok_and(|k| locks.contains(&k)));
        }
        out.push(
            json!({"index": e.index, "instance_id": format!("0x{:016X}", e.iid), "nodes": locks}),
        );
    }
    out
}

/// items.select_node (801 / 802): activate a talent node of an owned item. -> (Changes, note)
pub fn select_node(
    c: &mut Map<String, Json>,
    cat: &Catalog,
    iid: u64,
    node: i64,
    modifiers: bool,
    opts: &ItemOptions,
) -> Result<(items::Changes, Map<String, Json>), String> {
    let s = items::state_mut(c, true).ok_or("no state")?;
    let index = items::slots(s)
        .values()
        .find(|e| e.iid == iid)
        .map(|e| e.index)
        .ok_or_else(|| format!("the character does not own an item with instance id {iid:#x}"))?;
    let row = grid_row_of(s, index, iid, opts);
    let nodes = row.and_then(|r| grid_nodes(cat, r)).ok_or_else(|| {
        format!(
            "the talent grid of item {index} (row {row:?}) is not known (server/talent_grids.json)"
        )
    })?;
    let row = row.unwrap_or(-1);
    let nd = nodes
        .get(&node)
        .ok_or_else(|| format!("grid row {row} has no node {node}"))?;
    if !(0..NODE_BYTES).contains(&node) {
        return Err(format!(
            "node {node}: the item instance holds {NODE_BYTES} node bytes (+0x22), the random seeds follow (R274 / F742)"
        ));
    }
    let mut active = active_nodes(s, index, iid, opts);
    let mut states = node_steps(items::item_info(s, iid));
    let group = nd
        .get("group")
        .filter(|g| crate::config::truthy(g))
        .cloned();
    let mut cleared: Vec<i64> = active
        .iter()
        .copied()
        .filter(|n| {
            group.is_some()
                && *n != node
                && nodes.get(n).and_then(|d| d.get("group")) == group.as_ref()
        })
        .collect();
    let n_steps = nd
        .get("steps")
        .and_then(int_of)
        .filter(|v| *v != 0)
        .unwrap_or(1);
    let random = nd.get("random").is_some_and(crate::config::truthy);
    let multi = subclass(index).is_none() && !random && n_steps > 1;
    let lock = crate::gear::blocker_nodes(cat, row).contains(&node);
    let locks_mode = grid_locks_mode(opts).to_string();
    let mut gained: Option<i64> = None;
    let lock_note: Json;
    if lock
        && locks_mode != "on"
        && (locks_mode == "off"
            || (active.contains(&node) && (!multi || *states.get(&node).unwrap_or(&1) >= n_steps)))
    {
        lock_note = json!(if active.contains(&node) {
            "released"
        } else {
            "not set (ws_grid_locks off)"
        });
        active.remove(&node);
        cleared.clear();
        states.remove(&node);
    } else {
        if active.contains(&node) && multi {
            let have = *states.get(&node).unwrap_or(&1);
            if have < n_steps {
                states.insert(node, have + 1);
                gained = Some(have + 1);
            }
        }
        for n in &cleared {
            active.remove(n);
        }
        active.insert(node);
        for n in &cleared {
            states.remove(n);
        }
        lock_note = if lock {
            json!(format!(
                "set: no other node of the tree can be swapped while it is active{}",
                if locks_mode == "toggle" {
                    "; the next 801 on it (once its steps are full) releases it"
                } else {
                    ""
                }
            ))
        } else {
            Json::Null
        };
    }
    {
        let info = info_mut(s, iid);
        info.insert("nodes".into(), json!(active.iter().collect::<Vec<_>>()));
        let kept: Map<String, Json> = states
            .iter()
            .filter(|(n, _)| active.contains(n))
            .map(|(n, v)| (n.to_string(), json!(v)))
            .collect();
        if states.is_empty() {
            info.remove("node_steps");
        } else {
            info.insert("node_steps".into(), Json::Object(kept));
        }
    }
    let mut ch = items::Changes::default();
    ch.items.push((iid, false));
    let mut note = Map::new();
    note.insert("index".into(), json!(index));
    note.insert("instance_id".into(), json!(format!("0x{iid:016X}")));
    note.insert("grid_row".into(), json!(row));
    note.insert("node".into(), json!(node));
    note.insert(
        "cleared".into(),
        if cleared.is_empty() {
            Json::Null
        } else {
            json!(cleared)
        },
    );
    note.insert("active".into(), json!(active.iter().collect::<Vec<_>>()));
    note.insert("steps".into(), json!(gained));
    note.insert("lock".into(), lock_note);
    let worn = items::equipped(s).values().any(|v| *v == iid);
    if subclass(index).is_some() {
        let (abilities, found, role_nodes, words) = subclass_abilities(&nodes, &active, modifiers);
        info_mut(s, iid).insert("role_nodes".into(), json!(role_nodes));
        let by_role: Map<String, Json> = ROLES
            .iter()
            .zip(found)
            .map(|(r, f)| (r.to_string(), json!(f)))
            .collect();
        note.insert("abilities".into(), Json::Object(by_role));
        let mods: Map<String, Json> = ROLES
            .iter()
            .zip(found)
            .filter_map(|(r, f)| {
                words
                    .get(&f)
                    .filter(|w| !w.is_empty())
                    .map(|w| (r.to_string(), json!(w)))
            })
            .collect();
        note.insert(
            "modifiers".into(),
            if mods.is_empty() {
                Json::Null
            } else {
                Json::Object(mods)
            },
        );
        if worn && items::equipped(s).get(&0) == Some(&iid) {
            s.insert("abilities".into(), Json::Array(abilities));
            s.insert("abilities_from_nodes".into(), json!(true));
            ch.equipped = true;
        }
    } else {
        let slot = crate::gear::item_slot(cat, s, iid, index);
        let perks = perks_with_build(
            cat,
            index,
            slot,
            row,
            node_perks(cat, row, &active, &states),
            opts,
        );
        let armour = slot.is_some_and(|x| ARMOUR_SLOTS.contains(&x));
        if !perks.is_empty() {
            let v: Vec<i64> = if armour {
                perks
            } else {
                perks.into_iter().take(WEAPON_PERK_COUNT).collect()
            };
            info_mut(s, iid).insert(if armour { "char_perks" } else { "perks" }.into(), json!(v));
            note.insert("perks".into(), json!(v));
            ch.equipped = ch.equipped || worn;
        }
        if let Some((xp, _prog, level, _row)) = crate::gear::progress_of(cat, s, iid, index, opts) {
            let steps_of = node_info_steps(cat, row, node);
            note.insert("item_level".into(), json!(level));
            if !steps_of.is_empty() {
                let k = (gained.unwrap_or(1).max(1) as usize).min(steps_of.len()) - 1;
                if let Some(need) = steps_of[k].get(0).and_then(int_of) {
                    note.insert("step_needs_level".into(), json!(need));
                    if need > level {
                        note.insert(
                            "unmet".into(),
                            json!(format!("the step needs grid level {need}, the item is at level {level} ({xp} XP)")),
                        );
                    }
                }
            }
        }
    }
    Ok((ch, note))
}

/// items.subclasses_of: the subclass indices of a class, the starting one first.
pub fn subclasses_of(klass: i64) -> Vec<i64> {
    let start = starting_subclass(klass);
    let mut v: Vec<i64> = items::SUBCLASSES
        .iter()
        .filter(|s| s.class == klass)
        .map(|s| s.index)
        .collect();
    v.sort_by_key(|i| (Some(*i) != start, *i));
    v
}

/// items.grant_subclasses (G4): every subclass of the class into bucket 6, unequipped. -> (Changes, [index given])
pub fn grant_subclasses(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    mode: &str,
    opts: &ItemOptions,
) -> (items::Changes, Vec<i64>) {
    let mut ch = items::Changes::default();
    let mut given = Vec::new();
    if ["", "none", "off", "false", "0"].contains(&mode.to_lowercase().as_str()) {
        return (ch, given);
    }
    let klass = crate::model::char_int(c, "class");
    let owned: BTreeSet<i64> = items::state_mut(c, true)
        .map(|s| {
            items::slots(s)
                .values()
                .filter(|e| e.iid != 0)
                .map(|e| e.index)
                .collect()
        })
        .unwrap_or_default();
    for index in subclasses_of(klass) {
        if owned.contains(&index) {
            continue;
        }
        let args = crate::gear::AddItem {
            equip_slot: Some(0),
            ..Default::default()
        };
        if let Ok((d, _n)) = crate::gear::add_item_with(c, inv, cat, index, &args, opts) {
            ch.merge(d);
            given.push(index);
        }
    }
    (ch, given)
}

/// items.fill_nodes: a maxed item's nodes - its own, plus the lowest node of every exclusive set with none active (no lock
/// nodes, none of 36 and up), every active multi-step non-random node at its last step. -> (active, states)
pub fn fill_nodes(
    cat: &Catalog,
    row: i64,
    active: &BTreeSet<i64>,
    states: &BTreeMap<i64, i64>,
) -> (BTreeSet<i64>, BTreeMap<i64, i64>) {
    let nodes = grid_nodes(cat, row).unwrap_or_default();
    let locks = crate::gear::blocker_nodes(cat, row);
    let mut active = active.clone();
    let mut states = states.clone();
    let group = |n: &i64| {
        nodes
            .get(n)
            .and_then(|d| d.get("group"))
            .filter(|g| !g.is_null())
            .cloned()
    };
    let mut held: Vec<Json> = active
        .iter()
        .filter(|n| nodes.contains_key(n))
        .filter_map(group)
        .collect();
    for n in nodes.keys() {
        let g = group(n);
        if active.contains(n)
            || locks.contains(n)
            || !(0..NODE_BYTES).contains(n)
            || g.as_ref().is_some_and(|g| held.contains(g))
        {
            continue;
        }
        active.insert(*n);
        if let Some(g) = g {
            held.push(g);
        }
    }
    for n in &active {
        let nd = nodes.get(n);
        let steps = nd
            .and_then(|d| d.get("steps"))
            .and_then(int_of)
            .filter(|v| *v != 0)
            .unwrap_or(1);
        if steps > 1
            && !locks.contains(n)
            && !nd
                .and_then(|d| d.get("random"))
                .is_some_and(crate::config::truthy)
        {
            states.insert(*n, steps);
        }
    }
    (active, states)
}

/// items.roll_nodes (G6): the grid's hidden stat-roll nodes (random, seed -1, steps with stat records).
pub fn roll_nodes(row: i64, opts: &ItemOptions) -> Vec<i64> {
    let Some(nodes) = opts
        .stat_tables
        .as_deref()
        .and_then(|t| t.get("grids"))
        .and_then(|g| g.get(row.to_string()))
        .and_then(Json::as_object)
    else {
        return Vec::new();
    };
    let mut out: Vec<i64> = nodes
        .iter()
        .filter(|(_, nd)| {
            nd.get("random").is_some_and(crate::config::truthy)
                && nd.get("seed").and_then(int_of).unwrap_or(-1) == -1
                && nd.get("steps").and_then(Json::as_array).is_some_and(|a| {
                    a.iter()
                        .any(|st| st.get(1).is_some_and(crate::config::truthy))
                })
        })
        .filter_map(|(k, _)| k.parse().ok())
        .collect();
    out.sort();
    out
}

/// Steps of a stat-roll node (stat_tables.json).
pub fn roll_node_steps(row: i64, node: i64, opts: &ItemOptions) -> i64 {
    opts.stat_tables
        .as_deref()
        .and_then(|t| t.get("grids"))
        .and_then(|g| g.get(row.to_string()))
        .and_then(|r| r.get(node.to_string()))
        .and_then(|n| n.get("steps"))
        .and_then(Json::as_array)
        .map_or(0, |a| a.len() as i64)
}

/// items.item_roll: the state (1..steps) of a stat-roll node, fixed by the instance id (sha256 of "iid:node").
pub fn item_roll(iid: u64, node: i64, steps: i64) -> i64 {
    use sha2::Digest;
    let h = sha2::Sha256::digest(format!("{iid}:{node}").as_bytes());
    let v = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as i64;
    1 + v % steps.max(1)
}

/// items.max_gear_item (G5 ws_gear_max): one weapon or armour piece fully upgraded (XP at its grid's top, fill_nodes, the
/// stat-roll states, its perks from those nodes). -> note when something changed
pub fn max_gear_item(
    cat: &Catalog,
    s: &mut Map<String, Json>,
    iid: u64,
    index: i64,
    opts: &ItemOptions,
) -> Option<Json> {
    let prog = crate::gear::progress_of(cat, s, iid, index, opts)?;
    let row = prog.3;
    let cap = crate::gear::weapon_xp_cap(cat, row)?;
    if !cat.grids.contains_key(&row) {
        return None;
    }
    let own = active_nodes(s, index, iid, opts);
    let info0 = items::item_info(s, iid).cloned().unwrap_or_default();
    let before = (
        info0.get("xp").and_then(int_of).unwrap_or(0),
        info0
            .get("nodes")
            .filter(|n| !n.is_null())
            .map(|_| own.clone()),
        node_steps(Some(&info0)),
    );
    let (active, mut states) = fill_nodes(cat, row, &own, &node_steps(Some(&info0)));
    for n in roll_nodes(row, opts) {
        if active.contains(&n) && !node_steps(Some(&info0)).contains_key(&n) {
            states.insert(n, item_roll(iid, n, roll_node_steps(row, n, opts)));
        }
    }
    let xp = before.0.max(cap);
    let steps: Map<String, Json> = states
        .iter()
        .filter(|(n, v)| active.contains(n) && **v > 1)
        .map(|(n, v)| (n.to_string(), json!(v)))
        .collect();
    let slot = crate::gear::item_slot(cat, s, iid, index);
    let perks = perks_with_build(
        cat,
        index,
        slot,
        row,
        node_perks(cat, row, &active, &states),
        opts,
    );
    let armour = slot.is_some_and(|x| ARMOUR_SLOTS.contains(&x));
    {
        let info = info_mut(s, iid);
        info.insert("xp".into(), json!(xp));
        info.insert("nodes".into(), json!(active));
        if steps.is_empty() {
            info.remove("node_steps");
        } else {
            info.insert("node_steps".into(), Json::Object(steps.clone()));
        }
        if armour {
            info.insert("char_perks".into(), json!(perks));
        } else if !perks.is_empty() {
            info.insert(
                "perks".into(),
                json!(perks.iter().take(WEAPON_PERK_COUNT).collect::<Vec<_>>()),
            );
        }
    }
    let after = (
        xp,
        Some(active.clone()),
        node_steps(items::item_info(s, iid)),
    );
    if after == before {
        return None;
    }
    let added: Vec<i64> = active.difference(&own).copied().collect();
    Some(
        json!({"index": index, "slot": slot, "instance_id": format!("0x{iid:016X}"), "grid_row": row, "xp": xp,
                "added": if added.is_empty() { Json::Null } else { json!(added) },
                "steps": if steps.is_empty() { Json::Null } else { Json::Object(steps) }}),
    )
}

/// items.max_worn_gear (G5 ws_gear_max "equipped"): every worn weapon and armour piece fully upgraded.
pub fn max_worn_gear(
    c: &mut Map<String, Json>,
    cat: &Catalog,
    opts: &ItemOptions,
) -> (items::Changes, Vec<Json>) {
    let mut ch = items::Changes::default();
    let mut notes = Vec::new();
    if opts.gear_max != "equipped" {
        return (ch, notes);
    }
    let Some(s) = items::state_mut(c, false) else {
        return (ch, notes);
    };
    for slot in items::WEAPON_SLOTS.iter().chain(items::ARMOUR_SLOTS.iter()) {
        let Some(iid) = items::equipped(s).get(slot).copied() else {
            continue;
        };
        let index = index_of_iid(s, iid);
        if index < 0 {
            continue;
        }
        if let Some(n) = max_gear_item(cat, s, iid, index, opts) {
            ch.items.push((iid, false));
            ch.equipped = true;
            notes.push(n);
        }
    }
    (ch, notes)
}
