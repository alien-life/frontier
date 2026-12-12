//! The immutable side of the WorldServer: settings, schema handles, the catalog, item options, the curve file, and the
//! process-wide shared state (the account book, the fireteam leader table). Built once per settings version.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use frontier_codec::{Handle, Schema, CODE_ONLY, STATUS_PAIR, STATUS_S64};
use serde_json::{Map, Value as Json};

use crate::catalog::{Catalog, XpCurve, BUILTIN_XP_PROGRESSION, BUILTIN_XP_STEPS};
use crate::config::{int_of, WsConfig};
use crate::items::ItemOptions;
use crate::model::AccountBook;

pub const UNIVERSE_ROOT: u64 = 0x7FFF_FFFF_FFFF_FFFF;

/// ws_schema.OBJECT_CLASSES (family, class) -> definition.
pub fn object_class(family: u8, class: u8) -> Option<Handle> {
    let h = match (family, class) {
        (0, 0) => 0x80801921,
        (0, 1) => 0x808017FD,
        (1, 0) => 0x8080191C,
        (1, 1) => 0x808017A5,
        (1, 2) => 0x80801732,
        (2, 0) => 0x808018B7,
        (2, 1) => 0x80801810,
        (3, 0) => 0x80801951,
        (3, 1) => 0x80801954,
        (4, 0) => 0x80801803,
        (4, 1) => 0x80801743,
        (4, 2) => 0x80801732,
        (5, 3) => 0x80801941,
        (6, 0) => 0x808018DC,
        (6, 1) => 0x8080188A,
        (7, 0) => 0x8080192C,
        (7, 1) => 0x80801899,
        _ => return None,
    };
    Some(Handle(h))
}

pub fn status_pair() -> Handle {
    STATUS_PAIR
}
pub fn status_s64() -> Handle {
    STATUS_S64
}
pub fn code_only() -> Handle {
    CODE_ONLY
}

/// worldserver.VENDOR_UNLOCKS (R187 / H65, F719, F726): per vendor row: account flags (array B), character flags,
/// universe nodes.
pub struct VendorUnlock {
    pub row: i64,
    pub name: &'static str,
    pub account_b: Vec<i64>,
    pub character: Vec<i64>,
    pub universe: Vec<(i64, i64)>,
}

pub fn vendor_unlocks() -> Vec<VendorUnlock> {
    let mut special: Vec<i64> = (81..124).collect();
    special.extend([161, 163, 164]);
    vec![
        VendorUnlock {
            row: 13,
            name: "Special Orders",
            account_b: special,
            character: vec![],
            universe: vec![(259, 2), (260, 2), (263, 2)],
        },
        VendorUnlock {
            row: 19,
            name: "Cryptarch",
            account_b: vec![],
            character: vec![],
            universe: vec![(1457, 2), (1464, 2), (1470, 2), (1471, 2)],
        },
        VendorUnlock {
            row: 26,
            name: "Gunsmith",
            account_b: vec![],
            character: vec![513],
            universe: vec![(1453, 2), (1455, 2), (1463, 2), (1467, 2)],
        },
    ]
}

/// The fireteam leader table (worldserver FIRETEAM_LEADERS / FIRETEAM_SET_BY): process-wide, small, touched only by
/// family-7 subscribes and link closes.
#[derive(Default)]
pub struct Fireteams {
    pub leaders: HashMap<u64, u64>,
    pub set_by: HashMap<u64, u64>,
    /// ST-8's claim clock (instance_fireteam_x360 CLAIMS): member -> (the leader its family-7 claim named, unix time of the claim);
    /// read by frontier-host's stale_family7 through FireteamSource::claim (ET-1: it was never written)
    pub claims: HashMap<u64, (u64, f64)>,
    /// ET-1: member -> unix time of its console's last `error.lost_fireteam` (client_error reason 67, the 0xAB link tap)
    pub lost: HashMap<u64, f64>,
}

/// fn(claimant XUID, leader XUID) -> may this console name that leader?
pub type FireteamGuard = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;

/// The curve file as read: (path, steps, error, mapped onto the client's curve).
pub type CurveNote = (String, Option<Vec<i64>>, Option<String>, bool);

/// Sends a command into the activity instance a host id names (frontier-host's `HostService::command`, wired by main):
/// -> whether it was delivered.
pub type HostCommands = Arc<dyn Fn(u64, frontier_instance::Command) -> bool + Send + Sync>;

