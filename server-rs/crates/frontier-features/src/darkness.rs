//! PT9-A / RAID-DZ / NF-REV / REVIVE-P darkness zones (XeniaDestiny/server/handlers/darkness_x360.py, setting `xdr_darkness`, rules
//! in server/darkness/zones.json): inside a zone the hard-wipe slot (type 34, HardWipeGlobals 0x808004A4) holds the spawns (+0 1,
//! +1 1); a death sends the hold (+0 1, +1 0, Lifetime 0) and after `respawn_delay_s` the wipe the rule names (orbit = Lifetime 8,
//! respawn = Lifetime 3 in place, transfer = a checkpoint order then the spawn, raid = the raid's own restart with the 1.00
//! countdown in the hard-wipe row). In a fireteam the wipe waits until every live member is down; a respawn / a teammate's revive
//! (rule `revive`) takes a member off the dead list; a member leaving while the rest are down wipes the rest. RAID-DZ options:
//! wipe_block / spawn_block = the membership's spawn-block byte, respawn_kill = a downed member's own RESPAWN is undone by the
//! netops kill, team_hold = Lifetime 0 for a downed member; REVIVE-P: +2 = 2 while armed in a revive-only rule.
//!
//! The decisions are [`Darkness`] behind the [`DarkEnv`] trait (the Python's engine, its beats, the seams), so the reference test
//! drives exactly what the Python hooks did; [`DarknessFeature`] is the instance env. Parity: tests/darkness.rs against
//! fixtures/darkness_reference.json (the Python hooks with fake engines on a fake clock).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use frontier_instance::{
    Feature, InstanceApi, InstanceEvent, InstanceView, LinkId, LogNote, Record, RowBody,
    RowRequest, SensorRow,
};
use serde_json::{json, Map, Value};

use crate::cosmo::custom_event;
use crate::json as js;
use crate::rows::{lay_row, HARD_WIPE_AUTH};
use crate::Shared;

pub const HARD_WIPE_TYPE: u16 = 34;
pub const LIFETIME_TYPE: u16 = 16;
const DEATH_ID: i64 = 750;
const RESPAWN_ID: i64 = 77;
const RESURRECTED_ID: i64 = 1277;
const SELF_RESURRECTION_ID: i64 = 1325;
pub const WIPE_KINDS: [&str; 4] = ["orbit", "respawn", "transfer", "raid"];
/// the 1.00 running hard-wipe timer: min = total - this, max = total + this
pub const TIMER_SPAN: i64 = 630_720_000;
pub const REVIVE_MARK: i64 = 2;
pub const MARK_HOLD_S: f64 = 30.0;
/// Y9 RAID-DZ `engine.__dict__["xdr_revive_only"]`: darkness_x360's `_rule` marked the link's engine with the raid rule's id the first
/// time the link's (scenario, row) matched an enabled raid rule while the raid was active (every snapshot and incident of the link
/// asks, so in practice from its first snapshot; never cleared on that engine). instance_beacon_x360 read it: a dead raider is left
/// for a revive (no stranded order, its no-body reads do not count), a body that was seen and is gone is not ordered out (unless it
/// fell below the map), and a teammate's revive (1277) clears the death time. Raised on the bus once per member; the host's beacon
/// layer puts it into its `LinkView.revive_only`.
pub const REVIVE_ONLY: &str = "revive_only";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviveOnly {
    pub link: LinkId,
    /// the raid rule's id (the Python stored the id as the flag's value)
    pub rule: String,
}

/// COF1-2: the beacon layer's word (bus) that a revive-only raider's body fell out of the map while its whole fireteam is down
/// (instance_beacon `stranded_tick`): darkness counts the fall as that member's death, so the fireteam's wipe follows.
pub const FELL_OUT: &str = "fell_out";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FellOut {
    pub link: LinkId,
    /// the stranded reads' reason ("no living body for 10 s in bubble 7 (below z -920 (-1316.5): ...)")
    pub why: String,
}

/// the default zones file (server/layers/darkness.txt), relative to the destiny_re root as the content store resolves it
pub const DEFAULT_FILE: &str = "/rpcs3/XeniaDestiny/server/darkness/zones.json";

/// A member as the logic names it (the instance: the link id; the reference: the member index).
pub type M = u64;

/// One rule of zones.json, normalised (`validate_rule`).
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub id: String,
    pub scenario: String,
    pub rows: Vec<i64>,
    /// None = "all"
    pub bubbles: Option<Vec<i64>>,
    pub wipe: String,
    pub checkpoint: Option<i64>,
    pub respawn_delay_s: f64,
    pub enabled: bool,
    pub group: Option<String>,
    pub native_timer: bool,
    pub notice: String,
    pub team_hold: bool,
    pub spawn_block: bool,
    pub wipe_block: bool,
    pub respawn_kill: bool,
    pub revive: bool,
    pub revive_only: bool,
}

impl Rule {
    pub fn raid(&self) -> bool {
        self.group.as_deref() == Some("raid")
    }

    /// The normalised fields as the Python's rule dict carries them (the parity test's form).
    pub fn to_json(&self) -> Value {
        json!({"id": self.id, "scenario": self.scenario, "rows": self.rows,
               "bubbles": self.bubbles.as_ref().map_or(json!("all"), |b| json!(b)), "wipe": self.wipe,
               "checkpoint": self.checkpoint, "respawn_delay_s": self.respawn_delay_s, "enabled": self.enabled,
               "group": self.group, "native_timer": self.native_timer, "notice": self.notice, "team_hold": self.team_hold,
               "spawn_block": self.spawn_block, "wipe_block": self.wipe_block, "respawn_kill": self.respawn_kill,
               "revive": self.revive, "revive_only": self.revive_only})
    }
}

