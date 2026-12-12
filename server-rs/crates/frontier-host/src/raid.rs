//! XeniaDestiny handlers/instance_beacon_x360.py, its RAID LAYER (CROTA-R5, RAID2-S, RAID4, RAID-DZ, RAID-WF, RF-1; X1, wave 3), as an
//! instance Feature the host adds to every instance while `xdr_instance_beacon.raid` is on and the world beacons file
//! (`world_beacons_file`, prod: server/instances/moon_beacons.json) has a "raid" section.
//!
//! Ported (the Python function each mirrors is named on the item):
//! * `load_raid`, `_launch_spec`, `base_name` (plain `@` cut; WALL-B's own sections are not raid scenarios);
//! * X649's claims (`_install_raid_claims` / `_note_raid_claim` / `_raid_killed`): a squad fall with a claimed unit death, instance-wide,
//!   from frontier-features' `squad_kill` / `squad_wiped` bus events (their `death`);
//! * `raid_wiped` -> `_raid_slain` -> `_phase_done`: once per instance the phase ends: the launch countdown notice ("slain") after
//!   notice_delay_s, the launch into the next phase (or "RAID COMPLETE" and the return) next_s / complete_s later, `raid_complete` on the
//!   bus after the last phase (RF-1 `_raid_complete_event`: character ids + the members' XUIDs), the darkness seam told
//!   (`raid_darkness_wipe`'s "the phase is done" = Command "darkness_raid_done", X3's darkness feature);
//! * `_launch_targets`: one chain per live member (ContentEvent::Chain = `control.queue_character` "chain <row> <s>", serial
//!   "beacon:enter:raid:<row>:<seq>"), launch_stagger_s apart, HELL-3's chain_s lead for 2+ targets, the pending launch remembered by
//!   character ([`LaunchBook`]; the host applies the return's start bubble / zone when that console's launch makes its instance);
//! * `raid_gate` / `_gate_record` / `_gate_open` / `_queue_on_holder`: the princes' gate, its host commands run by the bubble's holder
//!   (looped back into the instance as Command "sandbox_ctl" [runner character, cmd, args...]: X3 runs sandbox_ctl's objects / spawn);
//! * `_boss_vanished` / `_vanish_check` (RAID-WF): a not_slain looked at again vanish_s later (slain / counted / skipped / back / lost /
//!   replaced; "back" = the origin console's own squad row shows the squad alive again, Y9);
//! * `raid_darkness_wipe` -> `raid_restart` (RAID-DZ): darkness's world event "raid_wipe" (looped back into the instance by the actor)
//!   restarts the phase once per wipe: the gate forgotten, the notice, the relaunch of every live member into the phase row after
//!   delay_s; outside a raid phase the darkness feature is told "darkness_raid_done" at the first member (its restart is then refused, as
//!   the Python seam's {"ok": False}).
//!
//! Left out (NOTES_X1 X1-19): the clones (RAID3-M: needs the boss placement record of the script), Crota's shield (NETOPS-2: netops
//! unit_watch / unit_set), the adds' respawn policy (`raid_respawn`: frontier-features' respawn policy), the clear_on_end squad clear
//! (sent as Command "clear_bubble" [bubble, why] for X3), RAID-CH1's `_reset_chained`
//! (WorldServer), BEACON_FT-14 CHAINED, the arrival watch (body check, placement, walk-off quiet) and every beacon / prompt / marker path.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use frontier_features::bus::{SquadKill, SQUAD_KILL, SQUAD_WIPED};
use frontier_instance::{
    Command, ContentEvent, Feature, InstanceApi, InstanceEvent, LinkId, LogNote, Notice,
    OpaqueValue, Record, SlotKey, WorldEvent,
};
use serde_json::{json, Map, Value as J};

mod mech;
pub use mech::{Clones, Shield};

/// The topic of a world event an instance's feature publishes to have a [`Command`] run in its OWN instance (the actor loops it back
/// instead of publishing it): the raid layer's darkness seam and host commands.
pub const LOOPBACK: &str = "instance_command";

/// RAID_KILL_WINDOW_S: a claimed death this recent counts as the kill of a squad at 0 alive.
pub const KILL_WINDOW_S: f64 = 8.0;
/// RESTART_GUARD_S: after a restart's relaunch is due, another ask is still the same wipe.
pub const RESTART_GUARD_S: f64 = 20.0;
pub const RUNNER_WAIT_S: f64 = 1.5;
pub const RUNNER_TRIES: u32 = 8;

// ---- settings and data ----------------------------------------------------------------------------------------------------------------

/// `xdr_instance_beacon` (the raid's keys, DEFAULTS of the Python).
#[derive(Clone, Debug, PartialEq)]
pub struct RaidCfg {
    pub chain_s: f64,
    pub launch_stagger_s: f64,
    pub launch_lead_s: f64,
    pub launch_ttl_s: f64,
    pub vanish_s: f64,
    pub vanish_max: u32,
    /// NETOPS-2 `raid_netops`: the clones' / wipe's netops forms and Crota's shield
    pub raid_netops: bool,
    /// the netops layer is composed and on (netops_x360.py + xdr_netops)
    pub netops: bool,
}

impl Default for RaidCfg {
    fn default() -> RaidCfg {
        RaidCfg {
            chain_s: 3.0,
            launch_stagger_s: 1.0,
            launch_lead_s: 1.5,
            launch_ttl_s: 240.0,
            vanish_s: 15.0,
            vanish_max: 2,
            raid_netops: false,
            netops: false,
        }
    }
}

impl RaidCfg {
    /// None unless `xdr_instance_beacon` is composed (instance_beacon_x360.py listed) with `raid` true; -> (cfg, world file).
    pub fn from_settings(s: &Map<String, J>) -> Option<(RaidCfg, String)> {
        let c = s.get("xdr_instance_beacon")?.as_object()?;
        if !crate::share::handler_listed(s, "instance_beacon_x360.py") || !truthy(c.get("raid")) {
            return None;
        }
        let file = c.get("world_beacons_file")?.as_str()?.to_string();
        let d = RaidCfg::default();
        let f = |k: &str, d: f64| c.get(k).and_then(J::as_f64).unwrap_or(d);
        Some((
            RaidCfg {
                chain_s: f("chain_s", d.chain_s),
                launch_stagger_s: f("launch_stagger_s", d.launch_stagger_s),
                launch_lead_s: f("launch_lead_s", d.launch_lead_s),
                launch_ttl_s: f("launch_ttl_s", d.launch_ttl_s),
                vanish_s: f("vanish_s", d.vanish_s),
                vanish_max: f("vanish_max", 2.0).max(0.0) as u32,
                raid_netops: truthy(c.get("raid_netops")),
                netops: crate::share::handler_listed(s, "netops_x360.py")
                    && s.get("xdr_netops")
                        .and_then(J::as_object)
                        .is_some_and(|n| n.get("on") != Some(&J::Bool(false))),
            },
            file,
        ))
    }
}

fn truthy(v: Option<&J>) -> bool {
    match v {
        None | Some(J::Null) => false,
        Some(J::Bool(b)) => *b,
        Some(J::Number(n)) => n.as_f64() != Some(0.0),
        Some(J::String(s)) => !s.is_empty(),
        Some(J::Array(a)) => !a.is_empty(),
        Some(J::Object(o)) => !o.is_empty(),
    }
}

/// One phase of the raid section.
#[derive(Clone, Debug, PartialEq)]
pub struct Phase {
    pub id: String,
    pub scenario: String,
    pub row: i64,
    pub boss: String,
    pub boss_name: String,
    pub label: String,
    pub start_quiet: Vec<String>,
    pub next: Option<String>,
    pub index: usize,
    pub gate: Option<Gate>,
    /// parsed but not run here (left out: X1-19)
    pub adds: Option<J>,
    pub clones: Option<J>,
    pub shield: Option<J>,
}

