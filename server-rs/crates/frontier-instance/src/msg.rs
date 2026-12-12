//! What goes into an instance ([`Input`], [`ClientMsg`]) and what comes out ([`Output`], [`HostMsg`]). DOMAIN forms only: the
//! wave-2 ah adapter maps [`ClientMsg`] from frontier-ah's decoded client kinds and [`HostMsg`] onto frontier-ah's builders
//! (the H2C kind of each variant is named in its doc; the field names follow `tools/ah_ref.py` / `activityhost.py`).

use std::sync::Arc;

use crate::entity::EntityMask;
use crate::types::{JoinIdentity, LinkId, MachineId, Millis, OpaqueValue, Record};

/// One input. `handle(now, input)` is deterministic for (state, now, input).
#[derive(Clone, Debug)]
pub enum Input {
    /// join_request (C2H kind 3) on a link the router sent to this instance. The identity check against the gateway's XUID
    /// (SECURITY_AUDIT B2) is the link's job before this; a refused join never reaches the instance.
    Join(JoinRequest),
    /// A decoded client message on a member's link (BAP 0x08).
    Client { link: LinkId, msg: ClientMsg },
    /// The link closed (crash and clean close look the same; DC1 gone = "closed").
    Closed { link: LinkId },
    /// The account joined again elsewhere: this member leaves first (DC1 gone = "superseded"), sent by the router before the
    /// new link's join (cross-instance `ah_supersede_rejoin`; a rejoin into the SAME instance is handled inside `Join`).
    Superseded { link: LinkId },
    /// Wake-up: run every timer due at `now` ([`crate::Instance::next_wake`]).
    Wake,
    /// A command from outside the instance (admin, control file, another service).
    Command(Command),
}

#[derive(Clone, Debug)]
pub struct JoinRequest {
    pub link: LinkId,
    pub identity: JoinIdentity,
    /// the host id the request names (0 = none)
    pub session: u64,
}

/// The client's activity messages (C2H kinds) as the instance needs them.
#[derive(Clone, Debug)]
pub enum ClientMsg {
    /// kind 21: a delta of the member's record (struct 0x80800C56; the transfer block +0xB8). Merged into its record.
    Record(Record),
    /// kind 17 request_state_refresh: the bubble index it names (-1 = none)
    Refresh { bubble: i32 },
    /// kind 14 peer_leave_request
    Leave,
    /// kind 15 keepalive
    Keepalive,
    /// kind 36 membership_acknowledgement: the generation it acknowledges (STALL2-11's metric: generation sent -> echo)
    MembershipAck { generation: u32 },
    /// kind 19 allocate_entity_indices: "N more"
    AllocateIndices { count: i32 },
    /// kind 20 free_entity_indices
    FreeIndices { mask: EntityMask },
    /// kind 25 abandon_entity_slots {u8 bubble, mask, s8:3 owner}
    Abandon {
        bubble: u8,
        mask: EntityMask,
        owner: u8,
    },
    /// kind 26 request_purge_entity_slots {s8:3 owner, mask}
    RequestPurge { owner: u8, mask: EntityMask },
    /// kind 32 abdicate_authority {u8 bubble, mask}
    Abdicate { bubble: u8, mask: EntityMask },
    /// kind 12 request_peer_reservation: the identities it names
    ReservePeers { identities: Vec<JoinIdentity> },
    /// kind 13 release_peer_reservation: the machine id
    ReleasePeer { machine: MachineId },
    /// kind 6: the client's Sense rows, decoded by the adapter with the scenario's sensor dump (opaque to the core)
    Sense(Arc<SenseUpdate>),
    /// kind 18: an incident (opaque to the core: kills, deaths, triggers; features read it)
    Incident(Arc<Incident>),
    /// any other kind (44 report_lag_switch, 37 telemetry, ...): logged, passed to features
    Other { kind: u32 },
}

/// kind 6 as the adapter decoded it. The core does not read rows; features (squad tracking, monitors, encounters) do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SenseUpdate {
    pub rows: Vec<SenseRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SenseRow {
    pub slot: SlotKey,
    pub value: Record,
}