/// Process-wide state shared by every PlayerActor.
pub struct World {
    pub book: AccountBook,
    /// loot.rng_for: one generator per seed, process-wide (as the Python's module dict)
    pub rngs: Mutex<HashMap<Option<i128>, crate::pyrandom::PyRandom>>,
    /// xp_rate_x360: the per-character fraction carried to the next grant (process-wide, as the Python's)
    pub xp_carry: Mutex<HashMap<u64, f64>>,
    /// econ_income_x360: (row, character) -> the time of the row's last grant (cooldown_s rows)
    pub econ_cooldown: Mutex<HashMap<(String, i64), f64>>,
    /// host id -> the characters in that instance (MemberJoined / MemberLeft): fireteam_x360's open slots
    pub instances: Mutex<HashMap<u64, std::collections::BTreeSet<i64>>>,
    pub fireteams: Mutex<Fireteams>,
    /// SECURITY_AUDIT B2: may this console (XUID) name that leader (XUID)? None = every claim kept (fireteam_x360 installs one)
    pub fireteam_guard: Option<FireteamGuard>,
    /// X2b: FIRETEAM_GUARD.closes_leak: the family-7 delta asks the guard again (prod's join "open"); set with the guard
    pub fireteam_guard_rechecks: bool,
    /// the way back into an instance (a beat's chain ends the activity: Lifetime 8); set once by main
    pub host_commands: std::sync::OnceLock<HostCommands>,
    /// X2b: bounties._PENDING (bounties.post / drain): character -> events
    pub bounty_pending: Mutex<HashMap<u64, Vec<serde_json::Value>>>,
    /// X2b: tower_x360 st.last_tick (the quest tick's xdr_tower_tick_s per character)
    pub tower_last_tick: Mutex<HashMap<u64, f64>>,
    /// X2b: tower_x360 st.pending (contracts: bounty shells handed out at the character's next tick)
    pub tower_contracts: Mutex<HashMap<u64, Vec<i64>>>,
    /// X2b: tower_x360 st.zone (zone_enter / zone_exit) and st.online (the quest tick's last run per character)
    pub tower_zone: Mutex<HashMap<u64, serde_json::Value>>,
    pub tower_online: Mutex<HashMap<u64, f64>>,
    /// X2b: tower_x360 cave_seen ((character, scenario, window) -> first time)
    pub tower_cave_seen: Mutex<HashMap<(u64, String, String), f64>>,
    /// X2b: missive_drop_x360 (st["last"] per (character, table), st["rng"] unseeded as the Python's)
    pub missive_last: Mutex<HashMap<(u64, String), f64>>,
    pub missive_rng: Mutex<crate::pyrandom::PyRandom>,
    /// X8: econ_vendor `_ST["notified"]`: (character, index) told NO ROOM once per process
    pub cap_notified: Mutex<std::collections::HashSet<(u64, i64)>>,
    /// X2b: the /give ledger (chat_cmd_x360 CMD-1)
    pub gifts: crate::gifts::Gifts,
    /// X6: raid_first_x360 (RF-1): the world-first record and the owed emblems
    pub raid_first: crate::raid_first::RaidFirst,
    /// X6b: control.py's character-command offers taken in this process (each at most once)
    pub offers: crate::control_cmd::Offers,
    /// X6b: the loot cave's counters (fr7_cave STATE["used"])
    pub cave: crate::cave::Cave,
    /// X6: nightfall_loot_x360 (NF-LOOT): the completion record and the owed engrams
    pub nightfall_loot: crate::nightfall_loot::NightfallLoot,
}