/// `_raid_gate_spec`.
#[derive(Clone, Debug, PartialEq)]
pub struct Gate {
    pub slots: Vec<String>,
    pub bubble: u8,
    pub objects: Vec<String>,
    pub spawn: Vec<String>,
    pub units: i64,
    pub objects_s: f64,
    pub spawn_s: f64,
    pub title: String,
    pub sub: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Return {
    pub row: i64,
    pub scenario: Option<String>,
    /// (bubble index, zone)
    pub start: Option<(i64, Option<u32>)>,
    pub place: Option<[f64; 3]>,
    pub quiet: Vec<String>,
}

/// `load_raid`'s result.
#[derive(Clone, Debug, PartialEq)]
pub struct RaidSpec {
    pub name: String,
    pub phases: Vec<Phase>,
    pub ret: Option<Return>,
    pub next_s: f64,
    pub complete_s: f64,
    pub notice_delay_s: f64,
    /// (bubbles, delay_s)
    pub clear_on_end: Option<(Vec<u8>, f64)>,
    pub phase_title: String,
    pub phase_sub: String,
    pub complete_title: String,
    pub complete_sub: Option<String>,
}

/// `_launch_spec`'s result.
#[derive(Clone, Debug, PartialEq)]
pub struct LaunchSpec {
    pub row: i64,
    pub start: Option<(i64, Option<u32>)>,
    pub place: Option<[f64; 3]>,
    pub quiet: Vec<String>,
    pub label: String,
    pub phase: Option<String>,
}

fn quiet_list(v: Option<&J>) -> Vec<String> {
    match v {
        Some(J::String(s)) => vec![s.clone()],
        Some(J::Array(a)) => a
            .iter()
            .map(|x| x.as_str().map_or_else(|| x.to_string(), str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

fn text_of(v: &J) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_string)
}

fn slot_list(what: &str, v: Option<&J>) -> Result<Vec<String>, String> {
    let out: Vec<String> = v
        .and_then(J::as_array)
        .map(|a| a.iter().map(|x| text_of(x).to_uppercase()).collect())
        .unwrap_or_default();
    if out.iter().any(|x| x.split('/').count() != 3) {
        return Err(format!("{what}: a slot is not BUNDLE/T/I"));
    }
    Ok(out)
}

fn num(v: Option<&J>, d: f64) -> f64 {
    v.and_then(J::as_f64).unwrap_or(d)
}

fn upper_or(v: Option<&J>, d: &str) -> String {
    match v {
        Some(J::String(s)) if !s.is_empty() => s.to_uppercase(),
        Some(J::Null) | None => d.to_string(),
        Some(J::String(_)) => d.to_string(),
        Some(x) => x.to_string().to_uppercase(),
    }
}

impl RaidSpec {
    /// `load_raid` over the world file's document: None when it has no "raid" object; Err on a malformed section.
    pub fn from_doc(raw: &J) -> Result<Option<RaidSpec>, String> {
        let Some(r) = raw.get("raid").and_then(J::as_object) else {
            return Ok(None);
        };
        let empty = Vec::new();
        let list = r.get("phases").and_then(J::as_array).unwrap_or(&empty);
        let mut phases = Vec::new();
        for (i, ph) in list.iter().enumerate() {
            let id = ph
                .get("id")
                .map(text_of)
                .ok_or("raid phase without an id")?;
            let boss = ph
                .get("boss")
                .map(text_of)
                .ok_or(format!("raid phase {id}: no boss"))?
                .to_uppercase();
            if boss.split('/').count() != 3 {
                return Err(format!("raid phase {id}: boss {boss:?} is not BUNDLE/T/I"));
            }
            let gate = match ph.get("gate").filter(|g| !g.is_null()) {
                None => None,
                Some(g) => {
                    let gs = Gate {
                        slots: slot_list(&format!("raid phase {id} gate"), g.get("slots"))?,
                        bubble: num(g.get("bubble"), 8.0) as i64 as u8,
                        objects: slot_list(
                            &format!("raid phase {id} gate objects"),
                            g.get("objects"),
                        )?,
                        spawn: slot_list(&format!("raid phase {id} gate spawn"), g.get("spawn"))?,
                        units: num(g.get("units"), 1.0) as i64,
                        objects_s: num(g.get("objects_s"), 2.0),
                        spawn_s: num(g.get("spawn_s"), 8.0),
                        title: upper_or(g.get("title"), ""),
                        sub: upper_or(g.get("sub"), ""),
                    };
                    let b = num(g.get("bubble"), 8.0);
                    if gs.slots.is_empty() || !(0.0..64.0).contains(&b) || gs.units < 1 {
                        return Err(format!(
                            "raid phase {id}: gate needs slots, a bubble 0..63 and units >= 1"
                        ));
                    }
                    Some(gs)
                }
            };
            phases.push(Phase {
                scenario: ph
                    .get("scenario")
                    .map(text_of)
                    .ok_or(format!("raid phase {id}: no scenario"))?,
                row: ph
                    .get("row")
                    .and_then(J::as_i64)
                    .ok_or(format!("raid phase {id}: no row"))?,
                boss,
                boss_name: upper_or(ph.get("boss_name"), "THE BOSS"),
                label: upper_or(ph.get("label"), &id.to_uppercase()),
                start_quiet: quiet_list(ph.get("start_quiet")),
                next: ph.get("next").filter(|n| !n.is_null()).map(text_of),
                index: i,
                gate,
                adds: ph.get("adds").filter(|v| !v.is_null()).cloned(),
                clones: ph.get("clones").filter(|v| !v.is_null()).cloned(),
                shield: ph.get("shield").filter(|v| !v.is_null()).cloned(),
                id,
            });
        }
        let ids: BTreeSet<&str> = phases.iter().map(|p| p.id.as_str()).collect();
        if ids.len() != phases.len() {
            return Err("raid: two phases share an id".into());
        }
        let n = phases.len();
        for i in 0..n {
            if phases[i].next.is_none() && i + 1 < n && list[i].get("next").is_none() {
                phases[i].next = Some(phases[i + 1].id.clone());
            }
            if let Some(nx) = &phases[i].next {
                if !phases.iter().any(|p| &p.id == nx) {
                    return Err(format!(
                        "raid phase {}: next {nx:?} is not a phase",
                        phases[i].id
                    ));
                }
            }
        }
        let ret = match r.get("return").filter(|v| truthy(Some(v))) {
            None => None,
            Some(rt) => {
                let start = match rt.get("start_bubble").filter(|v| !v.is_null()) {
                    None => None,
                    Some(sb) => Some((
                        sb.as_i64().ok_or("raid return: start_bubble")?,
                        match rt.get("start_zone").filter(|v| !v.is_null()) {
                            None => None,
                            Some(z) => Some(
                                u32::from_str_radix(&text_of(z), 16)
                                    .map_err(|_| "raid return: start_zone is not hex")?,
                            ),
                        },
                    )),
                };
                let place = match rt.get("place").filter(|v| !v.is_null()) {
                    None => None,
                    Some(p) => {
                        let v: Vec<f64> = p
                            .as_array()
                            .map(|a| a.iter().filter_map(J::as_f64).collect())
                            .unwrap_or_default();
                        if v.len() != 3 {
                            return Err("raid return: place needs 3 numbers".into());
                        }
                        Some([v[0], v[1], v[2]])
                    }
                };
                Some(Return {
                    row: rt
                        .get("row")
                        .and_then(J::as_i64)
                        .ok_or("raid return: row")?,
                    scenario: rt.get("scenario").filter(|v| !v.is_null()).map(text_of),
                    start,
                    place,
                    quiet: quiet_list(rt.get("quiet")),
                })
            }
        };
        let clear_on_end = match r.get("clear_on_end").and_then(J::as_object) {
            None => None,
            Some(ce) => {
                let b: Vec<i64> = ce
                    .get("bubbles")
                    .and_then(J::as_array)
                    .map(|a| a.iter().filter_map(J::as_i64).collect())
                    .unwrap_or_default();
                if b.is_empty() || !b.iter().all(|x| (0..64).contains(x)) {
                    return Err("raid clear_on_end: bubbles must be 0..63 (at least one)".into());
                }
                Some((
                    b.iter().map(|x| *x as u8).collect(),
                    num(ce.get("delay_s"), 4.0),
                ))
            }
        };
        let s = |k: &str| r.get(k).filter(|v| truthy(Some(v))).map(text_of);
        Ok(Some(RaidSpec {
            name: s("name")
                .unwrap_or_else(|| "THE RAID".into())
                .to_uppercase(),
            phases,
            ret,
            next_s: num(r.get("next_s"), 12.0),
            complete_s: num(r.get("complete_s"), 30.0),
            notice_delay_s: num(r.get("notice_delay_s"), 4.0),
            clear_on_end,
            phase_title: s("phase_title").unwrap_or_default(),
            phase_sub: s("phase_sub").unwrap_or_default(),
            complete_title: s("complete_title").unwrap_or_else(|| "RAID COMPLETE".into()),
            complete_sub: r.get("complete_sub").filter(|v| !v.is_null()).map(text_of),
        }))
    }

    /// The world file (resolved as activity_settings' `/rpcs3/XeniaDestiny/` rule) -> its raid section.
    pub fn load(file: &str, base: &Path) -> Result<Option<RaidSpec>, String> {
        let p: PathBuf = crate::activity_settings::resolve(file, base);
        let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let doc: J = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
        RaidSpec::from_doc(&doc)
    }

    pub fn by_id(&self, id: &str) -> Option<&Phase> {
        self.phases.iter().find(|p| p.id == id)
    }

    /// `_raid_phase_of`: the phase whose scenario is this instance's (`base_name`).
    pub fn phase_of(&self, scenario: &str) -> Option<&Phase> {
        let base = scenario.split('@').next().unwrap_or(scenario);
        self.phases.iter().find(|p| p.scenario == base)
    }

    /// `_launch_spec` for "return" or a phase id.
    pub fn launch_spec(&self, value: &str) -> Option<LaunchSpec> {
        if value == "return" {
            let r = self.ret.as_ref()?;
            return Some(LaunchSpec {
                row: r.row,
                start: r.start,
                place: r.place,
                quiet: r.quiet.clone(),
                label: "THE HELLMOUTH".into(),
                phase: Some("return".into()),
            });
        }
        let ph = self.by_id(value)?;
        Some(LaunchSpec {
            row: ph.row,
            start: None,
            place: None,
            quiet: ph.start_quiet.clone(),
            label: ph.label.clone(),
            phase: Some(ph.id.clone()),
        })
    }
}

/// Python's `str.format(boss=, next=)` for the notice texts (only these two names occur).
fn fmt(t: &str, boss: &str, next: &str) -> String {
    t.replace("{boss}", boss).replace("{next}", next)
}

/// `_slot_text`.
pub fn slot_text(k: &SlotKey) -> String {
    format!("{:08X}/{}/{}", k.bundle, k.kind, k.index)
}

// ---- the launch book (STATE launch_pending + seq) -----------------------------------------------------------------------------------

/// One pending launch (`_launch_targets`' STATE["launch_pending"] entry).
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub row: i64,
    pub start: Option<(i64, Option<u32>)>,
    pub place: Option<[f64; 3]>,
    pub quiet: Vec<String>,
    /// wall seconds (unix) when it was queued
    pub t: f64,
    pub why: String,
    pub phase: Option<String>,
    pub serial: String,
}

/// The process-wide launch state the instances write and the host reads at a launch: pending launches by character id, the serial
/// counter (`STATE["seq"]`), and the start override handed from a launch to the instance it creates.
#[derive(Clone, Default)]
pub struct LaunchBook(Arc<Mutex<BookInner>>);

#[derive(Default)]
struct BookInner {
    pending: HashMap<i64, Pending>,
    seq: u64,
    starts: HashMap<LinkId, (i64, Option<u32>)>,
}

impl LaunchBook {
    fn with<R>(&self, f: impl FnOnce(&mut BookInner) -> R) -> R {
        let mut g = match self.0.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        f(&mut g)
    }

    pub fn next_seq(&self) -> u64 {
        self.with(|b| {
            b.seq += 1;
            b.seq
        })
    }

    pub fn put(&self, character: i64, p: Pending) {
        self.with(|b| {
            b.pending.insert(character, p);
        })
    }

    pub fn pending(&self, character: i64) -> Option<Pending> {
        self.with(|b| b.pending.get(&character).cloned())
    }

    /// `_launch_cfg`'s consumption: the character's pending launch when its row is the launched row. -> (pending, expired)
    pub fn take(&self, character: i64, row: i64, now: f64, ttl_s: f64) -> Option<(Pending, bool)> {
        self.with(|b| {
            if b.pending.get(&character)?.row != row {
                return None;
            }
            let p = b.pending.remove(&character)?;
            let expired = now - p.t > ttl_s;
            Some((p, expired))
        })
    }

    pub fn set_start(&self, link: LinkId, start: (i64, Option<u32>)) {
        self.with(|b| {
            b.starts.insert(link, start);
        })
    }

    pub fn take_start(&self, link: LinkId) -> Option<(i64, Option<u32>)> {
        self.with(|b| b.starts.remove(&link))
    }
}

// ---- the sans-IO core ----------------------------------------------------------------------------------------------------------------

/// A member as the raid sees it (`_instance_members`' engines).
#[derive(Clone, Debug, PartialEq)]
pub struct RMember {
    pub link: u64,
    pub account: i64,
    pub character: i64,
    /// a transfer order is under way (`_transferring`)
    pub transferring: bool,
}

/// A later step (`_later`'s closures).
#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    /// `_phase_done.show`
    Show {
        origin: u64,
        title: String,
        sub: String,
        wait: f64,
    },
    /// `_phase_done.go`
    Launch {
        origin: u64,
        phase: String,
        target: String,
    },
    /// `_launch_targets.go` for member k > 0
    Chain {
        link: u64,
        character: i64,
        row: i64,
        chain_s: f64,
        serial: String,
    },
    /// `_gate_open.cmd`
    GateCmd {
        origin: u64,
        phase: String,
        kind: String,
        args: Vec<String>,
    },
    /// `_queue_on_holder.again`
    Holder {
        origin: u64,
        bubble: u8,
        kind: String,
        args: Vec<String>,
        serial: String,
        note: &'static str,
        phase: String,
        tries: u32,
    },
    /// `_boss_vanished.look`
    Vanish {
        origin: u64,
        phase: String,
        slot: String,
        role: &'static str,
        t0: f64,
    },
    /// `raid_restart.go`
    Relaunch {
        origin: u64,
        phase: String,
        by: String,
    },
    /// RAID2-S `raid_clear_tick` once due (clear_on_end)
    Clear { bubbles: Vec<u8>, phase: String },
}

/// What the core does to the world (the Python's hub / control queue / scheduler / xdr_events / log).
pub trait RaidEnv {
    /// seconds (the Python's monotonic clock)
    fn now(&self) -> f64;
    /// unix seconds (`time.time()`)
    fn wall(&self) -> f64;
    /// the live members of the instance, member order (`_instance_members`)
    fn members(&self) -> Vec<RMember>;
    /// `_bubble_runner`: the member holding `bubble` (None: the origin runs it)
    fn holder(&self, bubble: u8) -> Option<RMember>;
    fn later(&mut self, delay_s: f64, job: Job);
    /// `_hub().show_for(m, nid, title, sub, countdown_s, ttl_s, style="default"[, cls])`
    #[allow(clippy::too_many_arguments)]
    fn notice(
        &mut self,
        m: &RMember,
        nid: &str,
        title: &str,
        sub: &str,
        countdown: Option<f64>,
        ttl: f64,
        cls: Option<&str>,
    );
    fn cancel(&mut self, m: &RMember, nid: &str);
    /// `control.queue_character({"cmd": "chain", "args": [row, chain_s], "player": character})`
    fn chain(&mut self, character: i64, row: i64, chain_s: f64, serial: &str);
    /// `_queue_host({"cmd", "args", "character_id"})`
    fn host_cmd(&mut self, runner: i64, cmd: &str, args: &[String], serial: &str);
    /// `xdr_events.emit(topic, **fields)`
    fn event(&mut self, topic: &str, fields: J);
    /// the XUID of a member's console (`_hub().player_for_engine`)
    fn player(&self, m: &RMember) -> Option<String>;
    /// raid_darkness_wipe's refusal from now on (Command "darkness_raid_done")
    fn darkness_done(&mut self);
    /// the squad clear of clear_on_end (squad_objectives.clear_bubble: X3)
    fn clear_bubble(&mut self, bubble: u8, why: &str);
    /// the instance's host id (netops requests name it)
    fn host_id(&self) -> u64;
    /// BEACON_FT-14 `fleet.CHAINED[aid]`: this member leaves by a launch with its fireteam (X5's regroup filter: Command
    /// "regroup_chained" [account_id] in this instance)
    fn chained(&mut self, _account: i64) {}
    /// a netops world event ("netops_watch" / "netops_unwatch" / "netops_set" / "netops_kill"; frontier-server netops)
    fn netops(&mut self, topic: &str, fields: J);
    /// `_log(note, **fields)`; `note` without the "instance_beacon_" prefix
    fn log(&mut self, note: &'static str, fields: J);
    /// `engine.squads[_slot_key(slot)]["alive"]` of the member's link: the last alive count (+0xC) its console reported for the
    /// squad (Y9: `_vanish_check`'s "back"). None = never reported.
    fn squad_alive(&self, _link: u64, _slot: &str) -> Option<i64> {
        None
    }
}

struct Restart {
    due: f64,
    by: String,
    asks: u32,
    n: u32,
}

/// One instance's raid state (the Python's holder.__dict__ xdr_raid_* entries).
pub struct Raid {
    spec: Arc<RaidSpec>,
    cfg: RaidCfg,
    book: LaunchBook,
    /// the index of this instance's phase
    phase: Option<usize>,
    claims: BTreeMap<String, f64>,
    done: BTreeSet<String>,
    /// gate records per phase: slot -> time; `_open` = opened
    gate: BTreeMap<String, (BTreeMap<String, f64>, bool)>,
    restart: BTreeMap<String, Restart>,
    vanish: BTreeMap<String, (u32, bool)>,
    told_darkness: bool,
    /// the boss squad's placement: (generation, when)
    placement: Option<(i64, f64)>,
    clones_st: Option<mech::ClonesSt>,
    shield_st: Option<mech::ShieldSt>,
    health_watch: Option<String>,
    shield_watch: Option<String>,
}

fn r1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// `"%g" % x` for the chain's seconds argument (integers without a point).
pub fn pct_g(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        format!("{}", x as i64)
    } else {
        let s = format!("{x}");
        s
    }
}

impl Raid {
    pub fn new(spec: Arc<RaidSpec>, cfg: RaidCfg, book: LaunchBook, scenario: &str) -> Raid {
        let phase = spec.phase_of(scenario).map(|p| p.index);
        Raid {
            spec,
            cfg,
            book,
            phase,
            claims: BTreeMap::new(),
            done: BTreeSet::new(),
            gate: BTreeMap::new(),
            restart: BTreeMap::new(),
            vanish: BTreeMap::new(),
            told_darkness: false,
            placement: None,
            clones_st: None,
            shield_st: None,
            health_watch: None,
            shield_watch: None,
        }
    }

