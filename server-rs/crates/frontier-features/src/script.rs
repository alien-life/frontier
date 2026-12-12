//! (a) + (b) The mission script / beat interpreter and the sandbox placements built on it (`activityhost.py`: `_script_event`,
//! `_script_match`, `_beats_wait`, `_beat_tick`, `_beat_entries`, `_run_beat`, `_all_beats`, `_sandbox_beats`,
//! `_sandbox_compile`, `_sandbox_file_beats`, `_sandbox_snapshot_rows`, `_respawn_policy`, `_sandbox_loss`, `_note_in_bubble`,
//! `_leave_tick`, `_clear_keys`, `_gone_take_back`, `_loot_targets`; the XeniaDestiny gates `requires` / `unless` of
//! m4_earth_x360).
//!
//! The script's state is the INSTANCE's (Python: `Instance.STATE` - beats_fired, beat_queue, placed, extra_beats, ... - is
//! shared by every member's engine): a beat fires once for the instance and its rows go to every member (SHARED_STEPS
//! "beat"). Events are joins, bubble entries, spawns, incidents, Sense changes, squad kills / wipes, other beats and timers;
//! actions are rows, beats, placements, transfers, loot, chains. Nothing polls: one feature timer stands at the next due
//! beat (a queued beat, a "timer" beat's step + seconds).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use frontier_instance::{
    ContentEvent, Feature, InstanceApi, InstanceEvent, InstanceView, LinkId, LogNote, LootEvent,
    LootSource, Millis, OrderTargets, RowRequest, SensorRow, ShareScope, SlotKey, TransferSpec,
    WorldEvent,
};
use serde_json::{json, Map, Value};

use crate::bus::{
    BeatFired, ClearSquads, Orders, PlaceSquads, ReleaseSquads, RunBeat, SenseChange, SquadKill,
    BEAT, CLEAR_SQUADS, PAUSE_BUBBLE, PLACE_SQUADS, RELEASE_SQUADS, RESTORE_BUBBLE, RETASK,
    RUN_BEAT, SENSE, SQUAD_KILL, SQUAD_WIPED,
};
use crate::incident;
use crate::json;
use crate::monitors;
use crate::rng::Rng;
use crate::rows::{lay_row, resolve_row, Facts, RowCtx, SQUAD_AUTH};
use crate::sandbox::{self, Placed, SectionSource};
use crate::slots::{key_text, slot_key, slot_list};
use crate::Shared;

#[path = "sandbox_ctl.rs"]
mod sandbox_ctl;

/// the feature timer of the beat queue
const QUEUE_TIMER: u64 = 1;
/// squad_objectives `install_confirm`: the deferred wipes' check
const CONFIRM_TIMER: u64 = 2;
/// F834: confirm_s (cosmo_roam's area_tasks registers 15 s)
const CONFIRM_MS: Millis = 15_000;
/// beats one wake may fire (a beat re-queueing itself at `now` forever is cut)
const FIRE_BUDGET: usize = 1000;

/// One "on" of a beat.
#[derive(Clone, Debug, PartialEq)]
pub struct On {
    pub event: String,
    pub bubble: Option<i64>,
    pub delay_ms: Option<Millis>,
    pub nth: Option<i64>,
    /// the members of an {"event": "all", "of": [...]} group
    pub of: Vec<On>,
    pub raw: Value,
}

impl On {
    fn from_json(v: &Value) -> On {
        On {
            event: v
                .get("event")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            bubble: v.get("bubble").and_then(json::int),
            delay_ms: v.get("delay").and_then(json::float).map(json::ms),
            nth: v.get("nth").and_then(json::int).filter(|n| *n != 0),
            of: v
                .get("of")
                .and_then(Value::as_array)
                .map(|l| {
                    l.iter()
                        .filter(|o| o.is_object())
                        .map(On::from_json)
                        .collect()
                })
                .unwrap_or_default(),
            raw: v.clone(),
        }
    }
}

/// `recompile`: a sandbox beat whose squads "pick" at random is drawn again at each firing (R135 (3)).
#[derive(Clone, Debug, PartialEq)]
pub struct Recompile {
    pub bubble: i64,
    pub form: Option<String>,
    pub extra: usize,
}

/// A beat as the script interpreter reads it (`SCRIPT` in activityhost.py).
#[derive(Clone, Debug, PartialEq)]
pub struct Beat {
    pub name: String,
    pub ons: Vec<On>,
    pub delay_ms: Option<Millis>,
    pub rows: Vec<Value>,
    pub loot: Option<String>,
    pub loot_to: Option<String>,
    pub chain: Option<Value>,
    pub transfer: Option<Value>,
    pub mission_end: bool,
    pub once: bool,
    pub enabled: bool,
    pub repeat_ms: Option<Millis>,
    /// m4_earth M5: until these beats have fired no event counts for this one
    pub requires: Vec<String>,
    /// m4_earth M5 (W3): once any of these has fired the beat is out of the script
    pub unless: Vec<String>,
    pub bubble: Option<i64>,
    pub recompile: Option<Recompile>,
    pub note: Option<String>,
    pub see: Option<String>,
    /// the keys the interpreter does not read (m4_complete, end_orbit, ...: wave-3 services read them from BeatFired)
    pub extra: Option<Arc<str>>,
    /// cosmo_roam portal_guard keys ("min_level", "max_level", "ladder", "stay_bubble"): see
    /// crate::portal_guard
    pub guard: Option<Arc<Value>>,
}

const GUARD_KEYS: &[&str] = &[
    "min_level",
    "max_level",
    "ladder",
    "stay_bubble",
    "only_in_bubble",
];

const KNOWN: &[&str] = &[
    "name",
    "on",
    "delay",
    "rows",
    "loot",
    "loot_to",
    "chain",
    "transfer",
    "mission_end",
    "once",
    "enabled",
    "repeat",
    "requires",
    "unless",
    "bubble",
    "recompile",
    "note",
    "see",
    "live",
    "make_room",
];

impl Beat {
    pub fn from_json(v: &Value) -> Beat {
        let ons = json::one_or_many(v.get("on"))
            .into_iter()
            .filter(|o| o.is_object())
            .map(On::from_json)
            .collect();
        let extra: Map<String, Value> = v
            .as_object()
            .map(|o| {
                o.iter()
                    .filter(|(k, _)| !KNOWN.contains(&k.as_str()) && !k.starts_with('_'))
                    .map(|(k, x)| (k.clone(), x.clone()))
                    .collect()
            })
            .unwrap_or_default();
        Beat {
            name: v
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            ons,
            delay_ms: v.get("delay").and_then(json::float).map(json::ms),
            rows: v
                .get("rows")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            loot: v.get("loot").and_then(Value::as_str).map(str::to_string),
            loot_to: v.get("loot_to").and_then(Value::as_str).map(str::to_string),
            chain: v.get("chain").filter(|c| c.is_object()).cloned(),
            transfer: v.get("transfer").filter(|t| t.is_object()).cloned(),
            mission_end: json::truthy(v.get("mission_end")),
            once: v.get("once").is_none_or(|o| json::truthy(Some(o))),
            enabled: v.get("enabled") != Some(&Value::Bool(false)),
            repeat_ms: v
                .get("repeat")
                .and_then(json::float)
                .filter(|r| *r > 0.0)
                .map(json::ms),
            requires: json::names(v.get("requires")),
            unless: json::names(v.get("unless")),
            bubble: v.get("bubble").and_then(json::int),
            recompile: v
                .get("recompile")
                .filter(|r| r.is_object())
                .map(|r| Recompile {
                    bubble: r.get("bubble").and_then(json::int).unwrap_or(-1),
                    form: r.get("form").and_then(Value::as_str).map(str::to_string),
                    extra: r.get("extra").and_then(json::int).unwrap_or(0).max(0) as usize,
                }),
            note: v.get("note").and_then(Value::as_str).map(str::to_string),
            see: v.get("see").and_then(Value::as_str).map(str::to_string),
            guard: {
                let g: Map<String, Value> = GUARD_KEYS
                    .iter()
                    .filter_map(|k| {
                        v.get(*k)
                            .filter(|x| !x.is_null())
                            .map(|x| (k.to_string(), x.clone()))
                    })
                    .collect();
                (!g.is_empty()).then(|| Arc::new(Value::Object(g)))
            },
            extra: (!extra.is_empty()).then(|| Arc::from(Value::Object(extra).to_string())),
        }
    }

    /// `where`: the beat's "bubble", else the first "on" that names one; None when negative.
    pub fn where_(&self) -> Option<u8> {
        self.bubble
            .or_else(|| self.ons.iter().find_map(|o| o.bubble))
            .and_then(|b| u8::try_from(b).ok())
            .filter(|b| *b < 64)
    }
}

/// Why a beat was queued: the Python's `why` dict, logged as `fired_by` of the `ah_beat` line (and of ah_transfer_order /
/// ah_make_room), value for value: {"event": kind, ...the event's own fields, "all": n of an `all` group, "delay": s when it
/// differs from the beat's}. The lane plans read it as a dict (`fired_by.get("event")`).
#[derive(Clone, Debug, PartialEq)]
pub struct Why {
    pub fields: Map<String, Value>,
}

impl Why {
    pub fn new(event: &str) -> Why {
        let mut fields = Map::new();
        fields.insert("event".into(), json!(event));
        Why { fields }
    }

    pub fn with(mut self, k: &str, v: impl Into<Value>) -> Why {
        self.fields.insert(k.to_string(), v.into());
        self
    }

    /// A `why` handed over as text (RunBeat / ClearSquads / Retask): a JSON object is taken as the dict; any other text
    /// names the event by its first word ("left bubble 7" -> {"event": "left"}).
    pub fn from_text(s: &str) -> Why {
        match serde_json::from_str::<Value>(s) {
            Ok(Value::Object(fields)) => Why { fields },
            _ => Why::new(s.split([' ', ',']).next().unwrap_or(s)),
        }
    }

    pub fn event(&self) -> &str {
        self.fields
            .get("event")
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    /// `why["repeat"]` of a repeat firing (0 otherwise)
    pub fn repeat(&self) -> u32 {
        if self.event() != "repeat" {
            return 0;
        }
        self.fields
            .get("repeat")
            .and_then(Value::as_u64)
            .map_or(0, |r| r as u32)
    }

    /// The dict as JSON text (for `LogNote::j`).
    pub fn json(&self) -> String {
        Value::Object(self.fields.clone()).to_string()
    }
}

/// HBS1: ms after a join with no body-needing incident before a member counts as bodiless
const BODILESS_AFTER_MS: u64 = 30_000;

/// The incident / squad slot as the Python's log has it: ["BUNDLE", type, index].
fn slot_json(k: &SlotKey) -> Value {
    json!([format!("{:08X}", k.bundle), k.kind, k.index])
}

#[derive(Clone, Debug)]
struct Queued {
    due: Millis,
    name: String,
    why: Why,
    /// the member whose event queued it (its facts, "self" of loot / chain / transfer)
    source: Option<LinkId>,
}

/// An event a beat may wait for.
enum Ev<'a> {
    Bubble(u8),
    Spawn(Option<u8>),
    Incident {
        record: &'a [u16],
        names: &'a [String],
        data: &'a [u8],
        slots: &'a [SlotKey],
        here: Option<u8>,
    },
    SquadKill(SlotKey),
    SquadWiped(SlotKey),
    Beat(&'a str),
    Sense(&'a SenseChange),
    /// m4_earth LAIR-2/3 `cleared` (and its `absent` mode): the scan's own text
    Cleared,
}

impl Ev<'_> {
    fn kind(&self) -> &'static str {
        match self {
            Ev::Bubble(_) => "bubble",
            Ev::Spawn(_) => "spawn",
            Ev::Incident { .. } => "incident",
            Ev::SquadKill(_) => "squad_kill",
            Ev::SquadWiped(_) => "squad_wiped",
            Ev::Beat(_) => "beat",
            Ev::Sense(_) => "sense",
            Ev::Cleared => "cleared",
        }
    }
}