impl World {
    pub fn new(book: AccountBook) -> World {
        World {
            book,
            rngs: Mutex::new(HashMap::new()),
            xp_carry: Mutex::new(HashMap::new()),
            econ_cooldown: Mutex::new(HashMap::new()),
            instances: Mutex::new(HashMap::new()),
            fireteams: Mutex::new(Fireteams::default()),
            fireteam_guard: None,
            fireteam_guard_rechecks: false,
            host_commands: std::sync::OnceLock::new(),
            bounty_pending: Mutex::new(HashMap::new()),
            tower_last_tick: Mutex::new(HashMap::new()),
            tower_contracts: Mutex::new(HashMap::new()),
            tower_zone: Mutex::new(HashMap::new()),
            tower_online: Mutex::new(HashMap::new()),
            tower_cave_seen: Mutex::new(HashMap::new()),
            missive_last: Mutex::new(HashMap::new()),
            missive_rng: Mutex::new(crate::pyrandom::PyRandom::unseeded()),
            cap_notified: Mutex::new(std::collections::HashSet::new()),
            gifts: crate::gifts::Gifts::default(),
            raid_first: crate::raid_first::RaidFirst::new(),
            offers: crate::control_cmd::Offers::default(),
            cave: crate::cave::Cave::default(),
            nightfall_loot: crate::nightfall_loot::NightfallLoot::new(),
        }
    }
    /// fireteam_x360 instance_members_of: the members of the instance the character is in (0 = none).
    pub fn instance_members_of(&self, character: i64) -> usize {
        let m = self.instances.lock().unwrap_or_else(|p| p.into_inner());
        m.values()
            .find(|s| s.contains(&character))
            .map_or(0, |s| s.len())
    }
    pub fn fireteams(&self) -> std::sync::MutexGuard<'_, Fireteams> {
        self.fireteams.lock().unwrap_or_else(|p| p.into_inner())
    }
    /// MemberJoined: the character is in this host's instance (and in no other). -> the characters whose instance member count
    /// changed (the members of the instance it joined, itself included, and of the one it was in before).
    pub fn member_joined(&self, host_id: u64, character: i64) -> Vec<i64> {
        let mut touched = Vec::new();
        let mut m = self.instances.lock().unwrap_or_else(|p| p.into_inner());
        for (h, s) in m.iter_mut() {
            if *h != host_id && s.remove(&character) {
                touched.extend(s.iter().copied());
            }
        }
        m.retain(|_, s| !s.is_empty());
        let s = m.entry(host_id).or_default();
        if s.insert(character) {
            touched.extend(s.iter().copied());
        }
        touched
    }
    /// MemberLeft: the character left this host's instance. -> the characters whose instance member count changed (itself and the
    /// members still in).
    pub fn member_left(&self, host_id: u64, character: i64) -> Vec<i64> {
        let mut touched = Vec::new();
        let mut m = self.instances.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(s) = m.get_mut(&host_id) {
            if s.remove(&character) {
                touched.push(character);
                touched.extend(s.iter().copied());
            }
            if s.is_empty() {
                m.remove(&host_id);
            }
        }
        touched
    }
}

/// Everything immutable a Session needs.
pub struct Rules {
    pub cfg: WsConfig,
    pub schema: &'static Schema,
    pub catalog: Catalog,
    pub opts: ItemOptions,
    pub curve: Option<XpCurve>,
    /// the curve file's (path, steps, error) for the ws_xp_curve line
    pub curve_note: Option<CurveNote>,
    /// the loot tables and triggers (loot.config_for)
    pub loot: crate::loot::LootConfig,
    /// what could not be used of the item content (ws_catalog_error)
    pub catalog_problems: Vec<String>,
    /// destiny_re/ (relative file settings are resolved against it, items.resolve_path)
    pub content_root: PathBuf,
    /// worldserver `_loadout_setting`: ws_loadout_file (read once per settings) else ws_loadout, and the read error
    pub loadout: (Json, Option<String>),
    /// X2b: chat_cmd_x360's gift file (xdr_chat_cmd.gifts_file, else chat_gifts<sfx>.json next to the account file); None = no
    /// state file, gifts off
    pub gifts_path: Option<PathBuf>,
}

/// items.resolve_path: absolute, or relative to destiny_re/; "{slot}" = $DRE_SLOT or "local".
pub fn resolve_path(root: &Path, p: &str) -> PathBuf {
    let slot = std::env::var("DRE_SLOT").unwrap_or_else(|_| "local".into());
    let mut s = p.replace("{slot}", &slot);
    if s.contains("{run}") {
        let run = std::env::var("SRE_RUN_DIR").unwrap_or_else(|_| "runs/_no_run_dir".into());
        s = s.replace("{run}", &run);
    }
    let path = PathBuf::from(&s);
    if path.is_absolute() {
        path
    } else {
        root.join(path)
    }
}