fn int_strict(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

/// `validate_rule`: -> the rule, or the field that is wrong.
pub fn validate_rule(rule: &Value) -> Result<Rule, String> {
    let r = rule.as_object().ok_or("a rule is an object")?;
    let text = |k: &str| {
        r.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let id = text("id").ok_or("id")?;
    let scenario = text("scenario").ok_or("scenario")?;
    let rows: Vec<i64> = match r.get("rows").and_then(Value::as_array) {
        Some(a) if !a.is_empty() => a
            .iter()
            .map(int_strict)
            .collect::<Option<Vec<i64>>>()
            .ok_or("rows (a list of activity rows)")?,
        _ => return Err("rows (a list of activity rows)".into()),
    };
    let bubbles = match r.get("bubbles") {
        Some(Value::String(s)) if s == "all" => None,
        Some(Value::Array(a)) => Some(
            a.iter()
                .map(|x| int_strict(x).filter(|b| (0..128).contains(b)))
                .collect::<Option<Vec<i64>>>()
                .ok_or("bubbles (\"all\" or a list of bubble indices)")?,
        ),
        _ => return Err("bubbles (\"all\" or a list of bubble indices)".into()),
    };
    let wipe = match r.get("wipe") {
        None => "respawn".to_string(),
        Some(Value::String(w)) if WIPE_KINDS.contains(&w.as_str()) => w.clone(),
        _ => return Err(format!("wipe (one of {})", WIPE_KINDS.join(", "))),
    };
    let checkpoint = r.get("checkpoint").and_then(int_strict);
    if wipe == "transfer" && !checkpoint.is_some_and(|c| (0..128).contains(&c)) {
        return Err("checkpoint (a bubble index, for wipe transfer)".into());
    }
    let respawn_delay_s = match r.get("respawn_delay_s") {
        None => 3.0,
        Some(v) => js::float(v).ok_or("respawn_delay_s")?,
    };
    let flag = |k: &str, d: bool| r.get(k).map_or(d, |v| js::truthy(Some(v)));
    let group = match r.get("group") {
        None | Some(Value::Null) => None,
        Some(Value::String(g)) => Some(g.clone()),
        _ => return Err("group (a name, e.g. \"raid\")".into()),
    };
    let notice = match r.get("notice") {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        _ => return Err("notice (a title, or \"\" for none)".into()),
    };
    let raid = group.as_deref() == Some("raid");
    let respawn_kill = flag("respawn_kill", false);
    Ok(Rule {
        native_timer: flag("native_timer", wipe == "raid"),
        id,
        scenario,
        rows,
        bubbles,
        checkpoint,
        respawn_delay_s,
        enabled: flag("enabled", true),
        notice,
        team_hold: flag("team_hold", false),
        spawn_block: flag("spawn_block", false),
        wipe_block: flag("wipe_block", false),
        respawn_kill,
        revive: flag("revive", raid),
        revive_only: flag("revive_only", raid || respawn_kill),
        group,
        wipe,
    })
}

/// `load_rules`: the enabled rules, and the bad ones as "id: field".
pub fn load_rules(doc: &Value) -> (Vec<Rule>, Vec<String>) {
    let (mut out, mut bad) = (Vec::new(), Vec::new());
    for rule in doc
        .get("rules")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match validate_rule(rule) {
            Ok(r) if r.enabled => out.push(r),
            Ok(_) => {}
            Err(e) => bad.push(format!(
                "{}: {e}",
                rule.get("id").and_then(Value::as_str).unwrap_or("?")
            )),
        }
    }
    (out, bad)
}

/// `rule_for`: the first enabled rule naming this scenario and activity row (a raid rule: the base name before "@"); a raid
/// rule is skipped when `raid_off`.
pub fn rule_for<'a>(
    rules: &'a [Rule],
    scenario: Option<&str>,
    row: Option<i64>,
    raid_off: bool,
) -> Option<&'a Rule> {
    let (name, row) = (scenario?, row?);
    rules.iter().find(|r| {
        let nm = if r.raid() {
            name.split('@').next().unwrap_or(name)
        } else {
            name
        };
        r.scenario == nm && r.rows.contains(&row) && !(raid_off && r.raid())
    })
}

pub fn in_zone(rule: &Rule, bubble: Option<u8>) -> bool {
    match (bubble, &rule.bubbles) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(b), Some(list)) => list.contains(&(b as i64)),
    }
}

pub fn is_death(names: &[String], ints: &[i64]) -> bool {
    names.iter().any(|n| n == "player_death") || ints.contains(&DEATH_ID)
}

/// the console's own player is up again: 77 (with `revive` also a teammate's revive, 1277)
pub fn is_respawn(names: &[String], ints: &[i64], revive: bool) -> bool {
    names.iter().any(|n| n == "player_respawn")
        || ints
            .iter()
            .any(|v| *v == RESPAWN_ID || (revive && *v == RESURRECTED_ID))
}

/// the console's own RESPAWN (1325), not a teammate's revive (1277)
pub fn is_self_respawn(ints: &[i64]) -> bool {
    ints.contains(&SELF_RESURRECTION_ID) && !ints.contains(&RESURRECTED_ID)
}

/// `wipe_timer`: the 1.00 running countdown (+0x4 of the body) as (total ticks, start tick).
pub fn wipe_timer(total: i64, start: i64) -> Value {
    json!({"0": 1, "4": total - TIMER_SPAN, "8": total + TIMER_SPAN, "12": 0, "16": total, "20": start, "24": 1.0})
}

fn null_timer() -> Value {
    json!({"0": 0, "4": -2_147_483_648i64, "8": 2_147_483_647, "12": 0, "16": 0, "20": 0, "24": 1.0})
}

/// HBS1: seconds after the join with no spawn / respawn / death incident before a member counts as having no body
pub const BODILESS_AFTER_S: f64 = 30.0;

/// `hard_wipe_value` in JSON form (keys = decimal struct offsets, as the Python's dict dumps).
pub fn hard_wipe_value(a: bool, b: bool, timer: Option<(i64, i64)>, mark: i64) -> Value {
    json!({"0": a as i64, "1": b as i64, "2": mark,
           "4": timer.map_or_else(null_timer, |(t, s)| wipe_timer(t, s))})
}

/// The same body as a row value (the `hard_wipe` builder; `ah_ref.Host.hard_wipe_body`).
pub fn hard_wipe_record(a: bool, b: bool, timer: Option<(i64, i64)>, mark: i64) -> Record {
    let t = |t: i64, s: i64| {
        Record::st([
            (0, Record::int(1)),
            (4, Record::int(t - TIMER_SPAN)),
            (8, Record::int(t + TIMER_SPAN)),
            (0xC, Record::int(0)),
            (0x10, Record::int(t)),
            (0x14, Record::int(s)),
            (0x18, Record::Real(1.0)),
        ])
    };
    let timer = match timer {
        Some((x, s)) => t(x, s),
        None => Record::st([
            (0, Record::int(0)),
            (4, Record::int(i32::MIN as i64)),
            (8, Record::int(i32::MAX as i64)),
            (0xC, Record::int(0)),
            (0x10, Record::int(0)),
            (0x14, Record::int(0)),
            (0x18, Record::Real(1.0)),
        ]),
    };
    Record::st([
        (0, Record::int(a as i64)),
        (1, Record::int(b as i64)),
        (2, Record::int(mark)),
        (4, timer),
    ])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    None,
    Armed,
    Wiping,
    Consumed,
    Down,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::None => "none",
            Phase::Armed => "armed",
            Phase::Wiping => "wiping",
            Phase::Consumed => "consumed",
            Phase::Down => "down",
        }
    }
}

/// `gate_values`: the (+0, +1) bytes a phase sends.
pub fn gate_values(phase: Phase) -> Option<(i64, i64)> {
    match phase {
        Phase::Armed | Phase::Consumed => Some((1, 1)),
        Phase::Wiping | Phase::Down => Some((1, 0)),
        Phase::None => None,
    }
}

/// What the logic needs to know of a member (the Python's engine).
#[derive(Clone, Debug, Default)]
pub struct MemberCtx {
    pub scenario: Option<String>,
    pub row: Option<i64>,
    /// `snapshot_bubble`
    pub bubble: Option<u8>,
    /// `_time_of_day(cfg, snapshot_bubble)`
    pub tod: Option<f64>,
}

/// The raid restart's answer (instance_beacon_x360 `raid_restart`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RaidAnswer {
    pub restart_in_s: f64,
    pub dup: bool,
}

