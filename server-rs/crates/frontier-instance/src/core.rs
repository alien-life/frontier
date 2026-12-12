//! The instance core: members, membership rows and transfer acks, bubbles and authority, entity indices / claims / purges,
//! entity epochs and lockstep, transfer orders, time of day, and the timers that replace the Python's per-link polling. A port
//! of the instance parts of `destiny_re/server/sre_server/activityhost.py` (`Instance`, `EntityPool`, the `Engine` methods
//! named on each function below). Rows of content (sandbox placements, beats, HUD) are the features'.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use crate::config::{
    IndexScheme, InstanceConfig, LeaverPurgeMode, LevelKind, MemberIndexReuse, Mode,
    ReservationMasks, ScenarioInfo, SharedClaims, SharedPromote, TransferScope,
};
use crate::entity::{EntityMask, EntityPool, ENTITY_INDICES};
use crate::feature::{FeatureSet, InstanceEvent, RowRequest, RowsSource};
use crate::msg::*;
use crate::timers::{CoreTimer, TimerId, TimerQueue};
use crate::types::*;

/// A transfer order in force on one member (`Engine.transfer`): state 1 (go), 3 (arrived: respawn), 0 (over).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Order {
    pub handle: i32,
    pub sync: u8,
    pub state: u8,
    pub at: Millis,
    pub zone: Option<u32>,
    pub settle_ms: Millis,
}

impl Order {
    fn msg(&self) -> OrderMsg {
        OrderMsg {
            state: self.state,
            sync: self.sync,
            handle: self.handle,
            zone: self.zone,
        }
    }
}

/// An order not started yet (`queued_orders` / `pending_order`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QueuedOrder {
    handle: i32,
    zone: Option<u32>,
    settle_ms: Millis,
    due: Millis,
    sync: Option<u8>,
    targeted: bool,
}

/// CRASH-P2: a pending claim of a leaver's indices for this member's console (`_pending_leaver_claim`).
#[derive(Clone, Debug)]
struct LeaverClaim {
    mask: EntityMask,
    owner: u8,
    from_index: u8,
    at: Millis,
    due: Millis,
    sent_at: Option<Millis>,
    sends: u8,
    held: Option<String>,
}

#[derive(Clone, Debug)]
struct ClaimBatch {
    mask: EntityMask,
    bubbles: Vec<u8>,
}

/// One member (one host link that joined). Python: the per-link `Engine` fields that concern the instance.
#[derive(Clone, Debug)]
pub(crate) struct Member {
    pub link: LinkId,
    pub index: u8,
    /// the activity this member launched (its own 0x06, else the instance's: `(self.manager or {}).get("activity_index")`)
    pub activity_index: i32,
    pub identity: JoinIdentity,
    pub joined_at: Millis,
    pub last_rx: Millis,
    pub last_sent: Millis,
    /// the merged kind-21 record (`client_data`)
    pub record: Arc<Record>,
    /// bubbles named as a transfer destination (`entered`)
    entered: BTreeSet<u8>,
    /// the bubble the client is in / heading for (`bubble`), and the one it last asked state for (`refresh_bubble`)
    pub bubble: Option<u8>,
    pub refresh_bubble: Option<u8>,
    /// `_note_in_bubble`: the bubble the client says it is in (kind 17 entry / kind 21 arrival)
    pub in_bubble: Option<u8>,
    /// the bubble its last real snapshot named (authority bookkeeping, `Instance.enter`)
    pub inst_bubble: Option<u8>,
    pub snapshot_bubble: Option<u8>,
    auth_seq: BTreeMap<u8, u16>,
    auth_left: BTreeSet<u8>,
    abdicated_rows: BTreeSet<u8>,
    grant_before_entry: Option<u8>,
    pub entity_epoch: u8,
    entity_owner: u8,
    claims_pending: u32,
    claim_batch: BTreeMap<u8, ClaimBatch>,
    purged_back: Vec<(Millis, EntityMask)>,
    /// slices scheme: indices of its slice it does not hold (freed by kind 20 or never granted)
    index_pool: EntityMask,
    indices_ever: EntityMask,
    leaver_claims: Vec<LeaverClaim>,
    pub transfer: Option<Order>,
    pending_order: Option<QueuedOrder>,
    queued_orders: Vec<QueuedOrder>,
    transfer_sync: u8,
    snapshot_at: Option<Millis>,
    pub spawn_sent: bool,
    pub(crate) tod_sent: Option<f32>,
    /// instance_fireteam ENTER-1 `_install_lifetime_hold`: no time-of-day Lifetime row while `now` is in this window (a feature's)
    tod_hold: Option<(Millis, Millis)>,
    snapshot_wait: Option<i32>,
    snapshot_wait_fired: bool,
    /// set by features (`LEAVER_PURGE_HOLDS`)
    purge_hold: Option<String>,
    /// kind 36: the last generation it acknowledged and when generations were sent (ack lag)
    pub acked_generation: Option<u32>,
    sent_generations: VecDeque<(u32, Millis)>,
    /// silent past the timeout with nobody to reap it (no other member, no own-timer setting): reaped at the next join
    overdue: bool,
}

impl Member {
    fn new(link: LinkId, index: u8, identity: JoinIdentity, now: Millis, epoch: u8) -> Member {
        Member {
            activity_index: -1,
            link,
            index,
            identity,
            joined_at: now,
            last_rx: now,
            last_sent: now,
            record: Arc::new(Record::default()),
            entered: BTreeSet::new(),
            bubble: None,
            refresh_bubble: None,
            in_bubble: None,
            inst_bubble: None,
            snapshot_bubble: None,
            auth_seq: BTreeMap::new(),
            auth_left: BTreeSet::new(),
            abdicated_rows: BTreeSet::new(),
            grant_before_entry: None,
            entity_epoch: epoch,
            entity_owner: 3,
            claims_pending: 0,
            claim_batch: BTreeMap::new(),
            purged_back: Vec::new(),
            index_pool: EntityMask::new(),
            indices_ever: EntityMask::new(),
            leaver_claims: Vec::new(),
            transfer: None,
            pending_order: None,
            queued_orders: Vec::new(),
            transfer_sync: 0,
            snapshot_at: None,
            spawn_sent: false,
            tod_sent: None,
            tod_hold: None,
            snapshot_wait: None,
            snapshot_wait_fired: false,
            purge_hold: None,
            acked_generation: None,
            sent_generations: VecDeque::new(),
            overdue: false,
        }
    }

    pub fn machine(&self) -> MachineId {
        self.identity.machine
    }

    /// ah_heir_guard (a) `_transfer_in_flight`: a server order queued / pending / active, or its last kind 21 names another
    /// destination at sub-stage 4 or more (sub-stages 1-3 are proximity records: the client stays in its bubble, BA-1).
    pub fn in_flight(&self) -> bool {
        if self.transfer.is_some() || self.pending_order.is_some() || !self.queued_orders.is_empty()
        {
            return true;
        }
        match TransferBlock::of(&self.record) {
            Some(b) => {
                b.destination
                    .is_some_and(|d| d >= 0 && handle_index(d) != self.inst_bubble)
                    && b.sub_stage.is_some_and(|s| s >= 4)
            }
            None => false,
        }
    }

    /// BT2-G1 `_entry_reported`: its transfer record says it has entered `bubble`.
    fn entry_reported(&self, bubble: u8, block: Option<TransferBlock>) -> bool {
        let Some(b) = block.or_else(|| TransferBlock::of(&self.record)) else {
            return false;
        };
        if !b.sub_stage.is_some_and(|s| s >= 4) {
            return false;
        }
        match b.destination {
            Some(d) if d >= 0 => handle_index(d) == Some(bubble),
            _ => b
                .source
                .is_some_and(|s| s >= 0 && handle_index(s) == Some(bubble)),
        }
    }

    fn feature_hold(&self) -> Option<String> {
        self.purge_hold.clone()
    }
}

#[derive(Clone, Copy, Debug)]
struct AuthEntry {
    machine: Option<MachineId>,
    sequence: u16,
}

#[derive(Clone, Debug)]
struct Reservation {
    index: u8,
    identity: JoinIdentity,
    by: u8,
    at: Millis,
}

/// Instance-wide facts given at creation.
#[derive(Clone, Debug)]
pub struct InstanceInfo {
    pub host_id: u64,
    pub scenario: ScenarioInfo,
    /// wall clock (unix ms) = now + this; for features that follow the wall clock (the day cycle)
    pub wall_offset_ms: i64,
}

pub struct Core {
    pub(crate) cfg: InstanceConfig,
    pub(crate) info: InstanceInfo,
    pub(crate) lockstep: bool,
    pub(crate) sim_bubble: bool,
    pub(crate) created: Millis,
    pub(crate) now: Millis,
    pub(crate) members: BTreeMap<LinkId, Member>,
    /// member index -> link (None = free, a leaver's or a reservation's)
    entries: Vec<Option<LinkId>>,
    reserved: BTreeMap<MachineId, Reservation>,
    pub(crate) generation: u32,
    authority: BTreeMap<u8, AuthEntry>,
    unabdicated: BTreeMap<u8, MachineId>,
    release_to: BTreeMap<MachineId, BTreeMap<u8, u16>>,
    acks: BTreeMap<i32, BTreeMap<u8, u8>>,
    ack_order: Vec<i32>,
    pool: EntityPool,
    transfer_sync: u8,
    pub(crate) tod_override: Option<f32>,
    /// FR22-2 pin_bubbles: bubbles that keep the setting's pin (ah_time_of_day) while the instance's time of day cycles
    pub(crate) tod_pins: BTreeSet<u8>,
    pub(crate) timers: TimerQueue,
    pub(crate) out: Vec<Output>,
    /// (target feature or all, event) waiting for dispatch
    pub(crate) events: VecDeque<(Option<usize>, InstanceEvent)>,
    /// the member link whose input / core timer is being handled (stamped on log lines that name none)
    pub(crate) cause: Option<LinkId>,
    /// the bubbles with a sensor dump (None = all): `Instance::set_dumped_bubbles`
    pub(crate) dumped: Option<Vec<u8>>,
    /// `Instance::set_join_activity`: the activity index a link's own 0x06 named, taken at its join
    pub(crate) join_activity: BTreeMap<LinkId, i32>,
}

fn guard_epoch_ahead(top: u8, s: u8) -> bool {
    let d = s.wrapping_sub(top);
    d > 0 && d < 128
}

impl Core {
    pub fn new(cfg: InstanceConfig, info: InstanceInfo, now: Millis) -> Core {
        let lockstep = cfg.epoch_lockstep.resolve(&info.scenario.name);
        let sim_bubble = cfg.sim_mask.resolve(&info.scenario.name);
        Core {
            cfg,
            info,
            lockstep,
            sim_bubble,
            created: now,
            now,
            members: BTreeMap::new(),
            entries: Vec::new(),
            reserved: BTreeMap::new(),
            generation: 0,
            authority: BTreeMap::new(),
            unabdicated: BTreeMap::new(),
            release_to: BTreeMap::new(),
            acks: BTreeMap::new(),
            ack_order: Vec::new(),
            pool: EntityPool::default(),
            transfer_sync: 0,
            tod_override: None,
            tod_pins: BTreeSet::new(),
            timers: TimerQueue::default(),
            out: Vec::new(),
            events: VecDeque::new(),
            cause: None,
            dumped: None,
            join_activity: BTreeMap::new(),
        }
    }

    fn shared(&self) -> bool {
        self.cfg.mode == Mode::Shared
    }

    pub(crate) fn emit(&mut self, ev: InstanceEvent) {
        self.events.push_back((None, ev));
    }

    pub(crate) fn log(&mut self, mut note: LogNote) {
        if note.link.is_none() {
            note.link = self.cause;
        }
        self.out.push(Output::Log(note));
    }

    /// `Engine._time`: activity time units since the instance was created (one clock for every member).
    pub fn activity_time(&self) -> u32 {
        (self.now.saturating_sub(self.created) * self.cfg.time_per_second as u64 / 1000) as u32
    }