/// The script feature: beats of `ah_script` + `ah_script_file`, the sandbox's placements as beats, the beats made at run time.
pub struct Script {
    sh: Arc<Shared>,
    base: Vec<Arc<Beat>>,
    run_time: Vec<Arc<Beat>>,
    /// beats_fired: name -> (time, firing order)
    fired: BTreeMap<String, (Millis, u64)>,
    fire_seq: u64,
    queue: Vec<Queued>,
    /// step_times: join / snapshot / spawn, the first member's
    steps: BTreeMap<&'static str, Millis>,
    /// R201: activity time of each beat's latest firing ("$beat_time:<name>")
    beat_times: BTreeMap<String, u32>,
    /// the rows of each fired beat as they stand in later snapshots
    standing: BTreeMap<String, Vec<SensorRow>>,
    counts: BTreeMap<(String, String), i64>,
    all_seen: BTreeMap<(String, String), BTreeMap<String, Why>>,
    /// sandbox placements: slot -> what was placed
    placed: BTreeMap<SlotKey, Placed>,
    /// X9: each placed slot's first-insertion rank (the Python's `self.placed` dict order, which its take-backs iterate)
    placed_rank: BTreeMap<SlotKey, u64>,
    orders: Orders,
    /// F788: the generation each slot's client last reported (Sense +0x0)
    sense_gen: BTreeMap<SlotKey, i64>,
    /// BT2-R2: sandbox beats re-armed by R133's re-entry
    replace_beats: BTreeSet<String>,
    left_cleared_instance: BTreeSet<u8>,
    /// CROTA-E2: placements a world event paused, by its tag
    paused: BTreeMap<String, Vec<(SlotKey, sandbox::Placed)>>,
    left_cleared_link: BTreeMap<LinkId, BTreeSet<u8>>,
    /// bubbles each link was granted at a real snapshot (ah_on_leave_held_only)
    granted: BTreeMap<LinkId, BTreeSet<u8>>,
    /// R142: the in-snapshot draw of a bubble, kept while a member stays in it
    snapshot_draws: BTreeMap<u8, u64>,
    beat_rows_sent: BTreeMap<String, Vec<Value>>,
    reported: BTreeSet<String>,
    /// sandbox_ctl `respawn on|off` (control.STATE["respawn"]): None = the document's policy
    respawn_switch: Option<bool>,
    rng: Rng,
    started: bool,
    /// F834 (squad_objectives install_confirm): wipes waiting confirm_s: slot -> (when, the client's generation, the reporter)
    confirm: BTreeMap<SlotKey, (Millis, Option<i64>, LinkId)>,
    /// the alive count (+0xC) each squad slot's client last reported
    sense_alive: BTreeMap<SlotKey, i64>,
    /// portal_guard: the characters' levels / boss kills (X2's "member_level") and the refusals logged per member
    levels: crate::portal_guard::Levels,
    /// sandbox_ctl (X5-12): the command serial, the object generations / device serials / sequence serials the commands sent,
    /// the beats a clear_bubble blocked, the actors spawned (slot -> (generation, spawn)) as the host sent them
    /// instance_beacon RAID2-S `raid_respawn`: this instance is a raid phase's ("raid_phase" [respawn_s, adds slot...]): only its adds
    /// respawn, respawn_s after each wipe, until the phase is done ("raid_phase_done" / "darkness_raid_done")
    raid_phase: Option<(BTreeSet<SlotKey>, f64)>,
    raid_done: bool,
    ctl_serial: u64,
    /// the `why` event of the commands' beats ("command"; "end_clear" inside clear_bubble)
    ctl_why: String,
    object_gens: BTreeMap<SlotKey, i64>,
    device_serials: BTreeMap<SlotKey, i64>,
    ctl_sequences: BTreeMap<SlotKey, i64>,
    end_blocked: BTreeSet<String>,
    actors_spawned: BTreeMap<SlotKey, (i64, bool)>,
    guard_logged: BTreeMap<LinkId, crate::portal_guard::Logged>,
    /// Y6 instance_x360 PT5-E2: the members' walk-in facts from the beacon layer (bus WALK_IN)
    walk_in: crate::walk_in::WalkIns,
    confirming: bool,
    /// m4_earth LAIR-1: the members down (a death since their last respawn / revive), per instance
    team_down: BTreeSet<LinkId>,
    /// HBS1: links whose client sent an incident that needs a body (a spawn, a respawn, a death)
    body_seen: BTreeSet<LinkId>,
    /// the team note of the incident being matched: (death, all_down, solo)
    team_note: Option<(bool, bool, bool)>,
    /// LAIR-2 unit notes: slot -> reporting link -> its entry
    units: BTreeMap<SlotKey, BTreeMap<LinkId, UnitEntry>>,
    /// LAIR3-9: the newest Sense row per bundle
    heard: BTreeMap<u32, Millis>,
    clear_since: BTreeMap<(String, usize), Millis>,
    clear_done: BTreeMap<(String, usize), Millis>,
}

/// m4_earth `unit_note`'s entry: one link's merged Sense state of a squad / actor slot.
#[derive(Clone, Debug)]
struct UnitEntry {
    v: crate::bus::Flat,
    t: Millis,
    base: f64,
    zero: Option<Millis>,
    auth: bool,
}

/// m4_earth CLEAR_LOST: the units-lost list at +0x18 (+0x4), summed
const CLEAR_LOST: u32 = (0x18 << 12) | 4;
const CLEARED_TIMER: u64 = 3;

impl UnitEntry {
    fn informative(&self) -> bool {
        [0, 0xC, 0x30, CLEAR_LOST]
            .iter()
            .any(|k| self.v.contains_key(k))
    }
    fn lost(&self) -> f64 {
        (self.v.get(&CLEAR_LOST).copied().unwrap_or(0.0) - self.base).max(0.0)
    }
}

impl Script {
    pub fn new(sh: Arc<Shared>, base: Vec<Arc<Beat>>, compiled: CompiledPlaced) -> Script {
        let rng = Rng::new(sh.seed);
        let CompiledPlaced { placed, order } = compiled;
        let mut placed_rank = BTreeMap::new();
        for k in order.into_iter().chain(placed.keys().copied()) {
            let n = placed_rank.len() as u64;
            placed_rank.entry(k).or_insert(n);
        }
        Script {
            sh,
            base,
            run_time: Vec::new(),
            fired: BTreeMap::new(),
            fire_seq: 0,
            queue: Vec::new(),
            steps: BTreeMap::new(),
            beat_times: BTreeMap::new(),
            standing: BTreeMap::new(),
            counts: BTreeMap::new(),
            all_seen: BTreeMap::new(),
            placed,
            placed_rank,
            orders: Orders::default(),
            sense_gen: BTreeMap::new(),
            confirm: BTreeMap::new(),
            sense_alive: BTreeMap::new(),
            levels: Default::default(),
            raid_phase: None,
            raid_done: false,
            ctl_serial: 0,
            ctl_why: "command".into(),
            object_gens: BTreeMap::new(),
            device_serials: BTreeMap::new(),
            ctl_sequences: BTreeMap::new(),
            end_blocked: BTreeSet::new(),
            actors_spawned: BTreeMap::new(),
            guard_logged: BTreeMap::new(),
            walk_in: crate::walk_in::WalkIns::default(),
            confirming: false,
            team_down: BTreeSet::new(),
            body_seen: BTreeSet::new(),
            team_note: None,
            units: BTreeMap::new(),
            heard: BTreeMap::new(),
            clear_since: BTreeMap::new(),
            clear_done: BTreeMap::new(),
            replace_beats: BTreeSet::new(),
            left_cleared_instance: BTreeSet::new(),
            paused: BTreeMap::new(),
            left_cleared_link: BTreeMap::new(),
            granted: BTreeMap::new(),
            snapshot_draws: BTreeMap::new(),
            beat_rows_sent: BTreeMap::new(),
            reported: BTreeSet::new(),
            respawn_switch: None,
            rng,
            started: false,
        }
    }

    // ---- read access (tests, status) ----

    pub fn fired(&self) -> Vec<String> {
        let mut v: Vec<(&String, &(Millis, u64))> = self.fired.iter().collect();
        v.sort_by_key(|(_, t)| t.1);
        v.into_iter().map(|(n, _)| n.clone()).collect()
    }

    pub fn placed(&self) -> &BTreeMap<SlotKey, Placed> {
        &self.placed
    }

    pub fn queued(&self) -> Vec<(Millis, String)> {
        self.queue.iter().map(|q| (q.due, q.name.clone())).collect()
    }

    pub fn beat_names(&self) -> Vec<String> {
        self.base
            .iter()
            .chain(self.run_time.iter())
            .map(|b| b.name.clone())
            .collect()
    }

    /// `_all_beats` (+ m4_earth's `unless`): the beats in effect.
    fn all_beats(&self) -> Vec<Arc<Beat>> {
        self.base
            .iter()
            .chain(self.run_time.iter())
            .filter(|b| b.unless.is_empty() || !b.unless.iter().any(|u| self.fired.contains_key(u)))
            .cloned()
            .collect()
    }

    /// F788 `_known_generation`: the highest of the host's last order, the placement and the client's report.
    pub fn known_generation(&self, key: &SlotKey) -> i64 {
        [
            self.orders.generation(key),
            self.placed.get(key).map(|p| p.generation),
            self.sense_gen.get(key).copied(),
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0)
        .max(0)
    }

    fn left_cleared(&mut self, link: LinkId, shared: bool) -> &mut BTreeSet<u8> {
        if shared && self.sh.settings.shared_replace {
            &mut self.left_cleared_instance
        } else {
            self.left_cleared_link.entry(link).or_default()
        }
    }

    fn left_cleared_view(&self, link: LinkId, shared: bool) -> BTreeSet<u8> {
        if shared && self.sh.settings.shared_replace {
            self.left_cleared_instance.clone()
        } else {
            self.left_cleared_link
                .get(&link)
                .cloned()
                .unwrap_or_default()
        }
    }

    // ---- facts ----

    fn facts(
        &self,
        view: &InstanceView<'_>,
        link: Option<LinkId>,
        bubble: Option<u8>,
        time: u32,
    ) -> Facts {
        let mut f = self.sh.base_facts(view, link, bubble);
        f.set("time", time as i64);
        f.with_beat_times(self.beat_times.iter())
    }

    fn resolve(
        &mut self,
        entries: &[Value],
        facts: &Facts,
        source: &str,
        api: &mut InstanceApi<'_>,
    ) -> (Vec<SensorRow>, Vec<String>) {
        let ctx = RowCtx {
            slots: &self.sh.slots,
            facts,
            lifetime_flag: self.sh.settings.lifetime_flag,
            marker_sub: self.sh.settings.marker_sub,
            images: self.sh.m5_images.as_deref(),
            marker_kind: self.sh.m5_kind.as_ref(),
        };
        let mut rows = Vec::new();
        let mut problems = Vec::new();
        for (i, e) in entries.iter().enumerate() {
            match resolve_row(e, &ctx) {
                Ok(r) => rows.push(r),
                Err(err) => {
                    let text = format!("{source}[{i}]: {err}");
                    if self.reported.insert(text.clone()) {
                        api.log(
                            LogNote::new("ah_rows_error")
                                .s("source", format!("{source}[{i}]"))
                                .s("error", err.clone()),
                        );
                    }
                    problems.push(format!("rows[{i}]: {err}"));
                }
            }
        }
        (rows, problems)
    }

    /// `_describe_rows` (the `with_body` / `reset_only` of the `ah_beat` line): a row with a body as {slot, bundle, type, index, auth,
    /// source}, a reset-only row by its slot number (else its key). `payload_bits` is not known here (the rows are encoded at the
    /// send): left out. `source` = `ah_script[<beat>][<entry index>]`, the entry indices of rows that failed skipped.
    fn describe_rows(
        &self,
        name: &str,
        n_entries: usize,
        rows: &[SensorRow],
        problems: &[String],
    ) -> (Value, Value) {
        let failed: BTreeSet<usize> = problems
            .iter()
            .filter_map(|p| p.strip_prefix("rows[")?.split(']').next()?.parse().ok())
            .collect();
        let mut index = (0..n_entries).filter(|i| !failed.contains(i));
        let (mut with_body, mut reset_only) = (Vec::new(), Vec::new());
        for r in rows {
            let i = index.next();
            let number = self.sh.slots.get(&r.slot).and_then(|s| s.slot);
            if matches!(r.body, frontier_instance::RowBody::Reset) {
                reset_only.push(number.map_or_else(
                    || json!([r.slot.bundle, r.slot.kind, r.slot.index]),
                    Value::from,
                ));
                continue;
            }
            with_body.push(json!({"slot": number, "bundle": format!("{:08X}", r.slot.bundle), "type": r.slot.kind,
                                  "index": r.slot.index, "auth": format!("{:08X}", r.auth),
                                  "source": i.map(|i| format!("ah_script[{name}][{i}]"))}));
        }
        (Value::Array(with_body), Value::Array(reset_only))
    }

    // ---- events ----

    /// `_script_event`: queue the beats whose "on" fits.
    fn script_event(&mut self, ev: Ev<'_>, source: Option<LinkId>, api: &mut InstanceApi<'_>) {
        let now = api.now();
        let kind = ev.kind();
        for beat in self.all_beats() {
            if beat.name.is_empty() || !beat.enabled {
                continue;
            }
            for (i, on) in beat.ons.iter().enumerate() {
                if on.event == kind {
                    self.script_match(&beat, on, &i.to_string(), None, &ev, now, source, api);
                } else if on.event == "all" {
                    for (j, sub) in on.of.iter().enumerate() {
                        if sub.event == kind {
                            let path = format!("{i}.{j}");
                            self.script_match(
                                &beat,
                                sub,
                                &path,
                                Some((on, i.to_string())),
                                &ev,
                                now,
                                source,
                                api,
                            );
                        }
                    }
                }
            }
        }
    }