/// kind 18 as the adapter decoded it (`loot.incident_records`, `kill_parties`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Incident {
    /// the incident's integer lists (the first is the incident type: 649 kill, 750 player death, ...)
    pub records: Vec<Vec<u16>>,
    /// the names of the known incident integers (player_death, unit_death, kill, trigger, ...)
    pub names: Vec<String>,
    pub slots: Vec<SlotKey>,
    pub killer: Option<Party>,
    pub victim: Option<Party>,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Party {
    pub player: Option<i64>,
    pub type_hash: Option<u32>,
}

/// A sensor slot (bundle, type, index): what a row names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SlotKey {
    pub bundle: u32,
    pub kind: u16,
    pub index: u16,
}

/// Commands from outside the instance.
#[derive(Clone, Debug)]
pub enum Command {
    /// `sandbox_ctl transfer`, `ah_transfer`, a beat's "transfer": the host's transfer order (membership +0x5010)
    Transfer(TransferSpec),
    /// `sandbox_ctl time` / the admin override: the instance's time of day (wins over the pin); None = back to the setting
    TimeOfDay(Option<f32>),
    /// the admin / a feature: this member leaves (as kind 14)
    Kick { link: LinkId },
    /// a feature-level command (chat command, enc_ctl, ...): dispatched to features as [`crate::InstanceEvent::Command`]
    Feature { name: String, args: Vec<String> },
}