/// The engine, its beats and the seams other handlers registered.
pub trait DarkEnv {
    /// seconds (the Python's monotonic clock)
    fn now(&self) -> f64;
    /// the instance's live members (index order)
    fn members(&self) -> Vec<M>;
    /// seconds since `m` joined the instance (0 = unknown: never judged bodiless)
    fn age_s(&self, _m: M) -> f64 {
        0.0
    }
    fn ctx(&self, m: M) -> MemberCtx;
    fn activity_time(&self) -> Option<i64>;
    fn per_s(&self) -> f64;
    /// `_run_beat` on this member's engine
    fn beat(&mut self, m: M, name: &str, rows: Vec<Value>, why: Value, delay_s: f64);
    /// `_order_transfer` to the checkpoint (members "self")
    fn order(&mut self, m: M, bubble: i64, settle_s: f64, delay_s: f64);
    /// the membership spawn block to this member; false = not sent
    fn spawn_block(&mut self, m: M, on: bool) -> bool;
    /// the raid restart seam is registered and active (XDR_WIPE_ACTIONS["raid"].active())
    fn raid_active(&self) -> bool;
    /// XDR_WIPE_ACTIONS["raid"]: None = no restart (no seam, not ok)
    fn raid_wipe(
        &mut self,
        m: M,
        rule: &str,
        members: usize,
        delay_s: f64,
        notice: &str,
    ) -> Option<RaidAnswer>;
    /// the kill seam ("kill" or netops) exists: schedule [`Darkness::kill_due`] after `after_s`. false = no seam
    fn schedule_kill(&mut self, m: M, rule: &str, after_s: f64) -> bool;
    /// the kill itself (netops kill_player on this member's console). -> sent
    fn kill(&mut self, m: M, why: &str) -> bool;
    /// a `darkness` log line; `kind` = its deciding key (death, wipe, gate, ...)
    fn log(&mut self, kind: &'static str, member: Option<M>, note: LogNote);
}

/// The layer knobs (`xdr_darkness`).
#[derive(Clone, Debug, PartialEq)]
pub struct Knobs {
    pub delay_s: Option<f64>,
    pub wipe: Option<String>,
    pub raid: bool,
    pub mark: bool,
}

impl Default for Knobs {
    fn default() -> Knobs {
        Knobs {
            delay_s: None,
            wipe: None,
            raid: true,
            mark: true,
        }
    }
}

impl Knobs {
    /// `install`: xdr_darkness {"file", "on", "delay_s", "wipe", "raid", "revive_mark"} (a string = the file). None = off.
    pub fn from_settings(settings: &Map<String, Value>) -> Option<(String, Knobs)> {
        let c = settings.get("xdr_darkness")?;
        if let Some(f) = c.as_str() {
            return Some((f.to_string(), Knobs::default()));
        }
        let c = c.as_object()?;
        let file = c
            .get("file")
            .and_then(Value::as_str)
            .filter(|f| !f.is_empty())?;
        if c.get("on") == Some(&Value::Bool(false)) {
            return None;
        }
        Some((
            file.to_string(),
            Knobs {
                delay_s: c.get("delay_s").and_then(js::float),
                wipe: c
                    .get("wipe")
                    .and_then(Value::as_str)
                    .filter(|w| WIPE_KINDS.contains(w))
                    .map(str::to_string),
                raid: c.get("raid") != Some(&Value::Bool(false)),
                mark: c.get("revive_mark") != Some(&Value::Bool(false)),
            },
        ))
    }
}

#[derive(Clone, Debug)]
struct LinkSt {
    phase: Phase,
    rule: Option<String>,
    spawn_at: Option<f64>,
    mark_hold: Option<f64>,
    timer: Option<(i64, i64)>,
    block: bool,
    hold_life: bool,
    noted: Option<(Option<u8>, Phase, i64)>,
}

impl Default for LinkSt {
    fn default() -> LinkSt {
        LinkSt {
            phase: Phase::None,
            rule: None,
            spawn_at: None,
            mark_hold: None,
            timer: None,
            block: false,
            hold_life: false,
            noted: None,
        }
    }
}

#[derive(Clone, Debug)]
struct Team {
    dead: BTreeSet<M>,
    rule: Rule,
}

/// A type-34 / Lifetime slot of the snapshot being built: (index in the slot list, slot type, has a record).
#[derive(Clone, Copy, Debug)]
pub struct SnapSlot {
    pub kind: u16,
    pub record: bool,
}

/// A hard-wipe body: (+0, +1, the countdown (total, start), +2 mark).
pub type HardBody = (bool, bool, Option<(i64, i64)>, i64);

/// What a snapshot carries: the hard-wipe body for each type-34 slot with a record (None = untouched), and the Lifetime hold.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SnapOut {
    pub hard: Vec<Option<HardBody>>,
    pub life_hold: bool,
}

/// The darkness state of one instance: per member, and the fireteam's dead list (`TEAM`).
#[derive(Clone, Debug)]
pub struct Darkness {
    pub rules: Vec<Rule>,
    pub knobs: Knobs,
    links: BTreeMap<M, LinkSt>,
    /// HBS1: members whose client has sent an incident that needs a body (a spawn, a respawn, a death)
    body: BTreeSet<M>,
    team: Option<Team>,
    down_incidents: u32,
}

fn life_row(state: i64, tod: Option<f64>) -> Value {
    let mut args = json!({ "state": state });
    if let Some(t) = tod {
        args["time_of_day"] = json!(t);
    }
    json!({"slot": {"type": LIFETIME_TYPE, "nth": 0}, "builder": "lifetime", "args": args})
}

fn hard_row(gate: (i64, i64), timer: Option<(i64, i64)>, mark: i64) -> Value {
    let mut args = json!({"a": gate.0, "b": gate.1});
    if let Some((t, s)) = timer {
        args["total"] = json!(t);
        args["start"] = json!(s);
    }
    if mark != 0 {
        args["m"] = json!(mark);
    }
    json!({"slot": {"type": HARD_WIPE_TYPE, "nth": 0}, "builder": "hard_wipe", "args": args})
}

fn why(rule: &Rule, kind: &str) -> Value {
    json!({"event": "darkness", "rule": rule.id, "kind": kind})
}

fn note() -> LogNote {
    LogNote::new("darkness")
}

impl Darkness {
    pub fn new(rules: Vec<Rule>, knobs: Knobs) -> Darkness {
        Darkness {
            rules,
            knobs,
            links: BTreeMap::new(),
            body: BTreeSet::new(),
            team: None,
            down_incidents: 0,
        }
    }

    fn st(&mut self, m: M) -> &mut LinkSt {
        self.links.entry(m).or_default()
    }

    /// `_rule`: the member's rule (a raid rule only while the raid is active).
    fn rule(&self, env: &dyn DarkEnv, ctx: &MemberCtx) -> Option<Rule> {
        let r = rule_for(&self.rules, ctx.scenario.as_deref(), ctx.row, false)?;
        if r.raid() && !(self.knobs.raid && env.raid_active()) {
            return None;
        }
        Some(r.clone())
    }

    /// Y9 `_rule`'s RAID-DZ side effect: the raid rule this (scenario, row) matches while the raid is active (`xdr_revive_only`), else
    /// None (no rule, the first matching rule is not a raid rule, the raid knob off or no raid layer).
    pub fn revive_only_rule(
        &self,
        scenario: Option<&str>,
        row: Option<i64>,
        raid_active: bool,
    ) -> Option<&Rule> {
        rule_for(&self.rules, scenario, row, false)
            .filter(|r| r.raid() && self.knobs.raid && raid_active)
    }