    /// `xdr_raid_done`: the phases of this instance whose boss is dead
    pub fn done_phases(&self) -> &BTreeSet<String> {
        &self.done
    }

    pub fn phase(&self) -> Option<&Phase> {
        self.phase.and_then(|i| self.spec.phases.get(i))
    }

    /// The first member event: outside a raid phase the darkness restart is refused from the start (`raid_darkness_wipe`'s
    /// "not in a raid phase").
    pub fn started(&mut self, env: &mut dyn RaidEnv) {
        if self.phase.is_none() && !self.told_darkness {
            self.told_darkness = true;
            env.darkness_done();
        }
    }

    /// `_note_raid_claim`
    pub fn claim(&mut self, env: &dyn RaidEnv, slot: &str) {
        self.claims.insert(slot.to_string(), env.now());
    }

    /// `_raid_killed`
    pub fn killed(&self, env: &dyn RaidEnv, text: &str, since: Option<f64>) -> bool {
        let mut slots = vec![text.to_string()];
        let parts: Vec<&str> = text.split('/').collect();
        if parts.len() == 3 && parts[1] == "1" {
            if let Ok(i) = parts[2].parse::<i64>() {
                slots.push(format!("{}/2/{}", parts[0], i + 1));
            }
        }
        let floor = since.unwrap_or(env.now() - KILL_WINDOW_S);
        slots
            .iter()
            .any(|k| self.claims.get(k).is_some_and(|t| *t >= floor))
    }

