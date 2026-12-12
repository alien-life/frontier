//! Y7 (L1b run 20261028T123850Z-pt8t1-l1brb4; Python reference 20261028T090626Z-pt8t1-l1pb1): instance_x360's arrival half for the
//! consoles that take beacons, run by the beacon layer (it holds the hub, the spots and the per-link ticks):
//! * PT6-A1 step 4 / PT7-B `_arrival_place` + `_arrive_due`: a prompt-cap console that stands settled (`settle_s`, no transfer) in an
//!   area's arrival bubble (its land bubble, or the bubble of the area's ARRIVAL spot = beacons.json `exits`, else `entries`) is placed
//!   once per host link at that spot. A spot in another bubble is reached by a transfer order first (the Last Array: land 9, its
//!   leave beacon in 0), then placed when the link stands there (20 s at most). An exit with `arrive: "spawn"` is the game's own spawn
//!   (Rasputin's vault, X650): no placement. `instance` lines place=arrival (+ skipped / transfer_to / arrived_after_s).
//! * `place_player` in TP-1's "once" mode (the default): `where` reads every place_poll_s until a valid, still read (landed); within
//!   place_skip_m: done, no write; farther than place_max_m, moved more than place_moved_m, or later than place_late_s after the
//!   spawn: skip; else ONE `teleport` (max_m = distance + 20), then `where` checks at place_once_verify_s.
//!   Lines place = wait / landed / skip / write / written / verify / done, as the Python's.
//! * ServerRE CX1 B3: `place_mode` "hold" = PT6-A1's routine (the Python's `_place_on_wait_read` / `_place_after_write` /
//!   `_place_verify_read` outside once mode): ready = a valid read still for place_stable_s, the first spawn place_settle_s ago and the
//!   client's kind-21 transfer block unchanged for place_xfer_settle_s; a write that does not hold is a try (place_tries, a pause of
//!   place_pause_s x the try before the next ready read; a far target is then reached in steps of return_step_m, at most
//!   return_max_steps); a held write is checked at place_verify_s, and a check that fails (or a client transfer since the write) is a
//!   try again. The done line carries `mode` and, in both modes, `area`.
//! * the "INSTANCE: <AREA>" notice (id `arrive`, `notice.in_s`) in the land / arrival bubble, settled, once per trip into the area;
//! * the back moment in the patrol: the launch bubble of the return (`_start_bubble`, else patrol_start_bubble), settled, after an
//!   area: the exact return (`_return_teleport`: place_player at the fleet's captured entry point, need_spawn) and "THE COSMODROME"
//!   (id `back`, `notice.back_s`);
//! * PT7-B `on_place`: the placement onto a beacon starts / ends -> [`Beacons::on_place`] (the walk-off hold).
//!
//! Differences: `last_area` is per character here (the Python kept one process-wide value: a console coming back could consume
//! another console's area, or show THE COSMODROME after someone else's trip); the return's launch `on_place(start)` comes at the
//! patrol link's first tick (the Python's `_return_cfg` ran at the launch itself).

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{json, Map, Value as J};

use super::spots::{dist2, dist3, r1, r2, r3};
use super::{base_name, BeaconEnv, Beacons};
use crate::area::{Area, Ret};

/// The placement / arrival settings (instance_x360 DEFAULTS + the layer's `xdr_instance`).
#[derive(Clone, Debug, PartialEq)]
pub struct ArrCfg {
    pub patrol: String,
    pub settle_s: f64,
    pub patrol_start_bubble: i64,
    pub arrive_at_entry: bool,
    pub in_s: f64,
    pub back_s: f64,
    /// notice.names (DEFAULTS merged with the layer's)
    pub names: Map<String, J>,
    pub place_writes: bool,
    /// "once" | "hold" (ServerRE CX1 B3: PT6-A1's re-placing; anything else runs as once, as the Python's)
    pub place_mode: String,
    pub place_wait_s: f64,
    pub place_poll_s: f64,
    pub place_settle_s: f64,
    pub place_skip_m: f64,
    pub place_moved_m: f64,
    pub place_late_s: f64,
    pub place_once_stable_s: f64,
    pub place_once_verify_s: Vec<f64>,
    pub place_max_m: Option<f64>,
    pub return_hold_m: f64,
    /// ServerRE CX1 B3, hold mode (instance_x360 DEFAULTS): writes that do not hold / failed checks before the job ends
    pub place_tries: u32,
    /// the pause before the next try (x the try number)
    pub place_pause_s: f64,
    /// a valid read stays within 0.5 m this long before a write
    pub place_stable_s: f64,
    /// the client's kind-21 transfer block unchanged this long before a write
    pub place_xfer_settle_s: f64,
    /// the checks after a hold (seconds from it)
    pub place_verify_s: Vec<f64>,
    /// a far target whose direct write did not hold is reached in steps of return_step_m (at most return_max_steps)
    pub return_stepwise: bool,
    pub return_step_m: f64,
    pub return_step_wait_s: f64,
    pub return_max_steps: u32,
    /// FIX-LA: how long a console that leaves its area by the exit beacon only stands settled in the area's LAUNCH bubble (start
    /// != land, not an arrival bubble) before its own link orders its arrival (the leave beacon's bubble); the scenario's
    /// `cosmo_arrive` (14 s after the launch bubble) is gated for such a console (frontier-features walk_in `arrive_gate`)
    pub arrive_start_s: f64,
    /// beacons.json (read raw: `exits[area].arrive`, the spots' pos / bubble)
    pub beacons_file: PathBuf,
}

fn num(o: &Map<String, J>, k: &str, d: f64) -> f64 {
    o.get(k).and_then(J::as_f64).unwrap_or(d)
}