    /// Members in member-index order (Python `Instance.live()` order).
    pub(crate) fn live(&self) -> Vec<LinkId> {
        self.entries
            .iter()
            .flatten()
            .copied()
            .filter(|l| self.members.contains_key(l))
            .collect()
    }

    pub(crate) fn send(&mut self, to: LinkId, msg: HostMsg) {
        let Some(m) = self.members.get_mut(&to) else {
            return;
        };
        m.last_sent = self.now;
        if let HostMsg::Membership(b) = &msg {
            m.sent_generations.push_back((b.generation, self.now));
            while m.sent_generations.len() > 64 {
                m.sent_generations.pop_front();
            }
        }
        self.out.push(Output::Send { to, msg });
    }

    // ---- authority (Instance.grant / enter / leave / table_entries / promoted_for) ----

    pub(crate) fn held_by(&self, bubble: u8) -> Option<MachineId> {
        self.authority.get(&bubble).and_then(|r| r.machine)
    }

    fn grant(&mut self, bubble: u8, machine: Option<MachineId>, guard: bool) {
        let row = self.authority.entry(bubble).or_insert(AuthEntry {
            machine: None,
            sequence: 0,
        });
        let before = row.machine;
        row.machine = machine;
        row.sequence = row.sequence.wrapping_add(1);
        let seq = row.sequence;
        if guard {
            // ah_heir_guard (b): a row taken from a machine that never abdicated it is released to it
            if let Some(b) = before {
                if Some(b) != machine && self.unabdicated.get(&bubble) == Some(&b) {
                    self.release_to.entry(b).or_default().insert(bubble, seq);
                }
            }
            match machine {
                Some(m) => {
                    self.unabdicated.insert(bubble, m);
                }
                None => {
                    self.unabdicated.remove(&bubble);
                }
            }
        }
    }

    fn heir(&self, leaver: LinkId, bubble: u8) -> Option<MachineId> {
        let guard = self.cfg.heir_guard;
        self.live()
            .into_iter()
            .filter(|l| *l != leaver)
            .filter_map(|l| self.members.get(&l))
            .find(|m| {
                (bubble == DOMAIN || m.inst_bubble == Some(bubble)) && !(guard && m.in_flight())
            })
            .map(|m| m.machine())
    }

    /// `Instance.enter`: a member's snapshot names `bubble` -> the bubbles whose row changed.
    fn enter_bubble(&mut self, link: LinkId, bubble: u8, regrant: bool) -> Vec<u8> {
        let guard = self.cfg.heir_guard;
        let Some(m) = self.members.get_mut(&link) else {
            return vec![];
        };
        let prev = m.inst_bubble;
        m.inst_bubble = Some(bubble);
        let machine = m.machine();
        let mut changed = Vec::new();
        if let Some(p) = prev {
            if p != bubble && self.held_by(p) == Some(machine) {
                let heir = self.heir(link, p);
                self.grant(p, heir, guard);
                changed.push(p);
            }
        }
        if self.held_by(bubble).is_none() || (regrant && self.held_by(bubble) == Some(machine)) {
            self.grant(bubble, Some(machine), guard);
            changed.push(bubble);
        }
        changed
    }

    /// `Instance.leave` (the member is already out of `members`): -> the bubbles whose row changed.
    fn leave_authority(&mut self, leaver: &Member) -> Vec<u8> {
        let guard = self.cfg.heir_guard;
        let machine = leaver.machine();
        let twins: Vec<Option<u8>> = if self.cfg.gone_owner {
            self.members
                .values()
                .filter(|m| m.machine() == machine)
                .map(|m| m.inst_bubble)
                .collect()
        } else {
            vec![]
        };
        let mut changed = Vec::new();
        let rows: Vec<u8> = self
            .authority
            .iter()
            .filter(|(_, r)| r.machine == Some(machine))
            .map(|(b, _)| *b)
            .collect();
        for bubble in rows {
            if !twins.is_empty() && twins.iter().any(|t| bubble == DOMAIN || *t == Some(bubble)) {
                continue; // DC2-5: the rejoined console's own row
            }
            let heir = self.heir(leaver.link, bubble);
            self.grant(bubble, heir, guard);
            changed.push(bubble);
        }
        if guard && twins.is_empty() {
            self.release_to.remove(&machine);
        }
        for acks in self.acks.values_mut() {
            acks.remove(&leaver.index);
        }
        changed
    }

    pub(crate) fn table(&self) -> AuthTable {
        self.authority
            .iter()
            .map(|(b, r)| {
                (
                    *b,
                    AuthRow {
                        machine: r.machine,
                        sequence: r.sequence,
                        release: false,
                    },
                )
            })
            .collect()
    }

    fn promote_for(&self, link: LinkId) -> Vec<u8> {
        let Some(m) = self.members.get(&link) else {
            return vec![];
        };
        match self.cfg.shared_promote {
            SharedPromote::All => self
                .authority
                .iter()
                .filter(|(_, r)| r.machine.is_some())
                .map(|(b, _)| *b)
                .collect(),
            SharedPromote::Holder => self
                .authority
                .iter()
                .filter(|(b, r)| {
                    r.machine == Some(m.machine())
                        && !(self.cfg.abdicate_unpromote && m.abdicated_rows.contains(b))
                })
                .map(|(b, _)| *b)
                .collect(),
        }
    }

    /// ah_heir_guard (b) `_with_releases`: rows taken from the member that its client never gave up, as real releases.
    fn with_releases(
        &mut self,
        link: LinkId,
        mut table: AuthTable,
        mut promote: Vec<u8>,
    ) -> (AuthTable, Vec<u8>, Vec<(u8, u16)>) {
        if !self.cfg.heir_guard {
            return (table, promote, vec![]);
        }
        let Some(machine) = self.members.get(&link).map(|m| m.machine()) else {
            return (table, promote, vec![]);
        };
        let released: Vec<(u8, u16)> = self
            .release_to
            .remove(&machine)
            .map(|r| r.into_iter().collect())
            .unwrap_or_default();
        for (b, seq) in &released {
            let row = AuthRow {
                machine: None,
                sequence: *seq,
                release: true,
            };
            match table.iter_mut().find(|e| e.0 == *b) {
                Some(e) => e.1 = row,
                None => table.push((*b, row)),
            }
            if !promote.contains(b) {
                promote.push(*b);
            }
        }
        table.sort_by_key(|e| e.0);
        promote.sort_unstable();
        (table, promote, released)
    }

    /// `_authority_update`: a table-only update for every member in `to` after rows changed, each with its own promote bits.
    fn authority_update(&mut self, to: &[LinkId], changed: &[u8], why: AuthorityWhy) {
        if changed.is_empty() {
            return;
        }
        let (epoch, when) = (self.cfg.epoch, self.activity_time());
        for &l in to {
            if !self.members.contains_key(&l) {
                continue;
            }
            let promote = self.promote_for(l);
            let (table, promote, released) = self.with_releases(l, self.table(), promote);
            self.send(
                l,
                HostMsg::Authority(Box::new(AuthorityUpdate {
                    epoch,
                    activity_time: when,
                    table,
                    promote,
                    released,
                    changed: changed.to_vec(),
                    why,
                })),
            );
        }
    }

    // ---- membership (_ack, _rows, _membership_body, _step "membership") ----

    fn ack(&mut self, index: u8, handle: i32, sequence: u8) {
        self.acks.entry(handle).or_default().insert(index, sequence);
        self.ack_order.retain(|h| *h != handle);
        self.ack_order.insert(0, handle);
    }

    /// `_rows`: the transfers acknowledged so far (most recent first, forty at most); the source's first membership acknowledges
    /// the start bubble with sequence 1.
    fn rows(&mut self, source: Option<LinkId>) -> Vec<AckRow> {
        if !self.cfg.bubble_ack {
            return vec![];
        }
        if let Some(idx) = source.and_then(|s| self.members.get(&s)).map(|m| m.index) {
            if !self.acks.values().any(|a| a.contains_key(&idx)) {
                let start = self.info.scenario.start_bubble;
                self.ack(idx, start, 1);
            }
        }
        self.ack_order
            .iter()
            .take(MEMBERSHIP_ROWS)
            .filter_map(|h| {
                let a = self.acks.get(h)?;
                (!a.is_empty()).then(|| AckRow {
                    handle: *h,
                    acks: a.iter().map(|(k, v)| (*k, *v)).collect(),
                })
            })
            .collect()
    }

    fn same_bubble(a: &Member, b: &Member) -> bool {
        a.link == b.link
            || a.inst_bubble.is_none()
            || b.inst_bubble.is_none()
            || a.inst_bubble == b.inst_bubble
    }

    /// `_membership_body` for one receiver. `legacy_order`: without per-member orders, the order of the link the membership
    /// comes from (the Python relays that body to everyone).
    fn membership_for(
        &self,
        to: LinkId,
        generation: u32,
        rows: &[AckRow],
        legacy_order: Option<Order>,
        reason: MembershipReason,
    ) -> Membership {
        let live: Vec<&Member> = self
            .live()
            .iter()
            .filter_map(|l| self.members.get(l))
            .collect();
        let receiver = self.members.get(&to);
        let per_member = self.cfg.transfer_per_member && self.shared();
        let order = if per_member {
            receiver.and_then(|r| r.transfer)
        } else {
            legacy_order
        };
        let mut members: Vec<(u8, JoinIdentity)> =
            live.iter().map(|m| (m.index, m.identity)).collect();
        let mut client_data = Vec::new();
        for m in &live {
            if m.record.is_empty_struct() {
                continue;
            }
            let mut sync_override = None;
            if let (true, Some(r)) = (per_member, receiver) {
                // BT2-T5: the receiver's order machine waits until every member's acknowledged sync equals its own
                if let Some(o) = r.transfer {
                    let has_block = matches!(m.record.get(REC_TRANSFER), Some(Record::Struct(_)));
                    if m.link != r.link && has_block && m.transfer.map(|t| t.sync) != Some(o.sync) {
                        sync_override = Some(o.sync);
                    }
                }
            }
            client_data.push(ClientDataEntry {
                index: m.index,
                record: m.record.clone(),
                sync_override,
            });
        }
        let used: u32 = live.iter().fold(0, |a, m| a | (1u32 << m.index.min(31)));
        let reserved: u32 = self
            .reserved
            .values()
            .fold(0, |a, r| a | (1u32 << r.index.min(31)));
        let mut masks = match self.cfg.reservation_masks {
            ReservationMasks::Present => [used, used | reserved, used],
            ReservationMasks::All => [used | reserved; 3],
        };
        if self.sim_bubble {
            if let Some(r) = receiver {
                let sim = live
                    .iter()
                    .filter(|m| Self::same_bubble(m, r))
                    .fold(0, |a, m| a | (1u32 << m.index.min(31)));
                masks[0] &= sim;
                masks[2] &= sim;
            }
        }
        for r in self.reserved.values() {
            if !members.iter().any(|e| e.0 == r.index) {
                members.push((r.index, r.identity));
            }
        }
        members.sort_by_key(|e| e.0);
        let mm_host = if self.cfg.mm_host {
            live.iter().min_by_key(|m| m.index).map(|m| m.machine())
        } else {
            None
        };
        Membership {
            generation,
            epoch: Some(self.cfg.epoch),
            members,
            client_data,
            masks,
            rows: rows.to_vec(),
            order: order.map(|o| o.msg()),
            mm_host,
            reason,
            boot: None,
            spawn_block: None,
        }
    }

    /// join_watchdog_x360 `fire`: generation + 1 and the boot membership to this member alone.
    pub(crate) fn boot_member(&mut self, link: LinkId, reason: u8) -> bool {
        let Some(index) = self.members.get(&link).map(|m| m.index) else {
            return false;
        };
        self.generation = self.generation.wrapping_add(1);
        let body = Membership {
            generation: self.generation,
            epoch: None,
            members: Vec::new(),
            client_data: Vec::new(),
            masks: [0; 3],
            rows: Vec::new(),
            order: None,
            mm_host: None,
            reason: MembershipReason::Boot,
            boot: Some((index, reason)),
            spawn_block: None,
        };
        self.send(link, HostMsg::Membership(Box::new(body)));
        true
    }

