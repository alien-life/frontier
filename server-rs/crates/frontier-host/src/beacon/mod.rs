//! XeniaDestiny handlers/instance_beacon_x360.py's BEACONS (PT5-E2, PT6-A2, PT7, PT8-B, ENTER-1, CROTA-B1/B2, CROTA-R5's launch beacons,
//! RAID2-S triggers, HELL-1 / HELL-2, WALL-B objectives; X1d, NOTES_X1 X1-28): the sans-IO core [`Beacons`] and its world [`BeaconEnv`].
//! The raid's phase chain is [`crate::raid`]; the areas' boss / SLAIN / end clear are [`crate::area`]; this module is everything a console
//! touches with its overlay: the markers, the hold-X prompt, its `prompt_done`, the fireteam's entry and exit, the world beacons'
//! transfers and launches, the triggers, the stranded rescue and the arrival watch.
//!
//! The Python ran all of it from every host link's tick and the notice hub's threads, on the engine objects; here the per-link state
//! is keyed by the link id, the per-console state by the player (XUID), and the env answers what the engine attributes said
//! ([`LinkView`]). Every public method names the Python function it mirrors. `feature` is the instance adapter (a Feature on every
//! instance while the layer is composed), `fleet` instance_fireteam_x360's enter / leave.

pub mod arrival;
pub mod enter1;
pub mod feature;
pub mod fleet;
pub mod spots;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{json, Map, Value as J};

use spots::{dist3, r1, r2, LaunchValue, Spot, Spots, To};

/// PATROL / PATROL_ROW
pub const PATROL: &str = "cosmo_patrols_1";
/// PLACE_HOLD_S (PT7-B)
pub const PLACE_HOLD_S: f64 = 60.0;
/// DEATH_READS_KEEP_S (HELL-2)
pub const DEATH_READS_KEEP_S: f64 = 12.0;
/// NO_BODY_WORDS: xdr_notice_player.cc ReadChain's whys
pub const NO_BODY_WORDS: [&str; 5] = [
    "no object",
    "not spawned",
    "no local player",
    "no datum",
    "zero position",
];
pub const GATE_SUB: &str = "A FIRETEAM MEMBER LACKS THE CROTA CLIENT";
/// ENTRY_ROWS_FALLBACK
pub fn entry_row_fallback(area: &str) -> Option<i64> {
    Some(match area {
        "dome_c" => 140,
        "array" => 145,
        "crota" => 346,
        "refinery" => 329,
        "rasputin" => 331,
        "command" => 427,
        "lair" => 234,
        _ => return None,
    })
}

// ---- settings ---------------------------------------------------------------------------------------------------------------------------

/// `config()`: DEFAULTS with `xdr_instance_beacon` over them (the keys the beacons read; the raid's own are [`crate::raid::RaidCfg`]).
#[derive(Clone, Debug, PartialEq)]
pub struct BeaconCfg {
    pub raw: Map<String, J>,
    pub radius_m: f64,
    pub poll_s: f64,
    pub where_timeout_s: f64,
    pub marker_s: f64,
    pub marker_ttl_s: f64,
    pub prompt_ttl_s: f64,
    pub hold_ms: i64,
    pub confirm_s: f64,
    pub lock_s: f64,
    pub enter_confirm_s: f64,
    pub stranded_exit: bool,
    pub done_keep: usize,
    pub grant_flags: bool,
    pub chain_s: f64,
    pub test_caps: Option<Vec<String>>,
    pub require_exit: bool,
    pub world_consoles: Vec<String>,
    pub warp_lock_s: f64,
    pub warp_settle_s: f64,
    pub warp_wait_s: f64,
    pub warp_body_s: f64,
    pub stranded_s: f64,
    pub stranded_again_s: f64,
    pub stranded_dead_s: f64,
    pub stranded_first_body_s: f64,
    pub raid: bool,
    pub launch_stagger_s: f64,
    pub launch_lead_s: f64,
    pub launch_ttl_s: f64,
    pub launch_wait_s: f64,
    pub launch_body_s: f64,
    pub trigger_rearm_s: f64,
    pub stranded_in_place: bool,
}

fn truthy(v: Option<&J>) -> bool {
    match v {
        None | Some(J::Null) => false,
        Some(J::Bool(b)) => *b,
        Some(J::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
        Some(J::String(s)) => !s.is_empty(),
        Some(J::Array(a)) => !a.is_empty(),
        Some(J::Object(o)) => !o.is_empty(),
    }
}

impl BeaconCfg {
    /// None without an `xdr_instance_beacon` object (the module is then off).
    pub fn from_raw(raw: &Map<String, J>) -> BeaconCfg {
        let f = |k: &str, d: f64| raw.get(k).and_then(J::as_f64).unwrap_or(d);
        let b = |k: &str, d: bool| raw.get(k).map_or(d, |v| truthy(Some(v)));
        BeaconCfg {
            raw: raw.clone(),
            radius_m: f("radius_m", 3.0),
            poll_s: f("poll_s", 0.4),
            where_timeout_s: f("where_timeout_s", 2.0),
            marker_s: f("marker_s", 2.0),
            marker_ttl_s: f("marker_ttl_s", 3.0),
            prompt_ttl_s: f("prompt_ttl_s", 1.5),
            hold_ms: raw
                .get("hold_ms")
                .and_then(J::as_f64)
                .map_or(1000, |x| x as i64),
            confirm_s: f("confirm_s", 4.0),
            lock_s: f("lock_s", 60.0),
            enter_confirm_s: f("enter_confirm_s", 20.0),
            stranded_exit: b("stranded_exit", true),
            done_keep: raw.get("done_keep").and_then(J::as_u64).unwrap_or(16) as usize,
            grant_flags: b("grant_flags", true),
            chain_s: f("chain_s", 3.0),
            test_caps: raw.get("test_caps").and_then(J::as_array).map(|a| {
                a.iter()
                    .map(|c| c.as_str().map_or_else(|| c.to_string(), str::to_string))
                    .collect()
            }),
            require_exit: b("require_exit", true),
            world_consoles: raw
                .get("world_consoles")
                .and_then(J::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(J::as_str)
                        .map(|s| s.trim().to_uppercase())
                        .collect()
                })
                .unwrap_or_default(),
            warp_lock_s: f("warp_lock_s", 15.0),
            warp_settle_s: f("warp_settle_s", 3.0),
            warp_wait_s: f("warp_wait_s", 90.0),
            warp_body_s: f("warp_body_s", 12.0),
            stranded_s: f("stranded_s", 10.0),
            stranded_again_s: f("stranded_again_s", 30.0),
            stranded_dead_s: f("stranded_dead_s", 20.0),
            stranded_first_body_s: f("stranded_first_body_s", 60.0),
            raid: b("raid", false),
            launch_stagger_s: f("launch_stagger_s", 1.0),
            launch_lead_s: f("launch_lead_s", 1.5),
            launch_ttl_s: f("launch_ttl_s", 240.0),
            launch_wait_s: f("launch_wait_s", 180.0),
            launch_body_s: f("launch_body_s", 75.0),
            trigger_rearm_s: f("trigger_rearm_s", 30.0),
            stranded_in_place: b("stranded_in_place", false),
        }
    }

    /// `_setting_sees`' lookup: a setting of xdr_instance_beacon is true
    pub fn setting(&self, k: &str) -> bool {
        truthy(self.raw.get(k))
    }
}

/// The instance layer's plan as the beacons read it (instance_x360 STATE plan / areas / cfg own_sections).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IxPlan {
    pub patrol: String,
    /// base scenario -> (area id, land bubble)
    pub by_scenario: BTreeMap<String, (String, i64)>,
    /// area -> its inside bubbles (plan "inside")
    pub inside: BTreeMap<String, Vec<i64>>,
    /// area -> min_level
    pub min_level: BTreeMap<String, i64>,
    /// WALL-B own_sections
    pub own_sections: BTreeSet<String>,
}

/// The world file's raid as the launch beacons read it (`_launch_spec`): None = the raid is off (no setting / no section).
pub trait LaunchSpecs: Send + Sync {
    fn spec(&self, value: &str) -> Option<crate::raid::LaunchSpec>;
}

impl LaunchSpecs for crate::raid::RaidSpec {
    fn spec(&self, value: &str) -> Option<crate::raid::LaunchSpec> {
        self.launch_spec(value)
    }
}

// ---- what the core asks the world --------------------------------------------------------------------------------------------------------

/// What the Python read off a host link (the engine's attributes and the fireteam module's answers for it).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct LinkView {
    pub link: u64,
    /// the instance (host id); a solo link's own
    pub host_id: u64,
    pub player: Option<String>,
    pub account: Option<i64>,
    pub character: Option<i64>,
    /// `engine._scenario_name(cfg)`
    pub scenario: String,
    /// `_here`: refresh_bubble else bubble
    pub here: Option<i64>,
    /// `_transferring`: a transfer or a pending order
    pub transferring: bool,
    /// join + spawn_sent + snapshot_bubble
    pub ready: bool,
    /// not left
    pub alive: bool,
    /// no shared instance (`_solo`)
    pub solo: bool,
    pub caps: Vec<String>,
    pub level: Option<i64>,
    /// the fireteam module is there (`_fleet()` not None)
    pub fleet: bool,
    /// `fleet.is_leader(engine)`
    pub leader: bool,
    /// `fleet.leader_present(engine)` (None: the function is absent)
    pub leader_present: Option<bool>,
    /// `fleet.launch_taken(engine)` (None: absent -> not alive)
    pub launch_taken: Option<bool>,
    /// `engine._per_member_orders()`
    pub per_member_orders: bool,
    /// RAID-DZ `xdr_revive_only`
    pub revive_only: bool,
    /// the instance's live members (links, member order; this link included)
    pub members: Vec<u64>,
    /// the instance script's fired beats (WALL-B objectives)
    pub fired: Vec<String>,
    /// STAB1-L: the instance's serial in this process (the Python's `engine.instance`, the holder of `xdr_triggered` and
    /// `xdr_objective_done`): a new instance of the same host id is a new serial. 0 = not given (the core's own tests: one instance)
    pub instance: u64,
}

/// A `where` / teleport request's purpose (the Python's callbacks).
#[derive(Clone, Debug, PartialEq)]
pub enum Req {
    /// `_poll`'s callback -> `_on_read`
    Poll { gen: u64, t0: f64 },
    /// `_on_prompt_done_link`'s fresh read -> `_on_fresh`
    Fresh { prompt: Prompt },
    /// `_body_read` (the arrival's body check)
    Body,
}

/// A `where` answer (None = no answer / timeout).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Read {
    pub ok: bool,
    pub pos: Option<[f64; 3]>,
    pub why: Option<String>,
}

impl Read {
    pub fn from_json(msg: Option<&J>) -> Option<Read> {
        let m = msg?;
        let ok = m.get("ok").is_some_and(|v| truthy(Some(v)));
        let num = |k: &str| m.get(k).and_then(J::as_f64);
        let pos = match (num("x"), num("y"), num("z")) {
            (Some(x), Some(y), Some(z)) if ok => Some([x, y, z]),
            _ => None,
        };
        Some(Read {
            ok: ok && pos.is_some(),
            pos,
            why: m.get("why").and_then(J::as_str).map(str::to_string),
        })
    }
}

/// A later step (`_later`'s closures).
#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    /// `_poll_as`
    Poll { link: u64, gen: u64 },
    /// `_launch_targets.go` for target k > 0
    Chain {
        link: u64,
        character: i64,
        row: i64,
        chain_s: f64,
        serial: String,
    },
}

/// `fleet.enter` / `fleet.leave`'s answer (the fields the beacon reads).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct FleetRes {
    pub ok: bool,
    pub why: Option<String>,
    /// enter: the present members (character id, account id)
    pub present: Vec<(Option<i64>, Option<i64>)>,
    pub skipped: J,
    /// leave: how many went back
    pub returned: usize,
}

/// A host transfer order (`Engine._order_transfer`'s spec).
#[derive(Clone, Debug, PartialEq)]
pub struct Order {
    pub bubble: i64,
    pub zone: Option<u32>,
    /// None = "self"; else the members' character ids as 16 hex
    pub members: Option<Vec<String>>,
    pub targets: Vec<u64>,
    pub why: J,
}

/// The world of the beacons (the Python's hub, fleet, instance layer, control queue, scheduler, engine hooks and log).
pub trait BeaconEnv {
    /// seconds (the Python's monotonic clock)
    fn now(&self) -> f64;
    /// unix seconds (the launch book's `t`)
    fn wall(&self) -> f64;
    fn view(&self, link: u64) -> Option<LinkView>;
    /// `hub.send_for_engine(engine, msg)`
    fn send(&mut self, link: u64, msg: J) -> usize;
    /// `hub.show_for(engine, nid, title, sub, ttl_s)`
    fn notice(&mut self, link: u64, nid: &str, title: &str, sub: &str, ttl: f64) -> usize;
    /// `hub.request_for_player(player, "where", ...)`: -> false when nothing was sent (no connection)
    fn where_req(&mut self, link: u64, player: &str, req: Req, timeout_s: f64) -> bool;
    fn later(&mut self, delay_s: f64, job: Job);
    fn fleet_enter(&mut self, link: u64, area: &str) -> FleetRes;
    fn fleet_leave(&mut self, link: u64, as_leader: bool) -> FleetRes;
    /// `fleet.fireteam_of(link)`'s members' account ids (None: no fireteam module / no answer)
    fn fireteam_accounts(&self, link: u64) -> Option<Vec<i64>>;
    /// `fleet._entry_rows()[area]` (None: the module has no row: the fallback table)
    fn entry_row(&self, area: &str) -> Option<i64>;
    /// `engine._order_transfer(...)`: -> the members given the order (None: refused / no hook)
    fn order_transfer(&mut self, link: u64, order: Order) -> Option<Vec<J>>;
    /// `control.queue_character({"cmd": "chain", ...})`
    fn chain(&mut self, character: i64, row: i64, chain_s: f64, serial: &str, from_beat: &str);
    /// `_queue_host` (WALL-B objectives: devices / transfer / objects / spawn, run by `runner`'s link)
    fn host_cmd(&mut self, runner_character: i64, cmd: &str, args: &[String], serial: &str);
    /// `engine._script_event(cfg, "beat", name=...)` on `link`'s instance
    fn script_beat(&mut self, link: u64, name: &str);
    /// `ix._return_now(engine, ..., area, now, "beacon")` (a solo link's exact return)
    fn return_solo(&mut self, link: u64, area: &str) -> Result<(), String>;
    /// `ix.STATE["last_gw"][player] = (gw, now)` and `ix.STATE["gw"][player][gw] = {"entry": pos, "armed": pos}`
    fn record_gateway(&mut self, player: &str, gw: i64, pos: [f64; 3]);
    /// `ix.place_player(engine, target, why, bubble, done)`: the placement; `done` is the core's [`Beacons::placed`]
    fn place_player(&mut self, link: u64, target: [f64; 3], why: &str, bubble: i64);
    /// ENTER-1 `fleet.launch_taken(engine)` when the view does not carry it (asked only at an entering hold's confirm check)
    fn launch_taken(&self, _link: u64) -> Option<bool> {
        None
    }
    /// ENTER-1 / RAID-CH1 `_reset_chained`: the record's stale chain mark cleared -> what it was (None: nothing / not reachable)
    fn reset_chained(&mut self, _link: u64) -> Option<J> {
        None
    }
    /// WALL-B enter hooks (wall_x360 `mark`) with [{"character_id", "account_id"}]
    fn enter_hooks(&mut self, area: &str, members: &[(i64, Option<i64>)]);
    /// BEACON_FT-14 `fleet.CHAINED[aid]`
    fn chained(&mut self, account: i64);
    /// the launch book (`STATE["launch_pending"]`, shared with the raid layer)
    fn put_launch(&mut self, character: i64, p: crate::raid::Pending);
    /// `_xuid(engine)`: the account's platform id, else the hub's player
    fn xuid(&self, link: u64) -> Option<String>;
    /// COF1-2: tell the darkness layer that `link`'s body fell out of the map in a revive-only raid phase while its whole
    /// fireteam is down (darkness counts it as that member's death, so the fireteam wipe restarts the encounter). -> handed on
    fn fell_out(&mut self, _link: u64, _why: &str) -> bool {
        false
    }
    /// STAB1-L: seconds on one clock for every instance of the process (the Python's `_now()`, time.monotonic), for the state kept
    /// per player across instances (walk_off_hold, quiet_until, death_reads): `now` is each instance's own age. Default: `now`
    /// (an env of one instance)
    fn mono(&self) -> f64 {
        self.now()
    }
    /// `_log(note, **fields)`; `note` without the "instance_beacon_" prefix
    fn log(&mut self, note: &str, fields: J);
}