impl ArrCfg {
    /// None when instance_x360's layer is absent (`xdr_instance` not an object): nothing happens.
    pub fn from_settings(s: &Map<String, J>, beacons_file: PathBuf) -> Option<ArrCfg> {
        let o = s.get("xdr_instance")?.as_object()?;
        let mut names: Map<String, J> = json!({"dome_a": "The Lunar Complex", "dome_c": "Dome C", "array": "The Last Array",
            "crota": "Omnigul's Will", "refinery": "The Refinery", "rasputin": "Rasputin's Bunker", "command": "The Command Level"})
        .as_object()
        .cloned()
        .unwrap_or_default();
        let nc = o.get("notice").and_then(J::as_object);
        if let Some(n) = nc.and_then(|n| n.get("names")).and_then(J::as_object) {
            names.extend(n.clone());
        }
        let nf = |k: &str, d: f64| nc.and_then(|n| n.get(k)).and_then(J::as_f64).unwrap_or(d);
        let truthy = |k: &str, d: bool| match o.get(k) {
            None | Some(J::Null) => d,
            Some(J::Bool(b)) => *b,
            Some(J::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
            Some(J::String(s)) => !s.is_empty(),
            Some(_) => true,
        };
        Some(ArrCfg {
            patrol: o
                .get("patrol")
                .and_then(J::as_str)
                .filter(|p| !p.is_empty())
                .unwrap_or(super::PATROL)
                .to_string(),
            settle_s: num(o, "settle_s", 3.0),
            patrol_start_bubble: num(o, "patrol_start_bubble", 7.0) as i64,
            arrive_at_entry: truthy("arrive_at_entry", true),
            in_s: nf("in_s", 5.0),
            back_s: nf("back_s", 5.0),
            names,
            place_writes: truthy("place_writes", true),
            place_mode: o
                .get("place_mode")
                .and_then(J::as_str)
                .unwrap_or("once")
                .to_string(),
            place_wait_s: num(o, "place_wait_s", 25.0),
            place_poll_s: num(o, "place_poll_s", 0.25),
            place_settle_s: num(o, "place_settle_s", 1.0),
            place_skip_m: num(o, "place_skip_m", 8.0),
            place_moved_m: num(o, "place_moved_m", 3.0),
            place_late_s: num(o, "place_late_s", 8.0),
            place_once_stable_s: num(o, "place_once_stable_s", 0.5),
            place_once_verify_s: o
                .get("place_once_verify_s")
                .and_then(J::as_array)
                .map(|a| a.iter().filter_map(J::as_f64).collect())
                .unwrap_or_else(|| vec![2.0, 6.0]),
            place_max_m: match o.get("place_max_m") {
                None => Some(10.0),
                Some(J::Null) => None,
                Some(v) => v.as_f64().or(Some(10.0)),
            },
            return_hold_m: num(o, "return_hold_m", 3.0),
            place_tries: num(o, "place_tries", 4.0).max(0.0) as u32,
            place_pause_s: num(o, "place_pause_s", 1.0),
            place_stable_s: num(o, "place_stable_s", 1.0),
            place_xfer_settle_s: num(o, "place_xfer_settle_s", 2.0),
            place_verify_s: o
                .get("place_verify_s")
                .and_then(J::as_array)
                .map(|a| a.iter().filter_map(J::as_f64).collect())
                .unwrap_or_else(|| vec![2.0, 6.0, 12.0]),
            return_stepwise: truthy("return_stepwise", true),
            return_step_m: num(o, "return_step_m", 15.0),
            return_step_wait_s: num(o, "return_step_wait_s", 0.6),
            return_max_steps: num(o, "return_max_steps", 16.0).max(0.0) as u32,
            arrive_start_s: num(o, "arrive_start_s", 14.0),
            beacons_file,
        })
    }

    /// ServerRE CX1 B3: `place_mode` "hold" (PT6-A1's routine); anything else is TP-1's once mode
    pub fn hold(&self) -> bool {
        self.place_mode == "hold"
    }

    /// `_area_name`
    fn area_name(&self, area: &Area) -> String {
        self.names
            .get(&area.id)
            .and_then(J::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| area.name.clone())
            .to_uppercase()
    }
}

/// A placement step: a request's purpose (the answer comes back through [`on_reply`]) or a later call ([`run`]).
#[derive(Clone, Debug, PartialEq)]
pub enum PStep {
    /// `_place_wait`'s read (t0 = when asked)
    Wait {
        job: u64,
        t0: f64,
    },
    /// the next `_place_wait` (scheduled)
    Poll {
        job: u64,
    },
    /// `_place_write`'s teleport
    Write {
        job: u64,
        goal: [f64; 3],
        cur: [f64; 3],
        n: u32,
    },
    /// `_place_verify_at` (scheduled) / `_place_verify_read` (the answer)
    VerifyAt {
        job: u64,
        i: usize,
    },
    Verify {
        job: u64,
        i: usize,
    },
}

/// What the arrival needs beyond the beacons' own world.
pub trait ArrEnv: BeaconEnv {
    /// the area an instance of `scenario` plays (instance_x360 `plan.by_scenario`)
    fn area_of(&self, scenario: &str) -> Option<Area>;
    /// the return the character's patrol launch took (crate::area::AreaLayer::take_return)
    fn take_return(&mut self, character: i64) -> Option<Ret>;
    /// the player's notice client is connected (`nh.connected_for`)
    fn connected(&self, player: &str) -> bool;
    /// `hub.request_for_player(player, kind, payload)`; the answer comes back as [`on_reply`] with `step`. -> false: nothing sent
    fn place_req(
        &mut self,
        player: &str,
        kind: &str,
        payload: Option<Map<String, J>>,
        step: PStep,
        timeout_s: f64,
    ) -> bool;
    /// `_later(delay, ...)` -> [`run`] with `step`
    fn place_later(&mut self, delay_s: f64, step: PStep);
    /// `_order_bubble(engine, ..., bubble, why)` (+ FIX-LA: the spawn zone of the destination, None = the map's default): -> Some(given)
    /// / None (no order hook)
    fn order_bubble(
        &mut self,
        link: u64,
        bubble: i64,
        zone: Option<u32>,
        why: &str,
    ) -> Option<bool>;
    /// one `instance` line
    fn ilog(&mut self, fields: J);
    /// ServerRE CX1 B3 `_client_xfer`: the client's own kind-21 transfer block of `link` (sequence +0x140, sub-stage +0x142,
    /// destination +0xA0.+0, source +0.+0); None before its first kind 21 (hold mode only)
    fn client_xfer(&self, _link: u64) -> Xk {
        None
    }
}

/// ServerRE CX1 B3: `_client_xfer`'s key (None = no kind 21 yet)
pub type Xk = Option<[Option<i64>; 4]>;

fn xk_json(x: &Xk) -> J {
    match x {
        None => J::Null,
        Some(a) => json!(a),
    }
}

#[derive(Clone, Debug, Default)]
struct ArrSt {
    key: Option<(String, i64)>,
    since: Option<f64>,
    visit: u64,
    done: BTreeSet<String>,
    arrived: BTreeSet<String>,
    /// `st["arrive"]`: (pos, bubble, t, area)
    arrive: Option<([f64; 3], i64, f64, String)>,
    /// the player_first_spawn incident of this link (PT6-A1)
    spawn_at: Option<f64>,
    /// `engine.xdr_return` (+ consumed)
    ret: Option<(Ret, bool)>,
    ret_checked: bool,
}

#[derive(Clone, Debug)]
struct PJob {
    link: u64,
    player: String,
    target: [f64; 3],
    why: String,
    area: Option<String>,
    bubble: Option<i64>,
    need_spawn: bool,
    t0: f64,
    tries: u32,
    writes: u32,
    reads: u32,
    zero_reads: u32,
    missing: u32,
    reason: Option<String>,
    stable: Option<([f64; 3], f64)>,
    anchor: Option<([f64; 3], f64)>,
    last: Option<[f64; 3]>,
    hold_t: Option<f64>,
    skipped: bool,
    /// ServerRE CX1 B3: hold mode (PT6-A1), its steps toward a far target, whether the next writes step, the client's transfer key
    /// (and since when it is unchanged), the key at the last write, the checks the client's transfer reset
    hold: bool,
    steps: u32,
    stepping: bool,
    xk: Xk,
    xk_t: f64,
    xk_w: Xk,
    xfer_resets: u32,
}

/// The arrival state (in [`Beacons`]: one lock with the beacons).
#[derive(Clone, Debug, Default)]
pub struct Arrivals {
    pub cfg: Option<Arc<ArrCfg>>,
    links: HashMap<u64, ArrSt>,
    jobs: HashMap<u64, PJob>,
    next: u64,
    /// character -> the area its console was last in (`STATE["last_area"]`, per character)
    last_area: HashMap<i64, String>,
    doc: Option<(Option<std::time::SystemTime>, J)>,
}

fn rp2(p: &[f64; 3]) -> J {
    json!([r2(p[0]), r2(p[1]), r2(p[2])])
}

fn rp3(p: &[f64; 3]) -> J {
    json!([r3(p[0]), r3(p[1]), r3(p[2])])
}

fn is_zero(p: &[f64; 3]) -> bool {
    p.iter().all(|v| v.abs() < 1e-6)
}

/// FIX-LA: a spot's `arrive_zone` (hex, e.g. "D8D69CF6"): the spawn zone the arrival's transfer order names, so the game spawns the
/// body at that zone of the leave beacon's bubble instead of the map's default spawn (the Last Array: 2EA8FB98, 183 m from its
/// leave beacon; D8D69CF6 9-10 m, NOTES_QA1A QA1A-3). None / unreadable = no zone (the map's default, as before).
fn arrive_zone(e: &J) -> Option<u32> {
    match e.get("arrive_zone")? {
        J::String(s) => u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok(),
        J::Number(n) => n.as_u64().and_then(|x| u32::try_from(x).ok()),
        _ => None,
    }
}

fn zone_hex(z: Option<u32>) -> J {
    z.map_or(J::Null, |z| json!(format!("{z:08X}")))
}

impl Arrivals {
    /// `_beacons_doc` (cached by mtime)
    fn doc(&mut self) -> Option<&J> {
        let cfg = self.cfg.clone()?;
        let mtime = std::fs::metadata(&cfg.beacons_file)
            .and_then(|m| m.modified())
            .ok()?;
        if self.doc.as_ref().is_none_or(|(t, _)| *t != Some(mtime)) {
            let raw = std::fs::read_to_string(&cfg.beacons_file).ok()?;
            let j: J = serde_json::from_str(&raw).ok()?;
            self.doc = Some((Some(mtime), j));
        }
        self.doc.as_ref().map(|d| &d.1)
    }

    /// `_spot(key, area)` -> (pos, bubble, arrive_zone)
    fn spot(&mut self, key: &str, area: &str) -> Option<([f64; 3], i64, Option<u32>)> {
        let e = self.doc()?.get(key)?.get(area)?;
        let p = e.get("pos")?.as_array()?;
        let b = e.get("bubble")?.as_f64()? as i64;
        if p.len() < 3 {
            return None;
        }
        Some((
            [p[0].as_f64()?, p[1].as_f64()?, p[2].as_f64()?],
            b,
            arrive_zone(e),
        ))
    }