/// Who an order goes to (`_order_transfer` "members").
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrderTargets {
    /// every live member (an order started on one link with `ah_transfer_scope="instance"`)
    All,
    /// these members only
    Links(Vec<LinkId>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct TransferSpec {
    /// destination bubble INDEX (0..63)
    pub bubble: u8,
    pub zone: Option<u32>,
    pub targets: OrderTargets,
    /// a beat's / encounter's order (keeps its own targets: no `_order_to_members`)
    pub targeted: bool,
    pub delay_ms: Millis,
    pub settle_ms: Option<Millis>,
}

/// What an instance asks its host (the InstanceActor) to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    /// one activity message to one member's link (H2C 0x09); per-link order = the order of these outputs
    Send { to: LinkId, msg: HostMsg },
    /// the link is no longer this instance's (superseded): stop routing it here; its later close is a no-op
    Detach { link: LinkId, reason: LeaveReason },
    /// for the event bus (titles, bounties, ops stats, peer watch, ...)
    Event(WorldEvent),
    /// a log line for server.jsonl (the Python's note names, so the tools keep working)
    Log(LogNote),
    /// the last member left (the actor ends the instance unless a launch for it is pending)
    Empty,
}

/// H2C messages in domain form.
#[derive(Clone, Debug, PartialEq)]
pub enum HostMsg {
    /// kind 4 join_result (the adapter echoes the join request's body as `ah_ref.join_result` does)
    JoinResult {
        result: u32,
        epoch: u8,
        keepalive_ms: u32,
        host_name_from_config: bool,
    },
    /// kind 0 entity_slots_allocated
    EntitySlots { indices: EntityMask, why: SlotsWhy },
    /// kind 11 replicate_membership
    Membership(Box<Membership>),
    /// kind 1 global_activity_state (content: the instance's [`crate::ScenarioInfo`])
    ActivityState,
    /// kind 2 world_globals_state
    WorldGlobals { tick_ms: f32 },
    /// kind 5 with the snapshot bit: authority table + every row of the bubble
    Snapshot(Box<Snapshot>),
    /// kind 5 table only (authority changed, abdicate pair, regrant)
    Authority(Box<AuthorityUpdate>),
    /// kind 5 rows only (Lifetime deltas: spawn, time of day, spawn override; features' rows)
    Rows(Box<RowsUpdate>),
    /// kind 5 idle update: epoch, time, nothing else (6 bytes)
    Idle { epoch: u8, activity_time: u32 },
    /// kind 23 claim_authority_over_abandoned_entity_slots {u8 S (current, R159), mask, s8:3 owner}
    Claim {
        epoch: u8,
        mask: EntityMask,
        owner: u8,
        why: ClaimWhy,
    },
    /// kind 24 purge_abandoned_entity_slots {s8:3 owner, u8 S + 1, mask}
    Purge {
        owner: u8,
        sequence: u8,
        mask: EntityMask,
        why: PurgeWhy,
    },
    /// kind 42 advance_replication_epoch {u8 new S}
    AdvanceEpoch { sequence: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotsWhy {
    Join,
    /// answer to kind 19
    Request,
}

/// The Python's step names, for the log and the tests (`purge_abandoned`, `purge_handoff`, ...).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PurgeWhy {
    /// answer to the console's 26 (`purge_abandoned`)
    Requested,
    /// handoff: the leaver's mask on a member still there (`purge_handoff`)
    Handoff,
    /// BT2-L1 / CRASH-P2 fallback: a leaver's indices (`purge_leaver`)
    Leaver { fallback: bool },
    /// lockstep levelling, empty mask (`purge_lockstep`)
    Lockstep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimWhy {
    /// what the console gave up (25 / 32), batched (`claim_abandoned`)
    Abandoned,
    /// CRASH-P2: a leaver's indices (`claim_leaver`); `send` 1 or 2
    Leaver { send: u8 },
}

/// One bubble row of the membership: the transfer sequence acknowledged per member index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AckRow {
    pub handle: i32,
    pub acks: Vec<(u8, u8)>,
}

/// The host's transfer order as the membership carries it (+0x5010 {s8:3 state, u8 sync, s32 handle, u32 zone}).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrderMsg {
    pub state: u8,
    pub sync: u8,
    pub handle: i32,
    pub zone: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClientDataEntry {
    pub index: u8,
    pub record: Arc<Record>,
    /// BT2-T5: shown to this receiver with its order's sync at +0xB8 +0x141 (its own record is unchanged)
    pub sync_override: Option<u8>,
}

/// replicate_membership (`Engine._membership_body`, `ah_ref.replicate_membership`).
#[derive(Clone, Debug, PartialEq)]
pub struct Membership {
    pub generation: u32,
    /// the block with the forty rows and the epoch (None = a delta without it; solo deltas only)
    pub epoch: Option<u8>,
    /// entry index -> identity (members and reserved entries)
    pub members: Vec<(u8, JoinIdentity)>,
    pub client_data: Vec<ClientDataEntry>,
    /// +0x5028 / +0x502C / +0x5030
    pub masks: [u32; 3],
    pub rows: Vec<AckRow>,
    pub order: Option<OrderMsg>,
    /// H-ST5: +0x5020
    pub mm_host: Option<MachineId>,
    pub reason: MembershipReason,
    /// join_watchdog_x360 `boot_body`: (member index, reason): the minimal membership {+0x0 generation, +0x4 1, the receiver's
    /// own entry +0x248 = reason} that sends the client's activity slot to error_booted (FR23-J). Set only by
    /// `InstanceApi::boot_member`; every other field is then empty and the adapter encodes the minimal body.
    pub boot: Option<(u8, u8)>,
    /// darkness_x360 (RAID-DZ) spawn_block / wipe_block: the membership block's spawn-block byte (+0x5009, s8 next to the epoch;
    /// non-zero blocks every spawn, PS3 sub_34CD48 "can't spawn due to hard wipe being active") in a membership to ONE member.
    /// None = not written (the byte the encoder writes by default). Set only by `InstanceApi::spawn_block`.
    pub spawn_block: Option<i8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MembershipReason {
    Join,
    Refresh,
    /// "bubble transfer (kind 21)": the ack of a transfer record naming a destination
    TransferAck,
    MemberLeft,
    OrderState(u8),
    Reservation,
    ReservationExpired,
    SimMaskEntry,
    RelayAlways,
    /// a feature asked for one (`InstanceApi::push_membership`)
    Feature,
    /// `InstanceApi::boot_member` (join_watchdog)
    Boot,
}

/// One authority row (struct 0x80800CF7 {opt machine, opt u16 sequence, bool release}); the adapter writes 8 zero bytes
/// for a released row without the release flag (`Instance.table_entries`), and no machine for a release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthRow {
    pub machine: Option<MachineId>,
    pub sequence: u16,
    pub release: bool,
}

/// An authority table: row per bubble (64 = domain), sorted.
pub type AuthTable = Vec<(u8, AuthRow)>;

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub epoch: u8,
    pub activity_time: u32,
    /// the bubble the snapshot is for (None = global slots only)
    pub bubble: Option<u8>,
    pub table: AuthTable,
    pub promote: Vec<u8>,
    /// heir-guard releases in this table ({bubble: sequence})
    pub released: Vec<(u8, u16)>,
    /// the Lifetime row (the adapter puts it in the scenario's Lifetime slot, if it has one)
    pub lifetime: LifetimeRow,
    /// rows the features contributed, on top of the scenario's reset rows for the bubble (the adapter lays them over)
    pub rows: Vec<SensorRow>,
    /// a bubble entry (refresh after a transfer), not a withheld / waited snapshot
    pub entry: bool,
    pub authority_changed: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AuthorityUpdate {
    pub epoch: u8,
    pub activity_time: u32,
    pub table: AuthTable,
    pub promote: Vec<u8>,
    pub released: Vec<(u8, u16)>,
    pub changed: Vec<u8>,
    pub why: AuthorityWhy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthorityWhy {
    /// another member entered a bubble (`authority_update`)
    Entry,
    /// a member left the instance
    MemberLeft,
    /// BT2-G1
    RegrantAfterEntry,
    /// solo kind 32: V230's pair, first the release ...
    AbdicateRelease,
    /// ... then the grant again with sequence + 1
    AbdicateRegrant,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowsUpdate {
    pub epoch: u8,
    pub activity_time: u32,
    pub lifetime: Option<LifetimeRow>,
    pub rows: Vec<SensorRow>,
    pub why: RowsWhy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowsWhy {
    /// `ah_spawn_delay`: the Lifetime row in the spawn state
    Spawn,
    /// the time of day moved
    TimeOfDay,
    /// a transfer order with a zone: the spawn override first
    SpawnZone,
    /// a feature's rows (beats, HUD, placements)
    Feature,
}

/// The Lifetime row (`ah_ref.lifetime_body`): state, joinable flag, time-of-day pin, spawn override.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LifetimeRow {
    pub state: u8,
    pub joinable: bool,
    pub time_of_day: Option<f32>,
    /// +0x984 bubble handle, +0x988 zone (R231 / `_spawn_zone_beat`)
    pub spawn_override: Option<(i32, u32)>,
}

/// A sensor row a feature sends: the slot, its Auth definition and the body as a value (keys = struct offsets). The adapter
/// encodes it with the definition (`ah_ref.Host.auth_payload`).
#[derive(Clone, Debug, PartialEq)]
pub struct SensorRow {
    pub slot: SlotKey,
    pub auth: u32,
    pub body: RowBody,
    pub reset: bool,
    /// the slot has a Sense state: the row ends with the "no Sense in this row" bit (`activityhost._resolve_row` has_sense:
    /// the entry's own, else the dump's, else the builder's; `ah_ref.Host.auth_payload(sense=False)`)
    pub sense: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RowBody {
    /// the two bits "reset, no body"
    Reset,
    Value(Record),
}

/// Why a member left (`Engine._leave`'s reason; DC1 `Engine.gone`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaveReason {
    /// kind 14 (gone None)
    LeaveRequest,
    /// the link closed (gone "closed")
    Closed,
    /// silent for ah_member_timeout (gone "silent"); `own_timer` = ah_member_timeout_self
    Silent { own_timer: bool },
    /// the account joined again (gone "superseded")
    Superseded,
    /// a command / feature removed it
    Kicked,
}

impl LeaveReason {
    /// DC1 `Engine.gone`: None for kind 14 and other paths
    pub fn gone(&self) -> Option<&'static str> {
        match self {
            LeaveReason::Closed => Some("closed"),
            LeaveReason::Silent { .. } => Some("silent"),
            LeaveReason::Superseded => Some("superseded"),
            LeaveReason::LeaveRequest | LeaveReason::Kicked => None,
        }
    }
}

/// A notice for one account's console (notice_x360 `show_for` / `show`; X1's NoticeHub routes it): `nid` the notice id,
/// `cls` the NT policy class ("world", ...), `cancel` takes the notice `nid` down. Travels as
/// `WorldEvent::Custom { topic: "notice", data: Record::Other(Arc<Notice>) }` ([`WorldEvent::notice`] / [`WorldEvent::as_notice`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub account_id: i64,
    pub nid: String,
    pub title: String,
    pub sub: String,
    pub countdown_s: Option<f64>,
    pub ttl_s: f64,
    pub cls: Option<String>,
    pub cancel: bool,
}

impl WorldEvent {
    pub const NOTICE: &'static str = "notice";

    pub fn notice(n: Notice) -> WorldEvent {
        WorldEvent::Custom {
            topic: WorldEvent::NOTICE.into(),
            data: Record::Other(OpaqueValue(std::sync::Arc::new(n))),
        }
    }

    pub fn as_notice(&self) -> Option<&Notice> {
        match self {
            WorldEvent::Custom {
                topic,
                data: Record::Other(o),
            } if topic == WorldEvent::NOTICE => o.0.downcast_ref::<Notice>(),
            _ => None,
        }
    }
}

/// Instance-originated events for the server's event bus.
#[derive(Clone, Debug, PartialEq)]
pub enum WorldEvent {
    MemberJoined {
        host_id: u64,
        account_id: i64,
        character_id: i64,
        member_index: u8,
        /// the activity this member launched (V4: the character's activity record, ws_family2_activity "current")
        activity_index: i32,
    },
    MemberLeft {
        host_id: u64,
        account_id: i64,
        character_id: i64,
        member_index: u8,
        reason: LeaveReason,
    },
    /// a feature's event (boss_kill, public_event, raid_complete, ...): topic + data
    Custom { topic: String, data: Record },
    /// the content features' effects for the WorldServer (V5, wave 2): loot to roll, kills and deaths for the bounties, a
    /// beat's chain / mission end. The Python called loot.post / bounties.post / control.queue_character from the host link;
    /// here the instance publishes and the WorldServer applies what concerns its players (ARCHITECTURE 9.2).
    Content(ContentEvent),
}

/// What the content features tell the world (frontier-features; NOTES_V5).
#[derive(Clone, Debug, PartialEq)]
pub enum ContentEvent {
    /// `loot.post(character, event)`: a roll for that character on its gateway connection
    Loot(LootEvent),
    /// B4b `_bounty_pve_kill`: a unit kill credited to `character_id` (victim = the kill payload's victim type hash)
    UnitKill {
        host_id: u64,
        character_id: i64,
        victim_type: Option<u32>,
        ints: Vec<u16>,
        scenario: String,
        activity_index: i32,
    },
    /// PF7 `_bounty_incident`: a player's death ("... without dying" counters)
    PlayerDeath {
        character_id: i64,
        pvp: bool,
        killer_ai: bool,
        scenario: String,
    },
    /// B4b `_bounty_beat`: a beat that ends a patrol mission (`pm_*_done`) or a public event (`pe_done`, `pw_done`)
    ActivityComplete {
        character_id: i64,
        kind: String,
        activity_index: i32,
    },
    /// R203 a beat's "chain": the activity record {activity, done} after its reward progressions, then Lifetime 8
    Chain {
        character_id: i64,
        activity: i64,
        seconds: f32,
        noend: bool,
        beat: String,
    },
    /// a beat's "mission_end": the activity of this character is due as done (ws_mission_end)
    MissionEnd { character_id: i64, beat: String },
    /// a beat went out (for world services that follow mission progress: m4_complete, notices): the beat's name, the
    /// characters of the members it went to, and its raw extra keys a wave-3 service reads (JSON text)
    BeatFired {
        host_id: u64,
        beat: String,
        characters: Vec<i64>,
        extra: Option<Arc<str>>,
    },
}

/// One loot event (`loot.post`).
#[derive(Clone, Debug, PartialEq)]
pub struct LootEvent {
    pub character_id: i64,
    pub source: LootSource,
    /// the kill's loot nonce (a drop at the kill's place); None = into the inventory
    pub nonce: Option<LootNonce>,
    /// SP4 `ah_loot_share`: the other members that roll it too, as the instance sees them
    pub share: Option<LootShare>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LootSource {
    /// a squad lost `count` units by a credited kill (`slot` None: an unclaimed kill incident that expired)
    SquadKill {
        slot: Option<SlotKey>,
        count: i64,
        alive: Option<i64>,
        was: Option<i64>,
        unclaimed: bool,
        /// FR2 kind_loot (X2's request): `activityhost.unit_label(victim)[0]` of the claimed kill ("fallen_vandal_major"; None =
        /// no claimed kill / no known unit), the reporting link's bubble (`refresh_bubble`, else its bubble) and the scenario name
        /// (`_scenario_name`): frontier-world routes the kill to `fr2:{stage}:{rank}`
        victim_label: Option<String>,
        bubble: Option<i64>,
        scenario: Option<String>,
    },
    /// the squad's last unit
    SquadWiped { slot: SlotKey, was: Option<i64> },
    /// the incident's own event (every incident with integers)
    Incident {
        records: Vec<Vec<u16>>,
        slots: Vec<SlotKey>,
        names: Vec<String>,
    },
    /// a beat's "loot" table
    Table { table: String, beat: String },
}

/// `ah_ref.incident_loot_nonce`: {u32 serial, s8 kind, s64 id} of the kill payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LootNonce {
    pub serial: u32,
    pub kind: i8,
    pub id: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareScope {
    Killer,
    Bubble,
    Instance,
}

/// SP4 `_loot_share`: the instance's candidates. The WorldServer, which holds the loot tables, picks the scope of the table
/// a squad rolls (a table's own "share", "boss" / "legendary" -> `boss_scope`), else `scope`.
#[derive(Clone, Debug, PartialEq)]
pub struct LootShare {
    pub scope: ShareScope,
    pub boss_scope: ShareScope,
    /// the bubble of the kill (the squad's, else the credited member's)
    pub bubble: Option<u8>,
    /// other members (characters) whose last snapshot named `bubble`
    pub bubble_members: Vec<i64>,
    /// every other live member's character
    pub instance_members: Vec<i64>,
    /// `kill_xp` "all": the shares carry the experience too
    pub kill_xp_all: bool,
}

/// A log line: the Python's note name and fields (only what the tools read is guaranteed).
#[derive(Clone, Debug, PartialEq)]
pub struct LogNote {
    pub note: &'static str,
    pub fields: Vec<(&'static str, LogValue)>,
    /// the member link the line is about (V2's request: the `conn` of server.jsonl). Set with [`LogNote::at`]; otherwise the
    /// instance stamps the link whose input or core timer caused the line (None for a feature timer with no member).
    pub link: Option<LinkId>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LogValue {
    I(i64),
    S(String),
    B(bool),
    L(Vec<i64>),
    /// a JSON text (a list of strings, an object, a real): the log writer puts the value in, as the Python's line has it
    J(String),
}

impl LogNote {
    pub fn new(note: &'static str) -> LogNote {
        LogNote {
            note,
            fields: Vec::new(),
            link: None,
        }
    }

    /// The member link the line is about.
    pub fn at(mut self, link: LinkId) -> LogNote {
        self.link = Some(link);
        self
    }

    pub fn i(mut self, k: &'static str, v: i64) -> LogNote {
        self.fields.push((k, LogValue::I(v)));
        self
    }

    pub fn s(mut self, k: &'static str, v: impl Into<String>) -> LogNote {
        self.fields.push((k, LogValue::S(v.into())));
        self
    }

    pub fn b(mut self, k: &'static str, v: bool) -> LogNote {
        self.fields.push((k, LogValue::B(v)));
        self
    }

    pub fn l(mut self, k: &'static str, v: Vec<i64>) -> LogNote {
        self.fields.push((k, LogValue::L(v)));
        self
    }

    /// a field whose value is JSON text (written as that value, not as a string)
    pub fn j(mut self, k: &'static str, v: String) -> LogNote {
        self.fields.push((k, LogValue::J(v)));
        self
    }

    pub fn get(&self, k: &str) -> Option<&LogValue> {
        self.fields.iter().find(|f| f.0 == k).map(|f| &f.1)
    }
}