    /// `_script_match` (+ m4_earth's `requires` gate).
    #[allow(clippy::too_many_arguments)]
    fn script_match(
        &mut self,
        beat: &Beat,
        on: &On,
        path: &str,
        group: Option<(&On, String)>,
        ev: &Ev<'_>,
        now: Millis,
        source: Option<LinkId>,
        api: &mut InstanceApi<'_>,
    ) {
        let name = &beat.name;
        if beat.requires.iter().any(|r| !self.fired.contains_key(r)) {
            return;
        }
        if beat.once && self.fired.contains_key(name) {
            return;
        }
        // instance_x360 PT7 (`_gate_leave`): no leave chain for a console that leaves by its exit beacon (Y6)
        if let Some(line) = self.walk_in.leave_gate(name, source, "match") {
            if let Some(n) = line {
                api.log(n);
            }
            return;
        }
        // FIX-LA: no `cosmo_arrive` move for such a console either (the beacon layer orders its own arrival)
        if let Some(line) = self.walk_in.arrive_gate(name, source, "match") {
            if let Some(n) = line {
                api.log(n);
            }
            return;
        }
        // instance_x360 PT5-E2 (`_gate_portal`): a console that takes beacons has no walk-in gateway (Y6)
        {
            let (kind, bubble) = match ev {
                Ev::Bubble(b) => ("bubble", Some(*b as i64)),
                Ev::Spawn(b) => ("spawn", b.map(i64::from)),
                _ => ("other", None),
            };
            if let Some(line) = self
                .walk_in
                .match_gate(name, kind, on.bubble, bubble, source)
            {
                if let Some(n) = line {
                    api.log(n);
                }
                return;
            }
        }
        // cosmo_roam portal_guard (`_script_match` wrapper): the level / ladder gate of an entering event
        if let Some(g) = beat.guard.as_ref().filter(|_| self.portal_guard_on()) {
            let (kind, bubble) = match ev {
                Ev::Bubble(b) => ("bubble", Some(*b as i64)),
                Ev::Spawn(b) => ("spawn", b.map(i64::from)),
                _ => ("other", None),
            };
            let cid = source
                .and_then(|l| api.view().member(l))
                .map(|m| m.identity.character_id);
            let level = self.levels.level(cid);
            let killed = self.levels.killed(cid);
            let logged = self
                .guard_logged
                .entry(source.unwrap_or(LinkId(0)))
                .or_default();
            if let crate::portal_guard::Verdict::Refuse(line) =
                crate::portal_guard::gate(name, g, kind, on.bubble, bubble, level, &killed, logged)
            {
                if let Some(mut n) = line {
                    if let Some(l) = source {
                        n = n.at(l);
                    }
                    api.log(n);
                }
                return;
            }
        }
        // m4_earth LAIR-1 `team: "all_down"`: in a fireteam an incident counts only when every live member is down
        if let (Ev::Incident { .. }, Some(want)) = (ev, on.raw.get("team").and_then(Value::as_str))
        {
            if want == "all_down" {
                if let Some((death, false, _)) = self.team_note {
                    if death {
                        api.log(
                            LogNote::new("m4_team")
                                .s("beat", name.clone())
                                .b("held", true)
                                .s("hint", "LAIR-1: a member died while a teammate lives: the team-wipe beat waits"),
                        );
                    }
                    return;
                }
            }
        }
        let mut why = match ev {
            Ev::Bubble(b) | Ev::Spawn(Some(b)) => {
                if on.bubble.is_some_and(|w| w != *b as i64) {
                    return;
                }
                Why::new(ev.kind()).with("bubble", *b)
            }
            Ev::Spawn(None) => {
                if on.bubble.is_some() {
                    return;
                }
                Why::new("spawn").with("bubble", Value::Null)
            }
            Ev::Incident {
                record,
                names,
                data,
                slots,
                here,
            } => {
                if let Some(w) = on.bubble {
                    if Some(w) != here.map(|h| h as i64) {
                        return;
                    }
                }
                // vault_spine CHEST: "payload_hash" = the interaction payload's object name hash (class 0x80800388, +0x18)
                if let Some(ph) = on
                    .raw
                    .get("payload_hash")
                    .filter(|v| !v.is_null() && self.sh.vault_spine_on)
                {
                    let want = ph
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| ph.to_string());
                    let want = u32::from_str_radix(want.trim_start_matches("0x"), 16).ok();
                    if want.is_none() || crate::cosmo::chest_hash(data) != want {
                        return;
                    }
                }
                if !incident::matches(on.raw.get("match"), record, names, &self.sh.words) {
                    return;
                }
                if let Some(want) = on
                    .raw
                    .get("data_contains")
                    .filter(|d| json::truthy(Some(d)))
                {
                    let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
                    let w = match want {
                        Value::String(s) => s.to_lowercase(),
                        other => other.to_string().to_lowercase(),
                    };
                    if !hex.contains(&w) {
                        return;
                    }
                }
                if let Some(w) = on.raw.get("slot").filter(|w| json::truthy(Some(w))) {
                    let wanted = slot_list(w);
                    if !slots.iter().any(|s| wanted.contains(s)) {
                        return;
                    }
                }
                Why::new("incident")
                    .with("ints", json!(record))
                    .with(
                        "names",
                        if names.is_empty() {
                            Value::Null
                        } else {
                            json!(names)
                        },
                    )
                    .with(
                        "slots",
                        if slots.is_empty() {
                            Value::Null
                        } else {
                            Value::Array(slots.iter().map(slot_json).collect())
                        },
                    )
            }
            Ev::SquadKill(slot) | Ev::SquadWiped(slot) => {
                if let Some(w) = on.raw.get("slot").filter(|w| json::truthy(Some(w))) {
                    if slot_key(w) != Some(*slot) {
                        return;
                    }
                }
                Why::new(ev.kind()).with("slot", slot_json(slot))
            }
            Ev::Beat(n) => {
                if on.raw.get("name").and_then(Value::as_str) != Some(*n) {
                    return;
                }
                Why::new("beat").with("after_beat", *n)
            }
            Ev::Sense(ch) => {
                if !monitors::fits(&on.raw, ch) {
                    return;
                }
                Why::new("sense")
                    .with("slot", key_text(&ch.key))
                    .with("sense", monitors::log_fields(ch))
            }
            Ev::Cleared => Why::new("cleared"),
        };
        // instance_beacon_x360 PT6-A2 (`_gate_lair_match`): the Rocketyard trigger beat does not match for a console with the
        // prompt cap (its beacon is the way in); reached only when the trigger's own incident test passed (`_would_match_lair`)
        if matches!(ev, Ev::Incident { .. }) {
            let cid = Self::character(&api.view(), source);
            if let Some(line) = self.walk_in.lair_gate(name, source, "match", cid) {
                if let Some(n) = line {
                    api.log(n);
                }
                return;
            }
        }
        if let Some(nth) = on.nth {
            let c = self
                .counts
                .entry((name.clone(), path.to_string()))
                .or_insert(0);
            *c += 1;
            if *c != nth {
                return;
            }
        }
        let mut delay_on = on;
        if let Some((g, gpath)) = &group {
            let seen = self
                .all_seen
                .entry((name.clone(), gpath.clone()))
                .or_default();
            seen.insert(path.to_string(), why.clone());
            if seen.len() < g.of.len() {
                return;
            }
            // fired_by names the latest CLIENT event of the group (a `beat` member that closed it last is no timer)
            let last = seen
                .values()
                .rev()
                .find(|w| w.event() != "beat")
                .cloned()
                .unwrap_or(why.clone());
            why = last.with("all", seen.len());
            delay_on = g;
        }
        let beat_delay = beat.delay_ms.unwrap_or(self.sh.settings.beat_delay_ms);
        let delay = delay_on.delay_ms.unwrap_or(beat_delay);
        if delay != beat_delay {
            why = why.with("delay", delay as f64 / 1000.0);
        }
        if let Some(q) = self.queue.iter().rev().find(|q| q.name == *name) {
            if q.due <= now + delay {
                return;
            }
            self.queue.retain(|q| q.name != *name);
        }
        let _ = api;
        self.queue.push(Queued {
            due: now + delay,
            name: name.clone(),
            why,
            source,
        });
    }

    /// The due time of the next queued beat or "timer" beat.
    fn next_due(&self) -> Option<Millis> {
        let mut due: Option<Millis> = self.queue.iter().map(|q| q.due).min();
        for b in self.all_beats() {
            if !b.enabled
                || self.fired.contains_key(&b.name)
                || self.queue.iter().any(|q| q.name == b.name)
            {
                continue;
            }
            for on in &b.ons {
                if on.event != "timer" {
                    continue;
                }
                let after = on
                    .raw
                    .get("after")
                    .and_then(Value::as_str)
                    .unwrap_or("spawn");
                if let Some(t) = self.steps.get(after) {
                    let s = json::ms(on.raw.get("seconds").and_then(json::float).unwrap_or(0.0));
                    due = Some(due.map_or(t + s, |d| d.min(t + s)));
                }
            }
        }
        due
    }

    fn rearm(&self, api: &mut InstanceApi<'_>) {
        match self.next_due() {
            Some(d) => api.schedule_at(QUEUE_TIMER, d.max(api.now())),
            None => api.cancel(QUEUE_TIMER),
        }
    }

    /// `_beat_tick`, for every beat that is due now (in due order; the Python sent one per tick).
    fn tick(&mut self, api: &mut InstanceApi<'_>) {
        let now = api.now();
        for _ in 0..FIRE_BUDGET {
            // "timer" beats become due by the clock alone
            for b in self.all_beats() {
                if !b.enabled
                    || self.fired.contains_key(&b.name)
                    || self.queue.iter().any(|q| q.name == b.name)
                {
                    continue;
                }
                for on in &b.ons {
                    if on.event != "timer" {
                        continue;
                    }
                    let after = on
                        .raw
                        .get("after")
                        .and_then(Value::as_str)
                        .unwrap_or("spawn");
                    let s = on.raw.get("seconds").and_then(json::float).unwrap_or(0.0);
                    if let Some(t) = self.steps.get(after) {
                        if now >= t + json::ms(s) {
                            let source = api.view().members().first().map(|m| m.link);
                            self.queue.push(Queued {
                                due: now,
                                name: b.name.clone(),
                                why: Why::new("timer").with("after", after).with(
                                    "seconds",
                                    on.raw.get("seconds").cloned().unwrap_or(json!(0)),
                                ),
                                source,
                            });
                            break;
                        }
                    }
                }
            }
            let Some(pos) = self
                .queue
                .iter()
                .enumerate()
                .filter(|(_, q)| q.due <= now)
                .min_by_key(|(i, q)| (q.due, *i))
                .map(|(i, _)| i)
            else {
                return;
            };
            let item = self.queue.remove(pos);
            if self.walk_in_dropped(&item, api) || self.stay_dropped(&item, api) {
                continue;
            }
            self.fire(item, api);
        }
        api.log(LogNote::new("ah_beat").s("error", "fire budget exceeded in one wake"));
    }

    fn portal_guard_on(&self) -> bool {
        self.sh
            .cosmo
            .as_ref()
            .is_some_and(|c| c.has("portal_guard"))
    }

    /// instance_x360 PT5-E2 `_gate_due_portal` (Y6): a due portal beat of a member whose walk-in gateway is retired goes out of the
    /// queue (queued before the console took beacons, or matched while its fact was not yet in).
    fn walk_in_dropped(&mut self, item: &Queued, api: &mut InstanceApi<'_>) -> bool {
        // PT7 (`_gate_leave` "due"): queued before the console's caps were known
        let link = Self::source_member(&api.view(), item.source);
        if let Some(line) = self.walk_in.leave_gate(&item.name, link, "due") {
            if let Some(n) = line {
                api.log(n);
            }
            return true;
        }
        // FIX-LA (`arrive_gate` "due"): a cosmo_arrive queued before the console's walk-in fact was in
        if let Some(line) = self.walk_in.arrive_gate(&item.name, link, "due") {
            if let Some(n) = line {
                api.log(n);
            }
            return true;
        }
        // PT6-A2 (`_gate_due_lair`): a due Rocketyard beat of a console with the prompt cap goes out of the queue
        let cid = Self::character(&api.view(), link);
        if let Some(line) = self.walk_in.lair_gate(&item.name, link, "due", cid) {
            if let Some(n) = line {
                api.log(n);
            }
            return true;
        }
        if !crate::walk_in::portal_beat(&item.name) {
            return false;
        }
        let gw = self
            .all_beats()
            .into_iter()
            .find(|b| b.name == item.name)
            .and_then(|b| {
                b.ons
                    .iter()
                    .find(|o| o.event == "bubble" && o.bubble.is_some())
                    .and_then(|o| o.bubble)
            });
        match self.walk_in.due_gate(&item.name, gw, link) {
            Some(n) => {
                api.log(n);
                true
            }
            None => false,
        }
    }

    /// portal_guard `_beat_tick` wrapper ("stay_bubble"): a due beat whose member has left the named bubble is dropped.
    fn stay_dropped(&mut self, item: &Queued, api: &mut InstanceApi<'_>) -> bool {
        let Some(beat) = self.all_beats().into_iter().find(|b| b.name == item.name) else {
            return false;
        };
        let Some(g) = beat.guard.as_ref() else {
            return false;
        };
        let link = Self::source_member(&api.view(), item.source);
        let here = link
            .and_then(|l| api.view().member(l))
            .and_then(|m| m.in_bubble.or(m.entered_bubble))
            .map(i64::from);
        let line = if self.portal_guard_on() {
            crate::portal_guard::stay_drop(&item.name, g, here)
        } else {
            None
        };
        // vault_spine GUARD ("only_in_bubble"): the same rule, its own log line
        let line = line.or_else(|| {
            self.sh
                .vault_spine_on
                .then(|| crate::vault_spine::only_in_bubble_drop(&item.name, g, here))
                .flatten()
        });
        match line {
            Some(mut n) => {
                if let Some(l) = link {
                    n = n.at(l);
                }
                api.log(n);
                true
            }
            None => false,
        }
    }

    /// The live member to take as "this link" for a beat (its source if still there, else the lowest member).
    fn source_member(view: &InstanceView<'_>, source: Option<LinkId>) -> Option<LinkId> {
        source
            .filter(|l| view.member(*l).is_some())
            .or_else(|| view.members().first().map(|m| m.link))
    }

    fn character(view: &InstanceView<'_>, link: Option<LinkId>) -> Option<i64> {
        link.and_then(|l| view.member(l))
            .map(|m| m.identity.character_id)
    }

    /// One beat goes out.
    fn fire(&mut self, item: Queued, api: &mut InstanceApi<'_>) {
        let now = api.now();
        let name = item.name.clone();
        let Some(beat) = self.all_beats().into_iter().find(|b| b.name == name) else {
            api.log(
                LogNote::new("ah_beat")
                    .s("beat", name)
                    .b("sent", false)
                    .s("reason", "the beat is no longer in the script"),
            );
            return;
        };
        let where_ = beat.where_();
        let view = api.view();
        let source = Self::source_member(&view, item.source);
        let present = |b: u8| {
            view.members()
                .iter()
                .any(|m| m.in_bubble.or(m.entered_bubble) == Some(b))
        };
        let repeat_n = item.why.repeat();
        if repeat_n > 0 {
            if let Some(w) = where_ {
                if !present(w) {
                    api.log(
                        LogNote::new("ah_beat")
                            .s("beat", name)
                            .j("fired_by", item.why.json())
                            .b("sent", false)
                            .s(
                                "reason",
                                format!(
                                    "nobody is in bubble {w} any more: the beat's repeat stops"
                                ),
                            ),
                    );
                    return;
                }
            }
        }
        let snapshot_bubble = source
            .and_then(|l| view.member(l))
            .and_then(|m| m.entered_bubble);
        let when = view.activity_time();
        self.fire_seq += 1;
        self.fired.insert(name.clone(), (now, self.fire_seq));
        self.beat_times.insert(name.clone(), when);
        self.bounty_beat(&name, source, api);
        let facts = self.facts(&api.view(), source, snapshot_bubble, when);
        let entries = self.beat_entries(&beat, repeat_n);
        if beat.recompile.is_some() && self.sh.settings.beat_rows_as_sent {
            self.beat_rows_sent.insert(name.clone(), entries.clone());
        }
        let (rows, problems) = self.resolve(&entries, &facts, &format!("ah_script[{name}]"), api);
        let (with_body, reset_only) = self.describe_rows(&name, entries.len(), &rows, &problems);
        // what later snapshots carry: the compiled rows stamped with this firing's time (as `_row_entries` rebuilds them), or
        // the rows as sent (ah_beat_rows_as_sent, F714)
        let standing = if self.beat_rows_sent.contains_key(&name) || entries == beat.rows {
            rows.clone()
        } else {
            self.resolve(&beat.rows, &facts, &format!("ah_script[{name}]"), api)
                .0
        };
        self.standing.insert(name.clone(), standing);
        let sent = !rows.is_empty() && !api.view().members().is_empty();
        if sent {
            api.broadcast_rows(rows.clone());
        }
        // "loot": the beat's reward table for "self" / "instance" / "bubble"
        if let Some(table) = &beat.loot {
            let mode = self.beat_loot_mode(beat.loot_to.as_deref());
            let targets = self.loot_targets(&api.view(), mode, where_, source);
            if mode != beat.loot_to.as_deref() && targets.len() > 1 {
                api.log(
                    LogNote::new("loot_share")
                        .s("what", "beat")
                        .s("loot_to", mode.unwrap_or(""))
                        .j("was", json!(beat.loot_to).to_string())
                        .j("where", json!(where_).to_string())
                        .l("characters", targets.clone())
                        .s(
                            "hint",
                            "SP4: a beat table without loot_to goes to every member (ah_loot_share beat)",
                        ),
                );
            }
            for cid in targets {
                crate::bus::post_loot(
                    api,
                    LootEvent {
                        character_id: cid,
                        source: LootSource::Table {
                            table: table.clone(),
                            beat: name.clone(),
                        },
                        nonce: None,
                        share: None,
                    },
                );
            }
        }
        // R203 "chain": the activity record for this link's character, then Lifetime 8 (the WorldServer's chain path)
        if let (Some(chain), Some(cid)) = (&beat.chain, Self::character(&api.view(), source)) {
            if let Some(activity) = chain.get("activity").and_then(json::int) {
                api.publish(WorldEvent::Content(ContentEvent::Chain {
                    character_id: cid,
                    activity,
                    seconds: chain.get("seconds").and_then(json::float).unwrap_or(2.0) as f32,
                    noend: json::truthy(chain.get("noend")),
                    beat: name.clone(),
                }));
                api.log(
                    LogNote::new("ah_chain")
                        .s("beat", name.clone())
                        .i("character_id", cid)
                        .i("activity", activity),
                );
            }
        }
        // XeniaDestiny W8 (R286) "transfer": the host orders a transfer (default members: this link)
        if let Some(t) = &beat.transfer {
            self.order_transfer(t, source, &json!({"beat": name}), "self", api);
        }
        if beat.mission_end {
            if let Some(cid) = Self::character(&api.view(), source) {
                api.publish(WorldEvent::Content(ContentEvent::MissionEnd {
                    character_id: cid,
                    beat: name.clone(),
                }));
            }
        }
        let mut note = LogNote::new("ah_beat")
            .s("beat", name.clone())
            .j("fired_by", item.why.json())
            .b("sent", sent)
            .i("activity_time", when as i64)
            .i("rows", rows.len() as i64);
        if !problems.is_empty() {
            note = note.s("problems", problems.join("; "));
        }
        if let Some(l) = &beat.loot {
            note = note.s("loot", l.clone());
        }
        if beat.mission_end {
            note = note.b("mission_end", true);
        }
        if !rows.is_empty() {
            note = note.j("with_body", with_body.to_string());
            note = note.j("reset_only", reset_only.to_string());
        }
        api.log(note);
        if let Some(r) = beat.repeat_ms {
            if where_.is_none_or(present_now(&api.view())) {
                // R135 (3): fire again in N s while the client stays in the beat's bubble; its chained "then" steps again
                self.queue.push(Queued {
                    due: now + r,
                    name: name.clone(),
                    why: Why::new("repeat")
                        .with("repeat", repeat_n + 1)
                        .with("bubble", where_.map_or(Value::Null, Value::from)),
                    source,
                });
                let chained = format!("{name}:then");
                self.fired.retain(|n, _| !n.starts_with(&chained));
            }
        }
        let characters: Vec<i64> = api
            .view()
            .members()
            .iter()
            .map(|m| m.identity.character_id)
            .collect();
        api.publish(WorldEvent::Content(ContentEvent::BeatFired {
            host_id: api.view().host_id(),
            beat: name.clone(),
            characters,
            extra: beat.extra.clone(),
        }));
        for ev in m4_complete_events(&name, beat.extra.as_deref(), &api.view()) {
            api.publish(ev);
        }
        api.raise_any(
            BEAT,
            Arc::new(BeatFired {
                name: name.clone(),
                source,
                bubble: where_,
                rows: Arc::new(rows),
            }),
        );
        self.script_event(Ev::Beat(&name), source, api);
    }

    /// B4b `_bounty_beat`: a beat that ends a patrol mission or a public event.
    fn bounty_beat(&self, name: &str, source: Option<LinkId>, api: &mut InstanceApi<'_>) {
        if !self.sh.settings.bounties {
            return;
        }
        let base = name.rsplit(':').next().unwrap_or(name);
        let kind = if base.starts_with("pm_") && base.ends_with("_done") {
            "patrol_mission"
        } else if base == "pe_done" || base == "pw_done" {
            "public_event"
        } else {
            return;
        };
        if let Some(cid) = Self::character(&api.view(), source) {
            let activity = api
                .view()
                .members()
                .iter()
                .find(|m| m.identity.character_id == cid)
                .map_or(self.sh.activity_index, |m| m.activity_index);
            api.publish(crate::bounty_post::post(
                cid,
                crate::bounty_post::activity_complete(
                    kind,
                    (activity >= 0).then_some(activity as i64),
                ),
                &self.sh.scenario,
            ));
            api.publish(WorldEvent::Content(ContentEvent::ActivityComplete {
                character_id: cid,
                kind: kind.into(),
                activity_index: self.sh.activity_index,
            }));
        }
    }

    /// `_loot_targets`: "self" (default) / "instance" / "bubble" -> characters.
    /// loot_share_x360 `beat_mode`: the loot_to a beat's table goes by - the beat's own when it names one, else (ah_loot_share
    /// on) the policy's "beat" ("instance" in the ship policy: every member is paid, SP4), else "self".
    fn beat_loot_mode<'a>(&self, own: Option<&'a str>) -> Option<&'a str> {
        if own.is_some_and(|m| !m.is_empty()) {
            return own;
        }
        match self.sh.settings.loot_share.as_ref().map(|p| p.beat) {
            Some(ShareScope::Instance) => Some("instance"),
            Some(ShareScope::Bubble) => Some("bubble"),
            Some(ShareScope::Killer) => Some("self"),
            None => own,
        }
    }

    fn loot_targets(
        &self,
        view: &InstanceView<'_>,
        mode: Option<&str>,
        where_: Option<u8>,
        source: Option<LinkId>,
    ) -> Vec<i64> {
        let mine: Vec<i64> = Self::character(view, source).into_iter().collect();
        let members = view.members();
        let chosen: Vec<i64> = match mode {
            Some("instance") => members.iter().map(|m| m.identity.character_id).collect(),
            Some("bubble") => match where_ {
                Some(w) => members
                    .iter()
                    .filter(|m| m.entered_bubble == Some(w) || Some(m.link) == source)
                    .map(|m| m.identity.character_id)
                    .collect(),
                None => members.iter().map(|m| m.identity.character_id).collect(),
            },
            _ => return mine,
        };
        let mut out = Vec::new();
        for c in chosen {
            if !out.contains(&c) {
                out.push(c);
            }
        }
        if out.is_empty() {
            mine
        } else {
            out
        }
    }

    /// `_order_transfer` of a beat / an encounter: {"bubble", "zone", "members": "self" | "all" | [character ids], "delay"}.
    fn order_transfer(
        &self,
        t: &Value,
        source: Option<LinkId>,
        why: &Value,
        default_members: &str,
        api: &mut InstanceApi<'_>,
    ) {
        let Some(bubble) = t
            .get("bubble")
            .and_then(json::int)
            .and_then(|b| u8::try_from(b).ok())
            .filter(|b| *b < 64)
        else {
            api.log(
                LogNote::new("ah_transfer_order")
                    .s("error", "no bubble")
                    .j("fired_by", why.to_string()),
            );
            return;
        };
        let zone = t.get("zone").and_then(json::u32_of);
        let view = api.view();
        let members = t.get("members").cloned().unwrap_or(json!(default_members));
        let targets = match &members {
            Value::String(s) if s == "all" => OrderTargets::All,
            Value::String(_) => OrderTargets::Links(source.into_iter().collect()),
            Value::Array(l) => {
                let ids: Vec<i64> = l.iter().filter_map(json::int).collect();
                OrderTargets::Links(
                    view.members()
                        .iter()
                        .filter(|m| {
                            ids.contains(&m.identity.character_id)
                                || ids.contains(&(m.index as i64))
                        })
                        .map(|m| m.link)
                        .collect(),
                )
            }
            _ => OrderTargets::Links(source.into_iter().collect()),
        };
        let delay_ms = json::ms(t.get("delay").and_then(json::float).unwrap_or(0.0));
        let given = api.order_transfer(TransferSpec {
            bubble,
            zone,
            targets,
            targeted: true,
            delay_ms,
            settle_ms: None,
        });
        api.log(
            LogNote::new("ah_transfer_order")
                .i("bubble", bubble as i64)
                .j("fired_by", why.to_string())
                .i("members", given.len() as i64),
        );
    }

    /// `_beat_entries`: the rows a beat sends now - its compiled rows; one past the last known generation after R133's
    /// re-entry (BT2-R2); drawn again when its squads "pick" (R135 (3)); on a repeat, each squad's generation one past the
    /// last one sent.
    fn beat_entries(&mut self, beat: &Beat, mut repeat_n: u32) -> Vec<Value> {
        let mut entries = beat.rows.clone();
        if self.replace_beats.remove(&beat.name) {
            for e in entries.iter_mut() {
                let Some(key) = squad_entry_key(e) else {
                    continue;
                };
                let Some(gk) = gen_key(e) else { continue };
                let cur = e["value"][&gk].as_i64().unwrap_or(0);
                let generation = cur.max(self.known_generation(&key)) + 1;
                e["value"][&gk] = json!(generation);
                if let Some(p) = self.placed.get_mut(&key) {
                    p.generation = generation;
                    p.cleared = false;
                }
            }
        }
        if let (Some(rc), Some(sd)) = (&beat.recompile, self.sh.sandbox.clone()) {
            let gens: BTreeMap<SlotKey, i64> = self
                .orders
                .squads
                .iter()
                .filter_map(|(k, o)| o.generation.map(|g| (*k, g + 1)))
                .collect();
            let section = rc
                .form
                .as_ref()
                .and_then(|f| sandbox::form_section(&sd.doc, f, &self.sh.scenario, rc.bubble));
            let slots = self.sh.slots.bubble(rc.bubble as i32);
            let source = match &section {
                Some(s) => SectionSource::Given(s),
                None => SectionSource::Bubble,
            };
            let fresh = sandbox::placement_rows(
                &sd,
                self.sh.settings.unit_budget,
                &self.sh.scenario,
                rc.bubble,
                &slots,
                &gens,
                source,
                &mut self.rng,
            );
            let mut out: Vec<Value> = entries.into_iter().take(rc.extra).collect();
            out.extend(fresh.rows);
            entries = out;
            for (k, p) in self.placed.iter_mut() {
                if p.bubble == rc.bubble
                    && !fresh.placed.contains_key(k)
                    && (p.source.starts_with("sandbox") || p.source.starts_with("form"))
                {
                    p.cleared = true;
                }
            }
            for k in &fresh.order {
                self.note_placed(*k);
            }
            for (k, mut p) in fresh.placed {
                self.note_placed(k);
                let src = self
                    .placed
                    .get(&k)
                    .map(|o| o.source.clone())
                    .filter(|s| !s.is_empty());
                p.source = src.unwrap_or_else(|| "sandbox".into());
                p.cleared = false;
                self.placed.insert(k, p);
            }
            repeat_n = 0;
        }
        if repeat_n == 0 {
            return entries;
        }
        for e in entries.iter_mut() {
            if let (Some(key), Some(gk)) = (squad_entry_key(e), gen_key(e)) {
                let last = self.orders.squads.get(&key).and_then(|o| o.generation);
                let base = last.unwrap_or_else(|| e["value"][&gk].as_i64().unwrap_or(0));
                e["value"][&gk] = json!(base + 1);
            } else if e.get("builder").and_then(Value::as_str) == Some("squad") {
                if let Some(key) = e.get("slot").and_then(slot_key) {
                    let last = self.orders.squads.get(&key).and_then(|o| o.generation);
                    let base =
                        last.unwrap_or_else(|| e["args"]["generation"].as_i64().unwrap_or(1));
                    if !e["args"].is_object() {
                        e["args"] = json!({});
                    }
                    e["args"]["generation"] = json!(base + 1);
                }
            }
        }
        entries
    }

    /// `_run_beat`: rows made at run time, sent as a beat after `delay`; the same name replaces the earlier one.
    pub fn run_beat(&mut self, rb: &RunBeat, source: Option<LinkId>, now: Millis) {
        let mut v =
            json!({"name": rb.name, "on": {"event": "run_time"}, "once": false, "rows": rb.rows});
        if let (Some(extra), Some(o)) = (&rb.extra, v.as_object_mut()) {
            for (k, x) in extra {
                o.insert(k.clone(), x.clone());
            }
        }
        if let Some(see) = &rb.see {
            v["see"] = json!(see);
        }
        let beat = Arc::new(Beat::from_json(&v));
        match self.run_time.iter_mut().find(|b| b.name == rb.name) {
            Some(slot) => *slot = beat,
            None => self.run_time.push(beat),
        }
        self.fired.remove(&rb.name);
        self.queue.retain(|q| q.name != rb.name);
        self.queue.push(Queued {
            due: now + rb.delay_ms,
            name: rb.name.clone(),
            why: Why::from_text(&rb.why),
            source,
        });
    }

    /// pvp_match_x360 `_clear_old_beats`: extra_beats / beats_fired / beat_queue / row_times of these beats.
    pub fn drop_beats(&mut self, names: &[String]) {
        for n in names {
            self.run_time.retain(|b| &b.name != n);
            self.fired.remove(n);
            self.queue.retain(|q| &q.name != n);
            self.standing.remove(n);
            self.beat_rows_sent.remove(n);
        }
    }

    // ---- sandbox placements ----

    /// `_respawn_policy` + `_sandbox_loss`: a placed squad lost a unit (wiped: its last).
    fn sandbox_loss(
        &mut self,
        key: SlotKey,
        wiped: bool,
        source: LinkId,
        api: &mut InstanceApi<'_>,
    ) {
        let Some(info) = self.placed.get(&key).cloned() else {
            return;
        };
        if info.cleared
            || info.respawn == Some(sandbox::OwnRespawn::Never)
            || self.respawn_switch == Some(false)
        {
            return;
        }
        if wiped && !self.confirming && self.confirm_wanted(&key, &info) {
            // F834 / live sp5-ref3: a squad under an AI objective task reads alive 0 for ~3 s and is back; the respawn waits
            let gen = self.sense_gen.get(&key).copied();
            self.confirm.insert(key, (api.now(), gen, source));
            let due = self
                .confirm
                .values()
                .map(|c| c.0)
                .min()
                .unwrap_or(api.now())
                + CONFIRM_MS;
            api.schedule_at(CONFIRM_TIMER, due);
            return;
        }
        let mut policy = self.sh.sandbox.as_ref().and_then(|sd| {
            let p = sandbox::respawn_policy(&sd.doc, &self.sh.scenario, info.bubble);
            sandbox::squad_respawn(&sd.doc, &self.sh.scenario, &key, p)
        });
        if let Some(sandbox::OwnRespawn::Policy(p)) = info.respawn {
            policy = Some(p);
        }
        if policy.is_none() && self.respawn_switch == Some(true) {
            policy = Some(sandbox::Respawn {
                after_wipe: true,
                seconds: 60.0,
            });
        }
        if let Some((adds, secs)) = &self.raid_phase {
            // RAID2-S raid_respawn: in a raid phase only its adds respawn, while the boss lives; nothing else
            policy = (!self.raid_done && adds.contains(&key)).then_some(sandbox::Respawn {
                after_wipe: true,
                seconds: *secs,
            });
        }
        let Some(policy) = policy else { return };
        if policy.after_wipe && !wiped {
            return;
        }
        let generation = self
            .orders
            .squads
            .get(&key)
            .and_then(|o| o.generation)
            .unwrap_or(info.generation)
            + 1;
        let slots = self.sh.slots.bubble(info.bubble as i32);
        let (row, problems) = sandbox::squad_row(&key, &info, generation, &slots);
        if let Some(p) = self.placed.get_mut(&key) {
            p.generation = generation;
        }
        let after = if policy.after_wipe { "wipe" } else { "kill" };
        self.run_beat(
            &RunBeat {
                name: format!("place:{}", key_text(&key)),
                rows: vec![row],
                delay_ms: json::ms(policy.seconds),
                why: json!({"event": "respawn", "slot": key_text(&key), "after": after,
                            "seconds": policy.seconds})
                .to_string(),
                see: Some(format!(
                    "squad {} placed again (generation {generation})",
                    key_text(&key)
                )),
                extra: None,
            },
            Some(source),
            api.now(),
        );
        let mut n = LogNote::new("sandbox_respawn")
            .s("slot", key_text(&key))
            .s("after", after)
            .i("seconds_ms", json::ms(policy.seconds) as i64)
            .i("generation", generation)
            .i("bubble", info.bubble);
        if !problems.is_empty() {
            n = n.s("problems", problems.join("; "));
        }
        api.log(n);
    }

    /// `squad_objectives.place`: the objective rows (beat `sqobj:obj:<objective>`), then each squad on its objective and task
    /// with a new generation (one past the host's last order and the placement), as the run-time beat `place:<slot>`.
    fn place_squads(
        &mut self,
        p: &PlaceSquads,
        source: Option<LinkId>,
        now: Millis,
        api: &mut InstanceApi<'_>,
    ) {
        for (obj, row) in &p.objectives {
            self.run_beat(
                &RunBeat {
                    name: format!("sqobj:obj:{obj}"),
                    rows: vec![row.clone()],
                    delay_ms: 0,
                    why: json!({"event": "squad_objective", "source": p.source, "objective": obj})
                        .to_string(),
                    see: Some(format!("SP5: AI objective {obj} for {}", p.source)),
                    extra: None,
                },
                source,
                now,
            );
        }
        let sh = self.sh.clone();
        let slots = sh.slots.bubble(p.bubble as i32);
        let mut placed_log = Vec::new();
        for sp in &p.squads {
            let (key, cells, entry) = (&sp.key, &sp.cells, &sp.entry);
            let before = self.placed.get(key).map_or(0, |x| x.generation);
            let ordered = self
                .orders
                .squads
                .get(key)
                .and_then(|o| o.generation)
                .unwrap_or(0);
            let generation = ordered.max(before) + 1;
            let info = Placed {
                counts: cells.clone(),
                entry: entry.clone(),
                generation,
                bubble: p.bubble as i64,
                cleared: false,
                source: p.source.clone(),
                respawn: sp.respawn,
            };
            let (row, problems) = sandbox::squad_row(key, &info, generation, &slots);
            self.note_placed(*key);
            self.placed.insert(*key, info);
            self.run_beat(
                &RunBeat {
                    name: format!("place:{}", key_text(key)),
                    rows: vec![row],
                    delay_ms: 0,
                    why: json!({"event": "squad_objective", "source": p.source}).to_string(),
                    see: Some(format!(
                        "SP5: {} squad {} (generation {generation}){}",
                        p.source,
                        key_text(key),
                        if problems.is_empty() {
                            String::new()
                        } else {
                            format!("; {}", problems.join("; "))
                        }
                    )),
                    extra: None,
                },
                source,
                now,
            );
            placed_log.push(format!("{}x{:?}@{generation}", key_text(key), cells));
        }
        api.log(
            LogNote::new("squad_objective")
                .s("placed", placed_log.join(", "))
                .i("bubble", p.bubble as i64)
                .s("source", p.source.clone()),
        );
    }

    /// CROTA-E2 `EngineEnv.retask`: the task change as a run-time beat without the reset bit; the placement's entry follows it.
    fn retask(&mut self, r: &crate::bus::Retask, source: Option<LinkId>, now: Millis) {
        let otext = key_text(&r.objective);
        if let Some(p) = self.placed.get_mut(&r.key) {
            p.entry.insert("objective".into(), json!(otext));
            p.entry.insert("task".into(), json!(r.task));
            p.entry.insert("i54".into(), json!(r.i54));
        }
        let k = r.key;
        let o = r.objective;
        let row = json!({"slot": {"bundle": format!("{:08X}", k.bundle), "type": k.kind, "index": k.index},
                         "auth": format!("{:08X}", crate::rows::SQUAD_AUTH), "has_sense": true, "reset": false,
                         "value": {"92": 0, "93": 0, "0": {"0": o.bundle, "4": o.kind, "6": o.index}, "84": r.i54, "88": r.task, "76": 1}});
        self.run_beat(
            &RunBeat {
                name: format!("retask:{}", key_text(&k)),
                rows: vec![row],
                delay_ms: 0,
                why: r.why.clone(),
                see: Some(format!(
                    "CROTA-E2: squad {} to task {} of {otext} (no reset bit)",
                    key_text(&k),
                    r.task
                )),
                extra: None,
            },
            source,
            now,
        );
    }

    /// CROTA-E2 `EngineEnv.pause`: the bubble's own placements remembered and taken back (the clear form), the event's kept.
    fn pause_bubble(&mut self, p: &crate::bus::PauseBubble, source: Option<LinkId>, now: Millis) {
        let saved: Vec<(SlotKey, sandbox::Placed)> = self
            .placed
            .iter()
            .filter(|(k, i)| i.bubble == p.bubble as i64 && !i.cleared && k.kind == 1)
            .map(|(k, i)| (*k, i.clone()))
            .collect();
        let clear: Vec<SlotKey> = saved
            .iter()
            .map(|(k, _)| *k)
            .filter(|k| !p.keep.contains(k))
            .collect();
        self.paused.insert(p.tag.clone(), saved);
        if !clear.is_empty() {
            self.clear_keys(
                p.bubble,
                &clear,
                &json!({"event": "moon_infiltrate", "pause": true, "tag": p.tag}).to_string(),
                source,
                now,
            );
        }
    }

    /// CROTA-E2 `EngineEnv.restore`
    fn restore_bubble(
        &mut self,
        r: &crate::bus::RestoreBubble,
        source: Option<LinkId>,
        shared: bool,
        now: Millis,
    ) {
        let Some(saved) = self.paused.remove(&r.tag) else {
            return;
        };
        if !r.present {
            match source {
                Some(l) => {
                    self.left_cleared(l, shared).insert(r.bubble);
                }
                None => {
                    self.left_cleared_instance.insert(r.bubble);
                }
            }
            return;
        }
        let sh = self.sh.clone();
        let slots = sh.slots.bubble(r.bubble as i32);
        let mut saved = saved;
        saved.sort_by_key(|(k, _)| key_text(k));
        for (key, info) in saved {
            let generation = self.known_generation(&key) + 1;
            let placed = sandbox::Placed {
                generation,
                bubble: r.bubble as i64,
                cleared: false,
                ..info
            };
            let (row, problems) = sandbox::squad_row(&key, &placed, generation, &slots);
            self.note_placed(key);
            self.placed.insert(key, placed);
            self.run_beat(
                &RunBeat {
                    name: format!("place:{}", key_text(&key)),
                    rows: vec![row],
                    delay_ms: 0,
                    why: json!({"event": "moon_infiltrate", "restore": true, "tag": r.tag})
                        .to_string(),
                    see: Some(format!(
                        "CROTA-E2: squad {} back after the event (generation {generation}){}",
                        key_text(&key),
                        if problems.is_empty() {
                            String::new()
                        } else {
                            format!("; {}", problems.join("; "))
                        }
                    )),
                    extra: None,
                },
                source,
                now,
            );
        }
    }

    /// m4_earth `unit_note`: a squad / actor Sense change on `ch.link`: that link's state, the lost-units baseline of its generation,
    /// since when it reports 0 alive, whether its console holds the bubble.
    fn unit_note(&mut self, ch: &SenseChange, api: &mut InstanceApi<'_>) {
        let now = api.now();
        let view = api.view();
        let holder = view.holder(ch.bubble.unwrap_or(64));
        let auth = holder.is_none() || holder == view.member(ch.link).map(|m| m.identity.machine);
        let after = ch.after.clone();
        let lost = after.get(&CLEAR_LOST).copied().unwrap_or(0.0);
        let raw_has_lost = ch.raw.get(0x18).is_some();
        let by = self.units.entry(ch.key).or_default();
        let (mut base, mut zero) = (0.0, None);
        if let Some(prev) = by.get(&ch.link) {
            base = prev.base;
            if prev.v.get(&0) != after.get(&0) {
                base = if raw_has_lost { 0.0 } else { lost };
            } else if lost < base {
                base = 0.0;
            } else if prev.zero.is_some() {
                zero = prev.zero;
            }
        }
        match after.get(&0xC) {
            Some(a) if *a > 0.0 => zero = None,
            _ => zero = Some(zero.unwrap_or(now)),
        }
        let h = self.heard.entry(ch.key.bundle).or_insert(now);
        *h = (*h).max(now);
        by.insert(
            ch.link,
            UnitEntry {
                v: after,
                t: now,
                base,
                zero,
                auth,
            },
        );
        if self.has_cleared() && !api.is_scheduled(CLEARED_TIMER) {
            api.schedule_in(CLEARED_TIMER, 1_000);
        }
    }

    fn has_cleared(&self) -> bool {
        self.all_beats()
            .iter()
            .any(|b| b.ons.iter().any(|o| o.event == "cleared"))
    }

    /// `pick_entry`: the newest informative report of the bubble's authority, else the newest informative one.
    fn pick_entry(&self, key: &SlotKey) -> Option<UnitEntry> {
        let by = self.units.get(key)?;
        let good: Vec<&UnitEntry> = by.values().filter(|e| e.informative()).collect();
        let auth: Vec<&&UnitEntry> = good.iter().filter(|e| e.auth).collect();
        if !auth.is_empty() {
            return auth.iter().max_by_key(|e| e.t).map(|e| (**e).clone());
        }
        good.iter().max_by_key(|e| e.t).map(|e| (*e).clone())
    }

    /// `_silent_long`: `soft` has passed since `since` and the client kept reporting this bundle that long.
    fn silent_long(&self, key: &SlotKey, since: Millis, now: Millis, soft: Millis) -> bool {
        let heard = self.heard.get(&key.bundle).copied();
        now.saturating_sub(since) >= soft && heard.is_some_and(|h| h >= since + soft)
    }

    /// `slot_state` -> (gone, alive)
    fn slot_state(
        &self,
        key: &SlotKey,
        e: Option<&UnitEntry>,
        now: Millis,
        t_ref: Millis,
        soft: Millis,
    ) -> (bool, i64) {
        if key.kind == 2 {
            return match e {
                None => {
                    let g = self.silent_long(key, t_ref, now, soft);
                    (g, if g { 0 } else { 1 })
                }
                Some(e) => {
                    let dead = e.v.get(&0x30).is_some_and(|v| *v == 1.0);
                    (dead, if dead { 0 } else { 1 })
                }
            };
        }
        let total = self.orders.squads.get(key).and_then(|o| o.total);
        let Some(e) = e else {
            let g = self.silent_long(key, t_ref, now, soft);
            return (g, if g { 0 } else { total.unwrap_or(1).max(1) });
        };
        let lost = e.lost() as i64;
        if total.is_some_and(|t| t > 0 && lost >= t) {
            return (true, 0);
        }
        let alive = e.v.get(&0xC).copied().unwrap_or(0.0) as i64;
        if alive > 0 {
            return (false, alive);
        }
        let since = e.zero.unwrap_or(e.t);
        if self.silent_long(key, since.max(t_ref), now, soft) {
            return (true, 0);
        }
        (
            false,
            match total {
                Some(t) if t > 0 => (t - lost).max(1),
                _ => 1,
            },
        )
    }

    /// `cleared_scan`: the `cleared` events (and `absent`) whose condition holds, matched through script_match (gates, once,
    /// delay; a queued safety net moves up). Rescheduled every second while one is armed.
    fn cleared_scan(&mut self, api: &mut InstanceApi<'_>) {
        let now = api.now();
        let mut armed = 0;
        let beats = self.all_beats();
        for beat in beats.iter() {
            if beat.name.is_empty() || !beat.enabled {
                continue;
            }
            for (i, on) in beat.ons.iter().enumerate() {
                if on.event != "cleared" {
                    continue;
                }
                let after: Vec<String> = json::names(on.raw.get("after"));
                if after.iter().any(|a| !self.fired.contains_key(a)) {
                    continue;
                }
                let mut t_ref = after
                    .iter()
                    .filter_map(|a| self.fired.get(a))
                    .map(|f| f.0)
                    .max()
                    .unwrap_or(0);
                if !beat.once {
                    if let Some(f) = self.fired.get(&beat.name) {
                        t_ref = t_ref.max(f.0);
                    }
                }
                let ck = (beat.name.clone(), i);
                if self.clear_done.get(&ck) == Some(&t_ref)
                    || (beat.once && self.fired.contains_key(&beat.name))
                {
                    continue;
                }
                let delay = on
                    .delay_ms
                    .or(beat.delay_ms)
                    .unwrap_or(self.sh.settings.beat_delay_ms);
                if self
                    .queue
                    .iter()
                    .any(|q| q.name == beat.name && q.due <= now + delay)
                {
                    continue;
                }
                armed += 1;
                let min_after = json::ms(
                    on.raw
                        .get("min_after")
                        .and_then(json::float)
                        .unwrap_or(12.0),
                );
                if now < t_ref + min_after {
                    continue;
                }
                let squads: Vec<SlotKey> = on
                    .raw
                    .get("squads")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(slot_key)
                    .collect();
                let source = api.view().members().first().map(|m| m.link);
                if on.raw.get("mode").and_then(Value::as_str) == Some("absent") {
                    let hold = json::ms(on.raw.get("for").and_then(json::float).unwrap_or(45.0));
                    let Some(key) = squads.first().copied() else {
                        continue;
                    };
                    let e = self.pick_entry(&key);
                    let absent = e.as_ref().is_some_and(|e| {
                        key.kind == 1
                            && e.v.contains_key(&0)
                            && e.v.get(&0xC).copied().unwrap_or(0.0) <= 0.0
                            && e.lost() <= 0.0
                            && self.silent_long(&key, e.zero.unwrap_or(e.t), now, hold)
                    });
                    if !absent {
                        continue;
                    }
                    self.clear_done.insert(ck, t_ref);
                    api.log(
                        LogNote::new("m4_cleared")
                            .s("beat", beat.name.clone())
                            .s("absent", key_text(&key)),
                    );
                    self.script_match(
                        beat,
                        on,
                        &i.to_string(),
                        None,
                        &Ev::Cleared,
                        now,
                        source,
                        api,
                    );
                    continue;
                }
                let soft = json::ms(on.raw.get("soft").and_then(json::float).unwrap_or(15.0));
                let (mut gone, mut alive) = (0, 0);
                for k in &squads {
                    let e = self.pick_entry(k);
                    let (g, a) = self.slot_state(k, e.as_ref(), now, t_ref, soft);
                    gone += g as i64;
                    alive += a;
                }
                if alive > on.raw.get("at_most").and_then(json::int).unwrap_or(0) {
                    self.clear_since.remove(&ck);
                    continue;
                }
                let first = *self.clear_since.entry(ck.clone()).or_insert(now);
                if now.saturating_sub(first)
                    < json::ms(on.raw.get("quiet").and_then(json::float).unwrap_or(3.0))
                {
                    continue;
                }
                self.clear_done.insert(ck.clone(), t_ref);
                self.clear_since.remove(&ck);
                api.log(
                    LogNote::new("m4_cleared")
                        .s("beat", beat.name.clone())
                        .i("alive", alive)
                        .i("gone", gone)
                        .i("slots", squads.len() as i64),
                );
                self.script_match(
                    beat,
                    on,
                    &i.to_string(),
                    None,
                    &Ev::Cleared,
                    now,
                    source,
                    api,
                );
            }
        }
        if armed > 0 {
            api.schedule_in(CLEARED_TIMER, 1_000);
        }
    }

    /// m4_earth `team_note`: an incident on `link` updates the down set. -> (death, all_down, solo)
    fn team_update(
        &mut self,
        link: LinkId,
        live: &[LinkId],
        record: &[u16],
        names: &[String],
        api: &mut InstanceApi<'_>,
    ) -> (bool, bool, bool) {
        let has = |n: &str| names.iter().any(|x| x == n);
        let death = has("player_death") || record.contains(&750);
        let up = !death
            && (has("player_respawn")
                || has("player_spawn")
                || has("player_first_spawn")
                || record.iter().any(|v| [77, 214, 721, 1277].contains(v)));
        if live.len() <= 1 {
            return (death, true, true);
        }
        self.team_down.retain(|l| live.contains(l));
        let was = self.team_down.contains(&link);
        if death {
            self.team_down.insert(link);
        } else if up {
            self.team_down.remove(&link);
        }
        let all_down = live.iter().all(|l| self.team_down.contains(l));
        if death || (up && was) {
            api.log(
                LogNote::new("m4_team")
                    .b("death", death)
                    .b("up", up)
                    .l("down", self.team_down.iter().map(|l| l.0 as i64).collect())
                    .i("live", live.len() as i64)
                    .b("all_down", all_down),
            );
        }
        (death, all_down, false)
    }

    /// `_confirm_wanted`: a placed squad with an objective and a task that a registered predicate accepts (cosmo_roam's
    /// area_tasks: a squad listed for this scenario).
    fn confirm_wanted(&self, key: &SlotKey, info: &Placed) -> bool {
        if info.cleared
            || !json::truthy(info.entry.get("objective"))
            || info.entry.get("task").is_none_or(Value::is_null)
        {
            return false;
        }
        let Some(at) = self
            .sh
            .sandbox
            .as_ref()
            .and_then(|sd| sd.doc.get(sandbox::COSMO_MARK))
            .and_then(|m| m.get("area_tasks"))
            .and_then(|a| a.get(sandbox::base_name(&self.sh.scenario)))
            .and_then(Value::as_object)
        else {
            return false;
        };
        let text = key_text(key);
        at.values().any(|squads| squads.get(&text).is_some())
    }

    /// `confirm_due`: a deferred wipe whose confirm_s is over is the host's own respawn when the squad still shows 0 alive under
    /// the same generation; back -> nothing (logged).
    fn confirm_due(&mut self, api: &mut InstanceApi<'_>) {
        let now = api.now();
        let due: Vec<SlotKey> = self
            .confirm
            .iter()
            .filter(|(_, c)| now.saturating_sub(c.0) >= CONFIRM_MS)
            .map(|(k, _)| *k)
            .collect();
        for key in due {
            let Some((_, gen, link)) = self.confirm.remove(&key) else {
                continue;
            };
            let alive = self.sense_alive.get(&key).copied();
            let still = alive == Some(0)
                && gen.is_none_or(|g| self.sense_gen.get(&key) == Some(&g))
                && self.placed.get(&key).is_some_and(|p| !p.cleared);
            if still {
                self.confirming = true;
                self.sandbox_loss(key, true, link, api);
                self.confirming = false;
            } else {
                let mut n = LogNote::new("squad_objective").s("transient_wipe", key_text(&key)).s(
                    "hint",
                    "F834: alive 0 under an AI objective came back within confirm_s: no respawn (the living units are kept)",
                );
                if let Some(a) = alive {
                    n = n.i("alive", a);
                }
                api.log(n);
            }
        }
        match self.confirm.values().map(|c| c.0).min() {
            Some(t) => api.schedule_at(CONFIRM_TIMER, t + CONFIRM_MS),
            None => api.cancel(CONFIRM_TIMER),
        }
    }

    /// `_clear_keys`: the clear form for these placed squads (a new generation, counts 0), each as the run-time beat
    /// `place:<slot>`.
    /// X9: a slot placed for the first time takes the next rank (an update keeps its rank, as a Python dict key does).
    fn note_placed(&mut self, k: SlotKey) {
        let n = self.placed_rank.len() as u64;
        self.placed_rank.entry(k).or_insert(n);
    }

    /// X9: keys in the Python's `self.placed` dict order (first placement first): the take-backs that iterate
    /// `self.placed.items()` (R133 walk-out, DC2-7 gone, the placement cap) clear in that order, one beat each.
    fn in_placed_order(&self, keys: &mut [SlotKey]) {
        keys.sort_by_key(|k| (self.placed_rank.get(k).copied().unwrap_or(u64::MAX), *k));
    }

    fn clear_keys(
        &mut self,
        bubble: u8,
        keys: &[SlotKey],
        why: &str,
        source: Option<LinkId>,
        now: Millis,
    ) -> usize {
        let sh = self.sh.clone();
        let slots = sh.slots.bubble(bubble as i32);
        let mut n = 0;
        for key in keys {
            let Some(info) = self.placed.get(key).cloned() else {
                continue;
            };
            let generation = self
                .orders
                .squads
                .get(key)
                .and_then(|o| o.generation)
                .filter(|g| *g != 0)
                .unwrap_or(info.generation)
                + 1;
            let row = sandbox::clear_row(key, &info, generation, &slots);
            if let Some(p) = self.placed.get_mut(key) {
                p.cleared = true;
                p.generation = generation;
            }
            self.run_beat(
                &RunBeat {
                    name: format!("place:{}", key_text(key)),
                    rows: vec![row],
                    delay_ms: 0,
                    why: why.to_string(),
                    see: Some(format!(
                        "squad {} cleared (generation {generation}, wanted counts 0, removal 0)",
                        key_text(key)
                    )),
                    extra: None,
                },
                source,
                now,
            );
            n += 1;
        }
        n
    }

    fn leave_policy(&self, bubble: u8) -> String {
        sandbox::leave_policy(
            self.sh.sandbox.as_ref().map(|s| &s.doc),
            &self.sh.scenario,
            bubble as i64,
            &self.sh.settings.on_leave,
        )
    }

    /// `_note_in_bubble` + `_leave_tick` (R133): the placed bubbles the client is not in are left; their placements are
    /// taken back unless another member is there (the last member to leave takes them back).
    fn note_in_bubble(&mut self, link: LinkId, bubble: u8, api: &mut InstanceApi<'_>) {
        self.snapshot_draws
            .retain(|b, _| *b == bubble || !api.view().members_in(*b).is_empty());
        let held_only = self.sh.settings.on_leave_held_only;
        let granted = self.granted.get(&link).cloned().unwrap_or_default();
        let leaving: BTreeSet<u8> = self
            .placed
            .values()
            .filter(|p| !p.cleared && p.bubble >= 0 && p.bubble != bubble as i64)
            .filter_map(|p| u8::try_from(p.bubble).ok())
            .filter(|b| !held_only || granted.contains(b))
            .collect();
        let shared = api.view().config().mode == frontier_instance::Mode::Shared;
        for b in leaving {
            if self.leave_policy(b) != "clear" {
                continue;
            }
            let keys: Vec<SlotKey> = self
                .placed
                .iter()
                .filter(|(_, p)| p.bubble == b as i64 && !p.cleared)
                .map(|(k, _)| *k)
                .collect();
            if keys.is_empty() {
                continue;
            }
            let others: Vec<LinkId> = api
                .view()
                .members_in(b)
                .into_iter()
                .filter(|l| *l != link)
                .collect();
            if !others.is_empty() {
                api.log(
                    LogNote::new("ah_on_leave")
                        .i("bubble", b as i64)
                        .i("cleared", 0)
                        .b("skipped", true)
                        .i("now_in", bubble as i64),
                );
                continue;
            }
            let mut keys = keys;
            self.in_placed_order(&mut keys);
            let n = self.clear_keys(
                b,
                &keys,
                &json!({"event": "left", "bubble": b}).to_string(),
                Some(link),
                api.now(),
            );
            self.left_cleared(link, shared).insert(b);
            api.log(
                LogNote::new("ah_on_leave")
                    .i("bubble", b as i64)
                    .i("cleared", n as i64)
                    .i("now_in", bubble as i64),
            );
        }
        self.placement_cap(link, bubble, shared, api);
    }

    /// `ah_placement_cap`: also take back the bubbles left longest ago (most squads first) while more squads than that are placed.
    fn placement_cap(&mut self, link: LinkId, here: u8, shared: bool, api: &mut InstanceApi<'_>) {
        let cap = self.sh.settings.placement_cap;
        if cap == 0 {
            return;
        }
        for _ in 0..64 {
            let mut live: BTreeMap<u8, Vec<SlotKey>> = BTreeMap::new();
            for (k, p) in &self.placed {
                if let (false, Ok(b)) = (p.cleared, u8::try_from(p.bubble)) {
                    live.entry(b).or_default().push(*k);
                }
            }
            if live.values().map(Vec::len).sum::<usize>() <= cap {
                return;
            }
            let Some((b, keys)) = live
                .iter()
                .filter(|(b, _)| **b != here && api.view().members_in(**b).is_empty())
                .max_by_key(|(b, k)| (k.len(), std::cmp::Reverse(**b)))
                .map(|(b, k)| (*b, k.clone()))
            else {
                return;
            };
            let mut keys = keys;
            self.in_placed_order(&mut keys);
            let n = self.clear_keys(
                b,
                &keys,
                &json!({"event": "cap", "cap": cap}).to_string(),
                Some(link),
                api.now(),
            );
            self.left_cleared(link, shared).insert(b);
            api.log(
                LogNote::new("ah_on_leave")
                    .i("bubble", b as i64)
                    .i("cleared", n as i64)
                    .i("cap", cap as i64),
            );
        }
    }

    /// DC2-7 `_gone_take_back`: the gone member was the last one in these bubbles.
    /// The lines carry the Python's fields (member_index, after = the leave's reason, hint; Y1).
    fn gone_take_back(
        &mut self,
        link: LinkId,
        emptied: &[u8],
        index: u8,
        after: &str,
        api: &mut InstanceApi<'_>,
    ) {
        if !(self.sh.settings.shared_replace && self.sh.settings.replace_new_generation) {
            api.log(
                LogNote::new("ah_gone_take_back")
                    .b("skipped", true)
                    .i("member_index", i64::from(index))
                    .s(
                        "hint",
                        "DC2-7 needs ah_shared_replace and ah_replace_new_generation (bt2)",
                    ),
            );
            return;
        }
        for b in emptied {
            if self.leave_policy(*b) != "clear" {
                continue;
            }
            let keys: Vec<SlotKey> = self
                .placed
                .iter()
                .filter(|(_, p)| p.bubble == *b as i64 && !p.cleared)
                .map(|(k, _)| *k)
                .collect();
            if keys.is_empty() {
                continue;
            }
            let mut keys = keys;
            self.in_placed_order(&mut keys);
            let n = self.clear_keys(
                *b,
                &keys,
                &json!({"event": "gone", "bubble": b}).to_string(),
                None,
                api.now(),
            );
            self.left_cleared_instance.insert(*b);
            let _ = link;
            api.log(
                LogNote::new("ah_gone_take_back")
                    .i("bubble", *b as i64)
                    .i("cleared", n as i64)
                    .i("member_index", i64::from(index))
                    .s("after", after.to_string())
                    .b("unverified", true)
                    .s("hint", "DC2-7: the leaver was the last member in this bubble: its placements taken back (R133) and placed afresh at the next member's entry"),
            );
        }
    }

    /// `_sandbox_snapshot_rows`: the bubble section marked "in_snapshot" (the live host's start form), resolved for the snapshot.
    fn in_snapshot_rows(
        &mut self,
        view: &InstanceView<'_>,
        link: LinkId,
        bubble: u8,
        rows: &mut Vec<SensorRow>,
    ) {
        let Some(sd) = self.sh.sandbox.clone() else {
            return;
        };
        let section = sandbox::bubble_section(&sd.doc, &self.sh.scenario, bubble as i64);
        if !json::truthy(section.get("in_snapshot")) {
            return;
        }
        let seed = match self.snapshot_draws.get(&bubble) {
            Some(s) => *s,
            None => {
                let s = self.rng.next_u64();
                self.snapshot_draws.insert(bubble, s);
                s
            }
        };
        let slots = self.sh.slots.bubble(bubble as i32);
        let p = sandbox::placement_rows(
            &sd,
            self.sh.settings.unit_budget,
            &self.sh.scenario,
            bubble as i64,
            &slots,
            &BTreeMap::new(),
            SectionSource::Given(&section),
            &mut Rng::new(seed),
        );
        for k in &p.order {
            self.note_placed(*k);
        }
        for (k, mut info) in p.placed {
            info.source = "sandbox snapshot".into();
            self.note_placed(k);
            self.placed.entry(k).or_insert(info);
        }
        let facts = self.facts(view, Some(link), Some(bubble), view.activity_time());
        let ctx = RowCtx {
            slots: &self.sh.slots,
            facts: &facts,
            lifetime_flag: self.sh.settings.lifetime_flag,
            marker_sub: self.sh.settings.marker_sub,
            images: self.sh.m5_images.as_deref(),
            marker_kind: self.sh.m5_kind.as_ref(),
        };
        for e in &p.rows {
            if let Ok(r) = resolve_row(e, &ctx) {
                lay_row(rows, r);
            }
        }
    }

    fn command(&mut self, name: &str, args: &[String], api: &mut InstanceApi<'_>) {
        match name {
            "raid_phase" => {
                let secs = args
                    .first()
                    .and_then(|a| a.parse::<f64>().ok())
                    .unwrap_or(15.0);
                let adds: BTreeSet<SlotKey> = args
                    .iter()
                    .skip(1)
                    .filter_map(|a| slot_key(&json!(a)))
                    .collect();
                api.log(
                    LogNote::new("sandbox_result")
                        .s("cmd", "raid_phase")
                        .i("adds", adds.len() as i64)
                        .s("respawn_s", format!("{secs}")),
                );
                self.raid_phase = Some((adds, secs));
                self.raid_done = false;
            }
            "raid_phase_done" | "darkness_raid_done" => {
                self.raid_done = true;
            }
            // control.py's HOST commands sent by name with control.py's arguments (X7's staging dev tools): the first member runs them
            "spawn" | "devices" | "objects" | "sequence" | "time" | "transfer" | "praetorian" => {
                let mut a = vec![String::new(), name.to_string()];
                a.extend(args.iter().cloned());
                self.sandbox_ctl(&a, api);
                self.rearm(api);
            }
            "sandbox_ctl" => {
                self.sandbox_ctl(args, api);
                self.rearm(api);
            }
            // squad_objectives.clear_bubble [bubble, source] (OW end clear, the raid's lens clear / restart)
            "clear_bubble" => {
                if let Some(b) = args
                    .first()
                    .and_then(|a| a.parse::<u8>().ok())
                    .filter(|b| *b < 64)
                {
                    let src = args.get(1).cloned().unwrap_or_else(|| "command".into());
                    self.clear_bubble(b, &src, api);
                    self.rearm(api);
                }
            }
            // sandbox_ctl.py respawn on | off | default
            "respawn" => {
                self.respawn_switch = match args.first().map(String::as_str) {
                    Some("on") => Some(true),
                    Some("off") => Some(false),
                    _ => None,
                };
                api.log(
                    LogNote::new("sandbox_result")
                        .s("cmd", "respawn")
                        .s("value", format!("{:?}", self.respawn_switch)),
                );
            }
            // sandbox_ctl.py clear <bubble>: the bubble's placements taken back
            "clear" => {
                if let Some(b) = args.first().and_then(|a| a.parse::<u8>().ok()) {
                    let keys: Vec<SlotKey> = self
                        .placed
                        .iter()
                        .filter(|(_, p)| p.bubble == b as i64 && !p.cleared)
                        .map(|(k, _)| *k)
                        .collect();
                    let n = self.clear_keys(
                        b,
                        &keys,
                        &json!({"event": "command"}).to_string(),
                        None,
                        api.now(),
                    );
                    api.log(
                        LogNote::new("sandbox_result")
                            .s("cmd", "clear")
                            .i("bubble", b as i64)
                            .i("cleared", n as i64),
                    );
                }
            }
            // `control.queue_host("chain_end")` (the host-link part of a chain, R178 step 3; worldserver `_chain` queues it after
            // the record {X, done 1}): args [seconds, activity, character_id]. Lifetime state 8 (leave) with the time of day of
            // the character's bubble, as the run-time beat "lifetime:chain_end" after `seconds` (default 2): a beat goes to every
            // member, so the first chain_end ends the activity for the whole instance (st6d)
            "chain_end" => {
                let delay = args
                    .first()
                    .and_then(|a| a.parse::<f64>().ok())
                    .unwrap_or(2.0);
                let activity = args.get(1).cloned().unwrap_or_default();
                let character = args.get(2).and_then(|a| a.parse::<i64>().ok());
                let view = api.view();
                let target = character
                    .and_then(|c| {
                        view.members()
                            .into_iter()
                            .find(|m| m.identity.character_id == c)
                    })
                    .or_else(|| view.members().into_iter().next());
                let bubble = target.as_ref().and_then(|m| m.entered_bubble);
                let tod = view
                    .time_of_day_override()
                    .or_else(|| view.config().time_of_day.for_bubble(bubble));
                let source = target.map(|m| m.link);
                let mut life = json!({"state": 8});
                if let Some(t) = tod {
                    life["time_of_day"] = json!(t);
                }
                let row =
                    json!({"slot": {"type": 16, "nth": 0}, "builder": "lifetime", "args": life});
                self.run_beat(
                    &RunBeat {
                        name: "lifetime:chain_end".into(),
                        rows: vec![row],
                        delay_ms: json::ms(delay),
                        why: json!({"event": "command", "chain": activity}).to_string(),
                        see: Some(format!(
                            "Lifetime state 8 (leave) for `chain {activity}` (R178)"
                        )),
                        extra: None,
                    },
                    source,
                    api.now(),
                );
                api.log(
                    LogNote::new("sandbox_result")
                        .s("cmd", "chain_end")
                        .i("lifetime_state", 8)
                        .s("to_activity", activity)
                        .i("after_ms", json::ms(delay) as i64),
                );
            }
            // WALL-B (instance_beacon_x360 objective_events_flush, X1d): `engine._script_event(cfg, "beat", name=...)` - the beats
            // waiting on that beat's name see it (an objective prompt's step end)
            "script_event" => {
                if let (Some("beat"), Some(n)) = (args.first().map(String::as_str), args.get(1)) {
                    let n = n.clone();
                    self.script_event(Ev::Beat(&n), None, api);
                    self.rearm(api);
                }
            }
            // a beat by name, now (tests, admin)
            "beat" => {
                if let Some(n) = args.first() {
                    if self.all_beats().iter().any(|b| &b.name == n) {
                        self.queue.retain(|q| &q.name != n);
                        self.fired.remove(n);
                        self.queue.push(Queued {
                            due: api.now(),
                            name: n.clone(),
                            why: Why::new("command"),
                            source: None,
                        });
                    }
                }
            }
            _ => {}
        }
    }
}