    /// `_arrival_spot`: the EXIT spot (the leave beacon), else the ENTRY spot (+ FIX-LA: the spot's `arrive_zone`)
    fn arrival_spot(&mut self, area: &str) -> Option<([f64; 3], i64, Option<u32>)> {
        self.spot("exits", area)
            .or_else(|| self.spot("entries", area))
    }

    /// `_arrives_at_spawn` (X650)
    fn arrives_at_spawn(&mut self, area: &str) -> bool {
        self.doc()
            .and_then(|d| d.get("exits")?.get(area)?.get("arrive")?.as_str())
            == Some("spawn")
    }

    /// `_arrival_bubbles`
    fn arrival_bubbles(&mut self, area: &Area, beacon: bool) -> BTreeSet<i64> {
        let mut out = BTreeSet::from([area.land]);
        if beacon {
            if let Some((_, b, _)) = self.arrival_spot(&area.id) {
                out.insert(b);
            }
        }
        out
    }

    /// the player_first_spawn incident of `link` (instance_x360 `_event_hook`)
    pub fn spawned(&mut self, link: u64, now: f64) {
        if self.cfg.is_some() {
            self.links.entry(link).or_default().spawn_at = Some(now);
        }
    }

    pub fn link_gone(&mut self, link: u64) {
        self.links.remove(&link);
    }
}

fn on_place<E: ArrEnv>(core: &mut Beacons, env: &E, player: &str, why: &str, area: &str, ph: &str) {
    core.on_place(env, player, why, area, ph);
}

/// instance_x360 `tick`'s arrival / notice / back moments for one link (called before the beacons' own tick).
pub fn tick<E: ArrEnv>(core: &mut Beacons, env: &mut E, link: u64) {
    let Some(cfg) = core.arr.cfg.clone() else {
        return;
    };
    let Some(v) = env.view(link) else { return };
    if !v.ready {
        return; // the client has not stood in the world yet
    }
    let Some(here) = v.here else { return };
    let now = env.now();
    let base = base_name(&v.scenario, &core.plan.own_sections);
    let st = core.arr.links.entry(link).or_default();
    let key = (v.scenario.clone(), here);
    if st.key.as_ref() != Some(&key) {
        st.key = Some(key);
        st.since = Some(now);
        st.visit += 1;
    }
    let settled_for = now - st.since.unwrap_or(now);
    if v.transferring {
        return;
    }
    let visit = st.visit;
    let beacon = v.caps.iter().any(|c| c == "prompt");
    let player = v.player.clone();
    if base == cfg.patrol {
        st.arrived.clear();
        if !st.ret_checked {
            st.ret_checked = true;
            if let Some(r) = v.character.and_then(|c| env.take_return(c)) {
                let zone = r.zone.is_some();
                let area = r.area.clone();
                core.arr.links.entry(link).or_default().ret = Some((r, false));
                if let (true, Some(p), Some(a)) = (zone, &player, area) {
                    // TP-1: the body spawns ON (or near) the entry beacon: quiet from the launch on (`_return_cfg`)
                    on_place(core, env, p, "return", &a, "start");
                }
            }
        }
        let st = core.arr.links.entry(link).or_default();
        let back_bubble = st
            .ret
            .as_ref()
            .and_then(|r| r.0.start)
            .unwrap_or(cfg.patrol_start_bubble);
        let had_area = v
            .character
            .is_some_and(|c| core.arr.last_area.contains_key(&c));
        let dk = format!("back:{visit}");
        let st = core.arr.links.entry(link).or_default();
        if here == back_bubble && had_area && settled_for >= cfg.settle_s && !st.done.contains(&dk)
        {
            st.done.insert(dk);
            let ret = st.ret.as_mut().filter(|r| !r.1).map(|r| {
                r.1 = true;
                r.0.clone()
            });
            if let Some(c) = v.character {
                core.arr.last_area.remove(&c);
            }
            if let Some(r) = ret {
                return_teleport(core, env, link, &r);
            }
            let reached = env.notice(link, "back", "THE COSMODROME", "", cfg.back_s);
            env.ilog(json!({"notice": "show", "id": "back", "title": "THE COSMODROME", "ttl_s": cfg.back_s,
                            "style": "default", "reached": reached, "bubble": here}));
        }
        return;
    }
    let Some(area) = env.area_of(&v.scenario) else {
        return;
    };
    let aid = area.id.clone();
    if let Some(c) = v.character {
        core.arr.last_area.insert(c, aid.clone());
    }
    let arr_b = core.arr.arrival_bubbles(&area, beacon);
    // FIX-LA (NOTES_QA1A QA1A-2 gaps 1 + 2): a console that leaves this area by its exit beacon only, settled in the area's LAUNCH
    // bubble (not an arrival bubble: the Last Array's 6), orders its own arrival from there. The scenario's `cosmo_arrive` (which
    // fired once per instance and moved only the link that fired it) is gated for exactly these consoles (the same `exit_only`).
    let from_start = here == area.start && !arr_b.contains(&here) && core.exit_only(&v, &aid);
    if arr_b.contains(&here) && settled_for >= cfg.settle_s {
        arrival_place(
            core,
            env,
            link,
            &cfg,
            &area,
            here,
            now,
            beacon,
            player.as_deref(),
        );
    } else if from_start && settled_for >= cfg.settle_s.max(cfg.arrive_start_s) {
        arrive_from_start(core, env, link, &cfg, &area, here, now, player.as_deref());
    }
    arrive_due(core, env, link, here, now, player.as_deref());
    if here == area.land || arr_b.contains(&here) {
        let dk = format!("in:{visit}");
        let st = core.arr.links.entry(link).or_default();
        if settled_for >= cfg.settle_s && !st.done.contains(&dk) && !st.arrived.contains(&aid) {
            st.done.insert(dk);
            st.arrived.insert(aid.clone());
            let title = format!("INSTANCE: {}", cfg.area_name(&area));
            let reached = env.notice(link, "arrive", &title, "", cfg.in_s);
            env.ilog(json!({"notice": "show", "id": "arrive", "title": title, "ttl_s": cfg.in_s, "style": "default",
                            "reached": reached, "area": aid, "bubble": here, "spawned": true}));
        }
    }
}

/// FIX-LA: the arrival of an exit-beacon-only console that stands in its area's launch bubble. When the arrival can order the
/// leave beacon's bubble (placement on, a spot, not arrive=spawn) it is [`arrival_place`] itself (once per link and area, the same
/// `place:<area>` key, so the land / exit bubble never orders it again). Else the console still has to leave the launch bubble
/// the way `cosmo_arrive` would have taken it (that beat is gated for it): one order to the area's land bubble, no zone.
#[allow(clippy::too_many_arguments)]
fn arrive_from_start<E: ArrEnv>(
    core: &mut Beacons,
    env: &mut E,
    link: u64,
    cfg: &ArrCfg,
    area: &Area,
    here: i64,
    now: f64,
    player: Option<&str>,
) {
    let spot = core.arr.arrival_spot(&area.id).is_some();
    if cfg.arrive_at_entry && spot && !core.arr.arrives_at_spawn(&area.id) {
        arrival_place(core, env, link, cfg, area, here, now, true, player);
        return;
    }
    let dk = format!("start:{}", area.id);
    {
        let st = core.arr.links.entry(link).or_default();
        if st.done.contains(&dk) {
            return;
        }
        st.done.insert(dk);
    }
    let given = env.order_bubble(
        link,
        area.land,
        None,
        &format!(
            "out of the launch bubble of {} (cosmo_arrive gated)",
            area.id
        ),
    );
    env.ilog(json!({"place": "arrival", "area": area.id, "from": here, "transfer_to": area.land,
                    "queued": given.unwrap_or(false), "player": player,
                    "why": "no arrival order (placement off, no spot or arrive=spawn): the area's land bubble"}));
}

/// `_arrival_place`
#[allow(clippy::too_many_arguments)]
fn arrival_place<E: ArrEnv>(
    core: &mut Beacons,
    env: &mut E,
    link: u64,
    cfg: &ArrCfg,
    area: &Area,
    here: i64,
    now: f64,
    beacon: bool,
    player: Option<&str>,
) {
    if !cfg.arrive_at_entry || !beacon {
        return;
    }
    let dk = format!("place:{}", area.id);
    {
        let st = core.arr.links.entry(link).or_default();
        if st.done.contains(&dk) {
            return; // once per trip into the instance (a host link is one launch)
        }
        st.done.insert(dk);
    }
    let spot = core.arr.arrival_spot(&area.id);
    if core.arr.arrives_at_spawn(&area.id) {
        env.ilog(json!({"place": "arrival", "skipped": true, "area": area.id,
                        "why": "the exit's arrive=spawn: the game's own spawn is the arrival"}));
        return;
    }
    let Some((pos, eb, zone)) = spot else {
        env.ilog(json!({"place": "arrival", "skipped": true, "area": area.id,
                        "why": "no exit or entry spot in beacons.json (pos null)"}));
        return;
    };
    if let Some(p) = player {
        on_place(core, env, p, "arrival", &area.id, "start");
    }
    if eb == here {
        env.ilog(json!({"place": "arrival", "area": area.id, "bubble": eb, "entry": rp2(&pos)}));
        place_player(
            core,
            env,
            link,
            pos,
            "arrival",
            Some(eb),
            false,
            Some(area.id.clone()),
        );
        return;
    }
    let given = env.order_bubble(
        link,
        eb,
        zone,
        &format!("arrival at the leave beacon of {}", area.id),
    );
    env.ilog(json!({"place": "arrival", "area": area.id, "transfer_to": eb, "queued": given.unwrap_or(false),
                    "entry": rp2(&pos), "zone": zone_hex(zone), "from": here, "player": player}));
    core.arr.links.entry(link).or_default().arrive = Some((pos, eb, now, area.id.clone()));
}

/// `_arrive_due`
fn arrive_due<E: ArrEnv>(
    core: &mut Beacons,
    env: &mut E,
    link: u64,
    here: i64,
    now: f64,
    player: Option<&str>,
) {
    let st = core.arr.links.entry(link).or_default();
    let Some((pos, b, t, area)) = st.arrive.clone() else {
        return;
    };
    if here == b {
        st.arrive = None;
        env.ilog(
            json!({"place": "arrival", "area": area, "bubble": b, "arrived_after_s": r2(now - t), "player": player}),
        );
        place_player(core, env, link, pos, "arrival", Some(b), false, Some(area));
    } else if now - t > 20.0 {
        st.arrive = None;
        env.ilog(json!({"place": "arrival", "area": area, "skipped": true,
                        "why": format!("not in bubble {b} after 20 s (here {here})")}));
        if let Some(p) = player {
            on_place(core, env, p, "arrival", &area, "done");
        }
    }
}

/// `_return_teleport`
fn return_teleport<E: ArrEnv>(core: &mut Beacons, env: &mut E, link: u64, ret: &Ret) {
    let gw = ret.start;
    let Some(exit) = ret.exit else {
        env.ilog(json!({"return": "coarse only", "gateway": gw, "why": "no point captured at the gateway"}));
        return;
    };
    if let (Some(p), Some(a)) = (env.view(link).and_then(|v| v.player), &ret.area) {
        on_place(core, env, &p, "return", a, "start");
    }
    place_player(core, env, link, exit, "return", gw, true, ret.area.clone());
}

fn plog<E: ArrEnv>(env: &mut E, j: &PJob, place: &str, mut f: J) {
    if let Some(o) = f.as_object_mut() {
        o.insert("place".into(), json!(place));
        o.insert("for".into(), json!(j.why));
        o.insert("target".into(), rp2(&j.target));
    }
    env.ilog(f);
}

/// `place_player` (TP-1 "once")
#[allow(clippy::too_many_arguments)]
pub(crate) fn place_player<E: ArrEnv>(
    core: &mut Beacons,
    env: &mut E,
    link: u64,
    target: [f64; 3],
    why: &str,
    bubble: Option<i64>,
    need_spawn: bool,
    area: Option<String>,
) {
    let Some(cfg) = core.arr.cfg.clone() else {
        return;
    };
    core.arr.next += 1;
    let id = core.arr.next;
    let player = env.view(link).and_then(|v| v.player).unwrap_or_default();
    let t0 = env.now();
    let job = PJob {
        link,
        player: player.clone(),
        target,
        why: why.into(),
        area,
        bubble,
        need_spawn,
        t0: env.now(),
        tries: 0,
        writes: 0,
        reads: 0,
        zero_reads: 0,
        missing: 0,
        reason: None,
        stable: None,
        anchor: None,
        last: None,
        hold_t: None,
        skipped: false,
        hold: cfg.hold(),
        steps: 0,
        stepping: false,
        xk: None,
        xk_t: t0,
        xk_w: None,
        xfer_resets: 0,
    };
    core.arr.jobs.insert(id, job);
    if player.is_empty() || !env.connected(&player) {
        end(core, env, id, false, "no client connected", None);
        return;
    }
    if !cfg.place_writes {
        if let Some(j) = core.arr.jobs.get(&id).cloned() {
            plog(
                env,
                &j,
                "off",
                json!({"reason": "place_writes false (a measurement layer): no write"}),
            );
        }
        end(core, env, id, false, "writes off (measurement layer)", None);
        return;
    }
    wait(core, env, id);
}

fn wait<E: ArrEnv>(core: &mut Beacons, env: &mut E, id: u64) {
    let Some(j) = core.arr.jobs.get(&id) else {
        return;
    };
    let player = j.player.clone();
    let t0 = env.now();
    if !env.place_req(&player, "where", None, PStep::Wait { job: id, t0 }, 2.0) {
        end(core, env, id, false, "no connection", None);
    }
}

fn end<E: ArrEnv>(
    core: &mut Beacons,
    env: &mut E,
    id: u64,
    ok: bool,
    why: &str,
    pos: Option<[f64; 3]>,
) {
    let Some(j) = core.arr.jobs.remove(&id) else {
        return;
    };
    let dxy = pos.map(|p| r2(dist2(&p, &j.target)));
    plog(
        env,
        &j,
        "done",
        json!({"ok": ok, "tries": j.tries, "steps": j.steps, "writes": j.writes, "dist_xy": dxy, "pos": pos.map(|p| rp3(&p)),
               "reads": j.reads, "zero_reads": j.zero_reads, "missing": j.missing,
               "why_end": if ok { J::Null } else { json!(why) }, "mode": if j.hold { "hold" } else { "once" },
               "skipped": if j.skipped { json!(true) } else { J::Null },
               // ServerRE CX1 B3: the area of the placement (the night's failed arrivals could not be told apart by area)
               "area": j.area,
               "xfer_resets": if j.xfer_resets > 0 { json!(j.xfer_resets) } else { J::Null }}),
    );
    if let Some(a) = &j.area {
        if !j.player.is_empty() {
            on_place(core, env, &j.player, &j.why, a, "done");
        }
    }
}

/// a placement's request answered (`msg` None = no answer / timeout)
pub fn on_reply<E: ArrEnv>(core: &mut Beacons, env: &mut E, step: PStep, msg: Option<J>) {
    match step {
        PStep::Wait { job, t0 } => {
            if core.arr.jobs.get(&job).is_some_and(|j| j.hold) {
                hold_read(core, env, job, t0, msg)
            } else {
                once_read(core, env, job, t0, msg)
            }
        }
        PStep::Write { job, goal, cur, n } => after_write(core, env, job, goal, cur, n, msg),
        PStep::Verify { job, i } => verify_answer(core, env, job, i, msg),
        _ => {}
    }
}

/// a scheduled placement step
pub fn run<E: ArrEnv>(core: &mut Beacons, env: &mut E, step: PStep) {
    match step {
        PStep::Poll { job } => wait(core, env, job),
        PStep::VerifyAt { job, i } => verify_read(core, env, job, i),
        _ => {}
    }
}

fn not_ready<E: ArrEnv>(core: &mut Beacons, env: &mut E, id: u64, reason: &str) {
    let now = env.now();
    let Some(j) = core.arr.jobs.get_mut(&id) else {
        return;
    };
    if j.reason.as_deref() != Some(reason) {
        j.reason = Some(reason.into());
        let w = r2(now - j.t0);
        let tries = j.tries;
        let jj = j.clone();
        plog(
            env,
            &jj,
            "wait",
            json!({"reason": reason, "tries": tries, "waited_s": w}),
        );
    }
}

fn skip<E: ArrEnv>(core: &mut Beacons, env: &mut E, id: u64, why: &str, pos: [f64; 3]) {
    let Some(j) = core.arr.jobs.get_mut(&id) else {
        return;
    };
    j.skipped = true;
    let jj = j.clone();
    plog(
        env,
        &jj,
        "skip",
        json!({"reason": why, "pos": rp2(&pos), "dist": r2(dist3(&pos, &jj.target))}),
    );
    end(core, env, id, false, &format!("skipped: {why}"), Some(pos));
}

fn read_pos(msg: &Option<J>) -> (bool, Option<[f64; 3]>, Option<String>) {
    let Some(m) = msg else {
        return (false, None, None);
    };
    let ok = m.get("ok").is_some_and(|v| match v {
        J::Bool(b) => *b,
        J::Null => false,
        J::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        _ => true,
    });
    let n = |k: &str| m.get(k).and_then(J::as_f64);
    let pos = match (n("x"), n("y"), n("z")) {
        (Some(x), Some(y), Some(z)) if ok => Some([x, y, z]),
        _ => None,
    };
    let why = m
        .get("why")
        .and_then(J::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    (ok && pos.is_some(), pos, why)
}

/// ServerRE CX1 B3 `_place_on_wait_read` (place_mode hold, PT6-A1): one `where` read of the wait. Not ready (missing / zero / another
/// bubble / no first spawn yet / not still for place_stable_s / the client's transfer block changed within place_xfer_settle_s) ->
/// the next read, until place_wait_s; ready -> a write (direct, or a step toward a far target once a direct write did not hold).
fn hold_read<E: ArrEnv>(core: &mut Beacons, env: &mut E, id: u64, t0: f64, msg: Option<J>) {
    let Some(cfg) = core.arr.cfg.clone() else {
        return;
    };
    let now = env.now();
    let Some(j) = core.arr.jobs.get(&id).cloned() else {
        return;
    };
    let view = env.view(j.link);
    let spawn_at = core.arr.links.get(&j.link).and_then(|s| s.spawn_at);
    let xk = env.client_xfer(j.link);
    let (ok, pos, why) = read_pos(&msg);
    let reason: String;
    {
        let jm = core.arr.jobs.get_mut(&id).expect("the job");
        jm.reads += 1;
        if xk != jm.xk {
            jm.xk = xk;
            jm.xk_t = now;
        }
    }
    if !ok {
        let jm = core.arr.jobs.get_mut(&id).expect("the job");
        jm.missing += 1;
        jm.stable = None;
        reason = format!(
            "missing: {}",
            why.unwrap_or_else(|| "no answer (timeout)".into())
        );
    } else {
        let pos = pos.expect("a position");
        let jm = core.arr.jobs.get_mut(&id).expect("the job");
        jm.last = Some(pos);
        if is_zero(&pos) {
            jm.zero_reads += 1;
            jm.stable = None;
            reason = "zero read (0,0,0): the body has no position yet".into();
        } else {
            if jm.stable.is_none_or(|(s, _)| dist3(&pos, &s) > 0.5) {
                jm.stable = Some((pos, t0));
            }
            let stable_t = jm.stable.map_or(t0, |s| s.1);
            let xk_t = jm.xk_t;
            let in_bubble = match j.bubble {
                None => true,
                Some(b) => view
                    .as_ref()
                    .is_some_and(|v| v.here == Some(b) && !v.transferring),
            };
            let spawn_ok = !j.need_spawn || spawn_at.is_some_and(|t| now - t >= cfg.place_settle_s);
            if !in_bubble {
                reason = format!("not in bubble {} yet", j.bubble.unwrap_or(-1));
            } else if !spawn_ok {
                reason = "no first spawn yet".into();
            } else if now - stable_t < cfg.place_stable_s {
                reason = "position not stable yet".into();
            } else if now - xk_t < cfg.place_xfer_settle_s {
                reason = format!(
                    "the client is transferring (kind 21 {}): settle first",
                    xk_json(&xk)
                );
            } else {
                write(core, env, id, pos);
                return;
            }
        }
    }
    not_ready(core, env, id, &reason);
    if now - j.t0 >= cfg.place_wait_s {
        let last = core.arr.jobs.get(&id).and_then(|j| j.last);
        let why = format!("not ready in {:.0} s ({reason})", cfg.place_wait_s);
        end(core, env, id, false, &why, last);
        return;
    }
    env.place_later(cfg.place_poll_s, PStep::Poll { job: id });
}

/// `_once_on_read`
fn once_read<E: ArrEnv>(core: &mut Beacons, env: &mut E, id: u64, t0: f64, msg: Option<J>) {
    let Some(cfg) = core.arr.cfg.clone() else {
        return;
    };
    let now = env.now();
    let Some(j) = core.arr.jobs.get(&id).cloned() else {
        return;
    };
    let view = env.view(j.link);
    let spawn_at = core.arr.links.get(&j.link).and_then(|s| s.spawn_at);
    let (ok, pos, why) = read_pos(&msg);
    let mut reason: String;
    {
        let jm = core.arr.jobs.get_mut(&id).expect("the job");
        jm.reads += 1;
    }
    if !ok {
        let jm = core.arr.jobs.get_mut(&id).expect("the job");
        jm.missing += 1;
        jm.stable = None;
        reason = format!(
            "missing: {}",
            why.unwrap_or_else(|| "no answer (timeout)".into())
        );
    } else {
        let pos = pos.expect("a position");
        core.arr.jobs.get_mut(&id).expect("the job").last = Some(pos);
        let in_bubble = match j.bubble {
            None => true,
            Some(b) => view
                .as_ref()
                .is_some_and(|v| v.here == Some(b) && !v.transferring),
        };
        let spawn_ok = !j.need_spawn || spawn_at.is_some_and(|t| now - t >= cfg.place_settle_s);
        if is_zero(&pos) {
            let jm = core.arr.jobs.get_mut(&id).expect("the job");
            jm.zero_reads += 1;
            jm.stable = None;
            reason = "zero read (0,0,0): the body has no position yet".into();
        } else if !in_bubble {
            reason = format!("not in bubble {} yet", j.bubble.unwrap_or(-1));
        } else if !spawn_ok {
            reason = "no first spawn yet".into();
        } else {
            let anchor = match j.anchor {
                Some(a) => a,
                None => {
                    let a = (pos, now);
                    core.arr.jobs.get_mut(&id).expect("the job").anchor = Some(a);
                    plog(
                        env,
                        &j,
                        "landed",
                        json!({"pos": rp2(&pos), "dist": r2(dist3(&pos, &j.target)), "mode": "once"}),
                    );
                    a
                }
            };
            let far = dist3(&pos, &j.target);
            if far <= cfg.place_skip_m {
                plog(
                    env,
                    &j,
                    "skip",
                    json!({"reason": format!("the body is already at the target ({far:.1} m): no write"),
                                             "pos": rp2(&pos), "dist": r2(far)}),
                );
                end(core, env, id, true, "", Some(pos));
                return;
            }
            if let Some(mx) = cfg.place_max_m.filter(|m| far > *m) {
                skip(core, env, id, &format!("too far for a teleport that holds ({far:.0} m > place_max_m {mx:.0}: the game puts a long teleport back at the first step): the body stays at its spawn"), pos);
                return;
            }
            let moved = dist3(&pos, &anchor.0);
            if moved > cfg.place_moved_m {
                skip(
                    core,
                    env,
                    id,
                    &format!(
                        "the player is playing (moved {moved:.1} m from the arrival): no teleport"
                    ),
                    pos,
                );
                return;
            }
            // `_once_base`: the spawn (when no more than 30 s before the job), else the first valid read
            let mut cands = vec![anchor.1];
            if let Some(sp) = spawn_at.filter(|sp| *sp >= j.t0 - 30.0) {
                cands.push(sp);
            }
            let base = cands.into_iter().fold(f64::INFINITY, f64::min);
            if now - base > cfg.place_late_s {
                skip(
                    core,
                    env,
                    id,
                    &format!(
                        "too late ({:.1} s after the spawn): no teleport",
                        now - base
                    ),
                    pos,
                );
                return;
            }
            let jm = core.arr.jobs.get_mut(&id).expect("the job");
            if jm.stable.is_none_or(|(s, _)| dist3(&pos, &s) > 0.5) {
                jm.stable = Some((pos, t0));
            }
            if now - jm.stable.map_or(now, |s| s.1) >= cfg.place_once_stable_s {
                write(core, env, id, pos);
                return;
            }
            reason = "position not stable yet".into();
        }
    }
    not_ready(core, env, id, &reason);
    if now - j.t0 >= cfg.place_wait_s {
        let last = core.arr.jobs.get(&id).and_then(|j| j.last);
        reason = format!("not ready in {:.0} s ({reason})", cfg.place_wait_s);
        end(core, env, id, false, &reason, last);
        return;
    }
    env.place_later(cfg.place_poll_s, PStep::Poll { job: id });
}

/// `_place_write`: a direct write, or (hold mode, after a direct write did not hold) one step of return_step_m toward a far target
/// from the valid read `cur` (once mode never steps)
fn write<E: ArrEnv>(core: &mut Beacons, env: &mut E, id: u64, cur: [f64; 3]) {
    let step_m = core.arr.cfg.as_ref().map_or(15.0, |c| c.return_step_m);
    let Some(link) = core.arr.jobs.get(&id).map(|j| j.link) else {
        return;
    };
    let xk_w = env.client_xfer(link);
    let Some(j) = core.arr.jobs.get_mut(&id) else {
        return;
    };
    let tgt = j.target;
    let mut goal = tgt;
    let far = dist3(&cur, &tgt);
    if j.stepping && far > step_m {
        let f = step_m / far;
        goal = [
            cur[0] + (tgt[0] - cur[0]) * f,
            cur[1] + (tgt[1] - cur[1]) * f,
            cur[2] + (tgt[2] - cur[2]) * f,
        ];
    }
    j.writes += 1;
    j.xk_w = xk_w;
    let n = j.writes;
    let max_m = dist3(&cur, &goal) + 20.0;
    let jj = j.clone();
    plog(
        env,
        &jj,
        "write",
        json!({"n": n, "goal": rp2(&goal), "step": goal != tgt, "max_m": r1(max_m), "try": jj.tries + 1, "from": rp2(&cur)}),
    );
    let payload = json!({"x": goal[0], "y": goal[1], "z": goal[2], "max_m": max_m});
    if !env.place_req(
        &jj.player,
        "teleport",
        payload.as_object().cloned(),
        PStep::Write {
            job: id,
            goal,
            cur,
            n,
        },
        15.0,
    ) {
        end(core, env, id, false, "no connection", Some(cur));
    }
}

/// `_place_after_write`
#[allow(clippy::too_many_arguments)]
fn after_write<E: ArrEnv>(
    core: &mut Beacons,
    env: &mut E,
    id: u64,
    goal: [f64; 3],
    cur: [f64; 3],
    n: u32,
    msg: Option<J>,
) {
    let Some(cfg) = core.arr.cfg.clone() else {
        return;
    };
    let Some(j) = core.arr.jobs.get(&id).cloned() else {
        return;
    };
    let ok = msg
        .as_ref()
        .and_then(|m| m.get("ok"))
        .is_some_and(|v| v.as_bool().unwrap_or(!v.is_null()));
    let after: Option<[f64; 3]> = msg
        .as_ref()
        .and_then(|m| m.get("after"))
        .and_then(J::as_array)
        .filter(|a| a.len() >= 3)
        .and_then(|a| Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?]));
    let held = ok && after.is_none_or(|a| dist2(&a, &goal) <= cfg.return_hold_m);
    let why = msg
        .as_ref()
        .and_then(|m| m.get("why"))
        .and_then(J::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "no answer (timeout)".into());
    let tries = msg
        .as_ref()
        .and_then(|m| m.get("tries"))
        .cloned()
        .unwrap_or(J::Null);
    plog(
        env,
        &j,
        "written",
        json!({"n": n, "ok": held, "after": after.map(|a| rp3(&a)), "game_tries": tries,
               "why": if held { J::Null } else { json!(why) }}),
    );
    if held && goal == j.target {
        let now = env.now();
        if let Some(jm) = core.arr.jobs.get_mut(&id) {
            jm.hold_t = Some(now);
        }
        verify_at(core, env, id, 0);
        return;
    }
    if !j.hold {
        // TP-1: one write; a write that did not hold is not repeated
        if let Some(jm) = core.arr.jobs.get_mut(&id) {
            jm.tries += 1;
        }
        end(
            core,
            env,
            id,
            false,
            &format!("the write did not hold ({why}): no second write"),
            Some(after.unwrap_or(cur)),
        );
        return;
    }
    // ServerRE CX1 B3 (hold): a step that held -> the next one from where the body stands; a write that did not hold -> a try
    let Some(jm) = core.arr.jobs.get_mut(&id) else {
        return;
    };
    if held {
        jm.steps += 1;
        if jm.steps >= cfg.return_max_steps {
            end(
                core,
                env,
                id,
                false,
                "step limit reached",
                Some(after.unwrap_or(cur)),
            );
            return;
        }
        jm.reason = None;
        env.place_later(cfg.return_step_wait_s, PStep::Poll { job: id });
        return;
    }
    jm.tries += 1;
    if dist3(&cur, &jm.target) > cfg.return_step_m && cfg.return_stepwise {
        jm.stepping = true;
    }
    let tries = jm.tries;
    if tries >= cfg.place_tries {
        end(core, env, id, false, &why, Some(after.unwrap_or(cur)));
        return;
    }
    jm.reason = None;
    env.place_later(
        cfg.place_pause_s * f64::from(tries),
        PStep::Poll { job: id },
    );
}