// ---- state ------------------------------------------------------------------------------------------------------------------------------

/// `scope_of`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    Patrol,
    Area(String),
    World(String, i64),
}

impl Scope {
    pub fn to_json(&self) -> J {
        match self {
            Scope::Patrol => json!(["patrol", null]),
            Scope::Area(a) => json!(["area", a]),
            Scope::World(s, b) => json!(["world", s, b]),
        }
    }
}

/// (kind, area): a beacon.
pub type Key = (String, String);

#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub id: String,
    pub kind: String,
    pub area: String,
    pub enabled: bool,
    pub dist: f64,
}

/// A world beacon's transfer / launch under way for a link (`xdr_warp_pending`).
#[derive(Clone, Debug, PartialEq)]
pub struct WarpPending {
    pub beacon: String,
    pub bubble: i64,
    pub t: f64,
    pub seen: Option<f64>,
    pub place: Option<[f64; 3]>,
    pub place_mode: Option<String>,
    pub quiet: Vec<String>,
    pub fallback: Option<To>,
    pub fallback_notice: Option<String>,
    pub wait_s: Option<f64>,
    pub body_s: Option<f64>,
    pub body_t: Option<f64>,
    pub read: Option<(bool, Option<[f64; 3]>, Option<String>)>,
    pub ask_t: f64,
    pub asking: bool,
    pub no_body: u32,
}

impl WarpPending {
    fn new(
        beacon: String,
        bubble: i64,
        t: f64,
        to: &To,
        fallback_notice: Option<String>,
    ) -> WarpPending {
        WarpPending {
            beacon,
            bubble,
            t,
            seen: None,
            place: to.place,
            place_mode: to.place_mode.clone(),
            quiet: to.quiet.clone(),
            fallback: to.fallback.as_deref().cloned(),
            fallback_notice,
            wait_s: None,
            body_s: None,
            body_t: None,
            read: None,
            ask_t: 0.0,
            asking: false,
            no_body: 0,
        }
    }
}

/// `_lst(engine)` + the engine attributes the beacons keep (xdr_warp_pending, xdr_launching, xdr_dead_t, ...).
#[derive(Clone, Debug, Default)]
pub struct LinkSt {
    pub scope: Option<Scope>,
    pub scope_sent: Option<Scope>,
    pub marker_t: Option<f64>,
    pub polling: bool,
    pub near: Option<Key>,
    pub approach: u64,
    pub prompt: Option<Prompt>,
    pub suppressed: BTreeSet<Key>,
    pub entering: BTreeMap<String, f64>,
    pub leaving: BTreeMap<String, f64>,
    pub done_ids: Vec<String>,
    pub last_read: Option<(f64, [f64; 3])>,
    pub gen: u64,
    pub scope_logged: bool,
    pub noplayer_logged: bool,
    pub nobody_since: Option<f64>,
    pub nobody_why: Option<String>,
    pub body_seen: bool,
    pub t_first: Option<f64>,
    pub stranded_t: Option<f64>,
    pub near_since: Option<f64>,
    pub trig_prev: Option<(f64, [f64; 3])>,
    pub trig_trace: Vec<(f64, [f64; 3])>,
    pub trig_how: Option<String>,
    // engine.__dict__
    pub warp_pending: Option<WarpPending>,
    pub launching: Option<f64>,
    pub dead_t: Option<f64>,
    pub jump_ignored: u32,
    pub death_ignored: u32,
    pub objective_events: Vec<String>,
    pub launch_start: bool,
    pub link_logged: bool,
    /// COF1-3: the link's last prompt-poll answers in a world scope (answer time, pos, or the failed read's why), for the diagnostics
    pub read_trace: Vec<(f64, Option<[f64; 3]>, Option<String>)>,
    /// COF1-3: `trigger_gated` lines logged (capped)
    pub gate_logged: u32,
    /// STAB1-L: `trigger_gated` why "rearm" lines logged (capped)
    pub rearm_logged: u32,
    /// COF1-1: the previous read a box crossing came from (age s, pos), for the fire's log line
    pub trig_from: Option<(f64, [f64; 3])>,
    /// COF1-2: when this link's fall out of the map was handed to darkness as part of a fireteam wipe
    pub wipe_asked: Option<f64>,
}

/// COF1-3: reads kept per link for the diagnostics (~45 s at the 0.4 s poll + the answer's round trip)
const READ_TRACE_KEEP: usize = 96;
/// COF1-3: reads per member in a `stranded_trace` / `trigger_gated` line
const TRACE_OUT: usize = 32;
/// COF1-3: `trigger_gated` lines per link
const GATE_LOG_CAP: u32 = 20;
/// STAB1-L: `trigger_gated` lines with why "rearm" per link (a refusal by the trigger's re-arm; after a fire the fireteam's own
/// transfer reads inside for a few seconds, so few)
const REARM_LOG_CAP: u32 = 4;

/// STAB1-L: whose re-arm / objective marks a link reads: (host id, or a solo link; the instance's serial). The Python's holder was
/// `engine.instance` (else the engine): per instance. The host id alone outlived the instance (the next instance of the same
/// console has the same host id) while each instance's clock starts at 0: THE LIGHT lockout.
pub type Holder = (u64, u64);

fn trig_holder(v: &LinkView) -> Holder {
    (if v.solo { v.link } else { v.host_id }, v.instance)
}

fn objective_holder(v: &LinkView) -> Holder {
    (v.host_id, v.instance)
}

/// The process-wide beacon state (the Python's STATE) and every link's own.
pub struct Beacons {
    pub cfg: BeaconCfg,
    pub spots: Spots,
    pub plan: IxPlan,
    pub launches: Option<std::sync::Arc<dyn LaunchSpecs>>,
    pub links: HashMap<u64, LinkSt>,
    /// player -> the owning link (STATE["links"])
    pub owners: HashMap<String, u64>,
    /// player -> its links (STATE["all_links"]), and each link's birth order
    pub all_links: HashMap<String, Vec<u64>>,
    born: HashMap<u64, u64>,
    born_n: u64,
    pub walk_off: HashMap<String, BTreeSet<Key>>,
    /// player -> until, on the process clock (`BeaconEnv::mono`, STAB1-L): a hold set by a launch / warp outlives its instance
    pub walk_off_hold: HashMap<String, f64>,
    /// (player, beacon) -> until, on the process clock (`BeaconEnv::mono`, STAB1-L)
    pub quiet_until: HashMap<(String, Key), f64>,
    approach_seq: u64,
    pub seq: u64,
    /// player -> the last reads (time on the process clock `BeaconEnv::mono`, STAB1-L; pos)
    death_reads: HashMap<String, Vec<(f64, [f64; 3])>>,
    /// instance (STAB1-L: host id or solo link + the instance's serial) -> beacon -> fired at (the instance's clock; RAID2-S
    /// `xdr_triggered`)
    triggered: HashMap<Holder, BTreeMap<String, f64>>,
    /// instance (STAB1-L: host id + the instance's serial) -> objective -> used at (WALL-B `xdr_objective_done`)
    objective_done: HashMap<Holder, BTreeMap<String, f64>>,
    /// character -> a launch's arrival watch to put on its next link (`_launch_cfg`)
    arrivals: HashMap<i64, (WarpPending, f64)>,
    /// link -> the quiet of the placement under way (`done`'s `_quiet_start`)
    pub pending_quiet: HashMap<u64, Vec<String>>,
    /// Y7: instance_x360's arrival placement, INSTANCE / THE COSMODROME notices and the return's placement (arrival.rs)
    pub arr: arrival::Arrivals,
}

fn rp(p: &[f64; 3]) -> J {
    json!([r2(p[0]), r2(p[1]), r2(p[2])])
}

fn hex16(cid: i64) -> String {
    format!("{:016x}", cid as u64)
}

/// `base_name` (WALL-B own sections keep their "@" suffix).
pub fn base_name(scenario: &str, own: &BTreeSet<String>) -> String {
    if scenario.contains('@') && own.contains(scenario) {
        return scenario.to_string();
    }
    scenario.split('@').next().unwrap_or(scenario).to_string()
}

impl Beacons {
    pub fn new(
        cfg: BeaconCfg,
        spots: Spots,
        plan: IxPlan,
        launches: Option<std::sync::Arc<dyn LaunchSpecs>>,
    ) -> Beacons {
        Beacons {
            cfg,
            spots,
            plan,
            launches,
            links: HashMap::new(),
            owners: HashMap::new(),
            all_links: HashMap::new(),
            born: HashMap::new(),
            born_n: 0,
            walk_off: HashMap::new(),
            walk_off_hold: HashMap::new(),
            quiet_until: HashMap::new(),
            approach_seq: 0,
            seq: 0,
            death_reads: HashMap::new(),
            triggered: HashMap::new(),
            objective_done: HashMap::new(),
            arrivals: HashMap::new(),
            pending_quiet: HashMap::new(),
            arr: arrival::Arrivals::default(),
        }
    }

    fn st(&mut self, link: u64) -> &mut LinkSt {
        self.links.entry(link).or_default()
    }

    /// The link left (its instance reported the leave / the link closed): the Python's `engine.left`. The state stays for the
    /// late callbacks (they see the link gone); the owner moves to the console's next live link.
    pub fn link_gone(&mut self, env: &dyn BeaconEnv, link: u64) {
        for (p, lst) in self.all_links.iter_mut() {
            if lst.contains(&link) {
                lst.retain(|l| *l != link && env.view(*l).is_some_and(|v| v.alive));
                let owner = lst
                    .iter()
                    .copied()
                    .max_by_key(|l| self.born.get(l).copied().unwrap_or(0));
                match owner {
                    Some(o) => {
                        self.owners.insert(p.clone(), o);
                    }
                    None => {
                        if self.owners.get(p) == Some(&link) {
                            self.owners.remove(p);
                        }
                    }
                }
            }
        }
        self.links.remove(&link);
    }

    /// STAB1-L: the instance `serial` ended: its re-arm and objective marks go with it (the Python's lived on the instance object).
    pub fn instance_gone(&mut self, serial: u64) {
        if serial == 0 {
            return;
        }
        self.triggered.retain(|k, _| k.1 != serial);
        self.objective_done.retain(|k, _| k.1 != serial);
    }

    /// STAB1-L: the instances holding a re-arm or objective mark (diagnostics, tests)
    pub fn marked_instances(&self) -> BTreeSet<Holder> {
        self.triggered
            .keys()
            .chain(self.objective_done.keys())
            .copied()
            .collect()
    }

    /// The owning link and its host id of a console (`STATE["links"][player]`), for `prompt_done` routing.
    pub fn owner_of(&self, player: &str) -> Option<u64> {
        self.owners.get(&player.trim().to_uppercase()).copied()
    }

    fn caps(&self, v: &LinkView) -> BTreeSet<String> {
        match &self.cfg.test_caps {
            Some(c) => c.iter().cloned().collect(),
            None => v.caps.iter().cloned().collect(),
        }
    }

    // ---- what the engine is ----
    fn is_leader(&self, v: &LinkView) -> bool {
        if !v.fleet {
            return v.solo;
        }
        v.leader
    }

    /// `_stranded` (ENTER-1)
    fn stranded(&self, v: &LinkView) -> bool {
        if !self.cfg.stranded_exit {
            return false;
        }
        match v.leader_present {
            None => false,
            Some(p) => !p,
        }
    }

    fn launch_taken(&self, env: &dyn BeaconEnv, v: &LinkView) -> bool {
        v.launch_taken
            .or_else(|| env.launch_taken(v.link))
            .unwrap_or(!v.alive)
    }

    fn entry_row(&self, env: &dyn BeaconEnv, area: &str) -> Option<i64> {
        env.entry_row(area).or_else(|| entry_row_fallback(area))
    }

    /// `active_entry`
    pub fn active_entry(&self, area: &str) -> bool {
        let e = self.spots.entry.get(area).and_then(|s| s.pos);
        let x = self.spots.exit.get(area).and_then(|s| s.pos);
        if !self.cfg.require_exit {
            return e.is_some();
        }
        e.is_some() && x.is_some()
    }

    /// `gateway_covered`
    pub fn gateway_covered(&self, gw: i64) -> bool {
        let areas: Vec<&String> = self
            .spots
            .entry
            .iter()
            .filter(|(_, e)| e.bubble == Some(gw))
            .map(|(a, _)| a)
            .collect();
        !areas.is_empty() && areas.iter().all(|a| self.active_entry(a))
    }

    /// `retired`: the walk-in gateways are retired for this console (the prompt cap)
    pub fn retired(&self, v: &LinkView, gw: Option<i64>) -> bool {
        if !self.caps(v).contains("prompt") {
            return false;
        }
        match gw {
            None => true,
            Some(g) => self.gateway_covered(g),
        }
    }

    /// Y6: instance_x360's `walk_in_retired` for this console as one fact: (`retired(v, None)`, every gateway bubble g with
    /// `retired(v, g)`). The gateways are the entry spots' bubbles (`gateway_covered` is false for any other bubble).
    pub fn walk_in(&self, v: &LinkView) -> (bool, BTreeSet<i64>) {
        if !self.retired(v, None) {
            return (false, BTreeSet::new());
        }
        let gws = self
            .spots
            .entry
            .values()
            .filter_map(|e| e.bubble)
            .filter(|g| self.gateway_covered(*g))
            .collect();
        (true, gws)
    }