    /// `_raid_event` for "squad_wiped": the boss (`raid_wiped`) and the gate (`raid_gate`).
    pub fn wiped(&mut self, env: &mut dyn RaidEnv, origin: &RMember, slot: &str) {
        self.raid_wiped(env, origin, slot);
        self.raid_gate(env, origin, slot);
        self.clones_wiped(env, slot);
    }

    fn raid_wiped(
        &mut self,
        env: &mut dyn RaidEnv,
        origin: &RMember,
        text: &str,
    ) -> Option<String> {
        let ph = self.phase()?.clone();
        if ph.boss != text {
            return None;
        }
        if !self.killed(env, text, None) {
            env.log(
                "raid_phase",
                json!({"what": "not_slain", "phase": ph.id, "slot": text,
                       "hint": "X649: the boss squad shows 0 alive but no unit death of it was claimed (a despawn, not a kill)"}),
            );
            self.vanished(env, origin, &ph, text, "boss");
            return None;
        }
        self.slain(env, origin, &ph)
    }

    /// `_raid_slain`
    fn slain(&mut self, env: &mut dyn RaidEnv, origin: &RMember, ph: &Phase) -> Option<String> {
        if !self.done.insert(ph.id.clone()) {
            return None;
        }
        env.darkness_done();
        self.phase_done(env, origin, ph);
        Some(ph.id.clone())
    }

    /// `_phase_done`
    fn phase_done(&mut self, env: &mut dyn RaidEnv, origin: &RMember, ph: &Phase) {
        let r = self.spec.clone();
        let nxt = ph.next.as_ref().and_then(|n| r.by_id(n));
        let delay = r.notice_delay_s;
        let (wait, title, sub, target) = match nxt {
            Some(n) => (
                r.next_s,
                fmt(&r.phase_title, &ph.boss_name, &n.label).to_uppercase(),
                fmt(&r.phase_sub, &ph.boss_name, &n.label).to_uppercase(),
                n.id.clone(),
            ),
            None => (
                r.complete_s,
                fmt(&r.complete_title, &ph.boss_name, "").to_uppercase(),
                fmt(
                    r.complete_sub
                        .as_deref()
                        .unwrap_or("{boss} SLAIN - RETURNING TO THE HELLMOUTH"),
                    &ph.boss_name,
                    "",
                )
                .to_uppercase(),
                "return".to_string(),
            ),
        };
        let members = env.members();
        env.log(
            "raid_phase",
            json!({"what": "slain", "phase": ph.id, "boss": ph.boss, "next": target, "members": members.len(),
                   "notice_in_s": delay, "launch_in_s": delay + wait, "character_id": origin.character}),
        );
        // KC-1 (research/chat/NOTES_KC1.md): every phase's boss kill on the bus for the chat's kill counts (Rust only: the Python
        // reference has no such event); the last phase also sends raid_complete
        self.boss_kill_event(env, ph, &members, nxt.is_none());
        if nxt.is_none() {
            self.complete_event(env, ph, &members);
        }
        env.later(
            delay,
            Job::Show {
                origin: origin.link,
                title,
                sub,
                wait,
            },
        );
        env.later(
            delay + wait,
            Job::Launch {
                origin: origin.link,
                phase: ph.id.clone(),
                target,
            },
        );
        if let Some((bubbles, d)) = &r.clear_on_end {
            // RAID2-S: the Python ran it on a member's tick once due (default delay = notice_delay_s); here a job of its own
            env.later(
                *d,
                Job::Clear {
                    bubbles: bubbles.clone(),
                    phase: ph.id.clone(),
                },
            );
        }
    }

    /// The members' character ids and XUIDs (each once, in member order).
    fn member_ids(env: &dyn RaidEnv, members: &[RMember]) -> (Vec<i64>, Vec<String>) {
        let mut ids: Vec<i64> = Vec::new();
        let mut players: Vec<String> = Vec::new();
        for m in members {
            if !ids.contains(&m.character) {
                ids.push(m.character);
            }
            if let Some(p) = env.player(m) {
                players.push(p.trim().to_uppercase());
            }
        }
        (ids, players)
    }

    /// KC-1 "raid_boss_kill" {character_ids, players, raid, phase, boss, last}: once per phase slain (`slain`'s done set)
    fn boss_kill_event(
        &mut self,
        env: &mut dyn RaidEnv,
        ph: &Phase,
        members: &[RMember],
        last: bool,
    ) {
        let (ids, players) = Self::member_ids(env, members);
        env.event(
            "raid_boss_kill",
            json!({"character_ids": ids, "players": players, "raid": self.spec.name, "phase": ph.id, "boss": ph.boss_name,
                   "last": last}),
        );
    }

    /// RF-1 `_raid_complete_event`
    fn complete_event(&mut self, env: &mut dyn RaidEnv, ph: &Phase, members: &[RMember]) {
        let (ids, players) = Self::member_ids(env, members);
        env.event(
            "raid_complete",
            json!({"character_ids": ids, "players": players, "raid": self.spec.name, "phase": ph.id, "boss": ph.boss_name}),
        );
        env.log(
            "raid_phase",
            json!({"what": "complete_event", "phase": ph.id, "consumers": 1, "character_ids": ids, "players": players}),
        );
    }

