//! XeniaDestiny handlers/instance_x360.py's `xdr_instance` for the beacon instances (X1c; NOTES_X1 X1-24), as an instance Feature the host
//! adds to every instance of an area's scenario (prod: areas ["array", "crota", "rasputin"] + extra_areas "wall"):
//! * `_load_areas` (areas.json, `areas_file`) + `extra_areas` + `plan` (by scenario) + `boss_slot_map` + `inside_bubbles`;
//! * X649's boss rule (`_note_claim` / `_boss_killed`: a claimed unit death of the boss squad or its actor slot within
//!   boss_kill_window_s) and SP7's actor-form end (boss_actor_end.py `actor_death` / `holds` / `first`: the actor's Sense +0x30 0 -> 1
//!   reported by the bubble's holder; a list = every actor dead) -> `boss_slain`, once per instance;
//! * `boss_slain` for consoles that take beacons (`_retired`: instance_beacon_x360 composed; prod's launchers all carry the prompt cap,
//!   INFERRED): auto_leave_s > 0 -> "<BOSS> SLAIN - RETURNING TO THE COSMODROME" with an auto_leave_s countdown after boss_notice_delay_s,
//!   then `_auto_leave_due` -> instance_beacon `auto_leave` -> the fireteam's leave = `_return_one` per member: the patrol chain (`chain 40
//!   3`, ContentEvent::Chain) and the return armed (the next patrol launch of that character starts at the area's return zone, else its
//!   gateway bubble: `_return_cfg` / `_return_zone`, applied by the host to the instance that launch creates); auto_leave_s 0 -> "<BOSS>
//!   SLAIN - LEAVE AT THE BEACON" (boss_s);
//! * instance_beacon_x360 `end_clear` (OW): `delay_s` after the boss ended, the area's inside bubbles taken back (Command "clear_bubble"
//!   per bubble, frontier-features), once per instance.
//!
//! Left out: the walk-in gateways (armed / in / leave / back HUD lines, position gate, portal beats), the turn-back guard and the respawn
//! transfer (PT7: a beacon console has neither). The arrival placement, the INSTANCE / THE COSMODROME notices and the return's
//! place_player are the beacon layer's (Y7, crate::beacon::arrival); `arrival` records the return for it ([`Ret`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use frontier_features::bus::{SenseChange, SquadKill, SENSE, SQUAD_KILL, SQUAD_WIPED};
use frontier_instance::{
    Command, Feature, InstanceApi, InstanceEvent, LogNote, Notice, WorldEvent,
};
use serde_json::{json, Map, Value as J};

use crate::raid::{loopback, slot_text, LaunchBook};

pub const PATROL_ROW: i64 = 40;
pub const CHAIN_BACK_S: f32 = 3.0;
pub const RETURN_TTL_S: f64 = 180.0;
pub const DEDUP_S: f64 = 120.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    pub id: String,
    pub name: String,
    pub scenario: String,
    pub start: i64,
    pub land: i64,
    pub gateway: Option<i64>,
    pub boss_slot: Option<String>,
    pub guard: bool,
    /// areas.json / extra_areas `min_level` (instance_beacon's level rule)
    pub min_level: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct AreaCfg {
    /// by base scenario
    pub areas: BTreeMap<String, Area>,
    pub inside: BTreeMap<String, BTreeSet<i64>>,
    pub boss_names: Map<String, J>,
    /// boss squad -> its actors (boss_actor_end; None in the settings = DEFAULT Omnigul 1/48 -> 2/49)
    pub actor_end: BTreeMap<String, Vec<String>>,
    pub boss_slain: bool,
    pub boss_needs_kill: bool,
    pub boss_kill_window_s: f64,
    pub notice_delay_s: f64,
    pub boss_s: f64,
    pub auto_leave_s: f64,
    /// area -> (bubble, zone)
    pub return_zones: BTreeMap<String, (i64, u32)>,
    /// instance_beacon_x360 composed: the consoles take beacons (`_retired`)
    pub beacons: bool,
    /// instance_beacon_x360 end_clear: area -> (delay_s, bubbles or None = inside)
    pub end_clear: BTreeMap<String, (f64, Option<Vec<i64>>)>,
}