    /// `mark_for`
    fn mark_for(&mut self, m: M, rule: &Rule, phase: Option<Phase>, now: f64) -> i64 {
        let mark_on = self.knobs.mark;
        let st = self.st(m);
        let phase = phase.unwrap_or(st.phase);
        if !mark_on || !rule.revive_only || gate_values(phase) != Some((1, 1)) {
            return 0;
        }
        if let Some(h) = st.mark_hold {
            if now < h {
                return 0;
            }
            st.mark_hold = None;
        }
        REVIVE_MARK
    }

    /// `_tick`
    fn tick(&mut self, m: M, now: f64) {
        let st = self.st(m);
        if matches!(st.phase, Phase::Wiping | Phase::Consumed)
            && st.spawn_at.is_some_and(|t| now >= t)
        {
            st.phase = Phase::Armed;
            st.spawn_at = None;
            st.timer = None;
        }
    }

    /// HBS1: a member whose client never sent a spawn / respawn / death incident BODILESS_AFTER_S after it joined has no body
    /// (a black screen, `where` = "no object"): nobody can revive it and it cannot revive, so it does not hold the wipe back.
    fn bodiless(&self, env: &dyn DarkEnv, m: M) -> bool {
        !self.body.contains(&m) && env.age_s(m) >= BODILESS_AFTER_S
    }

    fn all_dead(&self, env: &dyn DarkEnv) -> bool {
        let live: Vec<M> = env
            .members()
            .into_iter()
            .filter(|m| !self.bodiless(env, *m))
            .collect();
        match &self.team {
            Some(t) if !live.is_empty() => live.iter().all(|m| t.dead.contains(m)),
            _ => false,
        }
    }

    /// `_script_event_hook` for one incident record of member `m`.
    pub fn incident(&mut self, env: &mut dyn DarkEnv, m: M, ints: &[i64], names: &[String]) {
        if ints.iter().any(|v| [214, 721, 750, 77, 1277, 1325].contains(v))
            || names.iter().any(|n| {
                ["player_spawn", "player_first_spawn", "player_respawn", "player_death"].contains(&n.as_str())
            })
        {
            self.body.insert(m);
        }
        if self.rules.is_empty() {
            return;
        }
        let ctx = env.ctx(m);
        let Some(rule) = self.rule(env, &ctx) else {
            return;
        };
        let now = env.now();
        let up = is_respawn(names, ints, rule.revive);
        let head: Vec<i64> = ints.iter().take(8).copied().collect();
        if up && self.st(m).mark_hold.is_some() {
            self.st(m).mark_hold = None;
        }
        if up && self.st(m).block {
            self.spawn_block(env, m, &rule, false, &format!("up: incident {head:?}"));
        }
        if up {
            let mut revived = None;
            if let Some(t) = self.team.as_mut() {
                let was = t.dead.remove(&m);
                revived = Some((was, t.dead.iter().map(|x| *x as i64).collect::<Vec<_>>()));
            }
            if let Some((was, dead)) = revived {
                env.log(
                    "revived",
                    Some(m),
                    note()
                        .b("revived", true)
                        .b("team", true)
                        .i("member", m as i64)
                        .l("dead", dead)
                        .b("was_down", was)
                        .l("ints", ints.iter().take(12).copied().collect())
                        .s("hint", "PT9-A: a fireteam member is up again"),
                );
                if was && rule.respawn_kill && is_self_respawn(ints) {
                    self.respawn_kill(env, m, &rule);
                }
            }
        } else if rule.raid() && self.down_incidents < 200 {
            let down = self.team.as_ref().is_some_and(|t| t.dead.contains(&m));
            if down && !is_death(names, ints) {
                self.down_incidents += 1;
                env.log(
                    "down_incident",
                    Some(m),
                    note()
                        .b("down_incident", true)
                        .i("member", m as i64)
                        .l("ints", ints.iter().take(16).copied().collect())
                        .s(
                            "names",
                            names.iter().take(8).cloned().collect::<Vec<_>>().join(","),
                        ),
                );
            }
        }
        if !in_zone(&rule, ctx.bubble) {
            return;
        }
        self.tick(m, now);
        let phase = self.st(m).phase;
        if is_death(names, ints) {
            self.on_death(env, m, &rule);
        } else if up && phase == Phase::Down {
            self.up(
                env,
                m,
                &rule,
                &format!("revive / respawn incident {head:?}"),
            );
        } else if up && phase == Phase::Wiping {
            let st = self.st(m);
            st.phase = Phase::Armed;
            st.spawn_at = None;
            env.log(
                "respawn_during_wipe",
                None,
                note()
                    .b("respawn_during_wipe", true)
                    .s("rule", rule.id.clone())
                    .i("bubble", ctx.bubble.map_or(-1, i64::from))
                    .s(
                        "hint",
                        "PT9-A: the client respawned while the hold was out: the gate did not hold",
                    ),
            );
        } else if up && phase == Phase::Consumed {
            env.log(
                "respawn_during_wipe",
                None,
                note()
                    .b("respawn_during_wipe", true)
                    .s("rule", rule.id.clone())
                    .i("bubble", ctx.bubble.map_or(-1, i64::from))
                    .l("ints", ints.iter().take(12).copied().collect())
                    .s("hint", "RAID-DZ: the client came back during the raid wipe's countdown: the gate did not hold"),
            );
        }
    }

    /// COF1-2 (no Python counterpart: the Python's stranded rescue respawned the faller alone): member `m`'s body fell out of
    /// the map (no death incident: the body keeps falling) while the beacon layer saw every teammate down. In a raid rule's zone
    /// the fall is `m`'s death: recorded on the fireteam's dead list, and when every member is on it the fireteam wipe (the raid
    /// restart) follows as for incidents. Outside a raid rule's zone nothing happens (the beacon's own rescue comes later).
    pub fn fell_out(&mut self, env: &mut dyn DarkEnv, m: M, why_text: &str) {
        let ctx = env.ctx(m);
        let rule = self
            .rule(env, &ctx)
            .filter(|r| r.raid() && in_zone(r, ctx.bubble));
        let dead: Vec<i64> = self
            .team
            .as_ref()
            .map(|t| t.dead.iter().map(|x| *x as i64).collect())
            .unwrap_or_default();
        env.log(
            "fell_out",
            Some(m),
            note()
                .b("fell_out", true)
                .i("member", m as i64)
                .s("rule", rule.as_ref().map_or_else(String::new, |r| r.id.clone()))
                .i("bubble", ctx.bubble.map_or(-1, i64::from))
                .l("dead", dead)
                .b("counted", rule.is_some())
                .s("why", why_text)
                .s("hint", "COF1-2: a body below the map with the fireteam down counts as this member's death (the wipe restarts the encounter)"),
        );
        let Some(rule) = rule else { return };
        let now = env.now();
        self.tick(m, now);
        self.on_death(env, m, &rule);
    }