    /// darkness_x360 `_spawn_block`: generation + 1 and a membership to this member alone (its own body, as `_membership_body(...,
    /// for_member=engine)`) whose block carries the spawn-block byte (1 = on, 0 = off). -> false when the link is no member.
    pub(crate) fn spawn_block(&mut self, link: LinkId, on: bool) -> bool {
        if !self.members.contains_key(&link) {
            return false;
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let rows = self.rows(Some(link));
        let legacy = self.members.get(&link).and_then(|m| m.transfer);
        let mut body =
            self.membership_for(link, generation, &rows, legacy, MembershipReason::Feature);
        body.spawn_block = Some(i8::from(on));
        self.send(link, HostMsg::Membership(Box::new(body)));
        true
    }

    /// `_step("membership")` from `source` (or the instance): generation + 1, then every member gets its body (its own order
    /// and masks), the source first. The Python queued the others' copies for their link timers (<= ah_shared_poll later);
    /// here they go out in the same `handle` call.
    pub(crate) fn broadcast_membership(
        &mut self,
        source: Option<LinkId>,
        reason: MembershipReason,
    ) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let rows = self.rows(source);
        let legacy = source
            .and_then(|s| self.members.get(&s))
            .and_then(|m| m.transfer);
        let mut order: Vec<LinkId> = Vec::new();
        if let Some(s) = source.filter(|s| self.members.contains_key(s)) {
            order.push(s);
        }
        order.extend(self.live().into_iter().filter(|l| Some(*l) != source));
        for to in order {
            let body = self.membership_for(to, generation, &rows, legacy, reason);
            self.send(to, HostMsg::Membership(Box::new(body)));
        }
    }

    // ---- entity epochs (R157, PF3 lockstep) ----

    /// `_epoch_top`: the highest S among the members (the byte wraps: "ahead" = 1..127 steps).
    fn epoch_top(&self, exclude: Option<LinkId>) -> Option<u8> {
        let mut top: Option<u8> = None;
        for m in self.members.values() {
            if Some(m.link) == exclude {
                continue;
            }
            top = match top {
                None => Some(m.entity_epoch),
                Some(t) if guard_epoch_ahead(t, m.entity_epoch) => Some(m.entity_epoch),
                t => t,
            };
        }
        top
    }

    fn level_msg(&mut self, link: LinkId) -> Option<HostMsg> {
        let advance = self.cfg.epoch_level_kind == LevelKind::Advance;
        let m = self.members.get_mut(&link)?;
        m.entity_epoch = m.entity_epoch.wrapping_add(1);
        Some(if advance {
            HostMsg::AdvanceEpoch {
                sequence: m.entity_epoch,
            }
        } else {
            HostMsg::Purge {
                owner: m.entity_owner,
                sequence: m.entity_epoch,
                mask: EntityMask::new(),
                why: PurgeWhy::Lockstep,
            }
        })
    }

    /// `_epoch_lockstep`: every member behind the top S gets empty purges (or kind 42), S + 1 each, until level; a member not in a
    /// bubble yet is left for its first entry. `defer`: that member's levelling is returned instead of sent (the entrant gets its
    /// snapshot first, as the Python's outbox order had it).
    fn lockstep(&mut self, why: &str, defer: Option<LinkId>) -> Vec<HostMsg> {
        let mut deferred = Vec::new();
        if !self.lockstep || !self.shared() || self.members.len() < 2 {
            return deferred;
        }
        let Some(top) = self.epoch_top(None) else {
            return deferred;
        };
        let mut queued = Vec::new();
        for l in self.live() {
            let Some(m) = self.members.get(&l) else {
                continue;
            };
            let behind = top.wrapping_sub(m.entity_epoch);
            if !(1..128).contains(&behind) || m.inst_bubble.is_none() {
                continue;
            }
            for _ in 0..behind {
                if let Some(msg) = self.level_msg(l) {
                    if Some(l) == defer {
                        deferred.push(msg);
                    } else {
                        self.send(l, msg);
                    }
                }
            }
            queued.push(m_index(self, l) as i64);
        }
        if !queued.is_empty() {
            self.log(
                LogNote::new("ah_epoch_lockstep")
                    .i("level_to", top as i64)
                    .l("queued", queued)
                    .s("after", why),
            );
        }
        deferred
    }

    // ---- joins (_on_join, _attach, _supersede_rejoin, next_member_index) ----

    fn next_member_index(&self) -> u8 {
        let len = self.entries.len() as u8;
        let used: BTreeSet<u8> = self
            .members
            .values()
            .map(|m| m.index)
            .chain(self.reserved.values().map(|r| r.index))
            .collect();
        match self.cfg.member_index_reuse {
            MemberIndexReuse::Never => len,
            mode => {
                if mode == MemberIndexReuse::Above {
                    let k = used.iter().max().map(|m| m + 1).unwrap_or(0);
                    if k < MAX_ENTRIES {
                        return k;
                    }
                }
                (0..MAX_ENTRIES).find(|k| !used.contains(k)).unwrap_or(len)
            }
        }
    }

    fn put_entry(&mut self, index: u8, link: Option<LinkId>) {
        while self.entries.len() <= index as usize {
            self.entries.push(None);
        }
        self.entries[index as usize] = link;
    }

    pub(crate) fn on_join(&mut self, req: JoinRequest, fx: &mut FeatureSet) {
        let link = req.link;
        if self.members.contains_key(&link) {
            self.log(
                LogNote::new("ah_join").s("ignored", "a second join_request on a member's link"),
            );
            return;
        }
        let machine = req.identity.machine;
        // DC1 ah_supersede_rejoin: the old member of this account leaves BEFORE this link is placed (rows go by machine id)
        if self.cfg.supersede_rejoin {
            let old: Vec<LinkId> = self
                .members
                .values()
                .filter(|m| m.identity.account_id == req.identity.account_id)
                .map(|m| m.link)
                .collect();
            for l in old {
                let idx = m_index(self, l);
                self.leave(l, LeaveReason::Superseded);
                self.out.push(Output::Detach {
                    link: l,
                    reason: LeaveReason::Superseded,
                });
                self.log(
                    LogNote::new("ah_supersede")
                        .i("account_id", req.identity.account_id)
                        .i("member_index", idx as i64),
                );
            }
        }
        let index = if !self.shared() {
            0
        } else {
            match self.reserved.remove(&machine) {
                Some(r)
                    if (r.index as usize) < self.entries.len()
                        && self.entries[r.index as usize].is_none() =>
                {
                    self.log(
                        LogNote::new("ah_reservation")
                            .s("change", "claimed")
                            .s("machine", format!("{machine:?}"))
                            .i("member_index", r.index as i64)
                            .i("requested_by", r.by as i64),
                    );
                    r.index
                }
                _ => self.next_member_index(),
            }
        };
        // PF3: join_result's epoch byte is the console's first S: a late joiner starts level with the others
        let join_epoch = if self.lockstep && self.shared() {
            self.epoch_top(None).unwrap_or(self.cfg.epoch)
        } else {
            self.cfg.epoch
        };
        self.put_entry(index, Some(link));
        let activity_index = self
            .join_activity
            .remove(&link)
            .unwrap_or(self.info.scenario.activity_index);
        let mut member = Member::new(link, index, req.identity, self.now, join_epoch);
        member.activity_index = activity_index;
        self.members.insert(link, member);
        if self.shared() && self.held_by(DOMAIN).is_none() {
            self.grant(DOMAIN, Some(machine), false); // the domain row: the first member (moves when it leaves)
        }
        self.log(
            LogNote::new("ah_instance")
                .s("change", "member")
                .i("member_index", index as i64)
                .s("machine", format!("{machine:?}"))
                .i("character_id", req.identity.character_id)
                .i("members", self.members.len() as i64),
        );
        // the join burst (STEPS): join_result, entity_slots, membership, activity_state, world_globals
        self.send(
            link,
            HostMsg::JoinResult {
                result: self.cfg.join_result,
                epoch: join_epoch,
                keepalive_ms: self.cfg.keepalive_ms,
                host_name_from_config: true,
            },
        );
        let slots = self.join_slots(link);
        self.send(
            link,
            HostMsg::EntitySlots {
                indices: slots,
                why: SlotsWhy::Join,
            },
        );
        self.broadcast_membership(Some(link), MembershipReason::Join);
        self.send(link, HostMsg::ActivityState);
        self.send(
            link,
            HostMsg::WorldGlobals {
                tick_ms: self.cfg.world_tick_ms,
            },
        );
        self.arm_member_timers(link);
        // a member silent past the timeout with nobody to reap it is reaped now (the Python's next member's first tick)
        let overdue: Vec<LinkId> = self
            .members
            .values()
            .filter(|m| m.overdue && m.link != link)
            .map(|m| m.link)
            .collect();
        for l in overdue {
            self.leave(l, LeaveReason::Silent { own_timer: false });
        }
        let identity = req.identity;
        self.out.push(Output::Event(WorldEvent::MemberJoined {
            host_id: self.info.host_id,
            account_id: identity.account_id,
            character_id: identity.character_id,
            member_index: index,
            activity_index,
        }));
        self.emit(InstanceEvent::MemberJoined {
            link,
            index,
            activity_index,
        });
        let _ = fx;
    }

    /// `_step("entity_slots")`
    fn join_slots(&mut self, link: LinkId) -> EntityMask {
        let now = self.now;
        let solo = !self.shared();
        let scheme = self.cfg.index_scheme;
        let Some(idx) = self.members.get(&link).map(|m| m.index) else {
            return EntityMask::new();
        };
        let slots = match scheme {
            IndexScheme::Pool { join_grant, .. } if !solo => {
                let (got, _src) = self.pool.take(link, join_grant, now);
                EntityMask::from_indices(got)
            }
            IndexScheme::Slices { per_member } if !solo => {
                let per = per_member as u32;
                let lo = (idx as u32 * per).min(ENTITY_INDICES as u32) as u16;
                let hi = ((idx as u32 + 1) * per).min(ENTITY_INDICES as u32) as u16;
                EntityMask::range(lo, hi)
            }
            _ => EntityMask::range(0, ENTITY_INDICES),
        };
        if let Some(m) = self.members.get_mut(&link) {
            m.indices_ever.union_with(&slots);
            m.index_pool = EntityMask::new();
        }
        slots
    }

    fn arm_member_timers(&mut self, link: LinkId) {
        let Some(m) = self.members.get(&link) else {
            return;
        };
        let (rx, sent) = (m.last_rx, m.last_sent);
        if self.cfg.idle_interval_ms > 0 {
            self.timers.set(
                TimerId::Core(CoreTimer::Idle(link)),
                sent + self.cfg.idle_interval_ms,
            );
        }
        if self.shared() {
            self.timers.set(
                TimerId::Core(CoreTimer::Silence(link)),
                rx + self.cfg.member_timeout_ms + 1,
            );
        }
    }

    // ---- leaves (_leave, _reap, on_close) ----

    /// `_held_indices` (BT2-L1, BT2-A2): the entity indices the leaver's console may still have entities at.
    fn held_indices(&self, m: &Member) -> EntityMask {
        let mut held = match self.cfg.index_scheme {
            IndexScheme::Pool { .. } => self.pool.held_by(m.link),
            IndexScheme::Slices { per_member } => {
                let per = per_member as u32;
                let lo = (m.index as u32 * per).min(ENTITY_INDICES as u32) as u16;
                let hi = ((m.index as u32 + 1) * per).min(ENTITY_INDICES as u32) as u16;
                let mut h = EntityMask::range(lo, hi);
                h.subtract(&m.index_pool);
                h
            }
        };
        if self.cfg.abandon_purge_all && self.cfg.shared_claims == SharedClaims::Handoff {
            for (_, purged) in &m.purged_back {
                held.subtract(purged);
            }
        } else {
            held.union_with(&m.indices_ever);
            if matches!(self.cfg.index_scheme, IndexScheme::Pool { .. }) {
                for o in self.members.values() {
                    if o.link != m.link {
                        held.subtract(&self.pool.held_by(o.link));
                    }
                }
            }
        }
        held
    }