    /// `_launch_targets`. -> chains queued
    pub fn launch_targets(
        &mut self,
        env: &mut dyn RaidEnv,
        targets: &[RMember],
        spec: &LaunchSpec,
        why: &str,
    ) -> usize {
        let gap = self.cfg.launch_stagger_s;
        let base_s = self.cfg.chain_s;
        let mut chain_s = base_s;
        let lead = self.cfg.launch_lead_s;
        if targets.len() >= 2 && lead > 0.0 {
            chain_s = base_s.max(gap.max(0.0) * (targets.len() - 1) as f64 + lead);
            if chain_s != base_s {
                env.log(
                    "launch_lead",
                    json!({"row": spec.row, "phase": spec.phase, "via": why, "targets": targets.len(), "chain_s": r2(chain_s),
                           "asked_s": base_s, "stagger_s": gap,
                           "hint": "HELL-3: every target's activity record before the first Lifetime 8 (with no stranger in the instance one Lifetime 8 reaches every member); solo launches keep their chain_s"}),
                );
            }
        }
        let mut n = 0;
        for (k, m) in targets.iter().enumerate() {
            let seq = self.book.next_seq();
            let serial = format!("beacon:enter:raid:{}:{}", spec.row, seq);
            self.book.put(
                m.character,
                Pending {
                    row: spec.row,
                    start: spec.start,
                    place: spec.place,
                    quiet: spec.quiet.clone(),
                    t: env.wall(),
                    why: why.to_string(),
                    phase: spec.phase.clone(),
                    serial: serial.clone(),
                },
            );
            let delay = gap * k as f64;
            env.chained(m.account);
            if k == 0 || gap <= 0.0 {
                env.chain(m.character, spec.row, chain_s, &serial);
            } else {
                env.later(
                    delay,
                    Job::Chain {
                        link: m.link,
                        character: m.character,
                        row: spec.row,
                        chain_s,
                        serial: serial.clone(),
                    },
                );
            }
            n += 1;
            env.log(
                "launch",
                json!({"ok": true, "row": spec.row, "phase": spec.phase, "via": why, "serial": serial, "character_id": m.character,
                       "delay_s": r1(delay), "chain_s": chain_s,
                       "start": spec.start.map(|(b, z)| json!([b, z.map(|z| format!("{z:08X}"))])),
                       "place": spec.place.map(|p| json!([r2(p[0]), r2(p[1]), r2(p[2])]))}),
            );
        }
        n
    }

    fn member_or(&self, env: &dyn RaidEnv, link: u64) -> Option<RMember> {
        env.members().into_iter().find(|m| m.link == link)
    }

    /// A due [`Job`].
    pub fn run(&mut self, env: &mut dyn RaidEnv, job: Job) {
        match job {
            Job::Show {
                title, sub, wait, ..
            } => {
                for m in env.members() {
                    env.notice(&m, "slain", &title, &sub, Some(wait), wait, None);
                    env.log(
                        "notice",
                        json!({"title": title, "sub": sub, "countdown_s": wait}),
                    );
                }
            }
            Job::Launch { phase, target, .. } => {
                let live = env.members();
                let spec = self.spec.launch_spec(&target);
                match spec {
                    Some(spec) if !live.is_empty() => {
                        let n = self.launch_targets(env, &live, &spec, &format!("raid:{phase}"));
                        env.log(
                            "raid_phase",
                            json!({"what": "launch", "phase": phase, "next": target, "row": spec.row, "members": live.len(), "chains": n}),
                        );
                    }
                    spec => env.log(
                        "raid_phase",
                        json!({"what": "launch_skipped", "phase": phase, "next": target,
                               "why": if spec.is_none() { "no spec" } else { "nobody left" }}),
                    ),
                }
            }
            Job::Chain {
                link,
                character,
                row,
                chain_s,
                serial,
            } => {
                if self.member_or(env, link).is_none() {
                    env.log(
                        "launch",
                        json!({"ok": false, "why": "the link left its activity before its chain went out", "serial": serial,
                               "character_id": character}),
                    );
                }
                env.chain(character, row, chain_s, &serial);
            }
            Job::GateCmd {
                origin,
                phase,
                kind,
                args,
            } => {
                let Some(g) = self.spec.by_id(&phase).and_then(|p| p.gate.clone()) else {
                    return;
                };
                let serial = format!("raid:gate:{phase}:{kind}");
                self.queue_on_holder(
                    env,
                    origin,
                    g.bubble,
                    &kind,
                    args,
                    &serial,
                    "raid_gate",
                    &phase,
                    0,
                );
            }
            Job::Holder {
                origin,
                bubble,
                kind,
                args,
                serial,
                note,
                phase,
                tries,
            } => {
                self.queue_on_holder(
                    env, origin, bubble, &kind, args, &serial, note, &phase, tries,
                );
            }
            Job::Vanish {
                origin,
                phase,
                slot,
                role,
                t0,
            } => {
                if let Some(ph) = self.spec.by_id(&phase).cloned() {
                    let o = self.member_or(env, origin).unwrap_or(RMember {
                        link: origin,
                        account: 0,
                        character: 0,
                        transferring: false,
                    });
                    self.vanish_check(env, &o, &ph, &slot, role, t0);
                }
                if let Some(v) = self.vanish.get_mut(&slot) {
                    v.1 = false;
                }
            }
            Job::Clear { bubbles, phase } => {
                for b in &bubbles {
                    env.clear_bubble(*b, &format!("raid {phase} end"));
                }
                env.log(
                    "raid_phase",
                    json!({"what": "clear", "phase": phase, "bubbles": bubbles,
                           "hint": "squad_objectives.clear_bubble is frontier-features' (Command clear_bubble)"}),
                );
            }
            Job::Relaunch { phase, by, .. } => {
                let live = env.members();
                let spec = self.spec.launch_spec(&phase);
                match spec {
                    Some(spec) if !live.is_empty() => {
                        let n = self.launch_targets(env, &live, &spec, &format!("raid:wipe:{phase}"));
                        env.log(
                            "raid_clones",
                            json!({"what": "relaunch", "phase": phase, "row": spec.row, "members": live.len(), "chains": n, "by": by}),
                        );
                    }
                    spec => env.log(
                        "raid_clones",
                        json!({"what": "relaunch_skipped", "phase": phase,
                               "why": if spec.is_none() { "no spec" } else { "nobody left" }, "by": by}),
                    ),
                }
            }
        }
    }

    /// `raid_gate`
    fn raid_gate(
        &mut self,
        env: &mut dyn RaidEnv,
        origin: &RMember,
        text: &str,
    ) -> Option<&'static str> {
        let ph = self.phase()?.clone();
        let g = ph.gate.clone()?;
        if !g.slots.iter().any(|s| s == text) {
            return None;
        }
        if !self.killed(env, text, None) {
            env.log(
                "raid_gate",
                json!({"what": "not_slain", "phase": ph.id, "slot": text,
                       "hint": "X649: 0 alive without a claimed unit death (a despawn, not a kill)"}),
            );
            self.vanished(env, origin, &ph, text, "gate");
            return None;
        }
        self.gate_record(env, origin, &ph, &g, text)
    }