    /// Y6 PT7: the plan's scenarios (`by_scenario` keys) whose area this console leaves only by its exit beacon (`exit_only`).
    pub fn exit_only_scenarios(&self, v: &LinkView) -> BTreeSet<String> {
        self.plan
            .by_scenario
            .iter()
            .filter(|(_, (area, _))| self.exit_only(v, area))
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// `exit_only` (PT7)
    pub fn exit_only(&self, v: &LinkView, area: &str) -> bool {
        self.retired(v, None) && self.spots.exit.get(area).is_some_and(|x| x.pos.is_some())
    }

    fn min_level(&self, area: &str) -> Option<i64> {
        self.plan.min_level.get(area).copied()
    }

    fn raid_on(&self) -> bool {
        self.cfg.raid && self.launches.is_some()
    }

    // ---- scope ----
    /// `_beacon_area`
    fn beacon_area(&self, base: &str) -> Option<(String, i64)> {
        self.spots
            .exit
            .iter()
            .find_map(|(a, x)| match (&x.scenario, x.bubble) {
                (Some(s), Some(b)) if s == base => Some((a.clone(), b)),
                _ => None,
            })
    }

    /// `scope_of`
    pub fn scope_of(&self, v: &LinkView) -> Option<Scope> {
        if v.transferring {
            return None;
        }
        let base = base_name(&v.scenario, &self.plan.own_sections);
        let patrol = if self.plan.patrol.is_empty() {
            PATROL
        } else {
            self.plan.patrol.as_str()
        };
        if base == patrol {
            return Some(Scope::Patrol);
        }
        let area = self
            .plan
            .by_scenario
            .get(&base)
            .cloned()
            .or_else(|| self.beacon_area(&base));
        let Some((id, land)) = area else {
            return self.world_scope(v, &base);
        };
        if self.exit_only(v, &id) {
            return v.here.map(|_| Scope::Area(id));
        }
        let mut inside: BTreeSet<i64> = self
            .plan
            .inside
            .get(&id)
            .filter(|l| !l.is_empty())
            .map_or_else(|| [land].into(), |l| l.iter().copied().collect());
        if let Some(x) = self.spots.exit.get(&id) {
            inside.extend(x.bubbles.iter().copied());
        }
        match v.here {
            Some(h) if inside.contains(&h) => Some(Scope::Area(id)),
            _ => None,
        }
    }

    fn world_scope(&self, v: &LinkView, base: &str) -> Option<Scope> {
        if self.spots.warp.is_empty()
            || !self
                .spots
                .warp
                .values()
                .any(|s| s.scenario.as_deref() == Some(base))
        {
            return None;
        }
        v.here.map(|h| Scope::World(base.to_string(), h))
    }

    fn world_spots(&self, scenario: &str, bubble: i64) -> Vec<(String, Spot)> {
        self.spots
            .warp
            .iter()
            .filter(|(_, s)| s.scenario.as_deref() == Some(scenario) && s.bubble == Some(bubble))
            .map(|(k, s)| (k.clone(), s.clone()))
            .collect()
    }

    fn consoles_all(&self) -> bool {
        self.cfg.world_consoles.iter().any(|c| c == "*")
    }

    /// `_setting_sees`
    fn setting_sees(&self, s: &Spot) -> bool {
        if s.requires_setting
            .as_deref()
            .is_some_and(|k| !self.cfg.setting(k))
        {
            return false;
        }
        if s.unless_setting
            .as_deref()
            .is_some_and(|k| self.cfg.setting(k))
        {
            return false;
        }
        true
    }

    /// `_gate_sees`
    fn gate_sees(&self, env: &dyn BeaconEnv, s: &Spot, link: u64) -> bool {
        if s.requires.as_deref() == Some("raid") && !self.raid_on() {
            return false;
        }
        if !self.setting_sees(s) {
            return false;
        }
        if !s.gate {
            return true;
        }
        self.consoles_all()
            || env
                .xuid(link)
                .is_some_and(|x| self.cfg.world_consoles.contains(&x))
    }

    /// `gate_lacking`
    fn gate_lacking(&self, env: &dyn BeaconEnv, s: &Spot, v: &LinkView) -> Vec<String> {
        if !s.gate || self.consoles_all() {
            return Vec::new();
        }
        let mut links = vec![v.link];
        links.extend(
            v.members
                .iter()
                .copied()
                .filter(|m| *m != v.link && env.view(*m).is_some_and(|x| x.alive)),
        );
        links
            .into_iter()
            .filter_map(|l| {
                let x = env.xuid(l);
                (!x.as_ref()
                    .is_some_and(|x| self.cfg.world_consoles.contains(x)))
                .then(|| x.unwrap_or_else(|| "unknown".into()))
            })
            .collect()
    }

    // ---- WALL-B objectives ----
    fn objective_active(&self, v: &LinkView, oid: &str, s: &Spot) -> bool {
        if s.once
            && self
                .objective_done
                .get(&objective_holder(v))
                .is_some_and(|d| d.contains_key(oid))
        {
            return false;
        }
        if s.after.as_ref().is_some_and(|a| !v.fired.contains(a)) {
            return false;
        }
        !s.until.iter().any(|u| v.fired.contains(u))
    }

    fn objective_spots(&self, v: Option<&LinkView>, area: &str) -> Vec<(String, Spot)> {
        let here = v.and_then(|v| v.here);
        self.spots
            .objective
            .iter()
            .filter(|(k, s)| {
                s.area == area
                    && (s.bubble.is_none() || here.is_none() || here == s.bubble)
                    && v.is_none_or(|v| self.objective_active(v, k, s))
            })
            .map(|(k, s)| (k.clone(), s.clone()))
            .collect()
    }

    /// `marker_items`
    pub fn marker_items(&self, env: &dyn BeaconEnv, scope: Option<&Scope>, v: &LinkView) -> Vec<J> {
        let Some(scope) = scope else {
            return Vec::new();
        };
        let mut out = Vec::new();
        match scope {
            Scope::World(sc, b) => {
                for (k, s) in self.world_spots(sc, *b) {
                    if self.gate_sees(env, &s, v.link) && s.marker {
                        out.push(json!({"id": format!("warp:{k}"), "pos": s.pos.map(|p| p.to_vec()), "label": s.label, "sub": "", "kind": s.kind}));
                    }
                }
            }
            Scope::Patrol => {
                for (area, s) in &self.spots.entry {
                    let Some(pos) = s.pos else { continue };
                    if !self.active_entry(area) {
                        continue;
                    }
                    let sub = match self.min_level(area) {
                        Some(l) if l != 0 => format!("LEVEL {l}"),
                        _ => String::new(),
                    };
                    out.push(json!({"id": area, "pos": pos.to_vec(), "label": s.label, "sub": sub, "kind": "entry"}));
                }
            }
            Scope::Area(a) => {
                if let Some(s) = self.spots.exit.get(a) {
                    if let Some(pos) = s.pos {
                        out.push(json!({"id": format!("exit:{a}"), "pos": pos.to_vec(), "label": s.label, "sub": "", "kind": "exit"}));
                    }
                }
                for (k, o) in self.objective_spots(Some(v), a) {
                    out.push(json!({"id": format!("objective:{k}"), "pos": o.pos.map(|p| p.to_vec()), "label": o.label, "sub": "", "kind": "objective"}));
                }
            }
        }
        out
    }

    /// `candidates`
    fn candidates(&self, env: &dyn BeaconEnv, scope: Option<&Scope>, v: &LinkView) -> Vec<Key> {
        let Some(scope) = scope else {
            return Vec::new();
        };
        match scope {
            Scope::World(sc, b) => self
                .world_spots(sc, *b)
                .into_iter()
                .filter(|(_, s)| self.gate_sees(env, s, v.link) && s.trigger.is_none())
                .map(|(k, _)| ("warp".to_string(), k))
                .collect(),
            Scope::Patrol => self
                .spots
                .entry
                .iter()
                .filter(|(a, s)| s.pos.is_some() && self.active_entry(a))
                .map(|(a, _)| ("entry".to_string(), a.clone()))
                .collect(),
            Scope::Area(a) => {
                let mut out: Vec<Key> = Vec::new();
                if self.spots.exit.get(a).is_some_and(|s| s.pos.is_some()) {
                    out.push(("exit".into(), a.clone()));
                }
                out.extend(
                    self.objective_spots(Some(v), a)
                        .into_iter()
                        .map(|(k, _)| ("objective".to_string(), k)),
                );
                out
            }
        }
    }

    // ---- notices / sends ----
    fn notice(
        &mut self,
        env: &mut dyn BeaconEnv,
        link: u64,
        title: &str,
        sub: &str,
        ttl: Option<f64>,
    ) -> usize {
        if title.is_empty() && sub.is_empty() {
            return 0;
        }
        let n = env.notice(
            link,
            "beacon",
            title,
            sub,
            ttl.unwrap_or(self.cfg.confirm_s),
        );
        env.log("notice", json!({"title": title, "sub": if sub.is_empty() { J::Null } else { json!(sub) }, "reached": n}));
        n
    }

    fn clear_prompt(&mut self, env: &mut dyn BeaconEnv, link: u64) {
        let st = self.st(link);
        if st.prompt.is_some() {
            st.prompt = None;
            env.send(link, json!({"type": "prompt_clear"}));
        }
    }

    /// `_register`: one owning link per console (the newest live one).
    fn register(&mut self, env: &dyn BeaconEnv, v: &LinkView) -> Option<u64> {
        let player = v.player.clone()?;
        if !self.born.contains_key(&v.link) {
            self.born_n += 1;
            self.born.insert(v.link, self.born_n);
        }
        let lst = self.all_links.entry(player.clone()).or_default();
        if !lst.contains(&v.link) {
            lst.push(v.link);
        }
        lst.retain(|l| {
            if *l == v.link {
                v.alive
            } else {
                env.view(*l).is_some_and(|x| x.alive)
            }
        });
        let owner = lst
            .iter()
            .copied()
            .max_by_key(|l| self.born.get(l).copied().unwrap_or(0));
        if let Some(o) = owner {
            self.owners.insert(player, o);
        }
        owner
    }

    fn owns(&self, link: u64, player: Option<&str>) -> bool {
        player.is_some_and(|p| self.owners.get(p) == Some(&link))
    }

    // ---- the tick ----
    /// `tick` (+ `_beacon_tick`'s once-per-link `link` line): the markers, the poll's start, the registry, the world beacons' arrival
    /// and stranded watches. -> the scope
    pub fn tick(&mut self, env: &mut dyn BeaconEnv, link: u64) -> Option<Scope> {
        let v = env.view(link)?;
        if !self.st(link).link_logged {
            self.st(link).link_logged = true;
            env.log(
                "link",
                json!({"join": v.ready, "spawn_sent": v.ready, "instance": !v.solo, "left": !v.alive, "transfer": v.transferring,
                       "scenario": v.scenario, "account_id": v.account,
                       "caps": if v.account.is_some() { json!(self.caps(&v).into_iter().collect::<Vec<_>>()) } else { J::Null }}),
            );
        }
        self.flush_objective_events(env, &v);
        if !v.ready {
            return None;
        }
        let player = v.player.clone();
        let owner = self.register(env, &v);
        if !v.alive {
            return None;
        }
        let now = env.now();
        self.attach_arrival(env, &v, now);
        if self
            .links
            .get(&link)
            .is_some_and(|s| s.warp_pending.is_some())
        {
            self.warp_arrival_tick(env, &v, now);
        }
        let v = env.view(link)?;
        let scope = self.scope_of(&v);
        let changed = self.st(link).scope != scope;
        if changed {
            let st = self.st(link);
            st.scope = scope.clone();
            st.near = None;
            st.nobody_since = None;
            self.clear_prompt(env, link);
        }
        let caps = self.caps(&v);
        let owns = owner == Some(link);
        if owns {
            if let Some(sc @ Scope::World(..)) = &scope {
                let sc = sc.clone();
                self.stranded_tick(env, &v, &sc, now);
            }
        }
        if !owns {
            if self.st(link).prompt.is_some() {
                self.clear_prompt(env, link);
            }
            self.st(link).polling = false;
            return scope;
        }
        if !self.st(link).scope_logged {
            self.st(link).scope_logged = true;
            env.log(
                "scope",
                json!({"scope": scope.as_ref().map(Scope::to_json), "caps": caps.iter().collect::<Vec<_>>(), "player": player, "here": v.here}),
            );
        }
        if caps.contains("markers") {
            let marker_s = self.cfg.marker_s;
            let st = self.st(link);
            let due = st.marker_t.is_none_or(|t| now - t >= marker_s);
            if scope != st.scope_sent || (scope.is_some() && due) {
                let sent_before = st.scope_sent.is_some();
                let items = self.marker_items(env, scope.as_ref(), &v);
                if scope.is_some() || sent_before {
                    let ttl = if items.is_empty() {
                        0.0
                    } else {
                        self.cfg.marker_ttl_s
                    };
                    env.send(
                        link,
                        json!({"type": "markers", "items": items, "ttl_s": ttl}),
                    );
                }
                let st = self.st(link);
                st.scope_sent = scope.clone();
                st.marker_t = Some(now);
            }
        }
        let polling = self.st(link).polling;
        if caps.contains("prompt")
            && scope.is_some()
            && !polling
            && player.is_none()
            && !self.st(link).noplayer_logged
        {
            self.st(link).noplayer_logged = true;
            env.log("poll", json!({"why": "no player id for the link (no hello yet, or the account is unknown)"}));
        }
        if caps.contains("prompt") && scope.is_some() && !polling && player.is_some() {
            let st = self.st(link);
            st.polling = true;
            let gen = st.gen + 1;
            env.log("poll", json!({"why": "started", "player": player, "scope": scope.as_ref().map(Scope::to_json), "gen": gen}));
            self.st(link).gen = gen;
            self.poll(env, link, gen);
        }
        scope
    }

    /// `_poll`
    fn poll(&mut self, env: &mut dyn BeaconEnv, link: u64, gen: u64) {
        if self.links.get(&link).map(|s| s.gen) != Some(gen) {
            return;
        }
        let v = env.view(link);
        let ok = v.as_ref().is_some_and(|v| {
            v.alive
                && self.links.get(&link).is_some_and(|s| s.scope.is_some())
                && self.caps(v).contains("prompt")
                && self.owns(link, v.player.as_deref())
        });
        let Some(v) = v.filter(|_| ok) else {
            self.st(link).polling = false;
            self.clear_prompt(env, link);
            return;
        };
        let t0 = env.now();
        let player = v.player.clone().unwrap_or_default();
        let sent = !player.is_empty()
            && env.where_req(
                link,
                &player,
                Req::Poll { gen, t0 },
                self.cfg.where_timeout_s,
            );
        if !sent {
            env.later(self.cfg.poll_s, Job::Poll { link, gen });
        }
    }

    /// A due job.
    pub fn run(&mut self, env: &mut dyn BeaconEnv, job: Job) {
        match job {
            Job::Poll { link, gen } => self.poll(env, link, gen),
            Job::Chain {
                link,
                character,
                row,
                chain_s,
                serial,
            } => {
                if !env.view(link).is_some_and(|v| v.alive) {
                    env.log(
                        "launch",
                        json!({"ok": false, "why": "the link left its activity before its chain went out", "serial": serial, "character_id": character}),
                    );
                }
                self.reset_chained_launch(env, link, &serial);
                env.chain(character, row, chain_s, &serial, "crota_raid_launch");
            }
        }
    }

    fn reset_chained_launch(&mut self, env: &mut dyn BeaconEnv, link: u64, serial: &str) {
        if let Some(was) = env.reset_chained(link) {
            let cid = env.view(link).and_then(|v| v.character);
            env.log(
                "launch",
                json!({"rechain": true, "record_was_chained": was, "character_id": cid, "serial": serial,
                       "hint": "RAID-CH1: a stale chain mark on the target's record, cleared before its chain"}),
            );
        }
    }

    /// A request's answer (the hub's callback; `msg` None = timeout).
    pub fn on_reply(&mut self, env: &mut dyn BeaconEnv, link: u64, req: Req, msg: Option<Read>) {
        match req {
            Req::Poll { gen, t0 } => self.on_read(env, link, t0, msg, gen),
            Req::Fresh { prompt } => self.on_fresh(env, link, prompt, msg),
            Req::Body => {
                let Some(st) = self.links.get_mut(&link) else {
                    return;
                };
                let Some(p) = st.warp_pending.as_mut() else {
                    return;
                };
                let m = msg.unwrap_or_default();
                let mut ok = m.ok;
                let mut pos = m.pos;
                if ok && pos.is_some_and(|p| p.iter().all(|x| x.abs() < 1e-6)) {
                    ok = false;
                    pos = None;
                }
                let mut why = if ok {
                    None
                } else {
                    Some(m.why.clone().unwrap_or_else(|| "no answer".into()))
                };
                if !ok && m.ok && pos.is_none() {
                    why = Some("zero position (no body yet)".into());
                }
                if why
                    .as_deref()
                    .is_some_and(|w| NO_BODY_WORDS.iter().any(|x| w.contains(x)))
                {
                    p.no_body += 1;
                }
                p.read = Some((ok, pos, why));
                p.asking = false;
            }
        }
    }

    /// `_on_read`
    fn on_read(
        &mut self,
        env: &mut dyn BeaconEnv,
        link: u64,
        t0: f64,
        msg: Option<Read>,
        gen: u64,
    ) {
        if self.links.get(&link).map(|s| s.gen) != Some(gen) {
            return;
        }
        if matches!(
            self.links.get(&link).and_then(|s| s.scope.as_ref()),
            Some(Scope::World(..))
        ) {
            // the answer's time (the read is the console's between t0 and now; a timeout shows where_timeout_s after t0)
            let ta = env.now();
            let rec = match msg.as_ref().filter(|m| m.ok) {
                Some(m) => (ta, Some(m.pos.unwrap_or_default()), None),
                None => (
                    ta,
                    None,
                    Some(
                        msg.as_ref()
                            .and_then(|m| m.why.clone())
                            .unwrap_or_else(|| "no answer (timeout)".into()),
                    ),
                ),
            };
            let tr = &mut self.st(link).read_trace;
            tr.push(rec);
            if tr.len() > READ_TRACE_KEEP {
                tr.drain(..tr.len() - READ_TRACE_KEEP);
            }
        }
        match msg.as_ref().filter(|m| m.ok) {
            Some(m) => {
                let pos = m.pos.unwrap_or_default();
                self.st(link).last_read = Some((t0, pos));
                self.body_seen(link, t0, Some(pos), "");
                self.judge(env, link, pos);
            }
            None => {
                let why = msg.and_then(|m| m.why).unwrap_or_default();
                self.body_seen(link, t0, None, &why);
            }
        }
        let d = self.poll_delay(env, link, self.cfg.poll_s);
        env.later(d, Job::Poll { link, gen });
    }

    fn trigger_spots(&self, sc: &str, b: i64) -> Vec<(String, Spot)> {
        self.spots
            .warp
            .iter()
            .filter(|(_, s)| s.trigger.is_some() && s.scenario.as_deref() == Some(sc))
            .filter(|(_, s)| {
                s.bubble == Some(b) || s.opts.as_ref().is_some_and(|o| o.bubbles.contains(&b))
            })
            .filter(|(_, s)| !(s.requires.as_deref() == Some("raid") && !self.raid_on()))
            .filter(|(_, s)| self.setting_sees(s))
            .map(|(k, s)| (k.clone(), s.clone()))
            .collect()
    }

    /// `_poll_delay` (HELL-1)
    fn poll_delay(&mut self, env: &dyn BeaconEnv, link: u64, base: f64) -> f64 {
        let st = self.st(link);
        let (Some(lr), Some(Scope::World(sc, b))) = (st.last_read, st.scope.clone()) else {
            return base;
        };
        let mut best = base;
        for (_, sp) in self.trigger_spots(&sc, b) {
            if spots::trigger_near(&sp, &lr.1) {
                if let Some(np) = sp.opts.as_ref().and_then(|o| o.near_poll_s) {
                    best = best.min(np);
                }
            }
        }
        let now = env.now();
        let st = self.st(link);
        if best < base && st.near_since.is_none() {
            st.near_since = Some(now);
        } else if best >= base {
            st.near_since = None;
        }
        best
    }

    fn walk_off_set(&mut self, player: &str) -> &mut BTreeSet<Key> {
        self.walk_off.entry(player.to_string()).or_default()
    }

    /// `_walk_off_update`
    fn walk_off_update(&mut self, now: f64, player: &str, pos: &[f64; 3], r: f64) {
        if self.walk_off_hold.get(player).is_some_and(|u| now < *u) {
            return;
        }
        let keys: Vec<Key> = self
            .walk_off
            .get(player)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        for key in keys {
            let spot = self.spots.get(&key.0, &key.1).and_then(|s| s.pos);
            if spot.is_none_or(|p| dist3(pos, &p) > r) {
                self.walk_off_set(player).remove(&key);
            } else if let Some(u) = self
                .quiet_until
                .get(&(player.to_string(), key.clone()))
                .copied()
            {
                if now >= u {
                    self.walk_off_set(player).remove(&key);
                    self.quiet_until.remove(&(player.to_string(), key));
                }
            }
        }
    }

    /// `on_place` (PT7-B: instance_x360's placement onto a beacon starts / ended)
    pub fn on_place(
        &mut self,
        env: &dyn BeaconEnv,
        player: &str,
        why: &str,
        area: &str,
        phase: &str,
    ) {
        let kind = match why {
            "arrival" => "exit",
            "return" => "entry",
            _ => return,
        };
        self.walk_off_set(player).insert((kind.into(), area.into()));
        if phase == "start" {
            self.walk_off_hold
                .insert(player.into(), env.mono() + PLACE_HOLD_S);
        } else {
            self.walk_off_hold.remove(player);
        }
    }

    /// `_judge`
    fn judge(&mut self, env: &mut dyn BeaconEnv, link: u64, pos: [f64; 3]) {
        let Some(v) = env.view(link) else { return };
        let player = v.player.clone();
        if !self.owns(link, player.as_deref()) {
            self.clear_prompt(env, link);
            return;
        }
        let r = self.cfg.radius_m;
        if let Some(p) = &player {
            // STAB1-L: walk_off_hold / quiet_until are on the process clock (a hold outlives its instance)
            self.walk_off_update(env.mono(), p, &pos, r);
        }
        let scope = self.st(link).scope.clone();
        if matches!(scope, Some(Scope::World(..))) && self.trigger_check(env, &v, pos) {
            self.clear_prompt(env, link);
            return;
        }
        let mut best: Option<f64> = None;
        let mut near: Option<Key> = None;
        for key in self.candidates(env, scope.as_ref(), &v) {
            let Some(spot) = self.spots.get(&key.0, &key.1) else {
                continue;
            };
            let Some(sp) = spot.pos else { continue };
            let dd = dist3(&pos, &sp);
            if dd <= spot.radius_m.filter(|x| *x != 0.0).unwrap_or(r) && best.is_none_or(|b| dd < b)
            {
                best = Some(dd);
                near = Some(key);
            }
        }
        let st = self.st(link);
        st.suppressed.retain(|k| Some(k) == near.as_ref());
        let Some(near) = near else {
            st.near = None;
            self.clear_prompt(env, link);
            return;
        };
        if st.near.as_ref() != Some(&near) {
            st.near = Some(near.clone());
            self.approach_seq += 1;
            let a = self.approach_seq;
            self.st(link).approach = a;
        }
        let walked = player
            .as_ref()
            .is_some_and(|p| self.walk_off.get(p).is_some_and(|s| s.contains(&near)));
        if self.st(link).suppressed.contains(&near) || walked {
            self.clear_prompt(env, link);
            return;
        }
        let (text, sub, enabled) = self.prompt_for(env, &v, &near);
        let pid = format!("{}:{}:{}", near.0, near.1, self.st(link).approach);
        env.send(
            link,
            json!({"type": "prompt", "id": pid, "text": text, "sub": sub, "enabled": enabled, "hold_ms": self.cfg.hold_ms,
                   "ttl_s": self.cfg.prompt_ttl_s}),
        );
        let best = best.unwrap_or(0.0);
        if self.st(link).prompt.as_ref().map(|p| p.id.as_str()) != Some(pid.as_str()) {
            env.log(
                "prompt",
                json!({"id": pid, "kind": near.0, "area": near.1, "enabled": enabled, "sub": sub, "dist_m": r2(best), "character_id": v.character}),
            );
        }
        self.st(link).prompt = Some(Prompt {
            id: pid,
            kind: near.0,
            area: near.1,
            enabled,
            dist: best,
        });
    }

    /// `_prompt_for` -> (text, sub, enabled)
    fn prompt_for(&self, env: &dyn BeaconEnv, v: &LinkView, key: &Key) -> (String, String, bool) {
        let Some(spot) = self.spots.get(&key.0, &key.1) else {
            return (String::new(), String::new(), false);
        };
        let text = spot.prompt.clone();
        if !v.fleet && !v.solo {
            return (text, "INSTANCES ARE NOT READY".into(), false);
        }
        let hold = (text.clone(), "HOLD [X]".to_string(), true);
        match key.0.as_str() {
            "objective" => hold,
            "warp" => {
                if !self.gate_lacking(env, spot, v).is_empty() {
                    return (text, GATE_SUB.into(), false);
                }
                if !self.is_leader(v) {
                    let sub = if spot.kind == "exit" {
                        "ONLY THE FIRETEAM LEADER CAN LEAVE"
                    } else {
                        "ONLY THE FIRETEAM LEADER"
                    };
                    return (text, sub.into(), false);
                }
                hold
            }
            "entry" => {
                if let (Some(need), Some(lvl)) = (self.min_level(&key.1), v.level) {
                    if lvl < need {
                        return (text, format!("REQUIRES LEVEL {need}"), false);
                    }
                }
                if !self.is_leader(v) {
                    return (text, "ONLY THE FIRETEAM LEADER".into(), false);
                }
                hold
            }
            _ => {
                if !self.is_leader(v) && !self.stranded(v) {
                    return (text, "ONLY THE FIRETEAM LEADER CAN LEAVE".into(), false);
                }
                hold
            }
        }
    }

    // ---- prompt_done ----
    /// `_on_prompt_done` (the hub's `prompt_done` event for `player`).
    pub fn prompt_done(&mut self, env: &mut dyn BeaconEnv, player: &str, id: &str) {
        let key = player.trim().to_uppercase();
        let link = self
            .owners
            .get(&key)
            .copied()
            .filter(|l| env.view(*l).is_some_and(|v| v.alive));
        let Some(link) = link else {
            env.log(
                "prompt_done",
                json!({"why": "no_link", "id": id, "player": key}),
            );
            return;
        };
        let st = self.st(link);
        let cur = st.prompt.clone();
        if st.done_ids.iter().any(|d| d == id) {
            env.log(
                "prompt_done",
                json!({"why": "duplicate", "id": id, "player": key}),
            );
            return;
        }
        let Some(cur) = cur.filter(|c| c.id == id) else {
            env.log("prompt_done", json!({"why": "stale", "id": id, "current": st.prompt.as_ref().map(|p| p.id.clone()), "player": key}));
            return;
        };
        if !cur.enabled {
            env.log(
                "prompt_done",
                json!({"why": "disabled", "id": id, "player": key}),
            );
            return;
        }
        self.clear_prompt(env, link);
        let sent = env.where_req(
            link,
            &key,
            Req::Fresh {
                prompt: cur.clone(),
            },
            self.cfg.where_timeout_s,
        );
        if !sent {
            env.log(
                "prompt_done",
                json!({"why": "no_connection", "id": id, "player": key}),
            );
            return;
        }
        env.log("prompt_done", json!({"why": "accepted: fresh where asked", "id": id, "kind": cur.kind, "area": cur.area, "player": key}));
    }

    /// `_on_fresh`
    fn on_fresh(&mut self, env: &mut dyn BeaconEnv, link: u64, cur: Prompt, msg: Option<Read>) {
        let Some(v) = env.view(link).filter(|v| v.alive) else {
            env.log("prompt_done", json!({"why": "link_gone", "id": cur.id}));
            return;
        };
        let Some(m) = msg.as_ref().filter(|m| m.ok) else {
            self.notice(env, link, "NO POSITION", "TRY THE BEACON AGAIN", Some(3.0));
            let ans = msg
                .and_then(|m| m.why)
                .unwrap_or_else(|| "no answer".into());
            env.log(
                "prompt_done",
                json!({"why": "no_position", "id": cur.id, "answer": ans}),
            );
            return;
        };
        let pos = m.pos.unwrap_or_default();
        let Some(spot) = self.spots.get(&cur.kind, &cur.area).cloned() else {
            return;
        };
        let dd = spot.pos.map_or(f64::INFINITY, |p| dist3(&pos, &p));
        if dd
            > spot
                .radius_m
                .filter(|x| *x != 0.0)
                .unwrap_or(self.cfg.radius_m)
        {
            self.notice(env, link, "STAND AT THE BEACON", "", Some(3.0));
            env.log(
                "prompt_done",
                json!({"why": "out_of_range", "id": cur.id, "dist_m": r2(dd)}),
            );
            return;
        }
        let ok = match cur.kind.as_str() {
            "warp" => self.warp(env, &v, &cur.area, pos, &spot),
            "objective" => self.objective_use(env, &v, &cur.area, pos, &spot),
            "entry" => self.enter(env, &v, &cur.area, pos, &spot),
            _ => self.leave(env, &v, &cur.area),
        };
        if ok {
            let keep = self.cfg.done_keep;
            let st = self.st(link);
            st.done_ids.push(cur.id.clone());
            let n = st.done_ids.len();
            if n > keep {
                st.done_ids.drain(..n - keep);
            }
            let k = match cur.kind.as_str() {
                "warp" => "warp",
                "objective" => "objective",
                _ => "entry",
            };
            st.suppressed.insert((k.into(), cur.area.clone()));
        }
    }

    /// `_enter`
    fn enter(
        &mut self,
        env: &mut dyn BeaconEnv,
        v: &LinkView,
        area: &str,
        pos: [f64; 3],
        spot: &Spot,
    ) -> bool {
        let confirm = self.cfg.confirm_s;
        if !v.fleet && !v.solo {
            self.notice(env, v.link, "INSTANCES ARE NOT READY", "", Some(confirm));
            return false;
        }
        if let (Some(need), Some(lvl)) = (self.min_level(area), v.level) {
            if lvl < need {
                self.notice(
                    env,
                    v.link,
                    &format!("REQUIRES LEVEL {need}"),
                    "",
                    Some(confirm),
                );
                env.log(
                    "entry",
                    json!({"why": "level", "area": area, "level": lvl, "need": need}),
                );
                return false;
            }
        }
        let now = env.now();
        if let Some(t) = self.st(v.link).entering.get(area).copied() {
            if now - t < self.cfg.lock_s {
                let c = self.cfg.enter_confirm_s;
                if c > 0.0 && now - t >= c && !self.launch_taken(env, v) {
                    env.log(
                        "entry",
                        json!({"why": "launch_lost", "area": area, "after_s": r1(now - t), "character_id": v.character,
                               "hint": format!("ENTER-1: no sign of the launch {} s after the hold: the entering state is cleared and this hold enters again", spots::pyf(c).trim_end_matches(".0"))}),
                    );
                    self.st(v.link).entering.remove(area);
                } else {
                    env.log(
                        "entry",
                        json!({"why": "already_entering", "area": area, "after_s": r1(now - t)}),
                    );
                    return false;
                }
            }
        }
        let gw = spot.bubble;
        if let (Some(p), Some(g)) = (&v.player, gw) {
            env.record_gateway(p, g, pos);
        }
        let cid = v.character;
        let at = rp(&pos);
        let (ok, present) = if v.solo {
            let row = self.entry_row(env, area);
            let (Some(row), Some(c)) = (row, cid) else {
                self.notice(env, v.link, "NO INSTANCE HERE", "", Some(confirm));
                env.log("entry", json!({"why": "no_row_or_character", "area": area, "row": row, "character_id": cid}));
                return false;
            };
            if let Some(was) = env.reset_chained(v.link) {
                env.log(
                    "entry",
                    json!({"rechain": true, "record_was_chained": was, "character_id": c}),
                );
            }
            self.seq += 1;
            let serial = format!("beacon:enter:{row}:{}", self.seq);
            env.chain(c, row, self.cfg.chain_s, &serial, "beacon_solo_enter");
            env.log(
                "entry",
                json!({"ok": true, "mode": "solo", "row": row, "serial": serial, "area": area, "gateway": gw, "at": at, "character_id": c}),
            );
            (true, vec![(c, v.account)])
        } else {
            let res = env.fleet_enter(v.link, area);
            env.log(
                "entry",
                json!({"ok": res.ok, "mode": "fireteam", "why": res.why, "area": area, "gateway": gw, "at": at,
                       "present": res.present.len(), "skipped": res.skipped, "character_id": cid}),
            );
            (
                res.ok,
                res.present
                    .iter()
                    .filter_map(|(c, a)| c.map(|c| (c, *a)))
                    .collect(),
            )
        };
        if ok {
            env.enter_hooks(area, &present);
            let st = self.st(v.link);
            st.entering.insert(area.into(), now);
            st.leaving.remove(area);
            if let Some(p) = &v.player {
                self.walk_off_set(p).insert(("exit".into(), area.into()));
            }
            self.notice(
                env,
                v.link,
                &format!("ENTERING {}", spot.label),
                "",
                Some(confirm),
            );
        }
        ok
    }

    fn entry_name(&self, area: &str) -> String {
        self.spots
            .entry
            .get(area)
            .map_or_else(|| area.to_uppercase(), |s| s.label.clone())
    }

    /// `_leave_solo`
    fn leave_solo(&mut self, env: &mut dyn BeaconEnv, v: &LinkView, area: &str) -> bool {
        let now = env.now();
        if let Err(e) = env.return_solo(v.link, area) {
            env.log(
                "error",
                json!({"where": "leave_solo", "area": area, "error": e}),
            );
            return false;
        }
        let st = self.st(v.link);
        st.leaving.insert(area.into(), now);
        st.entering.remove(area);
        if let Some(p) = &v.player {
            self.walk_off_set(p).insert(("entry".into(), area.into()));
        }
        let name = self.entry_name(area);
        self.notice(
            env,
            v.link,
            &format!("LEAVING {name}"),
            "",
            Some(self.cfg.confirm_s),
        );
        env.log(
            "leave",
            json!({"ok": true, "mode": "solo", "area": area, "character_id": v.character}),
        );
        true
    }

    /// `_leave`
    fn leave(&mut self, env: &mut dyn BeaconEnv, v: &LinkView, area: &str) -> bool {
        let confirm = self.cfg.confirm_s;
        if !v.fleet && !v.solo {
            self.notice(env, v.link, "INSTANCES ARE NOT READY", "", Some(confirm));
            return false;
        }
        let mut stranded = false;
        if !self.is_leader(v) {
            if !self.stranded(v) {
                self.notice(
                    env,
                    v.link,
                    "ONLY THE FIRETEAM LEADER CAN LEAVE",
                    "",
                    Some(confirm),
                );
                env.log("leave", json!({"why": "not_leader", "area": area}));
                return false;
            }
            stranded = true;
        }
        let now = env.now();
        let lock_s = self.cfg.lock_s;
        if self
            .st(v.link)
            .leaving
            .get(area)
            .is_some_and(|t| now - t < lock_s)
        {
            env.log("leave", json!({"why": "already_leaving", "area": area}));
            return false;
        }
        if v.solo {
            return self.leave_solo(env, v, area);
        }
        let res = env.fleet_leave(v.link, !stranded);
        if stranded {
            env.log(
                "leave",
                json!({"stranded": true, "area": area, "ok": res.ok, "character_id": v.character,
                       "hint": "ENTER-1: the fireteam leader is not in this instance: the member leaves alone"}),
            );
        }
        if res.ok {
            let st = self.st(v.link);
            st.leaving.insert(area.into(), now);
            st.entering.remove(area);
            if let Some(p) = &v.player {
                self.walk_off_set(p).insert(("entry".into(), area.into()));
            }
            let name = self.entry_name(area);
            self.notice(env, v.link, &format!("LEAVING {name}"), "", Some(confirm));
        }
        env.log(
            "leave",
            json!({"ok": res.ok, "mode": "fireteam", "why": res.why, "area": area, "returned": res.returned, "character_id": v.character}),
        );
        res.ok
    }

    /// `auto_leave` (PT8-B): the area is complete and the countdown ran out: the console leaves as at its exit beacon.
    pub fn auto_leave(&mut self, env: &mut dyn BeaconEnv, link: u64, area: &str) -> bool {
        let Some(v) = env.view(link).filter(|v| v.alive) else {
            env.log(
                "auto_leave",
                json!({"ok": false, "why": "link_gone", "area": area}),
            );
            return false;
        };
        if self.spots.exit.get(area).and_then(|s| s.pos).is_none() {
            env.log(
                "auto_leave",
                json!({"ok": false, "why": "no_exit_spot", "area": area}),
            );
            return false;
        }
        if !v.solo && !self.is_leader(&v) && !self.stranded(&v) {
            env.log("auto_leave", json!({"ok": false, "why": "not_leader: the leader's return takes this member", "area": area}));
            return false;
        }
        let ok = self.leave(env, &v, area);
        env.log(
            "auto_leave",
            json!({"ok": ok, "area": area, "character_id": v.character}),
        );
        ok
    }

    // ---- world beacons ----
    /// `warp_targets`
    fn warp_targets(&mut self, env: &mut dyn BeaconEnv, v: &LinkView) -> Vec<LinkView> {
        if v.solo {
            return vec![v.clone()];
        }
        let live: Vec<LinkView> = v
            .members
            .iter()
            .filter_map(|m| env.view(*m))
            .filter(|m| m.alive)
            .collect();
        let accounts: BTreeSet<i64> = env
            .fireteam_accounts(v.link)
            .unwrap_or_default()
            .into_iter()
            .collect();
        let mut out = vec![v.clone()];
        let mut added = Vec::new();
        for m in live {
            if m.link == v.link {
                continue;
            }
            if m.account.is_some_and(|a| accounts.contains(&a)) {
                out.push(m);
            } else if let (Some(me), true) = (v.account, v.fleet) {
                if env
                    .fireteam_accounts(m.link)
                    .is_some_and(|a| a.contains(&me))
                {
                    added.push(m.account);
                    out.push(m);
                }
            }
        }
        if !added.is_empty() {
            env.log(
                "warp_targets",
                json!({"added": added, "character_id": v.character, "hint": "RAID-WF: members whose own fireteam names this console"}),
            );
        }
        out
    }

    /// `_warp`
    fn warp(
        &mut self,
        env: &mut dyn BeaconEnv,
        v: &LinkView,
        bid: &str,
        pos: [f64; 3],
        spot: &Spot,
    ) -> bool {
        let confirm = self.cfg.confirm_s;
        if !v.fleet && !v.solo {
            self.notice(env, v.link, "INSTANCES ARE NOT READY", "", Some(confirm));
            return false;
        }
        if !self.is_leader(v) {
            let t = if spot.kind == "exit" {
                "ONLY THE FIRETEAM LEADER CAN LEAVE"
            } else {
                "ONLY THE FIRETEAM LEADER"
            };
            self.notice(env, v.link, t, "", Some(confirm));
            env.log(
                "warp",
                json!({"ok": false, "why": "not_leader", "beacon": bid}),
            );
            return false;
        }
        let lacking = self.gate_lacking(env, spot, v);
        if !lacking.is_empty() {
            self.notice(env, v.link, GATE_SUB, "", Some(confirm));
            env.log("warp", json!({"ok": false, "why": "gate: console(s) not on world_consoles", "beacon": bid, "lacking": lacking}));
            return false;
        }
        let now = env.now();
        let wl = self.cfg.warp_lock_s;
        if self
            .st(v.link)
            .entering
            .get(&format!("warp:{bid}"))
            .is_some_and(|t| now - t < wl)
        {
            env.log(
                "warp",
                json!({"ok": false, "why": "already_warping", "beacon": bid}),
            );
            return false;
        }
        if spot.to.launch.is_some() {
            return self.launch(env, v, bid, pos, spot);
        }
        let targets = self.warp_targets(env, v);
        self.order_targets(env, v, bid, pos, spot, &targets, None)
    }

    /// `_order_targets`
    #[allow(clippy::too_many_arguments)]
    fn order_targets(
        &mut self,
        env: &mut dyn BeaconEnv,
        v: &LinkView,
        bid: &str,
        pos: [f64; 3],
        spot: &Spot,
        targets: &[LinkView],
        mode: Option<&str>,
    ) -> bool {
        let now = env.now();
        let to = &spot.to;
        let Some(tb) = to.bubble else { return false };
        let names: Vec<String> = targets
            .iter()
            .filter_map(|m| m.character.map(hex16))
            .collect();
        let members = if targets.len() == 1 {
            None
        } else {
            Some(names.clone())
        };
        let order = Order {
            bubble: tb,
            zone: to.zone,
            members: members.clone(),
            targets: targets.iter().map(|m| m.link).collect(),
            why: json!({"beacon": bid}),
        };
        let given = env.order_transfer(v.link, order);
        let ok = given.as_ref().is_some_and(|g| !g.is_empty());
        env.log(
            "warp",
            json!({"ok": ok, "mode": mode.unwrap_or(if v.solo { "solo" } else { "fireteam" }), "beacon": bid, "at": rp(&pos), "to_bubble": tb,
                   "zone": to.zone.map(|z| format!("{z:08X}")), "place": to.place.map(|p| rp(&p)), "targets": targets.len(),
                   "given": given.clone().unwrap_or_default(), "members": members.map_or_else(|| json!("self"), |m| json!(m.len())),
                   "why": if ok { J::Null } else { json!("no target took the order (the same order already queued or under way)") },
                   "character_id": v.character}),
        );
        if !ok {
            return false;
        }
        self.st(v.link).entering.insert(format!("warp:{bid}"), now);
        for m in targets {
            let wp = WarpPending::new(bid.to_string(), tb, now, to, spot.fallback_notice.clone());
            self.st(m.link).warp_pending = Some(wp);
            if let Some(p) = &m.player {
                self.walk_off_hold
                    .insert(p.clone(), env.mono() + self.cfg.warp_wait_s + PLACE_HOLD_S);
                for q in &to.quiet {
                    self.walk_off_set(p).insert(("warp".into(), q.clone()));
                }
            }
            if m.link != v.link {
                let n = spot.notice.clone();
                self.notice(env, m.link, &n, "", Some(self.cfg.confirm_s));
            }
        }
        let n = spot.notice.clone();
        self.notice(env, v.link, &n, "", Some(self.cfg.confirm_s));
        true
    }

    /// `_trigger_check` (RAID2-S / HELL-1)
    fn trigger_check(&mut self, env: &mut dyn BeaconEnv, v: &LinkView, pos: [f64; 3]) -> bool {
        let Some(Scope::World(sc, b)) = self.st(v.link).scope.clone() else {
            return false;
        };
        let spots_ = self.trigger_spots(&sc, b);
        if spots_.is_empty() {
            return false;
        }
        let now = env.now();
        let prev = self.st(v.link).trig_prev;
        self.st(v.link).trig_prev = Some((now, pos));
        if spots_
            .iter()
            .any(|(_, s)| s.opts.as_ref().is_some_and(|o| o.death.is_some()))
        {
            if let Some(p) = &v.player {
                // STAB1-L: the process clock (the reads are kept per player across instances)
                self.death_note(p, env.mono(), pos);
            }
        }
        let ttl = self.cfg.launch_ttl_s;
        let st = self.st(v.link);
        let gate = if let Some(p) = &st.warp_pending {
            Some(format!(
                "warp_pending: the arrival watch {} ({:.1} s)",
                p.beacon,
                now - p.t
            ))
        } else if v.transferring {
            Some("transferring".to_string())
        } else {
            st.launching
                .filter(|t| now - t < ttl)
                .map(|t| format!("launching ({:.1} s ago)", now - t))
        };
        if let Some(why) = gate {
            self.gate_note(env, v, &spots_, prev, pos, now, &why);
            return false;
        }
        for (bid, sp) in spots_ {
            let Some(o) = sp.opts.clone() else { continue };
            if o.near_poll_s.is_some() && spots::trigger_near(&sp, &pos) {
                let tr = &mut self.st(v.link).trig_trace;
                tr.push((spots::r3(now), [r2(pos[0]), r2(pos[1]), r2(pos[2])]));
                if tr.len() > 48 {
                    tr.drain(..tr.len() - 48);
                }
            }
            if !o.fire_on.iter().any(|f| f == "band") {
                continue;
            }
            let mut how = spots::trigger_inside(&sp, &pos).then_some("inside");
            let mut from = None;
            if how.is_none() && o.crossing {
                if let Some((pt, pp)) = prev {
                    if now - pt <= o.crossing_max_s && spots::trigger_crossed(&sp, &pp, &pos) {
                        how = Some("crossed");
                        from = Some((now - pt, pp));
                    }
                }
            }
            let Some(how) = how else { continue };
            if o.leader_only && !v.solo && !self.is_leader(v) {
                let st = self.st(v.link);
                if st.jump_ignored < 20 {
                    st.jump_ignored += 1;
                    env.log(
                        "trigger",
                        json!({"ok": false, "beacon": bid, "why": "not_leader: a member's fall is the stock fall", "how": how, "at": rp(&pos),
                               "character_id": v.character}),
                    );
                }
                return false;
            }
            // STAB1-L: the re-arm is per instance (the Python's `engine.instance`), on that instance's clock
            let holder = trig_holder(v);
            let last = self
                .triggered
                .get(&holder)
                .and_then(|f| f.get(&bid))
                .copied();
            if let Some(t) = last.filter(|t| now - t < self.cfg.trigger_rearm_s) {
                self.rearm_note(env, v, &bid, how, pos, now, t, None);
                return false;
            }
            self.triggered
                .entry(holder)
                .or_default()
                .insert(bid.clone(), now);
            self.st(v.link).trig_how = Some(how.into());
            self.st(v.link).trig_from = from;
            return self.trigger_fire(env, v, &bid, pos, &sp);
        }
        false
    }

    /// COF1-3: a link's last `n` reads as [age s (negative), [x, y, z] or the failed read's why]
    fn read_trace_json(&self, link: u64, now: f64, n: usize) -> J {
        let Some(st) = self.links.get(&link) else {
            return json!([]);
        };
        let tr = &st.read_trace;
        let k = n.min(tr.len());
        J::Array(
            tr[tr.len() - k..]
                .iter()
                .map(|(t, p, why)| match p {
                    Some(p) => json!([spots::r3(t - now), rp(p)]),
                    None => json!([spots::r3(t - now), why]),
                })
                .collect(),
        )
    }

    /// COF1-3: a read inside a band trigger (or crossing a box one) that a gate of `_trigger_check` refused: one line with the
    /// gate and the link's last reads (capped per link; not after the trigger fired in this instance: the fireteam's own
    /// transfer then refuses every read inside, as designed). The Python returned before its loop without a line.
    #[allow(clippy::too_many_arguments)]
    fn gate_note(
        &mut self,
        env: &mut dyn BeaconEnv,
        v: &LinkView,
        spots_: &[(String, Spot)],
        prev: Option<(f64, [f64; 3])>,
        pos: [f64; 3],
        now: f64,
        why: &str,
    ) {
        if self
            .links
            .get(&v.link)
            .is_some_and(|s| s.gate_logged >= GATE_LOG_CAP)
        {
            return;
        }
        for (bid, sp) in spots_ {
            let Some(o) = &sp.opts else { continue };
            if !o.fire_on.iter().any(|f| f == "band") {
                continue;
            }
            let how = if spots::trigger_inside(sp, &pos) {
                "inside"
            } else if o.crossing
                && prev.is_some_and(|(pt, pp)| {
                    now - pt <= o.crossing_max_s && spots::trigger_crossed(sp, &pp, &pos)
                })
            {
                "crossed"
            } else {
                continue;
            };
            // STAB1-L: within the re-arm (the fireteam's own transfer after the fire in this instance) the rearm line, capped
            if let Some(t) = self
                .triggered
                .get(&trig_holder(v))
                .and_then(|f| f.get(bid))
                .copied()
                .filter(|t| now - t < self.cfg.trigger_rearm_s)
            {
                self.rearm_note(env, v, bid, how, pos, now, t, Some(why));
                return;
            }
            self.st(v.link).gate_logged += 1;
            let reads = self.read_trace_json(v.link, now, TRACE_OUT);
            env.log(
                "trigger_gated",
                json!({"ok": false, "beacon": bid, "why": why, "how": how, "at": rp(&pos), "from": prev.map(|(_, p)| rp(&p)),
                       "character_id": v.character, "reads": reads,
                       "hint": "COF1-3: a read in the trigger refused by a gate of the link (the arrival watch, a transfer, a launch)"}),
            );
            return;
        }
    }

    /// STAB1-L: a read in a band trigger (inside, or a box crossing) refused by the trigger's re-arm: it fired in this instance
    /// less than trigger_rearm_s ago. One small line (capped per link) with the instance's ages; `gate` = a gate of the link that
    /// refused the read first (after a fire: the fireteam's own transfer). The Python refused without a line.
    #[allow(clippy::too_many_arguments)]
    fn rearm_note(
        &mut self,
        env: &mut dyn BeaconEnv,
        v: &LinkView,
        bid: &str,
        how: &str,
        pos: [f64; 3],
        now: f64,
        fired_t: f64,
        gate: Option<&str>,
    ) {
        let st = self.st(v.link);
        if st.rearm_logged >= REARM_LOG_CAP {
            return;
        }
        st.rearm_logged += 1;
        let (holder, instance) = trig_holder(v);
        env.log(
            "trigger_gated",
            json!({"ok": false, "beacon": bid, "why": "rearm", "gate": gate, "how": how, "at": rp(&pos),
                   "age_s": r2(now), "fired_age_s": r2(fired_t), "since_fire_s": r2(now - fired_t), "rearm_s": self.cfg.trigger_rearm_s,
                   "holder": if v.solo { json!(holder) } else { json!(format!("{holder:016X}")) }, "instance": instance,
                   "character_id": v.character,
                   "hint": "STAB1-L: the trigger fired in this instance less than trigger_rearm_s ago (age_s / fired_age_s: the instance's clock)"}),
        );
    }

    /// `_trigger_fire`
    fn trigger_fire(
        &mut self,
        env: &mut dyn BeaconEnv,
        v: &LinkView,
        bid: &str,
        pos: [f64; 3],
        spot: &Spot,
    ) -> bool {
        if !v.fleet && !v.solo {
            env.log(
                "trigger",
                json!({"ok": false, "beacon": bid, "why": "no fireteam module"}),
            );
            return false;
        }
        let o = spot.opts.clone();
        let now = env.now();
        let st = self.st(v.link);
        let near_s = st.near_since.map(|t| r2(now - t));
        let trace = o.as_ref().filter(|o| o.trace > 0).map(|o| {
            let tr = &st.trig_trace;
            let k = (o.trace as usize).min(tr.len());
            tr[tr.len() - k..]
                .iter()
                .map(|(t, p)| json!([spots::r3(t - now), p.to_vec()]))
                .collect::<Vec<_>>()
        });
        let ok = if spot.to.launch.is_some() {
            let lacking = self.gate_lacking(env, spot, v);
            if !lacking.is_empty() {
                if let Some(g) = o.as_ref().and_then(|o| o.gate_notice.clone()) {
                    self.notice(env, v.link, &g, "", Some(self.cfg.confirm_s));
                }
                env.log(
                    "trigger",
                    json!({"ok": false, "beacon": bid, "why": "gate: console(s) not on world_consoles", "lacking": lacking, "at": rp(&pos)}),
                );
                false
            } else {
                let ok = self.launch(env, v, bid, pos, spot);
                let row = if ok {
                    self.launch_spec(spot.to.launch.as_ref()).map(|s| s.row)
                } else {
                    None
                };
                let how = self.st(v.link).trig_how.clone();
                env.log(
                    "trigger",
                    json!({"ok": ok, "beacon": bid, "mode": "launch", "how": how, "at": rp(&pos), "row": row,
                           "leader": v.solo || self.is_leader(v), "near_s": near_s, "trace": trace, "character_id": v.character}),
                );
                ok
            }
        } else {
            let targets = self.warp_targets(env, v);
            let ok = self.order_targets(env, v, bid, pos, spot, &targets, Some("trigger"));
            let mut line = json!({"ok": ok, "beacon": bid, "at": rp(&pos), "targets": targets.len(), "to_bubble": spot.to.bubble,
                       "zone": spot.to.zone.map(|z| format!("{z:08X}")), "character_id": v.character});
            if let Some((age, pp)) = self.st(v.link).trig_from {
                // COF1-1: fired by the path between two reads (a read inside carries no extra keys, as the Python's line)
                line["how"] = json!("crossed");
                line["from"] = rp(&pp);
                line["from_age_s"] = json!(r2(age));
            }
            env.log("trigger", line);
            ok
        };
        self.st(v.link).trig_from = None;
        if ok {
            self.st(v.link)
                .entering
                .insert(format!("warp:{bid}"), env.now());
        } else {
            if let Some(f) = self.triggered.get_mut(&trig_holder(v)) {
                f.remove(bid);
            }
        }
        ok
    }

    /// `_death_note` (HELL-2)
    fn death_note(&mut self, player: &str, t: f64, pos: [f64; 3]) {
        let lst = self.death_reads.entry(player.to_string()).or_default();
        lst.push((t, pos));
        let cut = t - DEATH_READS_KEEP_S;
        while !lst.is_empty() && (lst[0].0 < cut || lst.len() > 160) {
            lst.remove(0);
        }
    }

    /// `_death_seen` (CROTA-B2 / HELL-2 / RAID-DZ): a player death / respawn / revive incident of `link`.
    pub fn death_seen(
        &mut self,
        env: &mut dyn BeaconEnv,
        link: u64,
        names: &[String],
        ints: &[i64],
    ) {
        let has = |n: &str| names.iter().any(|x| x == n);
        let now = env.now();
        if has("player_death") || ints.contains(&750) {
            self.st(link).dead_t = Some(now);
            self.nobody_reset(env, link);
            self.death_trigger(env, link, ints);
        } else if has("player_respawn") || ints.contains(&77) || has("player_first_spawn") {
            self.st(link).dead_t = None;
            self.nobody_reset(env, link);
        } else if ints.contains(&1277) {
            if env.view(link).is_some_and(|v| v.revive_only) {
                self.st(link).dead_t = None;
            }
            self.nobody_reset(env, link);
        }
    }

    fn nobody_reset(&mut self, env: &dyn BeaconEnv, link: u64) {
        let mut links = vec![link];
        if let Some(p) = env.view(link).and_then(|v| v.player) {
            links.extend(self.all_links.get(&p).cloned().unwrap_or_default());
        }
        for l in links {
            if let Some(st) = self.links.get_mut(&l) {
                st.nobody_since = None;
                st.nobody_why = None;
            }
        }
    }

    /// `_death_trigger` (HELL-2)
    fn death_trigger(&mut self, env: &mut dyn BeaconEnv, link: u64, ints: &[i64]) -> bool {
        let Some(v) = env.view(link) else {
            return false;
        };
        // `_death_scope`: this link's scope, else the console's polling link's
        let mut scope = self.links.get(&link).and_then(|s| s.scope.clone());
        let mut via = link;
        if scope.is_none() {
            if let Some(p) = &v.player {
                for l in self.all_links.get(p).cloned().unwrap_or_default() {
                    if let Some(sc) = self.links.get(&l).and_then(|s| s.scope.clone()) {
                        if env.view(l).is_some_and(|x| x.alive) {
                            scope = Some(sc);
                            via = l;
                            break;
                        }
                    }
                }
            }
        }
        let Some(Scope::World(sc, b)) = scope else {
            return false;
        };
        let spots_: Vec<(String, Spot)> = self
            .trigger_spots(&sc, b)
            .into_iter()
            .filter(|(_, s)| {
                s.opts
                    .as_ref()
                    .is_some_and(|o| o.fire_on.iter().any(|f| f == "death"))
            })
            .collect();
        if spots_.is_empty() {
            return false;
        }
        let now = env.now();
        let cid = v.character;
        let st = self.st(link);
        if st.warp_pending.is_some()
            || v.transferring
            || st
                .launching
                .is_some_and(|t| now - t < self.cfg.launch_ttl_s)
        {
            env.log("trigger", json!({"ok": false, "how": "death", "why": "the link is already leaving (launch / transfer / arrival)", "character_id": cid}));
            return false;
        }
        let reads = v
            .player
            .as_ref()
            .and_then(|p| self.death_reads.get(p))
            .cloned()
            .unwrap_or_default();
        // STAB1-L: death_reads are on the process clock
        let mono = env.mono();
        let tr = |n: usize| -> Vec<J> {
            let k = n.min(reads.len());
            reads[reads.len() - k..]
                .iter()
                .map(|(t, p)| json!([spots::r3(t - mono), rp(p)]))
                .collect()
        };
        for (bid, sp) in spots_ {
            let Some(o) = sp.opts.clone() else { continue };
            let Some(spec) = o.death.clone() else {
                continue;
            };
            let skip = |me: &mut Beacons, env: &mut dyn BeaconEnv, why: String| {
                let st = me.st(link);
                if st.death_ignored < 20 {
                    st.death_ignored += 1;
                    env.log("trigger", json!({"ok": false, "beacon": bid, "how": "death", "why": why, "ints": ints, "character_id": cid, "trace": tr(8)}));
                }
                false
            };
            if !spots::death_ints_match(&spec, ints) {
                return skip(self, env, "not a death by the map (ints)".into());
            }
            let ev = match spots::death_in_pit(&spec, &reads, mono) {
                Ok(e) => e,
                Err(e) => return skip(self, env, format!("not in the pit: {e}")),
            };
            if o.leader_only && !v.solo && !self.is_leader(&v) {
                return skip(self, env, "not_leader: leader_only".into());
            }
            if !v.fleet && !v.solo {
                return skip(self, env, "no fireteam module".into());
            }
            if sp.to.launch.is_none() {
                return skip(self, env, "a death trigger only launches".into());
            }
            let lacking = self.gate_lacking(env, &sp, &v);
            if !lacking.is_empty() {
                if let Some(g) = &o.gate_notice {
                    self.notice(env, link, g, "", Some(self.cfg.confirm_s));
                }
                env.log("trigger", json!({"ok": false, "beacon": bid, "how": "death", "why": "gate: console(s) not on world_consoles", "lacking": lacking, "character_id": cid}));
                return false;
            }
            let targets = self.warp_targets(env, &v);
            self.st(link).trig_how = Some("death".into());
            let rd = ev
                .get("read")
                .and_then(J::as_array)
                .map(|a| {
                    [
                        a[0].as_f64().unwrap_or(0.0),
                        a[1].as_f64().unwrap_or(0.0),
                        a[2].as_f64().unwrap_or(0.0),
                    ]
                })
                .unwrap_or_default();
            let ok = self.launch(env, &v, &bid, rd, &sp);
            let row = if ok {
                self.launch_spec(sp.to.launch.as_ref()).map(|s| s.row)
            } else {
                None
            };
            env.log(
                "trigger",
                json!({"ok": ok, "beacon": bid, "mode": "launch", "how": "death", "row": row, "ints": ints, "pit": ev, "targets": targets.len(),
                       "members": targets.iter().map(|m| m.character.map(hex16)).collect::<Vec<_>>(),
                       "leader": v.solo || self.is_leader(&v), "via_link": if via != link { json!(true) } else { J::Null }, "character_id": cid,
                       "trace": tr(if o.trace > 0 { o.trace as usize } else { 12 })}),
            );
            if ok {
                self.st(link).entering.insert(format!("warp:{bid}"), now);
                if let Some(p) = &v.player {
                    self.death_reads.remove(p);
                }
            }
            return ok;
        }
        false
    }

    // ---- CROTA-B2: stranded ----
    fn stranded_spec(&self, sc: &str, b: i64) -> Option<Spot> {
        self.world_spots(sc, b)
            .into_iter()
            .find(|(_, s)| s.kind == "exit")
            .map(|(_, s)| s)
    }

    /// `_body_seen`
    fn body_seen(&mut self, link: u64, t0: f64, pos: Option<[f64; 3]>, why: &str) {
        let Some(Scope::World(sc, b)) = self.links.get(&link).and_then(|s| s.scope.clone()) else {
            return;
        };
        let Some(sp) = self.stranded_spec(&sc, b) else {
            return;
        };
        let lim = sp.stranded_below_z;
        let zero = pos.is_some_and(|p| p.iter().all(|x| x.abs() < 1e-6));
        let st = self.st(link);
        if let Some(p) = pos {
            if !zero && lim.is_none_or(|l| p[2] >= l) {
                st.nobody_since = None;
                st.nobody_why = None;
                st.body_seen = true;
                st.wipe_asked = None;
                return;
            }
        }
        let mut why = why.to_string();
        if let Some(p) = pos {
            if !zero {
                why = format!(
                    "below z {:.0} ({:.1}): falling out of the map",
                    lim.unwrap_or(0.0),
                    p[2]
                );
            } else {
                why = "zero position".into();
            }
        }
        if !why.is_empty()
            && (NO_BODY_WORDS.iter().any(|w| why.contains(w)) || why.starts_with("below z"))
        {
            if st.nobody_since.is_none() {
                st.nobody_since = Some(t0);
            }
            st.nobody_why = Some(why);
        }
    }

    /// `stranded_tick`
    fn stranded_tick(
        &mut self,
        env: &mut dyn BeaconEnv,
        v: &LinkView,
        scope: &Scope,
        now: f64,
    ) -> Option<&'static str> {
        let Scope::World(sc, b) = scope else {
            return None;
        };
        let cfg = self.cfg.clone();
        let st = self.st(v.link);
        let since = st.nobody_since;
        let dead = st.dead_t;
        if cfg.stranded_s == 0.0 || st.warp_pending.is_some() || v.transferring {
            return None;
        }
        if st.launching.is_some_and(|t| now - t < cfg.launch_ttl_s) {
            return None;
        }
        if st
            .stranded_t
            .is_some_and(|t| now - t < cfg.stranded_again_s)
        {
            return None;
        }
        if dead.is_some() && v.revive_only {
            st.nobody_since = None;
            return None;
        }
        let t_first = *st.t_first.get_or_insert(now);
        if !st.body_seen && now - t_first < cfg.stranded_first_body_s {
            return None;
        }
        if v.revive_only
            && st.body_seen
            && !st
                .nobody_why
                .as_deref()
                .unwrap_or("")
                .starts_with("below z")
        {
            return None;
        }
        let by_body = since.is_some_and(|s| now - s >= cfg.stranded_s);
        let by_death = dead.is_some_and(|d| now - d >= cfg.stranded_dead_s);
        if !(by_body || by_death) {
            return None;
        }
        let since = match since {
            Some(s) => s,
            None => {
                let d = dead.unwrap_or(now);
                st.nobody_why = Some(format!(
                    "player_died incident {:.0} s ago and no respawn",
                    now - d
                ));
                d
            }
        };
        let sp = self.stranded_spec(sc, *b)?;
        let st = self.st(v.link);
        st.stranded_t = Some(now);
        let why = format!(
            "no living body for {:.0} s in bubble {} ({})",
            now - since,
            b,
            st.nobody_why.clone().unwrap_or_else(|| "None".into())
        );
        let others: Vec<u64> = v
            .members
            .iter()
            .copied()
            .filter(|m| *m != v.link && env.view(*m).is_some_and(|x| x.alive))
            .collect();
        if !others.is_empty() && !v.per_member_orders {
            self.notice(
                env,
                v.link,
                "NO RESPAWN HERE",
                "RETURN TO ORBIT",
                Some(cfg.confirm_s),
            );
            env.log(
                "stranded",
                json!({"ok": false, "why": format!("{why}; legacy transfer protocol with {} other member(s): an order would move them too", others.len()),
                       "bubble": b, "character_id": v.character}),
            );
            return Some("legacy_shared");
        }
        self.stranded_trace(env, v, &others, now, &why);
        if self.fireteam_wipe(env, v, &others, now, &why, *b) {
            return Some("wipe");
        }
        let bid = sp.area.clone();
        if cfg.stranded_in_place {
            if let Some(respawn) = sp.respawn.clone() {
                let mut pend = WarpPending::new(
                    format!("{bid}:respawn"),
                    0,
                    now,
                    &To::default(),
                    Some("RESPAWNING".into()),
                );
                pend.fallback = Some(respawn.clone());
                let ok =
                    self.warp_fallback(env, v, &pend, now, &format!("{why}; respawn in place"));
                if ok {
                    if let Some(p) = self.st(v.link).warp_pending.as_mut() {
                        p.fallback = Some(sp.to.clone());
                        p.fallback_notice = Some("NO RESPAWN HERE".into());
                    }
                }
                env.log("stranded", json!({"ok": ok, "why": why, "bubble": b, "mode": "in_place", "to_bubble": respawn.bubble, "character_id": v.character}));
                if ok {
                    let st = self.st(v.link);
                    st.nobody_since = None;
                    st.dead_t = None;
                }
                return ok.then_some("in_place");
            }
        }
        let mut pend = WarpPending::new(
            format!("{bid}:stranded"),
            0,
            now,
            &To::default(),
            Some("NO RESPAWN HERE".into()),
        );
        pend.fallback = Some(sp.to.clone());
        let ok = self.warp_fallback(env, v, &pend, now, &why);
        env.log("stranded", json!({"ok": ok, "why": why, "bubble": b, "to_bubble": sp.to.bubble, "character_id": v.character}));
        if ok {
            let st = self.st(v.link);
            st.nobody_since = None;
            st.dead_t = None;
        }
        ok.then_some("ordered")
    }

