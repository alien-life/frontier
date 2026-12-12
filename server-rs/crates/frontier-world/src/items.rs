//! What a character owns (items.py `state_of(char)` = `char["items"]`) and the object members built from it
//! (items.character_members / account_members / item_values / peer_character_value, tools/char_gen.py's builders).
//!
//! The state is the file's JSON as it is: `{"slots": {"<slot>": [index, instance id, quantity]}, "equipped": {"<equipment
//! slot>": instance id}, "patterns", "weapon_stats", "item_info": {"<instance id>": {...}}, "unequipped", "progressions":
//! [[index, value]], "next_iid", "loadout", "granted", "level", "level_fraction", "abilities", "perks", "stats", ...}`.

use std::collections::BTreeMap;

use frontier_codec::Value;
use serde_json::{json, Map, Value as Json};

use crate::catalog::{client_xp_value, Catalog, XpCurve};
use crate::config::{int_of, WsConfig};

pub const CHARACTER_INVENTORY: u32 = 0x30;
pub const CHARACTER_EQUIPPED: u32 = 0x1838;
pub const CHARACTER_PROGRESSIONS: u32 = 0x21B0;
pub const ACCOUNT_INVENTORY: u32 = 0x4A0;
pub const SLOT_SIZE: i64 = 0x18;
pub const EQUIPMENT_SLOTS: i64 = 20;
pub const ITEM_OWNER: u32 = 8;
pub const ITEM_DEFINITION: u32 = 0x24;
pub const ITEM_INSTANCE: u32 = 0x28;
pub const COOLDOWNS: u32 = 0x51A8;
pub const PEER_GEAR: u32 = 0x30;
pub const PEER_EQUIPPED: u32 = 0x138;
pub const PEER_EQUIPPED_SIZE: i64 = 0x28;
pub const PEER_LEVEL: u32 = 0;
pub const PEER_STATS: u32 = 0x56C;
pub const PEER_PROGRESS: u32 = 0x7A0;
pub const ABILITY_ENTRIES: u32 = 0x4;
pub const ABILITY_ENTRY_SIZE: u32 = 0x24;
pub const GEAR_PERKS: u32 = 0x4D8;
pub const GEAR_PERK_COUNT: usize = 26;
pub const WEAPON_PERK_COUNT: usize = 16;
pub const TIMED: u32 = 0x458;
pub const TIMED_COUNT: usize = 8;
pub const TIMED_SIZE: u32 = 0x10;
pub const SUMMARY_GEAR: u32 = 0x68;
pub const SUMMARY_PLATE: u32 = 0x7D8;
pub const NODE_BYTES: i64 = 36;
pub const EMBLEM_SLOT: i64 = 12;
pub const WEAPON_SLOTS: [i64; 3] = [6, 7, 8];
pub const ARMOUR_SLOTS: [i64; 5] = [1, 2, 3, 4, 5];
pub const SUBCLASS_ALL_XP: i64 = 20900;
pub const SUBCLASS_MAX_XP: i64 = 755900;

pub fn weapon_perks_offset(slot: i64) -> Option<u32> {
    match slot {
        6 => Some(0x50C),
        7 => Some(0x52C),
        8 => Some(0x54C),
        _ => None,
    }
}
pub fn weapon_stats_offset(slot: i64) -> Option<u32> {
    match slot {
        6 => Some(0x5EC),
        7 => Some(0x66C),
        8 => Some(0x6EC),
        _ => None,
    }
}

/// items.SUBCLASSES: index -> (grid row, class, progression, melee, sprint, base, grenade, jump, super).
#[derive(Clone, Copy, Debug)]
pub struct Subclass {
    pub index: i64,
    pub grid_row: i64,
    pub name: &'static str,
    pub class: i64,
    pub progression: i64,
    pub melee: i64,
    pub sprint: i64,
    pub base: i64,
    pub grenade: i64,
    pub jump: i64,
    pub super_: i64,
}

pub const SUBCLASSES: [Subclass; 6] = [
    Subclass {
        index: 775,
        grid_row: 131,
        name: "Gunslinger",
        class: 1,
        progression: 103,
        melee: 10,
        sprint: 13,
        base: 24,
        grenade: 1,
        jump: 0,
        super_: 20,
    },
    Subclass {
        index: 774,
        grid_row: 130,
        name: "Bladedancer",
        class: 1,
        progression: 102,
        melee: 26,
        sprint: 12,
        base: 20,
        grenade: 1,
        jump: 0,
        super_: 19,
    },
    Subclass {
        index: 776,
        grid_row: 133,
        name: "Striker",
        class: 0,
        progression: 104,
        melee: 9,
        sprint: 12,
        base: 24,
        grenade: 15,
        jump: 0,
        super_: 20,
    },
    Subclass {
        index: 777,
        grid_row: 135,
        name: "Defender",
        class: 0,
        progression: 105,
        melee: 10,
        sprint: 21,
        base: 24,
        grenade: 16,
        jump: 0,
        super_: 20,
    },
    Subclass {
        index: 778,
        grid_row: 137,
        name: "Sunsinger",
        class: 2,
        progression: 106,
        melee: 10,
        sprint: 13,
        base: 24,
        grenade: 16,
        jump: 0,
        super_: 20,
    },
    Subclass {
        index: 779,
        grid_row: 138,
        name: "Voidwalker",
        class: 2,
        progression: 107,
        melee: 10,
        sprint: 13,
        base: 22,
        grenade: 17,
        jump: 14,
        super_: 20,
    },
];

pub fn subclass(index: i64) -> Option<&'static Subclass> {
    SUBCLASSES.iter().find(|s| s.index == index)
}

/// items.OPTIONS: what the gateway's settings say about building items (set by worldserver `_cfg`).
#[derive(Clone, Debug)]
pub struct ItemOptions {
    pub subclass_unlock: String,
    pub subclass_xp: Option<i64>,
    pub grid_rows: BTreeMap<i64, Json>,
    pub weapon_perks: bool,
    pub weapon_def_stats: bool,
    pub peer_progress: Json,
    pub emblem_plates: bool,
    pub xp_mirror: Vec<i64>,
    pub xp_curve: Option<XpCurve>,
    pub peer_level_min: Option<i64>,
    pub item_level: Option<Json>,
    pub timed_entries: bool,
    pub server_time: Json,
    pub stat_totals_client: bool,
    pub build_nodes: String,
    pub item_grids: String,
    pub weapon_progress: String,
    pub armour_progress: String,
    pub armour_nodes: bool,
    /// ws_node_modifier_words (F738, default on)
    pub node_modifier_words: bool,
    /// G5 ws_grid_locks ("toggle" | "off" | "on")
    pub grid_locks: String,
    /// G5 ws_gear_max ("off" | "equipped")
    pub gear_max: String,
    /// server/stat_tables.json (G6), shared; raid_gear's lens edits are applied once at load
    pub stat_tables: Option<std::sync::Arc<Json>>,
    /// the XeniaDestiny economy layers of the settings (crate::econ)
    pub econ: std::sync::Arc<crate::econ::Econ>,
    /// items.LAST_CATALOG: the catalog of these settings, for the functions that have none of their own
    pub last_catalog: Option<std::sync::Arc<crate::catalog::Catalog>>,
    /// R184 / G2 shader dyes (ws_shader_dyes / ws_dye_override), None = off
    pub dyes: Option<std::sync::Arc<crate::dyes::DyeOptions>>,
    /// X6: fr5_crucible_x360 "stats" (normalised Crucible stat totals), None = off
    pub p8_stats: Option<std::sync::Arc<crate::crucible::StatsCfg>>,
    /// X6b: moon_loot_x360 on (its record goes to the instance at every join, crate::moon_loot)
    pub moon_loot: bool,
    /// X6b: instance_beacon_x360's grant_flags (crate::beacon_grants)
    pub beacon_grants: bool,
    /// X6b: the loot cave's per-character cap (crate::cave), None = off
    pub cave: Option<std::sync::Arc<crate::cave::CaveCfg>>,
}

