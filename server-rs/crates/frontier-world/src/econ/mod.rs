//! The XeniaDestiny economy stack on the item layer (X2, wave 3). The Python handlers wrap sre_server.items / worldserver.Engine
//! functions at install (bap_x360.handle: content, M5, Earth, FR3, xdr_handlers_early, Crucible, FR5, FR2, FR7, xdr_handlers); the
//! wrappers' order is fixed by that install order and by each handler's own order. Here every wrapped function has ONE entry point
//! below that runs the ported layers in that order, each gated by the same settings the Python reads (which handler files the
//! xdr_handlers lists name, xdr_fr2_overlay, the handlers' xdr_* configs). Settings without the handlers = the core behaviour.
//!
//! Wrapper order (outermost first), established from the install sequence of the prod composition:
//!   items.add_item        progression (earn_item) > fr2 engram_room > fr2 ilvl (_stamp) > core
//!   items.item_level_of   fr2 gear_bands > fr2 weapon_level > fr2 ilvl > core
//!   items.item_values     progression (sc_xp) > fr2 gear_sync > raid_light > armour_rolls (migrate first) > weapon_rolls >
//!                         weapon_level > ilvl > core
//!   items.refresh_extras  default_shader (pre) > raid_gear restamp (pre) > progression (post) > econ_vendor engram migrate (pre) >
//!                         fr2 defrow (pre + post) > raid_light restamp (pre) > armour_rolls mark (pre) > weapon_rolls variants
//!                         (post) > vendor_stage restamp (pre) > core
//!   items._character_stats  fr2 light > core; then custom_items.merge_stats
//!   items._weapon_perks   progression bonus_perks > fr2 weapon_rolls > core; then custom_items.merge_weapon_perks
//!   items._weapon_stats   fr2 weapon_rolls > core; then custom_items.merge_weapon_stats
//!   items.character_perks progression subclass_perks > fr2 armour_rolls > core (with custom_items.merge_char_perks)
//!   custom_items.ability_words  progression gear_words > core
//!   items.peer_character_value  progression gear_words (the 32 words in full) > core
//!   Engine._character_value     tower vendor seed > core
//!   Engine._subclass_grant      progression (replaces the stock grant)
//!   items.add_stack       econ_vendor stack caps > core

pub mod custom;
pub mod fr2;
pub mod income;
pub mod progression;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use frontier_codec::Value;
use serde_json::{json, Map, Value as Json};

use crate::catalog::Catalog;
use crate::config::int_of;
use crate::gear::{AddItem, BUCKET_FULL};
use crate::items::{self, ItemOptions};
use crate::pyrandom::PyRandom;

/// The default shader handler (SHADER-0, default_shader_x360.py).
#[derive(Debug, Clone)]
pub struct DefaultShader {
    pub enabled: bool,
    pub equip_if_empty: bool,
    pub keep: bool,
}

/// What the economy handlers of the settings installed.
#[derive(Debug)]
pub struct Econ {
    pub fr2: Option<fr2::Fr2>,
    pub progression: Option<progression::Progression>,
    pub default_shader: Option<DefaultShader>,
    /// raid_gear's "restamp" spec (RAID3-G)
    pub raid_gear_restamp: Option<Json>,
    /// tower_x360 weekly vendor seed: the board's seeds (server/tower/board_seeds.json)
    pub tower_seeds: Option<Vec<u32>>,
    /// econ_vendor_x360 installed (stack caps, the engram migrate)
    pub econ_vendor: bool,
    pub engram_migrate: bool,
    /// postmaster_x360 "first": the LOST ITEMS bucket the vault overflows try first
    pub postmaster_first: Option<i64>,
    /// postmaster_x360 `_tell`: the SENT TO THE POSTMASTER notice's ttl_s (None: "notice" false)
    pub postmaster_notice_ttl: Option<f64>,
    pub custom: custom::CustomItems,
    /// fr2 STATE["rng"]: random.Random(xdr_fr2_seed), else unseeded (as the Python)
    pub rng: Mutex<PyRandom>,
    /// definition index -> tier (lower case), for fr2 _tier_of without a catalog at hand
    pub tiers: BTreeMap<i64, String>,
    /// the handler files the settings name (xdr_handlers_early + xdr_handlers)
    pub handlers: Vec<String>,
    /// m4_earth_x360 "progress" (xdr_earth_overlay): xdr_earth_progress ("story" | "all" | [activity index])
    pub earth_progress: Option<Json>,
    /// xp_rate_x360 (REL2-X): the rate on earned character XP (None = off or 1.0)
    pub xp_rate: Option<f64>,
    /// econ_income_x360 (EC7a)
    pub income: Option<income::Income>,
    /// fireteam_x360 open_slots: the fireteam size (family 2's open slots follow the instance's members)
    pub fireteam_size: Option<i64>,
    /// postmaster_x360 "claim": (the Postmaster's vendor row, its transfer list) - a 405 from that row is the vault's move
    pub postmaster_claim: Option<(i64, Json)>,
    /// X2b: ws_vendor_file (items.vendors_for)
    pub vendors: crate::vendor::VendorFile,
    /// X2b: econ_vendor_x360's purchase rules (None = the handler is not listed)
    pub vendor_rules: Option<crate::vendor::VendorRules>,
    /// X2b: the decrypt's pools (fr2 tiered_decrypt) and the arsenal (items.decrypt_reward)
    pub decrypt: crate::vendor::Decrypt,
    /// X2b: bounties.py (ws_bounties_file) + tower_x360's quest engine
    pub bounties: Option<crate::bounties::Bounties>,
    /// X2b: missive_drop_x360 (xdr_missive_drop)
    pub missive: Option<MissiveDrop>,
}

/// missive_drop_x360 config_of.
#[derive(Debug, Clone)]
pub struct MissiveDrop {
    pub chance: f64,
    pub tables: Vec<String>,
    pub once_s: f64,
    /// X8 (C-X6b-2): `notice` (default true), `title` / `sub` (DEFAULTS laid under the setting; `cfg.get(..) or ...`)
    pub notice: bool,
    pub title: String,
    pub sub: String,
}

/// missive_drop_x360 DEFAULTS title / sub
pub const MISSIVE_TITLE: &str = "VANGUARD MENTOR MISSIVE";
pub const MISSIVE_SUB: &str =
    "A rare find. Bring it to Xander 99-40 in the Tower to choose an exotic quest.";

impl Default for Econ {
    fn default() -> Self {
        Econ {
            fr2: None,
            progression: None,
            default_shader: None,
            raid_gear_restamp: None,
            tower_seeds: None,
            econ_vendor: false,
            engram_migrate: false,
            postmaster_first: None,
            postmaster_notice_ttl: None,
            custom: custom::CustomItems::default(),
            rng: Mutex::new(PyRandom::unseeded()),
            tiers: BTreeMap::new(),
            handlers: Vec::new(),
            earth_progress: None,
            xp_rate: None,
            income: None,
            fireteam_size: None,
            postmaster_claim: None,
            vendors: Default::default(),
            vendor_rules: None,
            decrypt: Default::default(),
            bounties: None,
            missive: None,
        }
    }
}

/// XeniaDestiny/ next to destiny_re/.
pub fn xd_root(content_root: &Path) -> PathBuf {
    content_root
        .parent()
        .unwrap_or(content_root)
        .join("XeniaDestiny")
}

fn handler_list(settings: &Map<String, Json>) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["xdr_handlers_early", "xdr_handlers"] {
        if let Some(a) = settings.get(key).and_then(Json::as_array) {
            out.extend(
                a.iter()
                    .filter_map(Json::as_str)
                    .map(|n| n.rsplit('/').next().unwrap_or(n).to_string()),
            );
        }
    }
    out
}