    /// COF1-2: a member that is down for the wipe: dead (a death incident and no respawn / revive since) or its body below the
    /// map (its own stranded reads, `stranded_below_z`).
    fn member_down(&self, link: u64) -> bool {
        self.links.get(&link).is_some_and(|s| {
            s.dead_t.is_some()
                || (s.nobody_since.is_some()
                    && s.nobody_why
                        .as_deref()
                        .is_some_and(|w| w.starts_with("below z")))
        })
    }

    /// COF1-2 (prod 2026-10-29 18:51Z, CHAMBER OF FLIES): a revive-only raider whose body fell out of the map while every
    /// teammate in the instance is down is the fireteam's wipe, not a stranded body. The respawn in place (the Python's and this
    /// layer's rescue) brought back only the faller: the dead stayed down for a revive nobody could give (the softlock). Instead
    /// the faller and every teammate whose body is also below the map (no death incident) go to darkness as deaths: its fireteam
    /// wipe then restarts the encounter for everyone (the raid's restart). Once per fall: if the wipe did not come (darkness
    /// disagreed), the faller's next rescue (stranded_again_s later) is the respawn in place. -> true when handed to darkness
    fn fireteam_wipe(
        &mut self,
        env: &mut dyn BeaconEnv,
        v: &LinkView,
        others: &[u64],
        now: f64,
        why: &str,
        bubble: i64,
    ) -> bool {
        let Some(st) = self.links.get(&v.link) else {
            return false;
        };
        let below = st
            .nobody_why
            .as_deref()
            .is_some_and(|w| w.starts_with("below z"));
        if !v.revive_only || !below || st.wipe_asked.is_some() || others.is_empty() {
            return false;
        }
        if !others.iter().all(|m| self.member_down(*m)) {
            return false;
        }
        let fallers: Vec<u64> = std::iter::once(v.link)
            .chain(
                others
                    .iter()
                    .copied()
                    .filter(|m| self.links.get(m).is_some_and(|s| s.dead_t.is_none())),
            )
            .collect();
        if !env.fell_out(v.link, why) {
            return false;
        }
        for m in &fallers[1..] {
            env.fell_out(*m, why);
        }
        for m in &fallers {
            let s = self.st(*m);
            s.stranded_t = Some(now);
            s.wipe_asked = Some(now);
            s.nobody_since = None;
        }
        let cid = |m: &u64| json!(env.view(*m).and_then(|x| x.character));
        let fell: Vec<J> = fallers.iter().map(cid).collect();
        let dead: Vec<J> = others
            .iter()
            .filter(|m| self.links.get(m).is_some_and(|s| s.dead_t.is_some()))
            .map(cid)
            .collect();
        env.log(
            "stranded",
            json!({"ok": true, "why": why, "bubble": bubble, "mode": "wipe", "fell": fell, "dead": dead,
                   "character_id": v.character,
                   "hint": "COF1-2: every member is down (dead or below the map): darkness takes the falls as deaths and its wipe restarts the encounter"}),
        );
        true
    }