impl ItemOptions {
    pub fn from_config(cfg: &WsConfig, curve: Option<XpCurve>) -> ItemOptions {
        let xp = cfg.get("ws_subclass_xp");
        let subclass_xp = if xp.as_str().is_some_and(|s| s.eq_ignore_ascii_case("max")) {
            Some(SUBCLASS_MAX_XP)
        } else if crate::config::truthy(xp) {
            int_of(xp)
        } else {
            None
        };
        let level_opt = cfg.get("ws_item_level");
        let item_level = if level_opt
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("character"))
        {
            Some(json!("character"))
        } else if level_opt.as_f64().is_some_and(|x| x > 0.0) && !level_opt.is_boolean() {
            Some(json!(level_opt.as_f64().unwrap_or(0.0) as i64))
        } else {
            None
        };
        ItemOptions {
            subclass_unlock: cfg
                .str("ws_subclass_unlock")
                .filter(|s| !s.is_empty())
                .unwrap_or("fresh")
                .to_string(),
            subclass_xp,
            grid_rows: cfg
                .get("ws_subclass_grid_rows")
                .as_object()
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| k.parse::<i64>().ok().map(|k| (k, v.clone())))
                        .collect()
                })
                .unwrap_or_default(),
            weapon_perks: cfg.flag_or("ws_weapon_perks", true),
            weapon_def_stats: cfg.flag_or("ws_weapon_def_stats", true),
            peer_progress: cfg.get("ws_peer_progress_self").clone(),
            emblem_plates: cfg.flag("ws_emblem_plates"),
            xp_mirror: match cfg.get("ws_xp_mirror_progressions") {
                Json::Null => vec![110],
                v => v
                    .as_array()
                    .map(|a| a.iter().filter_map(int_of).collect())
                    .unwrap_or_default(),
            },
            xp_curve: curve,
            peer_level_min: int_of(cfg.get("ws_peer_level_min")).filter(|v| *v != 0),
            item_level,
            timed_entries: cfg.flag("ws_synthesis_boosts"),
            server_time: cfg.get("ws_server_time").clone(),
            stat_totals_client: cfg
                .str("ws_stat_totals")
                .is_some_and(|s| s.eq_ignore_ascii_case("client")),
            build_nodes: cfg
                .str("ws_build_nodes")
                .filter(|s| !s.is_empty())
                .unwrap_or("none")
                .to_string(),
            item_grids: cfg
                .str("ws_item_grids")
                .filter(|s| !s.is_empty())
                .unwrap_or("exotic")
                .to_string(),
            weapon_progress: match cfg.str("ws_weapon_progress") {
                Some(m @ ("earn" | "max")) => m.to_string(),
                _ => "off".into(),
            },
            armour_progress: match cfg.str("ws_armour_progress") {
                Some(m @ ("earn" | "max")) => m.to_string(),
                _ => "off".into(),
            },
            armour_nodes: cfg.flag("ws_armour_nodes"),
            node_modifier_words: cfg.flag_or("ws_node_modifier_words", true),
            grid_locks: cfg
                .str("ws_grid_locks")
                .filter(|s| !s.is_empty())
                .unwrap_or("toggle")
                .to_lowercase(),
            gear_max: cfg
                .str("ws_gear_max")
                .filter(|s| !s.is_empty())
                .unwrap_or("off")
                .to_lowercase(),
            stat_tables: None,
            econ: std::sync::Arc::new(crate::econ::Econ::default()),
            last_catalog: None,
            dyes: None,
            p8_stats: None,
            moon_loot: false,
            beacon_grants: false,
            cave: None,
        }
    }
}

// ---- the state ------------------------------------------------------------------------------------------------

/// items.first_instance_id.
pub fn first_instance_id(char_id: u64) -> u64 {
    ((char_id & 0xFFFF_FFFF) << 16) | 0x4000_0000_0000_0001
}

/// items.new_state.
pub fn new_state(char_id: u64) -> Map<String, Json> {
    let j = json!({"slots": {}, "equipped": {}, "patterns": {}, "weapon_stats": {}, "item_info": {}, "unequipped": [],
                   "progressions": [], "next_iid": first_instance_id(char_id), "loadout": null, "granted": 0});
    j.as_object().cloned().unwrap_or_default()
}

pub fn state(c: &Map<String, Json>) -> Option<&Map<String, Json>> {
    c.get("items").and_then(Json::as_object)
}

/// items.state_of: the state, created when `create`; an existing one gets its defaults (progressions, next_iid).
pub fn state_mut(c: &mut Map<String, Json>, create: bool) -> Option<&mut Map<String, Json>> {
    let id = crate::model::char_id(c);
    let missing = !matches!(c.get("items"), Some(Json::Object(_)));
    if missing {
        if !create {
            return None;
        }
        c.insert("items".into(), Json::Object(new_state(id)));
    }
    let s = c.get_mut("items")?.as_object_mut()?;
    if !s.get("progressions").is_some_and(Json::is_array) {
        s.insert("progressions".into(), json!([]));
    }
    s.entry("next_iid")
        .or_insert_with(|| json!(first_instance_id(id)));
    Some(s)
}

fn as_u64(v: &Json) -> Option<u64> {
    v.as_u64().or_else(|| v.as_i64().map(|i| i as u64))
}

/// An inventory entry [index, instance id, quantity, ...].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry {
    pub index: i64,
    pub iid: u64,
    pub quantity: i64,
}

fn entry_of(v: &Json) -> Option<Entry> {
    let a = v.as_array()?;
    Some(Entry {
        index: a.first().and_then(int_of)?,
        iid: a.get(1).and_then(as_u64).unwrap_or(0),
        quantity: a.get(2).and_then(int_of).unwrap_or(0),
    })
}

fn int_keyed<T>(m: Option<&Json>, f: impl Fn(&Json) -> Option<T>) -> BTreeMap<i64, T> {
    m.and_then(Json::as_object)
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| Some((k.trim().parse::<i64>().ok()?, f(v)?)))
                .collect()
        })
        .unwrap_or_default()
}