fn f(v: Option<&J>, d: f64) -> f64 {
    v.and_then(J::as_f64).unwrap_or(d)
}

fn upper_slot(v: &J) -> String {
    v.as_str()
        .map_or_else(|| v.to_string(), str::to_string)
        .to_uppercase()
}

impl AreaCfg {
    /// `config` + `_load_areas` + `plan`: None unless instance_x360.py is composed with an xdr_instance object.
    pub fn from_settings(s: &Map<String, J>, base: &Path) -> Option<AreaCfg> {
        let c = s.get("xdr_instance")?.as_object()?;
        if !crate::share::handler_listed(s, "instance_x360.py") {
            return None;
        }
        let file = c
            .get("areas_file")
            .and_then(J::as_str)
            .map(|p| crate::activity_settings::resolve(p, base))
            .filter(|p| p.exists())
            .unwrap_or_else(|| {
                crate::activity_settings::resolve(
                    "/rpcs3/XeniaDestiny/server/scenarios_roam/areas.json",
                    base,
                )
            });
        let raw: J = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(J::Null);
        let mut all: BTreeMap<String, Area> = BTreeMap::new();
        if let Some(o) = raw.as_object() {
            for (k, a) in o {
                let (Some(scen), Some(land)) = (
                    a.get("scenario").and_then(J::as_str),
                    a.get("land_bubble").and_then(J::as_i64),
                ) else {
                    continue;
                };
                all.insert(
                    k.clone(),
                    Area {
                        id: k.clone(),
                        name: a.get("name").and_then(J::as_str).unwrap_or(k).into(),
                        scenario: scen.into(),
                        start: a.get("start_bubble").and_then(J::as_i64).unwrap_or(7),
                        land,
                        gateway: a.get("gateway_bubble").and_then(J::as_i64),
                        boss_slot: a
                            .get("boss")
                            .and_then(|b| b.get("slot"))
                            .map(upper_slot)
                            .filter(|x| !x.is_empty()),
                        guard: true,
                        min_level: Some(
                            a.get("min_level")
                                .and_then(J::as_i64)
                                .filter(|l| *l != 0)
                                .unwrap_or(1),
                        ),
                    },
                );
            }
        }
        // `extra_areas`: start = land, land = start, no boss, guard
        let mut extra: BTreeMap<String, Area> = BTreeMap::new();
        if let Some(e) = c.get("extra_areas").and_then(J::as_object) {
            for (k, a) in e {
                let Some(scen) = a.get("scenario").and_then(J::as_str) else {
                    continue;
                };
                let land = a
                    .get("land")
                    .or_else(|| a.get("start"))
                    .and_then(J::as_i64)
                    .unwrap_or(0);
                extra.insert(
                    k.clone(),
                    Area {
                        id: k.clone(),
                        name: a.get("name").and_then(J::as_str).unwrap_or(k).into(),
                        scenario: scen.into(),
                        start: a.get("start").and_then(J::as_i64).unwrap_or(land),
                        land,
                        gateway: a.get("gateway").and_then(J::as_i64),
                        boss_slot: None,
                        guard: a.get("guard").and_then(J::as_bool).unwrap_or(true),
                        min_level: Some(
                            a.get("min_level")
                                .and_then(J::as_i64)
                                .filter(|l| *l != 0)
                                .unwrap_or(1),
                        ),
                    },
                );
            }
        }
        let names: Vec<String> = c
            .get("areas")
            .and_then(J::as_array)
            .map(|a| a.iter().filter_map(J::as_str).map(str::to_string).collect())
            .unwrap_or_else(|| {
                [
                    "dome_a", "dome_c", "array", "crota", "refinery", "rasputin", "command",
                ]
                .map(String::from)
                .to_vec()
            });
        let mut areas = BTreeMap::new();
        let mut inside = BTreeMap::new();
        let raw_inside = c.get("inside").and_then(J::as_object);
        for k in names
            .iter()
            .chain(extra.keys().filter(|k| !names.contains(k)))
        {
            let Some(a) = all.get(k).or_else(|| extra.get(k)).cloned() else {
                continue;
            };
            let mut set: BTreeSet<i64> = [a.land].into_iter().collect();
            if let Some(v) = raw_inside.and_then(|r| r.get(k)).and_then(J::as_array) {
                set.extend(v.iter().filter_map(J::as_i64));
            }
            inside.insert(a.id.clone(), set);
            areas.insert(a.scenario.clone(), a);
        }
        let actor_end = match c.get("boss_actor_end") {
            Some(J::Object(o)) => o
                .iter()
                .map(|(k, v)| {
                    let acts = match v {
                        J::Array(a) => a.iter().map(upper_slot).collect(),
                        other => vec![upper_slot(other)],
                    };
                    (k.to_uppercase(), acts)
                })
                .filter(|(_, v): &(String, Vec<String>)| !v.is_empty())
                .collect(),
            _ => [(
                "74D68DD5/1/48".to_string(),
                vec!["74D68DD5/2/49".to_string()],
            )]
            .into_iter()
            .collect(),
        };
        let return_zones = match c.get("return_zones") {
            Some(J::Object(o)) => o.clone(),
            _ => json!({"wall": {"bubble": 3, "zone": "10FF7418"}, "crota": {"bubble": 10, "zone": "D8D69CF0"},
                        "array": {"bubble": 9, "zone": "EA3EDD0C"}})
            .as_object()
            .cloned()
            .unwrap_or_default(),
        }
        .into_iter()
        .filter_map(|(k, v)| {
            let z = u32::from_str_radix(v.get("zone")?.as_str()?, 16).ok()?;
            Some((k, (v.get("bubble").and_then(J::as_i64)?, z)))
        })
        .collect();
        let beacon = s.get("xdr_instance_beacon").and_then(J::as_object);
        let beacons =
            beacon.is_some() && crate::share::handler_listed(s, "instance_beacon_x360.py");
        let end_clear = match beacon.and_then(|b| b.get("end_clear")) {
            Some(J::Object(o)) => o.clone(),
            Some(_) => Map::new(),
            None => json!({"crota": {"delay_s": 2.0}, "array": {"delay_s": 2.0}, "rasputin": {"delay_s": 2.0}})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        }
        .into_iter()
        .filter(|(_, v)| v.get("enabled") != Some(&J::Bool(false)))
        .map(|(k, v)| {
            let b = v.get("bubbles").and_then(J::as_array).map(|a| a.iter().filter_map(J::as_i64).collect::<Vec<_>>()).filter(|v| !v.is_empty());
            (k, (f(v.get("delay_s"), 2.0), b))
        })
        .collect();
        Some(AreaCfg {
            areas,
            inside,
            boss_names: c
                .get("boss_names")
                .and_then(J::as_object)
                .cloned()
                .unwrap_or_default(),
            actor_end,
            boss_slain: c.get("boss_slain").and_then(J::as_bool).unwrap_or(true),
            boss_needs_kill: c
                .get("boss_needs_kill")
                .and_then(J::as_bool)
                .unwrap_or(true),
            boss_kill_window_s: f(c.get("boss_kill_window_s"), 6.0),
            notice_delay_s: f(c.get("boss_notice_delay_s"), 4.0),
            boss_s: f(c.get("boss_s"), 20.0),
            auto_leave_s: f(c.get("auto_leave_s"), 0.0),
            return_zones,
            beacons,
            end_clear,
        })
    }