    /// `Engine._leave`: the member is gone; its rows are handed on or released, the leaver purge / claims queued, the others get
    /// a membership without it and the authority changes.
    pub(crate) fn leave(&mut self, link: LinkId, reason: LeaveReason) {
        if !self.members.contains_key(&link) {
            return;
        }
        let held = if self.cfg.leaver_purge && self.shared() {
            self.members
                .get(&link)
                .map(|m| self.held_indices(m))
                .unwrap_or_default()
        } else {
            EntityMask::new()
        };
        let Some(m) = self.members.remove(&link) else {
            return;
        };
        if let Some(e) = self.entries.get_mut(m.index as usize) {
            *e = None;
        }
        self.timers.cancel_link(link);
        let changed = if self.shared() {
            self.leave_authority(&m)
        } else {
            vec![]
        };
        if let IndexScheme::Pool { quarantine_ms, .. } = self.cfg.index_scheme {
            self.pool.release(link, self.now + quarantine_ms);
        }
        let remaining = self.live();
        self.log(
            LogNote::new("ah_instance")
                .s("change", "left")
                .s("reason", format!("{reason:?}"))
                .i("member_index", m.index as i64)
                .i("remaining", remaining.len() as i64)
                .l("changed", changed.iter().map(|b| *b as i64).collect()),
        );
        // DC2-7: the bubbles the leaver was in or held that no remaining member is in (the placements feature takes them back)
        let mut here: BTreeSet<u8> = [m.inst_bubble, m.in_bubble]
            .into_iter()
            .flatten()
            .filter(|b| *b < 64)
            .collect();
        here.extend(
            changed
                .iter()
                .copied()
                .filter(|b| *b < 64 && self.held_by(*b).is_none()),
        );
        for r in remaining.iter().filter_map(|l| self.members.get(l)) {
            for b in [r.inst_bubble, r.in_bubble].into_iter().flatten() {
                here.remove(&b);
            }
        }
        let was_mm_host = remaining
            .iter()
            .filter_map(|l| self.members.get(l))
            .all(|r| r.index > m.index);
        if !remaining.is_empty() && self.shared() {
            if !held.is_empty() {
                match self.cfg.leaver_purge_mode {
                    LeaverPurgeMode::Direct => self.leaver_purge_direct(&m, &held),
                    LeaverPurgeMode::Handshake => self.leaver_claims(&m, &held),
                }
            }
            // BT2-T1: each remaining member's membership with ITS order; legacy: the leaver's (the body it would have relayed)
            self.generation = self.generation.wrapping_add(1);
            let generation = self.generation;
            let rows = self.rows(None);
            for to in remaining.clone() {
                let body = self.membership_for(
                    to,
                    generation,
                    &rows,
                    m.transfer,
                    MembershipReason::MemberLeft,
                );
                self.send(to, HostMsg::Membership(Box::new(body)));
            }
            self.authority_update(&remaining, &changed, AuthorityWhy::MemberLeft);
        }
        self.out.push(Output::Event(WorldEvent::MemberLeft {
            host_id: self.info.host_id,
            account_id: m.identity.account_id,
            character_id: m.identity.character_id,
            member_index: m.index,
            reason,
        }));
        self.emit(InstanceEvent::MemberLeft {
            link,
            index: m.index,
            identity: m.identity,
            reason,
            emptied: here.into_iter().collect(),
            was_mm_host,
            remaining: remaining.len(),
        });
        if remaining.is_empty() {
            self.out.push(Output::Empty);
        }
    }

    /// BT2-L1 (`_leaver_purge`): a purge (24) of the leaver's indices, S + 1, on every member still there in a bubble, then the
    /// lockstep; before the leave's membership.
    fn leaver_purge_direct(&mut self, leaver: &Member, held: &EntityMask) {
        let mut on = Vec::new();
        for l in self.live() {
            let Some(m) = self.members.get_mut(&l) else {
                continue;
            };
            if m.inst_bubble.is_none() {
                continue;
            }
            let owner = leaver.entity_owner;
            m.entity_epoch = m.entity_epoch.wrapping_add(1);
            let seq = m.entity_epoch;
            on.push(m.index as i64);
            self.send(
                l,
                HostMsg::Purge {
                    owner,
                    sequence: seq,
                    mask: held.clone(),
                    why: PurgeWhy::Leaver { fallback: false },
                },
            );
        }
        self.log(
            LogNote::new("ah_leaver_purge")
                .i("member_index", leaver.index as i64)
                .i("count", held.count() as i64)
                .l("purged_on", on.clone()),
        );
        if !on.is_empty() {
            self.lockstep("leaver purge", None);
        }
    }

    /// CRASH-P2 (`_leaver_claims`): every member still there that is in a bubble gets a pending claim, sent by its timer.
    fn leaver_claims(&mut self, leaver: &Member, held: &EntityMask) {
        let delay = self.cfg.leaver_claim_delay_ms;
        let mut on = Vec::new();
        for l in self.live() {
            let in_bubble = self
                .members
                .get(&l)
                .is_some_and(|m| m.inst_bubble.is_some());
            if !in_bubble {
                continue;
            }
            self.pending_leaver_claim(l, held.clone(), leaver.entity_owner, leaver.index, delay);
            on.push(m_index(self, l) as i64);
        }
        self.log(
            LogNote::new("ah_leaver_purge")
                .i("member_index", leaver.index as i64)
                .i("count", held.count() as i64)
                .l("claim_on", on)
                .s("mode", "handshake"),
        );
    }

    fn pending_leaver_claim(
        &mut self,
        link: LinkId,
        mask: EntityMask,
        owner: u8,
        from_index: u8,
        delay: Millis,
    ) {
        let now = self.now;
        if let Some(m) = self.members.get_mut(&link) {
            m.leaver_claims.push(LeaverClaim {
                mask,
                owner,
                from_index,
                at: now,
                due: now + delay,
                sent_at: None,
                sends: 0,
                held: None,
            });
        }
        self.arm_leaver_claims(link);
    }

    /// CRASH-P2 hold (`_leaver_purge_hold`): not in a bubble (no simulation), or a feature's hold.
    fn purge_hold_reason(&self, m: &Member, bubble_needed: bool) -> Option<String> {
        if bubble_needed && m.inst_bubble.is_none() {
            return Some("not in a bubble".into());
        }
        if !self.cfg.leaver_purge_hold {
            return None;
        }
        m.feature_hold()
    }

    fn arm_leaver_claims(&mut self, link: LinkId) {
        let id = TimerId::Core(CoreTimer::LeaverClaims(link));
        let Some(m) = self.members.get(&link) else {
            return;
        };
        let held = self.purge_hold_reason(m, true).is_some();
        let (timeout, give_up) = (
            self.cfg.leaver_claim_timeout_ms,
            self.cfg.leaver_claim_give_up_ms,
        );
        let next = m
            .leaver_claims
            .iter()
            .map(|c| {
                let act = match c.sent_at {
                    None => c.due,
                    Some(s) => s + timeout,
                };
                if held && c.held.is_some() {
                    c.at + give_up // (already logged as held: only the give-up is left to wake for)
                } else {
                    act.min(c.at + give_up)
                }
            })
            .min();
        match next {
            Some(t) => self.timers.set(id, t.max(self.now)),
            None => self.timers.cancel(id),
        }
    }

    /// `_leaver_claim_tick`: due claims out (twice), then the fallback purge of what no live member holds; give-up after 120 s.
    fn leaver_claim_tick(&mut self, link: LinkId) {
        let now = self.now;
        let (timeout, give_up) = (
            self.cfg.leaver_claim_timeout_ms,
            self.cfg.leaver_claim_give_up_ms,
        );
        let Some(m) = self.members.get(&link) else {
            return;
        };
        let hold = self.purge_hold_reason(m, true);
        let mut claims = m.leaver_claims.clone();
        let mut keep = Vec::new();
        let mut fallbacks: Vec<LeaverClaim> = Vec::new();
        let mut sends: Vec<LeaverClaim> = Vec::new();
        for mut c in claims.drain(..) {
            if now.saturating_sub(c.at) >= give_up {
                self.log(
                    LogNote::new("ah_leaver_purge")
                        .s("change", "dropped")
                        .i("from_member", c.from_index as i64)
                        .i("sends", c.sends as i64),
                );
                continue;
            }
            let due = match c.sent_at {
                None => now >= c.due,
                Some(s) => now.saturating_sub(s) >= timeout,
            };
            if !due {
                keep.push(c);
                continue;
            }
            if let Some(h) = &hold {
                if c.held.as_ref() != Some(h) {
                    c.held = Some(h.clone());
                    self.log(
                        LogNote::new("ah_leaver_purge")
                            .s("change", "held")
                            .s("reason", h.clone()),
                    );
                }
                keep.push(c);
                continue;
            }
            if c.sends < 2 {
                c.sends += 1;
                c.sent_at = Some(now);
                sends.push(c.clone());
                keep.push(c);
                continue;
            }
            fallbacks.push(c);
        }
        if let Some(m) = self.members.get_mut(&link) {
            m.leaver_claims = keep;
        }
        for c in sends {
            let Some(m) = self.members.get_mut(&link) else {
                break;
            };
            m.claims_pending += 1;
            let epoch = m.entity_epoch; // a claim's byte is the CURRENT S (R159); it does not move S
            self.send(
                link,
                HostMsg::Claim {
                    epoch,
                    mask: c.mask.clone(),
                    owner: c.owner,
                    why: ClaimWhy::Leaver { send: c.sends },
                },
            );
        }
        for c in fallbacks {
            // the purge of the claimed indices no live member holds now (an index granted again is another member's entity)
            let mut live = EntityMask::new();
            for o in self.members.values() {
                match self.cfg.index_scheme {
                    IndexScheme::Pool { .. } => live.union_with(&self.pool.held_by(o.link)),
                    IndexScheme::Slices { per_member } => {
                        let per = per_member as u32;
                        let lo = (o.index as u32 * per).min(ENTITY_INDICES as u32) as u16;
                        let hi = ((o.index as u32 + 1) * per).min(ENTITY_INDICES as u32) as u16;
                        let mut r = EntityMask::range(lo, hi);
                        r.subtract(&o.index_pool);
                        live.union_with(&r);
                    }
                }
            }
            let mut idx = c.mask.clone();
            idx.subtract(&live);
            if idx.is_empty() {
                continue;
            }
            let Some(m) = self.members.get_mut(&link) else {
                break;
            };
            m.entity_epoch = m.entity_epoch.wrapping_add(1);
            let seq = m.entity_epoch;
            self.log(
                LogNote::new("ah_leaver_purge")
                    .s("change", "fallback")
                    .i("count", idx.count() as i64)
                    .i("claims_sent", c.sends as i64),
            );
            self.send(
                link,
                HostMsg::Purge {
                    owner: c.owner,
                    sequence: seq,
                    mask: idx,
                    why: PurgeWhy::Leaver { fallback: true },
                },
            );
            self.lockstep("leaver purge fallback", None);
        }
        self.arm_leaver_claims(link);
    }

    /// `_leaver_claim_answer`: a 26 that answers this member's leaver claim(s) -> the leaver indices it names.
    fn leaver_claim_answer(&mut self, link: LinkId, asked: &EntityMask) -> EntityMask {
        let pool_scheme = matches!(self.cfg.index_scheme, IndexScheme::Pool { .. });
        let mut found = EntityMask::new();
        let Some(m) = self.members.get_mut(&link) else {
            return found;
        };
        let mut kept_all = EntityMask::new();
        let mut keep = Vec::new();
        for c in m.leaver_claims.drain(..) {
            if c.sent_at.is_none() {
                keep.push(c);
                continue;
            }
            let hit = c.mask.intersect(asked);
            if hit.is_empty() {
                keep.push(c);
                continue;
            }
            found.union_with(&hit);
            let mut kept = c.mask.clone();
            kept.subtract(&hit);
            kept_all.union_with(&kept);
        }
        m.leaver_claims = keep;
        if pool_scheme && !kept_all.is_empty() {
            self.pool.adopt(link, &kept_all);
        }
        if !found.is_empty() {
            self.log(
                LogNote::new("ah_leaver_purge")
                    .s("change", "answered")
                    .i("count", found.count() as i64),
            );
            self.arm_leaver_claims(link);
        }
        found
    }