    /// `_on_death`
    fn on_death(&mut self, env: &mut dyn DarkEnv, m: M, rule: &Rule) {
        if matches!(self.st(m).phase, Phase::Wiping | Phase::Consumed) {
            return;
        }
        let live = env.members();
        if live.len() > 1 {
            let t = self.team.get_or_insert_with(|| Team {
                dead: BTreeSet::new(),
                rule: rule.clone(),
            });
            t.rule = rule.clone();
            t.dead.insert(m);
            let dead: Vec<i64> = t.dead.iter().map(|x| *x as i64).collect();
            env.log(
                "death",
                Some(m),
                note()
                    .b("death", true)
                    .b("team", true)
                    .s("rule", rule.id.clone())
                    .i("bubble", env.ctx(m).bubble.map_or(-1, i64::from))
                    .i("member", m as i64)
                    .i("members", live.len() as i64)
                    .l("dead", dead)
                    .s("action", "recorded")
                    .s("hint", "PT9-A: a fireteam member died: the wipe waits until every live member is dead (a teammate may revive)"),
            );
            if self.all_dead(env) {
                self.team_wipe(env, rule, "fireteam wiped");
            } else {
                if rule.spawn_block {
                    self.spawn_block(env, m, rule, true, "down: teammates alive");
                }
                if rule.team_hold {
                    self.down(env, m, rule);
                }
            }
            return;
        }
        self.solo_wipe(env, m, rule);
    }

    /// `_spawn_block`
    fn spawn_block(
        &mut self,
        env: &mut dyn DarkEnv,
        m: M,
        rule: &Rule,
        on: bool,
        why: &str,
    ) -> bool {
        self.st(m).block = on;
        if !env.spawn_block(m, on) {
            env.log(
                "error",
                Some(m),
                note().s(
                    "error",
                    format!(
                        "spawn block {}: the member is gone",
                        if on { "on" } else { "off" }
                    ),
                ),
            );
            return false;
        }
        env.log(
            "spawn_block",
            Some(m),
            note()
                .b("spawn_block", on)
                .s("rule", rule.id.clone())
                .i("member", m as i64)
                .s("why", why)
                .s(
                    "hint",
                    "RAID-DZ: membership +0x5009 for this member only (no self-respawn while down)",
                ),
        );
        true
    }

    /// `_down` (team_hold)
    fn down(&mut self, env: &mut dyn DarkEnv, m: M, rule: &Rule) {
        let st = self.st(m);
        st.phase = Phase::Down;
        st.rule = Some(rule.id.clone());
        let tod = env.ctx(m).tod;
        env.beat(
            m,
            "darkness:down",
            vec![hard_row((1, 0), None, 0), life_row(0, tod)],
            why(rule, "down"),
            0.0,
        );
        env.log(
            "down",
            Some(m),
            note()
                .b("down", true)
                .s("rule", rule.id.clone())
                .i("member", m as i64)
                .s(
                    "hint",
                    "RAID-DZ team_hold: hard wipe (1, 0) and Lifetime 0 on this link",
                ),
        );
    }

    /// `_up`
    fn up(&mut self, env: &mut dyn DarkEnv, m: M, rule: &Rule, why_text: &str) {
        let now = env.now();
        let st = self.st(m);
        st.phase = Phase::Armed;
        st.mark_hold = None;
        let mark = self.mark_for(m, rule, None, now);
        let tod = env.ctx(m).tod;
        env.beat(
            m,
            "darkness:up",
            vec![life_row(3, tod), hard_row((1, 1), None, mark)],
            why(rule, "up"),
            0.0,
        );
        env.log(
            "up",
            Some(m),
            note()
                .b("up", true)
                .s("rule", rule.id.clone())
                .i("member", m as i64)
                .s("why", why_text),
        );
    }

    /// `_solo_wipe`
    fn solo_wipe(&mut self, env: &mut dyn DarkEnv, m: M, rule: &Rule) {
        let active = env.members().len().max(1);
        let delay = self.knobs.delay_s.unwrap_or(rule.respawn_delay_s);
        let mut kind = self.knobs.wipe.clone().unwrap_or_else(|| rule.wipe.clone());
        if kind == "raid" && self.raid_wipe(env, m, rule, delay, active) {
            return;
        }
        if kind == "raid" {
            kind = "respawn".into();
        }
        let now = env.now();
        let ctx = env.ctx(m);
        {
            let st = self.st(m);
            st.phase = Phase::Wiping;
            st.rule = Some(rule.id.clone());
        }
        let w = why(rule, &kind);
        env.beat(
            m,
            "darkness:hold",
            vec![hard_row((1, 0), None, 0), life_row(0, ctx.tod)],
            w.clone(),
            0.0,
        );
        env.log(
            "death",
            None,
            note()
                .b("death", true)
                .s("rule", rule.id.clone())
                .i("bubble", ctx.bubble.map_or(-1, i64::from))
                .i("members", active as i64)
                .s("kind", kind.clone())
                .s("delay_s", format!("{delay}"))
                .s("action", "hold")
                .s("hint", "PT9-A: the wipe follows after delay_s"),
        );
        let step = |s: &str| {
            let mut x = w.clone();
            x["step"] = json!(s);
            x
        };
        match kind.as_str() {
            "orbit" => {
                env.beat(
                    m,
                    "darkness:orbit",
                    vec![life_row(8, ctx.tod)],
                    step("orbit"),
                    delay,
                );
                self.st(m).spawn_at = None;
                env.log(
                    "wipe",
                    None,
                    note()
                        .s("wipe", "orbit")
                        .s("rule", rule.id.clone())
                        .s("after_s", format!("{delay}"))
                        .s("hint", "PT9-A: the activity ends for the fireteam"),
                );
            }
            "transfer" => {
                if let Some(cp) = rule.checkpoint {
                    env.order(m, cp, 2.0, delay);
                }
                env.beat(
                    m,
                    "darkness:spawn",
                    vec![life_row(3, ctx.tod), hard_row((1, 1), None, 0)],
                    step("spawn"),
                    delay + 2.0,
                );
                let st = self.st(m);
                st.spawn_at = Some(now + delay + 2.0);
                st.mark_hold = Some(now + delay + 2.0 + MARK_HOLD_S);
                env.log(
                    "wipe",
                    None,
                    note()
                        .s("wipe", "transfer")
                        .s("rule", rule.id.clone())
                        .i("checkpoint", rule.checkpoint.unwrap_or(-1))
                        .s("after_s", format!("{delay}"))
                        .s(
                            "hint",
                            "PT9-A: transfer to the checkpoint, then the spawn (not run live)",
                        ),
                );
            }
            _ => {
                env.beat(
                    m,
                    "darkness:spawn",
                    vec![life_row(3, ctx.tod), hard_row((1, 1), None, 0)],
                    step("spawn"),
                    delay,
                );
                let st = self.st(m);
                st.spawn_at = Some(now + delay);
                st.mark_hold = Some(now + delay + MARK_HOLD_S);
                env.log(
                    "wipe",
                    None,
                    note()
                        .s("wipe", "respawn")
                        .s("rule", rule.id.clone())
                        .s("after_s", format!("{delay}"))
                        .s("hint", "PT9-A: the spawn again in this bubble"),
                );
            }
        }
    }

