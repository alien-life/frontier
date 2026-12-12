//! The Feature API: how game logic plugs into an instance instead of monkeypatching `Engine` (the Python's 81 handler modules
//! replace Engine methods at import: 16 wrap `on_tick`, 14 `_script_event`, 7 `_beat_tick`, 6 `_respawn_policy`, ...; see
//! notes/NOTES_W5.md for the mapping table).
//!
//! A feature is a value registered on the instance in an explicit order. It gets:
//! * [`InstanceEvent`]s, in registration order, through [`Feature::on_event`] with an [`InstanceApi`]: a read-only view of the
//!   instance plus the DEFINED mutations (send rows, schedule its own timers, order a transfer, set the time of day, hold the
//!   leaver purge, remove a member, push a membership, publish a world event, raise an event for the other features, log);
//! * row requests, through [`Feature::contribute`], while a snapshot or a spawn update is being built (read-only view; it
//!   appends the sensor rows it owns).
//!
//! Events a feature raises (or that its mutations cause) are queued and dispatched after the current one, to every feature
//! in order: no re-entrancy, deterministic. A feature keeps its own state (per member: a map keyed by [`LinkId`], cleaned on
//! [`InstanceEvent::MemberLeft`]) - the replacement of the 78 `engine.__dict__` scratch entries.

use std::any::Any;
use std::sync::Arc;

use crate::config::{InstanceConfig, ScenarioInfo};
use crate::core::{Core, Order};
use crate::msg::*;
use crate::timers::TimerId;
use crate::types::*;

/// What happened in the instance. Owned data, cheap to clone (big payloads behind `Arc`).
#[derive(Clone, Debug, PartialEq)]
pub enum InstanceEvent {
    /// a link joined (its join burst went out); the Python: `_attach` + the first member tick
    /// `activity_index`: the activity the member launched (its link's own 0x06 via `Instance::set_join_activity`, else the
    /// instance's ScenarioInfo.activity_index - a fireteam follower serves the creator's activity)
    MemberJoined {
        link: LinkId,
        index: u8,
        activity_index: i32,
    },
    /// a member left (`LEAVE_LISTENERS`, `_leave` wrappers, `Instance.leave` wrappers, DC2-7 take-back, `_mm_regroup`).
    /// `emptied`: bubbles it was in or held that no remaining member is in; `was_mm_host`: it had the lowest member index
    MemberLeft {
        link: LinkId,
        index: u8,
        identity: JoinIdentity,
        reason: LeaveReason,
        emptied: Vec<u8>,
        was_mm_host: bool,
        remaining: usize,
    },
    /// a kind 21 with its transfer block (after the ack went out); proximity records included (sub-stage 1-3)
    TransferReported { link: LinkId, block: TransferBlock },
    /// `_note_in_bubble`: the client says it is in `bubble` (kind 17 entry, kind 21 arrival)
    InBubble {
        link: LinkId,
        bubble: u8,
        previous: Option<u8>,
    },
    /// a real snapshot named `bubble` (the Python's `_script_event("bubble")` from `_snapshot`)
    BubbleEntered {
        link: LinkId,
        bubble: u8,
        previous: Option<u8>,
        regrant: bool,
    },
    /// any snapshot went out to `link`: a real entry or a waited / global one (`bubble` None = global slots only). The
    /// Python's `_snapshot` tail, where the member's own player sensor row goes to the others the FIRST time any snapshot
    /// goes out, real or not (X9: the joiner's row at its waited start-bubble snapshot, G1 08:55Z). After the authority
    /// update to the others, before [`InstanceEvent::BubbleEntered`].
    SnapshotSent {
        link: LinkId,
        bubble: Option<u8>,
        entry: bool,
    },
    /// authority rows changed at an entry
    AuthorityChanged { bubbles: Vec<u8> },
    /// the spawn Lifetime row went out (`_script_event("spawn")`)
    Spawned { link: LinkId, bubble: Option<u8> },
    /// a transfer order moved on a member (1 started / 3 arrived / 0 over)
    OrderState {
        link: LinkId,
        state: u8,
        handle: i32,
    },
    /// kind 36, with the lag since that generation was sent (STALL2-11's metric)
    MembershipAcked {
        link: LinkId,
        generation: u32,
        lag_ms: Option<Millis>,
    },
    /// kind 6 (squads, monitors, encounters, zone, peer watch)
    Sense {
        link: LinkId,
        update: Arc<SenseUpdate>,
    },
    /// kind 18 (kills, deaths, triggers, chests)
    Incident {
        link: LinkId,
        incident: Arc<Incident>,
    },
    /// other client kinds (44 report_lag_switch, 45, 37, ...)
    ClientOther { link: LinkId, kind: u32 },
    /// this feature's own timer (delivered only to the feature that scheduled it)
    Timer { key: u64 },
    /// an outside command for features (chat commands, enc_ctl, admin)
    Command { name: String, args: Vec<String> },
    /// raised by a feature (the Python's `_script_event` kinds between handlers: squad_kill, squad_wiped, beat fired, ...).
    /// A typed payload ([`InstanceApi::raise_any`]) travels as `Record::Other`; read it with [`InstanceEvent::payload`].
    Custom {
        topic: String,
        from: &'static str,
        data: Record,
    },
    /// Sensor rows features put on the wire (V5, wave 2): `send_rows` / `broadcast_rows` (one event per call, every receiver
    /// named) and the rows features contributed to a snapshot or a spawn update. The Python noted every squad row the host sent
    /// (`_note_squad_order`: what the host asked for, so a fall it caused is not a kill; the generations an encounter places
    /// above); here any feature can follow what went out without owning the sender.
    RowsSent {
        to: Vec<LinkId>,
        rows: Arc<Vec<SensorRow>>,
        source: RowsSource,
    },
}