    // ---- client messages (on_notification, _answer, _answer_one) ----

    pub(crate) fn on_client(&mut self, link: LinkId, msg: ClientMsg, fx: &mut FeatureSet) {
        let now = self.now;
        let Some(m) = self.members.get_mut(&link) else {
            return;
        };
        m.last_rx = now;
        m.overdue = false;
        // the batched claims (R159) go out before the answer to any message but 25 / 32
        if !matches!(msg, ClientMsg::Abandon { .. } | ClientMsg::Abdicate { .. })
            && !m.claim_batch.is_empty()
        {
            self.flush_claims(link);
        }
        match msg {
            ClientMsg::Record(delta) => self.on_record(link, delta),
            ClientMsg::Refresh { bubble } => self.on_refresh_msg(link, bubble, fx),
            ClientMsg::Leave => {
                if self.shared() {
                    self.leave(link, LeaveReason::LeaveRequest);
                }
            }
            ClientMsg::Keepalive => {}
            ClientMsg::MembershipAck { generation } => self.on_membership_ack(link, generation),
            ClientMsg::AllocateIndices { count } => self.on_allocate(link, count),
            ClientMsg::FreeIndices { mask } => self.on_free(link, &mask),
            ClientMsg::Abandon {
                bubble,
                mask,
                owner,
            } => self.on_abandon(link, bubble, mask, owner),
            ClientMsg::RequestPurge { owner, mask } => self.on_request_purge(link, owner, mask),
            ClientMsg::Abdicate { bubble, mask } => self.on_abdicate(link, bubble, mask),
            ClientMsg::ReservePeers { identities } => self.on_reserve(link, identities),
            ClientMsg::ReleasePeer { machine } => self.on_release(link, machine),
            ClientMsg::Sense(update) => self.emit(InstanceEvent::Sense { link, update }),
            ClientMsg::Incident(incident) => self.emit(InstanceEvent::Incident { link, incident }),
            ClientMsg::Other { kind } => self.emit(InstanceEvent::ClientOther { link, kind }),
        }
    }

    fn on_membership_ack(&mut self, link: LinkId, generation: u32) {
        let now = self.now;
        let Some(m) = self.members.get_mut(&link) else {
            return;
        };
        m.acked_generation = Some(generation);
        let lag = m
            .sent_generations
            .iter()
            .find(|(g, _)| *g == generation)
            .map(|(_, t)| now.saturating_sub(*t));
        m.sent_generations
            .retain(|(g, _)| g.wrapping_sub(generation) as i32 > 0);
        self.emit(InstanceEvent::MembershipAcked {
            link,
            generation,
            lag_ms: lag,
        });
    }

    /// kind 21. THE STALL-CRITICAL PATH: a record that names a destination is acknowledged with a membership in this same call
    /// (`_answer_one`), nothing queued, no timer (NOTES_STALL STALL2-11: the client waits at sub-stage 4 for this row).
    fn on_record(&mut self, link: LinkId, delta: Record) {
        let has_block = matches!(delta.get(REC_TRANSFER), Some(Record::Struct(_)));
        let Some(m) = self.members.get_mut(&link) else {
            return;
        };
        Arc::make_mut(&mut m.record).merge(&delta);
        let block = if has_block {
            TransferBlock::of(&m.record)
        } else {
            None
        };
        let mut arrived_in = None;
        if let Some(b) = block {
            if let Some(d) = b.destination_index() {
                m.entered.insert(d);
                if m.snapshot_wait.take().is_some() {
                    self.timers
                        .cancel(TimerId::Core(CoreTimer::SnapshotWait(link)));
                }
            } else if b.destination.is_none_or(|d| d == -1) {
                arrived_in = b.source.and_then(handle_index);
            }
        }
        if let Some(src) = arrived_in {
            self.note_in_bubble(link, src);
        }
        if let Some(b) = block {
            self.emit(InstanceEvent::TransferReported { link, block: b });
            let dest = b.destination.filter(|d| *d >= 0);
            if let (Some(d), true) = (dest, self.cfg.bubble_ack) {
                if handle_index(d).is_some_and(|i| self.cfg.closed_bubbles.contains(&i)) {
                    self.log(LogNote::new("cosmo_keep_out").i("bubble", (d >> 3) as i64));
                } else {
                    let seq = b.sequence.filter(|s| *s != 0).unwrap_or(1);
                    let Some(m) = self.members.get_mut(&link) else {
                        return;
                    };
                    m.bubble = handle_index(d);
                    let idx = m.index;
                    self.ack(idx, d, seq);
                    self.broadcast_membership(Some(link), MembershipReason::TransferAck);
                }
            } else if self.order_arrived(link, &b) {
                self.broadcast_membership(Some(link), MembershipReason::OrderState(3));
                self.arm_transfer(link);
            } else if self.cfg.relay_always {
                self.broadcast_membership(Some(link), MembershipReason::RelayAlways);
            }
            self.regrant_after_entry(link, b);
        }
    }

    /// The client reports its arrival in the ordered bubble (kind 21, source = the order's bubble, no destination): state 3.
    fn order_arrived(&mut self, link: LinkId, b: &TransferBlock) -> bool {
        let now = self.now;
        let Some(m) = self.members.get_mut(&link) else {
            return false;
        };
        match &mut m.transfer {
            Some(o)
                if o.state == 1
                    && b.source == Some(o.handle)
                    && b.destination.is_none_or(|d| d == -1) =>
            {
                o.state = 3;
                o.at = now;
                let (h, s) = (o.handle, o.sync);
                self.log(
                    LogNote::new("ah_transfer")
                        .i("state", 3)
                        .i("bubble", h as i64)
                        .i("sync", s as i64),
                );
                self.emit(InstanceEvent::OrderState {
                    link,
                    state: 3,
                    handle: h,
                });
                true
            }
            _ => false,
        }
    }

    /// `_note_in_bubble`: the client is in `bubble` now; every other bubble it was granted is "left" (re-entry = new sequence).
    fn note_in_bubble(&mut self, link: LinkId, bubble: u8) {
        let Some(m) = self.members.get_mut(&link) else {
            return;
        };
        let left: Vec<u8> = m
            .auth_seq
            .keys()
            .copied()
            .filter(|b| *b != bubble)
            .collect();
        m.auth_left.extend(left);
        let previous = m.in_bubble.replace(bubble);
        self.emit(InstanceEvent::InBubble {
            link,
            bubble,
            previous,
        });
    }

    fn on_refresh_msg(&mut self, link: LinkId, bubble: i32, fx: &mut FeatureSet) {
        let solo = !self.shared();
        let Some(m) = self.members.get(&link) else {
            return;
        };
        let idx = u8::try_from(bubble).ok().filter(|b| *b < 64);
        let real = idx.is_some_and(|b| m.entered.contains(&b));
        if let Some(b) = idx {
            if real || solo {
                self.note_in_bubble(link, b);
            }
        }
        if real {
            if let Some(m) = self.members.get_mut(&link) {
                m.bubble = idx;
                m.refresh_bubble = idx;
            }
        }
        // `_on_refresh`
        self.broadcast_membership(Some(link), MembershipReason::Refresh);
        self.send(link, HostMsg::ActivityState);
        self.send(
            link,
            HostMsg::WorldGlobals {
                tick_ms: self.cfg.world_tick_ms,
            },
        );
        if !self.cfg.snapshots {
            return;
        }
        if (bubble < 0 || !real) && !self.cfg.snapshot_without_bubble {
            // before the client is in a bubble it has no slot registry: the snapshot waits (ah_snapshot_wait)
            let wait = self.cfg.snapshot_wait_ms;
            let now = self.now;
            if let Some(m) = self.members.get_mut(&link) {
                if wait > 0 && m.snapshot_wait.is_none() && !m.snapshot_wait_fired {
                    m.snapshot_wait = Some(bubble);
                    self.timers
                        .set(TimerId::Core(CoreTimer::SnapshotWait(link)), now + wait);
                }
            }
            self.log(
                LogNote::new("ah_send")
                    .s("step", "snapshot")
                    .b("sent", false)
                    .i("bubble", bubble as i64),
            );
            return;
        }
        if let (Some(dumped), Ok(b)) = (&self.dumped, u8::try_from(bubble)) {
            if !dumped.contains(&b) {
                self.log(
                    LogNote::new("ah_send")
                        .s("step", "snapshot")
                        .b("sent", false)
                        .i("bubble", bubble as i64)
                        .s(
                            "reason",
                            "no sensor dump for this bubble: no snapshot, no authority change",
                        ),
                );
                return;
            }
        }
        let was = self.members.get(&link).and_then(|m| m.inst_bubble);
        self.snapshot(link, bubble, real, fx);
        let now_in = self.members.get(&link).and_then(|m| m.inst_bubble);
        if self.shared() && now_in != was && self.sim_bubble {
            self.broadcast_membership(Some(link), MembershipReason::SimMaskEntry);
        }
    }

    /// `_auth_sequence`
    fn auth_sequence(&mut self, link: LinkId, bubble: u8, real: bool) -> u16 {
        let base = self.cfg.authority_sequence;
        let Some(m) = self.members.get_mut(&link) else {
            return base;
        };
        if !real {
            return *m.auth_seq.get(&bubble).unwrap_or(&base);
        }
        if let std::collections::btree_map::Entry::Vacant(e) = m.auth_seq.entry(bubble) {
            e.insert(base);
        } else if m.auth_left.contains(&bubble) {
            let s = m.auth_seq.get_mut(&bubble).map(|s| {
                *s = s.wrapping_add(1);
                *s
            });
            let _ = s;
        }
        m.auth_left.remove(&bubble);
        *m.auth_seq.get(&bubble).unwrap_or(&base)
    }

    pub(crate) fn lifetime_for(&self, link: LinkId, state: u8, bubble: Option<u8>) -> LifetimeRow {
        let pinned = bubble.is_some_and(|b| self.tod_pins.contains(&b));
        let tod = if pinned {
            self.cfg.time_of_day.for_bubble(bubble)
        } else {
            self.tod_override
                .or_else(|| self.cfg.time_of_day.for_bubble(bubble))
        };
        let start = self.info.scenario.start_bubble;
        let spawn_override = match (self.info.scenario.start_zone, bubble) {
            (Some(z), Some(b)) if handle_index(start) == Some(b) => Some((start, z)),
            _ => None,
        };
        let _ = link;
        LifetimeRow {
            state,
            joinable: self.cfg.lifetime_joinable,
            time_of_day: tod,
            spawn_override,
        }
    }

