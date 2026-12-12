//! FR2, the loot / decrypt / Light economy (XeniaDestiny/server/handlers/fr2_economy_x360.py): the item-layer part. The Python wraps
//! sre_server.items functions at install; here every wrapper is a function called at its place in the chain (crate::econ keeps the
//! prod wrapping order). Features (bap-gateway.xdr_fr2_overlay): ilvl, light, engram_room, rolls, level_send, weapon_level,
//! weapon_rolls, armour_rolls, raid_light, gear_bands (+ gear_sync), vendor_stage (the vendor restamp), dismantle (catalog row 902).
//! Not here (later steps of NOTES_X2): tiered_decrypt / vendor_stage purchases (901), kind_loot / bounty_xp (loot triggers), dismantle
//! amounts (402), gear_notices, vault_spend, weapon_variants, the weapon_rolls draw_rows path (off in every layer).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use frontier_codec::Value;
use serde_json::{json, Map, Value as Json};

use crate::catalog::Catalog;
use crate::config::int_of;
use crate::items::{self, ItemOptions, ARMOUR_SLOTS, WEAPON_PERK_COUNT, WEAPON_SLOTS};
use crate::nodes;

/// fr2_economy_x360.BASE_CAP: the item-level curve ends at 25.0; +0x18 adds the rest.
pub const BASE_CAP: i64 = 25;
pub const PURCHASE_STAGES: [&str; 3] = ["vendor", "speaker", "quest"];
pub const ROLL_TIERS: [&str; 3] = ["uncommon", "rare", "legendary"];
pub const ARMOUR_ROLL_SLOTS: [i64; 4] = [1, 2, 3, 4];
pub const AR_MARK: &str = "fr2_ar";
pub const LIGHT_MARK: &str = "fr2_light";
pub const ELEMENT_KEY: &str = "fr2_element";
/// fr2 VAULT_BUCKET: armour 22, weapons 24.
pub const VAULT_ARMOUR: i64 = 22;
pub const VAULT_WEAPON: i64 = 24;

/// {row: {node: (seed byte, steps)}} of a seed-node table.
pub type SeedNodes = BTreeMap<i64, SeedRow>;
/// {node: (seed byte, steps)} of one grid row.
pub type SeedRow = BTreeMap<i64, (i64, i64)>;

/// What FR2 loaded at install (STATE): the features, the merged config, the data files.
#[derive(Debug, Default)]
pub struct Fr2 {
    pub installed: BTreeSet<String>,
    pub cfg: Json,
    pub cfg_path: String,
    pub gear_bands: Json,
    /// {row: {node: (seed byte, steps)}}
    pub armour_seed_nodes: SeedNodes,
    pub weapon_seed_nodes: SeedNodes,
    pub default_stage: Option<String>,
    pub defrow: bool,
    pub quest_exotics: BTreeSet<i64>,
    /// the FR2 loot tables (xdr_fr2_tables: one file or a list, later files win per name)
    pub tables: Map<String, Json>,
    pub problems: Vec<String>,
}

fn read_json(p: &Path) -> Result<Json, String> {
    let b = std::fs::read(p).map_err(|e| format!("{}: OSError: {e}", p.display()))?;
    serde_json::from_slice(&b).map_err(|e| format!("{}: ValueError: {e}", p.display()))
}

/// fr2 _resolve: absolute and existing, else relative to XeniaDestiny/ (or the repo), else as given.
pub fn resolve(xd: &Path, path: &str) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() && p.exists() {
        return p.to_path_buf();
    }
    let repo = xd.parent().unwrap_or(xd);
    let tail = path.split_once("XeniaDestiny/").map_or(path, |(_, t)| t);
    for cand in [
        xd.join(path),
        repo.join(path),
        xd.join(tail),
        Path::new("/rpcs3").join(path.trim_start_matches('/')),
        Path::new("/rpcs3/XeniaDestiny").join(tail),
    ] {
        if cand.exists() {
            return cand;
        }
    }
    p.to_path_buf()
}