/// Where the rows of [`InstanceEvent::RowsSent`] went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowsSource {
    /// a feature's own delta (`send_rows` / `broadcast_rows`)
    Feature,
    /// contributed to a real or waited snapshot
    Snapshot,
    /// contributed to the spawn update
    Spawn,
}

impl InstanceEvent {
    /// The typed payload of a [`InstanceEvent::Custom`] raised with [`InstanceApi::raise_any`]: (topic, payload).
    pub fn payload<T: Any + Send + Sync>(&self) -> Option<(&str, &T)> {
        match self {
            InstanceEvent::Custom {
                topic,
                data: Record::Other(v),
                ..
            } => v.0.downcast_ref::<T>().map(|p| (topic.as_str(), p)),
            _ => None,
        }
    }
}

/// A row request during a snapshot / spawn build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowRequest {
    /// `entry`: a real bubble entry (sandbox sections place only then)
    Snapshot {
        link: LinkId,
        bubble: Option<u8>,
        entry: bool,
    },
    Spawn {
        link: LinkId,
        bubble: Option<u8>,
    },
}

pub trait Feature: Send {
    fn name(&self) -> &'static str;
    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>);
    /// Rows this feature adds to a snapshot or spawn update being built (none by default).
    fn contribute(
        &mut self,
        _req: &RowRequest,
        _view: &InstanceView<'_>,
        _rows: &mut Vec<SensorRow>,
    ) {
    }
    /// The Lifetime state of a snapshot being built (asked after [`Feature::contribute`]; `state` = what the core or an earlier
    /// feature chose). darkness_x360's hold: 0 (no spawn) while a member's wipe is out (the Python set the Lifetime body's +0x0
    /// in `snapshot_rows`). Default: unchanged.
    fn lifetime_state(&mut self, _req: &RowRequest, _view: &InstanceView<'_>, state: u8) -> u8 {
        state
    }
}

/// The registered features, in dispatch order.
#[derive(Default)]
pub struct FeatureSet {
    pub(crate) list: Vec<Box<dyn Feature>>,
}

impl FeatureSet {
    pub(crate) fn contribute(&mut self, req: &RowRequest, core: &Core) -> Vec<SensorRow> {
        let view = InstanceView { core };
        let mut rows = Vec::new();
        for f in self.list.iter_mut() {
            f.contribute(req, &view, &mut rows);
        }
        rows
    }

    pub(crate) fn lifetime_state(&mut self, req: &RowRequest, state: u8, core: &Core) -> u8 {
        let view = InstanceView { core };
        self.list
            .iter_mut()
            .fold(state, |s, f| f.lifetime_state(req, &view, s))
    }
}

/// One member as features see it.
#[derive(Clone, Debug, PartialEq)]
pub struct MemberView {
    pub link: LinkId,
    pub index: u8,
    pub identity: JoinIdentity,
    /// where the client says it is (`in_bubble`)
    pub in_bubble: Option<u8>,
    /// the bubble of its last real snapshot (authority; a shared instance's bubble entry only - None in a solo instance)
    pub entered_bubble: Option<u8>,
    /// the bubble of its last snapshot, in either mode (`Engine.snapshot_bubble`; None = none yet, or one before a bubble)
    pub snapshot_bubble: Option<u8>,
    pub spawned: bool,
    pub entity_epoch: u8,
    pub order: Option<Order>,
    pub record: Arc<Record>,
    pub last_rx: Millis,
    pub joined_at: Millis,
    pub acked_generation: Option<u32>,
    pub in_flight: bool,
    pub activity_index: i32,
    /// the time of day of the member's last Lifetime row (`Engine.tod_sent`)
    pub tod_sent: Option<f32>,
}