    /// The area an instance of this scenario plays (`plan.by_scenario[base_name]`; WALL-B own sections keep the "@").
    pub fn area_of(&self, scenario: &str) -> Option<&Area> {
        self.areas.get(scenario).or_else(|| {
            self.areas
                .get(scenario.split('@').next().unwrap_or(scenario))
        })
    }
}

/// Y7: a return the patrol launch took (`engine.xdr_return`: `_return_cfg`'s record), for the beacon layer's back moment
/// (`_return_teleport` + "THE COSMODROME"): the area left, the start bubble, the exact return point (`_exit_point` of the
/// fleet's captured entry; None = "coarse only").
#[derive(Clone, Debug, PartialEq)]
pub struct Ret {
    pub area: Option<String>,
    pub start: Option<i64>,
    pub zone: Option<u32>,
    pub exit: Option<[f64; 3]>,
}

/// The host's part: the config, the return book (pending returns by character).
pub struct AreaLayer {
    pub cfg: Arc<AreaCfg>,
    pub book: LaunchBook,
    /// Y7: character -> the return its patrol launch took (read once by the patrol instance's beacon layer)
    pub returns: std::sync::Mutex<std::collections::HashMap<i64, Ret>>,
}

impl AreaLayer {
    pub fn from_settings(s: &Map<String, J>, base: &Path) -> Option<AreaLayer> {
        Some(AreaLayer {
            cfg: Arc::new(AreaCfg::from_settings(s, base)?),
            book: LaunchBook::default(),
            returns: Default::default(),
        })
    }