/// the checks after a hold: place_once_verify_s (once) / place_verify_s (hold)
fn checks(cfg: &ArrCfg, hold: bool) -> &[f64] {
    if hold {
        &cfg.place_verify_s
    } else {
        &cfg.place_once_verify_s
    }
}

fn verify_at<E: ArrEnv>(core: &mut Beacons, env: &mut E, id: u64, i: usize) {
    let Some(cfg) = core.arr.cfg.clone() else {
        return;
    };
    let Some(j) = core.arr.jobs.get(&id) else {
        return;
    };
    let Some(at) = checks(&cfg, j.hold).get(i).copied() else {
        return;
    };
    let due = j.hold_t.unwrap_or(0.0) + at;
    let delay = (due - env.now()).max(0.0);
    env.place_later(delay, PStep::VerifyAt { job: id, i });
}

fn verify_read<E: ArrEnv>(core: &mut Beacons, env: &mut E, id: u64, i: usize) {
    let Some(j) = core.arr.jobs.get(&id) else {
        return;
    };
    let player = j.player.clone();
    if !env.place_req(&player, "where", None, PStep::Verify { job: id, i }, 2.0) {
        end(core, env, id, false, "no connection", None);
    }
}

/// `_place_verify_read`'s callback (once mode: a put-back is logged, never written again; hold mode: a failed check, or a client
/// transfer since the write, is a try: the next ready read places again)
fn verify_answer<E: ArrEnv>(core: &mut Beacons, env: &mut E, id: u64, i: usize, msg: Option<J>) {
    let Some(cfg) = core.arr.cfg.clone() else {
        return;
    };
    let Some(j) = core.arr.jobs.get(&id).cloned() else {
        return;
    };
    let (ok, pos, why) = read_pos(&msg);
    let pos = if ok { pos } else { None };
    let mut good = pos.is_some_and(|p| !is_zero(&p) && dist2(&p, &j.target) <= cfg.return_hold_m);
    let list = checks(&cfg, j.hold);
    let at = list.get(i).copied().unwrap_or(0.0);
    let mut line = json!({"at_s": at, "ok": good, "pos": pos.map(|p| rp3(&p)), "dist_xy": pos.map(|p| r2(dist2(&p, &j.target))),
               "why": if ok { J::Null } else { json!(why.unwrap_or_else(|| "no answer (timeout)".into())) }});
    let mut xfer_reset = false;
    if j.hold {
        // ServerRE CX1 B3: the client's own transfer since the write re-places the body (PT6-A1): not a hold
        let xk_now = env.client_xfer(j.link);
        if xk_now != j.xk_w {
            xfer_reset = true;
            good = false;
            if let Some(jm) = core.arr.jobs.get_mut(&id) {
                jm.xfer_resets += 1;
            }
            line["ok"] = json!(false);
            line["client_transfer"] = json!(format!(
                "after the write: {} -> {}",
                xk_json(&j.xk_w),
                xk_json(&xk_now)
            ));
        }
    }
    plog(env, &j, "verify", line);
    if j.hold && !good {
        let Some(jm) = core.arr.jobs.get_mut(&id) else {
            return;
        };
        jm.tries += 1;
        jm.reason = None;
        let tries = jm.tries;
        if tries >= cfg.place_tries {
            let why = format!(
                "lost after the hold (check at {at:.0} s{})",
                if xfer_reset {
                    ", the client transferred"
                } else {
                    ""
                }
            );
            end(core, env, id, false, &why, pos);
            return;
        }
        // the next try is direct again (the body may be on the ground now)
        jm.stepping = false;
        env.place_later(
            cfg.place_pause_s * f64::from(tries),
            PStep::Poll { job: id },
        );
        return;
    }
    if good {
        if i + 1 < list.len() {
            verify_at(core, env, id, i + 1);
        } else {
            end(core, env, id, true, "", pos);
        }
        return;
    }
    if let Some(jm) = core.arr.jobs.get_mut(&id) {
        jm.tries += 1;
    }
    let what = match pos {
        None => "no read".to_string(),
        Some(p) => format!("put back {:.1} m from the target", dist2(&p, &j.target)),
    };
    end(
        core,
        env,
        id,
        false,
        &format!("{what} after the write (check at {at:.0} s): no second write"),
        pos,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrive_zone_reads_hex_and_ints() {
        assert_eq!(
            arrive_zone(&json!({"arrive_zone": "D8D69CF6"})),
            Some(0xD8D6_9CF6)
        );
        assert_eq!(
            arrive_zone(&json!({"arrive_zone": "0xd8d69cf6"})),
            Some(0xD8D6_9CF6)
        );
        assert_eq!(arrive_zone(&json!({"arrive_zone": 16})), Some(16));
        assert_eq!(arrive_zone(&json!({"arrive_zone": "nope"})), None);
        assert_eq!(arrive_zone(&json!({"arrive_zone": null})), None);
        assert_eq!(arrive_zone(&json!({})), None);
        assert_eq!(zone_hex(Some(0xD8D6_9CF6)), json!("D8D69CF6"));
        assert_eq!(zone_hex(None), J::Null);
    }

    /// FIX-LA: the shipped beacons.json (XeniaDestiny/server/instances) gives the Last Array's leave beacon (bubble 0) the zone
    /// D8D69CF6; Omnigul's Will and Rasputin's Bunker have none (their arrival is in their launch bubble / the game's spawn).
    #[test]
    fn shipped_beacons_give_the_last_array_its_arrival_zone() {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../server/instances/beacons.json");
        let cfg = ArrCfg::from_settings(json!({"xdr_instance": {}}).as_object().unwrap(), file)
            .expect("the layer");
        assert_eq!(cfg.arrive_start_s, 14.0, "the beat's own 14 s");
        let mut a = Arrivals {
            cfg: Some(Arc::new(cfg)),
            ..Arrivals::default()
        };
        let spot = a.arrival_spot("array").expect("the Last Array's exit");
        assert_eq!(spot, ([-653.73, -377.85, 78.78], 0, Some(0xD8D6_9CF6)));
        assert_eq!(
            a.arrival_spot("crota").map(|s| (s.1, s.2)),
            Some((10, None))
        );
        assert_eq!(
            a.arrival_spot("rasputin").map(|s| (s.1, s.2)),
            Some((18, None))
        );
        assert!(a.arrives_at_spawn("rasputin"));
        assert!(!a.arrives_at_spawn("array"));
    }

    // ---- ServerRE CX1 B3: place_mode "hold" (PT6-A1) against a fake client ---------------------------------------------------

    use crate::beacon::spots::Spots;
    use crate::beacon::{BeaconCfg, FleetRes, IxPlan, Job, LinkView, Order, Req};
    use std::collections::VecDeque;

    /// a placement request the fake client has not answered yet: (kind, payload, step)
    type FakeReq = (String, Option<Map<String, J>>, PStep);

    /// A client that answers `where` from the body's position and `teleport` by moving it, unless the game puts the write back
    /// (`putback` writes report "did not hold"); `drift` moves the body back to `home` right after the first held write's first
    /// check is asked; `xk` is its kind-21 transfer key (`xk_change` = a new key at that time).
    struct Fake {
        t: f64,
        pos: [f64; 3],
        home: [f64; 3],
        putback: u32,
        drift: bool,
        xk: Xk,
        xk_change: Option<(f64, Xk)>,
        reqs: VecDeque<FakeReq>,
        later: Vec<(f64, PStep)>,
        lines: Vec<J>,
        teleports: Vec<[f64; 3]>,
    }

    impl Fake {
        fn new(pos: [f64; 3]) -> Fake {
            Fake {
                t: 100.0,
                pos,
                home: pos,
                putback: 0,
                drift: false,
                xk: None,
                xk_change: None,
                reqs: VecDeque::new(),
                later: Vec::new(),
                lines: Vec::new(),
                teleports: Vec::new(),
            }
        }
        fn places(&self, place: &str) -> Vec<&J> {
            self.lines.iter().filter(|l| l["place"] == place).collect()
        }
    }

    impl BeaconEnv for Fake {
        fn now(&self) -> f64 {
            self.t
        }
        fn wall(&self) -> f64 {
            self.t
        }
        fn view(&self, link: u64) -> Option<LinkView> {
            Some(LinkView {
                link,
                player: Some("0009F10000000001".into()),
                ..LinkView::default()
            })
        }
        fn send(&mut self, _: u64, _: J) -> usize {
            0
        }
        fn notice(&mut self, _: u64, _: &str, _: &str, _: &str, _: f64) -> usize {
            0
        }
        fn where_req(&mut self, _: u64, _: &str, _: Req, _: f64) -> bool {
            false
        }
        fn later(&mut self, _: f64, _: Job) {}
        fn fleet_enter(&mut self, _: u64, _: &str) -> FleetRes {
            FleetRes::default()
        }
        fn fleet_leave(&mut self, _: u64, _: bool) -> FleetRes {
            FleetRes::default()
        }
        fn fireteam_accounts(&self, _: u64) -> Option<Vec<i64>> {
            None
        }
        fn entry_row(&self, _: &str) -> Option<i64> {
            None
        }
        fn order_transfer(&mut self, _: u64, _: Order) -> Option<Vec<J>> {
            None
        }
        fn chain(&mut self, _: i64, _: i64, _: f64, _: &str, _: &str) {}
        fn host_cmd(&mut self, _: i64, _: &str, _: &[String], _: &str) {}
        fn script_beat(&mut self, _: u64, _: &str) {}
        fn return_solo(&mut self, _: u64, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn record_gateway(&mut self, _: &str, _: i64, _: [f64; 3]) {}
        fn place_player(&mut self, _: u64, _: [f64; 3], _: &str, _: i64) {}
        fn enter_hooks(&mut self, _: &str, _: &[(i64, Option<i64>)]) {}
        fn chained(&mut self, _: i64) {}
        fn put_launch(&mut self, _: i64, _: crate::raid::Pending) {}
        fn xuid(&self, _: u64) -> Option<String> {
            None
        }
        fn log(&mut self, _: &str, _: J) {}
    }

    impl ArrEnv for Fake {
        fn area_of(&self, _: &str) -> Option<Area> {
            None
        }
        fn take_return(&mut self, _: i64) -> Option<Ret> {
            None
        }
        fn connected(&self, _: &str) -> bool {
            true
        }
        fn place_req(
            &mut self,
            _: &str,
            kind: &str,
            payload: Option<Map<String, J>>,
            step: PStep,
            _: f64,
        ) -> bool {
            self.reqs.push_back((kind.to_string(), payload, step));
            true
        }
        fn place_later(&mut self, delay_s: f64, step: PStep) {
            self.later.push((self.t + delay_s, step));
        }
        fn order_bubble(&mut self, _: u64, _: i64, _: Option<u32>, _: &str) -> Option<bool> {
            None
        }
        fn ilog(&mut self, fields: J) {
            self.lines.push(fields);
        }
        fn client_xfer(&self, _: u64) -> Xk {
            self.xk
        }
    }

    fn core_with(o: J) -> Beacons {
        let mut core = Beacons::new(
            BeaconCfg::from_raw(&Map::new()),
            Spots::default(),
            IxPlan::default(),
            None,
        );
        let cfg = ArrCfg::from_settings(
            json!({ "xdr_instance": o }).as_object().unwrap(),
            PathBuf::from("/nonexistent/beacons.json"),
        )
        .unwrap();
        core.arr.cfg = Some(Arc::new(cfg));
        core
    }

    /// Runs the placement to its end (requests answered at once, scheduled steps in time order), at most 60 s of fake time.
    fn drive(core: &mut Beacons, env: &mut Fake) {
        let mut checks_asked = 0;
        for _ in 0..2000 {
            if let Some((kind, payload, step)) = env.reqs.pop_front() {
                let msg = if kind == "teleport" {
                    let p = payload.unwrap();
                    let goal = [
                        p["x"].as_f64().unwrap(),
                        p["y"].as_f64().unwrap(),
                        p["z"].as_f64().unwrap(),
                    ];
                    env.teleports.push(goal);
                    if env.putback > 0 {
                        env.putback -= 1;
                        json!({"ok": false, "why": "the position did not hold after write", "after": env.pos})
                    } else {
                        env.pos = goal;
                        json!({"ok": true, "after": goal})
                    }
                } else {
                    if matches!(step, PStep::Verify { .. }) {
                        checks_asked += 1;
                        if env.drift && checks_asked == 1 {
                            env.pos = env.home;
                        }
                    }
                    json!({"ok": true, "x": env.pos[0], "y": env.pos[1], "z": env.pos[2]})
                };
                on_reply(core, env, step, Some(msg));
                continue;
            }
            if env.later.is_empty() {
                return;
            }
            env.later.sort_by(|a, b| a.0.total_cmp(&b.0));
            let (at, step) = env.later.remove(0);
            env.t = env.t.max(at);
            if let Some((when, k)) = env.xk_change {
                if env.t >= when {
                    env.xk = k;
                    env.xk_change = None;
                }
            }
            run(core, env, step);
            assert!(env.t < 200.0, "runaway placement");
        }
        panic!("the placement did not end");
    }

    const TARGET: [f64; 3] = [10.0, 0.0, 0.0];

    #[test]
    fn hold_mode_settings_and_the_once_default() {
        let c = core_with(json!({}));
        let cfg = c.arr.cfg.as_ref().unwrap();
        assert!(!cfg.hold(), "once stays the default");
        assert_eq!(
            (cfg.place_tries, cfg.place_verify_s.clone()),
            (4, vec![2.0, 6.0, 12.0])
        );
        let c = core_with(json!({"place_mode": "hold", "place_tries": 3, "place_verify_s": [1.0]}));
        let cfg = c.arr.cfg.as_ref().unwrap();
        assert!(cfg.hold());
        assert_eq!(
            (cfg.place_tries, cfg.place_verify_s.clone()),
            (3, vec![1.0])
        );
    }

    /// once (unchanged): the game puts the one write back -> done ok false, no second write; the done line names the area
    #[test]
    fn once_mode_does_not_write_twice() {
        let mut core = core_with(json!({}));
        let mut env = Fake::new([1.0, 0.0, 0.0]);
        env.putback = 1;
        place_player(&mut core, &mut env, 1, TARGET, "arrival", None, false, None);
        drive(&mut core, &mut env);
        assert_eq!(env.teleports.len(), 1);
        let d = env.places("done")[0].clone();
        assert_eq!(
            (d["ok"].clone(), d["mode"].clone(), d["writes"].clone()),
            (json!(false), json!("once"), json!(1)),
            "{d}"
        );
        assert!(
            d["why_end"].as_str().unwrap().contains("no second write"),
            "{d}"
        );
        assert!(d.as_object().unwrap().contains_key("area"), "{d}");
    }

    /// hold: a write the game puts back is a try; after place_pause_s the next ready read writes again, which holds and passes the
    /// +2 / +6 / +12 s checks
    #[test]
    fn hold_mode_writes_again_after_a_put_back() {
        let mut core = core_with(json!({"place_mode": "hold"}));
        let mut env = Fake::new([1.0, 0.0, 0.0]);
        env.putback = 1;
        place_player(
            &mut core,
            &mut env,
            1,
            TARGET,
            "arrival",
            None,
            false,
            Some("crota".into()),
        );
        drive(&mut core, &mut env);
        assert_eq!(env.teleports, vec![TARGET, TARGET]);
        let w = env.places("written");
        assert_eq!(
            (w[0]["ok"].clone(), w[1]["ok"].clone()),
            (json!(false), json!(true))
        );
        assert_eq!(env.places("verify").len(), 3, "+2 / +6 / +12 s");
        let d = env.places("done")[0].clone();
        assert_eq!(
            (
                d["ok"].clone(),
                d["mode"].clone(),
                d["writes"].clone(),
                d["tries"].clone()
            ),
            (json!(true), json!("hold"), json!(2), json!(1)),
            "{d}"
        );
        assert_eq!(d["area"], json!("crota"));
    }

    /// hold: a check after a held write that finds the body put back is a try: placed again, then held
    #[test]
    fn hold_mode_places_again_when_a_check_fails() {
        let mut core = core_with(json!({"place_mode": "hold"}));
        let mut env = Fake::new([1.0, 0.0, 0.0]);
        env.drift = true;
        place_player(&mut core, &mut env, 1, TARGET, "return", None, false, None);
        drive(&mut core, &mut env);
        assert_eq!(env.teleports.len(), 2);
        let v = env.places("verify");
        assert_eq!(v[0]["ok"], json!(false));
        let d = env.places("done")[0].clone();
        assert_eq!(
            (d["ok"].clone(), d["writes"].clone()),
            (json!(true), json!(2)),
            "{d}"
        );
    }

    /// hold: a body the game always puts back ends after place_tries writes (no endless loop)
    #[test]
    fn hold_mode_gives_up_after_place_tries() {
        let mut core = core_with(json!({"place_mode": "hold", "place_tries": 3}));
        let mut env = Fake::new([1.0, 0.0, 0.0]);
        env.putback = 99;
        place_player(&mut core, &mut env, 1, TARGET, "arrival", None, false, None);
        drive(&mut core, &mut env);
        assert_eq!(env.teleports.len(), 3);
        let d = env.places("done")[0].clone();
        assert_eq!(
            (d["ok"].clone(), d["tries"].clone()),
            (json!(false), json!(3)),
            "{d}"
        );
    }

    /// hold: the client's own transfer (its kind-21 key changes) holds the write back until the key is still for
    /// place_xfer_settle_s; a change between the write and a check fails the check (client_transfer)
    #[test]
    fn hold_mode_waits_for_the_clients_transfer() {
        let mut core = core_with(json!({"place_mode": "hold"}));
        let mut env = Fake::new([1.0, 0.0, 0.0]);
        env.xk = Some([Some(1), Some(4), Some(24), None]);
        place_player(&mut core, &mut env, 1, TARGET, "arrival", None, false, None);
        // the key is new at the first read: no write before 2 s of it
        drive(&mut core, &mut env);
        let wait: Vec<&J> = env.places("wait");
        assert!(
            wait.iter().any(|w| w["reason"]
                .as_str()
                .unwrap()
                .starts_with("the client is transferring")),
            "{wait:?}"
        );
        assert!(env.places("done")[0]["ok"] == json!(true));
        // the key changes after the write: the first check fails with the transfer named, then the job places again
        let mut core = core_with(json!({"place_mode": "hold"}));
        let mut env = Fake::new([1.0, 0.0, 0.0]);
        env.xk = Some([Some(1), Some(4), Some(24), None]);
        env.xk_change = Some((103.5, Some([Some(2), Some(4), Some(25), None])));
        place_player(&mut core, &mut env, 1, TARGET, "arrival", None, false, None);
        drive(&mut core, &mut env);
        let v = env.places("verify");
        assert!(
            v.iter()
                .any(|x| x.get("client_transfer").is_some_and(|c| !c.is_null())),
            "{v:?}"
        );
        let d = env.places("done")[0].clone();
        assert_eq!(d["ok"], json!(true), "{d}");
        assert!(d["xfer_resets"].as_u64().unwrap() >= 1, "{d}");
        assert!(env.teleports.len() >= 2);
    }

    /// hold: a far target whose direct write does not hold is reached in steps of return_step_m from the valid read
    #[test]
    fn hold_mode_steps_toward_a_far_target() {
        let mut core = core_with(json!({"place_mode": "hold"}));
        let mut env = Fake::new([0.5, 0.0, 0.0]);
        env.putback = 1;
        let far = [40.0, 0.0, 0.0];
        place_player(&mut core, &mut env, 1, far, "return", None, false, None);
        drive(&mut core, &mut env);
        // direct (put back), then 15 m steps from the read: 15.5, 30.5, then the last 9.5 m direct
        let got: Vec<[f64; 3]> = env
            .teleports
            .iter()
            .map(|p| [r2(p[0]), r2(p[1]), r2(p[2])])
            .collect();
        assert_eq!(got, vec![far, [15.5, 0.0, 0.0], [30.5, 0.0, 0.0], far]);
        let steps: Vec<bool> = env
            .places("write")
            .iter()
            .map(|w| w["step"] == json!(true))
            .collect();
        assert_eq!(steps, vec![false, true, true, false]);
        let d = env.places("done")[0].clone();
        assert_eq!(
            (d["ok"].clone(), d["steps"].clone()),
            (json!(true), json!(2)),
            "{d}"
        );
    }
}