/// World event topic of [`m4_complete_events`].
pub const M4_COMPLETE: &str = "m4_complete";

/// m4_earth_x360 `record_members` (B25, NFLOOT-4), the instance half: a beat marked `"m4_complete": {"activity": A, "rows": [..],
/// "name": N}` fired -> one world event "m4_complete" per live member {character_id, row, activity, mission, beat, scenario}. `row` =
/// the row the member launched when it is one of the mission's rows (the hard row 129 completes 129), else `activity`. The
/// WorldServer records the completion on the character (record_completion) and, the first time, publishes activity_complete
/// (completion_event, EC9). The Python ran this in its `_beat_tick` wrapper only with `xdr_earth_overlay` "progress"; the world side
/// checks that setting (its `earth_progress`). `scenario` = `_scenario_name` (the world takes the base for the activity kind).
pub fn m4_complete_events(
    beat: &str,
    extra: Option<&str>,
    view: &InstanceView<'_>,
) -> Vec<WorldEvent> {
    let Some(spec) = extra
        .and_then(|x| serde_json::from_str::<Value>(x).ok())
        .and_then(|v| v.get("m4_complete").cloned())
        .filter(Value::is_object)
    else {
        return Vec::new();
    };
    let Some(activity) = spec.get("activity").and_then(json::int) else {
        return Vec::new();
    };
    let rows: Vec<i64> = spec
        .get("rows")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(json::int).collect())
        .unwrap_or_default();
    let scenario = view.scenario().name.clone();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for m in view.members() {
        let cid = m.identity.character_id;
        if !seen.insert(cid) {
            continue;
        }
        let launched = i64::from(m.activity_index);
        let row = if rows.contains(&launched) {
            launched
        } else {
            activity
        };
        out.push(crate::cosmo::custom_event(
            M4_COMPLETE,
            json!({"character_id": cid, "row": row, "activity": activity, "mission": spec.get("name").cloned().unwrap_or(Value::Null),
                   "beat": beat, "scenario": scenario}),
        ));
    }
    out
}