fn as_list(v: &Json) -> Vec<String> {
    match v {
        Json::String(s) if !s.is_empty() => vec![s.clone()],
        Json::Array(a) => a
            .iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// fr2 _deep_merge: dicts merge key by key, anything else replaces; keys starting with '_' are skipped.
pub fn deep_merge(dst: &mut Json, src: &Json) {
    let (Some(d), Some(s)) = (dst.as_object_mut(), src.as_object()) else {
        return;
    };
    for (k, v) in s {
        if k.starts_with('_') {
            continue;
        }
        match (d.get_mut(k), v) {
            (Some(dv @ Json::Object(_)), Json::Object(_)) => deep_merge(dv, v),
            _ => {
                d.insert(k.clone(), v.clone());
            }
        }
    }
}

fn seed_nodes(path: &Path) -> Result<SeedNodes, String> {
    let doc = read_json(path)?;
    let mut out = BTreeMap::new();
    for (row, nodes) in doc
        .get("rows")
        .and_then(Json::as_object)
        .cloned()
        .unwrap_or_default()
    {
        let Ok(row) = row.parse::<i64>() else {
            continue;
        };
        let mut m = BTreeMap::new();
        for (n, v) in nodes.as_object().cloned().unwrap_or_default() {
            if let (Ok(n), Some(seed), Some(steps)) = (
                n.parse::<i64>(),
                v.get("seed").and_then(int_of),
                v.get("steps").and_then(int_of),
            ) {
                m.insert(n, (seed, steps));
            }
        }
        out.insert(row, m);
    }
    Ok(out)
}

impl Fr2 {
    /// fr2 install(features, settings): the config, the tables' paths, the pools (catalog_for), the features with their
    /// implied ones (weapon_level / weapon_rolls / armour_rolls / gear_bands bring ilvl; gear_bands brings weapon_level and
    /// gear_sync; level_send or weapon_level bring gear_sync unless xdr_fr2_gear_sync is false).
    pub fn load(settings: &Map<String, Json>, xd: &Path, cat: &mut Catalog) -> Option<Fr2> {
        let names: Vec<String> = as_list(settings.get("xdr_fr2_overlay").unwrap_or(&Json::Null));
        const KNOWN: [&str; 19] = [
            "tiered_decrypt",
            "kind_loot",
            "ilvl",
            "light",
            "engram_room",
            "bounty_xp",
            "rolls",
            "vault_spend",
            "weapon_variants",
            "vendor_stage",
            "level_send",
            "dismantle",
            "weapon_level",
            "weapon_rolls",
            "engram_kinds",
            "armour_rolls",
            "gear_bands",
            "gear_notices",
            "raid_light",
        ];
        let names: Vec<String> = names
            .into_iter()
            .filter(|n| KNOWN.contains(&n.as_str()))
            .collect();
        if names.is_empty() {
            return None;
        }
        let mut f = Fr2::default();
        let path = resolve(
            xd,
            settings
                .get("xdr_fr2_config")
                .and_then(Json::as_str)
                .unwrap_or("design/economy/economy_fr2.json"),
        );
        f.cfg_path = path.display().to_string();
        f.cfg = match read_json(&path) {
            Ok(c) => c,
            Err(e) => {
                f.problems.push(format!("xdr_fr2_config {e}"));
                return Some(f); // (the Python install raises: nothing is installed)
            }
        };
        for extra in as_list(settings.get("xdr_fr2_config_extra").unwrap_or(&Json::Null)) {
            match read_json(&resolve(xd, &extra)) {
                Ok(doc) => deep_merge(&mut f.cfg, &doc),
                Err(e) => f.problems.push(format!("xdr_fr2_config_extra {e}")),
            }
        }
        f.default_stage = settings
            .get("xdr_fr2_default_stage")
            .and_then(Json::as_str)
            .map(str::to_string);
        if let Some(Json::Object(zb)) = settings.get("xdr_fr2_zone_bubbles") {
            for (scn, bubbles) in zb {
                if let Some(routes) = f.cfg.get_mut("routes").and_then(Json::as_object_mut) {
                    let z = routes.entry("zone_bubbles").or_insert_with(|| json!({}));
                    if let Some(z) = z.as_object_mut() {
                        z.insert(scn.clone(), bubbles.clone());
                    }
                }
            }
        }
        // _load_tables (xdr_fr2_tables)
        let mut table_files = as_list(settings.get("xdr_fr2_tables").unwrap_or(&Json::Null));
        if table_files.is_empty() {
            table_files.push(
                xd.join("design/economy/loot_tables_fr2.json")
                    .display()
                    .to_string(),
            );
        }
        for t in &table_files {
            match read_json(&resolve(xd, t)) {
                Ok(doc) => {
                    for (name, table) in doc
                        .get("tables")
                        .and_then(Json::as_object)
                        .cloned()
                        .unwrap_or_default()
                    {
                        if !name.starts_with('_') {
                            f.tables.insert(name, table);
                        }
                    }
                }
                Err(e) => f.problems.push(format!("xdr_fr2_tables {e}")),
            }
        }
        // pools (catalog_for)
        let pools_path = resolve(
            xd,
            f.cfg
                .get("pools")
                .and_then(Json::as_str)
                .unwrap_or("design/economy/pools_by_tier.json"),
        );
        let pools = read_json(&pools_path).unwrap_or_else(|e| {
            f.problems.push(format!("pools {e}"));
            json!({})
        });
        for name in &names {
            let n = name.as_str();
            let mut add = |x: &str| {
                f.installed.insert(x.to_string());
            };
            match n {
                "weapon_level" | "weapon_rolls" | "armour_rolls" => {
                    add("ilvl");
                    add(n);
                }
                "gear_bands" => {
                    add("ilvl");
                    add("weapon_level");
                    add("gear_sync");
                    add(n);
                }
                _ => add(n),
            }
        }
        if settings.get("xdr_fr2_gear_sync") != Some(&Json::Bool(false))
            && (f.installed.contains("level_send") || f.installed.contains("weapon_level"))
        {
            f.installed.insert("gear_sync".into());
        }
        f.defrow = settings
            .get("ws_weapon_grids_file")
            .is_some_and(crate::config::truthy);
        // the gear bands (xdr_fr2_gear_bands: files deep-merged over the defaults)
        let mut bands = json!({"offset_tenths": {"common": -20, "basic": -20, "uncommon": -10, "rare": 0, "legendary": 10, "exotic": 15},
                               "world_cap": 20, "min_tenths": 10, "world_stages": ["cosmo", "level"]});
        let band_files = {
            let l = as_list(settings.get("xdr_fr2_gear_bands").unwrap_or(&Json::Null));
            if l.is_empty() {
                vec![xd
                    .join("design/economy/gear_bands.json")
                    .display()
                    .to_string()]
            } else {
                l
            }
        };
        for p in band_files {
            match read_json(&resolve(xd, &p)) {
                Ok(doc) => deep_merge(&mut bands, &doc),
                Err(e) => f.problems.push(format!("gear bands {e}")),
            }
        }
        f.gear_bands = bands;
        let ar = f
            .cfg
            .get("armour_rolls")
            .and_then(|a| a.get("seed_nodes"))
            .and_then(Json::as_str)
            .unwrap_or("design/economy/armour_seed_nodes.json")
            .to_string();
        match seed_nodes(&resolve(xd, &ar)) {
            Ok(m) => f.armour_seed_nodes = m,
            Err(e) => f.problems.push(format!("armour seed nodes {e}")),
        }
        let wr = f
            .cfg
            .get("weapon_rolls")
            .and_then(|a| a.get("seed_nodes"))
            .and_then(Json::as_str)
            .unwrap_or("design/economy/weapon_seed_nodes.json")
            .to_string();
        match seed_nodes(&resolve(xd, &wr)) {
            Ok(m) => f.weapon_seed_nodes = m,
            Err(e) => f.problems.push(format!("weapon seed nodes {e}")),
        }
        // _install_catalog: the pools' items, their tiers and names, Motes of Light (dismantle), the grid rows file
        if let Some(info) = pools.get("info").and_then(Json::as_object) {
            for (k, i) in info {
                let Ok(index) = k.parse::<i64>() else {
                    continue;
                };
                match cat.items.get_mut(&index) {
                    None => {
                        let mut m = json!({"equip_slot": i.get("equip_slot"), "bucket": i.get("bucket"), "instanced": true,
                                           "tier": i.get("tier"), "type": i.get("type"), "item_class": i.get("item_class"), "fr2": true});
                        if let Some(p) = i.get("pattern").filter(|p| !p.is_null()) {
                            m["pattern"] = p.clone();
                            m["pattern_source"] = json!("FR2 pools: the definition's equip block");
                        }
                        cat.items.insert(index, m);
                    }
                    Some(have) => {
                        let no_tier = !have.get("tier").is_some_and(crate::config::truthy);
                        if no_tier && i.get("tier").is_some_and(crate::config::truthy) {
                            if let Some(o) = have.as_object_mut() {
                                o.insert("tier".into(), i["tier"].clone());
                            }
                        }
                    }
                }
            }
        }
        let mut names_of: BTreeMap<i64, Json> = BTreeMap::new();
        let mut rows_of = |rows: &Json| {
            for r in rows.as_array().cloned().unwrap_or_default() {
                if let (Some(i), Some(n)) = (r.get(0).and_then(int_of), r.get(1)) {
                    names_of.insert(i, n.clone());
                }
            }
        };
        for tiers in pools
            .get("weapons")
            .and_then(Json::as_object)
            .map(|m| m.values().cloned().collect::<Vec<_>>())
            .unwrap_or_default()
        {
            for rows in tiers
                .as_object()
                .map(|m| m.values().cloned().collect::<Vec<_>>())
                .unwrap_or_default()
            {
                rows_of(&rows);
            }
        }
        for parts in pools
            .get("armour")
            .and_then(Json::as_object)
            .map(|m| m.values().cloned().collect::<Vec<_>>())
            .unwrap_or_default()
        {
            for tiers in parts
                .as_object()
                .map(|m| m.values().cloned().collect::<Vec<_>>())
                .unwrap_or_default()
            {
                for rows in tiers
                    .as_object()
                    .map(|m| m.values().cloned().collect::<Vec<_>>())
                    .unwrap_or_default()
                {
                    rows_of(&rows);
                }
            }
        }
        for (index, name) in names_of {
            if let Some(o) = cat.items.get_mut(&index).and_then(Json::as_object_mut) {
                o.entry("name").or_insert(name);
            }
        }
        if f.installed.contains("dismantle") && !cat.items.contains_key(&902) {
            cat.items.insert(902, json!({"bucket": 5, "instanced": false, "name": "Mote of Light", "fr2": true,
                "bucket_source": "content/data/item_table_x360.tsv row 902 (360 item table): bucket 5, a stack (EC7b)"}));
        }
        // ARX-1 _fill_grid_rows: an item without a grid row gets the file's
        let rows_file: Option<String> = match settings.get("xdr_fr2_grid_rows") {
            None => Some(
                xd.join("design/economy/grid_rows_research.json")
                    .display()
                    .to_string(),
            ),
            Some(v) if crate::config::truthy(v) => v.as_str().map(str::to_string),
            Some(_) => None,
        };
        if let Some(p) = rows_file {
            match read_json(&resolve(xd, &p)) {
                Ok(doc) => {
                    for (k, v) in doc
                        .get("rows")
                        .and_then(Json::as_object)
                        .cloned()
                        .unwrap_or_default()
                    {
                        if let (Ok(index), Some(row)) = (k.parse::<i64>(), int_of(&v)) {
                            if crate::gear::item_grid_row(cat, index).is_none() {
                                cat.item_grid_rows.insert(index, row);
                            }
                        }
                    }
                }
                Err(e) => f.problems.push(format!("fr2_grid_rows {e}")),
            }
        }
        if let Some(book) = f
            .cfg
            .get("vendor_stage")
            .and_then(|v| v.get("quest_book"))
            .and_then(Json::as_str)
        {
            if let Ok(doc) = read_json(&resolve(xd, book)) {
                f.quest_exotics = quest_exotics(&doc);
            }
        }
        Some(f)
    }

    pub fn on(&self, feature: &str) -> bool {
        self.installed.contains(feature)
    }

    fn full_from(&self) -> i64 {
        self.cfg
            .get("level_send")
            .and_then(|l| l.get("full_from"))
            .and_then(int_of)
            .unwrap_or(20)
    }
}

/// fr2 stage_of: the stage of a kill (routes.default_stage, scenario_stage, zone_bubbles).
pub fn stage_of(f: &Fr2, scenario: &str, bubble: Option<i64>) -> String {
    let routes = f.cfg.get("routes").cloned().unwrap_or(Json::Null);
    let mut stage = routes
        .get("default_stage")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("cosmo")
        .to_string();
    for (key, st) in routes
        .get("scenario_stage")
        .and_then(Json::as_object)
        .cloned()
        .unwrap_or_default()
    {
        if scenario.contains(key.as_str()) {
            if let Some(st) = st.as_str() {
                stage = st.to_string();
            }
        }
    }
    let mut zone: Option<Vec<i64>> = None;
    for (key, bubbles) in routes
        .get("zone_bubbles")
        .and_then(Json::as_object)
        .cloned()
        .unwrap_or_default()
    {
        if scenario.contains(key.as_str()) {
            zone = Some(nodes::int_list(Some(&bubbles)));
        }
    }
    if let (Some(z), Some(b)) = (zone, bubble) {
        if !z.is_empty() && z.contains(&b) {
            stage = "zone".into();
        }
    }
    stage
}

/// fr2 rank_of: a unit template label -> fodder | standard | major | ultra (routes.unit_rank).
pub fn rank_of(f: &Fr2, label: Option<&str>) -> String {
    const RANKS: [&str; 4] = ["fodder", "standard", "major", "ultra"];
    let routes = f.cfg.get("routes").cloned().unwrap_or(Json::Null);
    let Some(label) = label.filter(|l| !l.is_empty()) else {
        return routes
            .get("unknown_rank")
            .and_then(Json::as_str)
            .unwrap_or("standard")
            .to_string();
    };
    let mut rest = label.split_once('_').map_or(label, |(_, r)| r).to_string();
    let mut suffix = "";
    for s in ["_major", "_minor", "_ultra", "_elite"] {
        if rest.ends_with(s) {
            suffix = s;
            rest.truncate(rest.len() - s.len());
            break;
        }
    }
    let base = routes
        .get("unit_rank")
        .and_then(|t| t.get(&rest))
        .and_then(Json::as_str)
        .unwrap_or("standard");
    let mut idx = RANKS.iter().position(|r| *r == base).unwrap_or(1) as i64;
    match suffix {
        "_minor" => idx = (idx - 1).max(0),
        "_major" | "_elite" => idx = (idx + 1).min(3),
        "_ultra" => idx = 3,
        _ => {}
    }
    RANKS[idx as usize].to_string()
}

/// kind_loot's table of a kill: routes.kill_table ("fr2:{stage}:{rank}") for the scenario, the bubble and the victim's label.
pub fn kill_table(f: &Fr2, scenario: &str, bubble: Option<i64>, label: Option<&str>) -> String {
    let pattern = f
        .cfg
        .get("routes")
        .and_then(|r| r.get("kill_table"))
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("fr2:{stage}:{rank}");
    pattern
        .replace("{stage}", &stage_of(f, scenario, bubble))
        .replace("{rank}", &rank_of(f, label))
}

/// fr2 _quest_exotics: the exotic indices of the quest book (tower/quests.json).
fn quest_exotics(doc: &Json) -> BTreeSet<i64> {
    let mut out = BTreeSet::new();
    let quests = doc.get("quests").cloned().unwrap_or(Json::Null);
    let list: Vec<Json> = match quests {
        Json::Object(m) => m.into_values().collect(),
        Json::Array(a) => a,
        _ => Vec::new(),
    };
    for q in list {
        for key in ["exotic", "reward", "item"] {
            if let Some(i) = q.get(key).and_then(int_of) {
                out.insert(i);
            }
        }
    }
    out
}

fn tier_lc(cat: &Catalog, index: i64) -> String {
    cat.item_get(index, "tier")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_lowercase()
}

fn slot_of_cat(cat: &Catalog, index: i64) -> Option<i64> {
    cat.item_get(index, "equip_slot").and_then(int_of)
}

fn info(s: &Map<String, Json>, iid: u64) -> Option<&Map<String, Json>> {
    items::item_info(s, iid)
}

fn info_slot(i: Option<&Map<String, Json>>) -> Option<i64> {
    i.and_then(|i| i.get("equip_slot")).and_then(int_of)
}

/// The context of an item creation (fr2's CTX: the loot table's ilvl_stage, a vendor purchase's row and offer).
#[derive(Clone, Debug, Default)]
pub struct StampCtx {
    pub stage: Option<String>,
    pub purchase: Option<(i64, i64)>,
}

/// fr2 _purchase_stage.
fn purchase_stage(f: &Fr2, index: i64, tier: &str, ctx: &StampCtx) -> String {
    if tier == "exotic" && f.quest_exotics.contains(&index) {
        return "quest".into();
    }
    let speaker = f
        .cfg
        .get("vendor_stage")
        .and_then(|v| v.get("speaker_row"))
        .and_then(int_of)
        .unwrap_or(30);
    if ctx.purchase.is_some_and(|p| p.0 == speaker) {
        return "speaker".into();
    }
    "vendor".into()
}

/// fr2 _gear_level_value: the gear level of a character state at `level` (ws_peer_level_min floor, a worn custom item's
/// level_min).
pub fn gear_level_value(
    s: &Map<String, Json>,
    level: Option<i64>,
    opts: &ItemOptions,
) -> Option<i64> {
    let mut level = level?;
    if let Some(floor) = opts.peer_level_min {
        level = level.max(floor);
    }
    Some(crate::econ::custom::merge_level(s, Some(level), opts).unwrap_or(level))
}

/// fr2 _sent_ilvl_at.
fn sent_ilvl_at(stamp: i64, level: Option<i64>, full_from: i64) -> i64 {
    match level {
        Some(l) if l < full_from => stamp.min(l),
        _ => stamp,
    }
}

/// fr2 _sent_ilvl: the stamp, or with level_send min(stamp, gear level) below full_from.
pub fn sent_ilvl(f: &Fr2, s: &Map<String, Json>, i: &Map<String, Json>, opts: &ItemOptions) -> i64 {
    let stamp = i.get("ilvl").and_then(int_of).unwrap_or(0);
    if !f.on("level_send") {
        return stamp;
    }
    let level = s.get("level").and_then(int_of);
    sent_ilvl_at(stamp, gear_level_value(s, level, opts), f.full_from())
}

/// fr2 _x18: the levels above the curve's end (item object +0x18 key 0).
pub fn x18(s: &Map<String, Json>, i: Option<&Map<String, Json>>, opts: &ItemOptions) -> i64 {
    let (Some(f), Some(i)) = (opts.econ.fr2.as_ref(), i) else {
        return 0;
    };
    if i.get("ilvl").is_none_or(Json::is_null) {
        return 0;
    }
    (sent_ilvl(f, s, i, opts) - BASE_CAP).max(0)
}

/// fr2 _grid_scale: the s16 sum of the grid levels of the item's active steps.
pub fn grid_scale(s: &Map<String, Json>, iid: u64, index: Option<i64>, opts: &ItemOptions) -> i64 {
    let Some(t) = opts.stat_tables.as_deref() else {
        return 0;
    };
    let index = index.unwrap_or_else(|| nodes::index_of_iid(s, iid));
    let (row, states) = crate::stats::instance_grid_state(s, iid, index, opts);
    let seeds = crate::stats::seeds_of(info(s, iid));
    let steps = crate::stats::grid_steps_active(t, row, &states, seeds.as_deref());
    crate::stats::s16(steps.iter().map(|st| st.0).sum())
}

/// fr2 _weapon_sent_level.
fn weapon_sent_level(
    f: &Fr2,
    s: &Map<String, Json>,
    i: &Map<String, Json>,
    opts: &ItemOptions,
) -> i64 {
    if i.get("ilvl").is_some_and(|v| !v.is_null()) {
        return sent_ilvl(f, s, i, opts);
    }
    s.get("level").and_then(int_of).unwrap_or(0)
}

/// fr2 _tier_of: item_info fr2_tier, else the catalog's.
fn tier_of(
    s: &Map<String, Json>,
    iid: u64,
    index: Option<i64>,
    i: &Map<String, Json>,
    tiers: &BTreeMap<i64, String>,
) -> Option<String> {
    if let Some(t) = i
        .get("fr2_tier")
        .and_then(Json::as_str)
        .filter(|t| !t.is_empty())
    {
        return Some(t.to_string());
    }
    let index = index.unwrap_or_else(|| nodes::index_of_iid(s, iid));
    if index < 0 {
        return None;
    }
    tiers.get(&index).cloned()
}

fn gear_kind(i: Option<&Map<String, Json>>) -> Option<&'static str> {
    let slot = info_slot(i)?;
    if WEAPON_SLOTS.contains(&slot) {
        Some("weapon")
    } else if ARMOUR_SLOTS.contains(&slot) {
        Some("armour")
    } else {
        None
    }
}

/// fr2 band_tenths (gear_bands).
fn band_tenths(
    f: &Fr2,
    s: &Map<String, Json>,
    i: &Map<String, Json>,
    tier: Option<&str>,
    opts: &ItemOptions,
) -> Option<i64> {
    let g = gear_level_value(s, s.get("level").and_then(int_of), opts)?;
    let cfg = &f.gear_bands;
    let full = f.full_from();
    let key = tier.unwrap_or("").to_lowercase();
    let off = cfg
        .get("offset_tenths")
        .and_then(|o| o.get(&key))
        .and_then(int_of)
        .unwrap_or(0);
    let scale = cfg
        .get("level_scale")
        .and_then(|o| o.get(&key))
        .and_then(Json::as_f64)
        .unwrap_or(1.0);
    let stamp = i.get("ilvl").and_then(int_of);
    let stage = i.get("fr2_stage").and_then(Json::as_str).unwrap_or("");
    let world_stage = cfg
        .get("world_stages")
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Json::as_str)
                .any(|p| stage == p || stage.starts_with(&format!("{p}_")))
        })
        .unwrap_or(false);
    let world = stamp.is_none_or(|st| st < full) || world_stage;
    let t = if world {
        let cap = cfg.get("world_cap").and_then(int_of).unwrap_or(full);
        ((g.min(cap) * 10) as f64 * scale).round_ties_even() as i64 + off
    } else if g < full {
        ((stamp.unwrap_or(0).min(g) * 10) as f64 * scale).round_ties_even() as i64 + off
    } else {
        return Some(stamp.unwrap_or(0) * 10);
    };
    Some(cfg.get("min_tenths").and_then(int_of).unwrap_or(10).max(t))
}