    /// Y7: the return a character's patrol launch took (once)
    pub fn take_return(&self, character: i64) -> Option<Ret> {
        self.returns.lock().ok()?.remove(&character)
    }

    pub fn feature(&self, scenario: &str) -> Option<AreaFeature> {
        let area = self.cfg.area_of(scenario)?.clone();
        Some(AreaFeature {
            cfg: self.cfg.clone(),
            area,
            claims: BTreeMap::new(),
            dead_actors: BTreeSet::new(),
            ended: None,
            cleared: false,
            registry: None,
        })
    }

    /// `_return_cfg` at the patrol launch: the character's armed return -> (start bubble handle, zone) + the `instance` line fields.
    pub fn arrival(
        &self,
        character: i64,
        row: i64,
        now: f64,
    ) -> (Option<(i32, Option<u32>)>, Option<J>) {
        let Some((p, expired)) = self.book.take(character, row, now, RETURN_TTL_S) else {
            return (None, None);
        };
        let after = ((now - p.t) * 10.0).round() / 10.0;
        if expired {
            return (
                None,
                Some(json!({"return": "expired", "area": p.phase, "after_s": after})),
            );
        }
        let start = p.start.map(|(b, z)| ((b << 3) as i32, z));
        if let Ok(mut r) = self.returns.lock() {
            r.insert(
                character,
                Ret {
                    area: p.phase.clone(),
                    start: p.start.map(|s| s.0),
                    zone: p.start.and_then(|s| s.1),
                    exit: p.place,
                },
            );
        }
        (
            start,
            Some(
                json!({"return": "launch", "area": p.phase, "start_bubble": p.start.map(|s| s.0),
                        "start_zone": p.start.and_then(|s| s.1).map(|z| format!("{z:08X}")), "character_id": character}),
            ),
        )
    }
}

const NOTICE_KEY: u64 = 1;
const LEAVE_KEY: u64 = 2;
const CLEAR_KEY: u64 = 3;

pub struct AreaFeature {
    cfg: Arc<AreaCfg>,
    area: Area,
    claims: BTreeMap<String, frontier_instance::Millis>,
    dead_actors: BTreeSet<String>,
    /// when the boss ended (ms)
    ended: Option<frontier_instance::Millis>,
    cleared: bool,
    /// the host's registry: the ended boss for SocialFacts `boss_ended` (/reset-instance's refusal)
    registry: Option<Arc<crate::service::Registry>>,
}

impl AreaFeature {
    pub fn with_registry(mut self, r: Arc<crate::service::Registry>) -> AreaFeature {
        self.registry = Some(r);
        self
    }
}

fn log(api: &mut InstanceApi<'_>, fields: J) {
    let mut n = LogNote::new("instance");
    if let Some(o) = fields.as_object() {
        for (k, v) in o {
            let k = crate::raid::intern(k);
            n = match v {
                J::Bool(b) => n.b(k, *b),
                J::Number(x) if x.is_i64() => n.i(k, x.as_i64().unwrap_or(0)),
                J::String(s) => n.s(k, s.clone()),
                J::Null => n,
                other => n.j(k, other.to_string()),
            };
        }
    }
    api.log(n);
}