/// Read-only view of an instance.
pub struct InstanceView<'a> {
    pub(crate) core: &'a Core,
}

impl<'a> InstanceView<'a> {
    pub fn now(&self) -> Millis {
        self.core.now
    }

    /// unix ms (the instance's creation-time offset applied to `now`)
    pub fn wall_ms(&self) -> i64 {
        self.core.now as i64 + self.core.info.wall_offset_ms
    }

    pub fn activity_time(&self) -> u32 {
        self.core.activity_time()
    }

    pub fn host_id(&self) -> u64 {
        self.core.info.host_id
    }

    pub fn scenario(&self) -> &ScenarioInfo {
        &self.core.info.scenario
    }

    pub fn config(&self) -> &InstanceConfig {
        &self.core.cfg
    }

    pub fn generation(&self) -> u32 {
        self.core.generation
    }

    pub fn time_of_day_override(&self) -> Option<f32> {
        self.core.tod_override
    }

    /// Live members in member-index order.
    pub fn members(&self) -> Vec<MemberView> {
        self.core
            .live()
            .into_iter()
            .filter_map(|l| self.member(l))
            .collect()
    }

    pub fn member(&self, link: LinkId) -> Option<MemberView> {
        let m = self.core.member(link)?;
        Some(MemberView {
            link: m.link,
            index: m.index,
            identity: m.identity,
            in_bubble: m.in_bubble,
            entered_bubble: m.inst_bubble,
            snapshot_bubble: m.snapshot_bubble,
            spawned: m.spawn_sent,
            entity_epoch: m.entity_epoch,
            order: m.transfer,
            record: m.record.clone(),
            last_rx: m.last_rx,
            joined_at: m.joined_at,
            acked_generation: m.acked_generation,
            in_flight: m.in_flight(),
            activity_index: m.activity_index,
            tod_sent: m.tod_sent,
        })
    }

    pub fn member_by_account(&self, account_id: i64) -> Option<MemberView> {
        self.members()
            .into_iter()
            .find(|m| m.identity.account_id == account_id)
    }

    /// The machine holding a bubble's authority (64 = domain).
    pub fn holder(&self, bubble: u8) -> Option<MachineId> {
        self.core.held_by(bubble)
    }

    pub fn authority(&self) -> AuthTable {
        self.core.table()
    }

    /// The reservations (R216 reserve_peers): (member index, identity) in index order. fireteam_broker's `already_joining` and
    /// fireteam_x360's co_located read them (X1's request).
    pub fn reserved(&self) -> Vec<(u8, JoinIdentity)> {
        self.core.reserved_identities()
    }

    /// Members whose client says it is in `bubble`.
    pub fn members_in(&self, bubble: u8) -> Vec<LinkId> {
        self.members()
            .into_iter()
            .filter(|m| m.in_bubble == Some(bubble))
            .map(|m| m.link)
            .collect()
    }
}

/// A feature's handle on the instance during one event: the view plus the defined mutations.
pub struct InstanceApi<'a> {
    pub(crate) core: &'a mut Core,
    pub(crate) me: usize,
    pub(crate) name: &'static str,
}