    /// `_gate_record`
    fn gate_record(
        &mut self,
        env: &mut dyn RaidEnv,
        origin: &RMember,
        ph: &Phase,
        g: &Gate,
        text: &str,
    ) -> Option<&'static str> {
        let now = env.now();
        let rec = self.gate.entry(ph.id.clone()).or_default();
        if rec.1 {
            return None;
        }
        rec.0.insert(text.to_string(), now);
        let left: Vec<&String> = g.slots.iter().filter(|x| !rec.0.contains_key(*x)).collect();
        if !left.is_empty() {
            env.log(
                "raid_gate",
                json!({"what": "progress", "phase": ph.id, "slot": text, "left": left}),
            );
            return Some("progress");
        }
        rec.1 = true;
        self.gate_open(env, origin, ph, g);
        Some("open")
    }

    /// `_gate_open`
    fn gate_open(&mut self, env: &mut dyn RaidEnv, origin: &RMember, ph: &Phase, g: &Gate) {
        let runner = env.holder(g.bubble).unwrap_or_else(|| origin.clone());
        env.log(
            "raid_gate",
            json!({"what": "open", "phase": ph.id, "objects": g.objects, "spawn": g.spawn, "objects_in_s": g.objects_s,
                   "spawn_in_s": g.spawn_s, "runner_character_id": runner.character}),
        );
        if !g.title.is_empty() || !g.sub.is_empty() {
            for m in env.members() {
                env.notice(&m, "slain", &g.title, &g.sub, None, 6.0, None);
                env.log("notice", json!({"title": g.title, "sub": g.sub}));
            }
        }
        if !g.objects.is_empty() {
            env.later(
                g.objects_s,
                Job::GateCmd {
                    origin: origin.link,
                    phase: ph.id.clone(),
                    kind: "objects".into(),
                    args: vec![g.bubble.to_string(), g.objects.join(","), "on".into()],
                },
            );
        }
        for sl in &g.spawn {
            env.later(
                g.spawn_s,
                Job::GateCmd {
                    origin: origin.link,
                    phase: ph.id.clone(),
                    kind: "spawn".into(),
                    args: vec![g.bubble.to_string(), sl.clone(), g.units.to_string()],
                },
            );
        }
    }

    /// `_queue_on_holder`
    #[allow(clippy::too_many_arguments)]
    fn queue_on_holder(
        &mut self,
        env: &mut dyn RaidEnv,
        origin: u64,
        bubble: u8,
        kind: &str,
        args: Vec<String>,
        serial: &str,
        note: &'static str,
        phase: &str,
        tries: u32,
    ) {
        let runner = env.holder(bubble).or_else(|| self.member_or(env, origin));
        let Some(runner) = runner else {
            env.log(
                note,
                json!({"what": "no_runner", "phase": phase, "cmd": kind, "why": "no character on the link that holds the bubble"}),
            );
            return;
        };
        if runner.transferring && tries < RUNNER_TRIES {
            if tries == 0 {
                env.log(
                    note,
                    json!({"what": "runner_busy", "phase": phase, "cmd": kind, "args": args, "runner_character_id": runner.character,
                           "retry_s": RUNNER_WAIT_S, "hint": "RAID-WF: the holder's link is in a transfer; the command waits for it"}),
                );
            }
            env.later(
                RUNNER_WAIT_S,
                Job::Holder {
                    origin,
                    bubble,
                    kind: kind.to_string(),
                    args,
                    serial: serial.to_string(),
                    note,
                    phase: phase.to_string(),
                    tries: tries + 1,
                },
            );
            return;
        }
        let serial = format!("{serial}:{}", self.book.next_seq());
        env.host_cmd(runner.character, kind, &args, &serial);
        env.log(
            note,
            json!({"what": "queued", "phase": phase, "cmd": kind, "args": args, "serial": serial,
                   "waited": if tries == 0 { J::Null } else { J::from(tries) }}),
        );
    }

    /// `_boss_vanished`
    fn vanished(
        &mut self,
        env: &mut dyn RaidEnv,
        origin: &RMember,
        ph: &Phase,
        text: &str,
        role: &'static str,
    ) {
        let delay = self.cfg.vanish_s;
        if delay <= 0.0 {
            return;
        }
        let rec = self.vanish.entry(text.to_string()).or_insert((0, false));
        if rec.1 {
            return;
        }
        rec.1 = true;
        let t0 = env.now();
        env.later(
            delay,
            Job::Vanish {
                origin: origin.link,
                phase: ph.id.clone(),
                slot: text.to_string(),
                role,
                t0,
            },
        );
    }

    /// `_vanish_check`
    fn vanish_check(
        &mut self,
        env: &mut dyn RaidEnv,
        origin: &RMember,
        ph: &Phase,
        text: &str,
        role: &str,
        t0: f64,
    ) -> &'static str {
        if self.done.contains(&ph.id) {
            return "skipped";
        }
        if self
            .restart
            .get(&ph.id)
            .is_some_and(|r| env.now() < r.due + RESTART_GUARD_S)
        {
            env.log(
                "raid_phase",
                json!({"what": "vanish_skipped", "phase": ph.id, "slot": text, "why": "the encounter restarts"}),
            );
            return "skipped";
        }
        if self.killed(env, text, Some(t0 - KILL_WINDOW_S)) {
            env.log(
                "raid_phase",
                json!({"what": "vanish_slain", "phase": ph.id, "slot": text, "role": role,
                       "hint": "RAID-WF: the kill was claimed after the squad's wipe"}),
            );
            if role == "boss" {
                self.slain(env, origin, ph);
                return "slain";
            }
            if let Some(g) = ph.gate.clone() {
                self.gate_record(env, origin, ph, &g, text);
            }
            return "counted";
        }
        // Y9 (A1): the squad is alive again on the origin console (a passing 0): no replacement (a second boss mid-fight)
        if let Some(alive) = env.squad_alive(origin.link, text).filter(|a| *a > 0) {
            env.log(
                "raid_phase",
                json!({"what": "vanish_back", "phase": ph.id, "slot": text, "alive": alive,
                       "hint": "RAID-WF: the squad is alive again (a passing 0)"}),
            );
            return "back";
        }
        let cap = self.cfg.vanish_max;
        let rec = self.vanish.entry(text.to_string()).or_insert((0, false));
        if rec.0 >= cap {
            env.log(
                "raid_phase",
                json!({"what": "vanish_lost", "phase": ph.id, "slot": text, "placed_again": rec.0,
                       "hint": "RAID-WF: vanish_max reached; the wipe restarts it"}),
            );
            return "lost";
        }
        rec.0 += 1;
        let n = rec.0;
        let bubble = self
            .spec
            .clear_on_end
            .as_ref()
            .and_then(|c| c.0.first().copied())
            .unwrap_or(8);
        env.log(
            "raid_phase",
            json!({"what": "vanish_replace", "phase": ph.id, "slot": text, "role": role, "bubble": bubble, "n": n,
                   "after_s": r1(env.now() - t0),
                   "hint": "RAID-WF: no kill and still 0 alive: the squad is placed again by the bubble's holder"}),
        );
        self.queue_on_holder(
            env,
            origin.link,
            bubble,
            "spawn",
            vec![bubble.to_string(), text.to_string(), "-".into()],
            &format!("raid:vanish:{}:{}", ph.id, text),
            "raid_phase",
            &ph.id.clone(),
            0,
        );
        "replaced"
    }

    /// `raid_darkness_wipe` -> `raid_restart` (by "darkness"). -> the answer {"ok", "dup", "restart_in_s", "phase", "by"} / {"ok": false, "why"}
    pub fn darkness_wipe(
        &mut self,
        env: &mut dyn RaidEnv,
        origin: &RMember,
        delay_s: f64,
        notice: &str,
    ) -> J {
        let Some(ph) = self.phase().cloned() else {
            return json!({"ok": false, "why": "not in a raid phase"});
        };
        if self.done.contains(&ph.id) {
            return json!({"ok": false, "why": "the phase is done (its boss is slain)"});
        }
        self.restart(env, origin, &ph, "darkness", delay_s, notice)
    }

    /// `raid_restart` (RAID-DZ)
    pub fn restart(
        &mut self,
        env: &mut dyn RaidEnv,
        origin: &RMember,
        ph: &Phase,
        by: &str,
        delay_s: f64,
        notice: &str,
    ) -> J {
        let now = env.now();
        let delay = delay_s.max(0.0);
        if let Some(rec) = self.restart.get_mut(&ph.id) {
            if now < rec.due + RESTART_GUARD_S {
                rec.asks += 1;
                let left = (rec.due - now).max(0.0);
                env.log(
                    "raid_restart",
                    json!({"what": "same_wipe", "phase": ph.id, "by": by, "first_by": rec.by, "restart_in_s": r1(left),
                           "asks": rec.asks, "hint": "RAID-DZ: one restart per wipe"}),
                );
                return json!({"ok": true, "dup": true, "restart_in_s": left, "phase": ph.id, "by": rec.by});
            }
        }
        let n = self.restart.get(&ph.id).map_or(0, |r| r.n) + 1;
        self.restart.insert(
            ph.id.clone(),
            Restart {
                due: now + delay,
                by: by.to_string(),
                asks: 1,
                n,
            },
        );
        let gate = self
            .gate
            .remove(&ph.id)
            .is_some_and(|(g, open)| !g.is_empty() || open);
        let (_counting, windows) = self.mechanics_reset(env);
        if let Some((bubbles, _)) = self.spec.clear_on_end.clone() {
            env.later(
                0.0,
                Job::Clear {
                    bubbles,
                    phase: ph.id.clone(),
                },
            );
        }
        if !notice.is_empty() {
            let title = notice.to_uppercase();
            for m in env.members() {
                env.notice(&m, "raid_clones", &title, "", None, delay, Some("world"));
                env.log(
                    "notice",
                    json!({"title": title, "sub": "", "countdown_s": J::Null}),
                );
            }
        }
        env.log(
            "raid_restart",
            json!({"what": "restart", "phase": ph.id, "by": by, "n": n, "restart_in_s": delay, "members": env.members().len(),
                   "gate_forgotten": gate, "shield_windows": windows, "notice": if notice.is_empty() { J::Null } else { J::from(notice) },
                   "hint": "RAID-DZ: the encounter restarts at the phase's start (lens cleared, clones / gate / shield reset, relaunch)"}),
        );
        env.later(
            delay,
            Job::Relaunch {
                origin: origin.link,
                phase: ph.id.clone(),
                by: by.to_string(),
            },
        );
        json!({"ok": true, "dup": false, "restart_in_s": delay, "phase": ph.id, "by": by})
    }
}