/// The ilvl layer of items.item_level_of (stamped armour: the stamp less its grid levels).
fn ilvl_level_of(
    f: &Fr2,
    s: &Map<String, Json>,
    iid: u64,
    index: Option<i64>,
    opts: &ItemOptions,
) -> Option<i64> {
    let i = info(s, iid)?;
    i.get("ilvl").filter(|v| !v.is_null())?;
    let slot = info_slot(Some(i))?;
    if !ARMOUR_SLOTS.contains(&slot) {
        return None;
    }
    let scale = grid_scale(s, iid, index, opts);
    Some((sent_ilvl(f, s, i, opts).min(BASE_CAP) * 10 - scale).clamp(0, 3276))
}

/// The weapon_level layer.
fn weapon_level_of(f: &Fr2, s: &Map<String, Json>, iid: u64, opts: &ItemOptions) -> Option<i64> {
    let i = info(s, iid)?;
    let slot = info_slot(Some(i))?;
    if !WEAPON_SLOTS.contains(&slot) {
        return None;
    }
    if i.get("ilvl").is_none_or(Json::is_null) && opts.item_level.is_none() {
        return None;
    }
    Some((weapon_sent_level(f, s, i, opts).min(BASE_CAP) * 10).clamp(0, 3276))
}

/// items.item_level_of through FR2's layers (outermost first: gear_bands, weapon_level, ilvl), else `core`.
pub fn item_level_of(
    f: &Fr2,
    s: &Map<String, Json>,
    iid: u64,
    index: Option<i64>,
    tiers: &BTreeMap<i64, String>,
    opts: &ItemOptions,
    core: impl Fn() -> i64,
) -> i64 {
    let below_bands = || -> i64 {
        if f.on("weapon_level") {
            if let Some(q) = weapon_level_of(f, s, iid, opts) {
                return q;
            }
        }
        if f.on("ilvl") {
            if let Some(q) = ilvl_level_of(f, s, iid, index, opts) {
                return q;
            }
        }
        core()
    };
    if f.on("gear_bands") {
        let i = info(s, iid);
        if let Some(kind) = gear_kind(i) {
            let i = i.cloned().unwrap_or_default();
            let tier = tier_of(s, iid, index, &i, tiers);
            if let Some(t) = band_tenths(f, s, &i, tier.as_deref(), opts) {
                let mut q = t.min(BASE_CAP * 10);
                if kind == "armour" {
                    q -= grid_scale(s, iid, index, opts);
                }
                return q.clamp(0, 3276);
            }
        }
    }
    below_bands()
}