impl<'a> InstanceApi<'a> {
    pub fn view(&self) -> InstanceView<'_> {
        InstanceView { core: self.core }
    }

    pub fn now(&self) -> Millis {
        self.core.now
    }

    /// Sensor rows (and optionally a Lifetime row) to one member (`_run_beat` / a beat's rows to one link).
    pub fn send_rows(&mut self, to: LinkId, lifetime: Option<LifetimeRow>, rows: Vec<SensorRow>) {
        self.core.feature_rows_to(&[to], lifetime, rows);
    }

    /// The same rows to these members (a beat's rows to the members of one bubble, a loot share).
    pub fn send_rows_to(&mut self, to: &[LinkId], rows: Vec<SensorRow>) {
        let live: Vec<LinkId> = to
            .iter()
            .copied()
            .filter(|l| self.core.member(*l).is_some())
            .collect();
        self.core.feature_rows_to(&live, None, rows);
    }

    /// The same rows to every member (the Python's SHARED_STEPS "beat" / "rows" relay).
    pub fn broadcast_rows(&mut self, rows: Vec<SensorRow>) {
        let to = self.core.live();
        self.core.feature_rows_to(&to, None, rows);
    }

    /// A Lifetime row for this member in `state`, with the instance's time of day and spawn override (Lifetime 8 ends the
    /// activity: the chain / darkness wipe paths).
    pub fn lifetime(&self, link: LinkId, state: u8) -> LifetimeRow {
        let bubble = self.core.member(link).and_then(|m| m.snapshot_bubble);
        self.core.lifetime_for(link, state, bubble)
    }

    /// This feature's timer `key` at `at` (re-setting moves it).
    pub fn schedule_at(&mut self, key: u64, at: Millis) {
        self.core.timers.set(TimerId::Feature(self.me, key), at);
    }

    pub fn schedule_in(&mut self, key: u64, delay: Millis) {
        let at = self.core.now + delay;
        self.schedule_at(key, at);
    }

    pub fn cancel(&mut self, key: u64) {
        self.core.timers.cancel(TimerId::Feature(self.me, key));
    }

    pub fn is_scheduled(&self, key: u64) -> bool {
        self.core.timers.is_set(TimerId::Feature(self.me, key))
    }

    /// `_order_transfer`: a host transfer order. -> the members given it
    pub fn order_transfer(&mut self, spec: TransferSpec) -> Vec<LinkId> {
        self.core.order_transfer(spec)
    }

    /// The instance's time of day (None = the setting's pin again): Lifetime deltas to the members whose value moved.
    pub fn set_time_of_day(&mut self, value: Option<f32>) {
        self.core.set_time_of_day(value);
    }

    /// FR22-2 `pin_bubbles`: these bubbles keep the setting's pin (ah_time_of_day) whatever the instance's time of day is
    /// (cosmo_roam `_extra_time_of_day`); members in them get their Lifetime delta now when their value moves.
    pub fn set_time_of_day_pins(&mut self, bubbles: std::collections::BTreeSet<u8>) {
        self.core.set_time_of_day_pins(bubbles);
    }

    /// `LEAVER_PURGE_HOLDS` as state: while a hold is set, this member gets no leaver claim / fallback purge / handoff purge
    /// (claims wait); clearing it lets them go.
    /// instance_fireteam_x360 ENTER-1 `_install_lifetime_hold`: while `now` is inside `window` (instance ms) the member gets no
    /// time-of-day Lifetime row (its launch's Lifetime 8 went out); None ends it.
    pub fn hold_time_of_day(&mut self, link: LinkId, window: Option<(Millis, Millis)>) {
        self.core.hold_time_of_day(link, window);
    }

    pub fn set_purge_hold(&mut self, link: LinkId, reason: Option<String>) {
        self.core.set_purge_hold(link, reason);
    }

    /// join_watchdog_x360: boot this member to orbit (generation + 1; a membership to it alone whose own entry carries +0x248 =
    /// `reason`, `Membership.boot`). It stays a member (the watchdog removes it later with [`InstanceApi::remove_member`]).
    /// -> false when the link is no member.
    pub fn boot_member(&mut self, link: LinkId, reason: u8) -> bool {
        self.core.boot_member(link, reason)
    }

    /// darkness_x360 `_spawn_block` (RAID-DZ spawn_block / wipe_block): generation + 1 and a membership to this member alone whose
    /// spawn-block byte (+0x5009) is 1 (`on`: no spawn at all, the client's own wipe screen) or 0 (off), `Membership.spawn_block`.
    /// The next ordinary membership carries the default byte again (the Python set it for one build). -> false: no member.
    pub fn spawn_block(&mut self, link: LinkId, on: bool) -> bool {
        self.core.spawn_block(link, on)
    }

    /// The member leaves (as kind 14; join watchdog, admin, reset-instance).
    pub fn remove_member(&mut self, link: LinkId) {
        self.core.leave(link, LeaveReason::Kicked);
    }

    /// A membership now (the fireteam layer's reservation push, the Crucible seeding): generation + 1, each member its own body.
    pub fn push_membership(&mut self) {
        let source = self.core.live().first().copied();
        self.core
            .broadcast_membership(source, MembershipReason::Feature);
    }

    pub fn publish(&mut self, ev: WorldEvent) {
        self.core.out.push(Output::Event(ev));
    }

    /// An event for every feature (after this one).
    pub fn raise(&mut self, topic: impl Into<String>, data: Record) {
        let from = self.name;
        self.core.events.push_back((
            None,
            InstanceEvent::Custom {
                topic: topic.into(),
                from,
                data,
            },
        ));
    }

    /// An event with a typed payload for every feature (after this one): the content features' own messages (a run-time beat
    /// asked of the script, a squad kill, a Sense change) without encoding them into a [`Record`].
    pub fn raise_any(&mut self, topic: impl Into<String>, payload: Arc<dyn Any + Send + Sync>) {
        let from = self.name;
        self.core.events.push_back((
            None,
            InstanceEvent::Custom {
                topic: topic.into(),
                from,
                data: Record::Other(OpaqueValue(payload)),
            },
        ));
    }

    pub fn log(&mut self, note: LogNote) {
        self.core.log(note);
    }
}