    /// `_snapshot`: the authority decision (who holds what, who is promoted, releases), the Lifetime row, the features' rows.
    fn snapshot(&mut self, link: LinkId, bubble: i32, real: bool, fx: &mut FeatureSet) {
        let current = u8::try_from(bubble).ok().filter(|b| *b < 64);
        let Some(m) = self.members.get(&link) else {
            return;
        };
        let machine = m.machine();
        let regrant = current.is_some_and(|c| real && m.auth_left.contains(&c));
        let base = self.cfg.authority_sequence;
        let mut table: AuthTable = vec![(
            DOMAIN,
            AuthRow {
                machine: Some(machine),
                sequence: base,
                release: false,
            },
        )];
        if let Some(c) = current {
            let seq = self.auth_sequence(link, c, real);
            table.push((
                c,
                AuthRow {
                    machine: Some(machine),
                    sequence: seq,
                    release: false,
                },
            ));
            table.sort_by_key(|e| e.0);
        }
        let mut promote: Vec<u8> = table.iter().map(|e| e.0).collect();
        let mut changed = Vec::new();
        let mut released = Vec::new();
        let mut deferred = Vec::new();
        if self.shared() {
            if let (Some(c), true) = (current, real) {
                changed = self.enter_bubble(link, c, regrant);
                deferred = self.lockstep(&format!("bubble entry {c}"), Some(link));
                if let Some(m) = self.members.get_mut(&link) {
                    m.abdicated_rows.clear();
                }
                self.arm_leaver_claims(link);
            }
            let p = self.promote_for(link);
            (table, promote, released) = self.with_releases(link, self.table(), p);
        }
        let spawn_sent = self.members.get(&link).is_some_and(|m| m.spawn_sent);
        let state = if spawn_sent {
            self.cfg.spawn_state
        } else {
            self.cfg.lifetime_state
        };
        let mut lifetime = self.lifetime_for(link, state, current);
        let req = RowRequest::Snapshot {
            link,
            bubble: current,
            entry: real,
        };
        let rows = fx.contribute(&req, self);
        // after the rows: a feature that decides the snapshot's Lifetime state (darkness: the hold) has seen this snapshot
        lifetime.state = fx.lifetime_state(&req, lifetime.state, self);
        if !rows.is_empty() {
            self.emit(InstanceEvent::RowsSent {
                to: vec![link],
                rows: Arc::new(rows.clone()),
                source: RowsSource::Snapshot,
            });
        }
        let now = self.now;
        let regrant_after = self.cfg.regrant_after_entry;
        let spawn_delay = self.cfg.spawn_delay_ms;
        let Some(m) = self.members.get_mut(&link) else {
            return;
        };
        if lifetime.time_of_day.is_some() {
            m.tod_sent = lifetime.time_of_day;
        }
        if let (true, Some(c), true) = (regrant_after, current, real) {
            if promote.contains(&c) && !m.entry_reported(c, None) {
                m.grant_before_entry = Some(c);
            }
        }
        let mut arm_spawn = None;
        if current.is_some() && real && m.snapshot_at.is_none() {
            m.snapshot_at = Some(now);
            if let (Some(d), false) = (spawn_delay, m.spawn_sent) {
                arm_spawn = Some(now + d);
            }
        }
        let previous_inst = m.snapshot_bubble;
        m.snapshot_bubble = current;
        let had_wait = m.snapshot_wait.take().is_some();
        if had_wait {
            self.timers
                .cancel(TimerId::Core(CoreTimer::SnapshotWait(link)));
        }
        if let Some(t) = arm_spawn {
            self.timers.set(TimerId::Core(CoreTimer::Spawn(link)), t);
        }
        let (epoch, when) = (self.cfg.epoch, self.activity_time());
        self.send(
            link,
            HostMsg::Snapshot(Box::new(Snapshot {
                epoch,
                activity_time: when,
                bubble: current,
                table,
                promote,
                released,
                lifetime,
                rows,
                entry: real,
                authority_changed: changed.clone(),
            })),
        );
        for msg in deferred {
            self.send(link, msg);
        }
        if self.shared() && !changed.is_empty() {
            let others: Vec<LinkId> = self.live().into_iter().filter(|l| *l != link).collect();
            self.authority_update(&others, &changed, AuthorityWhy::Entry);
            self.emit(InstanceEvent::AuthorityChanged { bubbles: changed });
        }
        self.emit(InstanceEvent::SnapshotSent {
            link,
            bubble: current,
            entry: real,
        });
        if let (Some(c), true) = (current, real) {
            self.emit(InstanceEvent::BubbleEntered {
                link,
                bubble: c,
                previous: previous_inst,
                regrant,
            });
        }
    }

    /// BT2-G1 `_regrant_after_entry`: a grant that reached the console before its entry report is repeated with sequence + 1.
    fn regrant_after_entry(&mut self, link: LinkId, b: TransferBlock) {
        let Some(m) = self.members.get(&link) else {
            return;
        };
        let Some(pending) = m.grant_before_entry else {
            return;
        };
        if !m.entry_reported(pending, Some(b)) {
            return;
        }
        let machine = m.machine();
        if let Some(m) = self.members.get_mut(&link) {
            m.grant_before_entry = None;
        }
        if self.shared() {
            if self.held_by(pending) != Some(machine) {
                return;
            }
            let guard = self.cfg.heir_guard;
            self.grant(pending, Some(machine), guard);
            let seq = self
                .authority
                .get(&pending)
                .map(|r| r.sequence)
                .unwrap_or(0);
            self.log(
                LogNote::new("ah_regrant_after_entry")
                    .i("bubble", pending as i64)
                    .i("sequence", seq as i64),
            );
            let all = self.live();
            self.authority_update(&all, &[pending], AuthorityWhy::RegrantAfterEntry);
            return;
        }
        let base = self.cfg.authority_sequence;
        let Some(m) = self.members.get_mut(&link) else {
            return;
        };
        let seq = m
            .auth_seq
            .get(&pending)
            .copied()
            .unwrap_or(base)
            .wrapping_add(1);
        m.auth_seq.insert(pending, seq);
        self.log(
            LogNote::new("ah_regrant_after_entry")
                .i("bubble", pending as i64)
                .i("sequence", seq as i64)
                .b("solo", true),
        );
        let (epoch, when) = (self.cfg.epoch, self.activity_time());
        self.send(
            link,
            HostMsg::Authority(Box::new(AuthorityUpdate {
                epoch,
                activity_time: when,
                table: vec![(
                    pending,
                    AuthRow {
                        machine: Some(machine),
                        sequence: seq,
                        release: false,
                    },
                )],
                promote: vec![pending, DOMAIN],
                released: vec![],
                changed: vec![pending],
                why: AuthorityWhy::RegrantAfterEntry,
            })),
        );
    }

    // ---- entity indices, abandon / abdicate / purge (_entity_answer) ----

    fn on_free(&mut self, link: LinkId, mask: &EntityMask) {
        if matches!(self.cfg.index_scheme, IndexScheme::Pool { .. }) && self.shared() {
            self.pool.give_back(link, mask);
            return;
        }
        if let Some(m) = self.members.get_mut(&link) {
            m.index_pool.union_with(mask);
        }
    }

    fn on_allocate(&mut self, link: LinkId, count: i32) {
        let now = self.now;
        let want = count.max(0) as u32;
        let delay = self.cfg.index_reuse_delay_ms;
        if matches!(self.cfg.index_scheme, IndexScheme::Pool { .. }) && self.shared() {
            let back = self
                .members
                .get_mut(&link)
                .map(|m| std::mem::take(&mut m.purged_back))
                .unwrap_or_default();
            for (at, idx) in back {
                let due = delay.map(|d| at + d).unwrap_or(Millis::MAX);
                self.pool
                    .defer(link, idx.iter().collect::<Vec<_>>(), due, "purged");
            }
            if !self.cfg.index_grants {
                return;
            }
            let (got, _src) = self.pool.take(link, want, now);
            let give = EntityMask::from_indices(got);
            if let Some(m) = self.members.get_mut(&link) {
                m.indices_ever.union_with(&give);
            }
            self.send(
                link,
                HostMsg::EntitySlots {
                    indices: give,
                    why: SlotsWhy::Request,
                },
            );
            return;
        }
        let Some(m) = self.members.get_mut(&link) else {
            return;
        };
        if let Some(d) = delay {
            let mut keep = Vec::new();
            for (at, idx) in std::mem::take(&mut m.purged_back) {
                if now.saturating_sub(at) >= d {
                    m.index_pool.union_with(&idx);
                } else {
                    keep.push((at, idx));
                }
            }
            m.purged_back = keep;
        }
        if !self.cfg.index_grants {
            return;
        }
        let give = EntityMask::from_indices(m.index_pool.iter().take(want as usize));
        m.index_pool.subtract(&give);
        m.indices_ever.union_with(&give);
        self.send(
            link,
            HostMsg::EntitySlots {
                indices: give,
                why: SlotsWhy::Request,
            },
        );
    }

    /// `_others_in_bubble` (by `in_bubble`)
    fn others_in_bubble(&self, link: LinkId, bubble: u8) -> Vec<u8> {
        self.live()
            .into_iter()
            .filter(|l| *l != link)
            .filter_map(|l| self.members.get(&l))
            .filter(|m| m.in_bubble == Some(bubble))
            .map(|m| m.index)
            .collect()
    }

    /// `_purge_targets` (BT2-A1)
    fn purge_targets(&self, link: LinkId, others: Vec<u8>) -> Vec<u8> {
        if self.cfg.shared_claims != SharedClaims::Handoff || !self.cfg.abandon_purge_all {
            return others;
        }
        self.live()
            .into_iter()
            .filter(|l| *l != link)
            .filter_map(|l| self.members.get(&l))
            .filter(|m| m.inst_bubble.is_some())
            .map(|m| m.index)
            .collect()
    }

    fn batch_claim(&mut self, link: LinkId, mask: &EntityMask, owner: u8, bubble: u8) {
        let now = self.now;
        let batch_ms = self.cfg.claim_batch_ms;
        let Some(m) = self.members.get_mut(&link) else {
            return;
        };
        let e = m.claim_batch.entry(owner).or_insert_with(|| ClaimBatch {
            mask: EntityMask::new(),
            bubbles: vec![],
        });
        e.mask.union_with(mask);
        if !e.bubbles.contains(&bubble) {
            e.bubbles.push(bubble);
        }
        self.timers
            .set_min(TimerId::Core(CoreTimer::ClaimBatch(link)), now + batch_ms);
    }

    /// `_flush_claims` / `_claim`: one claim per owner byte, with the console's CURRENT S (R159).
    fn flush_claims(&mut self, link: LinkId) {
        self.timers
            .cancel(TimerId::Core(CoreTimer::ClaimBatch(link)));
        let Some(m) = self.members.get_mut(&link) else {
            return;
        };
        let batch = std::mem::take(&mut m.claim_batch);
        let epoch = m.entity_epoch;
        for (owner, b) in batch {
            if let Some(m) = self.members.get_mut(&link) {
                m.claims_pending += 1;
            }
            self.send(
                link,
                HostMsg::Claim {
                    epoch,
                    mask: b.mask,
                    owner,
                    why: ClaimWhy::Abandoned,
                },
            );
        }
    }

    /// `_purge_peers`: the mask the member gave up, purged on the other members named (their own S + 1), then the lockstep.
    fn purge_peers(
        &mut self,
        link: LinkId,
        mask: &EntityMask,
        owner: u8,
        bubble: u8,
        others: &[u8],
    ) {
        if mask.is_empty() {
            return;
        }
        let hold_mode =
            self.cfg.leaver_purge && self.cfg.leaver_purge_mode != LeaverPurgeMode::Direct;
        let from_index = m_index(self, link);
        let mut sent = Vec::new();
        for l in self.live() {
            let Some(m) = self.members.get(&l) else {
                continue;
            };
            if l == link || !others.contains(&m.index) {
                continue;
            }
            if hold_mode && self.purge_hold_reason(m, false).is_some() {
                self.pending_leaver_claim(l, mask.clone(), owner, from_index, 0); // CRASH-P2: no purge into a held console
                continue;
            }
            let Some(m) = self.members.get_mut(&l) else {
                continue;
            };
            m.entity_epoch = m.entity_epoch.wrapping_add(1);
            let seq = m.entity_epoch;
            sent.push(m.index as i64);
            self.send(
                l,
                HostMsg::Purge {
                    owner,
                    sequence: seq,
                    mask: mask.clone(),
                    why: PurgeWhy::Handoff,
                },
            );
        }
        if !sent.is_empty() {
            self.lockstep("handoff purge", None);
        }
        self.log(
            LogNote::new("ah_entity_handoff")
                .i("bubble", bubble as i64)
                .i("count", mask.count() as i64)
                .l("purged_on", sent),
        );
    }