impl Rules {
    pub fn new(settings: &Map<String, Json>, content_root: &Path) -> Result<Rules, String> {
        let schema = Schema::embedded().map_err(|e| e.to_string())?;
        // Z2: worldserver.py _cfg lays sandbox.ws_overrides over the settings (the sandbox document's "global" switches and its
        // loot assignments: the raid / area bosses' bubble "loot" maps); crate::sandbox_loot
        let (over, sandbox_problems) = crate::sandbox_loot::ws_overrides(settings, content_root);
        let with_over;
        let settings = if over.is_empty() {
            settings
        } else {
            let mut m = settings.clone();
            m.extend(over);
            with_over = m;
            &with_over
        };
        let cfg = WsConfig::from_settings(settings);
        let mirrors: Vec<i64> = match cfg.get("ws_xp_mirror_progressions") {
            Json::Null => vec![110],
            v => v
                .as_array()
                .map(|a| a.iter().filter_map(int_of).collect())
                .unwrap_or_default(),
        };
        let (curve, curve_note) = match cfg.str("ws_xp_curve_file") {
            Some(p) if !p.is_empty() => {
                let path = resolve_path(content_root, p);
                let loaded: Result<(Vec<i64>, bool), String> = std::fs::read(&path)
                    .map_err(|e| format!("OSError: {e}"))
                    .and_then(|b| serde_json::from_slice::<Json>(&b).map_err(|e| format!("ValueError: {e}")))
                    .and_then(|doc| {
                        let (steps, repeat) = match &doc {
                            Json::Object(o) => (
                                o.get("steps").cloned().unwrap_or(Json::Null),
                                o.get("repeat").is_some_and(crate::config::truthy),
                            ),
                            other => (other.clone(), false),
                        };
                        let steps: Vec<i64> = steps
                            .as_array()
                            .ok_or("TypeError: steps is not a list")?
                            .iter()
                            .map(|v| int_of(v).ok_or("ValueError: a step is not a number"))
                            .collect::<Result<_, _>>()?;
                        if steps.is_empty() || steps.iter().any(|v| *v < 0) {
                            return Err("ValueError: steps must be a non-empty list of non-negative numbers".into());
                        }
                        Ok((steps, repeat))
                    });
                match loaded {
                    Ok((steps, repeat)) => {
                        let mapped = steps != BUILTIN_XP_STEPS || repeat;
                        let index = cfg.get("ws_level_progression");
                        let curve = XpCurve {
                            steps: steps.clone(),
                            repeat,
                            progression: index.as_i64().unwrap_or(BUILTIN_XP_PROGRESSION),
                            mirrors: mirrors.clone(),
                            mapped,
                        };
                        (
                            Some(curve),
                            Some((path.display().to_string(), Some(steps), None, mapped)),
                        )
                    }
                    Err(e) => (
                        None,
                        Some((path.display().to_string(), None, Some(e), false)),
                    ),
                }
            }
            _ => (None, None),
        };
        let (mut catalog, mut catalog_problems) = Catalog::load(
            &cfg,
            content_root,
            Catalog::for_config(&cfg, curve.clone().as_ref()),
        );
        let mut opts = ItemOptions::from_config(&cfg, curve.clone());
        opts.stat_tables = crate::stats::load(&cfg, content_root);
        // X2: the XeniaDestiny economy layers of these settings (crate::econ); they add to the catalog and the stat tables
        let (econ, econ_problems) = crate::econ::Econ::load(
            settings,
            &cfg,
            content_root,
            &mut catalog,
            &mut opts.stat_tables,
        );
        catalog_problems.extend(econ_problems);
        opts.econ = std::sync::Arc::new(econ);
        opts.p8_stats = crate::crucible::StatsCfg::from_settings(settings).map(std::sync::Arc::new);
        opts.moon_loot = crate::moon_loot::enabled(settings);
        opts.beacon_grants = crate::beacon_grants::enabled(settings);
        opts.cave = crate::cave::CaveCfg::from_settings(settings).map(std::sync::Arc::new);
        opts.last_catalog = Some(std::sync::Arc::new(catalog.clone()));
        let (nodes, _) = crate::session::Session::universe_nodes_cfg(&cfg);
        opts.dyes = crate::dyes::DyeOptions::from_config(&cfg, content_root, &nodes)
            .map(std::sync::Arc::new);
        let mut loot = crate::loot::LootConfig::from_config(&cfg, content_root);
        loot.problems.extend(sandbox_problems);
        loot.engram_kinds = opts.econ.decrypt.engram_kinds.clone();
        // fr2 kind_loot's loot.config_for: the FR2 tables (a name the session already has stays), then the aliases
        if let Some(f) = opts.econ.fr2.as_ref().filter(|f| f.on("kind_loot")) {
            for (name, t) in &f.tables {
                loot.tables.entry(name.clone()).or_insert_with(|| t.clone());
            }
            for (name, target) in f
                .cfg
                .get("alias")
                .and_then(Json::as_object)
                .cloned()
                .unwrap_or_default()
            {
                if let Some(t) = target.as_str().and_then(|t| loot.tables.get(t)).cloned() {
                    loot.tables.insert(name, t);
                }
            }
        }
        // raid_gear_x360 "materials"
        if opts.econ.handlers.iter().any(|h| h == "raid_gear_x360.py") {
            loot.raid_materials = settings.get("xdr_raid_gear").is_some_and(|r| {
                r.is_object()
                    && r.get("enabled") != Some(&Json::Bool(false))
                    && r.get("materials").is_some_and(crate::config::truthy)
            });
        }
        // cosmo_roam_x360 (an early handler): its loot features
        if opts.econ.handlers.iter().any(|h| h == "cosmo_roam_x360.py") {
            loot.cosmo = settings
                .get("xdr_cosmo")
                .and_then(|c| c.get("features"))
                .and_then(Json::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Json::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
        }
        let loadout = crate::loadout::loadout_setting(&cfg, content_root);
        let gifts_path = settings
            .get("xdr_chat_cmd")
            .and_then(|c| c.get("gifts_file"))
            .and_then(Json::as_str)
            .map(PathBuf::from)
            .or_else(|| {
                crate::service::state_file(settings)
                    .map(|p| crate::gifts::sfx_path(&p, "chat_gifts"))
            });
        Ok(Rules {
            gifts_path,
            loadout,
            cfg,
            schema,
            catalog,
            opts,
            curve,
            curve_note,
            loot,
            catalog_problems,
            content_root: content_root.to_path_buf(),
        })
    }

    /// The request / response definitions of a message number (the executable's rows joined with game/ws_table.json:
    /// frontier-codec's catalog; worldserver.messages_for with ws_table_file).
    pub fn request_def(&self, number: u16) -> Option<Handle> {
        self.schema.catalog().request(number)
    }
    pub fn response_def(&self, number: u16) -> Option<Handle> {
        self.schema.catalog().response(number)
    }
    pub fn message_name(&self, number: u16) -> Option<String> {
        self.schema
            .catalog()
            .get(number)
            .and_then(|r| r.name.clone())
    }
}

#[cfg(test)]
mod membership_tests {
    use super::*;

