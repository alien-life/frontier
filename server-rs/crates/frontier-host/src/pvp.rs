//! The activity host's part of the Crucible overlay (XeniaDestiny/server/handlers/pvp_x360.py "scenarios" and pvp_rotation_x360.py's
//! launch side; X6, NOTES_X6 X6-3). The bags themselves (`next_map`, CPython's shuffle) are frontier_features::pvp_rotation's (X3-21).
//!
//! - [`scenario_roots`]: pvp_x360 "scenarios": a second scenario root (`xdr_pvp_scenarios_dir`, else XeniaDestiny/server/scenarios_pvp)
//!   scanned AFTER the rule root and the Earth roots; a directory whose name an earlier root has is left out, and a root that is the
//!   rule root itself is skipped (`_install_scenarios`' scan wrapper, which sat outside m4_earth's).
//! - [`PvpRotation`]: pvp_rotation_x360 `_cfg` wrapper + `_decide`: a launch (the link's 0x06 manager) of a playlist row whose
//!   variants entry has a pool of two or more maps serves ONE map of the pool, drawn once per launch; on a shared instance the first
//!   member of a launch draws and every member that has not served the instance's current draw takes it; a member that launches
//!   again (a relaunch, a new manager) after serving it draws a new one, which becomes the instance's current draw. The variants
//!   entry the launch then uses is `dict(var, scenario=<map>, rotation={picked, pool, picks})` ([`PvpRotation::rotated`]).
//!
//! The caller (the host's 0x06 / scenario choice) names the link, its launch (any token that changes with each 0x06), the instance
//! the launch belongs to (the link's current instance, else the one its 0x06 was answered for: CQ2-1) and the row.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use frontier_features::pvp_rotation::{self, Rotation};
use serde_json::{json, Map, Value as J};

/// pvp_x360 FEATURES' "scenarios" root: `xdr_pvp_scenarios_dir` (absolute, or under the destiny_re root `base` as the host's other
/// relative paths), else XeniaDestiny/server/scenarios_pvp beside destiny_re/. Empty unless `xdr_pvp_overlay` lists "scenarios".
pub fn scenario_roots(settings: &Map<String, J>, base: &Path) -> Vec<PathBuf> {
    let on = settings
        .get("xdr_pvp_overlay")
        .and_then(J::as_array)
        .is_some_and(|l| l.iter().any(|f| f.as_str() == Some("scenarios")));
    if !on {
        return Vec::new();
    }
    let root = match settings
        .get("xdr_pvp_scenarios_dir")
        .and_then(J::as_str)
        .filter(|d| !d.is_empty())
    {
        Some(d) if Path::new(d).is_absolute() => PathBuf::from(d),
        Some(d) => base.join(d),
        None => base
            .parent()
            .unwrap_or(Path::new("."))
            .join("XeniaDestiny/server/scenarios_pvp"),
    };
    vec![root]
}

/// The scan rule of the overlay over directory names: `existing` = the names the rule root and the Earth roots gave (in order),
/// `root_names` = the pvp root's directory names (sorted, as scan_root lists them); `same_as_rule` = the pvp root IS the rule root.
/// -> the pvp names appended.
pub fn appended<'a>(
    existing: &[&str],
    root_names: &'a [String],
    same_as_rule: bool,
) -> Vec<&'a str> {
    if same_as_rule {
        return Vec::new();
    }
    let mut seen: std::collections::HashSet<&str> = existing.iter().copied().collect();
    let mut out = Vec::new();
    for n in root_names {
        if seen.insert(n.as_str()) {
            out.push(n.as_str());
        }
    }
    out
}

/// One launch's draw.
#[derive(Clone, Debug, PartialEq)]
pub struct Draw {
    pub scenario: String,
    /// the pool's size (maps with a weight above 0)
    pub pool: usize,
    /// the row's picks so far (the bag's counter after this launch's draw)
    pub picks: u64,
}