    fn on_abandon(&mut self, link: LinkId, bubble: u8, mask: EntityMask, owner: u8) {
        if let Some(m) = self.members.get_mut(&link) {
            m.entity_owner = owner;
        }
        if !self.cfg.claim_abandoned {
            return;
        }
        self.give_up(link, bubble, &mask, owner);
    }

    /// the claim + handoff part shared by 25 and 32
    fn give_up(&mut self, link: LinkId, bubble: u8, mask: &EntityMask, owner: u8) {
        let mode = self.cfg.shared_claims;
        let others = if mode != SharedClaims::Always {
            self.others_in_bubble(link, bubble)
        } else {
            vec![]
        };
        if !others.is_empty() && mode != SharedClaims::Handoff {
            self.log(
                LogNote::new("ah_entity_claim")
                    .b("skipped", true)
                    .i("bubble", bubble as i64),
            );
            return;
        }
        self.batch_claim(link, mask, owner, bubble);
        let peers = self.purge_targets(link, others);
        if !peers.is_empty() {
            self.purge_peers(link, mask, owner, bubble, &peers);
        }
    }

    fn on_request_purge(&mut self, link: LinkId, owner: u8, mask: EntityMask) {
        let leaver = self.leaver_claim_answer(link, &mask);
        if !self.cfg.claim_abandoned && leaver.is_empty() {
            return;
        }
        // `_purge_requested`: S + 1 (R157)
        let now = self.now;
        let Some(m) = self.members.get_mut(&link) else {
            return;
        };
        m.entity_epoch = m.entity_epoch.wrapping_add(1);
        m.claims_pending = m.claims_pending.saturating_sub(1);
        let seq = m.entity_epoch;
        let mut back = mask.clone();
        back.subtract(&leaver); // CRASH-P2: the leaver's indices are not this console's to grant again
        m.purged_back.push((now, back));
        self.send(
            link,
            HostMsg::Purge {
                owner,
                sequence: seq,
                mask,
                why: PurgeWhy::Requested,
            },
        );
        self.lockstep("request_purge_entity_slots (26)", None);
    }

    fn on_abdicate(&mut self, link: LinkId, bubble: u8, mask: EntityMask) {
        let Some(m) = self.members.get(&link) else {
            return;
        };
        let machine = m.machine();
        let owner = m.entity_owner;
        if self.shared() {
            if self.cfg.heir_guard {
                // `Instance.abdicated`: its client gave the authority up itself
                if self.unabdicated.get(&bubble) == Some(&machine) {
                    self.unabdicated.remove(&bubble);
                }
                if let Some(r) = self.release_to.get_mut(&machine) {
                    r.remove(&bubble);
                }
            }
            if self.cfg.abdicate_unpromote && self.held_by(bubble) == Some(machine) {
                if let Some(m) = self.members.get_mut(&link) {
                    m.abdicated_rows.insert(bubble);
                }
            }
        } else if self.cfg.abdicate_regrant && bubble < 64 {
            self.abdicate_pair(link, bubble);
        }
        if self.cfg.claim_abdicated && self.cfg.claim_abandoned && !mask.is_empty() {
            self.give_up(link, bubble, &mask, owner);
        }
    }

    /// `_abdicate_pair` (solo): V230's release, then the grant again with sequence + 1.
    fn abdicate_pair(&mut self, link: LinkId, bubble: u8) {
        let base = self.cfg.authority_sequence;
        let (epoch, when) = (self.cfg.epoch, self.activity_time());
        let Some(m) = self.members.get_mut(&link) else {
            return;
        };
        let machine = m.machine();
        let seq = *m.auth_seq.get(&bubble).unwrap_or(&base);
        let next = seq.wrapping_add(1);
        m.auth_seq.insert(bubble, next);
        let mk = |row: AuthRow, why| {
            HostMsg::Authority(Box::new(AuthorityUpdate {
                epoch,
                activity_time: when,
                table: vec![(bubble, row)],
                promote: vec![bubble],
                released: vec![],
                changed: vec![bubble],
                why,
            }))
        };
        self.send(
            link,
            mk(
                AuthRow {
                    machine: None,
                    sequence: seq,
                    release: false,
                },
                AuthorityWhy::AbdicateRelease,
            ),
        );
        self.send(
            link,
            mk(
                AuthRow {
                    machine: Some(machine),
                    sequence: next,
                    release: false,
                },
                AuthorityWhy::AbdicateRegrant,
            ),
        );
    }

    // ---- reservations (R216) ----

    pub(crate) fn reserved_identities(&self) -> Vec<(u8, JoinIdentity)> {
        let mut v: Vec<(u8, JoinIdentity)> = self
            .reserved
            .values()
            .map(|r| (r.index, r.identity))
            .collect();
        v.sort_by_key(|r| r.0);
        v
    }

    fn on_reserve(&mut self, link: LinkId, identities: Vec<JoinIdentity>) {
        if !self.cfg.reservations || !self.shared() {
            self.log(LogNote::new("ah_reservation").s("change", "ignored"));
            return;
        }
        let by = m_index(self, link);
        let now = self.now;
        let mut changed = false;
        for id in identities.into_iter().take(20) {
            if self.members.values().any(|m| m.machine() == id.machine) {
                continue;
            }
            if let Some(r) = self.reserved.get_mut(&id.machine) {
                r.at = now;
                r.identity = id;
                r.by = by;
                changed = true;
                continue;
            }
            let index = self.next_member_index();
            if index >= MAX_ENTRIES {
                self.log(LogNote::new("ah_reservation").s("change", "refused"));
                continue;
            }
            self.put_entry(index, None);
            self.reserved.insert(
                id.machine,
                Reservation {
                    index,
                    identity: id,
                    by,
                    at: now,
                },
            );
            self.log(
                LogNote::new("ah_reservation")
                    .s("change", "reserved")
                    .i("member_index", index as i64),
            );
            changed = true;
        }
        if changed {
            self.arm_reservations();
            self.broadcast_membership(Some(link), MembershipReason::Reservation);
        }
    }

    fn on_release(&mut self, link: LinkId, machine: MachineId) {
        if !self.cfg.reservations || !self.shared() {
            return;
        }
        let by = m_index(self, link);
        let Some(r) = self.reserved.get(&machine) else {
            self.log(LogNote::new("ah_reservation").s("change", "release_unknown"));
            return;
        };
        if self.cfg.release_requester_only
            && r.by != by
            && self.members.values().any(|m| m.index == r.by)
        {
            self.log(LogNote::new("ah_reservation").s("change", "release_ignored"));
            return;
        }
        self.reserved.remove(&machine);
        self.arm_reservations();
        self.broadcast_membership(Some(link), MembershipReason::Reservation);
    }

    fn arm_reservations(&mut self) {
        let id = TimerId::Core(CoreTimer::Reservations);
        match self.reserved.values().map(|r| r.at).min() {
            Some(t) => self.timers.set(id, t + self.cfg.reservation_ttl_ms + 1),
            None => self.timers.cancel(id),
        }
    }

    // ---- transfer orders (ah_transfer, _order_transfer, _transfer_tick) ----

    fn next_sync(&mut self) -> u8 {
        self.transfer_sync = self.transfer_sync % 255 + 1;
        self.transfer_sync
    }

    /// A transfer order (Command::Transfer, a feature's `order_transfer`).
    pub(crate) fn order_transfer(&mut self, spec: TransferSpec) -> Vec<LinkId> {
        let handle = (spec.bubble as i32) << 3;
        let settle = spec.settle_ms.unwrap_or(self.cfg.transfer_settle_ms);
        let targets: Vec<LinkId> = match &spec.targets {
            OrderTargets::All => self.live(),
            OrderTargets::Links(l) => l
                .iter()
                .copied()
                .filter(|l| self.members.contains_key(l))
                .collect(),
        };
        let per_member = self.cfg.transfer_per_member && self.shared();
        let sync = if per_member {
            Some(self.next_sync())
        } else {
            None
        };
        let due = self.now + spec.delay_ms;
        if !spec.targeted {
            // `sandbox_ctl transfer`: started on the first target's link; per member + scope instance: given to every member
            let Some(origin) = targets.first().copied() else {
                return vec![];
            };
            if let Some(m) = self.members.get_mut(&origin) {
                m.pending_order = Some(QueuedOrder {
                    handle,
                    zone: spec.zone,
                    settle_ms: settle,
                    due,
                    sync: None,
                    targeted: false,
                });
            }
            self.timers
                .set(TimerId::Core(CoreTimer::Transfer(origin)), due);
            return vec![origin];
        }
        let mut given = Vec::new();
        for l in targets {
            let Some(m) = self.members.get_mut(&l) else {
                continue;
            };
            let same = m
                .queued_orders
                .iter()
                .chain(m.pending_order.iter())
                .any(|o| o.handle == handle && o.zone == spec.zone);
            let busy = m
                .transfer
                .is_some_and(|t| t.handle == handle && t.zone == spec.zone);
            if same || busy {
                continue;
            }
            m.queued_orders.push(QueuedOrder {
                handle,
                zone: spec.zone,
                settle_ms: settle,
                due,
                sync,
                targeted: true,
            });
            given.push(l);
            self.arm_transfer(l);
        }
        given
    }

    fn arm_transfer(&mut self, link: LinkId) {
        let id = TimerId::Core(CoreTimer::Transfer(link));
        let per_member = self.cfg.transfer_per_member && self.shared();
        let limit = self.cfg.transfer_arrival_limit_ms;
        let now = self.now;
        let Some(m) = self.members.get(&link) else {
            return;
        };
        let next = if let Some(o) = m.transfer {
            match (o.state, per_member, limit) {
                (3, _, _) => Some(o.at + o.settle_ms),
                (1, true, Some(l)) => Some(o.at + l),
                _ => None,
            }
        } else if let Some(p) = m.pending_order {
            Some(p.due.max(now))
        } else {
            m.queued_orders.iter().map(|o| o.due).min()
        };
        match next {
            Some(t) => self.timers.set(id, t),
            None => self.timers.cancel(id),
        }
    }