    /// `_raid_wipe`. -> false: no raid restart (the caller spawns in place)
    fn raid_wipe(
        &mut self,
        env: &mut dyn DarkEnv,
        m: M,
        rule: &Rule,
        delay: f64,
        members: usize,
    ) -> bool {
        let Some(res) = env.raid_wipe(m, &rule.id, members, delay, &rule.notice) else {
            env.log(
                "wipe",
                None,
                note()
                    .s("wipe", "raid")
                    .s("rule", rule.id.clone())
                    .b("ok", false)
                    .s("why", "no raid restart (the raid layer is off)")
                    .s("hint", "RAID-DZ: the in-place spawn instead"),
            );
            return false;
        };
        let now = env.now();
        let left = res.restart_in_s.max(0.5);
        let timer = match (rule.native_timer, env.activity_time()) {
            (true, Some(t)) => Some(((left * env.per_s()).round_ties_even() as i64, t)),
            _ => None,
        };
        {
            let st = self.st(m);
            st.phase = Phase::Consumed;
            st.rule = Some(rule.id.clone());
            st.timer = timer;
            st.spawn_at = Some(now + left + 3.0);
        }
        if rule.wipe_block && !self.st(m).block {
            self.spawn_block(env, m, rule, true, "the wipe");
        }
        self.st(m).hold_life = rule.team_hold;
        let mark = self.mark_for(m, rule, None, now);
        let mut rows = vec![hard_row((1, 1), timer, mark)];
        if rule.team_hold {
            rows.push(life_row(0, env.ctx(m).tod));
        }
        let mut w = why(rule, "raid");
        w["dup"] = json!(res.dup);
        env.beat(m, "darkness:consumed", rows, w, 0.0);
        env.log(
            "wipe",
            None,
            note()
                .s("wipe", "raid")
                .s("rule", rule.id.clone())
                .i("bubble", env.ctx(m).bubble.map_or(-1, i64::from))
                .i("members", members as i64)
                .s("restart_in_s", format!("{:.1}", left))
                .b("first", !res.dup)
                .i("countdown_ticks", timer.map_or(-1, |t| t.0))
                .s(
                    "hint",
                    "RAID-DZ: the encounter restarts through the raid's own restart (one per wipe)",
                ),
        );
        true
    }

    /// `_team_wipe`
    fn team_wipe(&mut self, env: &mut dyn DarkEnv, rule: &Rule, why_text: &str) {
        if let Some(t) = self.team.as_mut() {
            t.dead.clear();
        }
        let members = env.members();
        env.log(
            "team_wipe",
            None,
            note()
                .b("team_wipe", true)
                .s("rule", rule.id.clone())
                .l("members", members.iter().map(|x| *x as i64).collect())
                .s("why", why_text)
                .s(
                    "hint",
                    "PT9-A: the fireteam is down in the zone: the wipe on every member",
                ),
        );
        for m in members {
            if matches!(self.st(m).phase, Phase::Wiping | Phase::Consumed) {
                continue;
            }
            self.solo_wipe(env, m, rule);
        }
    }

    /// `_team_leave` (after the member left the instance)
    pub fn leave(&mut self, env: &mut dyn DarkEnv, m: M) {
        self.links.remove(&m);
        self.body.remove(&m);
        let Some(t) = self.team.as_mut() else {
            return;
        };
        t.dead.remove(&m);
        if env.members().is_empty() {
            self.team = None;
            return;
        }
        let rule = t.rule.clone();
        if self.all_dead(env) {
            self.team_wipe(env, &rule, "a member left while the others were down");
        }
    }

    /// `_respawn_kill`
    fn respawn_kill(&mut self, env: &mut dyn DarkEnv, m: M, rule: &Rule) {
        if !env.schedule_kill(m, &rule.id, 0.5) {
            env.log(
                "respawn_kill",
                Some(m),
                note()
                    .b("respawn_kill", false)
                    .s("rule", rule.id.clone())
                    .i("member", m as i64)
                    .s("why", "no kill seam and no netops layer"),
            );
        }
    }

    /// The kill `respawn_kill` scheduled is due (the Python's 0.5 s timer).
    pub fn kill_due(&mut self, env: &mut dyn DarkEnv, m: M, rule_id: &str) {
        let why_text = format!("{rule_id}: a self-respawn while the fireteam lives (revive only)");
        let ok = env.kill(m, &why_text);
        env.log(
            "respawn_kill",
            Some(m),
            note()
                .b("respawn_kill", ok)
                .s("rule", rule_id)
                .i("member", m as i64)
                .s("hint", "RAID-DZ / NF-REV: revive only - a self-respawn is undone (the player is down again)"),
        );
    }

    /// `_snapshot_rows_hook`: the bodies of a snapshot of `bubble` for member `m`.
    pub fn snapshot(
        &mut self,
        env: &mut dyn DarkEnv,
        m: M,
        bubble: Option<u8>,
        slots: &[SnapSlot],
    ) -> SnapOut {
        let mut out = SnapOut {
            hard: vec![None; slots.len()],
            life_hold: false,
        };
        if self.rules.is_empty() {
            return out;
        }
        let ctx = env.ctx(m);
        let Some(rule) = self.rule(env, &ctx) else {
            return out;
        };
        let now = env.now();
        if !in_zone(&rule, bubble) {
            let st = self.st(m);
            if st.phase != Phase::None && st.rule.as_deref() == Some(rule.id.as_str()) {
                st.phase = Phase::None;
            }
            return out;
        }
        self.tick(m, now);
        if self.st(m).phase == Phase::None {
            self.st(m).phase = Phase::Armed;
        }
        let phase = self.st(m).phase;
        let gate = gate_values(phase);
        let mark = self.mark_for(m, &rule, None, now);
        if let Some(g) = gate {
            let key = (bubble, phase, mark);
            if self.st(m).noted != Some(key) {
                self.st(m).noted = Some(key);
                env.log(
                    "gate",
                    None,
                    note()
                        .l("gate", vec![g.0, g.1])
                        .s("phase", phase.name())
                        .i("bubble", bubble.map_or(-1, i64::from))
                        .s("rule", rule.id.clone())
                        .i("mark", mark)
                        .s("hint", "PT9-A: the hard-wipe row of this snapshot carries these two bytes (+0, +1)"),
                );
            }
        }
        for (i, s) in slots.iter().enumerate() {
            if s.kind == HARD_WIPE_TYPE && s.record {
                if let Some(g) = gate {
                    let timer = if phase == Phase::Consumed {
                        self.st(m).timer
                    } else {
                        None
                    };
                    let mk = self.mark_for(m, &rule, None, now);
                    out.hard[i] = Some((g.0 != 0, g.1 != 0, timer, mk));
                }
            }
        }
        let st = self.st(m);
        out.life_hold = matches!(st.phase, Phase::Wiping | Phase::Down)
            || (st.phase == Phase::Consumed && st.hold_life);
        out
    }
}

// ---- the instance env ----

const KILL_BASE: u64 = 1 << 40;

