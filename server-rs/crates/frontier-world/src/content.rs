//! The item content the Python catalog is made of (items.catalog_for): the built-in tables, game/arsenal.json
//! (learn_arsenal / arsenal_known), server/customization.json (emblems, shaders), the ammo syntheses and materials, the
//! perk index (ws_perk_index_file), server/talent_grids.json (ws_talent_grids_file: grid rows, row hashes, G3 extras),
//! game/weapon_grids.json (ws_weapon_grids_file) and research's item table (research_item). Loaded once per settings into
//! an immutable [`Catalog`]; nothing reads a file afterwards.
//! Not ported: ws_item_catalog_file (a tools/item_table.py dump; prod does not set it), the bounty catalog (bounties.prepare).

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Map, Value as Json};

use crate::catalog::Catalog;
use crate::config::{int_of, WsConfig};
use crate::items::SUBCLASSES;
use crate::rules::resolve_path;

const TAG: &str = "built-in table: read from the item's tag in run H27 (F339)";
const GUESS: &str =
    "built-in table: INFERRED (the plain sniper pattern of the client's pattern table; the item's tag was not read)";
const DISC: &str =
    "built-in table: the definition's equip block in the 360 disc's item table (item_table_x360.tsv)";
const MISSION_SOURCE: &str =
    "INFERRED (F726): bucket 15 = the manifest's BUCKET_MISSION by size; not read live";

/// items.ENGRAM_KINDS: kind -> (first index, bucket).
pub const ENGRAM_KINDS: [(&str, i64, i64); 8] = [
    ("gauntlets", 1731, 8),
    ("chest", 1736, 9),
    ("class", 1741, 11),
    ("helmet", 1746, 7),
    ("legs", 1751, 10),
    ("heavy", 1756, 4),
    ("primary", 1761, 2),
    ("special", 1766, 3),
];
pub const ENGRAM_TIERS: [(&str, i64); 5] = [
    ("common", 0),
    ("uncommon", 1),
    ("exotic", 2),
    ("rare", 3),
    ("legendary", 4),
];
pub const ENGRAM_SECOND_SET: i64 = 1946 - 1731;
pub const AMMO_ITEMS: [(i64, &str, &str); 3] = [
    (782, "primary", "Ammo Synthesis"),
    (784, "special", "Special Ammo Synthesis"),
    (780, "heavy", "Heavy Ammo Synthesis"),
];
pub const MATERIALS: [(i64, &str); 12] = [
    (1652, "Weapon Parts"),
    (1653, "Ascendant Shard"),
    (1654, "Ascendant Energy"),
    (1649, "Plasteel Plating"),
    (1650, "Sapphire Wire"),
    (1651, "Hadronic Essence"),
    (903, "Strange Coin"),
    (917, "Mote of Light"),
    (1639, "Spirit Bloom"),
    (1640, "Relic Iron"),
    (1641, "Helium Filaments"),
    (1642, "Spinmetal"),
];

fn engram_name(tier: &str) -> &'static str {
    match tier {
        "common" => "Encoded",
        "uncommon" => "Encrypted",
        "exotic" => "Exotic",
        "rare" => "Decoherent",
        _ => "Legendary (INFERRED: the second 'Decoherent')",
    }
}