    /// `_transfer_tick`
    fn transfer_tick(&mut self, link: LinkId) {
        let now = self.now;
        let per_member = self.cfg.transfer_per_member && self.shared();
        let limit = self.cfg.transfer_arrival_limit_ms;
        let Some(m) = self.members.get_mut(&link) else {
            return;
        };
        if let Some(o) = m.transfer.as_mut() {
            if o.state == 1 && per_member && limit.is_some_and(|l| now >= o.at + l) {
                // BT2-T1: no arrival report: state 3 before the client's 120 s
                o.state = 3;
                o.at = now;
                let h = o.handle;
                self.log(
                    LogNote::new("ah_transfer")
                        .i("state", 3)
                        .b("arrival_reported", false),
                );
                self.emit(InstanceEvent::OrderState {
                    link,
                    state: 3,
                    handle: h,
                });
                self.broadcast_membership(Some(link), MembershipReason::OrderState(3));
            } else if o.state == 3 && now >= o.at + o.settle_ms {
                o.state = 0;
                o.at = now;
                let h = o.handle;
                self.broadcast_membership(Some(link), MembershipReason::OrderState(0));
                if let Some(m) = self.members.get_mut(&link) {
                    m.transfer = None;
                }
                self.emit(InstanceEvent::OrderState {
                    link,
                    state: 0,
                    handle: h,
                });
            }
            self.arm_transfer(link);
            return;
        }
        // a queued (targeted) order due now: the spawn override first (with a zone), then the order itself
        if m.pending_order.is_none() {
            if let Some(pos) = m.queued_orders.iter().position(|o| o.due <= now) {
                let q = m.queued_orders.remove(pos);
                m.pending_order = Some(q);
                if let Some(z) = q.zone {
                    let lifetime = LifetimeRow {
                        spawn_override: Some((q.handle, z)),
                        ..self.lifetime_for(link, self.cfg.spawn_state, handle_index(q.handle))
                    };
                    let (epoch, when) = (self.cfg.epoch, self.activity_time());
                    self.send(
                        link,
                        HostMsg::Rows(Box::new(RowsUpdate {
                            epoch,
                            activity_time: when,
                            lifetime: Some(lifetime),
                            rows: vec![],
                            why: RowsWhy::SpawnZone,
                        })),
                    );
                }
            }
        }
        let Some(m) = self.members.get_mut(&link) else {
            return;
        };
        if let Some(p) = m.pending_order.filter(|p| p.due <= now) {
            m.pending_order = None;
            let sync = if per_member {
                match p.sync {
                    Some(s) => s,
                    None => self.next_sync(),
                }
            } else {
                let Some(m) = self.members.get_mut(&link) else {
                    return;
                };
                m.transfer_sync = m.transfer_sync % 255 + 1;
                m.transfer_sync
            };
            let order = Order {
                handle: p.handle,
                sync,
                state: 1,
                at: now,
                zone: p.zone,
                settle_ms: p.settle_ms,
            };
            if let Some(m) = self.members.get_mut(&link) {
                m.transfer = Some(order);
            }
            if per_member && !p.targeted && self.cfg.transfer_scope == TransferScope::Instance {
                // `_order_to_members`: every other member holds this order as its own
                for l in self.live() {
                    if l == link {
                        continue;
                    }
                    let Some(o) = self.members.get_mut(&l) else {
                        continue;
                    };
                    if o.transfer.is_some() {
                        continue;
                    }
                    o.transfer = Some(order);
                    o.queued_orders
                        .retain(|q| !(q.handle == order.handle && q.zone == order.zone));
                    if o.pending_order.is_some_and(|q| q.handle == order.handle) {
                        o.pending_order = None;
                    }
                    self.arm_transfer(l);
                    self.emit(InstanceEvent::OrderState {
                        link: l,
                        state: 1,
                        handle: order.handle,
                    });
                }
            }
            let mut line = LogNote::new("ah_transfer")
                .i("state", 1)
                .i("bubble", p.handle as i64)
                .i("sync", sync as i64);
            if let Some(z) = p.zone {
                // XeniaDestiny FIX-LA: the order's spawn zone (the arrival's `arrive_zone`; absent = the map's default spawn)
                line = line.s("zone", format!("{z:08X}"));
            }
            self.log(line);
            self.emit(InstanceEvent::OrderState {
                link,
                state: 1,
                handle: p.handle,
            });
            self.broadcast_membership(Some(link), MembershipReason::OrderState(1));
        }
        self.arm_transfer(link);
    }

    // ---- time of day ----

    /// The instance's time of day changed (the day clock, `sandbox_ctl time`): a Lifetime delta to every member that has
    /// spawned and is in a bubble, when its value moved (`_time_of_day_change`, which the Python ran on every link's tick).
    pub(crate) fn set_time_of_day(&mut self, value: Option<f32>) {
        self.tod_override = value.filter(|v| (0.0..1.0).contains(v));
        let spawn_state = self.cfg.spawn_state;
        for l in self.live() {
            let Some(m) = self.members.get(&l) else {
                continue;
            };
            if !m.spawn_sent || m.snapshot_bubble.is_none() {
                continue;
            }
            if m.tod_hold
                .is_some_and(|(a, b)| a <= self.now && self.now < b)
            {
                continue; // ENTER-1: the link's Lifetime 8 went out; the server does not contradict it
            }
            let lifetime = self.lifetime_for(l, spawn_state, m.snapshot_bubble);
            let Some(v) = lifetime.time_of_day else {
                continue;
            };
            if m.tod_sent == Some(v) {
                continue; // (a pin cannot be taken back: nothing un-pauses the client's clock)
            }
            if let Some(m) = self.members.get_mut(&l) {
                m.tod_sent = Some(v);
            }
            let (epoch, when) = (self.cfg.epoch, self.activity_time());
            self.send(
                l,
                HostMsg::Rows(Box::new(RowsUpdate {
                    epoch,
                    activity_time: when,
                    lifetime: Some(lifetime),
                    rows: vec![],
                    why: RowsWhy::TimeOfDay,
                })),
            );
        }
    }

    pub(crate) fn set_time_of_day_pins(&mut self, bubbles: BTreeSet<u8>) {
        self.tod_pins = bubbles;
        let v = self.tod_override;
        self.set_time_of_day(v);
    }

    pub(crate) fn hold_time_of_day(&mut self, link: LinkId, window: Option<(Millis, Millis)>) {
        if let Some(m) = self.members.get_mut(&link) {
            m.tod_hold = window;
        }
    }

    pub(crate) fn set_purge_hold(&mut self, link: LinkId, hold: Option<String>) {
        if let Some(m) = self.members.get_mut(&link) {
            m.purge_hold = hold;
        }
        self.arm_leaver_claims(link);
    }

    // ---- timers ----

    pub(crate) fn fire(&mut self, t: CoreTimer, fx: &mut FeatureSet) {
        let now = self.now;
        match t {
            CoreTimer::Idle(l) => {
                let interval = self.cfg.idle_interval_ms;
                let Some(m) = self.members.get(&l) else {
                    return;
                };
                if interval == 0 {
                    return;
                }
                if now + 50 >= m.last_sent + interval {
                    let (epoch, when) = (self.cfg.epoch, self.activity_time());
                    self.send(
                        l,
                        HostMsg::Idle {
                            epoch,
                            activity_time: when,
                        },
                    );
                }
                if let Some(m) = self.members.get(&l) {
                    let at = m.last_sent + interval;
                    self.timers
                        .set(TimerId::Core(CoreTimer::Idle(l)), at.max(now + 1));
                }
            }
            CoreTimer::Silence(l) => {
                let limit = self.cfg.member_timeout_ms;
                let Some(m) = self.members.get(&l) else {
                    return;
                };
                if now.saturating_sub(m.last_rx) > limit {
                    let others = self.members.len() > 1;
                    if others || self.cfg.member_timeout_self {
                        self.leave(l, LeaveReason::Silent { own_timer: !others });
                    } else if let Some(m) = self.members.get_mut(&l) {
                        m.overdue = true;
                    }
                } else {
                    let at = m.last_rx + limit + 1;
                    self.timers.set(TimerId::Core(CoreTimer::Silence(l)), at);
                }
            }
            CoreTimer::LeaverClaims(l) => self.leaver_claim_tick(l),
            CoreTimer::Transfer(l) => self.transfer_tick(l),
            CoreTimer::Spawn(l) => self.spawn(l, fx),
            CoreTimer::SnapshotWait(l) => {
                let Some(m) = self.members.get_mut(&l) else {
                    return;
                };
                if m.snapshot_wait.take().is_none() {
                    return;
                }
                m.snapshot_wait_fired = true;
                let start = handle_index(self.info.scenario.start_bubble)
                    .map(|b| b as i32)
                    .unwrap_or(-1);
                self.log(LogNote::new("ah_snapshot_wait").i("start_bubble", start as i64));
                self.snapshot(l, start, false, fx);
            }
            CoreTimer::ClaimBatch(l) => self.flush_claims(l),
            CoreTimer::Reservations => {
                let ttl = self.cfg.reservation_ttl_ms;
                let gone: Vec<MachineId> = self
                    .reserved
                    .iter()
                    .filter(|(_, r)| now.saturating_sub(r.at) > ttl)
                    .map(|(k, _)| *k)
                    .collect();
                for k in &gone {
                    self.reserved.remove(k);
                }
                self.arm_reservations();
                if !gone.is_empty() && !self.members.is_empty() {
                    let source = self.live().first().copied();
                    self.broadcast_membership(source, MembershipReason::ReservationExpired);
                }
            }
        }
    }

    /// `_spawn`: the Lifetime row in the spawn state (the client lets the player spawn), with the features' spawn rows.
    fn spawn(&mut self, link: LinkId, fx: &mut FeatureSet) {
        let Some(m) = self.members.get_mut(&link) else {
            return;
        };
        if m.spawn_sent {
            return;
        }
        m.spawn_sent = true;
        let bubble = m.snapshot_bubble;
        let lifetime = self.lifetime_for(link, self.cfg.spawn_state, bubble);
        if let Some(m) = self.members.get_mut(&link) {
            if lifetime.time_of_day.is_some() {
                m.tod_sent = lifetime.time_of_day;
            }
        }
        let rows = fx.contribute(&RowRequest::Spawn { link, bubble }, self);
        if !rows.is_empty() {
            self.emit(InstanceEvent::RowsSent {
                to: vec![link],
                rows: Arc::new(rows.clone()),
                source: RowsSource::Spawn,
            });
        }
        let (epoch, when) = (self.cfg.epoch, self.activity_time());
        self.send(
            link,
            HostMsg::Rows(Box::new(RowsUpdate {
                epoch,
                activity_time: when,
                lifetime: Some(lifetime),
                rows,
                why: RowsWhy::Spawn,
            })),
        );
        self.emit(InstanceEvent::Spawned { link, bubble });
    }

    /// A feature's rows to these links (one Rows message each, in order), then one [`InstanceEvent::RowsSent`] naming them all.
    pub(crate) fn feature_rows_to(
        &mut self,
        to: &[LinkId],
        lifetime: Option<LifetimeRow>,
        rows: Vec<SensorRow>,
    ) {
        if to.is_empty() {
            return;
        }
        let (epoch, when) = (self.cfg.epoch, self.activity_time());
        for l in to {
            self.send(
                *l,
                HostMsg::Rows(Box::new(RowsUpdate {
                    epoch,
                    activity_time: when,
                    lifetime,
                    rows: rows.clone(),
                    why: RowsWhy::Feature,
                })),
            );
        }
        if !rows.is_empty() {
            self.emit(InstanceEvent::RowsSent {
                to: to.to_vec(),
                rows: Arc::new(rows),
                source: RowsSource::Feature,
            });
        }
    }

    // ---- read access for the view ----

    pub(crate) fn member(&self, link: LinkId) -> Option<&Member> {
        self.members.get(&link)
    }

    #[doc(hidden)]
    pub fn reserved_count(&self) -> usize {
        self.reserved.len()
    }

    #[doc(hidden)]
    pub fn acks_of(&self, handle: i32) -> Vec<(u8, u8)> {
        self.acks
            .get(&handle)
            .map(|a| a.iter().map(|(k, v)| (*k, *v)).collect())
            .unwrap_or_default()
    }

    #[doc(hidden)]
    pub fn pool(&self) -> &EntityPool {
        &self.pool
    }

    #[doc(hidden)]
    pub fn leaver_claims_pending(&self, link: LinkId) -> usize {
        self.members
            .get(&link)
            .map(|m| m.leaver_claims.len())
            .unwrap_or(0)
    }

    #[doc(hidden)]
    pub fn purged_back_of(&self, link: LinkId) -> EntityMask {
        let mut out = EntityMask::new();
        if let Some(m) = self.members.get(&link) {
            for (_, p) in &m.purged_back {
                out.union_with(p);
            }
        }
        out
    }

    #[doc(hidden)]
    pub fn pending_orders(&self, link: LinkId) -> Vec<(i32, Option<u8>)> {
        self.members
            .get(&link)
            .map(|m| {
                m.queued_orders
                    .iter()
                    .chain(m.pending_order.iter())
                    .map(|o| (o.handle, o.sync))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// test hook: pretend a member's indices were purged / defer them (LeaverEverHeld)
    #[doc(hidden)]
    pub fn debug_timers(&self) -> Vec<(TimerId, Millis)> {
        self.timers.all()
    }

    #[doc(hidden)]
    pub fn debug_pool_defer(&mut self, owner: LinkId, idx: Vec<u16>, due: Millis) {
        self.pool.defer(owner, idx.clone(), due, "purged");
        if let Some(m) = self.members.get_mut(&owner) {
            m.purged_back = vec![(due, EntityMask::from_indices(idx))];
        }
    }

    #[doc(hidden)]
    pub fn debug_pool_give(&mut self, to: LinkId, idx: u16) {
        self.pool.adopt(to, &EntityMask::from_indices([idx]));
    }
}

fn m_index(core: &Core, link: LinkId) -> u8 {
    core.members.get(&link).map(|m| m.index).unwrap_or(u8::MAX)
}