/// darkness_x360 on an instance: the rules from the content store, members = links, beats as run-time beats of the script
/// (`bus::RunBeat`, shared by the instance as the Python's beat queue was), the spawn block = `InstanceApi::spawn_block`, the
/// raid restart = world event "raid_wipe" (instance_beacon's raid_restart is X1's; one per wipe, later askers get the one due),
/// the netops kill = world event "netops_kill" {account_id, character_id, why} 0.5 s later (X1's netops), the snapshot's hard-
/// wipe rows contributed and its Lifetime held at 0 through [`Feature::lifetime_state`].
pub struct DarknessFeature {
    sh: Arc<Shared>,
    dark: Darkness,
    /// `xdr_instance_beacon.raid` (the raid layer: its restart seam is registered)
    raid_layer: bool,
    /// the kill seam: the raid layer's or the netops layer (`xdr_netops`)
    kill_seam: bool,
    /// the phase's boss is slain (instance_beacon's `xdr_raid_done`): Command "darkness_raid_done" (X1)
    raid_done: bool,
    raid_due: Option<f64>,
    kills: BTreeMap<u64, String>,
    /// log lines met while a snapshot was built (no api there): flushed at the next event
    pending: Vec<LogNote>,
    life_hold: BTreeMap<LinkId, bool>,
    /// Y9: the members marked revive-only (raised on the bus as [`REVIVE_ONLY`]; sticky as the engine's flag was)
    revive_only: BTreeSet<LinkId>,
}

impl DarknessFeature {
    /// None when `xdr_darkness` is off or names no loaded zones file.
    pub fn from_ctx(
        sh: Arc<Shared>,
        settings: &Map<String, Value>,
        doc: Option<Arc<Value>>,
    ) -> Option<DarknessFeature> {
        let (_, knobs) = Knobs::from_settings(settings)?;
        let (rules, _) = load_rules(doc.as_deref()?);
        let on = |k: &str, sub: &str| {
            settings
                .get(k)
                .is_some_and(|c| c.get(sub).is_some_and(|v| js::truthy(Some(v))))
        };
        let netops = settings
            .get("xdr_netops")
            .is_some_and(|c| !c.is_null() && c.get("on") != Some(&Value::Bool(false)));
        let raid_layer = on("xdr_instance_beacon", "raid");
        Some(DarknessFeature {
            sh,
            dark: Darkness::new(rules, knobs),
            raid_layer,
            kill_seam: raid_layer || netops,
            raid_done: false,
            raid_due: None,
            kills: BTreeMap::new(),
            pending: Vec::new(),
            life_hold: BTreeMap::new(),
            revive_only: BTreeSet::new(),
        })
    }
}

/// The settings' zones file (None when darkness is off).
pub fn file_path(settings: &Map<String, Value>) -> Option<String> {
    Knobs::from_settings(settings).map(|(f, _)| f)
}

struct ApiEnv<'a, 'b> {
    api: &'a mut InstanceApi<'b>,
    raid_layer: bool,
    kill_seam: bool,
    raid_done: bool,
    raid_due: &'a mut Option<f64>,
    kills: &'a mut BTreeMap<u64, String>,
}

fn ctx_of(view: &InstanceView<'_>, m: M) -> MemberCtx {
    let mv = view.member(LinkId(m));
    let bubble = mv.as_ref().and_then(|x| x.entered_bubble.or(x.in_bubble));
    MemberCtx {
        scenario: Some(view.scenario().name.clone()),
        row: mv.as_ref().map(|x| x.activity_index as i64),
        bubble,
        tod: view
            .time_of_day_override()
            .or_else(|| view.config().time_of_day.for_bubble(bubble))
            .map(|t| t as f64),
    }
}

impl DarkEnv for ApiEnv<'_, '_> {
    fn now(&self) -> f64 {
        self.api.now() as f64 / 1000.0
    }
    fn age_s(&self, m: M) -> f64 {
        let view = self.api.view();
        view.member(LinkId(m))
            .map_or(0.0, |x| view.now().saturating_sub(x.joined_at) as f64 / 1000.0)
    }
    fn members(&self) -> Vec<M> {
        self.api.view().members().iter().map(|m| m.link.0).collect()
    }
    fn ctx(&self, m: M) -> MemberCtx {
        ctx_of(&self.api.view(), m)
    }
    fn activity_time(&self) -> Option<i64> {
        Some(self.api.view().activity_time() as i64)
    }
    fn per_s(&self) -> f64 {
        self.api.view().config().time_per_second as f64
    }
    fn beat(&mut self, _m: M, name: &str, rows: Vec<Value>, why: Value, delay_s: f64) {
        let rb = crate::bus::RunBeat {
            name: name.to_string(),
            rows,
            delay_ms: js::ms(delay_s),
            why: why.to_string(),
            see: Some(format!(
                "darkness {}",
                why.get("kind").and_then(Value::as_str).unwrap_or("")
            )),
            extra: None,
        };
        self.api.raise_any(crate::bus::RUN_BEAT, Arc::new(rb));
    }
    fn order(&mut self, m: M, bubble: i64, settle_s: f64, delay_s: f64) {
        let Ok(b) = u8::try_from(bubble) else { return };
        self.api.order_transfer(frontier_instance::TransferSpec {
            bubble: b,
            zone: None,
            targets: frontier_instance::OrderTargets::Links(vec![LinkId(m)]),
            targeted: true,
            delay_ms: js::ms(delay_s),
            settle_ms: Some(js::ms(settle_s)),
        });
    }
    fn spawn_block(&mut self, m: M, on: bool) -> bool {
        self.api.spawn_block(LinkId(m), on)
    }
    fn raid_active(&self) -> bool {
        self.raid_layer
    }
    fn raid_wipe(
        &mut self,
        m: M,
        rule: &str,
        members: usize,
        delay_s: f64,
        notice: &str,
    ) -> Option<RaidAnswer> {
        if !self.raid_layer || self.raid_done {
            return None;
        }
        let now = self.now();
        if let Some(due) = *self.raid_due {
            if now < due {
                return Some(RaidAnswer {
                    restart_in_s: due - now,
                    dup: true,
                });
            }
        }
        *self.raid_due = Some(now + delay_s);
        let view = self.api.view();
        let accounts: Vec<i64> = view
            .members()
            .iter()
            .map(|x| x.identity.account_id)
            .collect();
        let by = view.member(LinkId(m)).map(|x| x.identity.account_id);
        let ev = custom_event(
            "raid_wipe",
            json!({"account_ids": accounts, "by": by, "scenario": view.scenario().name, "rule": rule,
                   "members": members, "delay_s": delay_s, "notice": notice}),
        );
        self.api.publish(ev);
        Some(RaidAnswer {
            restart_in_s: delay_s,
            dup: false,
        })
    }
    fn schedule_kill(&mut self, m: M, rule: &str, after_s: f64) -> bool {
        if !self.kill_seam {
            return false;
        }
        self.kills.insert(KILL_BASE + m, rule.to_string());
        self.api.schedule_in(KILL_BASE + m, js::ms(after_s));
        true
    }
    fn kill(&mut self, m: M, why: &str) -> bool {
        let Some(id) = self.api.view().member(LinkId(m)).map(|x| x.identity) else {
            return false;
        };
        self.api.publish(custom_event(
            "netops_kill",
            json!({"account_id": id.account_id, "character_id": id.character_id, "why": why}),
        ));
        true
    }
    fn log(&mut self, _kind: &'static str, member: Option<M>, n: LogNote) {
        let n = match member {
            Some(m) => n.at(LinkId(m)),
            None => n,
        };
        self.api.log(n);
    }
}