// ---- the instance feature ------------------------------------------------------------------------------------------------------------

/// The raid layer on an instance: [`Raid`] over the [`InstanceApi`]. Jobs are this feature's timers; the darkness seam and host commands
/// are [`LOOPBACK`] events; chains are ContentEvent::Chain; notices WorldEvent::notice; `raid_complete` a Custom world event.
pub struct RaidFeature {
    raid: Raid,
    registry: Option<Arc<crate::service::Registry>>,
    jobs: BTreeMap<u64, Job>,
    next: u64,
    /// the rows the host sent (the boss's placement = its squad generation)
    orders: frontier_features::bus::Orders,
    ticking: bool,
    /// the done phases already noted in the registry; X5's "raid_phase" sent
    noted: usize,
    phase_told: bool,
    /// Y9 the Python's `engine.squads[key]["alive"]` per link: (link, slot text) -> the last +0xC its console's kind 6 reported
    alive: HashMap<(u64, String), i64>,
}

/// The mechanics' tick timer (`raid_clones_tick` / `raid_shield_tick` ran on every host link tick; here every second).
const TICK_KEY: u64 = u64::MAX;
const TICK_MS: u64 = 1000;

impl RaidFeature {
    pub fn new(raid: Raid, registry: Option<Arc<crate::service::Registry>>) -> RaidFeature {
        RaidFeature {
            raid,
            registry,
            jobs: BTreeMap::new(),
            next: 0,
            orders: frontier_features::bus::Orders::default(),
            ticking: false,
            noted: 0,
            phase_told: false,
            alive: HashMap::new(),
        }
    }
}

/// A [`Command`] for the instance's own features (the actor runs it after the current event).
pub fn loopback(c: Command) -> WorldEvent {
    WorldEvent::Custom {
        topic: LOOPBACK.into(),
        data: Record::Other(OpaqueValue(Arc::new(c))),
    }
}

/// The command of a [`LOOPBACK`] event.
pub fn loopback_command(ev: &WorldEvent) -> Option<Command> {
    match ev {
        WorldEvent::Custom {
            topic,
            data: Record::Other(o),
        } if topic == LOOPBACK => o.0.downcast_ref::<Command>().cloned(),
        _ => None,
    }
}

struct ApiEnv<'a, 'b> {
    api: &'a mut InstanceApi<'b>,
    registry: Option<&'a Arc<crate::service::Registry>>,
    jobs: &'a mut BTreeMap<u64, Job>,
    next: &'a mut u64,
    alive: &'a HashMap<(u64, String), i64>,
}

fn note_name(note: &'static str) -> &'static str {
    match note {
        "raid_phase" => "instance_beacon_raid_phase",
        "raid_gate" => "instance_beacon_raid_gate",
        "raid_restart" => "instance_beacon_raid_restart",
        "raid_clones" => "instance_beacon_raid_clones",
        "launch" => "instance_beacon_launch",
        "launch_lead" => "instance_beacon_launch_lead",
        "notice" => "instance_beacon_notice",
        _ => "instance_beacon",
    }
}

fn note_of(note: &'static str, fields: &J) -> LogNote {
    let mut n = LogNote::new(note_name(note));
    if let Some(o) = fields.as_object() {
        for (k, v) in o {
            // LogNote keys are 'static: the Python's field names, leaked once per distinct name (a closed set)
            let k: &'static str = intern(k);
            n = match v {
                J::Bool(b) => n.b(k, *b),
                J::Number(x) if x.is_i64() => n.i(k, x.as_i64().unwrap_or(0)),
                J::String(s) => n.s(k, s.clone()),
                J::Null => n,
                other => n.j(k, other.to_string()),
            };
        }
    }
    n
}

pub(crate) fn intern(k: &str) -> &'static str {
    static NAMES: std::sync::OnceLock<Mutex<BTreeSet<&'static str>>> = std::sync::OnceLock::new();
    let m = NAMES.get_or_init(|| Mutex::new(BTreeSet::new()));
    let mut g = match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if let Some(s) = g.get(k) {
        return s;
    }
    let s: &'static str = Box::leak(k.to_string().into_boxed_str());
    g.insert(s);
    s
}

fn rmember(v: &frontier_instance::MemberView) -> RMember {
    RMember {
        link: v.link.0,
        account: v.identity.account_id,
        character: v.identity.character_id,
        transferring: v.order.is_some(),
    }
}

impl RaidEnv for ApiEnv<'_, '_> {
    fn now(&self) -> f64 {
        self.api.now() as f64 / 1000.0
    }
    fn wall(&self) -> f64 {
        self.api.view().wall_ms() as f64 / 1000.0
    }
    fn members(&self) -> Vec<RMember> {
        self.api.view().members().iter().map(rmember).collect()
    }
    fn holder(&self, bubble: u8) -> Option<RMember> {
        let v = self.api.view();
        let h = v.holder(bubble)?;
        v.members()
            .iter()
            .find(|m| m.identity.machine == h)
            .map(rmember)
    }
    fn later(&mut self, delay_s: f64, job: Job) {
        *self.next += 1;
        let key = *self.next;
        self.jobs.insert(key, job);
        self.api
            .schedule_in(key, (delay_s.max(0.0) * 1000.0).round() as u64);
    }
    fn notice(
        &mut self,
        m: &RMember,
        nid: &str,
        title: &str,
        sub: &str,
        countdown: Option<f64>,
        ttl: f64,
        cls: Option<&str>,
    ) {
        self.api.publish(WorldEvent::notice(Notice {
            account_id: m.account,
            nid: nid.into(),
            title: title.into(),
            sub: sub.into(),
            countdown_s: countdown,
            ttl_s: ttl,
            cls: cls.map(str::to_string),
            cancel: false,
        }));
    }
    fn cancel(&mut self, m: &RMember, nid: &str) {
        self.api.publish(WorldEvent::notice(Notice {
            account_id: m.account,
            nid: nid.into(),
            title: String::new(),
            sub: String::new(),
            countdown_s: None,
            ttl_s: 0.0,
            cls: None,
            cancel: true,
        }));
    }
    fn chain(&mut self, character: i64, row: i64, chain_s: f64, serial: &str) {
        self.api.publish(WorldEvent::Content(ContentEvent::Chain {
            character_id: character,
            activity: row,
            seconds: chain_s as f32,
            noend: false,
            beat: serial.into(),
        }));
    }
    fn host_cmd(&mut self, runner: i64, cmd: &str, args: &[String], _serial: &str) {
        let mut a = vec![runner.to_string(), cmd.to_string()];
        a.extend(args.iter().cloned());
        self.api.publish(loopback(Command::Feature {
            name: "sandbox_ctl".into(),
            args: a,
        }));
    }
    fn event(&mut self, topic: &str, fields: J) {
        self.api
            .publish(frontier_features::cosmo::custom_event(topic, fields));
    }
    fn player(&self, m: &RMember) -> Option<String> {
        self.registry?.xuid_of(LinkId(m.link))
    }
    fn darkness_done(&mut self) {
        self.api.publish(loopback(Command::Feature {
            name: "darkness_raid_done".into(),
            args: Vec::new(),
        }));
    }
    fn clear_bubble(&mut self, bubble: u8, why: &str) {
        self.api.publish(loopback(Command::Feature {
            name: "clear_bubble".into(),
            args: vec![bubble.to_string(), why.to_string()],
        }));
    }
    fn host_id(&self) -> u64 {
        self.api.view().host_id()
    }
    fn squad_alive(&self, link: u64, slot: &str) -> Option<i64> {
        self.alive.get(&(link, slot.to_string())).copied()
    }
    fn netops(&mut self, topic: &str, fields: J) {
        self.api
            .publish(frontier_features::cosmo::custom_event(topic, fields));
    }
    fn log(&mut self, note: &'static str, fields: J) {
        self.api.log(note_of(note, &fields));
    }
}

impl RaidFeature {
    fn env<'a, 'b>(&'a mut self, api: &'a mut InstanceApi<'b>) -> (ApiEnv<'a, 'b>, &'a mut Raid) {
        (
            ApiEnv {
                api,
                registry: self.registry.as_ref(),
                jobs: &mut self.jobs,
                next: &mut self.next,
                alive: &self.alive,
            },
            &mut self.raid,
        )
    }