    /// COF1-3: the stranded member's and its teammates' state and last reads, before the rescue (one line per rescue)
    fn stranded_trace(
        &mut self,
        env: &mut dyn BeaconEnv,
        v: &LinkView,
        others: &[u64],
        now: f64,
        why: &str,
    ) {
        let members: Vec<J> = std::iter::once(v.link)
            .chain(others.iter().copied())
            .take(8)
            .map(|m| {
                let mv = env.view(m);
                let st = self.links.get(&m);
                json!({"character_id": mv.as_ref().and_then(|x| x.character), "here": mv.as_ref().and_then(|x| x.here),
                       "transferring": mv.as_ref().map(|x| x.transferring), "revive_only": mv.as_ref().map(|x| x.revive_only),
                       "dead_s": st.and_then(|s| s.dead_t).map(|t| r1(now - t)),
                       "nobody_s": st.and_then(|s| s.nobody_since).map(|t| r1(now - t)),
                       "nobody_why": st.and_then(|s| s.nobody_why.clone()),
                       "warp_pending": st.and_then(|s| s.warp_pending.as_ref()).map(|p| p.beacon.clone()),
                       "polling": st.map(|s| s.polling), "gen": st.map(|s| s.gen),
                       "reads": self.read_trace_json(m, now, TRACE_OUT)})
            })
            .collect();
        env.log(
            "stranded_trace",
            json!({"why": why, "character_id": v.character, "members": members,
                   "hint": "COF1-3: each member's last prompt-poll reads ([age s, pos or the failed read's why]) at a stranded rescue"}),
        );
    }