/// The view-only env of a snapshot build: no effects but logs (kept for the next event).
struct ViewEnv<'a, 'b> {
    view: &'a InstanceView<'b>,
    raid_layer: bool,
    logs: &'a mut Vec<LogNote>,
}

impl DarkEnv for ViewEnv<'_, '_> {
    fn now(&self) -> f64 {
        self.view.now() as f64 / 1000.0
    }
    fn members(&self) -> Vec<M> {
        self.view.members().iter().map(|m| m.link.0).collect()
    }
    fn ctx(&self, m: M) -> MemberCtx {
        ctx_of(self.view, m)
    }
    fn activity_time(&self) -> Option<i64> {
        Some(self.view.activity_time() as i64)
    }
    fn per_s(&self) -> f64 {
        self.view.config().time_per_second as f64
    }
    fn beat(&mut self, _: M, _: &str, _: Vec<Value>, _: Value, _: f64) {}
    fn order(&mut self, _: M, _: i64, _: f64, _: f64) {}
    fn spawn_block(&mut self, _: M, _: bool) -> bool {
        false
    }
    fn raid_active(&self) -> bool {
        self.raid_layer
    }
    fn raid_wipe(&mut self, _: M, _: &str, _: usize, _: f64, _: &str) -> Option<RaidAnswer> {
        None
    }
    fn schedule_kill(&mut self, _: M, _: &str, _: f64) -> bool {
        false
    }
    fn kill(&mut self, _: M, _: &str) -> bool {
        false
    }
    fn log(&mut self, _: &'static str, member: Option<M>, n: LogNote) {
        self.logs.push(match member {
            Some(m) => n.at(LinkId(m)),
            None => n,
        });
    }
}

impl DarknessFeature {
    fn env<'a, 'b>(
        &'a mut self,
        api: &'a mut InstanceApi<'b>,
    ) -> (ApiEnv<'a, 'b>, &'a mut Darkness) {
        (
            ApiEnv {
                api,
                raid_layer: self.raid_layer,
                kill_seam: self.kill_seam,
                raid_done: self.raid_done,
                raid_due: &mut self.raid_due,
                kills: &mut self.kills,
            },
            &mut self.dark,
        )
    }
}

impl DarknessFeature {
    /// Y9: mark every member whose (scenario, row) names a raid rule (the Python's `_rule` on each snapshot / incident of the link)
    /// and tell the beacon layer once per member. A member not marked yet is asked again at the next event (as each snapshot did).
    fn sync_revive_only(&mut self, api: &mut InstanceApi<'_>) {
        let view = api.view();
        let scenario = view.scenario().name.clone();
        let mut new = Vec::new();
        for m in view.members() {
            if self.revive_only.contains(&m.link) {
                continue;
            }
            if let Some(r) = self.dark.revive_only_rule(
                Some(&scenario),
                Some(m.activity_index as i64),
                self.raid_layer,
            ) {
                new.push((m.link, r.id.clone()));
            }
        }
        for (link, rule) in new {
            self.revive_only.insert(link);
            api.log(
                LogNote::new("darkness_revive_only")
                    .at(link)
                    .s("rule", rule.clone())
                    .s("hint", "RAID-DZ xdr_revive_only: the beacon layer leaves this raider down for a revive (no stranded order)"),
            );
            api.raise_any(REVIVE_ONLY, Arc::new(ReviveOnly { link, rule }));
        }
    }
}

impl Feature for DarknessFeature {
    fn name(&self) -> &'static str {
        "darkness"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        for n in std::mem::take(&mut self.pending) {
            api.log(n);
        }
        if let InstanceEvent::MemberLeft { link, .. } = ev {
            self.revive_only.remove(link);
        } else {
            self.sync_revive_only(api);
        }
        match ev {
            InstanceEvent::Incident { link, incident } => {
                let words = self.sh.words.clone();
                let (mut env, dark) = self.env(api);
                for record in &incident.records {
                    let ints: Vec<i64> = record.iter().map(|v| *v as i64).collect();
                    let mut names = words.names(record);
                    if incident.records.len() == 1 {
                        for n in &incident.names {
                            if !names.contains(n) {
                                names.push(n.clone());
                            }
                        }
                    }
                    dark.incident(&mut env, link.0, &ints, &names);
                }
            }
            InstanceEvent::MemberLeft { link, .. } => {
                self.life_hold.remove(link);
                let (mut env, dark) = self.env(api);
                dark.leave(&mut env, link.0);
            }
            InstanceEvent::Timer { key } if *key >= KILL_BASE => {
                if let Some(rule) = self.kills.remove(key) {
                    let (mut env, dark) = self.env(api);
                    dark.kill_due(&mut env, key - KILL_BASE, &rule);
                }
            }
            InstanceEvent::Custom { .. } => {
                if let Some((FELL_OUT, f)) = ev.payload::<FellOut>() {
                    let (m, why) = (f.link.0, f.why.clone());
                    let (mut env, dark) = self.env(api);
                    dark.fell_out(&mut env, m, &why);
                }
            }
            InstanceEvent::Command { name, .. } if name == "darkness_raid_done" => {
                self.raid_done = true;
            }
            InstanceEvent::Command { name, .. } if name == "darkness_raid_reset" => {
                self.raid_done = false;
                self.raid_due = None;
            }
            _ => {}
        }
    }

    fn contribute(&mut self, req: &RowRequest, view: &InstanceView<'_>, rows: &mut Vec<SensorRow>) {
        let RowRequest::Snapshot { link, bubble, .. } = *req else {
            return;
        };
        let kinds: Vec<&crate::SlotInfo> = match bubble {
            Some(b) => self.sh.slots.bubble(b as i32),
            None => self
                .sh
                .slots
                .all()
                .iter()
                .filter(|s| s.bubble < 0)
                .collect(),
        };
        let kinds: Vec<&crate::SlotInfo> = kinds
            .into_iter()
            .filter(|s| s.key.kind == HARD_WIPE_TYPE)
            .collect();
        let snap: Vec<SnapSlot> = kinds
            .iter()
            .map(|s| SnapSlot {
                kind: s.key.kind,
                record: s.record,
            })
            .collect();
        let mut env = ViewEnv {
            view,
            raid_layer: self.raid_layer,
            logs: &mut self.pending,
        };
        let out = self.dark.snapshot(&mut env, link.0, bubble, &snap);
        for (s, h) in kinds.iter().zip(out.hard) {
            let Some((a, b, timer, mark)) = h else {
                continue;
            };
            lay_row(
                rows,
                SensorRow {
                    slot: s.key,
                    auth: s.auth.unwrap_or(HARD_WIPE_AUTH),
                    body: RowBody::Value(hard_wipe_record(a, b, timer, mark)),
                    reset: true,
                    sense: s.sense.is_some(),
                },
            );
        }
        self.life_hold.insert(link, out.life_hold);
    }

    fn lifetime_state(&mut self, req: &RowRequest, _view: &InstanceView<'_>, state: u8) -> u8 {
        match req {
            RowRequest::Snapshot { link, .. } if self.life_hold.get(link) == Some(&true) => 0,
            _ => state,
        }
    }
}