/// items.BUILTIN_ITEMS.
pub fn builtin_items() -> BTreeMap<i64, Json> {
    let mut m = BTreeMap::new();
    for base in [0, 188, 376] {
        for (off, bucket, slot) in [(5, 8, 2), (7, 9, 3), (9, 11, 5), (11, 7, 1), (13, 10, 4)] {
            for second in [0, 1] {
                m.insert(
                    base + off + second,
                    json!({"bucket": bucket, "equip_slot": slot, "instanced": true}),
                );
            }
        }
    }
    m.insert(3159, json!({"bucket": 2, "equip_slot": 6, "instanced": true, "pattern": 22, "pattern_source": TAG, "name": "Khvostov 7G-02 (auto rifle)"}));
    m.insert(3166, json!({"bucket": 3, "equip_slot": 7, "instanced": true, "pattern": 15, "pattern_source": TAG, "name": "Preacher Mk. 20 (shotgun)"}));
    m.insert(3167, json!({"bucket": 3, "equip_slot": 7, "instanced": true, "pattern": 18, "pattern_source": GUESS, "name": "Calcutta-LR2 (sniper rifle)"}));
    m.insert(
        899,
        json!({"bucket": 28, "instanced": false, "name": "Glimmer"}),
    );
    m.insert(900, json!({"bucket": 29, "instanced": false, "name": "Vanguard Marks", "currency": true,
                         "bucket_source": "the 360 item table (FR5-15): bucket 29, private; not read live"}));
    m.insert(901, json!({"bucket": 30, "instanced": false, "name": "Crucible Marks", "currency": true,
                         "bucket_source": "the 360 item table (FR5-15): bucket 30, private; not read live"}));
    for (index, pattern, name) in [
        (893, 4, "Frontier Shell"),
        (894, 1, "Intrusion Shell"),
        (895, 2, "Consensus Shell"),
        (896, 3, "Foundry Shell"),
        (897, 2, "Vanguard Shell"),
        (898, 3, "Shipwright Shell"),
    ] {
        m.insert(index, json!({"bucket": 14, "equip_slot": 11, "instanced": true, "pattern": pattern, "pattern_source": DISC, "name": name}));
    }
    for sc in SUBCLASSES {
        m.insert(
            sc.index,
            json!({"bucket": 6, "equip_slot": 0, "instanced": true, "name": sc.name,
                                  "bucket_source": "equipment slot 0 -> bucket 6 (F496)"}),
        );
    }
    for (index, name, node) in [
        (1988, "Ancient Recording", 1455),
        (1990, "Speaker's Writ", 1463),
        (1991, "Graven Codex", 1464),
        (1994, "Arms Requisition", 1467),
        (1997, "Archival Files", 1470),
        (1998, "Strange Trinket", 1471),
        (2001, "Warmind Cell", 1457),
    ] {
        m.insert(
            index,
            json!({"bucket": 15, "instanced": false, "name": name, "max_stack": 1, "node": node,
                               "bucket_source": MISSION_SOURCE}),
        );
    }
    m.insert(
        1986,
        json!({"bucket": 15, "instanced": false, "name": "Faction Vote", "max_stack": 100,
                          "bucket_source": MISSION_SOURCE}),
    );
    for (kind, base, bucket) in ENGRAM_KINDS {
        for (tier, off) in ENGRAM_TIERS {
            for set in [0, ENGRAM_SECOND_SET] {
                let second = if set != 0 { ", second set" } else { "" };
                m.insert(
                    base + off + set,
                    json!({"bucket": bucket, "instanced": true, "engram": tier, "engram_kind": kind,
                           "name": format!("{} engram ({kind}{second})", engram_name(tier)),
                           "bucket_source": "INFERRED: the gear bucket of its kind"}),
                );
            }
        }
    }
    m
}

fn read_json(path: &Path) -> Option<Json> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// items._stat_pairs: [{"stat", "value"}] or {"<stat>": value} -> {stat: value}.
pub fn stat_pairs(stats: Option<&Json>) -> BTreeMap<i64, i64> {
    let mut out = BTreeMap::new();
    match stats {
        Some(Json::Object(m)) => {
            for (k, v) in m {
                if let (Ok(k), Some(v)) = (k.trim().parse::<i64>(), int_of(v)) {
                    out.insert(k, v);
                }
            }
        }
        Some(Json::Array(a)) => {
            for e in a {
                if let (Some(s), Some(v)) = (
                    e.get("stat").and_then(int_of),
                    e.get("value").and_then(int_of),
                ) {
                    out.insert(s, v);
                }
            }
        }
        _ => {}
    }
    out
}