    /// `_warp_fallback`
    fn warp_fallback(
        &mut self,
        env: &mut dyn BeaconEnv,
        v: &LinkView,
        pend: &WarpPending,
        now: f64,
        why: &str,
    ) -> bool {
        let Some(fb) = pend.fallback.clone() else {
            return false;
        };
        let fb_notice = pend
            .fallback_notice
            .clone()
            .unwrap_or_else(|| "NOT AVAILABLE ON THIS CLIENT".into());
        if let Some(l) = &fb.launch {
            let Some(spec) = self.launch_spec(Some(l)) else {
                env.log(
                    "warp_fallback",
                    json!({"ok": false, "beacon": pend.beacon, "why": format!("{why}; launch {} unknown (no raid section?)", py_launch(l))}),
                );
                return false;
            };
            let n = self.launch_targets(
                env,
                v,
                std::slice::from_ref(v),
                &spec,
                &format!("fallback:{}", pend.beacon),
                None,
            );
            env.log(
                "warp_fallback",
                json!({"ok": n > 0, "beacon": pend.beacon, "why": why, "launch": launch_json(l), "row": spec.row, "character_id": v.character}),
            );
            if n > 0 {
                self.notice(
                    env,
                    v.link,
                    &fb_notice,
                    "RETURNING",
                    Some(self.cfg.confirm_s),
                );
            }
            return n > 0;
        }
        let Some(tb) = fb.bubble else { return false };
        let order = Order {
            bubble: tb,
            zone: fb.zone,
            members: None,
            targets: vec![v.link],
            why: json!({"beacon_fallback": pend.beacon}),
        };
        let given = env.order_transfer(v.link, order);
        let ok = given.as_ref().is_some_and(|g| !g.is_empty());
        env.log(
            "warp_fallback",
            json!({"ok": ok, "beacon": pend.beacon, "why": why, "to_bubble": tb, "zone": fb.zone.map(|z| format!("{z:08X}")),
                   "place": fb.place.map(|p| rp(&p)), "character_id": v.character}),
        );
        if !ok {
            return false;
        }
        let mut wp = WarpPending::new(format!("{}:fallback", pend.beacon), tb, now, &fb, None);
        wp.fallback = None;
        self.st(v.link).warp_pending = Some(wp);
        if let Some(p) = &v.player {
            self.walk_off_hold
                .insert(p.clone(), env.mono() + self.cfg.warp_wait_s + PLACE_HOLD_S);
            for q in &fb.quiet {
                self.walk_off_set(p).insert(("warp".into(), q.clone()));
            }
        }
        self.notice(
            env,
            v.link,
            &fb_notice,
            "RETURNING",
            Some(self.cfg.confirm_s),
        );
        true
    }