/// The weapon_level layer alone (fr2's own `item_level_of` closure in its item_values wrapper).
fn weapon_layer_level(
    f: &Fr2,
    s: &Map<String, Json>,
    iid: u64,
    opts: &ItemOptions,
    core: impl Fn() -> i64,
) -> i64 {
    if let Some(q) = weapon_level_of(f, s, iid, opts) {
        return q;
    }
    if f.on("ilvl") {
        if let Some(q) = ilvl_level_of(f, s, iid, None, opts) {
            return q;
        }
    }
    core()
}

// ---- the stamp at an item's creation -------------------------------------------------------------------------------------

/// fr2 element_node (REL2-V): (node, [element per step]) of the row's random damage-type node, else None.
fn element_node(f: &Fr2, cat: &Catalog, row: i64) -> Option<(i64, Vec<String>)> {
    let grid = nodes::grid_nodes(cat, row)?;
    let seeded = f.weapon_seed_nodes.get(&row);
    for (n, nd) in &grid {
        let steps = nodes::node_info_steps(cat, row, *n);
        let names: Vec<Vec<&str>> = steps
            .iter()
            .map(|st| {
                nodes::int_list(st.get(2))
                    .into_iter()
                    .filter_map(|p| match p {
                        336 => Some("kinetic"),
                        321 => Some("arc"),
                        354 => Some("solar"),
                        358 => Some("void"),
                        _ => None,
                    })
                    .collect()
            })
            .collect();
        if nd.get("random").is_some_and(crate::config::truthy)
            && steps.len() > 1
            && names.iter().all(|e| e.len() == 1)
            && !seeded.is_some_and(|s| s.contains_key(n))
        {
            return Some((*n, names.into_iter().map(|e| e[0].to_string()).collect()));
        }
    }
    None
}

fn elements_on(f: &Fr2) -> bool {
    f.cfg.get("weapon_rolls").and_then(|w| w.get("element")) != Some(&Json::Bool(false))
}