/// items.arsenal_entries(doc, dlc=True, extra=True).
fn arsenal_entries(doc: &Json) -> Vec<Map<String, Json>> {
    let mut out = Vec::new();
    let mut take = |e: &Json, extra: &[(&str, Json)]| {
        if let Some(o) = e.as_object() {
            if o.get("index").is_some_and(Json::is_i64) && o.get("slot").is_some_and(Json::is_i64) {
                let mut m = o.clone();
                for (k, v) in extra {
                    m.insert((*k).into(), v.clone());
                }
                out.push(m);
            }
        }
    };
    if let Some(w) = doc.get("weapons").and_then(Json::as_object) {
        for (kind, rows) in w {
            for e in rows.as_array().cloned().unwrap_or_default() {
                take(&e, &[("group", json!("weapons")), ("kind", json!(kind))]);
            }
        }
    }
    for e in doc
        .get("dlc_suspect_weapons")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default()
    {
        take(
            &e,
            &[
                ("group", json!("dlc_suspect_weapons")),
                ("dlc_suspect", json!(true)),
            ],
        );
    }
    if let Some(a) = doc.get("armour").and_then(Json::as_object) {
        for (klass, parts) in a {
            for e in parts
                .get("exotic")
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default()
            {
                take(
                    &e,
                    &[
                        ("group", json!("armour")),
                        ("armour_class", json!(klass)),
                        ("set", json!("exotic")),
                    ],
                );
            }
            for set in parts
                .get("sets")
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default()
            {
                let name = set
                    .get("name")
                    .and_then(Json::as_str)
                    .unwrap_or("set")
                    .to_lowercase();
                let mut pieces: Vec<(i64, Json)> = set
                    .get("pieces")
                    .and_then(Json::as_object)
                    .map(|p| {
                        p.iter()
                            .filter_map(|(k, v)| Some((k.parse().ok()?, v.clone())))
                            .collect()
                    })
                    .unwrap_or_default();
                pieces.sort_by_key(|p| p.0);
                for (_, e) in pieces {
                    take(
                        &e,
                        &[
                            ("group", json!("armour")),
                            ("armour_class", json!(klass)),
                            ("set", json!(name)),
                        ],
                    );
                }
            }
            for e in parts
                .get("extra")
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default()
            {
                take(
                    &e,
                    &[
                        ("group", json!("armour")),
                        ("armour_class", json!(klass)),
                        ("set", json!("extra")),
                    ],
                );
            }
        }
    }
    for group in ["ships", "sparrows", "ghosts"] {
        for e in doc
            .get(group)
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default()
        {
            take(&e, &[("group", json!(group))]);
        }
    }
    out
}