#[derive(Default)]
struct State {
    /// the last launch token handed out ([`PvpRotation::token`])
    tokens: u64,
    rotation: Option<Rotation>,
    /// the setting's seed the generator was made with (None = entropy)
    seed: Option<Option<u64>>,
    /// link -> row -> (launch token, map)  (`engine.xdr_rotation_own`)
    own: HashMap<u64, BTreeMap<String, (u64, String)>>,
    /// instance -> row -> (map, links that served it)  (`inst.xdr_rotation`)
    inst: HashMap<u64, BTreeMap<String, (String, Vec<u64>)>>,
}

/// The process's rotation (pvp_rotation_x360 STATE + the per-link / per-instance draws).
#[derive(Default)]
pub struct PvpRotation {
    state: Mutex<State>,
}

fn entropy() -> u64 {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    t ^ (u64::from(std::process::id()) << 32) ^ 0x9E37_79B9_7F4A_7C15
}

impl PvpRotation {
    pub fn new() -> PvpRotation {
        PvpRotation::default()
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `_cfg`'s test + `_decide` + the pool-changed redraw: the map this launch serves for `index`, or None when the row is not
    /// rotated (the feature off, no pool of two or more maps). `variants` = the variants table the launch's settings name.
    pub fn decide(
        &self,
        settings: &Map<String, J>,
        variants: &Map<String, J>,
        link: u64,
        launch: u64,
        inst: Option<u64>,
        index: i32,
    ) -> Option<Draw> {
        if !pvp_rotation::enabled(settings) {
            return None;
        }
        let key = index.to_string();
        let (maps, weights) = pvp_rotation::pool_of(variants.get(&key)?)?;
        let seed = pvp_rotation::seed_of(settings);
        let mut st = self.st();
        // `_rng(seed)`: a new generator when the setting's seed changes (None: entropy, once per process)
        if st.seed != Some(seed) || st.rotation.is_none() {
            let s = seed.unwrap_or_else(entropy);
            match st.rotation.as_mut() {
                Some(r) => r.reseed(s),
                None => st.rotation = Some(Rotation::new(s)),
            }
            st.seed = Some(seed);
        }
        let draw = |st: &mut State| -> String {
            st.rotation
                .as_mut()
                .map(|r| r.next_map(i64::from(index), &maps, &weights))
                .unwrap_or_default()
        };
        let kept = st
            .own
            .get(&link)
            .and_then(|o| o.get(&key))
            .filter(|(m, _)| *m == launch)
            .map(|(_, s)| s.clone());
        let mut scenario = match kept {
            Some(s) => s,
            None => {
                let s = match inst {
                    None => draw(&mut st),
                    Some(i) => {
                        let cur = st
                            .inst
                            .get(&i)
                            .and_then(|t| t.get(&key))
                            .filter(|(_, served)| !served.contains(&link))
                            .map(|(s, _)| s.clone());
                        match cur {
                            Some(s) => {
                                if let Some((_, served)) =
                                    st.inst.get_mut(&i).and_then(|t| t.get_mut(&key))
                                {
                                    served.push(link);
                                }
                                s
                            }
                            None => {
                                let s = draw(&mut st);
                                st.inst
                                    .entry(i)
                                    .or_default()
                                    .insert(key.clone(), (s.clone(), vec![link]));
                                s
                            }
                        }
                    }
                };
                st.own
                    .entry(link)
                    .or_default()
                    .insert(key.clone(), (launch, s.clone()));
                s
            }
        };
        if !maps.contains(&scenario) {
            // the pool changed under a kept launch: draw again
            scenario = draw(&mut st);
            st.own
                .entry(link)
                .or_default()
                .insert(key.clone(), (launch, scenario.clone()));
        }
        let picks = st
            .rotation
            .as_ref()
            .map_or(0, |r| r.picks(i64::from(index)));
        Some(Draw {
            scenario,
            pool: maps.len(),
            picks,
        })
    }

    /// The variants entry the launch uses: `dict(var, scenario=<map>, rotation={"picked", "pool", "picks"})`.
    pub fn rotated(var: &Map<String, J>, d: &Draw) -> Map<String, J> {
        let mut v = var.clone();
        v.insert("scenario".into(), json!(d.scenario));
        v.insert(
            "rotation".into(),
            json!({"picked": d.scenario, "pool": d.pool, "picks": d.picks}),
        );
        v
    }

    /// A new launch token (one per 0x06: the Python kept the launch by its manager object's identity).
    pub fn token(&self) -> u64 {
        let mut st = self.st();
        st.tokens += 1;
        st.tokens
    }

    /// Whether `row` is rotated under these settings (the feature on and a pool of two or more maps): the host asks this before it
    /// looks for the instance a launch would join.
    pub fn rotates(settings: &Map<String, J>, variants: &Map<String, J>, row: i32) -> bool {
        pvp_rotation::enabled(settings)
            && variants
                .get(&row.to_string())
                .and_then(pvp_rotation::pool_of)
                .is_some()
    }

    /// The launch was placed in `inst` (Rust: the map is part of the instance key, so a new instance serves the draw that made
    /// it). A new instance takes the draw as its current one, served by `link`, so a member that joins it later (a follower from
    /// orbit, a stranger on a shared row) takes the same map, as the Python's `inst.xdr_rotation` did for the pending instance.
    pub fn adopt(&self, inst: u64, row: i32, map: &str, link: u64) {
        let mut st = self.st();
        st.inst
            .entry(inst)
            .or_default()
            .entry(row.to_string())
            .or_insert_with(|| (map.to_string(), vec![link]));
    }

    /// The map a launch serves, decided as the Python did at the 0x06, with the instance key carrying the map:
    /// - `current` = the instance the link is in (a relaunch from inside: a member that has served the instance's draw draws a new one,
    ///   which becomes that instance's current draw, so the fireteam's later relaunches from the same instance take it);
    /// - else `probe()` = the live instance of the row this launch would join (the placement's own admission, map ignored), whose
    ///   current draw the launch takes (CQ2-1: a follower from orbit serves the leader's map);
    /// - else a fresh draw (the placement then makes the instance of that map; [`PvpRotation::adopt`]).
    ///
    /// None when the row is not rotated (the launch's key carries no map).
    #[allow(clippy::too_many_arguments)]
    pub fn launch_map(
        &self,
        settings: &Map<String, J>,
        variants: &Map<String, J>,
        link: u64,
        token: u64,
        row: i32,
        current: Option<u64>,
        probe: impl FnOnce() -> Option<u64>,
    ) -> Option<String> {
        if !Self::rotates(settings, variants, row) {
            return None;
        }
        let inst = current.or_else(probe);
        self.decide(settings, variants, link, token, inst, row)
            .map(|d| d.scenario)
    }

    /// The variants entry an instance made for `map` uses (`rotated` with the pool's size and the row's picks so far); None when the
    /// row has no pool any more (the instance then takes the row's entry as it is).
    pub fn rotated_entry(
        &self,
        variants: &Map<String, J>,
        row: i32,
        map: &str,
    ) -> Option<Map<String, J>> {
        let var = variants.get(&row.to_string())?;
        let (maps, _) = pvp_rotation::pool_of(var)?;
        let picks = self
            .st()
            .rotation
            .as_ref()
            .map_or(0, |r| r.picks(i64::from(row)));
        Some(Self::rotated(
            var.as_object()?,
            &Draw {
                scenario: map.to_string(),
                pool: maps.len(),
                picks,
            },
        ))
    }

    /// The link is gone: its kept launches (the Python's lived on the link object).
    pub fn link_gone(&self, link: u64) {
        let mut st = self.st();
        st.own.remove(&link);
    }

    /// The instance is gone: its current draws (the Python's lived on the instance object).
    pub fn instance_gone(&self, inst: u64) {
        self.st().inst.remove(&inst);
    }
}