pub fn slots(s: &Map<String, Json>) -> BTreeMap<i64, Entry> {
    int_keyed(s.get("slots"), entry_of)
}
pub fn equipped(s: &Map<String, Json>) -> BTreeMap<i64, u64> {
    int_keyed(s.get("equipped"), as_u64)
}
pub fn patterns(s: &Map<String, Json>) -> BTreeMap<i64, i64> {
    int_keyed(s.get("patterns"), int_of)
}
pub fn unequipped(s: &Map<String, Json>) -> Vec<i64> {
    s.get("unequipped")
        .and_then(Json::as_array)
        .map(|a| a.iter().filter_map(int_of).collect())
        .unwrap_or_default()
}
/// item_info by instance id.
pub fn item_info(s: &Map<String, Json>, iid: u64) -> Option<&Map<String, Json>> {
    s.get("item_info")?.get(iid.to_string())?.as_object()
}
pub fn progressions(s: &Map<String, Json>) -> Vec<(i64, i64)> {
    s.get("progressions")
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    let r = r.as_array()?;
                    Some((
                        r.first().and_then(int_of)?,
                        r.get(1).and_then(int_of).unwrap_or(0),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// account inventory slots (account.inventory["slots"]).
pub fn account_slots(inv: &Map<String, Json>) -> BTreeMap<i64, Entry> {
    int_keyed(inv.get("slots"), entry_of)
}

/// items.account_slots(account) (create=True): the account's inventory gets its "slots" object.
pub fn account_slots_create(inv: &mut Map<String, Json>) {
    if !inv.get("slots").is_some_and(Json::is_object) {
        inv.insert("slots".into(), json!({}));
    }
}

pub fn has_items(c: &Map<String, Json>) -> bool {
    state(c).is_some_and(|s| {
        crate::config::truthy(s.get("slots").unwrap_or(&Json::Null))
            || crate::config::truthy(s.get("equipped").unwrap_or(&Json::Null))
            || crate::config::truthy(s.get("progressions").unwrap_or(&Json::Null))
    })
}

/// items.character_level: the level the gear block carries, or None.
pub fn character_level(c: &Map<String, Json>) -> Option<i64> {
    state(c).and_then(|s| s.get("level")).and_then(int_of)
}

fn progression_row(s: &mut Map<String, Json>, index: i64) -> Option<usize> {
    s.get("progressions")?
        .as_array()?
        .iter()
        .position(|r| r.get(0).and_then(int_of) == Some(index))
}

/// items.ensure_level: the experience progression (and its mirrors) in the list, level and fraction stored.
/// -> true when an entry was added now.
pub fn ensure_level(
    c: &mut Map<String, Json>,
    cat: &Catalog,
    start_xp: i64,
    mirrors: &[i64],
) -> bool {
    let Some(s) = state_mut(c, true) else {
        return false;
    };
    let mut added = false;
    if progression_row(s, cat.xp_progression).is_none() {
        if let Some(a) = s.get_mut("progressions").and_then(Json::as_array_mut) {
            a.push(json!([cat.xp_progression, start_xp.max(0)]));
        }
        added = true;
    }
    let value = progressions(s)
        .into_iter()
        .find(|r| r.0 == cat.xp_progression)
        .map_or(0, |r| r.1);
    s.insert("level".into(), json!(cat.level(value)));
    s.insert("level_fraction".into(), json!(cat.level_fraction(value)));
    for &m in mirrors {
        if m != cat.xp_progression && progression_row(s, m).is_none() {
            if let Some(a) = s.get_mut("progressions").and_then(Json::as_array_mut) {
                a.push(json!([m, value]));
            }
            added = true;
        }
    }
    added
}

/// Adds rows at value 0 for the progressions the character lacks (worldserver.reputation_rows and the ws_record_progressions
/// loop; the client's list holds at most 127 when `cap`). -> the indices added.
pub fn add_zero_rows(c: &mut Map<String, Json>, indices: &[i64], cap: bool) -> Vec<i64> {
    let Some(s) = state_mut(c, true) else {
        return Vec::new();
    };
    let mut have: Vec<i64> = progressions(s).iter().map(|r| r.0).collect();
    let mut added = Vec::new();
    for &p in indices {
        let len = have.len();
        if !have.contains(&p) && (!cap || len < 127) {
            if let Some(a) = s.get_mut("progressions").and_then(Json::as_array_mut) {
                a.push(json!([p, 0]));
            }
            have.push(p);
            added.push(p);
        }
    }
    added
}

// ---- members of the family-4 objects ----------------------------------------------------------------------------

/// char_gen.inventory_value: {slot: entry or None (= emptied)}.
pub fn inventory_value(slots: &BTreeMap<i64, Option<Entry>>, total: i64) -> Value {
    let mut table = BTreeMap::new();
    for (&n, e) in slots {
        if !(0..total).contains(&n) {
            continue;
        }
        let v = match e {
            None => Value::st([
                (0, Value::int(-1)),
                (8, Value::int(0)),
                (0x10, Value::int(0)),
                (0x14, Value::int(0)),
            ]),
            Some(e) => Value::st([
                (0, Value::int(e.index)),
                (8, Value::Int(e.iid as i128)),
                (0x10, Value::int(e.quantity)),
                (0x14, Value::int(0)),
            ]),
        };
        table.insert((n * SLOT_SIZE) as u32, v);
    }
    Value::st([(8, Value::Struct(table))])
}

/// char_gen.equipped_value: all 20 equipment slots (0 = nothing).
pub fn equipped_value(eq: &BTreeMap<i64, u64>) -> Value {
    Value::st((0..EQUIPMENT_SLOTS).map(|k| {
        (
            (8 * k) as u32,
            Value::Int(eq.get(&k).copied().unwrap_or(0) as i128),
        )
    }))
}

/// char_gen.progressions_value.
pub fn progressions_value(rows: &[(i64, i64)]) -> Value {
    let list: Vec<Option<Value>> = rows
        .iter()
        .take(127)
        .map(|(index, value)| {
            Some(Value::st([
                (0, Value::int(*value)),
                (4, Value::int(0)),
                (8, Value::int(0)),
                (0xC, Value::int(*index)),
            ]))
        })
        .collect();
    Value::st([(0, Value::int(list.len() as i64)), (4, Value::List(list))])
}

/// items.character_members (a full object: changes=None).
pub fn character_members(c: &Map<String, Json>, opts: &ItemOptions) -> Vec<(u32, Value)> {
    let Some(s) = state(c) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let cooldowns = int_keyed(s.get("cooldowns"), int_of);
    if !cooldowns.is_empty() {
        out.push((
            COOLDOWNS,
            Value::st(
                cooldowns
                    .iter()
                    .filter(|(k, _)| (0..32).contains(*k))
                    .map(|(k, v)| ((8 * k) as u32, Value::int(*v))),
            ),
        ));
    }
    let sl = slots(s);
    let eq = equipped(s);
    let pr = progressions(s);
    if sl.is_empty() && eq.is_empty() && pr.is_empty() {
        return out;
    }
    if !sl.is_empty() {
        let m: BTreeMap<i64, Option<Entry>> = sl.into_iter().map(|(k, e)| (k, Some(e))).collect();
        out.push((CHARACTER_INVENTORY, inventory_value(&m, 256)));
    }
    if !eq.is_empty() {
        out.push((CHARACTER_EQUIPPED, equipped_value(&eq)));
    }
    if !pr.is_empty() {
        let mapped: Vec<i64> = match opts.xp_curve.as_ref().filter(|c| c.mapped) {
            Some(cv) => std::iter::once(cv.progression)
                .chain(cv.mirrors.iter().copied())
                .collect(),
            None => Vec::new(),
        };
        let rows: Vec<(i64, i64)> = pr
            .into_iter()
            .map(|(i, v)| {
                if mapped.contains(&i) {
                    (i, client_xp_value(opts.xp_curve.as_ref(), v))
                } else {
                    (i, v)
                }
            })
            .collect();
        out.push((CHARACTER_PROGRESSIONS, progressions_value(&rows)));
    }
    out
}

/// items.account_members.
pub fn account_members(inv: &Map<String, Json>) -> Vec<(u32, Value)> {
    let sl = account_slots(inv);
    if sl.is_empty() {
        return Vec::new();
    }
    let m: BTreeMap<i64, Option<Entry>> = sl.into_iter().map(|(k, e)| (k, Some(e))).collect();
    vec![(ACCOUNT_INVENTORY, inventory_value(&m, 128))]
}

/// items.node_flags: node indices -> {node: 1} below NODE_BYTES.
pub fn node_flags(nodes: &[i64]) -> BTreeMap<i64, i64> {
    nodes
        .iter()
        .filter(|n| (0..NODE_BYTES).contains(*n))
        .map(|n| (*n, 1))
        .collect()
}

fn byte_struct(m: &BTreeMap<i64, i64>) -> Value {
    Value::st(m.iter().map(|(k, v)| (*k as u32, Value::int(*v))))
}

fn role_entry(node: i64) -> Value {
    Value::st([
        (0, Value::st([(0, Value::int(node)), (1, Value::int(0))])),
        (2, Value::int(0)),
    ])
}

/// items.subclass_instance: the instance data (+0x28) of a subclass item.
pub fn subclass_instance(index: i64, opts: &ItemOptions) -> Option<BTreeMap<u32, Value>> {
    let sc = subclass(index)?;
    let every = opts.subclass_unlock == "all";
    let entries = [
        if every { sc.grenade } else { -1 },
        if every { sc.super_ } else { -1 },
        sc.melee,
        if every { sc.jump } else { -1 },
        sc.sprint,
    ];
    let mut nodes: Vec<i64> = vec![sc.melee, sc.sprint, sc.base];
    if every {
        nodes.extend([sc.grenade, sc.jump, sc.super_]);
    }
    nodes.sort();
    nodes.dedup();
    let xp = if every {
        opts.subclass_xp.unwrap_or(SUBCLASS_ALL_XP)
    } else {
        0
    };
    let mut v = BTreeMap::new();
    v.insert(
        0,
        Value::st([
            (0, Value::int(xp)),
            (4, Value::int(0)),
            (8, Value::int(0)),
            (0xC, Value::int(sc.progression)),
        ]),
    );
    v.insert(
        0x10,
        Value::st(
            entries
                .iter()
                .enumerate()
                .map(|(k, n)| ((k * 3) as u32, role_entry(*n))),
        ),
    );
    v.insert(
        0x22,
        Value::st(nodes.iter().map(|n| (*n as u32, Value::int(1)))),
    );
    let row = match opts.grid_rows.get(&index) {
        Some(Json::Null) | None => Some(sc.grid_row),
        Some(Json::Bool(false)) => None,
        Some(Json::String(s)) if s == "none" => None,
        Some(v) => int_of(v),
    };
    if let Some(r) = row {
        v.insert(0x20, Value::int(r));
    }
    Some(v)
}

fn node_list(v: Option<&Json>) -> Vec<i64> {
    v.and_then(Json::as_array)
        .map(|a| a.iter().filter_map(int_of).collect())
        .unwrap_or_default()
}

/// items.item_level_of (the core, under fr2's layers: crate::econ::item_level_of): the armour's +0x20 (tenths of a level),
/// 0 = not sent.
pub fn core_item_level_of(s: &Map<String, Json>, iid: u64, opts: &ItemOptions) -> i64 {
    let Some(mode) = &opts.item_level else {
        return 0;
    };
    let Some(slot) = item_info(s, iid)
        .and_then(|i| i.get("equip_slot"))
        .and_then(int_of)
    else {
        return 0;
    };
    if !ARMOUR_SLOTS.contains(&slot) {
        return 0;
    }
    let level = if mode.as_str() == Some("character") {
        s.get("level").and_then(int_of)
    } else {
        int_of(mode)
    };
    level.map_or(0, |l| l.clamp(0, 3276) * 10)
}

/// char_gen.item_object.
pub fn item_object(
    iid: u64,
    fields: Vec<(u32, Value)>,
    index: i64,
    owner: u64,
    kind: i64,
) -> Value {
    let mut v = BTreeMap::new();
    v.insert(0, Value::Int(iid as i128));
    v.insert(
        ITEM_OWNER,
        Value::st([(0, Value::Int(owner as i128)), (8, Value::int(kind))]),
    );
    v.insert(ITEM_DEFINITION, Value::int(index));
    for (k, f) in fields {
        v.insert(k, f);
    }
    Value::Struct(v)
}

/// items.item_values (changes=None or a set of instance ids): the item objects of the character's and the account's
/// instanced items, by instance id. G3 item XP blocks (ws_weapon_progress / ws_armour_progress) are not built yet.
pub fn item_values(
    char_: &Map<String, Json>,
    account_id: u64,
    inv: &Map<String, Json>,
    wanted: Option<&[u64]>,
    opts: &ItemOptions,
    cat: &Catalog,
) -> Vec<(u64, Value)> {
    let empty = Map::new();
    let s = state(char_).unwrap_or(&empty);
    let cid = crate::model::char_id(char_);
    let vault_info = inv
        .get("item_info")
        .and_then(Json::as_object)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for (owner, kind, sl) in [(cid, 0i64, slots(s)), (account_id, 1, account_slots(inv))] {
        for (_slot, e) in sl {
            if e.iid == 0 || wanted.is_some_and(|w| !w.contains(&e.iid)) {
                continue;
            }
            let mut fields: Vec<(u32, Value)> = Vec::new();
            let mut info_state: Option<Map<String, Json>> = None;
            let owner_ok = if kind == 1 && subclass(e.index).is_none() {
                match vault_info.get(&e.iid.to_string()).and_then(Json::as_object) {
                    Some(rec) if rec.get("build").is_some_and(crate::config::truthy) => {
                        let mut st = s.clone();
                        st.insert("item_info".into(), json!({ e.iid.to_string(): rec }));
                        st.insert("equipped".into(), json!({}));
                        info_state = Some(st);
                        true
                    }
                    _ => false,
                }
            } else {
                owner == cid
            };
            let st = info_state.as_ref().unwrap_or(s);
            if subclass(e.index).is_some() {
                if let Some(mut inst) = subclass_instance(e.index, opts) {
                    let chosen = if owner == cid {
                        item_info(s, e.iid)
                    } else {
                        None
                    };
                    if let Some(nodes) =
                        chosen.and_then(|c| c.get("nodes")).filter(|n| !n.is_null())
                    {
                        inst.insert(0x22, byte_struct(&node_flags(&node_list(Some(nodes)))));
                        let roles = node_list(chosen.and_then(|c| c.get("role_nodes")));
                        if let Some(Value::Struct(r)) = inst.get_mut(&0x10) {
                            for (role, n) in roles.iter().enumerate() {
                                r.insert((role * 3) as u32, role_entry(*n));
                            }
                        }
                    }
                    fields.push((ITEM_INSTANCE, Value::Struct(inst)));
                }
            } else if owner_ok {
                if let Some(info) = item_info(st, e.iid) {
                    if let Some(build) = info.get("build").filter(|b| crate::config::truthy(b)) {
                        let chosen = info.get("nodes").filter(|n| !n.is_null());
                        let mut flags =
                            node_flags(&node_list(chosen.or_else(|| build.get("nodes"))));
                        for (n, have) in int_keyed(info.get("node_steps"), int_of) {
                            if let Some(f) = flags.get_mut(&n) {
                                *f = have;
                            }
                        }
                        let mut inst = BTreeMap::new();
                        inst.insert(
                            0x20,
                            Value::int(build.get("grid_row").and_then(int_of).unwrap_or(0)),
                        );
                        if !flags.is_empty() {
                            inst.insert(0x22, byte_struct(&flags));
                        }
                        fields.push((ITEM_INSTANCE, Value::Struct(inst)));
                        let level_q = crate::econ::item_level_of(st, e.iid, Some(e.index), opts);
                        if level_q != 0 {
                            fields.push((0x18, Value::st([(8, Value::int(level_q))])));
                        }
                        if let Some((xp, prog, _, _)) =
                            crate::gear::progress_of(cat, st, e.iid, e.index, opts)
                        {
                            if let Some((_, Value::Struct(inst))) =
                                fields.iter_mut().find(|f| f.0 == ITEM_INSTANCE)
                            {
                                inst.insert(
                                    0,
                                    Value::st([
                                        (0, Value::int(xp)),
                                        (4, Value::int(0)),
                                        (8, Value::int(0)),
                                        (0xC, Value::int(prog)),
                                    ]),
                                );
                            }
                        }
                    }
                }
            }
            out.push((e.iid, item_object(e.iid, fields, e.index, owner, kind)));
        }
    }
    out.sort_by_key(|p| p.0);
    out
}

// ---- the family-0 peer character and its gear block -------------------------------------------------------------

/// items.peer_equipped: {equipment slot: (instance id, index, pattern)}; a slot taken off = (0, -1).
pub fn peer_equipped(c: &Map<String, Json>) -> BTreeMap<i64, (u64, i64, Option<i64>)> {
    let Some(s) = state(c) else {
        return BTreeMap::new();
    };
    let index_of: BTreeMap<u64, i64> = slots(s)
        .values()
        .filter(|e| e.iid != 0)
        .map(|e| (e.iid, e.index))
        .collect();
    let pats = patterns(s);
    let mut out: BTreeMap<i64, (u64, i64, Option<i64>)> = unequipped(s)
        .into_iter()
        .map(|sl| (sl, (0, -1, None)))
        .collect();
    for (slot, iid) in equipped(s) {
        if let Some(&index) = index_of.get(&iid) {
            out.insert(slot, (iid, index, pats.get(&slot).copied()));
        }
    }
    out
}

/// items.emblem_plate_code: the worn emblem's index (ws_emblem_plates), else None.
pub fn emblem_plate_code(c: &Map<String, Json>, opts: &ItemOptions) -> Option<i64> {
    if !opts.emblem_plates {
        return None;
    }
    let (_, index, _) = *peer_equipped(c).get(&EMBLEM_SLOT)?;
    (index >= 0).then_some(index)
}

/// items.gear_level: the level, raised to ws_peer_level_min (custom items' level_min not ported).
pub fn gear_level(c: &Map<String, Json>, opts: &ItemOptions) -> Option<i64> {
    let level = character_level(c);
    let level = match opts.peer_level_min {
        Some(floor) => Some(level.unwrap_or(0).max(floor)),
        None => level,
    };
    let empty = Map::new();
    crate::econ::custom::merge_level(state(c).unwrap_or(&empty), level, opts)
}

/// items._character_stats in "definition" mode: the loadout's stats, else the worn armour's own stats, else the rule's
/// ws_character_stats; at most 16. (ws_stat_totals "client" needs the stat tables: not ported.)
pub fn character_stats(c: &Map<String, Json>, opts: &ItemOptions) -> BTreeMap<i64, i64> {
    let empty = Map::new();
    let mut out = crate::econ::character_stats(state(c).unwrap_or(&empty), opts);
    // fr5_crucible_x360's wrapper (outermost): the fixed totals in a normalised Crucible playlist
    if let Some(p) = &opts.p8_stats {
        p.character_stats(c, crate::actor::unix_now(), &mut out);
    }
    out
}

/// items._character_stats (the core; "client" totals with the stat tables, G6).
pub fn core_character_stats(s: &Map<String, Json>, opts: &ItemOptions) -> BTreeMap<i64, i64> {
    let given = int_keyed(s.get("stats"), int_of);
    if !given.is_empty() {
        return given;
    }
    if opts.stat_totals_client && opts.stat_tables.is_some() {
        return crate::stats::client_totals(s, opts);
    }
    let wanted: [i64; 8] = [0, 1, 2, 3, 4, 5, 6, 7];
    let index_of: BTreeMap<u64, i64> = slots(s)
        .values()
        .filter(|e| e.iid != 0)
        .map(|e| (e.iid, e.index))
        .collect();
    let mut totals: BTreeMap<i64, i64> = BTreeMap::new();
    for (slot, iid) in equipped(s) {
        if !ARMOUR_SLOTS.contains(&slot) {
            continue;
        }
        let _ = index_of.get(&iid);
        let info = item_info(s, iid);
        let stats = match info
            .and_then(|i| i.get("stats"))
            .filter(|v| crate::config::truthy(v))
        {
            Some(st) => int_keyed(Some(st), int_of),
            None => int_keyed(info.and_then(|i| i.get("def_stats")), int_of),
        };
        for (k, v) in stats {
            if wanted.contains(&k) {
                *totals.entry(k).or_insert(0) += v;
            }
        }
    }
    if totals.is_empty() {
        let d = int_keyed(s.get("stats_default"), int_of);
        if !d.is_empty() {
            return d;
        }
    }
    totals.into_iter().take(16).collect()
}

/// items._weapon_stats.
pub fn weapon_stats(
    c: &Map<String, Json>,
    opts: &ItemOptions,
) -> BTreeMap<i64, BTreeMap<i64, i64>> {
    let empty = Map::new();
    let mut out = crate::econ::weapon_stats(state(c).unwrap_or(&empty), opts);
    if let Some(p) = &opts.p8_stats {
        p.weapon_stats(c, crate::actor::unix_now(), &mut out);
    }
    out
}

/// items._weapon_stats (the core).
pub fn core_weapon_stats(
    s: &Map<String, Json>,
    opts: &ItemOptions,
) -> BTreeMap<i64, BTreeMap<i64, i64>> {
    let mut out: BTreeMap<i64, BTreeMap<i64, i64>> = BTreeMap::new();
    if let Some(m) = s.get("weapon_stats").and_then(Json::as_object) {
        for (k, v) in m {
            let st = int_keyed(Some(v), int_of);
            if let (Ok(slot), false) = (k.parse::<i64>(), st.is_empty()) {
                out.insert(slot, st);
            }
        }
    }
    for (slot, iid) in equipped(s) {
        if WEAPON_SLOTS.contains(&slot) && !out.contains_key(&slot) && opts.weapon_def_stats {
            let st = int_keyed(item_info(s, iid).and_then(|i| i.get("def_stats")), int_of);
            if !st.is_empty() {
                out.insert(slot, st.into_iter().take(16).collect());
            }
        }
    }
    out
}

/// items._weapon_perks.
pub fn weapon_perks(c: &Map<String, Json>, opts: &ItemOptions) -> BTreeMap<i64, Vec<i64>> {
    let empty = Map::new();
    let cat = opts.last_catalog.clone().unwrap_or_default();
    crate::econ::weapon_perks(state(c).unwrap_or(&empty), &cat, opts)
}

/// items._weapon_perks (the core).
pub fn core_weapon_perks(s: &Map<String, Json>, opts: &ItemOptions) -> BTreeMap<i64, Vec<i64>> {
    let mut out = BTreeMap::new();
    if !opts.weapon_perks {
        return out;
    }
    for (slot, iid) in equipped(s) {
        let perks = node_list(item_info(s, iid).and_then(|i| i.get("perks")));
        if WEAPON_SLOTS.contains(&slot) && !perks.is_empty() {
            out.insert(slot, perks.into_iter().take(WEAPON_PERK_COUNT).collect());
        }
    }
    out
}

/// items.character_perks.
pub fn character_perks(c: &Map<String, Json>, opts: &ItemOptions) -> Vec<i64> {
    let empty = Map::new();
    let cat = opts.last_catalog.clone().unwrap_or_default();
    crate::econ::character_perks(state(c).unwrap_or(&empty), &cat, opts)
}

/// items.character_perks (the core, with custom_items.merge_char_perks).
pub fn core_character_perks(s: &Map<String, Json>, opts: &ItemOptions) -> Vec<i64> {
    let mut perks = node_list(s.get("perks"));
    for (slot, iid) in equipped(s) {
        if ARMOUR_SLOTS.contains(&slot) {
            perks.extend(node_list(
                item_info(s, iid).and_then(|i| i.get("char_perks")),
            ));
        }
    }
    let mut seen = Vec::new();
    for p in perks {
        if !seen.contains(&p) {
            seen.push(p);
        }
    }
    let mut seen = crate::econ::custom::merge_char_perks(s, seen, opts);
    seen.truncate(GEAR_PERK_COUNT);
    seen
}

/// items.ability_entries.
pub fn ability_entries(abilities: Option<&Json>, unlock: &str) -> BTreeMap<u32, Value> {
    let list = match abilities {
        Some(Json::Object(m)) => m
            .get(unlock)
            .filter(|v| !v.is_null())
            .or_else(|| m.get("all"))
            .cloned(),
        Some(v) => Some(v.clone()),
        None => None,
    };
    let mut out = BTreeMap::new();
    for (k, entry) in list
        .as_ref()
        .and_then(Json::as_array)
        .map(|a| a.iter().take(5).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .enumerate()
    {
        if entry.is_null() {
            continue;
        }
        let (index, words) = match entry {
            Json::Object(o) => (o.get("index").and_then(int_of), o.get("words")),
            v => (int_of(v), None),
        };
        let Some(index) = index else { continue };
        let mut v = BTreeMap::new();
        v.insert(0, Value::int(index));
        let w = node_list(words);
        if !w.is_empty() {
            v.insert(
                4,
                Value::st(
                    w.iter()
                        .take(8)
                        .enumerate()
                        .map(|(i, x)| ((i * 4) as u32, Value::int(*x & 0xFFFF_FFFF))),
                ),
            );
        }
        out.insert(k as u32 * ABILITY_ENTRY_SIZE, Value::Struct(v));
    }
    out
}

fn stat_pairs(stats: &BTreeMap<i64, i64>) -> Value {
    Value::st(stats.iter().take(16).enumerate().map(|(k, (i, v))| {
        (
            (k * 8) as u32,
            Value::st([(0, Value::int(*i)), (4, Value::int(*v))]),
        )
    }))
}

/// char_gen.peer_gear_value.
pub fn peer_gear_value(
    eq: &BTreeMap<i64, (u64, i64, Option<i64>)>,
    wstats: &BTreeMap<i64, BTreeMap<i64, i64>>,
    level: Option<i64>,
    stats: &BTreeMap<i64, i64>,
) -> BTreeMap<u32, Value> {
    let mut entries = BTreeMap::new();
    for (slot, (iid, index, pattern)) in eq {
        if !(0..EQUIPMENT_SLOTS).contains(slot) {
            continue;
        }
        let mut e = BTreeMap::new();
        e.insert(0, Value::Int(*iid as i128));
        e.insert(8, Value::int(*index));
        if let Some(p) = pattern {
            e.insert(0xA, Value::int(*p));
        }
        entries.insert((*slot * PEER_EQUIPPED_SIZE) as u32, Value::Struct(e));
    }
    let mut v = BTreeMap::new();
    v.insert(PEER_EQUIPPED, Value::Struct(entries));
    for (slot, st) in wstats {
        if let Some(off) = weapon_stats_offset(*slot) {
            v.insert(off, stat_pairs(st));
        }
    }
    if let Some(l) = level {
        v.insert(PEER_LEVEL, Value::int(l));
    }
    if !stats.is_empty() {
        v.insert(PEER_STATS, stat_pairs(stats));
    }
    v
}

/// items.timed_entries: cooldown slots still running, nearest first, at most 8.
pub fn timed_entries(c: &Map<String, Json>, now: i64, opts: &ItemOptions) -> Vec<(i64, i64)> {
    let Some(s) = state(c) else {
        return Vec::new();
    };
    let mut ends: BTreeMap<i64, i64> = int_keyed(s.get("cooldowns"), int_of)
        .into_iter()
        .filter(|(_, end)| *end > now)
        .collect();
    // R245: a worn custom item's boosts (X6)
    for (slot, end) in crate::econ::custom::boosts(s, opts, now) {
        if end > now && end > ends.get(&slot).copied().unwrap_or(0) {
            ends.insert(slot, end);
        }
    }
    let mut rows: Vec<(i64, i64)> = ends.into_iter().map(|(slot, end)| (end, slot)).collect();
    rows.sort();
    rows.into_iter()
        .map(|(end, slot)| (slot, end))
        .take(TIMED_COUNT)
        .collect()
}

fn timed_value(rows: &[(i64, i64)]) -> Value {
    Value::st((0..TIMED_COUNT).map(|i| {
        let v = match rows.get(i) {
            Some((slot, end)) => Value::st([(0, Value::int(*slot)), (8, Value::int(*end))]),
            None => Value::st([(0, Value::int(-1)), (8, Value::int(0))]),
        };
        (i as u32 * TIMED_SIZE, v)
    }))
}

/// items.peer_progress: (fraction, s32, s16) for struct 80801923 at +0x7A0, or None.
pub fn peer_progress(c: &Map<String, Json>, opts: &ItemOptions) -> Option<(f64, i64, i64)> {
    let mut out = match &opts.peer_progress {
        Json::String(s) if s == "xp" => Some((
            state(c)
                .and_then(|s| s.get("level_fraction"))
                .and_then(Json::as_f64)
                .unwrap_or(0.0),
            0,
            -1,
        )),
        Json::Array(a) if !a.is_empty() => Some((
            a[0].as_f64().unwrap_or(0.0),
            a.get(1).and_then(int_of).unwrap_or(0),
            a.get(2).and_then(int_of).unwrap_or(-1),
        )),
        _ => None,
    };
    if let Some(code) = emblem_plate_code(c, opts) {
        let (f, n, _) = out.unwrap_or((0.0, 0, -1));
        out = Some((f, n, code));
    }
    out
}

/// items.peer_character_value with the prod wrappers: custom items' words and full lists (R245), progression's gear words in
/// full (PFX-A), the shader dyes (R184 / G2 / FR22-8).
pub fn peer_character_value(c: &Map<String, Json>, opts: &ItemOptions, now: i64) -> Value {
    let mut v = base_character_triple(c);
    let gear = peer_equipped(c);
    let level = gear_level(c, opts);
    let totals = character_stats(c, opts);
    let abilities = ability_entries(
        state(c).and_then(|s| s.get("abilities")),
        &opts.subclass_unlock,
    );
    let perks = character_perks(c, opts);
    let wperks = weapon_perks(c, opts);
    let timed = if opts.timed_entries
        || state(c).is_some_and(|s| crate::econ::custom::wears_boosts(s, opts))
    {
        Some(timed_entries(c, now, opts))
    } else {
        None
    };
    let empty = Map::new();
    let s = state(c).unwrap_or(&empty);
    let cat = opts.last_catalog.clone().unwrap_or_default();
    let words = crate::econ::ability_words(s, &cat, opts);
    if !gear.is_empty()
        || level.is_some()
        || !totals.is_empty()
        || !abilities.is_empty()
        || !perks.is_empty()
        || timed.is_some()
        || !words.is_empty()
    {
        let mut block = peer_gear_value(&gear, &weapon_stats(c, opts), level, &totals);
        if !abilities.is_empty() {
            block.insert(ABILITY_ENTRIES, Value::Struct(abilities));
        }
        if !perks.is_empty() {
            block.insert(
                GEAR_PERKS,
                Value::st(
                    perks
                        .iter()
                        .enumerate()
                        .map(|(i, p)| ((2 * i) as u32, Value::int(*p))),
                ),
            );
        }
        for (slot, list) in &wperks {
            if gear.contains_key(slot) {
                if let Some(off) = weapon_perks_offset(*slot) {
                    block.insert(
                        off,
                        Value::st(
                            list.iter()
                                .enumerate()
                                .map(|(i, p)| ((2 * i) as u32, Value::int(*p))),
                        ),
                    );
                }
            }
        }
        if let Some(t) = timed {
            block.insert(TIMED, timed_value(&t));
        }
        if !words.is_empty() {
            block.insert(GLOBAL_WORDS, words_value(&words, false));
        }
        if opts.econ.custom.table.is_some() {
            full_lists(&mut block, &gear, c, &words, now, opts);
        }
        if crate::econ::words_in_full(opts)
            && opts
                .econ
                .progression
                .as_ref()
                .is_some_and(|p| p.cfg.get("gear_words").is_some_and(crate::config::truthy))
        {
            block.insert(GLOBAL_WORDS, words_value(&words, true));
        }
        v.insert(PEER_GEAR, Value::Struct(block));
    }
    let dyes = crate::dyes::gear_dyes(c, opts);
    if !dyes.is_empty() {
        if let Some(Value::Struct(block)) = v.get_mut(&PEER_GEAR) {
            let none = opts.dyes.as_ref().map_or((-1, -1), |d| d.none);
            if let Value::Struct(entries) = block
                .entry(PEER_EQUIPPED)
                .or_insert_with(|| Value::Struct(BTreeMap::new()))
            {
                for (slot, pairs) in &dyes {
                    if let Some(Value::Struct(e)) =
                        entries.get_mut(&((*slot * PEER_EQUIPPED_SIZE) as u32))
                    {
                        e.insert(
                            crate::dyes::GEAR_DYE_PAIRS,
                            crate::dyes::dye_pairs_value(pairs, none),
                        );
                    }
                }
            }
        }
    }
    if let Some((f, n, s16)) = peer_progress(c, opts) {
        v.insert(
            PEER_PROGRESS,
            Value::st([
                (0, Value::Real(f as f32)),
                (4, Value::int(n)),
                (8, Value::int(s16)),
            ]),
        );
    }
    Value::Struct(v)
}

/// peer gear block +0xB8: 32 u32 modifier words tried against every ability (R245).
pub const GLOBAL_WORDS: u32 = 0xB8;

fn words_value(words: &[i64], full: bool) -> Value {
    let n = if full {
        crate::econ::custom::ABILITY_WORDS
    } else {
        words.len()
    };
    Value::st((0..n).map(|i| {
        (
            (4 * i) as u32,
            Value::int(words.get(i).map_or(0, |w| w & 0xFFFF_FFFF)),
        )
    }))
}

/// items._full_lists (R245, with a custom items table): the lists a custom item can add to go out in full, -1 / 0 padded.
fn full_lists(
    block: &mut BTreeMap<u32, Value>,
    gear: &BTreeMap<i64, (u64, i64, Option<i64>)>,
    c: &Map<String, Json>,
    words: &[i64],
    now: i64,
    opts: &ItemOptions,
) {
    let pad = |v: Option<&Value>| -> Value {
        let mut m = match v {
            Some(Value::Struct(m)) => m.clone(),
            _ => BTreeMap::new(),
        };
        let have = m.len();
        for k in have..16 {
            m.insert(
                (8 * k) as u32,
                Value::st([(0, Value::int(-1)), (4, Value::int(0))]),
            );
        }
        Value::Struct(m)
    };
    let stats = pad(block.get(&PEER_STATS));
    block.insert(PEER_STATS, stats);
    for slot in WEAPON_SLOTS {
        if gear.contains_key(&slot) {
            if let Some(off) = weapon_stats_offset(slot) {
                let v = pad(block.get(&off));
                block.insert(off, v);
            }
            if let Some(off) = weapon_perks_offset(slot) {
                let mut m = match block.get(&off) {
                    Some(Value::Struct(m)) => m.clone(),
                    _ => BTreeMap::new(),
                };
                for i in m.len()..WEAPON_PERK_COUNT {
                    m.insert((2 * i) as u32, Value::int(-1));
                }
                block.insert(off, Value::Struct(m));
            }
        }
    }
    let mut m = match block.get(&GEAR_PERKS) {
        Some(Value::Struct(m)) => m.clone(),
        _ => BTreeMap::new(),
    };
    for i in m.len()..GEAR_PERK_COUNT {
        m.insert((2 * i) as u32, Value::int(-1));
    }
    block.insert(GEAR_PERKS, Value::Struct(m));
    block.entry(PEER_LEVEL).or_insert(Value::int(0));
    block.insert(TIMED, timed_value(&timed_entries(c, now, opts)));
    block.insert(GLOBAL_WORDS, words_value(words, true));
}

/// {0: id, 8: {race, gender, class}, 0xC: appearance} (the start of the character, summary and peer objects).
pub fn base_character_triple(c: &Map<String, Json>) -> BTreeMap<u32, Value> {
    let mut v = BTreeMap::new();
    v.insert(0, Value::Int(crate::model::char_id(c) as i128));
    v.insert(
        8,
        Value::st([
            (0, Value::int(crate::model::char_int(c, "race"))),
            (1, Value::int(crate::model::char_int(c, "gender"))),
            (2, Value::int(crate::model::char_int(c, "class"))),
        ]),
    );
    v.insert(
        0xC,
        crate::pyjson::to_value(c.get("appearance").unwrap_or(&Json::Null)),
    );
    v
}

/// items.summary_gear_value (modes "level", "full", "none").
pub fn summary_gear_value(c: &Map<String, Json>, mode: &Json, opts: &ItemOptions) -> Option<Value> {
    let m = mode.as_str().unwrap_or("");
    if mode.is_null() || m == "none" || mode == &Json::Bool(false) {
        return None;
    }
    let level = character_level(c);
    let totals = character_stats(c, opts);
    if m == "full" {
        let gear = peer_equipped(c);
        if gear.is_empty() && level.is_none() && totals.is_empty() {
            return None;
        }
        return Some(Value::Struct(peer_gear_value(
            &gear,
            &weapon_stats(c, opts),
            level,
            &totals,
        )));
    }
    if level.is_none() && totals.is_empty() {
        return None;
    }
    Some(Value::Struct(peer_gear_value(
        &BTreeMap::new(),
        &BTreeMap::new(),
        level,
        &totals,
    )))
}

/// items.gear_signature: a text that changes when the peer gear block would.
pub fn gear_signature(c: &Map<String, Json>, opts: &ItemOptions, now: i64) -> String {
    crate::pyjson::canonical(&peer_character_value(c, opts, now))
}

// ---- changes of the state (items.Changes) and the inventory requests ------------------------------------------

/// items.Changes: what one change of the state means for the client.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changes {
    /// character inventory slot -> entry, None = emptied
    pub char_slots: BTreeMap<i64, Option<Entry>>,
    pub account_slots: BTreeMap<i64, Option<Entry>>,
    /// (instance id, owned by the account) of item objects to send
    pub items: Vec<(u64, bool)>,
    pub equipped: bool,
    pub progressions: bool,
    pub level: bool,
    pub cooldowns: BTreeMap<i64, i64>,
}

impl Changes {
    pub fn merge(&mut self, o: Changes) {
        self.char_slots.extend(o.char_slots);
        self.account_slots.extend(o.account_slots);
        self.items.extend(o.items);
        self.equipped |= o.equipped;
        self.progressions |= o.progressions;
        self.level |= o.level;
        self.cooldowns.extend(o.cooldowns);
    }
}

/// items.character_members(char, changes): a delta's members.
pub fn character_members_delta(
    c: &Map<String, Json>,
    ch: &Changes,
    opts: &ItemOptions,
) -> Vec<(u32, Value)> {
    let mut out = Vec::new();
    if !ch.cooldowns.is_empty() {
        out.push((
            COOLDOWNS,
            Value::st(
                ch.cooldowns
                    .iter()
                    .filter(|(k, _)| (0..32).contains(*k))
                    .map(|(k, v)| ((8 * k) as u32, Value::int(*v))),
            ),
        ));
    }
    let Some(s) = state(c) else {
        return out;
    };
    if ch.char_slots.is_empty() && !ch.equipped && !ch.progressions {
        return out;
    }
    if !ch.char_slots.is_empty() {
        out.push((CHARACTER_INVENTORY, inventory_value(&ch.char_slots, 256)));
    }
    if ch.equipped {
        out.push((CHARACTER_EQUIPPED, equipped_value(&equipped(s))));
    }
    if ch.progressions {
        if let Some((k, v)) = character_members(c, opts)
            .into_iter()
            .find(|(k, _)| *k == CHARACTER_PROGRESSIONS)
        {
            out.push((k, v));
        } else {
            out.push((CHARACTER_PROGRESSIONS, progressions_value(&[])));
        }
    }
    out
}

/// items.account_members(account, changes).
pub fn account_members_delta(ch: &Changes) -> Vec<(u32, Value)> {
    if ch.account_slots.is_empty() {
        return Vec::new();
    }
    vec![(ACCOUNT_INVENTORY, inventory_value(&ch.account_slots, 128))]
}

fn hex_iid(iid: u64) -> String {
    format!("0x{iid:016X}")
}

/// items.equipment_slot_of: the equipment slot an owned item belongs to.
fn equipment_slot_of(
    s: &Map<String, Json>,
    cat: &Catalog,
    iid: u64,
) -> Result<(i64, Entry), String> {
    let (slot, entry) = slots(s)
        .into_iter()
        .find(|(_, e)| e.iid == iid)
        .ok_or_else(|| format!("the character does not own an item with instance id {iid:#x}"))?;
    let mut known = item_info(s, iid)
        .and_then(|i| i.get("equip_slot"))
        .and_then(int_of);
    if known.is_none() {
        known = cat
            .item(entry.index)
            .and_then(|i| i.get("equip_slot"))
            .and_then(int_of);
    }
    if known.is_none() {
        for (bucket, (first, count, scope)) in &cat.buckets {
            if *scope == 0 && (*first..first + count).contains(&slot) {
                known = cat
                    .equip_bucket
                    .iter()
                    .find(|(_, b)| *b == bucket)
                    .map(|(e, _)| *e);
            }
        }
    }
    let known = known.ok_or_else(|| {
        format!(
            "the equipment slot of item {} (inventory slot {slot}) is not known",
            entry.index
        )
    })?;
    Ok((known, entry))
}

fn sub_map<'a>(s: &'a mut Map<String, Json>, name: &str) -> &'a mut Map<String, Json> {
    if !s.get(name).is_some_and(Json::is_object) {
        s.insert(name.into(), json!({}));
    }
    match s.get_mut(name) {
        Some(Json::Object(m)) => m,
        _ => unreachable!("inserted above"),
    }
}

/// items._wear.
pub fn wear(s: &mut Map<String, Json>, slot: i64, iid: u64) {
    let info = item_info(s, iid).cloned().unwrap_or_default();
    sub_map(s, "equipped").insert(slot.to_string(), json!(iid));
    for (name, key) in [("patterns", "pattern"), ("weapon_stats", "stats")] {
        let m = sub_map(s, name);
        m.remove(&slot.to_string());
        if let Some(v) = info.get(key).filter(|v| !v.is_null()) {
            m.insert(slot.to_string(), v.clone());
        }
    }
    if let Some(Json::Array(a)) = s.get_mut("unequipped") {
        if let Some(i) = a.iter().position(|v| int_of(v) == Some(slot)) {
            a.remove(i);
        }
    }
}

/// items.equip_item (WorldServer 403). The G4 subclass switch (its abilities from the talent grid) and the G5 maxing of
/// worn gear are not ported: noted as `unported` in the note.
pub fn equip_item(
    c: &mut Map<String, Json>,
    cat: &Catalog,
    iid: u64,
    opts: &ItemOptions,
) -> Result<(Changes, Map<String, Json>), String> {
    let s = state_mut(c, true).ok_or("no state")?;
    let (slot, entry) = equipment_slot_of(s, cat, iid)?;
    let before = equipped(s).get(&slot).copied();
    wear(s, slot, iid);
    let mut note = Map::new();
    note.insert("equip_slot".into(), json!(slot));
    note.insert("index".into(), json!(entry.index));
    note.insert("instance_id".into(), json!(hex_iid(iid)));
    if let Some(b) = before.filter(|b| *b != 0 && *b != iid) {
        note.insert("replaced".into(), json!(hex_iid(b)));
    }
    if let Some(p) = patterns(s).get(&slot) {
        note.insert("pattern".into(), json!(p));
    }
    let mut ch = Changes {
        equipped: true,
        ..Changes::default()
    };
    if slot == 0 && subclass(entry.index).is_some() {
        // G4: a switched subclass brings its own abilities
        note.insert(
            "subclass".into(),
            crate::nodes::switch_subclass_abilities(c, cat, iid, opts).unwrap_or(Json::Null),
        );
    }
    let (delta, maxed) = crate::nodes::max_worn_gear(c, cat, opts);
    if !maxed.is_empty() {
        ch.merge(delta);
        note.insert("maxed".into(), json!(maxed));
    }
    Ok((ch, note))
}

/// items.unequip_item (WorldServer 404).
pub fn unequip_item(
    c: &mut Map<String, Json>,
    iid: u64,
) -> Result<(Changes, Map<String, Json>), String> {
    let s = state_mut(c, true).ok_or("no state")?;
    let worn: Vec<i64> = equipped(s)
        .into_iter()
        .filter(|(_, w)| *w == iid)
        .map(|(sl, _)| sl)
        .collect();
    if worn.is_empty() {
        return Err(format!("no equipment slot holds instance id {iid:#x}"));
    }
    // (the Python iterates the dict in insertion order; slots are removed whatever the order)
    let order: Vec<i64> = s
        .get("equipped")
        .and_then(Json::as_object)
        .map(|m| {
            m.iter()
                .filter(|(_, v)| as_u64(v) == Some(iid))
                .filter_map(|(k, _)| k.parse().ok())
                .collect()
        })
        .unwrap_or(worn);
    for slot in &order {
        sub_map(s, "equipped").remove(&slot.to_string());
        sub_map(s, "patterns").remove(&slot.to_string());
        sub_map(s, "weapon_stats").remove(&slot.to_string());
        if !s.get("unequipped").is_some_and(Json::is_array) {
            s.insert("unequipped".into(), json!([]));
        }
        if let Some(Json::Array(a)) = s.get_mut("unequipped") {
            if !a.iter().any(|v| int_of(v) == Some(*slot)) {
                a.push(json!(slot));
            }
        }
    }
    let mut note = Map::new();
    note.insert("equip_slot".into(), json!(order[0]));
    note.insert("instance_id".into(), json!(hex_iid(iid)));
    Ok((
        Changes {
            equipped: true,
            ..Changes::default()
        },
        note,
    ))
}

/// items.note_player_slot: the player chose this equipment slot himself (a merged loadout leaves it).
pub fn note_player_slot(c: &mut Map<String, Json>, slot: i64) {
    if let Some(s) = state_mut(c, true) {
        let mut v: Vec<i64> = s
            .get("player_slots")
            .and_then(Json::as_array)
            .map(|a| a.iter().filter_map(int_of).collect())
            .unwrap_or_default();
        if !v.contains(&slot) {
            v.push(slot);
        }
        v.sort();
        s.insert("player_slots".into(), json!(v));
    }
}

// ---- pending loot: drops shown in the world (game/ITEMS.md section 12) ----------------------------------------

pub const CHARACTER_LOOT: u32 = 0x29E0;
pub const LOOT_ENTRY_SIZE: u32 = 0x38;
pub const LOOT_ENTRIES: i64 = 64;

/// One pending drop (items.pending_loot's dicts).
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub entry: i64,
    pub index: i64,
    pub quantity: i64,
    pub key: i64,
    pub nonce_serial: i64,
    pub nonce_id: i64,
    pub third: i64,
    pub pattern: Option<i64>,
    pub raw: Map<String, Json>,
}