impl AreaFeature {
    fn boss_name(&self) -> String {
        self.cfg
            .boss_names
            .get(&self.area.id)
            .and_then(J::as_str)
            .unwrap_or(&self.area.name)
            .to_uppercase()
    }

    /// `_boss_killed` (X649)
    fn killed(&self, now: frontier_instance::Millis, text: &str) -> bool {
        let mut slots = vec![text.to_string()];
        let p: Vec<&str> = text.split('/').collect();
        if p.len() == 3 && p[1] == "1" {
            if let Ok(i) = p[2].parse::<i64>() {
                slots.push(format!("{}/2/{}", p[0], i + 1));
            }
        }
        let win = (self.cfg.boss_kill_window_s * 1000.0) as u64;
        slots.iter().any(|k| {
            self.claims
                .get(k)
                .is_some_and(|t| now.saturating_sub(*t) <= win)
        })
    }

    /// `boss_slain` (+ `_record_end`)
    fn slain(&mut self, api: &mut InstanceApi<'_>, how: &str) {
        if self.ended.is_some() {
            return;
        }
        self.ended = Some(api.now());
        if let (Some(r), Some(b)) = (&self.registry, &self.area.boss_slot) {
            r.note_boss_ended(api.view().host_id(), b);
        }
        if let Some((d, _)) = self.cfg.end_clear.get(&self.area.id) {
            api.schedule_in(CLEAR_KEY, (d * 1000.0) as u64);
        }
        if !self.cfg.boss_slain || !self.area.guard {
            return;
        }
        let name = self.boss_name();
        let members = api.view().members().len();
        let delay = (self.cfg.notice_delay_s * 1000.0) as u64;
        let auto = self.cfg.beacons && self.cfg.auto_leave_s > 0.0;
        if self.cfg.beacons {
            api.schedule_in(NOTICE_KEY, delay);
            if auto {
                api.schedule_in(LEAVE_KEY, delay + (self.cfg.auto_leave_s * 1000.0) as u64);
            }
        }
        log(
            api,
            json!({"boss": "slain", "area": self.area.id, "boss_name": name, "links": members, "told": if self.cfg.beacons { members } else { 0 },
                   "countdown_s": self.cfg.boss_s, "how": how,
                   "hint": "PT3-C: the boss squad is down; every link in the area gets the SLAIN countdown (the squad state is shared by the fireteam)"}),
        );
    }

    fn notices(&self, api: &mut InstanceApi<'_>) {
        let name = self.boss_name();
        let auto = self.cfg.auto_leave_s > 0.0;
        let (text, countdown, ttl) = if auto {
            (
                format!("{name} SLAIN - RETURNING TO THE COSMODROME"),
                Some(self.cfg.auto_leave_s),
                self.cfg.auto_leave_s,
            )
        } else {
            (
                format!("{name} SLAIN - LEAVE AT THE BEACON"),
                None,
                self.cfg.boss_s,
            )
        };
        for m in api.view().members() {
            api.publish(WorldEvent::notice(Notice {
                account_id: m.identity.account_id,
                nid: "slain".into(),
                title: text.clone(),
                sub: String::new(),
                countdown_s: countdown,
                ttl_s: ttl,
                cls: None,
                cancel: false,
            }));
        }
    }

    /// `_auto_leave_due` -> instance_beacon `auto_leave` per member (X1d: the beacon layer's own exit, crate::beacon: the leader takes
    /// the fireteam back, a member waits for the leader's return, ENTER-1's stranded member leaves alone): looped back into this
    /// instance as Command "auto_leave" [account_id, character_id, area], the same command frontier-server routes for wall_x360's
    /// "auto_leave" world event. One path for both (X5's request 07:27Z, X7's 07:46Z).
    fn auto_leave(&self, api: &mut InstanceApi<'_>) {
        for m in api.view().members() {
            api.publish(loopback(Command::Feature {
                name: "auto_leave".into(),
                args: vec![
                    m.identity.account_id.to_string(),
                    m.identity.character_id.to_string(),
                    self.area.id.clone(),
                ],
            }));
        }
        log(api, json!({"auto_leave": "asked", "area": self.area.id}));
    }
}