fn ints(v: Option<&Json>) -> Vec<Json> {
    v.and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter(|x| x.is_i64() || x.is_u64())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// items.arsenal_known: index -> the arsenal's knowledge of the item in the catalog's form.
fn arsenal_known(doc: &Json, equip_bucket: &BTreeMap<i64, i64>) -> BTreeMap<i64, Json> {
    let mut known = BTreeMap::new();
    for e in arsenal_entries(doc) {
        let slot = e.get("slot").and_then(int_of).unwrap_or(-1);
        let mut info = Map::new();
        info.insert("equip_slot".into(), json!(slot));
        if let Some(b) = equip_bucket.get(&slot) {
            info.insert("bucket".into(), json!(b));
        }
        info.insert("instanced".into(), json!(true));
        for (k, src) in [
            ("name", "name"),
            ("tier", "tier"),
            ("type", "type"),
            ("item_class", "class"),
        ] {
            if let Some(v) = e.get(src).filter(|v| !v.is_null()) {
                info.insert(k.into(), v.clone());
            }
        }
        info.insert("arsenal".into(), json!(true));
        if let Some(h) = e
            .get("talent_grid_hash")
            .filter(|h| h.as_i64().is_some_and(|x| x != 0))
        {
            info.insert("talent_grid_hash".into(), h.clone());
        }
        if let Some(build) = e.get("exotic_build").and_then(Json::as_object) {
            let nodes = build
                .get("nodes")
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default();
            if !nodes.is_empty() {
                let with_hash: Vec<&Json> = nodes
                    .iter()
                    .filter(|n| n.get("node_hash").is_some_and(Json::is_i64))
                    .collect();
                let b = json!({
                    "grid_row": build.get("grid_row_100").cloned().unwrap_or(Json::Null),
                    "instance_nodes_100": build.get("instance_nodes_100").cloned().unwrap_or(Json::Null),
                    "nodes": nodes.iter().filter_map(|n| n.get("node").filter(|x| x.is_i64()).cloned()).collect::<Vec<_>>(),
                    "node_hashes": with_hash.iter().filter_map(|n| n.get("node_hash").cloned()).collect::<Vec<_>>(),
                    "node_perk_hashes": with_hash.iter().map(|n| Json::Array(ints(n.get("perk_hashes")))).collect::<Vec<_>>(),
                    "perk_hashes": nodes.iter().flat_map(|n| ints(n.get("perk_hashes"))).collect::<Vec<_>>(),
                    "perk_indices": nodes.iter().flat_map(|n| ints(n.get("perk_indices"))).collect::<Vec<_>>(),
                });
                info.insert("build".into(), b);
            }
        }
        let live = e
            .get("live_definition")
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default();
        let stats = stat_pairs(
            e.get("stats")
                .filter(|s| crate::config::truthy(s))
                .or_else(|| live.get("stats")),
        );
        if !stats.is_empty() {
            info.insert(
                "stats".into(),
                Json::Object(
                    stats
                        .iter()
                        .map(|(k, v)| (k.to_string(), json!(v)))
                        .collect(),
                ),
            );
        }
        if let Some(b) = live
            .get("bucket")
            .and_then(Json::as_i64)
            .filter(|b| *b >= 0)
        {
            info.insert("bucket".into(), json!(b));
        }
        if e.get("dlc_suspect").is_some_and(crate::config::truthy) {
            info.insert("dlc_suspect".into(), json!(true));
        }
        if let Some(p) = e.get("pattern").filter(|p| !p.is_null()).and_then(int_of) {
            let src = e
                .get("pattern_source")
                .and_then(Json::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("given");
            info.insert("pattern".into(), json!(p));
            info.insert(
                "pattern_source".into(),
                json!(format!("game/arsenal.json: {src}")),
            );
        }
        let own = live
            .get("equip")
            .and_then(|q| q.get("pattern_index"))
            .and_then(Json::as_i64);
        if let Some(own) = own.filter(|o| *o >= 0) {
            let cur = info.get("pattern").and_then(Json::as_i64);
            if cur.is_none() || cur == Some(own) {
                info.insert("pattern".into(), json!(own));
                info.insert(
                    "pattern_source".into(),
                    json!("game/arsenal.json: live (item definition, equip.pattern_index)"),
                );
            }
        }
        if let Some(i) = e.get("index").and_then(int_of) {
            known.insert(i, Json::Object(info));
        }
    }
    known
}

impl Catalog {
    /// items.catalog_for (without ws_item_catalog_file): the built-in tables + arsenal + customization + ammo + materials,
    /// the perk index, the talent and weapon grids, research's item table. -> (catalog, problems for ws_catalog_error)
    pub fn load(cfg: &WsConfig, root: &Path, base: Catalog) -> (Catalog, Vec<String>) {
        let mut cat = base;
        let mut problems = Vec::new();
        cat.items = builtin_items();
        if cfg.is_set("ws_item_catalog_file") {
            problems
                .push("ws_item_catalog_file is not ported: the built-in tables are used".into());
        }
        // arsenal
        let raw = match cfg.raw().get("ws_arsenal_file") {
            Some(Json::String(s)) if !s.is_empty() => Some(s.clone()),
            Some(Json::Null) | Some(Json::Bool(false)) => None,
            Some(Json::String(_)) => None,
            _ => Some("game/arsenal.json".into()),
        };
        if let Some(raw) = raw {
            let path = resolve_path(root, &raw);
            match read_json(&path).filter(Json::is_object) {
                Some(doc) => {
                    for (index, info) in arsenal_known(&doc, &cat.equip_bucket) {
                        match cat.items.get(&index).cloned() {
                            None => {
                                cat.items.insert(index, info);
                            }
                            Some(have) => {
                                let mut merged = info.as_object().cloned().unwrap_or_default();
                                let have_m = have.as_object().cloned().unwrap_or_default();
                                for (k, v) in &have_m {
                                    merged.insert(k.clone(), v.clone());
                                }
                                let live = info
                                    .get("pattern_source")
                                    .and_then(Json::as_str)
                                    .is_some_and(|s| s.starts_with("game/arsenal.json: live"));
                                let hs = have_m
                                    .get("pattern_source")
                                    .and_then(Json::as_str)
                                    .unwrap_or("");
                                let from_tag =
                                    hs == TAG || hs.contains("the item's tag (read from the game)");
                                if live && info.get("pattern").is_some() && !from_tag {
                                    merged.insert("pattern".into(), info["pattern"].clone());
                                    merged.insert(
                                        "pattern_source".into(),
                                        info["pattern_source"].clone(),
                                    );
                                }
                                cat.items.insert(index, Json::Object(merged));
                            }
                        }
                    }
                }
                None => {
                    if raw != "game/arsenal.json" || path.exists() {
                        problems.push(format!("ws_arsenal_file {}: not readable", path.display()));
                    }
                }
            }
        }
        // customization (emblems, shaders)
        let cpath = match cfg.str("ws_customization_file").filter(|s| !s.is_empty()) {
            Some(p) => resolve_path(root, p),
            None => root.join("server/customization.json"),
        };
        if let Some(doc) = read_json(&cpath) {
            for group in ["emblems", "shaders"] {
                for e in doc
                    .get(group)
                    .and_then(Json::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    let (Some(index), Some(slot)) = (
                        e.get("index").and_then(Json::as_i64),
                        e.get("slot").and_then(int_of),
                    ) else {
                        continue;
                    };
                    if cat.items.contains_key(&index) {
                        continue;
                    }
                    cat.items.insert(
                        index,
                        json!({"equip_slot": slot, "bucket": cat.equip_bucket.get(&slot), "instanced": true,
                               "name": e.get("name"), "tier": e.get("tier"), "type": e.get("type"), "customization": group}),
                    );
                }
            }
        }
        // ammo syntheses, materials
        let cb = match cfg.raw().get("ws_consumables_bucket") {
            None => Some(1),
            Some(v) => int_of(v),
        };
        for (index, kind, name) in AMMO_ITEMS {
            if let Some(m) = cat.items.get_mut(&index).and_then(Json::as_object_mut) {
                m.entry("consumable").or_insert(json!(true));
                m.entry("ammo").or_insert(json!(kind));
            } else if let Some(b) = cb.filter(|b| cat.buckets.contains_key(b)) {
                cat.items.insert(index, json!({"bucket": b, "instanced": false, "name": name, "consumable": true, "ammo": kind,
                                               "bucket_source": "INFERRED (ws_consumables_bucket; R124)"}));
            }
        }
        let mb = match cfg.raw().get("ws_materials_bucket") {
            None => Some(5),
            Some(v) => int_of(v),
        };
        for (index, name) in MATERIALS {
            if !cat.items.contains_key(&index) {
                if let Some(b) = mb.filter(|b| cat.buckets.contains_key(b)) {
                    cat.items.insert(index, json!({"bucket": b, "instanced": false, "name": name, "material": true,
                                                   "bucket_source": "INFERRED (ws_materials_bucket: the 15-slot bucket that is not CONSUMABLES)"}));
                }
            }
        }
        // perk index
        let praw = match cfg.raw().get("ws_perk_index_file") {
            Some(Json::String(s)) if !s.is_empty() => Some(s.clone()),
            None => Some("play/handover/arsenal_perks.json".into()),
            _ => None,
        };
        if let Some(p) = praw {
            if let Some(doc) = read_json(&resolve_path(root, &p)) {
                let found = doc
                    .get("perks")
                    .unwrap_or(&doc)
                    .get("found")
                    .and_then(Json::as_object)
                    .cloned()
                    .unwrap_or_default();
                for (h, v) in found {
                    let idx = v.get("index").and_then(int_of).or_else(|| int_of(&v));
                    if let (Ok(h), Some(idx)) = (h.parse::<i64>(), idx) {
                        cat.perk_index.insert(h, idx);
                    }
                }
            }
        }
        // talent grids
        let gpath = match cfg.str("ws_talent_grids_file").filter(|s| !s.is_empty()) {
            Some(p) => resolve_path(root, p),
            None => root.join("server/talent_grids.json"),
        };
        if let Some(doc) = read_json(&gpath) {
            let keyed = |k: &str| -> BTreeMap<i64, Json> {
                doc.get(k)
                    .and_then(Json::as_object)
                    .map(|m| {
                        m.iter()
                            .filter_map(|(k, v)| Some((k.parse().ok()?, v.clone())))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            cat.grids = keyed("rows");
            cat.grid_rows = keyed("row_hashes")
                .into_iter()
                .filter_map(|(h, r)| Some((h, int_of(&r)?)))
                .collect();
            cat.grid_info = keyed("grid_info");
            cat.grid_progressions = keyed("progressions");
            cat.weapon_builds = keyed("weapon_builds");
        }
        // weapon grids
        let wraw = match cfg.raw().get("ws_weapon_grids_file") {
            Some(Json::String(s)) if !s.is_empty() => Some(s.clone()),
            None => Some("game/weapon_grids.json".into()),
            _ => None,
        };
        if let Some(w) = wraw {
            if let Some(doc) = read_json(&resolve_path(root, &w)) {
                for (k, v) in doc
                    .get("items")
                    .and_then(Json::as_object)
                    .cloned()
                    .unwrap_or_default()
                {
                    if let (Ok(i), Some(r)) = (
                        k.parse::<i64>(),
                        v.get("grid_row_100").and_then(Json::as_i64),
                    ) {
                        cat.item_grid_rows.insert(i, r);
                    }
                }
                for (k, v) in doc
                    .get("grids")
                    .and_then(Json::as_object)
                    .cloned()
                    .unwrap_or_default()
                {
                    if let (Ok(r), true) = (k.parse::<i64>(), v.is_object()) {
                        cat.weapon_grids.insert(r, v);
                    }
                }
            }
        }
        // research's item table (talent grid hashes, names, tiers)
        if let Ok(text) =
            std::fs::read_to_string(root.join("research/refs/items/items_by_hash.tsv"))
        {
            let mut lines = text.lines();
            let head: Vec<&str> = lines.next().unwrap_or("").split('\t').collect();
            let col = |n: &str| head.iter().position(|h| *h == n);
            let (ci, nm, tg, tier, it) = (
                col("client_index"),
                col("name"),
                col("talent_grid_hash"),
                col("tier_name"),
                col("item_type"),
            );
            for line in lines {
                let f: Vec<&str> = line.split('\t').collect();
                let get = |c: Option<usize>| c.and_then(|c| f.get(c)).copied().unwrap_or("");
                let Ok(index) = get(ci).parse::<i64>() else {
                    continue;
                };
                let grid = get(tg).parse::<i64>().ok().filter(|g| *g != 0);
                cat.research.insert(
                    index,
                    json!({"name": Some(get(nm)).filter(|s| !s.is_empty()), "tier": Some(get(tier).to_lowercase()).filter(|s| !s.is_empty()),
                           "item_type": get(it).parse::<i64>().ok(), "talent_grid_hash": grid}),
                );
            }
        }
        (cat, problems)
    }
}