    /// `_quiet_start`
    fn quiet_start(&mut self, player: Option<&str>, quiet: &[String], now: f64) {
        let Some(p) = player else { return };
        for q in quiet {
            if let Some(qs) = self.spots.warp.get(q).and_then(|s| s.quiet_s) {
                self.quiet_until
                    .insert((p.to_string(), ("warp".into(), q.clone())), now + qs);
            }
        }
    }

    fn warp_release(&mut self, env: &mut dyn BeaconEnv, v: &LinkView, why: &str) {
        if let Some(p) = &v.player {
            self.walk_off_hold.remove(p);
        }
        env.log(
            "warp_arrival",
            json!({"end": why, "character_id": v.character}),
        );
    }

    /// The placement `place_player` was asked for ended (`done`): the walk-off hold ends, the quiet starts.
    pub fn placed(&mut self, env: &mut dyn BeaconEnv, link: u64, ok: bool, why: &str) {
        let quiet = self.pending_quiet.remove(&link).unwrap_or_default();
        let Some(v) = env.view(link) else { return };
        self.warp_release(
            env,
            &v,
            &format!(
                "placed ok={} dist_xy={why}",
                if ok { "True" } else { "False" }
            ),
        );
        self.quiet_start(v.player.as_deref(), &quiet, env.mono());
    }