impl Econ {
    /// Built once per settings (Rules::new), after the catalog: the handlers' configs and data files; FR2 and cosmo_roam add to
    /// the catalog, raid_gear's lens edits the stat tables.
    pub fn load(
        settings: &Map<String, Json>,
        cfg: &crate::config::WsConfig,
        content_root: &Path,
        cat: &mut Catalog,
        stat_tables: &mut Option<std::sync::Arc<Json>>,
    ) -> (Econ, Vec<String>) {
        let xd = xd_root(content_root);
        let mut e = Econ {
            handlers: handler_list(settings),
            ..Default::default()
        };
        let mut problems = Vec::new();
        let has = |name: &str| e.handlers.iter().any(|h| h == name);
        // cosmo_roam (an early handler: its catalog_for is inside FR2's): the P3 items file
        if has("cosmo_roam_x360.py") {
            if let Some(p) = settings
                .get("xdr_cosmo")
                .and_then(|c| c.get("items"))
                .and_then(Json::as_str)
            {
                let path = if Path::new(p).exists() {
                    PathBuf::from(p)
                } else {
                    xd.join("server/scenarios_roam/items_roam.json")
                };
                match std::fs::read(&path)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Json>(&b).ok())
                {
                    Some(doc) => {
                        for (k, v) in doc
                            .get("items")
                            .and_then(Json::as_object)
                            .cloned()
                            .unwrap_or_default()
                        {
                            if let (Ok(index), Some(o)) = (k.parse::<i64>(), v.as_object()) {
                                if let std::collections::btree_map::Entry::Vacant(slot) =
                                    cat.items.entry(index)
                                {
                                    let mut m = o.clone();
                                    m.insert("p3".into(), json!(true));
                                    m.insert("pattern_source".into(), json!("P3 items_roam.json: the definition's equip block (item_table_x360.tsv)"));
                                    slot.insert(Json::Object(m));
                                }
                            }
                        }
                    }
                    None => {
                        problems.push(format!("cosmo_roam catalog: {} unreadable", path.display()))
                    }
                }
            }
        }
        e.fr2 = fr2::Fr2::load(settings, &xd, cat);
        if let Some(f) = &e.fr2 {
            problems.extend(f.problems.iter().cloned());
            if let Some(seed) = settings.get("xdr_fr2_seed").and_then(int_of) {
                e.rng = Mutex::new(PyRandom::new(i128::from(seed)));
            }
        }
        if has("econ_vendor_x360.py") {
            e.econ_vendor = true;
            e.engram_migrate = settings.get("xdr_engram_migrate") != Some(&Json::Bool(false));
        }
        if has("progression_x360.py") {
            e.progression = Some(progression::Progression::load(settings, &xd));
        }
        if has("postmaster_x360.py") {
            let pm = settings
                .get("xdr_postmaster")
                .cloned()
                .unwrap_or(Json::Null);
            let features: Vec<String> = pm
                .get("features")
                .and_then(Json::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Json::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_else(|| vec!["lost_items".into(), "claim".into(), "first".into()]);
            if features.iter().any(|f| f == "claim") {
                let transfer = pm
                    .get("transfer")
                    .cloned()
                    .unwrap_or_else(|| json!({"16": -1, "20": -1, "21": -1}));
                e.postmaster_claim =
                    Some((pm.get("vendor").and_then(int_of).unwrap_or(21), transfer));
            }
            if features.iter().any(|f| f == "first") {
                e.postmaster_first = Some(pm.get("lost_bucket").and_then(int_of).unwrap_or(20));
            }
            if pm.get("notice").is_none_or(crate::config::truthy) {
                e.postmaster_notice_ttl =
                    Some(pm.get("notice_ttl_s").and_then(Json::as_f64).unwrap_or(6.0));
            }
        }
        if has("raid_gear_x360.py") {
            if let Some(rg) = settings
                .get("xdr_raid_gear")
                .filter(|v| v.is_object() && v.get("enabled") != Some(&Json::Bool(false)))
            {
                if let (Some(lens), Some(t)) = (
                    rg.get("lens").filter(|l| l.is_object()),
                    stat_tables.as_mut(),
                ) {
                    patch_lens(std::sync::Arc::make_mut(t), lens);
                }
                e.raid_gear_restamp = rg
                    .get("restamp")
                    .filter(|r| crate::config::truthy(r))
                    .cloned();
            }
        }
        if has("tower_x360.py")
            && settings
                .get("xdr_tower_vendor_seed")
                .and_then(Json::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("weekly"))
        {
            let path = settings
                .get("xdr_tower_board_file")
                .and_then(Json::as_str)
                .map(PathBuf::from)
                .unwrap_or_else(|| xd.join("server/tower/board_seeds.json"));
            match std::fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<Json>(&b).ok())
            {
                Some(doc) => {
                    let seeds: Vec<u32> = doc
                        .get("seeds")
                        .and_then(Json::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(int_of)
                                .map(|s| (s & 0xFFFF_FFFF) as u32)
                                .collect()
                        })
                        .unwrap_or_default();
                    if !seeds.is_empty() {
                        e.tower_seeds = Some(seeds);
                    }
                }
                None => problems.push(format!("tower board {} unreadable", path.display())),
            }
        }
        if has("default_shader_x360.py") {
            let mut d = DefaultShader {
                enabled: true,
                equip_if_empty: true,
                keep: true,
            };
            match settings.get("xdr_default_shader") {
                Some(Json::Object(m)) => {
                    for (k, v) in m {
                        if v.is_null() {
                            continue;
                        }
                        let b = crate::config::truthy(v);
                        match k.as_str() {
                            "enabled" => d.enabled = b,
                            "equip_if_empty" => d.equip_if_empty = b,
                            "keep" => d.keep = b,
                            _ => {}
                        }
                    }
                }
                Some(Json::Bool(false)) => d.enabled = false,
                _ => {}
            }
            e.default_shader = Some(d);
        }
        if settings
            .get("xdr_earth_overlay")
            .and_then(Json::as_array)
            .is_some_and(|a| a.iter().any(|f| f.as_str() == Some("progress")))
        {
            let v = settings
                .get("xdr_earth_progress")
                .cloned()
                .unwrap_or_else(|| json!("story"));
            e.earth_progress = Some(match &v {
                Json::String(t) if t == "all" || t == "story" => v.clone(),
                Json::Array(_) => v.clone(),
                _ => json!("story"),
            });
        }
        if has("xp_rate_x360.py") {
            if let Some(x) = settings
                .get("xdr_xp_rate")
                .filter(|x| x.get("enabled").is_some_and(crate::config::truthy))
            {
                let rate = x.get("character").and_then(Json::as_f64).unwrap_or(1.0);
                if (0.0..=10.0).contains(&rate) && rate != 1.0 {
                    e.xp_rate = Some(rate);
                } else if !(0.0..=10.0).contains(&rate) {
                    problems.push("xdr_xp_rate.character must be 0..10 (grants untouched)".into());
                }
            }
        }
        if has("fireteam_x360.py") {
            let ft = settings.get("xdr_fireteam").cloned().unwrap_or(Json::Null);
            if ft.is_object()
                && ft.get("open_slots") != Some(&Json::Bool(false))
                && ft.get("enabled") != Some(&Json::Bool(false))
            {
                e.fireteam_size = Some(ft.get("size").and_then(int_of).unwrap_or(8));
            }
        }
        if has("econ_income_x360.py") {
            match income::Income::load(settings, &xd) {
                Some(Ok(i)) => e.income = Some(i),
                Some(Err(x)) => problems.push(x),
                None => {}
            }
        }
        e.custom = custom::CustomItems::load(cfg, content_root);
        // X2b: bounties.prepare registers its rows first (the first request's catalog), then econ_vendor's VB1 fill (the purchases')
        e.bounties = crate::bounties::Bounties::load(
            cfg,
            settings,
            content_root,
            &e.handlers,
            cat,
            &mut problems,
        );
        e.vendors = crate::vendor::VendorFile::load(cfg, content_root);
        if has("missive_drop_x360.py") {
            if let Some(raw) = settings
                .get("xdr_missive_drop")
                .filter(|v| v.is_object() && v.get("enabled") != Some(&Json::Bool(false)))
            {
                e.missive = Some(MissiveDrop {
                    chance: raw.get("chance").and_then(Json::as_f64).unwrap_or(5.0),
                    tables: raw
                        .get("tables")
                        .and_then(Json::as_array)
                        .map(|a| {
                            a.iter()
                                .map(|t| t.as_str().map_or(t.to_string(), str::to_string))
                                .collect()
                        })
                        .unwrap_or_else(|| {
                            [
                                "cosmo_boss_array",
                                "cosmo_boss_crota",
                                "cosmo_boss_rasputin",
                                "raid_crota",
                            ]
                            .map(String::from)
                            .to_vec()
                        }),
                    once_s: raw.get("once_s").and_then(Json::as_f64).unwrap_or(600.0),
                    notice: raw.get("notice").is_none_or(crate::config::truthy),
                    // `str(cfg.get("title") or DEFAULTS["title"])`, `str(cfg.get("sub") or "")` over DEFAULTS
                    title: match raw.get("title") {
                        Some(v) if crate::config::truthy(v) => {
                            v.as_str().map_or(v.to_string(), str::to_string)
                        }
                        _ => MISSIVE_TITLE.to_string(),
                    },
                    sub: match raw.get("sub") {
                        None => MISSIVE_SUB.to_string(),
                        Some(v) if crate::config::truthy(v) => {
                            v.as_str().map_or(v.to_string(), str::to_string)
                        }
                        Some(_) => String::new(),
                    },
                });
            }
        }
        e.decrypt = crate::vendor::Decrypt::load(settings, cfg, content_root, e.fr2.as_ref());
        if e.econ_vendor {
            e.vendor_rules = Some(crate::vendor::VendorRules::load(settings, &xd));
            crate::vendor::fill_catalog(cat, &e.vendors, &xd);
        }
        e.tiers = cat
            .items
            .iter()
            .filter_map(|(i, v)| Some((*i, v.get("tier")?.as_str()?.to_lowercase())))
            .filter(|(_, t)| !t.is_empty())
            .collect();
        (e, problems)
    }

    /// m4_earth unlock_flags: the character flags the Earth story progress adds (39 after Restoration, 41 after the Warmind;
    /// "all": 38-41).
    pub fn earth_flags(&self, c: &Map<String, Json>) -> BTreeMap<i64, i64> {
        let Some(mode) = self.earth_progress.as_ref() else {
            return BTreeMap::new();
        };
        if mode.as_str() == Some("all") {
            return [(38, 2), (39, 2), (40, 2), (41, 2)].into_iter().collect();
        }
        let mut done: std::collections::BTreeSet<i64> = c
            .get("completed")
            .and_then(Json::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|e| e.get("index").and_then(Json::as_i64))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(a) = mode.as_array() {
            done.extend(a.iter().filter_map(int_of));
        }
        let mut out = BTreeMap::new();
        if done.contains(&128) || done.contains(&129) {
            out.insert(39, 2);
        }
        if done.contains(&139) || done.contains(&140) {
            out.insert(41, 2);
        }
        out
    }

    pub fn fr2_on(&self, feature: &str) -> bool {
        self.fr2.as_ref().is_some_and(|f| f.on(feature))
    }

    /// tower_board.Board.seed_at: the week's seed (weeks since Tuesday 17:00 UTC 1970-01-06).
    pub fn weekly_seed(&self, now: i64) -> Option<u32> {
        let seeds = self.tower_seeds.as_ref()?;
        let week0 = 5 * 86_400 + 17 * 3_600;
        let idx = (now - week0).div_euclid(7 * 86_400);
        Some(seeds[idx.rem_euclid(seeds.len() as i64) as usize])
    }
}