fn present_now<'v>(view: &'v InstanceView<'_>) -> impl Fn(u8) -> bool + 'v {
    move |b| {
        view.members()
            .iter()
            .any(|m| m.in_bubble.or(m.entered_bubble) == Some(b))
    }
}

/// The value key of a squad row's generation (+0x44: "68" / "0x44").
fn gen_key(e: &Value) -> Option<String> {
    e.get("value")?
        .as_object()?
        .keys()
        .find(|k| json::int_text(k) == Some(0x44))
        .cloned()
}

/// The slot of a squad Auth row with a value (`auth` = SQUAD_AUTH).
fn squad_entry_key(e: &Value) -> Option<SlotKey> {
    let auth = e.get("auth").and_then(json::u32_of)?;
    if auth != SQUAD_AUTH {
        return None;
    }
    e.get("slot").and_then(slot_key)
}

impl Feature for Script {
    fn name(&self) -> &'static str {
        "script"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        let now = api.now();
        if !self.started {
            self.started = true;
            for (p, why) in &self.sh.problems {
                api.log(
                    LogNote::new("ah_script_error")
                        .s("file", p.clone())
                        .s("error", why.clone()),
                );
            }
        }
        match ev {
            InstanceEvent::MemberJoined { .. } => {
                self.steps.entry("join").or_insert(now);
            }
            InstanceEvent::BubbleEntered { link, bubble, .. } => {
                self.steps.entry("snapshot").or_insert(now);
                self.granted.entry(*link).or_default().insert(*bubble);
                self.script_event(Ev::Bubble(*bubble), Some(*link), api);
            }
            // (one entry raises InBubble more than once - its kind 17 and its kind 21 arrival; the Python's leave tick ran once
            // for what had queued up: only a move counts)
            InstanceEvent::InBubble {
                link,
                bubble,
                previous,
            } if *previous != Some(*bubble) => self.note_in_bubble(*link, *bubble, api),
            InstanceEvent::Spawned { link, bubble } => {
                self.steps.entry("spawn").or_insert(now);
                self.script_event(Ev::Spawn(*bubble), Some(*link), api);
            }
            InstanceEvent::Incident { link, incident } => {
                let view = api.view();
                let here = view
                    .member(*link)
                    .and_then(|m| m.in_bubble.or(m.entered_bubble));
                let mut slots = incident::incident_slots(&incident.data, &self.sh.slots);
                for s in &incident.slots {
                    if !slots.contains(s) {
                        slots.push(*s);
                    }
                }
                for record in &incident.records {
                    let names = self.sh.words.names(record);
                    if names.iter().any(|n| {
                        ["player_death", "player_respawn", "player_spawn", "player_first_spawn"].contains(&n.as_str())
                    }) || record.iter().any(|v| [214, 721, 750, 77, 1277, 1325].contains(v))
                    {
                        self.body_seen.insert(*link);
                    }
                }
                // HBS1: a member with no body (30 s after its join no spawn / respawn / death incident: a black screen) can neither
                // be revived nor revive, so it does not hold `team: all_down` back
                let live: Vec<LinkId> = view
                    .members()
                    .iter()
                    .filter(|m| {
                        self.body_seen.contains(&m.link)
                            || view.now().saturating_sub(m.joined_at) < BODILESS_AFTER_MS
                    })
                    .map(|m| m.link)
                    .collect();
                for (i, record) in incident.records.iter().enumerate() {
                    let names = self.sh.words.names(record);
                    self.team_note = Some(self.team_update(*link, &live, record, &names, api));
                    let mut s = slots.clone();
                    if i == 0 && names.iter().any(|n| n == "trigger") {
                        if let Some(t) = incident::trigger_slot(&incident.data) {
                            if !s.contains(&t) {
                                s.insert(0, t);
                            }
                        }
                    }
                    self.script_event(
                        Ev::Incident {
                            record,
                            names: &names,
                            data: &incident.data,
                            slots: &s,
                            here,
                        },
                        Some(*link),
                        api,
                    );
                    if let Some((true, true, false)) = self.team_note.take() {
                        self.team_down.clear();
                        api.log(LogNote::new("m4_team").b("team_wipe", true).i("live", live.len() as i64).s(
                            "hint",
                            "LAIR-1: every live member is down: `team: all_down` beats count this death; the down set is cleared",
                        ));
                    }
                }
            }
            InstanceEvent::MemberLeft {
                link,
                index,
                reason,
                emptied,
                remaining,
                ..
            } => {
                // DC2-7: activityhost._leave runs `_gone_take_back` for EVERY leave when ah_gone_owner is on (kind 14 and
                // kicks too, not only a gone link; X9, G1 08:55Z: the host's kind-14 leave left its bubble's squads standing)
                // (only with members left: `if host is not None and remaining`)
                if api.view().config().gone_owner && *remaining > 0 {
                    self.gone_take_back(*link, emptied, *index, &format!("{reason:?}"), api);
                }
                self.granted.remove(link);
                self.left_cleared_link.remove(link);
                self.walk_in.gone(*link);
            }
            InstanceEvent::RowsSent { rows, .. } => {
                for r in rows.iter() {
                    self.orders.note(r);
                    if r.auth == crate::rows::ACTOR_AUTH {
                        if let frontier_instance::RowBody::Value(v) = &r.body {
                            if let Some(g) = v.int_at(&[0]) {
                                self.actors_spawned
                                    .insert(r.slot, (g, v.int_at(&[6]).unwrap_or(1) != 0));
                            }
                        }
                    }
                }
            }
            InstanceEvent::Timer { key } if *key == QUEUE_TIMER => self.tick(api),
            InstanceEvent::Timer { key } if *key == CONFIRM_TIMER => self.confirm_due(api),
            InstanceEvent::Timer { key } if *key == CLEARED_TIMER => self.cleared_scan(api),
            InstanceEvent::Command { name, args } if self.levels.on_command(name, args) => {}
            InstanceEvent::Command { name, args } => self.command(name, args, api),
            InstanceEvent::Custom { .. } => {
                if let Some((topic, k)) = ev.payload::<SquadKill>() {
                    if topic == SQUAD_KILL {
                        // `_squad_changes`: the sandbox's respawn first, then the beats
                        if self.placed.contains_key(&k.slot) {
                            self.sandbox_loss(k.slot, k.wiped, k.link, api);
                        }
                        self.script_event(Ev::SquadKill(k.slot), Some(k.link), api);
                    } else if topic == SQUAD_WIPED {
                        self.script_event(Ev::SquadWiped(k.slot), Some(k.link), api);
                    }
                } else if let Some((SENSE, ch)) = ev.payload::<SenseChange>() {
                    if let Some(g) = ch.after.get(&0) {
                        self.sense_gen.insert(ch.key, *g as i64);
                    }
                    if ch.key.kind == 1 {
                        if let Some(a) = ch.after.get(&0xC) {
                            self.sense_alive.insert(ch.key, *a as i64);
                        }
                    }
                    if ch.key.kind == 1 || ch.key.kind == 2 {
                        self.unit_note(ch, api);
                    }
                    self.script_event(Ev::Sense(ch), Some(ch.link), api);
                } else if let Some((crate::bus::WALK_IN, w)) = ev.payload::<crate::bus::WalkIn>() {
                    self.walk_in.set(w);
                } else if let Some((crate::bus::DROP_BEATS, d)) =
                    ev.payload::<crate::bus::DropBeats>()
                {
                    self.drop_beats(&d.names);
                } else if let Some((RUN_BEAT, rb)) = ev.payload::<RunBeat>() {
                    let source = api.view().members().first().map(|m| m.link);
                    self.run_beat(rb, source, now);
                } else if let Some((PLACE_SQUADS, p)) = ev.payload::<PlaceSquads>() {
                    let source = api.view().members().first().map(|m| m.link);
                    self.place_squads(p, source, now, api);
                } else if let Some((RELEASE_SQUADS, r)) = ev.payload::<ReleaseSquads>() {
                    for k in &r.keys {
                        if let Some(p) = self.placed.get_mut(k) {
                            p.respawn = r.respawn;
                        }
                    }
                } else if let Some((RETASK, r)) = ev.payload::<crate::bus::Retask>() {
                    let source = api.view().members().first().map(|m| m.link);
                    self.retask(r, source, now);
                } else if let Some((PAUSE_BUBBLE, p)) = ev.payload::<crate::bus::PauseBubble>() {
                    let source = api.view().members().first().map(|m| m.link);
                    self.pause_bubble(p, source, now);
                } else if let Some((RESTORE_BUBBLE, r)) = ev.payload::<crate::bus::RestoreBubble>()
                {
                    let source = api.view().members().first().map(|m| m.link);
                    let shared = api.view().config().mode == frontier_instance::Mode::Shared;
                    self.restore_bubble(r, source, shared, now);
                } else if let Some((CLEAR_SQUADS, c)) = ev.payload::<ClearSquads>() {
                    let source = api.view().members().first().map(|m| m.link);
                    let live: Vec<SlotKey> = c
                        .keys
                        .iter()
                        .copied()
                        .filter(|k| self.placed.get(k).is_some_and(|p| !p.cleared))
                        .collect();
                    if !live.is_empty() {
                        self.clear_keys(c.bubble, &live, &c.why, source, now);
                    }
                }
            }
            _ => {}
        }
        self.rearm(api);
    }

    fn contribute(&mut self, req: &RowRequest, view: &InstanceView<'_>, rows: &mut Vec<SensorRow>) {
        let RowRequest::Snapshot {
            link,
            bubble,
            entry,
        } = *req
        else {
            return;
        };
        let shared = view.config().mode == frontier_instance::Mode::Shared;
        if let (Some(c), true) = (bubble, entry) {
            // R133: a bubble whose placements were taken back is placed afresh (its sandbox beat fires again at this entry)
            if self.left_cleared(link, shared).remove(&c) {
                let suffix = format!(":{c}");
                let names: Vec<String> = self
                    .fired
                    .keys()
                    .filter(|n| n.starts_with("sandbox:") && n.ends_with(&suffix))
                    .cloned()
                    .collect();
                for n in names {
                    self.fired.remove(&n);
                    self.standing.remove(&n);
                    if self.sh.settings.replace_new_generation {
                        self.replace_beats.insert(n);
                    }
                }
                for p in self.placed.values_mut().filter(|p| p.bubble == c as i64) {
                    p.cleared = false;
                }
            }
            self.in_snapshot_rows(view, link, c, rows);
        }
        // the rows of the beats that have gone out stay part of the state, in the order the beats fired
        let left = self.left_cleared_view(link, shared);
        let mut order: Vec<(&String, &(Millis, u64))> = self.fired.iter().collect();
        order.sort_by_key(|(_, t)| t.1);
        for (name, _) in order {
            for r in self.standing.get(name).into_iter().flatten() {
                let b = self.sh.slots.bubble_of(&r.slot).or_else(|| {
                    self.placed
                        .get(&r.slot)
                        .and_then(|p| u8::try_from(p.bubble).ok())
                });
                if b.is_some_and(|b| left.contains(&b) && Some(b) != bubble) {
                    continue;
                }
                lay_row(rows, r.clone());
            }
        }
    }
}