/// fr2 _stamp: after an item is created, its tier, stage, item level, roll seeds, element, armour roll.
#[allow(clippy::too_many_arguments)]
pub fn stamp(
    f: &Fr2,
    c: &mut Map<String, Json>,
    cat: &Catalog,
    index: i64,
    note: &Map<String, Json>,
    ctx: &StampCtx,
    opts: &ItemOptions,
    notes: &mut Vec<(&'static str, Json)>,
) {
    let Some(iid) = note
        .get("instance_id")
        .and_then(Json::as_str)
        .and_then(|h| u64::from_str_radix(h.trim_start_matches("0x"), 16).ok())
    else {
        return;
    };
    let level = items::state(c)
        .and_then(|s| s.get("level"))
        .and_then(int_of);
    let Some(s) = items::state_mut(c, true) else {
        return;
    };
    if info(s, iid).is_none() {
        return;
    }
    let tier = tier_lc(cat, index);
    let cslot = slot_of_cat(cat, index);
    let mut stage = ctx.stage.clone().or_else(|| f.default_stage.clone());
    let rng = &opts.econ.rng;
    {
        let e = nodes::item_info_mut(s, iid);
        if !tier.is_empty() && cslot.is_some_and(|x| [1, 2, 3, 4, 6, 7, 8].contains(&x)) {
            e.entry("fr2_tier").or_insert_with(|| json!(tier));
        }
    }
    if stage.as_deref() == Some("vendor") {
        stage = Some(purchase_stage(f, index, &tier, ctx));
    }
    if cat
        .item_get(index, "engram")
        .is_some_and(crate::config::truthy)
    {
        if let Some(st) = stage.as_deref().filter(|st| !PURCHASE_STAGES.contains(st)) {
            nodes::item_info_mut(s, iid).insert("fr2_stage".into(), json!(st));
        }
        return;
    }
    let purchase = stage
        .as_deref()
        .is_some_and(|st| PURCHASE_STAGES.contains(&st));
    let weapon = cslot.is_some_and(|x| [6, 7, 8].contains(&x));
    if f.on("weapon_rolls") && !purchase && weapon {
        stamp_roll(f, s, cat, index, iid, &tier, stage.as_deref(), rng, notes);
        stamp_element(f, s, cat, index, iid, rng, notes);
    }
    let band = stage.as_deref().and_then(|st| {
        f.cfg
            .get("ilvl")
            .and_then(|i| i.get(st))
            .and_then(|t| t.get(&tier))
            .and_then(Json::as_array)
            .cloned()
    });
    let buyer = stage.as_deref().is_some_and(|st| buyer_rule(f, st));
    if let (Some(band), true) = (band.as_ref(), buyer) {
        let hi = band.get(1).and_then(int_of).unwrap_or(0);
        let (base, why) = buyer_base(f, s, Some(iid), opts);
        let add = buyer_add(f, &tier);
        let new = hi.min(f.full_from().max(base) + add);
        let e = nodes::item_info_mut(s, iid);
        e.insert("ilvl".into(), json!(new));
        e.insert("fr2_stage".into(), json!(stage));
        e.insert("fr2_vendor_rule".into(), json!("buyer"));
        notes.push(("fr2_ilvl", json!({"index": index, "instance_id": note.get("instance_id"), "tier": tier, "stage": stage,
                                       "ilvl": new, "rule": "buyer", "base": {"level": base, "from": why}, "band": band})));
    } else if let Some(band) = band {
        let (lo, hi) = (
            band.first().and_then(int_of).unwrap_or(0),
            band.get(1).and_then(int_of).unwrap_or(0),
        );
        let v = rng.lock().map(|mut r| r.randint(lo, hi)).unwrap_or(lo);
        let e = nodes::item_info_mut(s, iid);
        e.insert("ilvl".into(), json!(v));
        e.insert("fr2_stage".into(), json!(stage));
        notes.push(("fr2_ilvl", json!({"index": index, "instance_id": note.get("instance_id"), "tier": tier, "stage": stage, "ilvl": v})));
    } else if f.on("weapon_level")
        && cslot.is_some_and(|x| WEAPON_SLOTS.contains(&x))
        && level.is_some_and(|l| l != 0)
    {
        let l = level.unwrap_or(0);
        let v = rng
            .lock()
            .map(|mut r| r.randint((l - 1).max(1), l))
            .unwrap_or(l);
        let e = nodes::item_info_mut(s, iid);
        e.insert("ilvl".into(), json!(v));
        e.insert(
            "fr2_stage".into(),
            json!(stage.clone().unwrap_or_else(|| "level".into())),
        );
        notes.push(("fr2_ilvl", json!({"index": index, "instance_id": note.get("instance_id"), "tier": tier, "stage": stage,
                                       "ilvl": v, "source": format!("character level {l}")})));
    }
    let armour = cslot.is_some_and(|x| [1, 2, 3, 4].contains(&x));
    if f.on("rolls")
        && !purchase
        && armour
        && ["rare", "legendary", "exotic"].contains(&tier.as_str())
    {
        if let Some(st) = stage.as_deref() {
            let q = f
                .cfg
                .get("roll_quality")
                .and_then(|r| r.get(st))
                .and_then(Json::as_array)
                .cloned();
            let (lo, hi) = q
                .map(|a| {
                    (
                        a.first().and_then(Json::as_f64).unwrap_or(0.0),
                        a.get(1).and_then(Json::as_f64).unwrap_or(0.5),
                    )
                })
                .unwrap_or((0.0, 0.5));
            let seeds: Vec<i64> = {
                let mut r = rng.lock().unwrap_or_else(|p| p.into_inner());
                (0..8)
                    .map(|_| (255.0 * r.uniform(lo, hi)).round_ties_even() as i64)
                    .collect()
            };
            nodes::item_info_mut(s, iid).insert("seeds".into(), json!(seeds));
            notes.push(("fr2_roll", json!({"index": index, "instance_id": note.get("instance_id"), "stage": st, "seeds": &seeds[..3]})));
        }
    }
    if f.on("armour_rolls") && cslot.is_some_and(|x| ARMOUR_ROLL_SLOTS.contains(&x)) {
        stamp_armour_roll(
            f,
            s,
            index,
            iid,
            &tier,
            stage.as_deref(),
            purchase,
            rng,
            notes,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn stamp_roll(
    f: &Fr2,
    s: &mut Map<String, Json>,
    cat: &Catalog,
    index: i64,
    iid: u64,
    tier: &str,
    stage: Option<&str>,
    rng: &std::sync::Mutex<crate::pyrandom::PyRandom>,
    notes: &mut Vec<(&'static str, Json)>,
) {
    if !ROLL_TIERS.contains(&tier)
        || cat
            .item_get(index, "build")
            .is_some_and(crate::config::truthy)
    {
        return;
    }
    let cfg = f.cfg.get("weapon_rolls").cloned().unwrap_or(Json::Null);
    if cfg.get("draw_rows").is_some_and(crate::config::truthy) {
        notes.push((
            "fr2_weapon_roll",
            json!({"index": index, "unported": "weapon_rolls.draw_rows (a drawn grid row)"}),
        ));
    }
    if cfg.get("seeds") != Some(&Json::Bool(false)) {
        let q = cfg
            .get("seed_quality")
            .and_then(|q| q.get(stage.unwrap_or("")))
            .and_then(Json::as_array)
            .cloned();
        let (lo, hi) = q
            .map(|a| {
                (
                    a.first().and_then(Json::as_f64).unwrap_or(0.0),
                    a.get(1).and_then(Json::as_f64).unwrap_or(1.0),
                )
            })
            .unwrap_or((0.0, 1.0));
        let seeds: Vec<i64> = {
            let mut r = rng.lock().unwrap_or_else(|p| p.into_inner());
            (0..8)
                .map(|_| (255.0 * r.uniform(lo, hi)).round_ties_even() as i64)
                .collect()
        };
        nodes::item_info_mut(s, iid).insert("seeds".into(), json!(seeds));
    }
    notes.push(("fr2_weapon_roll", json!({"index": index, "instance_id": format!("0x{iid:016X}"), "tier": tier, "stage": stage,
                                          "kept": "own row (draw_rows off)", "seeds": info(s, iid).and_then(|i| i.get("seeds"))})));
}

#[allow(clippy::too_many_arguments)]
fn stamp_element(
    f: &Fr2,
    s: &mut Map<String, Json>,
    cat: &Catalog,
    index: i64,
    iid: u64,
    rng: &std::sync::Mutex<crate::pyrandom::PyRandom>,
    notes: &mut Vec<(&'static str, Json)>,
) {
    if !elements_on(f)
        || info(s, iid)
            .and_then(|i| i.get(ELEMENT_KEY))
            .is_some_and(crate::config::truthy)
    {
        return;
    }
    let Some(row) = info(s, iid)
        .and_then(|i| i.get("build"))
        .and_then(|b| b.get("grid_row"))
        .and_then(int_of)
    else {
        return;
    };
    let Some((node, names)) = element_node(f, cat, row) else {
        return;
    };
    let step = rng
        .lock()
        .map(|mut r| r.randrange(names.len() as i64))
        .unwrap_or(0);
    let el = names[step as usize].clone();
    nodes::item_info_mut(s, iid).insert(
        ELEMENT_KEY.into(),
        json!({"row": row, "node": node, "step": step, "element": el}),
    );
    notes.push(("fr2_weapon_element", json!({"index": index, "instance_id": format!("0x{iid:016X}"), "grid_row": row, "node": node,
                                             "step": step, "steps": names.len(), "element": el})));
}

fn ar_row_nodes<'a>(f: &'a Fr2, i: &Map<String, Json>) -> (Option<i64>, Option<&'a SeedRow>) {
    let row = i
        .get("build")
        .and_then(|b| b.get("grid_row"))
        .and_then(int_of);
    let slot = info_slot(Some(i));
    match (slot, row) {
        (Some(sl), Some(r)) if ARMOUR_ROLL_SLOTS.contains(&sl) => {
            (Some(r), f.armour_seed_nodes.get(&r))
        }
        _ => (row, None),
    }
}

/// fr2 seed_step: the client's rule, seed mod steps.
pub fn seed_step(seeds: &[i64], idx: i64, steps: i64) -> i64 {
    if idx >= 0 && (idx as usize) < seeds.len() && steps > 0 {
        seeds[idx as usize].rem_euclid(steps)
    } else {
        0
    }
}

/// fr2 ar_rolled -> (row, {node: rolled step}).
pub fn ar_rolled(f: &Fr2, i: Option<&Map<String, Json>>) -> Option<(i64, BTreeMap<i64, i64>)> {
    let i = i?;
    let seeds = crate::stats::seeds_of(Some(i)).filter(|s| !s.is_empty())?;
    let (row, nodes) = ar_row_nodes(f, i);
    let nodes = nodes.filter(|n| !n.is_empty())?;
    Some((
        row?,
        nodes
            .iter()
            .map(|(n, (idx, st))| (*n, seed_step(&seeds, *idx, *st)))
            .collect(),
    ))
}

#[allow(clippy::too_many_arguments)]
fn stamp_armour_roll(
    f: &Fr2,
    s: &mut Map<String, Json>,
    index: i64,
    iid: u64,
    tier: &str,
    stage: Option<&str>,
    purchase: bool,
    rng: &std::sync::Mutex<crate::pyrandom::PyRandom>,
    notes: &mut Vec<(&'static str, Json)>,
) {
    nodes::item_info_mut(s, iid).insert(AR_MARK.into(), json!(1));
    let tiers: Vec<String> = f
        .cfg
        .get("armour_rolls")
        .and_then(|a| a.get("tiers"))
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Json::as_str)
                .map(str::to_lowercase)
                .collect()
        })
        .unwrap_or_else(|| ROLL_TIERS.iter().map(|t| t.to_string()).collect());
    if purchase || !tiers.iter().any(|t| t == tier) {
        return;
    }
    let i = info(s, iid).cloned().unwrap_or_default();
    let (row, nodes) = ar_row_nodes(f, &i);
    let Some(nodes) = nodes.filter(|n| !n.is_empty()) else {
        return;
    };
    if !i.get("seeds").is_some_and(crate::config::truthy) {
        let mut seeds = vec![0i64; 8];
        let mut r = rng.lock().unwrap_or_else(|p| p.into_inner());
        for (idx, _steps) in nodes.values() {
            if (0..8).contains(idx) {
                seeds[*idx as usize] = r.randrange(256);
            }
        }
        nodes::item_info_mut(s, iid).insert("seeds".into(), json!(seeds));
    }
    let rolled = ar_rolled(f, info(s, iid));
    notes.push(("fr2_armour_roll", json!({"index": index, "instance_id": format!("0x{iid:016X}"), "tier": tier, "stage": stage,
        "row": row, "steps": rolled.map(|r| r.1.into_iter().map(|(n, k)| (n.to_string(), json!(k))).collect::<Map<_, _>>())})));
}

// ---- vendor_stage "buyer" (FR22-5) -----------------------------------------------------------------------------------------

fn vendor_cfg(f: &Fr2) -> Json {
    f.cfg.get("vendor_stage").cloned().unwrap_or(Json::Null)
}

fn buyer_rule(f: &Fr2, stage: &str) -> bool {
    let vc = vendor_cfg(f);
    if vc.get("mode").and_then(Json::as_str).unwrap_or("band") != "buyer" {
        return false;
    }
    match vc.get("buyer_stages").and_then(Json::as_array) {
        Some(a) => a.iter().any(|x| x.as_str() == Some(stage)),
        None => ["vendor", "speaker"].contains(&stage),
    }
}

fn buyer_add(f: &Fr2, tier: &str) -> i64 {
    let mut add: BTreeMap<String, i64> = [("legendary", 1), ("exotic", 2)]
        .iter()
        .map(|(k, v)| (k.to_string(), *v))
        .collect();
    if let Some(m) = vendor_cfg(f).get("buyer_add").and_then(Json::as_object) {
        for (k, v) in m {
            add.insert(k.clone(), int_of(v).unwrap_or(0));
        }
    }
    *add.get(&tier.to_lowercase()).unwrap_or(&0)
}

fn world_stage(f: &Fr2, stage: &str) -> bool {
    let list: Vec<String> = f
        .gear_bands
        .get("world_stages")
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Json::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_else(|| vec!["cosmo".into(), "level".into()]);
    list.iter()
        .any(|p| stage == p || stage.starts_with(&format!("{p}_")))
}

/// fr2 buyer_base.
fn buyer_base(
    f: &Fr2,
    s: &Map<String, Json>,
    exclude: Option<u64>,
    opts: &ItemOptions,
) -> (i64, String) {
    let g = gear_level_value(s, s.get("level").and_then(int_of), opts);
    let (mut base, mut why) = (g.unwrap_or(0), "gear level".to_string());
    let held: BTreeSet<u64> = items::slots(s)
        .values()
        .filter(|e| e.iid != 0)
        .map(|e| e.iid)
        .collect();
    for iid in held {
        if exclude == Some(iid) {
            continue;
        }
        let Some(i) = info(s, iid) else { continue };
        let (slot, stamp) = (info_slot(Some(i)), i.get("ilvl").and_then(int_of));
        let stage = i.get("fr2_stage").and_then(Json::as_str).unwrap_or("");
        let (Some(slot), Some(stamp)) = (slot, stamp) else {
            continue;
        };
        if !WEAPON_SLOTS.contains(&slot) && !ARMOUR_SLOTS.contains(&slot) {
            continue;
        }
        if PURCHASE_STAGES.contains(&stage)
            || world_stage(f, stage)
            || i.get("fr2_vendor_rule").is_some_and(crate::config::truthy)
        {
            continue;
        }
        if stamp > base {
            base = stamp;
            why = format!("earned {stage} stamp");
        }
    }
    (base, why)
}

/// fr2 vendor_restamp (refresh_extras, FR22-5 "existing": "restamp"; only with mode "buyer").
pub fn vendor_restamp(
    f: &Fr2,
    s: &mut Map<String, Json>,
    inv: Option<&mut Map<String, Json>>,
    _cat: &Catalog,
    opts: &ItemOptions,
) -> Vec<Json> {
    let vc = vendor_cfg(f);
    if vc.get("mode").and_then(Json::as_str).unwrap_or("band") != "buyer"
        || vc
            .get("existing")
            .and_then(Json::as_str)
            .unwrap_or("restamp")
            != "restamp"
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    let keys: Vec<String> = s
        .get("item_info")
        .and_then(Json::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let snapshot = s.clone();
    for k in keys {
        let Ok(iid) = k.parse::<u64>() else { continue };
        let Some(i) = info(&snapshot, iid).cloned() else {
            continue;
        };
        let stage = i
            .get("fr2_stage")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        if i.get("ilvl").is_none_or(Json::is_null)
            || i.get("fr2_vendor_rule").is_some_and(crate::config::truthy)
            || !buyer_rule(f, &stage)
        {
            continue;
        }
        let tier = tier_of(&snapshot, iid, None, &i, &opts.econ.tiers).unwrap_or_default();
        let Some(band) = f
            .cfg
            .get("ilvl")
            .and_then(|x| x.get(&stage))
            .and_then(|t| t.get(&tier))
            .and_then(Json::as_array)
            .cloned()
        else {
            continue;
        };
        let old = i.get("ilvl").and_then(int_of).unwrap_or(0);
        let (base, _) = buyer_base(f, &snapshot, None, opts);
        let new = band
            .get(1)
            .and_then(int_of)
            .unwrap_or(0)
            .min(f.full_from().max(base) + buyer_add(f, &tier));
        let e = nodes::item_info_mut(s, iid);
        e.insert("fr2_band_ilvl".into(), json!(old));
        e.insert("ilvl".into(), json!(new));
        e.insert("fr2_vendor_rule".into(), json!("buyer"));
        out.push(json!({"instance_id": format!("0x{iid:016X}"), "tier": tier, "stage": stage, "from": old, "to": new, "base": base}));
    }
    let _ = inv; // (vault records: the account's item_info; restamped the same way when "buyer" is on - not used in any layer yet)
    out
}

// ---- raid_light (REL1-A) ---------------------------------------------------------------------------------------------------

fn ls_cfg(f: &Fr2) -> Json {
    let mut out =
        json!({"keep_stage_prefixes": ["crota_raid"], "keep_indices": [], "slots": [1, 2, 3, 4]});
    if let Some(m) = f.cfg.get("light_source").and_then(Json::as_object) {
        for (k, v) in m {
            out[k] = v.clone();
        }
    }
    out
}

fn light_kept(f: &Fr2, i: &Map<String, Json>, index: Option<i64>) -> bool {
    let cfg = ls_cfg(f);
    let stage = i.get("fr2_stage").and_then(Json::as_str).unwrap_or("");
    if !stage.is_empty()
        && cfg["keep_stage_prefixes"].as_array().is_some_and(|a| {
            a.iter()
                .filter_map(Json::as_str)
                .any(|p| stage == p || stage.starts_with(&format!("{p}_")))
        })
    {
        return true;
    }
    index.is_some_and(|ix| {
        cfg["keep_indices"]
            .as_array()
            .is_some_and(|a| a.iter().filter_map(int_of).any(|k| k == ix))
    })
}

/// fr2 light_off: an armour piece of light_source.slots that the raid did not make.
pub fn light_off(f: &Fr2, i: &Map<String, Json>, index: Option<i64>) -> bool {
    let Some(slot) = info_slot(Some(i)) else {
        return false;
    };
    let slots: Vec<i64> = ls_cfg(f)["slots"]
        .as_array()
        .map(|a| a.iter().filter_map(int_of).collect())
        .unwrap_or_default();
    slots.contains(&slot) && !light_kept(f, i, index)
}

/// fr2 light_node: the row's hidden Light node (non-random, every record Light).
fn light_node(row: Option<i64>, opts: &ItemOptions) -> Option<i64> {
    let row = row?;
    let t = opts.stat_tables.as_deref()?;
    let nodes = t.get("grids")?.get(row.to_string())?.as_object()?;
    let mut keys: Vec<(i64, &Json)> = nodes
        .iter()
        .filter_map(|(k, v)| Some((k.parse().ok()?, v)))
        .collect();
    keys.sort_by_key(|k| k.0);
    for (n, nd) in keys {
        let recs: Vec<Json> = nd
            .get("steps")
            .and_then(Json::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|st| st.get(1).and_then(Json::as_array))
                    .flatten()
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if !nd.get("random").is_some_and(crate::config::truthy)
            && !recs.is_empty()
            && recs.iter().all(|r| r.get(3).and_then(int_of) == Some(0))
        {
            return Some(n);
        }
    }
    None
}

/// fr2 _light_node_of: the Light node raid_light sends at state 0 for this piece.
pub fn light_node_of(
    f: &Fr2,
    i: &Map<String, Json>,
    index: Option<i64>,
    opts: &ItemOptions,
) -> Option<i64> {
    if !light_off(f, i, index) {
        return None;
    }
    light_node(
        i.get("build")
            .and_then(|b| b.get("grid_row"))
            .and_then(int_of),
        opts,
    )
}

/// raid_light's instance_grid_state layer.
pub fn light_grid_state(
    s: &Map<String, Json>,
    iid: u64,
    index: i64,
    flags: &mut BTreeMap<i64, i64>,
    opts: &ItemOptions,
) {
    let Some(f) = opts.econ.fr2.as_ref().filter(|f| f.on("raid_light")) else {
        return;
    };
    let i = info(s, iid).cloned().unwrap_or_default();
    if let Some(n) = light_node_of(f, &i, Some(index), opts) {
        if flags.get(&n).is_some_and(|v| *v != 0) {
            flags.insert(n, 0);
        }
    }
}

/// raid_light's item_stat_values layer: no Light stat for a piece whose Light is off.
pub fn light_stat_values(
    s: &Map<String, Json>,
    iid: u64,
    index: i64,
    out: &mut BTreeMap<i64, i64>,
    opts: &ItemOptions,
) {
    let Some(f) = opts.econ.fr2.as_ref().filter(|f| f.on("raid_light")) else {
        return;
    };
    if out.contains_key(&0) && light_off(f, info(s, iid).unwrap_or(&Map::new()), Some(index)) {
        out.remove(&0);
    }
}

/// fr2 light_restamp (raid_light's refresh_extras): every held / vault piece whose Light is off gets fr2_light "off".
pub fn light_restamp(
    f: &Fr2,
    s: &mut Map<String, Json>,
    inv: Option<&mut Map<String, Json>>,
) -> Vec<Json> {
    let mut index_of: BTreeMap<u64, i64> = items::slots(s)
        .values()
        .filter(|e| e.iid != 0)
        .map(|e| (e.iid, e.index))
        .collect();
    if let Some(inv) = inv.as_deref() {
        index_of.extend(
            items::account_slots(inv)
                .values()
                .filter(|e| e.iid != 0)
                .map(|e| (e.iid, e.index)),
        );
    }
    let worn: BTreeSet<u64> = items::equipped(s).values().copied().collect();
    let mut out = Vec::new();
    let mut mark = |infos: &mut Map<String, Json>, vault: bool| {
        for (k, v) in infos.iter_mut() {
            let Ok(iid) = k.parse::<u64>() else { continue };
            let Some(i) = v.as_object_mut() else { continue };
            let Some(&index) = index_of.get(&iid) else {
                continue;
            };
            if i.get(LIGHT_MARK).is_some_and(crate::config::truthy) || !light_off(f, i, Some(index))
            {
                continue;
            }
            i.insert(LIGHT_MARK.into(), json!("off"));
            out.push(json!({"instance_id": format!("0x{iid:016X}"), "index": index, "vault": if vault { json!(true) } else { Json::Null },
                            "stage": i.get("fr2_stage"), "ilvl": i.get("ilvl"),
                            "worn": if !vault && worn.contains(&iid) { json!(true) } else { Json::Null }}));
        }
    };
    if let Some(Json::Object(infos)) = s.get_mut("item_info") {
        mark(infos, false);
    }
    if let Some(Json::Object(infos)) = inv.and_then(|i| i.get_mut("item_info")) {
        mark(infos, true);
    }
    out
}

// ---- armour_rolls --------------------------------------------------------------------------------------------------------

/// fr2 ar_migrate (D3 keep_bought): a piece made before armour_rolls, touched once.
fn ar_migrate(f: &Fr2, i: &mut Map<String, Json>) -> Option<Vec<i64>> {
    if i.get(AR_MARK).is_some_and(crate::config::truthy) {
        return None;
    }
    i.insert(AR_MARK.into(), json!(1));
    let (_row, nodes) = ar_row_nodes(f, i);
    let seeds = crate::stats::seeds_of(Some(i)).filter(|s| !s.is_empty());
    let mode = f
        .cfg
        .get("armour_rolls")
        .and_then(|a| a.get("existing"))
        .and_then(Json::as_str)
        .unwrap_or("keep_bought");
    let (Some(mut seeds), Some(nodes)) = (seeds, nodes.filter(|n| !n.is_empty())) else {
        return None;
    };
    if mode == "reroll" {
        return None;
    }
    let keep: BTreeSet<i64> = if mode == "keep_all" || i.get("nodes").is_none_or(Json::is_null) {
        nodes.keys().copied().collect()
    } else {
        ar_active(i)
    };
    let mut done = Vec::new();
    for (n, (idx, steps)) in nodes {
        let ix = *idx as usize;
        if keep.contains(n) && *idx >= 0 && ix < seeds.len() && *steps > 0 && seeds[ix] % steps != 0
        {
            seeds[ix] -= seeds[ix] % steps;
            done.push(*n);
        }
    }
    if !done.is_empty() {
        i.insert("seeds".into(), json!(seeds));
    }
    Some(done)
}

fn ar_active(i: &Map<String, Json>) -> BTreeSet<i64> {
    match i.get("nodes").filter(|n| !n.is_null()) {
        Some(n) => nodes::int_list(Some(n)).into_iter().collect(),
        None => nodes::int_list(i.get("build").and_then(|b| b.get("nodes")))
            .into_iter()
            .collect(),
    }
}

/// fr2 _ar_migrate_all (armour_rolls' item_values, before the inner wrappers).
pub fn ar_migrate_all(f: &Fr2, s: &mut Map<String, Json>, inv: Option<&mut Map<String, Json>>) {
    for infos in [
        s.get_mut("item_info"),
        inv.and_then(|i| i.get_mut("item_info")),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(m) = infos.as_object_mut() {
            for v in m.values_mut() {
                if let Some(i) = v.as_object_mut() {
                    if !i.get(AR_MARK).is_some_and(crate::config::truthy)
                        && i.get("seeds").is_some_and(crate::config::truthy)
                    {
                        ar_migrate(f, i);
                    }
                }
            }
        }
    }
}

/// armour_rolls' refresh_extras: a seeded piece without a grid row is marked migrated with its seeds as they are.
pub fn ar_mark_no_grid(s: &mut Map<String, Json>) -> Vec<String> {
    let mut marked = Vec::new();
    if let Some(Json::Object(m)) = s.get_mut("item_info") {
        for (k, v) in m.iter_mut() {
            let Some(i) = v.as_object_mut() else { continue };
            if i.get("seeds").is_some_and(crate::config::truthy)
                && !i.get(AR_MARK).is_some_and(crate::config::truthy)
                && info_slot(Some(i)).is_some_and(|x| ARMOUR_ROLL_SLOTS.contains(&x))
                && i.get("build")
                    .and_then(|b| b.get("grid_row"))
                    .is_none_or(Json::is_null)
            {
                i.insert(AR_MARK.into(), json!(1));
                if let Ok(iid) = k.parse::<u64>() {
                    marked.push(format!("0x{iid:016X}"));
                }
            }
        }
    }
    marked
}

/// fr2 armour_sent_perks: an armour piece's char_perks with each active seed-picked node's step 0 swapped for its rolled step.
pub fn armour_sent_perks(f: &Fr2, s: &Map<String, Json>, iid: u64, cat: &Catalog) -> Vec<i64> {
    let Some(i0) = info(s, iid) else {
        return Vec::new();
    };
    let base = nodes::int_list(i0.get("char_perks"));
    let mut i = i0.clone();
    if !i.get(AR_MARK).is_some_and(crate::config::truthy)
        && i.get("seeds").is_some_and(crate::config::truthy)
    {
        ar_migrate(f, &mut i); // (the Python migrates the stored record here; the item_values pass has already done it)
    }
    let Some((row, steps)) = ar_rolled(f, Some(&i)) else {
        return base;
    };
    let active = ar_active(&i);
    swap_rolled(cat, row, &steps, &active, base, true)
}

/// The perk swap of weapon_rolls' _weapon_perks / armour_sent_perks: a node's step-0 perks replaced by its rolled step's.
fn swap_rolled(
    cat: &Catalog,
    row: i64,
    steps: &BTreeMap<i64, i64>,
    active: &BTreeSet<i64>,
    mut perks: Vec<i64>,
    armour: bool,
) -> Vec<i64> {
    for (n, k) in steps {
        let st = nodes::node_info_steps(cat, row, *n);
        let skip = if armour { *k <= 0 } else { false };
        if !active.contains(n) || st.is_empty() || skip || *k as usize >= st.len() {
            continue;
        }
        let p0 = nodes::int_list(st[0].get(2));
        let pk = nodes::int_list(st[*k as usize].get(2));
        let mut new: Vec<i64> = Vec::new();
        for p in &perks {
            if p0.contains(p) {
                for q in &pk {
                    if !new.contains(q) {
                        new.push(*q);
                    }
                }
            } else if !new.contains(p) {
                new.push(*p);
            }
        }
        if !perks.iter().any(|p| p0.contains(p)) {
            for q in &pk {
                if !new.contains(q) {
                    new.push(*q);
                }
            }
        }
        perks = new;
    }
    perks
}

// ---- weapon_rolls --------------------------------------------------------------------------------------------------------

/// fr2 _rolled: (row, {node: step}) of a weapon with seeds on a row with seed-picked nodes and / or a rolled element.
fn rolled(f: &Fr2, i: Option<&Map<String, Json>>) -> Option<(i64, BTreeMap<i64, i64>)> {
    let i = i?;
    let slot = info_slot(Some(i))?;
    if !WEAPON_SLOTS.contains(&slot) {
        return None;
    }
    let row = i
        .get("build")
        .and_then(|b| b.get("grid_row"))
        .and_then(int_of);
    let seeds = crate::stats::seeds_of(Some(i)).filter(|s| !s.is_empty());
    let mut steps: BTreeMap<i64, i64> = match (row, &seeds) {
        (Some(r), Some(sd)) => f
            .weapon_seed_nodes
            .get(&r)
            .map(|m| {
                m.iter()
                    .map(|(n, (idx, st))| (*n, seed_step(sd, *idx, *st)))
                    .collect()
            })
            .unwrap_or_default(),
        _ => BTreeMap::new(),
    };
    if let (Some(e), true, Some(r)) = (
        i.get(ELEMENT_KEY).and_then(Json::as_object),
        elements_on(f),
        row,
    ) {
        if e.get("row").and_then(int_of) == Some(r) {
            if let (Some(n), Some(st)) = (
                e.get("node").and_then(int_of),
                e.get("step").and_then(int_of),
            ) {
                steps.insert(n, st);
            }
        }
    }
    if steps.is_empty() {
        return None;
    }
    Some((row?, steps))
}

/// weapon_rolls' _weapon_perks layer.
pub fn weapon_perks(
    f: &Fr2,
    s: &Map<String, Json>,
    out: &mut BTreeMap<i64, Vec<i64>>,
    cat: &Catalog,
    opts: &ItemOptions,
) {
    for (slot, iid) in items::equipped(s) {
        if !WEAPON_SLOTS.contains(&slot) || !out.contains_key(&slot) {
            continue;
        }
        let Some((row, steps)) = rolled(f, info(s, iid)) else {
            continue;
        };
        let index = nodes::index_of_iid(s, iid);
        let active = nodes::active_nodes(s, index, iid, opts);
        let perks = swap_rolled(cat, row, &steps, &active, out[&slot].clone(), false);
        out.insert(slot, perks.into_iter().take(WEAPON_PERK_COUNT).collect());
    }
}

/// fr2 _node_stats_on (PFX).
fn node_stats_on(f: &Fr2) -> bool {
    f.cfg.get("weapon_rolls").and_then(|w| w.get("node_stats")) != Some(&Json::Bool(false))
}

/// fr2 _node_stat_steps: an active step of the item's grid carries a weapon stat record (11-28).
fn node_stat_steps(s: &Map<String, Json>, iid: u64, index: i64, opts: &ItemOptions) -> bool {
    let Some(t) = opts.stat_tables.as_deref() else {
        return false;
    };
    let (row, states) = crate::stats::instance_grid_state(s, iid, index, opts);
    if row.is_none() {
        return false;
    }
    crate::stats::grid_steps_active(t, row, &states, None)
        .iter()
        .any(|st| st.1.iter().any(|r| (11.0..=28.0).contains(&r[3])))
}

/// weapon_rolls' _weapon_stats layer.
pub fn weapon_stats(
    f: &Fr2,
    s: &Map<String, Json>,
    out: &mut BTreeMap<i64, BTreeMap<i64, i64>>,
    opts: &ItemOptions,
) {
    let own = s.get("weapon_stats").and_then(Json::as_object);
    for (slot, iid) in items::equipped(s) {
        if !WEAPON_SLOTS.contains(&slot) {
            continue;
        }
        let i = info(s, iid);
        let index = nodes::index_of_iid(s, iid);
        let seeded = i
            .and_then(|i| i.get("seeds"))
            .is_some_and(crate::config::truthy);
        if !seeded
            && out.contains_key(&slot)
            && !(node_stats_on(f) && node_stat_steps(s, iid, index, opts))
        {
            continue;
        }
        if own
            .and_then(|m| m.get(&slot.to_string()))
            .is_some_and(crate::config::truthy)
        {
            continue;
        }
        let wanted: Vec<i64> = (11..29).collect();
        let pairs: BTreeMap<i64, i64> =
            crate::stats::item_stat_values(s, iid, index, &wanted, opts)
                .into_iter()
                .filter(|(_, v)| *v != 0)
                .collect();
        if !pairs.is_empty() {
            out.insert(slot, pairs.into_iter().take(16).collect());
        }
    }
}

/// armour_rolls' character_perks layer: the worn pieces' rolled perks in place of their step-0 ones.
pub fn character_perks_view(
    f: &Fr2,
    s: &Map<String, Json>,
    cat: &Catalog,
) -> Option<Map<String, Json>> {
    let mut swapped: BTreeMap<u64, Vec<i64>> = BTreeMap::new();
    for (slot, iid) in items::equipped(s) {
        if !ARMOUR_ROLL_SLOTS.contains(&slot) || info(s, iid).is_none() {
            continue;
        }
        let sent = armour_sent_perks(f, s, iid, cat);
        if sent != nodes::int_list(info(s, iid).and_then(|i| i.get("char_perks"))) {
            swapped.insert(iid, sent);
        }
    }
    if swapped.is_empty() {
        return None;
    }
    let mut st = s.clone();
    for (iid, sent) in swapped {
        nodes::item_info_mut(&mut st, iid).insert("char_perks".into(), json!(sent));
    }
    Some(st)
}

// ---- item_values layers ---------------------------------------------------------------------------------------------------

fn st_mut(v: &mut Value, key: u32) -> Option<&mut std::collections::BTreeMap<u32, Value>> {
    match v {
        Value::Struct(m) => {
            let e = m
                .entry(key)
                .or_insert_with(|| Value::Struct(Default::default()));
            match e {
                Value::Struct(x) => Some(x),
                _ => None,
            }
        }
        _ => None,
    }
}

fn inst_flags(v: &mut Value) -> Option<&mut std::collections::BTreeMap<u32, Value>> {
    let Value::Struct(m) = v else { return None };
    let Some(Value::Struct(inst)) = m.get_mut(&items::ITEM_INSTANCE) else {
        return None;
    };
    match inst.get_mut(&0x22) {
        Some(Value::Struct(f)) => Some(f),
        _ => None,
    }
}

fn seeds_value(seeds: &[i64]) -> Value {
    Value::st(
        seeds
            .iter()
            .take(8)
            .enumerate()
            .map(|(i, b)| (i as u32, Value::int(*b))),
    )
}

fn vault_record(inv: &Map<String, Json>, iid: u64) -> Option<&Map<String, Json>> {
    inv.get("item_info")
        .and_then(|m| m.get(iid.to_string()))
        .and_then(Json::as_object)
}

/// FR2's item_values layers in their order (ilvl, weapon_level, weapon_rolls, armour_rolls, raid_light, gear_sync).
pub fn item_values_layers(
    f: &Fr2,
    s: &Map<String, Json>,
    inv: &Map<String, Json>,
    out: &mut [(u64, Value)],
    cat: &Catalog,
    opts: &ItemOptions,
) {
    let core_level = |iid: u64| -> i64 { crate::items::core_item_level_of(s, iid, opts) };
    // ilvl
    if f.on("ilvl") {
        for (iid, value) in out.iter_mut() {
            let i = info(s, *iid);
            if i.is_none_or(Map::is_empty) {
                if let Some(seeds) = vault_record(inv, *iid)
                    .and_then(|r| crate::stats::seeds_of(Some(r)))
                    .filter(|v| !v.is_empty())
                {
                    if let Value::Struct(m) = value {
                        if let Some(Value::Struct(inst)) = m.get_mut(&items::ITEM_INSTANCE) {
                            inst.insert(0x46, seeds_value(&seeds));
                        }
                    }
                }
                continue;
            }
            let extra = x18(s, i, opts);
            if extra != 0 {
                if let Some(m) = st_mut(value, 0x18) {
                    m.insert(0, Value::int(extra));
                }
            }
            if let Some(seeds) = crate::stats::seeds_of(i).filter(|v| !v.is_empty()) {
                if let Value::Struct(m) = value {
                    if let Some(Value::Struct(inst)) = m.get_mut(&items::ITEM_INSTANCE) {
                        inst.insert(0x46, seeds_value(&seeds));
                    }
                }
            }
        }
    }
    // weapon_level
    if f.on("weapon_level") {
        for (iid, value) in out.iter_mut() {
            let i = info(s, *iid);
            if !info_slot(i).is_some_and(|x| WEAPON_SLOTS.contains(&x))
                || !matches!(value, Value::Struct(_))
            {
                continue;
            }
            let q = weapon_layer_level(f, s, *iid, opts, || core_level(*iid));
            let has8 = matches!(value, Value::Struct(m) if matches!(m.get(&0x18), Some(Value::Struct(x)) if x.contains_key(&8)));
            if q != 0 && !has8 {
                if let Some(m) = st_mut(value, 0x18) {
                    m.insert(8, Value::int(q));
                }
            }
            if i.and_then(|i| i.get("ilvl")).is_some_and(|v| !v.is_null()) {
                if let Some(m) = st_mut(value, 0x18) {
                    m.entry(0).or_insert(Value::int(0));
                }
            }
        }
    }
    // weapon_rolls
    if f.on("weapon_rolls") {
        for (iid, value) in out.iter_mut() {
            let r = rolled(f, info(s, *iid)).or_else(|| rolled(f, vault_record(inv, *iid)));
            let Some((_row, steps)) = r else { continue };
            if let Some(flags) = inst_flags(value) {
                for (n, step) in steps {
                    if flags
                        .get(&(n as u32))
                        .is_some_and(|v| !matches!(v, Value::Int(0)))
                    {
                        flags.insert(n as u32, Value::int(step + 1));
                    }
                }
            }
        }
    }
    // armour_rolls (its migrate ran before the chain: crate::econ::item_values)
    if f.on("armour_rolls") {
        for (iid, value) in out.iter_mut() {
            let i = info(s, *iid).or_else(|| vault_record(inv, *iid));
            let Some((_row, steps)) = ar_rolled(f, i) else {
                continue;
            };
            let seeds = crate::stats::seeds_of(i).unwrap_or_default();
            let Value::Struct(m) = value else { continue };
            let Some(Value::Struct(inst)) = m.get_mut(&items::ITEM_INSTANCE) else {
                continue;
            };
            let Some(Value::Struct(flags)) = inst.get_mut(&0x22) else {
                continue;
            };
            for (n, step) in steps {
                if flags
                    .get(&(n as u32))
                    .is_some_and(|v| !matches!(v, Value::Int(0)))
                {
                    flags.insert(n as u32, Value::int(step + 1));
                }
            }
            inst.insert(0x46, seeds_value(&seeds));
        }
    }
    // raid_light
    if f.on("raid_light") {
        let mut index_of: BTreeMap<u64, i64> = items::slots(s)
            .values()
            .filter(|e| e.iid != 0)
            .map(|e| (e.iid, e.index))
            .collect();
        index_of.extend(
            items::account_slots(inv)
                .values()
                .filter(|e| e.iid != 0)
                .map(|e| (e.iid, e.index)),
        );
        for (iid, value) in out.iter_mut() {
            let i = info(s, *iid)
                .or_else(|| vault_record(inv, *iid))
                .cloned()
                .unwrap_or_default();
            let Some(n) = light_node_of(f, &i, index_of.get(iid).copied(), opts) else {
                continue;
            };
            if let Some(flags) = inst_flags(value) {
                if flags
                    .get(&(n as u32))
                    .is_some_and(|v| !matches!(v, Value::Int(0)))
                {
                    flags.insert(n as u32, Value::int(0));
                }
            }
        }
    }
    // gear_sync
    if f.on("gear_sync") {
        let held: BTreeMap<u64, i64> = items::slots(s)
            .values()
            .filter(|e| e.iid != 0 && gear_kind(info(s, e.iid)).is_some())
            .map(|e| (e.iid, e.index))
            .collect();
        if f.on("gear_bands") {
            for (iid, value) in out.iter_mut() {
                if let Some(&index) = held.get(iid) {
                    let q = crate::econ::item_level_of(s, *iid, Some(index), opts);
                    if q != 0 {
                        if let Some(m) = st_mut(value, 0x18) {
                            m.insert(8, Value::int(q));
                        }
                    }
                }
            }
        }
        let vault: BTreeMap<u64, i64> = items::account_slots(inv)
            .values()
            .filter(|e| e.iid != 0)
            .map(|e| (e.iid, e.index))
            .collect();
        if !vault.is_empty() {
            let view = vault_view(s, inv);
            for (iid, value) in out.iter_mut() {
                let Some(&index) = vault.get(iid) else {
                    continue;
                };
                if held.contains_key(iid) {
                    continue;
                }
                let i = info(&view, *iid).cloned();
                if gear_kind(i.as_ref()).is_none() {
                    continue;
                }
                let q = crate::econ::item_level_of(&view, *iid, Some(index), opts);
                let xx = x18(&view, i.as_ref(), opts);
                if q != 0 {
                    if let Some(m) = st_mut(value, 0x18) {
                        m.insert(8, Value::int(q));
                    }
                }
                if i.as_ref()
                    .and_then(|i| i.get("ilvl"))
                    .is_some_and(|v| !v.is_null())
                    || xx != 0
                {
                    if let Some(m) = st_mut(value, 0x18) {
                        m.insert(0, Value::int(xx));
                    }
                }
            }
        }
    }
    let _ = cat;
}

/// fr2 _vault_view: a character state whose item_info is the account's vault records.
pub fn vault_view(s: &Map<String, Json>, inv: &Map<String, Json>) -> Map<String, Json> {
    let mut view = s.clone();
    view.insert(
        "item_info".into(),
        inv.get("item_info").cloned().unwrap_or_else(|| json!({})),
    );
    view.insert(
        "slots".into(),
        inv.get("slots").cloned().unwrap_or_else(|| json!({})),
    );
    view.insert("equipped".into(), json!({}));
    view
}

/// fr2 light's _character_stats layer (Light = the sum of the worn armour's Light, client stat totals only).
pub fn light_totals(s: &Map<String, Json>, out: &mut BTreeMap<i64, i64>, opts: &ItemOptions) {
    if s.get("stats").is_some_and(crate::config::truthy)
        || !opts.stat_totals_client
        || opts.stat_tables.is_none()
    {
        return;
    }
    let index_of: BTreeMap<u64, i64> = items::slots(s)
        .values()
        .filter(|e| e.iid != 0)
        .map(|e| (e.iid, e.index))
        .collect();
    let mut total = 0;
    for (slot, iid) in items::equipped(s) {
        if [1, 2, 3, 4].contains(&slot) {
            if let Some(&index) = index_of.get(&iid) {
                total += crate::stats::item_stat_values(s, iid, index, &[0], opts)
                    .get(&0)
                    .copied()
                    .unwrap_or(0);
            }
        }
    }
    if total > 0 {
        out.insert(0, total);
        let keep: BTreeMap<i64, i64> = out.iter().take(16).map(|(k, v)| (*k, *v)).collect();
        *out = keep;
    }
}

/// fr2 defrow (NOTES_DEFROW): the weapon rows before the refresh.
pub fn defrow_before(s: &Map<String, Json>) -> BTreeMap<u64, (i64, i64)> {
    let mut out = BTreeMap::new();
    for e in items::slots(s).values().filter(|e| e.iid != 0) {
        let i = info(s, e.iid);
        if let (Some(row), Some(slot)) = (
            i.and_then(|i| i.get("build"))
                .and_then(|b| b.get("grid_row"))
                .and_then(int_of),
            info_slot(i),
        ) {
            if WEAPON_SLOTS.contains(&slot) {
                out.insert(e.iid, (e.index, row));
            }
        }
    }
    out
}

/// fr2 defrow after the refresh: a weapon whose row changed drops its old row's node choices.
pub fn defrow_after(
    s: &mut Map<String, Json>,
    before: &BTreeMap<u64, (i64, i64)>,
    cat: &Catalog,
    opts: &ItemOptions,
) -> Vec<Json> {
    let mut moved = Vec::new();
    for (iid, (index, old)) in before {
        let Some(new) = info(s, *iid)
            .and_then(|i| i.get("build"))
            .and_then(|b| b.get("grid_row"))
            .and_then(int_of)
        else {
            continue;
        };
        if new == *old {
            continue;
        }
        let slot = info_slot(info(s, *iid));
        let extras = crate::gear::item_extras(cat, *index, slot, opts);
        let i = nodes::item_info_mut(s, *iid);
        let dropped: Vec<String> = ["nodes", "node_steps", "earned", "paid"]
            .iter()
            .filter(|k| i.remove(**k).is_some())
            .map(|k| k.to_string())
            .collect();
        for key in ["build", "perks"] {
            if let Some(v) = extras.get(key) {
                i.insert(key.into(), v.clone());
            }
        }
        moved.push(json!({"index": index, "instance_id": format!("0x{iid:016X}"), "from_row": old, "to_row": new, "choices_dropped": dropped}));
    }
    moved
}