    /// G1 10:49Z (g1e_k8 s003 t00045): s004's character (40) shares host 0x16DB's instance with the host s006 (10) and s005 (30).
    /// The host's leave touches 40 (open slots 5 -> 6: the Python's family-2 delta at 219.9 s), 40's own leave touches 40 again
    /// (6 -> 8: the delta at 244.2 s) - the family-2 follow of 40's account must run at both.
    #[test]
    fn membership_changes_name_every_character_whose_count_moved() {
        let w = World::new(crate::model::AccountBook::in_memory());
        assert_eq!(w.member_joined(0x16DB, 10), vec![10]);
        assert_eq!(w.member_joined(0x16DB, 40), vec![10, 40]);
        assert_eq!(w.member_joined(0x16DB, 30), vec![10, 30, 40]);
        assert_eq!(
            w.member_joined(0x16DB, 30),
            Vec::<i64>::new(),
            "already in: nothing moved"
        );
        assert_eq!(w.instance_members_of(40), 3);
        let mut t = w.member_left(0x16DB, 10);
        t.sort();
        assert_eq!(t, vec![10, 30, 40]);
        assert_eq!(w.instance_members_of(40), 2);
        let mut t = w.member_left(0x16DB, 40);
        t.sort();
        assert_eq!(t, vec![30, 40]);
        assert_eq!(w.instance_members_of(40), 0);
        // a join elsewhere moves the old instance's members too
        w.member_joined(0xA, 30);
        assert_eq!(w.instance_members_of(30), 1);
        assert!(w.member_left(0x16DB, 30).is_empty(), "no longer there");
        w.member_joined(0xB, 50);
        let mut t = w.member_joined(0xB, 30);
        t.sort();
        assert_eq!(t, vec![30, 50]);
        assert_eq!(w.instance_members_of(30), 2);
    }
}