    fn origin(api: &InstanceApi<'_>, link: LinkId) -> RMember {
        api.view()
            .member(link)
            .map(|v| rmember(&v))
            .unwrap_or(RMember {
                link: link.0,
                account: 0,
                character: 0,
                transferring: false,
            })
    }
}

impl Feature for RaidFeature {
    fn name(&self) -> &'static str {
        "instance_beacon_raid"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        self.handle(ev, api);
        let done = self.raid.done_phases();
        if done.len() != self.noted {
            self.noted = done.len();
            if let Some(r) = &self.registry {
                for ph in done {
                    r.note_raid_done(api.view().host_id(), ph);
                }
            }
        }
    }
}

impl RaidFeature {
    fn handle(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::MemberJoined { .. } => {
                if !self.ticking && self.raid.has_mechanics() {
                    self.ticking = true;
                    api.schedule_in(TICK_KEY, TICK_MS);
                }
                if !self.phase_told {
                    self.phase_told = true;
                    // RAID2-S raid_respawn (X5 07:5xZ): the phase's adds respawn respawn_s after a wipe while its boss lives; frontier-features
                    // runs the policy from Command "raid_phase" [respawn_s, add slots...] (ended by "darkness_raid_done" at the boss kill)
                    if let Some(adds) = self.raid.phase().and_then(|p| p.adds.clone()) {
                        let mut args = vec![adds
                            .get("respawn_s")
                            .and_then(J::as_f64)
                            .map_or_else(|| "0".into(), pct_g)];
                        args.extend(
                            adds.get("slots")
                                .and_then(J::as_array)
                                .into_iter()
                                .flatten()
                                .filter_map(J::as_str)
                                .map(str::to_uppercase),
                        );
                        api.publish(loopback(Command::Feature {
                            name: "raid_phase".into(),
                            args,
                        }));
                    }
                }
                let (mut env, raid) = self.env(api);
                raid.started(&mut env);
                raid.joined(&mut env);
            }
            InstanceEvent::Sense { link, update } => {
                // Y9: activityhost's engine.squads alive (a squad row's +0xC), per console as the Python's engines kept it
                for r in &update.rows {
                    if r.slot.kind == 1 {
                        if let Some(a) = r.value.int_at(&[0xC]) {
                            self.alive.insert((link.0, slot_text(&r.slot)), a);
                        }
                    }
                }
            }
            InstanceEvent::MemberLeft { link, .. } => {
                self.alive.retain(|(l, _), _| *l != link.0);
            }
            InstanceEvent::RowsSent { rows, .. } => {
                let Some(boss) = self.raid.boss_slot() else {
                    return;
                };
                for r in rows.iter() {
                    self.orders.note(r);
                    if slot_text(&r.slot) == boss {
                        let g = self.orders.generation(&r.slot);
                        let (env, raid) = self.env(api);
                        raid.boss_rows(&env, g);
                    }
                }
            }
            InstanceEvent::Timer { key } if *key == TICK_KEY => {
                api.schedule_in(TICK_KEY, TICK_MS);
                let origin = api.view().members().first().map(rmember);
                if let Some(o) = origin {
                    let (mut env, raid) = self.env(api);
                    raid.tick(&mut env, &o);
                }
            }
            InstanceEvent::Command { name, args }
                if name == "netops_watch_event" || name == "netops_watch_status" =>
            {
                let ev: J = args
                    .first()
                    .and_then(|a| serde_json::from_str(a).ok())
                    .unwrap_or(J::Null);
                let (mut env, raid) = self.env(api);
                raid.netops_event(&mut env, &ev);
            }
            InstanceEvent::Custom { .. } => {
                let Some((topic, k)) = ev.payload::<SquadKill>() else {
                    return;
                };
                if topic != SQUAD_KILL && topic != SQUAD_WIPED {
                    return;
                }
                let text = slot_text(&k.slot);
                let origin = Self::origin(api, k.link);
                let (mut env, raid) = self.env(api);
                if k.death.is_some() {
                    raid.claim(&env, &text);
                }
                if topic == SQUAD_WIPED {
                    raid.wiped(&mut env, &origin, &text);
                }
            }
            InstanceEvent::Timer { key } => {
                if let Some(job) = self.jobs.remove(key) {
                    let (mut env, raid) = self.env(api);
                    raid.run(&mut env, job);
                }
            }
            InstanceEvent::Command { name, args } if name == "raid_reset" => {
                // chat_cmd_x360 fire_reset / admin reset-instance in a raid phase: instance_beacon raid_restart(by "reset:<xuid>")
                let f: J = args
                    .first()
                    .and_then(|a| serde_json::from_str(a).ok())
                    .unwrap_or(J::Null);
                let by = f
                    .get("by")
                    .and_then(J::as_str)
                    .unwrap_or("reset")
                    .to_string();
                let delay = f.get("delay_s").and_then(J::as_f64).unwrap_or(6.0);
                let Some(origin) = api.view().members().first().map(rmember) else {
                    return;
                };
                let Some(ph) = self.raid.phase().cloned() else {
                    return;
                };
                let (mut env, raid) = self.env(api);
                raid.restart(&mut env, &origin, &ph, &by, delay, "");
            }
            InstanceEvent::Command { name, args } if name == "raid_wipe" => {
                // darkness_x360's XDR_WIPE_ACTIONS["raid"] (its world event "raid_wipe", looped back by the actor)
                let f: J = args
                    .first()
                    .and_then(|a| serde_json::from_str(a).ok())
                    .unwrap_or(J::Null);
                let by = f.get("by").and_then(J::as_i64);
                let delay = f.get("delay_s").and_then(J::as_f64).unwrap_or(6.0);
                let notice = f
                    .get("notice")
                    .and_then(J::as_str)
                    .unwrap_or("")
                    .to_string();
                let origin = by
                    .and_then(|a| api.view().member_by_account(a))
                    .map(|v| rmember(&v))
                    .or_else(|| api.view().members().first().map(rmember))
                    .unwrap_or(RMember {
                        link: 0,
                        account: 0,
                        character: 0,
                        transferring: false,
                    });
                let (mut env, raid) = self.env(api);
                let answer = raid.darkness_wipe(&mut env, &origin, delay, &notice);
                if answer.get("ok") == Some(&J::Bool(false)) {
                    env.log(
                        "raid_restart",
                        json!({"what": "refused", "why": answer.get("why"),
                               "hint": "darkness_x360 asked for the raid restart outside a raid phase / after its boss"}),
                    );
                }
            }
            _ => {}
        }
    }
}

/// The host's factory part: the raid feature for an instance of `scenario`, when the layer is on.
pub struct RaidLayer {
    pub spec: Arc<RaidSpec>,
    pub cfg: RaidCfg,
    pub book: LaunchBook,
}

impl RaidLayer {
    /// None when the raid is off or the world file has no raid section (logged by the caller through the problem).
    pub fn from_settings(s: &Map<String, J>, base: &Path) -> Result<Option<RaidLayer>, String> {
        let Some((cfg, file)) = RaidCfg::from_settings(s) else {
            return Ok(None);
        };
        Ok(RaidSpec::load(&file, base)?.map(|spec| RaidLayer {
            spec: Arc::new(spec),
            cfg,
            book: LaunchBook::default(),
        }))
    }

    pub fn feature(
        &self,
        scenario: &str,
        registry: Option<Arc<crate::service::Registry>>,
    ) -> RaidFeature {
        RaidFeature::new(
            Raid::new(
                self.spec.clone(),
                self.cfg.clone(),
                self.book.clone(),
                scenario,
            ),
            registry,
        )
    }

    /// `_launch_cfg` at a launch: the launching character's pending launch into `row` is consumed; its start override (the return)
    /// -> (start bubble handle, zone). Lines `instance_beacon_launch_arrival` as the Python's.
    pub fn arrival(
        &self,
        character: i64,
        row: i64,
        now_wall: f64,
    ) -> (Option<(i32, Option<u32>)>, Option<J>) {
        let Some((p, expired)) = self
            .book
            .take(character, row, now_wall, self.cfg.launch_ttl_s)
        else {
            return (None, None);
        };
        let after = r1(now_wall - p.t);
        if expired {
            return (
                None,
                Some(
                    json!({"end": "expired", "row": p.row, "after_s": after, "character_id": character}),
                ),
            );
        }
        let start = p.start.map(|(b, z)| ((b << 3) as i32, z));
        (
            start,
            Some(
                json!({"end": "launched", "row": p.row, "phase": p.phase, "start_bubble": p.start.map(|s| s.0),
                        "after_s": after, "start_override": p.start.is_some(), "character_id": character}),
            ),
        )
    }
}