    /// `warp_arrival_tick`
    fn warp_arrival_tick(
        &mut self,
        env: &mut dyn BeaconEnv,
        v: &LinkView,
        now: f64,
    ) -> Option<&'static str> {
        let cfg = self.cfg.clone();
        let mut pend = self.links.get(&v.link)?.warp_pending.clone()?;
        let wait = pend.wait_s.unwrap_or(cfg.warp_wait_s);
        if now - pend.t > wait {
            self.st(v.link).warp_pending = None;
            let here = v.here.map_or_else(|| "None".to_string(), |h| h.to_string());
            self.warp_release(
                env,
                v,
                &format!(
                    "no arrival in bubble {} after {:.0} s (here {here})",
                    pend.bubble, wait
                ),
            );
            return Some("expired");
        }
        let store = |me: &mut Beacons, p: WarpPending| {
            if let Some(st) = me.links.get_mut(&v.link) {
                st.warp_pending = Some(p);
            }
        };
        if v.transferring || v.here != Some(pend.bubble) {
            pend.seen = None;
            store(self, pend);
            return None;
        }
        let Some(seen) = pend.seen else {
            pend.seen = Some(now);
            store(self, pend);
            return None;
        };
        if now - seen < cfg.warp_settle_s {
            return None;
        }
        if pend.body_t.is_none() {
            pend.body_t = Some(now);
            pend.read = None;
            pend.ask_t = now;
            pend.asking = true;
            store(self, pend.clone());
            let asked = v
                .player
                .as_ref()
                .is_some_and(|p| env.where_req(v.link, p, Req::Body, 2.0));
            if let Some(p) = self.st(v.link).warp_pending.as_mut() {
                if !asked {
                    p.asking = false;
                    p.read = Some((true, None, Some("no notice client: no body check".into())));
                }
            }
            return None;
        }
        let body_t = pend.body_t.unwrap_or(now);
        let rd = pend.read.clone();
        if rd.as_ref().is_none_or(|r| !r.0) {
            if now - body_t < pend.body_s.unwrap_or(cfg.warp_body_s) {
                if !pend.asking && now - pend.ask_t >= 1.0 {
                    pend.ask_t = now;
                    pend.asking = true;
                    store(self, pend);
                    let asked = v
                        .player
                        .as_ref()
                        .is_some_and(|p| env.where_req(v.link, p, Req::Body, 2.0));
                    if !asked {
                        if let Some(p) = self.st(v.link).warp_pending.as_mut() {
                            p.asking = false;
                        }
                    }
                }
                return None;
            }
            self.st(v.link).warp_pending = None;
            let rwhy = rd
                .as_ref()
                .and_then(|r| r.2.clone())
                .unwrap_or_else(|| "no answer".into());
            let why = format!(
                "no body {:.0} s after the arrival in bubble {} ({rwhy})",
                now - body_t,
                pend.bubble
            );
            if pend.no_body == 0 {
                self.warp_release(
                    env,
                    v,
                    &format!("no valid read {:.0} s after the arrival ({rwhy}): no fallback (no read said the player has no body)", now - body_t),
                );
                return Some("unknown");
            }
            if self.warp_fallback(env, v, &pend, now, &why) {
                return Some("fallback");
            }
            self.warp_release(env, v, &format!("{why}; no fallback"));
            return Some("no_body");
        }
        self.st(v.link).warp_pending = None;
        let rd = rd.unwrap_or((true, None, None));
        env.log(
            "warp_arrival",
            json!({"end": "body", "beacon": pend.beacon, "bubble": pend.bubble, "pos": rd.1.map(|p| rp(&p)), "after_s": r1(now - pend.t),
                   "character_id": v.character}),
        );
        let Some(place) = pend.place else {
            self.warp_release(
                env,
                v,
                &format!(
                    "arrived in bubble {} after {:.1} s",
                    pend.bubble,
                    now - pend.t
                ),
            );
            self.quiet_start(v.player.as_deref(), &pend.quiet, env.mono());
            return Some("arrived");
        };
        // place_mode "direct" (CROTA-B1 lens entrance, `_place_direct`) is not ported: no shipped beacon uses it (moon_beacons.json);
        // such a spot takes the instance layer's placement below
        env.log(
            "warp_arrival",
            json!({"end": "placing", "beacon": pend.beacon, "bubble": pend.bubble, "target": rp(&place), "after_s": r1(now - pend.t),
                   "character_id": v.character}),
        );
        self.pending_quiet.insert(v.link, pend.quiet.clone());
        env.place_player(
            v.link,
            place,
            &format!("moon_beacon:{}", pend.beacon),
            pend.bubble,
        );
        Some("placing")
    }

    // ---- CROTA-R5: launches ----
    fn launch_spec(&self, v: Option<&LaunchValue>) -> Option<crate::raid::LaunchSpec> {
        match v? {
            LaunchValue::Row(r) => Some(crate::raid::LaunchSpec {
                row: *r,
                start: None,
                place: None,
                quiet: Vec::new(),
                label: format!("ROW {r}"),
                phase: None,
            }),
            LaunchValue::Name(n) => {
                if !self.raid_on() {
                    return None;
                }
                self.launches.as_ref()?.spec(n)
            }
        }
    }

    /// `_launch_targets`
    fn launch_targets(
        &mut self,
        env: &mut dyn BeaconEnv,
        origin: &LinkView,
        targets: &[LinkView],
        spec: &crate::raid::LaunchSpec,
        why: &str,
        notice: Option<&str>,
    ) -> usize {
        self.launch_targets_s(env, origin, targets, spec, why, notice, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_targets_s(
        &mut self,
        env: &mut dyn BeaconEnv,
        origin: &LinkView,
        targets: &[LinkView],
        spec: &crate::raid::LaunchSpec,
        why: &str,
        notice: Option<&str>,
        chain_override: Option<f64>,
    ) -> usize {
        let now = env.now();
        let gap = self.cfg.launch_stagger_s;
        let base_s = chain_override.unwrap_or(self.cfg.chain_s);
        let mut chain_s = base_s;
        let lead = self.cfg.launch_lead_s;
        if targets.len() >= 2 && lead > 0.0 {
            chain_s = base_s.max(gap.max(0.0) * (targets.len() - 1) as f64 + lead);
            if chain_s != base_s {
                env.log(
                    "launch_lead",
                    json!({"row": spec.row, "phase": spec.phase, "via": why, "targets": targets.len(), "chain_s": r2(chain_s), "asked_s": base_s,
                           "stagger_s": gap,
                           "hint": "HELL-3: every target's activity record before the first Lifetime 8 (with no stranger in the instance one Lifetime 8 reaches every member); solo launches keep their chain_s"}),
                );
            }
        }
        let mut n = 0;
        for (k, m) in targets.iter().enumerate() {
            let Some(cid) = m.character else {
                env.log("launch", json!({"ok": false, "why": "no character on the link", "row": spec.row, "via": why}));
                continue;
            };
            self.seq += 1;
            let serial = format!("beacon:enter:raid:{}:{}", spec.row, self.seq);
            env.put_launch(
                cid,
                crate::raid::Pending {
                    row: spec.row,
                    start: spec.start,
                    place: spec.place,
                    quiet: spec.quiet.clone(),
                    t: env.wall(),
                    why: why.into(),
                    phase: spec.phase.clone(),
                    serial: serial.clone(),
                },
            );
            self.st(m.link).launching = Some(now);
            if let Some(p) = &m.player {
                self.walk_off_hold
                    .insert(p.clone(), env.mono() + self.cfg.launch_ttl_s + PLACE_HOLD_S);
                for q in &spec.quiet {
                    self.walk_off_set(p).insert(("warp".into(), q.clone()));
                }
            }
            if let Some(a) = m.account {
                env.chained(a);
            }
            let delay = gap * k as f64;
            if k == 0 || gap <= 0.0 {
                self.run(
                    env,
                    Job::Chain {
                        link: m.link,
                        character: cid,
                        row: spec.row,
                        chain_s,
                        serial: serial.clone(),
                    },
                );
            } else {
                env.later(
                    delay,
                    Job::Chain {
                        link: m.link,
                        character: cid,
                        row: spec.row,
                        chain_s,
                        serial: serial.clone(),
                    },
                );
            }
            n += 1;
            if let Some(t) = notice {
                if m.link != origin.link {
                    self.notice(env, m.link, t, "", Some(self.cfg.confirm_s));
                }
            }
            env.log(
                "launch",
                json!({"ok": true, "row": spec.row, "phase": spec.phase, "via": why, "serial": serial, "character_id": cid, "delay_s": r1(delay),
                       "chain_s": chain_s, "start": spec.start.map(|(b, z)| json!([b, z.map(|z| format!("{z:08X}"))])),
                       "place": spec.place.map(|p| rp(&p))}),
            );
        }
        n
    }

    /// `_launch`
    fn launch(
        &mut self,
        env: &mut dyn BeaconEnv,
        v: &LinkView,
        bid: &str,
        pos: [f64; 3],
        spot: &Spot,
    ) -> bool {
        let Some(spec) = self.launch_spec(spot.to.launch.as_ref()) else {
            self.notice(env, v.link, "NOT AVAILABLE", "", Some(self.cfg.confirm_s));
            env.log(
                "warp",
                json!({"ok": false, "why": format!("launch {} unknown (no raid setting / section)", spot.to.launch.as_ref().map_or_else(|| "None".into(), py_launch)), "beacon": bid}),
            );
            return false;
        };
        let co = spot.opts.as_ref().and_then(|o| o.chain_s);
        let targets = self.warp_targets(env, v);
        let notice = spot.notice.clone();
        let n = self.launch_targets_s(
            env,
            v,
            &targets,
            &spec,
            &format!("beacon:{bid}"),
            Some(&notice),
            co,
        );
        env.log(
            "warp",
            json!({"ok": n > 0, "mode": "launch", "beacon": bid, "at": rp(&pos), "row": spec.row, "phase": spec.phase, "targets": targets.len(),
                   "given": n, "character_id": v.character}),
        );
        if n == 0 {
            return false;
        }
        self.st(v.link)
            .entering
            .insert(format!("warp:{bid}"), env.now());
        self.notice(env, v.link, &notice, "", Some(self.cfg.confirm_s));
        true
    }

    /// `_launch_cfg`'s arrival watch: the host consumed `character`'s pending launch at its 0x06 (crate::raid's / the service's
    /// arrival); its next link gets the watch (body check, placement, quiet; a phase arrival's fallback = the return).
    pub fn launch_arrived(
        &mut self,
        env: &dyn BeaconEnv,
        character: i64,
        p: &crate::raid::Pending,
        start_bubble: i64,
    ) {
        let now = env.now();
        let fb = match p.phase.as_deref() {
            None | Some("return") => None,
            Some(_) => Some(To {
                launch: Some(LaunchValue::Name("return".into())),
                ..To::default()
            }),
        };
        let mut wp = WarpPending::new(
            format!(
                "launch:{}",
                p.phase.clone().unwrap_or_else(|| p.row.to_string())
            ),
            start_bubble,
            now,
            &To {
                place: p.place,
                quiet: p.quiet.clone(),
                ..To::default()
            },
            Some("THE RAID NEEDS THE CROTA CLIENT".into()),
        );
        wp.fallback = fb;
        wp.wait_s = Some(self.cfg.launch_wait_s);
        wp.body_s = Some(self.cfg.launch_body_s);
        self.arrivals.insert(character, (wp, now));
    }

    fn attach_arrival(&mut self, env: &dyn BeaconEnv, v: &LinkView, now: f64) {
        let Some(c) = v.character else { return };
        if self.st(v.link).launching.is_some() || self.st(v.link).launch_start {
            return;
        }
        let Some((mut wp, _)) = self.arrivals.remove(&c) else {
            return;
        };
        wp.t = now;
        if wp.bubble < 0 {
            // a phase launch keeps the scenario's start bubble: the link's first bubble is it
            wp.bubble = v.here.unwrap_or(-1);
        }
        let _ = env;
        let st = self.st(v.link);
        st.launch_start = true;
        st.warp_pending = Some(wp);
    }

    // ---- WALL-B objectives ----
    /// `_objective_use`
    fn objective_use(
        &mut self,
        env: &mut dyn BeaconEnv,
        v: &LinkView,
        oid: &str,
        pos: [f64; 3],
        spot: &Spot,
    ) -> bool {
        let now = env.now();
        let done = self.objective_done.entry(objective_holder(v)).or_default();
        if spot.once && done.contains_key(oid) {
            env.log(
                "objective",
                json!({"ok": false, "why": "used", "objective": oid}),
            );
            return false;
        }
        done.insert(oid.into(), now);
        let mut runner = v.clone();
        if let (Some(d), Some(b)) = (&spot.do_, spot.bubble) {
            if d.runner == "bubble" {
                if let Some(r) = v
                    .members
                    .iter()
                    .filter_map(|m| env.view(*m))
                    .find(|m| m.alive && m.here == Some(b))
                {
                    runner = r;
                }
            }
        }
        let cid = runner.character;
        if let Some(d) = &spot.do_ {
            let Some(c) = cid else {
                env.log("objective", json!({"ok": false, "why": "no character on the runner link", "objective": oid}));
                if let Some(dn) = self.objective_done.get_mut(&objective_holder(v)) {
                    dn.remove(oid);
                }
                return false;
            };
            self.seq += 1;
            let serial = format!("objective:{oid}:{}", self.seq);
            env.host_cmd(c, &d.cmd, &d.args, &serial);
        }
        if let Some(e) = &spot.event {
            self.st(runner.link).objective_events.push(e.clone());
        }
        env.log(
            "objective",
            json!({"ok": true, "objective": oid, "area": spot.area, "cmd": spot.do_.as_ref().map(|d| d.cmd.clone()),
                   "args": spot.do_.as_ref().map(|d| d.args.clone()), "runner_character_id": cid, "event": spot.event, "at": rp(&pos),
                   "character_id": v.character}),
        );
        if !spot.notice.is_empty() {
            let n = spot.notice.clone();
            self.notice(env, v.link, &n, "", Some(self.cfg.confirm_s));
        }
        true
    }

    /// `objective_events_flush`
    fn flush_objective_events(&mut self, env: &mut dyn BeaconEnv, v: &LinkView) {
        let evs: Vec<String> = match self.links.get_mut(&v.link) {
            Some(st) if !st.objective_events.is_empty() => std::mem::take(&mut st.objective_events),
            _ => return,
        };
        for name in evs {
            env.script_beat(v.link, &name);
            env.log(
                "objective_event",
                json!({"event": name, "character_id": v.character}),
            );
        }
    }
}

fn py_launch(l: &LaunchValue) -> String {
    match l {
        LaunchValue::Row(r) => r.to_string(),
        LaunchValue::Name(n) => format!("'{n}'"),
    }
}

fn launch_json(l: &LaunchValue) -> J {
    match l {
        LaunchValue::Row(r) => json!(r),
        LaunchValue::Name(n) => json!(n),
    }
}