impl Feature for AreaFeature {
    fn name(&self) -> &'static str {
        "instance_area"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::Custom { .. } => {
                if let Some((topic, k)) = ev.payload::<SquadKill>() {
                    if topic != SQUAD_KILL && topic != SQUAD_WIPED {
                        return;
                    }
                    let text = slot_text(&k.slot);
                    if k.death.is_some() {
                        self.claims.insert(text.clone(), api.now());
                    }
                    if topic != SQUAD_WIPED || self.area.boss_slot.as_deref() != Some(text.as_str())
                    {
                        return;
                    }
                    if self.cfg.actor_end.contains_key(&text) {
                        log(
                            api,
                            json!({"boss": "not slain", "area": self.area.id, "slot": text,
                                        "hint": "SP7: an actor-form boss ends on its actor's death flag; the squad's 0 alive is not"}),
                        );
                        return;
                    }
                    if self.cfg.boss_needs_kill && !self.killed(api.now(), &text) {
                        log(
                            api,
                            json!({"boss": "not slain", "area": self.area.id, "slot": text,
                                        "hint": "X649: the boss squad shows 0 alive but no unit death of it was claimed (a despawn / teleport, not a kill)"}),
                        );
                        return;
                    }
                    self.slain(api, "squad");
                } else if let Some((SENSE, s)) = ev.payload::<SenseChange>() {
                    // SP7 actor_death: +0x30 0 -> 1 of a mapped actor, reported by the bubble's holder
                    let actor = slot_text(&s.key);
                    let Some(boss) = self.area.boss_slot.clone() else {
                        return;
                    };
                    let Some(acts) = self.cfg.actor_end.get(&boss).filter(|a| a.contains(&actor))
                    else {
                        return;
                    };
                    let flag = |m: &frontier_features::bus::Flat| {
                        m.get(&0x30).copied().unwrap_or(0.0) as i64
                    };
                    if flag(&s.after) == 0 || flag(&s.before) != 0 {
                        return;
                    }
                    let v = api.view();
                    let holder = v.holder(s.bubble.unwrap_or(64));
                    let me = v.member(s.link).map(|m| m.identity.machine);
                    if holder.is_some() && holder != me {
                        return;
                    }
                    self.dead_actors.insert(actor.clone());
                    if acts.iter().all(|a| self.dead_actors.contains(a)) && self.ended.is_none() {
                        log(
                            api,
                            json!({"boss": "actor died", "area": self.area.id, "slot": boss, "actor": actor,
                                        "hint": "SP7: the actor's Sense +0x30 0 -> 1 is the boss's death (her squad's 0 alive is not)"}),
                        );
                        self.slain(api, "actor");
                    }
                }
            }
            InstanceEvent::Timer { key } if *key == NOTICE_KEY => self.notices(api),
            InstanceEvent::Timer { key } if *key == LEAVE_KEY => self.auto_leave(api),
            InstanceEvent::Timer { key } if *key == CLEAR_KEY => {
                if self.cleared {
                    return;
                }
                self.cleared = true;
                let bubbles: Vec<i64> = self
                    .cfg
                    .end_clear
                    .get(&self.area.id)
                    .and_then(|(_, b)| b.clone())
                    .unwrap_or_else(|| {
                        self.cfg
                            .inside
                            .get(&self.area.id)
                            .map(|s| s.iter().copied().collect())
                            .unwrap_or_default()
                    });
                for b in &bubbles {
                    api.publish(loopback(Command::Feature {
                        name: "clear_bubble".into(),
                        args: vec![b.to_string(), format!("end_clear {}", self.area.id)],
                    }));
                }
                let mut n = LogNote::new("instance_beacon_end_clear");
                n = n.s("area", self.area.id.clone()).l("bubbles", bubbles);
                api.log(n);
            }
            _ => {}
        }
    }
}