/// raid_gear patch_tables: the 'lens' edits on the stat tables (Light -> Defense on the listed definitions; the stat-roll
/// node records of the listed grids at the legendary factors).
fn patch_lens(t: &mut Json, lens: &Json) {
    let rev = lens
        .get("rev")
        .and_then(Json::as_str)
        .unwrap_or("1")
        .to_string();
    if t.get("_xdr_raid_gear").and_then(Json::as_str) == Some(rev.as_str()) {
        return;
    }
    for idx in lens
        .get("defense")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let Some(i) = int_of(&idx) else { continue };
        if let Some(st) = t
            .get_mut("items")
            .and_then(|m| m.get_mut(i.to_string()))
            .and_then(|d| d.get_mut("stats"))
            .and_then(Json::as_array_mut)
        {
            for pair in st.iter_mut() {
                if pair.get(0).and_then(int_of) == Some(0) {
                    pair[0] = json!(1);
                }
            }
        }
    }
    let factors: BTreeMap<usize, (f64, f64)> = lens
        .get("factors")
        .and_then(Json::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| {
                    Some((
                        k.parse().ok()?,
                        (
                            crate::stats::f32r(v.get(0)?.as_f64()?),
                            crate::stats::f32r(v.get(1)?.as_f64()?),
                        ),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    for (row, node) in lens
        .get("grids")
        .and_then(Json::as_object)
        .cloned()
        .unwrap_or_default()
    {
        let Some(node) = int_of(&node) else { continue };
        if factors.is_empty() {
            continue;
        }
        let Some(steps) = t
            .get_mut("grids")
            .and_then(|g| g.get_mut(&row))
            .and_then(|r| r.get_mut(node.to_string()))
            .and_then(|n| n.get_mut("steps"))
            .and_then(Json::as_array_mut)
        else {
            continue;
        };
        for step in steps.iter_mut() {
            let Some(recs) = step.get_mut(1).and_then(Json::as_array_mut) else {
                continue;
            };
            let Some((lo, hi)) = factors.get(&recs.len()).copied() else {
                continue;
            };
            for r in recs.iter_mut() {
                if matches!(r.get(3).and_then(int_of), Some(5..=7)) {
                    r[1] = json!(lo);
                    r[2] = json!(hi);
                }
            }
        }
    }
    t["_xdr_raid_gear"] = json!(rev);
}

// ---- items.add_item -------------------------------------------------------------------------------------------------------

fn ilvl_add(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    index: i64,
    args: &AddItem,
    opts: &ItemOptions,
) -> Result<(items::Changes, Map<String, Json>), String> {
    let (ch, note) = crate::gear::add_item_core(c, inv, cat, index, args, opts)?;
    if let Some(f) = opts.econ.fr2.as_ref().filter(|f| f.on("ilvl")) {
        let ctx = fr2::StampCtx {
            stage: args.stage.clone(),
            purchase: args.purchase,
        };
        let mut notes = Vec::new();
        fr2::stamp(f, c, cat, index, &note, &ctx, opts, &mut notes);
    }
    Ok((ch, note))
}

/// items.add_item through the prod wrappers (progression > fr2 engram_room > fr2 ilvl > core).
pub fn add_item(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    index: i64,
    args: &AddItem,
    opts: &ItemOptions,
) -> Result<(items::Changes, Map<String, Json>), String> {
    let res = match ilvl_add(c, inv, cat, index, args, opts) {
        Err(e)
            if e.contains(BUCKET_FULL)
                && opts.econ.fr2_on("engram_room")
                && args.slot.is_none()
                && !args.to_account
                && !matches!(args.bucket, Some(fr2::VAULT_ARMOUR | fr2::VAULT_WEAPON)) =>
        {
            let slot = cat
                .item_get(index, "equip_slot")
                .and_then(int_of)
                .or_else(|| {
                    cat.item_get(index, "engram")
                        .filter(|v| crate::config::truthy(v))?;
                    let kind = cat.item_get(index, "engram_kind").and_then(Json::as_str)?;
                    Some(match kind {
                        "helmet" => 1,
                        "gauntlets" => 2,
                        "chest" => 3,
                        "legs" => 4,
                        "class" => 5,
                        "primary" => 6,
                        "special" => 7,
                        "heavy" => 8,
                        _ => return None,
                    })
                });
            let Some(slot) = slot else { return Err(e) };
            let vault = if slot <= 5 {
                fr2::VAULT_ARMOUR
            } else {
                fr2::VAULT_WEAPON
            };
            let mut r = None;
            if let Some(pm) = opts.econ.postmaster_first {
                let a = AddItem {
                    bucket: Some(pm),
                    equip_if_empty: false,
                    equip: false,
                    ..args.clone()
                };
                if let Ok((ch, mut note)) = ilvl_add(c, inv, cat, index, &a, opts) {
                    note.insert("overflow".into(), json!(format!("postmaster {pm}")));
                    note.insert(
                        "postmaster".into(),
                        json!(format!("lost items (bucket {pm})")),
                    );
                    // postmaster_x360 First.sent -> _tell (Y10, AUDIT_A1 #11)
                    if let Some(ttl) = opts.econ.postmaster_notice_ttl {
                        let name = cat
                            .item_get(index, "name")
                            .and_then(Json::as_str)
                            .filter(|n| !n.is_empty())
                            .unwrap_or("AN ITEM")
                            .to_uppercase();
                        queue_notice(QueuedNotice {
                            character_id: crate::model::char_id(c),
                            nid: "postmaster".into(),
                            title: "SENT TO THE POSTMASTER".into(),
                            sub: format!("{name} - THE TOWER"),
                            ttl_s: ttl,
                            delay_s: 0.0,
                        });
                    }
                    r = Some((ch, note));
                }
            }
            match r {
                Some(r) => Ok(r),
                None => {
                    let a = AddItem {
                        bucket: Some(vault),
                        equip_if_empty: false,
                        equip: false,
                        ..args.clone()
                    };
                    match ilvl_add(c, inv, cat, index, &a, opts) {
                        Ok((ch, mut note)) => {
                            note.insert("overflow".into(), json!(format!("vault {vault}")));
                            Ok((ch, note))
                        }
                        Err(_) => Err(e),
                    }
                }
            }
        }
        other => other,
    }?;
    if let Some(p) = opts.econ.progression.as_ref() {
        let mut log = Vec::new();
        progression::after_add_item(p, c, cat, index, &res.1, opts, &mut log);
    }
    Ok(res)
}

/// items.add_stack through econ_vendor's stack caps (VB2): a capped stack fills its stacks below the cap, then free slots.
#[allow(clippy::too_many_arguments)]
pub fn add_stack(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    index: i64,
    quantity: i64,
    bucket: Option<i64>,
    slot: Option<(i64, bool)>,
    opts: &ItemOptions,
) -> Result<(items::Changes, Map<String, Json>), String> {
    let cap = if opts.econ.econ_vendor {
        stack_cap(index)
    } else {
        None
    };
    let Some(per) = cap.filter(|_| quantity > 0 && slot.is_none()) else {
        return crate::gear::add_stack(c, inv, cat, index, quantity, bucket, slot);
    };
    let Some(b) = bucket
        .or_else(|| cat.item_get(index, "bucket").and_then(int_of))
        .filter(|b| cat.buckets.contains_key(b))
    else {
        return crate::gear::add_stack(c, inv, cat, index, quantity, bucket, slot);
    };
    let (first, count, scope) = cat.buckets[&b];
    let to_account = scope == 1;
    let have = if to_account {
        items::account_slots(inv)
    } else {
        items::state_mut(c, true)
            .map(|s| items::slots(s))
            .unwrap_or_default()
    };
    let mut rooms: Vec<(i64, i64)> = (first..first + count)
        .filter_map(|s| {
            have.get(&s)
                .filter(|e| e.index == index && e.iid == 0)
                .map(|e| (s, (per - e.quantity).max(0)))
        })
        .filter(|r| r.1 > 0)
        .collect();
    rooms.extend(
        (first..first + count)
            .filter(|s| !have.contains_key(s))
            .map(|s| (s, per)),
    );
    let mut ch = items::Changes::default();
    let (mut used, mut left) = (Vec::new(), quantity);
    for (s, room) in rooms {
        if left <= 0 {
            break;
        }
        let n = left.min(room);
        let (d, _n) = crate::gear::add_stack(c, inv, cat, index, n, None, Some((s, to_account)))?;
        ch.merge(d);
        used.push(s);
        left -= n;
    }
    let mut note = Map::new();
    note.insert("index".into(), json!(index));
    note.insert("slot".into(), json!(used.first()));
    if to_account {
        note.insert("account".into(), json!(true));
    }
    note.insert("quantity".into(), json!(quantity - left));
    note.insert(
        "total".into(),
        json!(crate::gear::stack_total(c, inv, index)),
    );
    if used.len() > 1 {
        note.insert("slots".into(), json!(used));
    }
    if left > 0 {
        note.insert(
            "clamped".into(),
            json!({"asked": quantity, "kept": quantity - left, "lost": left, "cap": per}),
        );
        // econ_vendor `_cap_notice`: noted here (add_stack has no notice channel), turned into the notice by the player actor
        let cid = c.get("id").and_then(Json::as_u64).unwrap_or(0);
        CLAMPS.with(|q| q.borrow_mut().push((cid, index, left, per)));
    }
    Ok((ch, note))
}

thread_local! {
    /// VB2 clamps on this thread since the last [`take_clamps`]: (character id, index, lost, cap). A PlayerActor's work runs on
    /// one thread per message, so the actor drains them right after (crate::actor publish_session).
    static CLAMPS: std::cell::RefCell<Vec<(u64, i64, i64, i64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The clamps noted on this thread (and forgets them).
pub fn take_clamps() -> Vec<(u64, i64, i64, i64)> {
    CLAMPS.with(|q| std::mem::take(&mut *q.borrow_mut()))
}

/// A handler notice raised where no session is at hand (items / progression code): the player actor turns it into the
/// character's account's notice (Session::cap_notices, crate::actor publish_session). Y10.
#[derive(Clone, Debug, PartialEq)]
pub struct QueuedNotice {
    pub character_id: u64,
    pub nid: String,
    pub title: String,
    pub sub: String,
    pub ttl_s: f64,
    /// shown this much later (progression NOTICE_DELAY_S: after the game's own LEVEL UP banner)
    pub delay_s: f64,
}

thread_local! {
    /// Notices raised on this thread since the last [`take_notices`] (same thread rule as CLAMPS).
    static NOTICES: std::cell::RefCell<Vec<QueuedNotice>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Queues a notice for the actor (see [`QueuedNotice`]).
pub fn queue_notice(n: QueuedNotice) {
    NOTICES.with(|q| q.borrow_mut().push(n));
}

/// The notices queued on this thread (and forgets them).
pub fn take_notices() -> Vec<QueuedNotice> {
    NOTICES.with(|q| std::mem::take(&mut *q.borrow_mut()))
}

/// econ_vendor STACK_CAPS names (the notice's NO ROOM FOR <name>).
pub fn stack_cap_name(index: i64) -> Option<&'static str> {
    Some(match index {
        780 => "Heavy Ammo Synthesis",
        782 => "Ammo Synthesis",
        784 => "Special Ammo Synthesis",
        899 => "Glimmer",
        900 => "Vanguard Marks",
        901 => "Crucible Marks",
        903 => "Strange Coin",
        917 => "Glass Shards",
        1431..=1433 => "Vanguard Mentor Missive",
        1639 => "Spirit Bloom",
        1640 => "Relic Iron",
        1641 => "Helium Filaments",
        1642 => "Spinmetal",
        1649 => "Plasteel Plating",
        1650 => "Sapphire Wire",
        1651 => "Hadronic Essence",
        1652 => "Weapon Parts",
        1653 => "Ascendant Shard",
        1654 => "Ascendant Energy",
        1986 => "Faction Vote",
        1987 => "Warping Claws",
        1988 => "Ancient Recording",
        1989 => "Dead Ghost",
        1990 => "Speaker's Writ",
        1991 => "Graven Codex",
        1992 => "Blade Shards",
        1993 => "Shard of the Shrine",
        1994 => "Arms Requisition",
        1995 => "Goblin's Eye",
        1996 => "Radiolaria",
        1997 => "Archival Files",
        1998 => "Strange Trinket",
        1999 => "Martian Navcore",
        2000 => "Deployment Orders",
        2001 => "Warmind Cell",
        2002 => "Ceremonial Blade",
        2003 => "Crucible Request",
        2004 => "Vex Carapace",
        2005 => "Dark Heart Fragments",
        _ => return None,
    })
}

/// Python `format(n, ",")`
pub fn thousands(n: i64) -> String {
    let d = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

/// econ_vendor `_cap_notice`'s notice: (nid, title, sub, ttl_s)
pub fn cap_notice_text(index: i64, lost: i64, cap: i64) -> (String, String, String, f64) {
    let name = stack_cap_name(index).unwrap_or("?");
    (
        format!("econ_cap_{index}"),
        format!("NO ROOM FOR {}", name.to_uppercase()),
        format!(
            "Stacks hold {} each and there is no free slot. {} was lost.",
            thousands(cap),
            thousands(lost)
        ),
        8.0,
    )
}

/// econ_vendor STACK_CAPS (D14: the manifest maximum of each stack).
pub fn stack_cap(index: i64) -> Option<i64> {
    Some(match index {
        780 | 782 | 784 => 20,
        899 => 25_000,
        900 | 901 | 1639..=1642 => 200,
        903 | 917 | 1649..=1654 => 999_999,
        1431..=1433 | 1987..=2005 => 1,
        1986 => 100,
        _ => return None,
    })
}

// ---- items.add_xp ---------------------------------------------------------------------------------------------------------------

/// The context of an XP grant: inside a loot grant or a bounty turn-in (xp_rate's "earning"), a bounty (fr2 bounty_xp), the
/// per-character fraction carry of xp_rate (process-wide, as the Python's module state).
pub struct XpCtx<'a> {
    pub earning: bool,
    pub bounty: bool,
    pub carry: &'a Mutex<std::collections::HashMap<u64, f64>>,
}

fn sent_pair(s: &Map<String, Json>, iid: u64, index: i64, opts: &ItemOptions) -> (i64, i64) {
    (
        item_level_of(s, iid, Some(index), opts),
        fr2::x18(s, items::item_info(s, iid), opts),
    )
}

/// items.add_xp through the prod wrappers (progression > xp_rate > fr2 gear_sync > weapon_level > level_send > bounty_xp > core).
#[allow(clippy::too_many_arguments)]
pub fn add_xp(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    amount: i64,
    progression: Option<i64>,
    opts: &ItemOptions,
    x: &XpCtx,
    log: &mut Vec<(&'static str, Json)>,
) -> (items::Changes, Map<String, Json>) {
    let econ = &opts.econ;
    let is_level = progression.is_none_or(|p| p == cat.xp_progression);
    let prog = econ
        .progression
        .as_ref()
        .filter(|_| is_level && progression::record(c).is_some());
    let before_exp = progression::experience(c, cat);
    let mut amount = amount;
    if let Some(rate) = econ.xp_rate.filter(|_| x.earning && amount > 0 && is_level) {
        let cid = crate::model::char_id(c);
        let mut carry = x.carry.lock().unwrap_or_else(|p| p.into_inner());
        let total = carry.get(&cid).copied().unwrap_or(0.0) + amount as f64 * rate;
        let whole = (total + 1e-9).trunc();
        carry.insert(cid, total - whole);
        log.push((
            "xp_rate",
            json!({"character_id": cid, "amount": amount, "granted": whole as i64, "rate": rate}),
        ));
        amount = whole as i64;
    }
    let before_state = items::state(c).cloned().unwrap_or_default();
    let f = econ.fr2.as_ref();
    if let Some(f) = f.filter(|f| f.on("bounty_xp") && x.bounty && progression.is_none()) {
        let scale = f
            .cfg
            .get("bounty_xp_scale")
            .and_then(Json::as_f64)
            .unwrap_or(1.0);
        amount = (amount as f64 * scale).round_ties_even() as i64;
    }
    let (mut ch, note) = items::add_xp(c, cat, amount, progression, opts);
    let lb = note.get("level_before").and_then(int_of);
    let la = note.get("level").and_then(int_of);
    if let (Some(f), Some(lb), Some(la)) = (f, lb, la) {
        if lb != la {
            let s = items::state(c).cloned().unwrap_or_default();
            let held: std::collections::BTreeMap<u64, i64> = items::slots(&s)
                .values()
                .filter(|e| e.iid != 0)
                .map(|e| (e.iid, e.index))
                .collect();
            let full = f
                .cfg
                .get("level_send")
                .and_then(|l| l.get("full_from"))
                .and_then(int_of)
                .unwrap_or(20);
            // level_send: stamped armour whose sent level changed
            if f.on("level_send") {
                let already: std::collections::BTreeSet<u64> =
                    ch.items.iter().map(|i| i.0).collect();
                let mut add = Vec::new();
                for (k, v) in s
                    .get("item_info")
                    .and_then(Json::as_object)
                    .cloned()
                    .unwrap_or_default()
                {
                    let Ok(iid) = k.parse::<u64>() else { continue };
                    let Some(stamp) = v.get("ilvl").and_then(int_of) else {
                        continue;
                    };
                    if !held.contains_key(&iid) || already.contains(&iid) {
                        continue;
                    }
                    if !v
                        .get("equip_slot")
                        .and_then(int_of)
                        .is_some_and(|x| items::ARMOUR_SLOTS.contains(&x))
                    {
                        continue;
                    }
                    let old = fr2_sent_at(stamp, fr2::gear_level_value(&s, Some(lb), opts), full);
                    let new = fr2_sent_at(stamp, fr2::gear_level_value(&s, Some(la), opts), full);
                    if old != new {
                        add.push((iid, false));
                    }
                }
                ch.items.extend(add);
            }
            // weapon_level: held weapons whose sent level changed
            if f.on("weapon_level") {
                let already: std::collections::BTreeSet<u64> =
                    ch.items.iter().map(|i| i.0).collect();
                let mut add = Vec::new();
                for iid in held.keys().filter(|i| !already.contains(i)) {
                    let Some(info) = items::item_info(&s, *iid) else {
                        continue;
                    };
                    if !info
                        .get("equip_slot")
                        .and_then(int_of)
                        .is_some_and(|x| items::WEAPON_SLOTS.contains(&x))
                    {
                        continue;
                    }
                    let (old, new) = match info.get("ilvl").and_then(int_of) {
                        Some(stamp) => (
                            if f.on("level_send") {
                                fr2_sent_at(stamp, fr2::gear_level_value(&s, Some(lb), opts), full)
                            } else {
                                stamp
                            },
                            fr2::sent_ilvl(f, &s, info, opts),
                        ),
                        None => (lb, la),
                    };
                    if old.min(fr2::BASE_CAP) != new.min(fr2::BASE_CAP) {
                        add.push((*iid, false));
                    }
                }
                ch.items.extend(add);
            }
            // gear_sync: every held / vault gear item whose sent pair changed
            if f.on("gear_sync") {
                let mut old_state = s.clone();
                old_state.insert("level".into(), json!(lb));
                let _ = &before_state;
                let already: std::collections::BTreeSet<(u64, bool)> =
                    ch.items.iter().copied().collect();
                let gear = |st: &Map<String, Json>, iid: u64| {
                    items::item_info(st, iid)
                        .and_then(|i| i.get("equip_slot"))
                        .and_then(int_of)
                        .is_some_and(|x| {
                            items::WEAPON_SLOTS.contains(&x) || items::ARMOUR_SLOTS.contains(&x)
                        })
                };
                let mut add = Vec::new();
                for (iid, idx) in held.iter().filter(|(i, _)| gear(&s, **i)) {
                    if sent_pair(&old_state, *iid, *idx, opts) != sent_pair(&s, *iid, *idx, opts)
                        && !already.contains(&(*iid, false))
                    {
                        add.push((*iid, false));
                    }
                }
                let view = fr2::vault_view(&s, inv);
                let mut old_view = view.clone();
                old_view.insert("level".into(), json!(lb));
                let mut vault: Vec<(u64, i64)> = items::account_slots(inv)
                    .values()
                    .filter(|e| e.iid != 0)
                    .map(|e| (e.iid, e.index))
                    .collect();
                vault.sort();
                for (iid, idx) in vault {
                    if held.contains_key(&iid) || !gear(&view, iid) {
                        continue;
                    }
                    if sent_pair(&old_view, iid, idx, opts) != sent_pair(&view, iid, idx, opts)
                        && !already.contains(&(iid, true))
                    {
                        add.push((iid, true));
                    }
                }
                ch.items.extend(add);
            }
        }
    }
    if let Some(p) = prog {
        let gain = progression::mapped_pub(progression::experience(c, cat), opts)
            - progression::mapped_pub(before_exp, opts);
        if gain > 0 {
            ch.merge(progression::add_sub_xp(c, cat, gain, opts, log));
        }
        if note.get("level_up").is_some_and(crate::config::truthy) {
            let (d, _g) = progression::grant_second(p, c, inv, cat, opts, log);
            ch.merge(d);
        }
    }
    (ch, note)
}

fn fr2_sent_at(stamp: i64, level: Option<i64>, full_from: i64) -> i64 {
    match level {
        Some(l) if l < full_from => stamp.min(l),
        _ => stamp,
    }
}

/// items.equip_item through fr2 gear_sync: the equipped item's object always goes along; a changed gear level (a custom item's
/// level floor) re-sends every held and vault gear item.
pub fn equip_item(
    c: &mut Map<String, Json>,
    inv: &Map<String, Json>,
    cat: &Catalog,
    iid: u64,
    opts: &ItemOptions,
) -> Result<(items::Changes, Map<String, Json>), String> {
    if !opts.econ.fr2_on("gear_sync") {
        return items::equip_item(c, cat, iid, opts);
    }
    let level = |c: &Map<String, Json>| {
        let s = items::state(c).cloned().unwrap_or_default();
        fr2::gear_level_value(&s, s.get("level").and_then(int_of), opts)
    };
    let g_before = level(c);
    let (mut ch, note) = items::equip_item(c, cat, iid, opts)?;
    let mut have: std::collections::BTreeSet<(u64, bool)> = ch.items.iter().copied().collect();
    if have.insert((iid, false)) {
        ch.items.push((iid, false));
    }
    if g_before != level(c) {
        let s = items::state(c).cloned().unwrap_or_default();
        let gear = |st: &Map<String, Json>, i: u64| {
            items::item_info(st, i)
                .and_then(|x| x.get("equip_slot"))
                .and_then(int_of)
                .is_some_and(|x| {
                    items::WEAPON_SLOTS.contains(&x) || items::ARMOUR_SLOTS.contains(&x)
                })
        };
        let mut again: Vec<(u64, bool)> = items::slots(&s)
            .values()
            .filter(|e| e.iid != 0 && gear(&s, e.iid))
            .map(|e| (e.iid, false))
            .collect();
        let view = fr2::vault_view(&s, inv);
        again.extend(
            items::account_slots(inv)
                .values()
                .filter(|e| e.iid != 0 && gear(&view, e.iid))
                .map(|e| (e.iid, true)),
        );
        for p in again {
            if have.insert(p) {
                ch.items.push(p);
            }
        }
    }
    Ok((ch, note))
}

// ---- item levels, item values -------------------------------------------------------------------------------------------

/// items.item_level_of through FR2 (gear_bands > weapon_level > ilvl > core).
pub fn item_level_of(
    s: &Map<String, Json>,
    iid: u64,
    index: Option<i64>,
    opts: &ItemOptions,
) -> i64 {
    let core = || items::core_item_level_of(s, iid, opts);
    match opts.econ.fr2.as_ref() {
        Some(f) => fr2::item_level_of(f, s, iid, index, &opts.econ.tiers, opts, core),
        None => core(),
    }
}

/// items.item_values through the prod wrappers.
pub fn item_values(
    c: &Map<String, Json>,
    account_id: u64,
    inv: &Map<String, Json>,
    wanted: Option<&[u64]>,
    opts: &ItemOptions,
    cat: &Catalog,
) -> Vec<(u64, Value)> {
    let f = opts.econ.fr2.as_ref();
    // armour_rolls migrates old seeded pieces first (in the Python, in the stored state)
    let (c2, inv2);
    let (c, inv) = match f.filter(|f| f.on("armour_rolls")) {
        Some(f) => {
            let mut cc = c.clone();
            let mut ii = inv.clone();
            if let Some(s) = items::state_mut(&mut cc, false) {
                fr2::ar_migrate_all(f, s, Some(&mut ii));
            }
            c2 = cc;
            inv2 = ii;
            (&c2, &inv2)
        }
        None => (c, inv),
    };
    let mut out = items::item_values(c, account_id, inv, wanted, opts, cat);
    let empty = Map::new();
    let s = items::state(c).unwrap_or(&empty);
    if let Some(f) = f {
        fr2::item_values_layers(f, s, inv, &mut out, cat, opts);
    }
    if opts.econ.progression.is_some() {
        progression::item_values(s, &mut out);
    }
    // worldserver._item_objects: bounties.object_values after every layer
    if let Some(b) = opts.econ.bounties.as_ref() {
        crate::bounties::object_values(b, c, &mut out);
    }
    out
}

// ---- refresh_extras ---------------------------------------------------------------------------------------------------------

/// items.refresh_extras through the prod wrappers. -> (whether the state changed, log lines)
pub fn refresh_extras(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    opts: &ItemOptions,
) -> (bool, Vec<(&'static str, Json)>) {
    let before = c.clone();
    let before_inv = inv.clone();
    let mut log = Vec::new();
    let cid = crate::model::char_id(c);
    let econ = &opts.econ;
    // default_shader (outermost, before)
    if let Some(d) = econ.default_shader.as_ref().filter(|d| d.enabled) {
        if let Some(note) = default_shader_ensure(c, inv, cat, d.equip_if_empty, opts) {
            let mut n = note;
            n.insert("character_id".into(), json!(cid));
            n.insert(
                "hint".into(),
                json!("SHADER-0: the Default Shader (3007), the game's way back to no shader"),
            );
            log.push(("default_shader", Json::Object(n)));
        }
    }
    // raid_gear restamp (before)
    if let Some(spec) = econ.raid_gear_restamp.as_ref() {
        let done = raid_gear_restamp(c, inv, spec);
        if !done.is_empty() {
            log.push((
                "raid_gear",
                json!({"what": "restamp", "character_id": cid, "items": done}),
            ));
        }
    }
    // (progression wraps everything below; its part runs after)
    if econ.econ_vendor && econ.engram_migrate {
        let done = migrate_first_set(c, inv);
        if !done.is_empty() {
            log.push((
                "econ_vendor",
                json!({"engram_migrate": done, "character_id": cid}),
            ));
        }
    }
    let f = econ.fr2.as_ref();
    let defrow = match (f, items::state(c)) {
        (Some(f), Some(s)) if f.defrow => Some(fr2::defrow_before(s)),
        _ => None,
    };
    if let Some(f) = f.filter(|f| f.on("raid_light")) {
        if let Some(s) = items::state_mut(c, false) {
            let done = fr2::light_restamp(f, s, Some(inv));
            if !done.is_empty() {
                log.push(("fr2_light_off", json!({"character_id": cid, "pieces": done.len(), "items": done.iter().take(40).collect::<Vec<_>>(),
                    "hint": "REL1-A: these pieces' Light is gone (only the raid's pieces carry Light); logged once per piece"})));
            }
        }
    }
    if f.is_some_and(|f| f.on("armour_rolls")) {
        if let Some(s) = items::state_mut(c, false) {
            let marked = fr2::ar_mark_no_grid(s);
            if !marked.is_empty() {
                log.push((
                    "fr2_armour_roll",
                    json!({"migrated": "no_grid", "pieces": marked.len(), "character_id": cid}),
                ));
            }
        }
    }
    if let Some(f) = f.filter(|f| f.on("vendor_stage")) {
        if let Some(s) = items::state_mut(c, false) {
            let done = fr2::vendor_restamp(f, s, Some(inv), cat, opts);
            if !done.is_empty() {
                log.push((
                    "fr2_vendor_restamp",
                    json!({"character_id": cid, "items": done}),
                ));
            }
        }
    }
    // the core
    crate::gear::refresh_extras(c, cat, opts);
    // weapon_rolls' variant refresh: the variant row of a held weapon again (weapon_variants is off in every layer: no rows)
    if let (Some(f), Some(before)) = (f, defrow) {
        if let Some(s) = items::state_mut(c, false) {
            let moved = fr2::defrow_after(s, &before, cat, opts);
            if !moved.is_empty() {
                log.push(("fr2_defrow", json!({"character_id": cid, "moved": moved})));
            }
        }
        let _ = f;
    }
    if econ.progression.is_some() {
        progression::after_refresh(c, cat, opts);
    }
    (*c != before || *inv != before_inv, log)
}

/// default_shader ensure: the character holds a Default Shader 3007 (and wears it while slot 13 is empty).
fn default_shader_ensure(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    equip_if_empty: bool,
    opts: &ItemOptions,
) -> Option<Map<String, Json>> {
    const SHADER: i64 = 3007;
    let s = items::state(c)?;
    let mut held: Vec<(i64, u64)> = items::slots(s)
        .into_iter()
        .filter(|(_, e)| e.iid != 0 && e.index == SHADER)
        .map(|(k, e)| (k, e.iid))
        .collect();
    held.sort();
    let owned: std::collections::BTreeSet<u64> = items::slots(s)
        .values()
        .filter(|e| e.iid != 0)
        .map(|e| e.iid)
        .collect();
    let worn = items::equipped(s).get(&13).copied();
    let slot_empty = worn.is_none_or(|w| !owned.contains(&w));
    if let Some((slot, iid)) = held.first().copied() {
        if equip_if_empty && slot_empty {
            let s = items::state_mut(c, false)?;
            items::wear(s, 13, iid);
            let mut n = Map::new();
            n.insert("worn".into(), json!(format!("0x{iid:016X}")));
            n.insert("slot".into(), json!(slot));
            n.insert("given".into(), json!(false));
            return Some(n);
        }
        return None;
    }
    let bucket = cat.equip_bucket.get(&13).copied().unwrap_or(27);
    let (first, count, scope) = cat.buckets.get(&bucket).copied().unwrap_or((210, 10, 0));
    let mut n = Map::new();
    if scope != 0 {
        n.insert("given".into(), json!(false));
        n.insert(
            "reason".into(),
            json!(format!("bucket {bucket} is not a character bucket")),
        );
        return Some(n);
    }
    let used = items::slots(s);
    let Some(free) = (first..first + count).find(|x| !used.contains_key(x)) else {
        n.insert("given".into(), json!(false));
        n.insert("full".into(), json!(true));
        return Some(n);
    };
    let args = AddItem {
        slot: Some(free),
        to_account: false,
        equip_slot: Some(13),
        equip_if_empty: equip_if_empty && slot_empty,
        ..Default::default()
    };
    let (_ch, note) = add_item(c, inv, cat, SHADER, &args, opts).ok()?;
    let iid_hex = note.get("instance_id").cloned().unwrap_or(Json::Null);
    let mut worn_now = note.get("equipped_in").and_then(int_of) == Some(13);
    if equip_if_empty && slot_empty && !worn_now {
        if let (Some(s), Some(iid)) = (
            items::state_mut(c, false),
            iid_hex
                .as_str()
                .and_then(|h| u64::from_str_radix(h.trim_start_matches("0x"), 16).ok()),
        ) {
            items::wear(s, 13, iid);
            worn_now = true;
        }
    }
    n.insert("given".into(), json!(true));
    n.insert("slot".into(), json!(note.get("slot")));
    n.insert("instance_id".into(), iid_hex);
    n.insert("worn".into(), json!(worn_now));
    Some(n)
}

/// raid_gear restamp_records: RAID2-L's stamps once, to the new stages.
fn raid_gear_restamp(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    spec: &Json,
) -> Vec<Json> {
    let stages = spec
        .get("stages")
        .and_then(Json::as_object)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    let mut each = |infos: &mut Map<String, Json>, vault: bool| {
        for (k, v) in infos.iter_mut() {
            let Some(i) = v.as_object_mut() else { continue };
            if i.get("raidgear_restamp").is_some_and(crate::config::truthy) {
                continue;
            }
            let stage = i
                .get("fr2_stage")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();
            let Some(rule) = stages.get(&stage) else {
                continue;
            };
            let Some(old) = i.get("ilvl").and_then(int_of) else {
                continue;
            };
            let tier = i
                .get("fr2_tier")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_lowercase();
            let new = rule.get("ilvl").and_then(|m| m.get(&tier)).and_then(int_of);
            i.insert("raidgear_restamp".into(), json!({"from": [stage, old]}));
            if let Some(to) = rule.get("to").and_then(Json::as_str) {
                i.insert("fr2_stage".into(), json!(to));
            }
            if let Some(n) = new.filter(|n| *n > old) {
                i.insert("ilvl".into(), json!(n));
            }
            out.push(json!({"instance_id": k.parse::<u64>().map(|x| format!("0x{x:016X}")).unwrap_or_default(),
                            "vault": if vault { json!(true) } else { Json::Null }, "tier": tier, "stage": i.get("fr2_stage"),
                            "from": old, "to": i.get("ilvl")}));
        }
    };
    if let Some(Json::Object(m)) = items::state_mut(c, false).and_then(|s| s.get_mut("item_info")) {
        each(m, false);
    }
    if let Some(Json::Object(m)) = inv.get_mut("item_info") {
        each(m, true);
    }
    out
}

/// econ_vendor migrate_first_set (FR23-E): first-set engrams become their second-set twins, in place.
fn migrate_first_set(c: &mut Map<String, Json>, inv: &mut Map<String, Json>) -> Vec<Json> {
    let mut out = Vec::new();
    let mut each = |slots: &mut Map<String, Json>, vault: bool| {
        let mut keys: Vec<(i64, String)> = slots
            .keys()
            .filter_map(|k| Some((k.parse().ok()?, k.clone())))
            .collect();
        keys.sort();
        for (slot, k) in keys {
            let Some(e) = slots.get_mut(&k).and_then(Json::as_array_mut) else {
                continue;
            };
            let Some(idx) = e.first().and_then(int_of) else {
                continue;
            };
            if !(1731..1946).contains(&idx) || crate::gear::engram_of(idx).is_none() {
                continue;
            }
            let twin = idx + crate::content::ENGRAM_SECOND_SET;
            e[0] = json!(twin);
            out.push(json!({"slot": slot, "vault": if vault { json!(true) } else { Json::Null }, "from": idx, "to": twin}));
        }
    };
    if let Some(Json::Object(m)) = items::state_mut(c, false).and_then(|s| s.get_mut("slots")) {
        each(m, false);
    }
    if let Some(Json::Object(m)) = inv.get_mut("slots") {
        each(m, true);
    }
    out
}

/// X3's world events that roll loot (REQUESTs 2026-10-28 05:00Z / 05:13Z): "cosmo_gold_chest" (cosmo_roam gold_chest: once per
/// chest per character per week, items state "gold_chest" {chest: week}, then the table event) and "defend_reward"
/// (cosmo_defend: the first of its tables the loot config has, `rolls` times). -> (character, loot events)
/// Also econ_income's event rows. Shared by the PlayerActor and the parity harness.
pub fn custom_event_loot(
    account: &mut Option<crate::model::Account>,
    world: &crate::rules::World,
    rules: &crate::rules::Rules,
    topic: &str,
    f: &serde_json::Value,
    now: f64,
) -> Option<(i64, Vec<crate::loot::LootIn>)> {
    let cid = f.get("character_id").and_then(serde_json::Value::as_i64);
    let table_ev = |table: &str, beat: &str| {
        crate::loot::LootIn::from_json(
            &serde_json::json!({"source": "table", "table": table, "beat": beat}),
        )
    };
    match topic {
        "cosmo_gold_chest" => {
            let cid = cid?;
            let chest = f
                .get("chest")
                .map(|c| c.as_str().map_or(c.to_string(), str::to_string))?;
            let week = f.get("week").cloned().unwrap_or(serde_json::Value::Null);
            let acc = account.as_mut()?;
            let c = acc.character_mut(cid as u64)?;
            let s = crate::items::state_mut(c, true)?;
            let paid = s
                .entry("gold_chest")
                .or_insert_with(|| serde_json::json!({}));
            if paid.get(&chest) == Some(&week) {
                return None;
            }
            paid[chest.as_str()] = week;
            let table = f
                .get("table")
                .and_then(|t| t.as_str())
                .unwrap_or("cosmo_gold_chest");
            Some((cid, vec![table_ev(table, "cosmo_gold_chest")]))
        }
        // X6: fr5_fairplay_x360 _post_rewards (the instance publishes the lists; the first table the loot file has)
        "crucible_reward" => crate::crucible::reward_loot(rules, f),
        // X6b: moon_loot_x360's world half (X5's instance applied the limits): the record stored, the tables posted
        "moon_loot_pay" => crate::moon_loot::pay_loot(account, f),
        // X6b: wall_x360 complete (X5's instance names the tables): the clear + the daily engram on the character's record
        "wall_complete" => crate::wall::complete_loot(account, f, now).map(|(c, e, _, _)| (c, e)),
        // cosmo_defend / moon_infiltrate EngineEnv.reward: a list of names pays its first table the loot config has; CROTA-E1's
        // reward GROUPS (every entry a list: [[spinmetal tables], [event tables]]) pay the first known table of EACH group (Y10:
        // the flattened form paid one table overall, so THE CHAIN / DEFEND / INFILTRATE lost the fr2:cosmo_event engram)
        "defend_reward" => {
            let cid = cid?;
            let names = f
                .get("tables")
                .and_then(|t| t.as_array())
                .cloned()
                .unwrap_or_default();
            let known = |g: &[serde_json::Value]| {
                g.iter()
                    .filter_map(|t| t.as_str())
                    .find(|t| rules.loot.tables.contains_key(*t))
                    .map(str::to_string)
            };
            let tables: Vec<String> = if !names.is_empty() && names.iter().all(|g| g.is_array()) {
                names
                    .iter()
                    .filter_map(|g| known(g.as_array().map_or(&[][..], |a| &a[..])))
                    .collect()
            } else {
                known(&names).into_iter().collect()
            };
            if tables.is_empty() {
                return None;
            }
            let n = f.get("rolls").and_then(|r| r.as_i64()).unwrap_or(1).max(0);
            let tag = f
                .get("tag")
                .and_then(|t| t.as_str())
                .unwrap_or("defend")
                .to_string();
            Some((
                cid,
                tables
                    .iter()
                    .flat_map(|t| (0..n).map(move |_| t.clone()))
                    .map(|t| table_ev(&t, &tag))
                    .collect(),
            ))
        }
        other => {
            // econ_income_x360: a live row of this event posts its table (beat "econ_income:<row>")
            let inc = rules.opts.econ.income.as_ref()?;
            let (who, tables) =
                crate::econ::income::on_event(inc, other, f, now, &world.econ_cooldown)?;
            let evs: Vec<crate::loot::LootIn> =
                tables.iter().map(|(t, b)| table_ev(t, b)).collect();
            (!evs.is_empty()).then_some((who, evs))
        }
    }
}

// ---- the gear block's lists ------------------------------------------------------------------------------------------------

/// items._weapon_perks through progression > fr2 weapon_rolls (without custom_items' merge).
pub fn weapon_perks_raw(
    s: &Map<String, Json>,
    cat: &Catalog,
    opts: &ItemOptions,
) -> BTreeMap<i64, Vec<i64>> {
    let mut out = items::core_weapon_perks(s, opts);
    if let Some(f) = opts.econ.fr2.as_ref().filter(|f| f.on("weapon_rolls")) {
        fr2::weapon_perks(f, s, &mut out, cat, opts);
    }
    if let Some(p) = opts.econ.progression.as_ref() {
        progression::weapon_perks(p, s, &mut out, opts);
    }
    out
}

/// items.weapon_perks (wrapped _weapon_perks, then custom_items.merge_weapon_perks).
pub fn weapon_perks(
    s: &Map<String, Json>,
    cat: &Catalog,
    opts: &ItemOptions,
) -> BTreeMap<i64, Vec<i64>> {
    custom::merge_weapon_perks(s, weapon_perks_raw(s, cat, opts), opts)
}

/// items.weapon_stats (wrapped _weapon_stats, then custom_items.merge_weapon_stats).
pub fn weapon_stats(
    s: &Map<String, Json>,
    opts: &ItemOptions,
) -> BTreeMap<i64, BTreeMap<i64, i64>> {
    let mut out = items::core_weapon_stats(s, opts);
    if let Some(f) = opts.econ.fr2.as_ref().filter(|f| f.on("weapon_rolls")) {
        fr2::weapon_stats(f, s, &mut out, opts);
    }
    custom::merge_weapon_stats(s, out, opts)
}

/// items.character_stats (wrapped _character_stats, then custom_items.merge_stats).
pub fn character_stats(s: &Map<String, Json>, opts: &ItemOptions) -> BTreeMap<i64, i64> {
    let mut out = items::core_character_stats(s, opts);
    if opts.econ.fr2_on("light") {
        fr2::light_totals(s, &mut out, opts);
    }
    custom::merge_stats(s, out, opts)
}

/// items.character_perks through progression > fr2 armour_rolls > core.
pub fn character_perks(s: &Map<String, Json>, cat: &Catalog, opts: &ItemOptions) -> Vec<i64> {
    let out = match opts
        .econ
        .fr2
        .as_ref()
        .filter(|f| f.on("armour_rolls"))
        .and_then(|f| fr2::character_perks_view(f, s, cat))
    {
        Some(view) => items::core_character_perks(&view, opts),
        None => items::core_character_perks(s, opts),
    };
    match opts.econ.progression.as_ref() {
        Some(p) => progression::character_perks(p, s, out, cat, opts),
        None => out,
    }
}

/// custom_items.ability_words through progression's gear_words.
pub fn ability_words(s: &Map<String, Json>, cat: &Catalog, opts: &ItemOptions) -> Vec<i64> {
    let out = custom::core_ability_words(s, opts);
    match opts.econ.progression.as_ref() {
        Some(p) => progression::ability_words(p, s, out, cat, opts),
        None => out,
    }
}

/// Whether the 32 global words go out in full (progression gear_words, or a custom items table).
pub fn words_in_full(opts: &ItemOptions) -> bool {
    opts.econ.custom.table.is_some()
        || opts
            .econ
            .progression
            .as_ref()
            .is_some_and(|p| p.cfg.get("gear_words").is_some_and(crate::config::truthy))
}

/// default_shader "keep": the Default Shader (3007) in the character's own slots refuses the vault (405) and, for its last copy, a delete
/// (402). -> the refusal text, or None
pub fn shader_kept(
    c: &Map<String, Json>,
    opts: &ItemOptions,
    iid: u64,
    last_only: bool,
) -> Option<&'static str> {
    let d = opts
        .econ
        .default_shader
        .as_ref()
        .filter(|d| d.enabled && d.keep)?;
    let _ = d;
    if iid == 0 {
        return None;
    }
    let s = items::state(c)?;
    let held: Vec<u64> = items::slots(s)
        .values()
        .filter(|e| e.iid != 0 && e.index == 3007)
        .map(|e| e.iid)
        .collect();
    if !held.contains(&iid) || (last_only && held.len() > 1) {
        return None;
    }
    Some("the Default Shader (3007) stays with the character (SHADER-0)")
}

#[cfg(test)]
mod cap_notice_tests {
    use super::*;

    /// econ_vendor_x360.STACK_CAPS as the Python holds it (printed from the module, 41 entries)
    const PY_CAPS: &[(i64, &str, i64)] = &[
        (780, "Heavy Ammo Synthesis", 20),
        (782, "Ammo Synthesis", 20),
        (784, "Special Ammo Synthesis", 20),
        (899, "Glimmer", 25000),
        (900, "Vanguard Marks", 200),
        (901, "Crucible Marks", 200),
        (903, "Strange Coin", 999999),
        (917, "Glass Shards", 999999),
        (1431, "Vanguard Mentor Missive", 1),
        (1432, "Vanguard Mentor Missive", 1),
        (1433, "Vanguard Mentor Missive", 1),
        (1639, "Spirit Bloom", 200),
        (1640, "Relic Iron", 200),
        (1641, "Helium Filaments", 200),
        (1642, "Spinmetal", 200),
        (1649, "Plasteel Plating", 999999),
        (1650, "Sapphire Wire", 999999),
        (1651, "Hadronic Essence", 999999),
        (1652, "Weapon Parts", 999999),
        (1653, "Ascendant Shard", 999999),
        (1654, "Ascendant Energy", 999999),
        (1986, "Faction Vote", 100),
        (1987, "Warping Claws", 1),
        (1988, "Ancient Recording", 1),
        (1989, "Dead Ghost", 1),
        (1990, "Speaker's Writ", 1),
        (1991, "Graven Codex", 1),
        (1992, "Blade Shards", 1),
        (1993, "Shard of the Shrine", 1),
        (1994, "Arms Requisition", 1),
        (1995, "Goblin's Eye", 1),
        (1996, "Radiolaria", 1),
        (1997, "Archival Files", 1),
        (1998, "Strange Trinket", 1),
        (1999, "Martian Navcore", 1),
        (2000, "Deployment Orders", 1),
        (2001, "Warmind Cell", 1),
        (2002, "Ceremonial Blade", 1),
        (2003, "Crucible Request", 1),
        (2004, "Vex Carapace", 1),
        (2005, "Dark Heart Fragments", 1),
    ];

    #[test]
    fn names_and_caps_equal_the_python() {
        assert_eq!(PY_CAPS.len(), 41);
        for (i, name, cap) in PY_CAPS {
            assert_eq!(stack_cap_name(*i), Some(*name), "{i}");
            assert_eq!(stack_cap(*i), Some(*cap), "{i}");
        }
    }

    /// texts printed by econ_vendor_x360._cap_notice's format strings
    #[test]
    fn notice_text_equals_the_python() {
        for (i, lost, title, sub) in [
            (
                899,
                1234,
                "NO ROOM FOR GLIMMER",
                "Stacks hold 25,000 each and there is no free slot. 1,234 was lost.",
            ),
            (
                1642,
                5,
                "NO ROOM FOR SPINMETAL",
                "Stacks hold 200 each and there is no free slot. 5 was lost.",
            ),
            (
                903,
                1_500_000,
                "NO ROOM FOR STRANGE COIN",
                "Stacks hold 999,999 each and there is no free slot. 1,500,000 was lost.",
            ),
            (
                1990,
                1,
                "NO ROOM FOR SPEAKER'S WRIT",
                "Stacks hold 1 each and there is no free slot. 1 was lost.",
            ),
            (
                780,
                20,
                "NO ROOM FOR HEAVY AMMO SYNTHESIS",
                "Stacks hold 20 each and there is no free slot. 20 was lost.",
            ),
        ] {
            let cap = stack_cap(i).unwrap();
            let (nid, t, s, ttl) = cap_notice_text(i, lost, cap);
            assert_eq!(nid, format!("econ_cap_{i}"));
            assert_eq!((t.as_str(), s.as_str(), ttl), (title, sub, 8.0));
        }
    }
}