/// `_sandbox_compile` + `_sandbox_file_beats`: the sandbox document's placements as beats (one per bubble the document names,
/// fired on entering that bubble), then the scenario's own "beats" (forms and their "then" steps). -> (beats, placed)
/// The compiled sandbox placements and their placement order (X9).
#[derive(Clone, Debug, Default)]
pub struct CompiledPlaced {
    pub placed: BTreeMap<SlotKey, Placed>,
    pub order: Vec<SlotKey>,
}

pub fn compile_sandbox(sh: &Shared, rng: &mut Rng) -> (Vec<Arc<Beat>>, CompiledPlaced) {
    let mut out = Vec::new();
    let mut placed: BTreeMap<SlotKey, Placed> = BTreeMap::new();
    let mut order: Vec<SlotKey> = Vec::new();
    let Some(sd) = sh.sandbox.clone() else {
        return (out, CompiledPlaced { placed, order });
    };
    let scenario = sh.scenario.as_str();
    let label = if scenario.is_empty() { "*" } else { scenario };
    let section = sandbox::scenario_section(&sd.doc, scenario);
    let mut bubbles = sandbox::bubbles_named(&sd.doc, scenario);
    if section
        .get("bubbles")
        .and_then(Value::as_object)
        .is_some_and(|b| b.contains_key("*"))
    {
        let mut all: BTreeSet<i64> = bubbles.into_iter().collect();
        all.extend(sh.slots.bubbles().into_iter().map(i64::from));
        bubbles = all.into_iter().collect();
    }
    for bubble in bubbles {
        let sec = sandbox::bubble_section(&sd.doc, scenario, bubble);
        let has = [
            "squads",
            "devices",
            "objectives",
            "rows",
            "actors",
            "encounter",
        ]
        .iter()
        .any(|k| json::truthy(sec.get(*k)));
        if !has || json::truthy(sec.get("in_snapshot")) {
            continue;
        }
        let slots = sh.slots.bubble(bubble as i32);
        let p = sandbox::placement_rows(
            &sd,
            sh.settings.unit_budget,
            scenario,
            bubble,
            &slots,
            &BTreeMap::new(),
            SectionSource::Bubble,
            rng,
        );
        // X9: in placement order (the Python's `self.placed.setdefault` order)
        for pk in &p.order {
            if let (false, Some(info)) = (placed.contains_key(pk), p.placed.get(pk)) {
                let mut info = info.clone();
                info.source = "sandbox".into();
                placed.insert(*pk, info);
                order.push(*pk);
            }
        }
        let picks = sec
            .get("squads")
            .and_then(Value::as_array)
            .is_some_and(|l| {
                l.iter()
                    .any(|e| e.get("pick").is_some_and(|p| !p.is_null()))
            });
        let mut beat = json!({"name": format!("sandbox:{label}:{bubble}"), "on": {"event": "bubble", "bubble": bubble},
                              "delay": sec.get("delay").and_then(json::float).unwrap_or(1.0), "rows": p.rows,
                              "bubble": bubble});
        if let Some(r) = sec.get("repeat").filter(|r| !r.is_null()) {
            beat["repeat"] = r.clone();
        }
        if picks {
            beat["recompile"] = json!({"bubble": bubble});
        }
        if !p.notes.is_empty() {
            beat["note"] = json!(p.notes.join("; "));
        }
        out.push(Arc::new(Beat::from_json(&beat)));
    }
    // a scenario's own "beats" (the mission script's format; e.g. the strike's encounters)
    for (i, b) in section
        .get("beats")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let Some(bo) = b.as_object() else { continue };
        let own = bo
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("beat{i}"));
        let name = format!("sandbox:{label}:{own}");
        let mut compiled = b.clone();
        compiled["name"] = json!(name);
        let ons: Vec<On> = json::one_or_many(b.get("on"))
            .into_iter()
            .map(On::from_json)
            .collect();
        if let Some(rows) = bo.get("rows").filter(|r| json::truthy(Some(r))) {
            let w = bo
                .get("bubble")
                .and_then(json::int)
                .or_else(|| ons.iter().find_map(|o| o.bubble));
            let slots = w.map(|w| sh.slots.bubble(w as i32)).unwrap_or_default();
            let mut sec = Map::new();
            sec.insert("rows".into(), rows.clone());
            let p = sandbox::placement_rows(
                &sd,
                sh.settings.unit_budget,
                scenario,
                w.unwrap_or(-1),
                &slots,
                &BTreeMap::new(),
                SectionSource::Given(&sec),
                rng,
            );
            compiled["rows"] = json!(p.rows);
        }
        if let Some(form) = bo.get("form").and_then(Value::as_str) {
            let bubble = bo.get("bubble").and_then(json::int).unwrap_or(-1);
            match sandbox::form_section(&sd.doc, form, scenario, bubble) {
                None => {
                    compiled["note"] = json!(format!("no form {form:?} for bubble {bubble}"));
                    compiled["rows"] = json!([]);
                }
                Some(fs) => {
                    let slots = sh.slots.bubble(bubble as i32);
                    let p = sandbox::placement_rows(
                        &sd,
                        sh.settings.unit_budget,
                        scenario,
                        bubble,
                        &slots,
                        &BTreeMap::new(),
                        SectionSource::Given(&fs),
                        rng,
                    );
                    // X9: in placement order (the Python's `self.placed.setdefault` order)
                    for pk in &p.order {
                        if let (false, Some(info)) = (placed.contains_key(pk), p.placed.get(pk)) {
                            let mut info = info.clone();
                            info.source = format!("form {form}");
                            placed.insert(*pk, info);
                            order.push(*pk);
                        }
                    }
                    let mut rows = compiled["rows"].as_array().cloned().unwrap_or_default();
                    let extra = rows.len();
                    rows.extend(p.rows);
                    compiled["rows"] = json!(rows);
                    if fs.get("squads").and_then(Value::as_array).is_some_and(|l| {
                        l.iter()
                            .any(|e| e.get("pick").is_some_and(|p| !p.is_null()))
                    }) {
                        compiled["recompile"] =
                            json!({"bubble": bubble, "form": form, "extra": extra});
                    }
                    for (k, step) in fs
                        .get("then")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .enumerate()
                    {
                        let Some(so) = step.as_object() else { continue };
                        let sp = sandbox::placement_rows(
                            &sd,
                            sh.settings.unit_budget,
                            scenario,
                            bubble,
                            &slots,
                            &BTreeMap::new(),
                            SectionSource::Given(so),
                            rng,
                        );
                        // X9: in placement order (the Python's `self.placed.setdefault` order)
                        for pk in &sp.order {
                            if let (false, Some(info)) =
                                (placed.contains_key(pk), sp.placed.get(pk))
                            {
                                let mut info = info.clone();
                                info.source = format!("form {form} step {}", k + 1);
                                placed.insert(*pk, info);
                                order.push(*pk);
                            }
                        }
                        // R196 (F724): a step fires whenever its beat fires - it takes the beat's "once"
                        let then = json!({"name": format!("{name}:then{}", k + 1), "on": {"event": "beat", "name": name},
                                          "once": bo.get("once").cloned().unwrap_or(json!(true)),
                                          "delay": so.get("delay").and_then(json::float).unwrap_or(0.0), "rows": sp.rows});
                        out.push(Arc::new(Beat::from_json(&then)));
                    }
                }
            }
        }
        out.push(Arc::new(Beat::from_json(&compiled)));
    }
    (out, CompiledPlaced { placed, order })
}