/// items.pending_loot: sorted by entry.
pub fn pending_loot(c: &Map<String, Json>) -> Vec<Pending> {
    let mut out: Vec<Pending> = state(c)
        .and_then(|s| s.get("pending_loot"))
        .and_then(Json::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| {
                    let o = v.as_object()?;
                    Some(Pending {
                        entry: k.parse().ok()?,
                        index: o.get("index").and_then(int_of)?,
                        quantity: o.get("quantity").and_then(int_of).unwrap_or(1),
                        key: o.get("key").and_then(int_of).unwrap_or(3),
                        nonce_serial: o.get("nonce_serial").and_then(int_of).unwrap_or(0),
                        nonce_id: o.get("nonce_id").and_then(int_of).unwrap_or(0),
                        third: o.get("third").and_then(int_of).unwrap_or(0),
                        pattern: o.get("pattern").and_then(int_of),
                        raw: o.clone(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|p| p.entry);
    out
}

/// items.find_pending_loot: the drop whose nonce is (serial, id).
pub fn find_pending_loot(c: &Map<String, Json>, serial: i64, ident: i64) -> Option<Pending> {
    pending_loot(c).into_iter().find(|e| {
        (e.nonce_serial as u64 & 0xFFFF_FFFF) == (serial as u64 & 0xFFFF_FFFF)
            && e.nonce_id as u64 == ident as u64
    })
}

/// items.clear_pending_loot.
pub fn clear_pending_loot(c: &mut Map<String, Json>, entry: i64) {
    if let Some(Json::Object(p)) = state_mut(c, true).and_then(|s| s.get_mut("pending_loot")) {
        p.remove(&entry.to_string());
    }
}

/// items.mark_pending_loot: one key set on a pending drop (DROP1: the fall-back's `fallback_failed`).
pub fn mark_pending_loot(c: &mut Map<String, Json>, entry: i64, key: &str, value: Json) {
    if let Some(Json::Object(p)) = state_mut(c, true).and_then(|s| s.get_mut("pending_loot")) {
        if let Some(Json::Object(e)) = p.get_mut(&entry.to_string()) {
            e.insert(key.into(), value);
        }
    }
}

/// char_gen.loot_value for one cleared entry: {head 0, entry: index -1}.
pub fn loot_cleared(entry: i64) -> Value {
    let cleared = Value::st([
        (0, Value::int(-1)),
        (4, Value::int(0)),
        (8, Value::int(-1)),
        (
            0x10,
            Value::st([
                (0, Value::st([(0, Value::int(0)), (8, Value::int(0))])),
                (0x10, Value::int(0)),
            ]),
        ),
    ]);
    Value::st([
        (0, Value::int(0)),
        (8, Value::st([((entry as u32) * LOOT_ENTRY_SIZE, cleared)])),
    ])
}

/// worldserver `_drop_to_inventory`: the drop's item into the inventory, its entry cleared.
pub fn drop_to_inventory(
    c: &mut Map<String, Json>,
    _account_id: u64,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    entry: &Pending,
    opts: &ItemOptions,
    stage: Option<String>,
) -> Result<(Changes, Map<String, Json>), String> {
    let pattern = entry
        .pattern
        .or_else(|| cat.item_get(entry.index, "pattern").and_then(int_of));
    let ps = cat
        .item_get(entry.index, "pattern_source")
        .and_then(Json::as_str)
        .map(str::to_string);
    let args = crate::gear::AddItem {
        bucket: cat.item_get(entry.index, "bucket").and_then(int_of),
        equip_slot: cat.item_get(entry.index, "equip_slot").and_then(int_of),
        pattern,
        pattern_source: ps,
        stage,
        ..Default::default()
    };
    let r = crate::gear::add_item_with(c, inv, cat, entry.index, &args, opts)?;
    clear_pending_loot(c, entry.entry);
    Ok(r)
}

/// items.add_xp: experience to the level progression (or the one named), its mirrors, the stored level and fraction.
/// -> (Changes, note)
pub fn add_xp(
    c: &mut Map<String, Json>,
    cat: &Catalog,
    amount: i64,
    progression: Option<i64>,
    opts: &ItemOptions,
) -> (Changes, Map<String, Json>) {
    let mut ch = Changes::default();
    let mut note = Map::new();
    let Some(s) = state_mut(c, true) else {
        return (ch, note);
    };
    let prog = progression.unwrap_or(cat.xp_progression);
    let rows = s
        .get_mut("progressions")
        .and_then(Json::as_array_mut)
        .map(std::mem::take)
        .unwrap_or_default();
    let mut rows = rows;
    let pos = rows
        .iter()
        .position(|r| r.get(0).and_then(int_of) == Some(prog));
    let existed = pos.is_some();
    let i = match pos {
        Some(i) => i,
        None => {
            rows.push(json!([prog, 0]));
            rows.len() - 1
        }
    };
    let value = (rows[i].get(1).and_then(int_of).unwrap_or(0) + amount).max(0);
    rows[i] = {
        let mut r = rows[i].as_array().cloned().unwrap_or_default();
        if r.len() < 2 {
            r.resize(2, json!(0));
        }
        r[1] = json!(value);
        Json::Array(r)
    };
    let mut mirrored = Map::new();
    if prog == cat.xp_progression {
        for &m in &opts.xp_mirror {
            if m == prog {
                continue;
            }
            match rows
                .iter()
                .position(|r| r.get(0).and_then(int_of) == Some(m))
            {
                Some(j) => {
                    if let Some(a) = rows[j].as_array_mut() {
                        if a.len() < 2 {
                            a.resize(2, json!(0));
                        }
                        a[1] = json!(value);
                    }
                    mirrored.insert(
                        m.to_string(),
                        json!({"value": value, "entry_existed": true}),
                    );
                }
                None => {
                    rows.push(json!([m, value]));
                    mirrored.insert(
                        m.to_string(),
                        json!({"value": value, "entry_existed": false}),
                    );
                }
            }
        }
    }
    s.insert("progressions".into(), Json::Array(rows));
    ch.progressions = true;
    note.insert("progression".into(), json!(prog));
    note.insert("amount".into(), json!(amount));
    note.insert("value".into(), json!(value));
    note.insert("entry_existed".into(), json!(existed));
    if !mirrored.is_empty() {
        note.insert("mirrors".into(), Json::Object(mirrored));
    }
    if prog == cat.xp_progression {
        let before = s.get("level").and_then(int_of);
        let level = cat.level(value);
        s.insert("level".into(), json!(level));
        s.insert("level_fraction".into(), json!(cat.level_fraction(value)));
        note.insert("level".into(), json!(level));
        note.insert("level_before".into(), json!(before));
        note.insert(
            "level_up".into(),
            if before.is_some_and(|b| level > b) {
                json!(true)
            } else {
                Json::Null
            },
        );
        ch.level = before != Some(level);
        if ch.level && opts.item_level.as_ref().and_then(Json::as_str) == Some("character") {
            for (slot, iid) in equipped(s) {
                if ARMOUR_SLOTS.contains(&slot) {
                    ch.items.push((iid, false));
                }
            }
        }
    } else if prog == cat.level_progression && cat.level_step != 0 {
        note.insert("level_estimate".into(), json!(value / cat.level_step));
    }
    (ch, note)
}

/// items.add_gear_xp (G3 / G5): XP to every worn weapon (and armour) with the item XP block, capped at its grid's top.
pub fn add_gear_xp(
    c: &mut Map<String, Json>,
    cat: &Catalog,
    amount: i64,
    opts: &ItemOptions,
) -> (Changes, Vec<Json>) {
    let mut ch = Changes::default();
    let mut notes = Vec::new();
    if amount <= 0 || !crate::gear::progress_on(opts) {
        return (ch, notes);
    }
    let Some(s) = state_mut(c, false) else {
        return (ch, notes);
    };
    let idx: BTreeMap<u64, i64> = slots(s)
        .values()
        .filter(|e| e.iid != 0)
        .map(|e| (e.iid, e.index))
        .collect();
    let worn = equipped(s);
    for slot in WEAPON_SLOTS.iter().chain(ARMOUR_SLOTS.iter()) {
        let Some(&iid) = worn.get(slot).filter(|i| **i != 0) else {
            continue;
        };
        let index = idx.get(&iid).copied().unwrap_or(-1);
        let Some((xp, prog, level, row)) = crate::gear::progress_of(cat, s, iid, index, opts)
        else {
            continue;
        };
        let mut new = xp + amount;
        if let Some(cap) = crate::gear::weapon_xp_cap(cat, row) {
            new = new.min(cap);
        }
        if new == xp {
            continue;
        }
        if !s.get("item_info").is_some_and(Json::is_object) {
            s.insert("item_info".into(), json!({}));
        }
        if let Some(m) = s.get_mut("item_info").and_then(Json::as_object_mut) {
            let e = m.entry(iid.to_string()).or_insert_with(|| json!({}));
            if let Some(o) = e.as_object_mut() {
                o.insert("xp".into(), json!(new));
            }
        }
        ch.items.push((iid, false));
        let after = crate::gear::progression_def(cat, prog)
            .map_or(level, |(st, rep)| crate::gear::level_for_xp(&st, rep, new));
        notes.push(
            json!({"index": index, "slot": slot, "xp": new, "level": after,
                          "levelled_up": if after > level { json!(true) } else { Json::Null }}),
        );
    }
    (ch, notes)
}

/// items.add_pending_loot: a drop for the kill with this nonce in a free entry (0..63; the oldest reused when full).
#[allow(clippy::too_many_arguments)]
pub fn add_pending_loot(
    c: &mut Map<String, Json>,
    index: i64,
    nonce: &Json,
    table: &str,
    pattern: Option<i64>,
    name: Option<&Json>,
    now: f64,
) -> Option<Pending> {
    let s = state_mut(c, true)?;
    if !s.get("pending_loot").is_some_and(Json::is_object) {
        s.insert("pending_loot".into(), json!({}));
    }
    let p = s.get_mut("pending_loot")?.as_object_mut()?;
    let used: Vec<i64> = p.keys().filter_map(|k| k.parse().ok()).collect();
    let free = (0..LOOT_ENTRIES).find(|i| !used.contains(i)).or_else(|| {
        p.iter()
            .min_by(|a, b| {
                let t = |v: &Json| v.get("t").and_then(Json::as_f64).unwrap_or(0.0);
                t(a.1)
                    .partial_cmp(&t(b.1))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .and_then(|(k, _)| k.parse().ok())
    })?;
    let entry = json!({"index": index, "quantity": 1, "key": 3, "nonce_serial": nonce.get("serial").and_then(int_of).unwrap_or(0),
                       "nonce_id": nonce.get("id").and_then(int_of).unwrap_or(0), "third": 0, "t": now, "table": table,
                       "pattern": pattern, "name": name.cloned().unwrap_or(Json::Null)});
    p.insert(free.to_string(), entry.clone());
    Some(Pending {
        entry: free,
        index,
        quantity: 1,
        key: 3,
        nonce_serial: entry["nonce_serial"].as_i64().unwrap_or(0),
        nonce_id: entry["nonce_id"].as_i64().unwrap_or(0),
        third: 0,
        pattern,
        raw: entry.as_object().cloned().unwrap_or_default(),
    })
}

/// char_gen.loot_entry for a pending drop (loot_value's entries).
pub fn loot_entries_value(entries: &[(i64, Option<&Pending>)]) -> Value {
    let mut arr = BTreeMap::new();
    for (i, e) in entries {
        let v = match e {
            Some(e) => Value::st([
                (0, Value::int(e.index)),
                (4, Value::int(e.quantity)),
                (8, Value::int(e.key)),
                (
                    0x10,
                    Value::st([
                        (
                            0,
                            Value::st([
                                (
                                    0,
                                    Value::int(if e.nonce_serial >= 0 {
                                        e.nonce_serial & 0xFFFF_FFFF
                                    } else {
                                        e.nonce_serial
                                    }),
                                ),
                                (8, Value::int(e.nonce_id)),
                            ]),
                        ),
                        (0x10, Value::int(e.third)),
                    ]),
                ),
            ]),
            None => match loot_cleared(*i) {
                Value::Struct(m) => match m.get(&8) {
                    Some(Value::Struct(a)) => {
                        a.values().next().cloned().unwrap_or_else(Value::empty)
                    }
                    _ => Value::empty(),
                },
                _ => Value::empty(),
            },
        };
        arr.insert((*i as u32) * LOOT_ENTRY_SIZE, v);
    }
    Value::st([(0, Value::int(0)), (8, Value::Struct(arr))])
}
