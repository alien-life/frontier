//! The instance's settings: the `bap-gateway.ah_*` keys of `activityhost.DEFAULTS` the instance core reads, typed, with the
//! Python's defaults. The server's settings loader (W4) fills an [`InstanceConfig`] from the composed settings with the SAME
//! keys; scenario-scoped values (`ah_epoch_lockstep` {"except"/"only"}, `ah_shared_sim_mask` {"bubble": [...]}) are resolved
//! for the instance's scenario at creation ([`ScenarioScoped`]), since an instance serves one scenario.

use crate::types::Millis;

/// `ah_shared_claims`: claim / purge of what a member gives up (kinds 25 / 32) in a shared instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharedClaims {
    /// only for a bubble no other member is in (the Python default)
    SoloBubble,
    /// as in single player, whoever else is there
    Always,
    /// NOTES_BA: claim on the leaver + a purge of the same mask on every other member still in that bubble (bt2)
    Handoff,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LevelKind {
    /// an empty purge (24), S + 1 (live-tested, PF3)
    Purge,
    /// advance_replication_epoch (42) (Unicorn-checked, not live)
    Advance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaverPurgeMode {
    /// CRASH-P2 (default): claim (23) after `leaver_claim_delay`, the console's 26, then the purge (24)
    Handshake,
    /// BT2-L1: the purge in the leave's own burst, before the membership
    Direct,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimMask {
    /// every joined member in +0x5028 / +0x5030 (ship value)
    All,
    /// only the members in the receiver's bubble
    Bubble,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexScheme {
    /// member k gets k*N .. k*N+N-1 (`ah_entity_slots_per_member`)
    Slices { per_member: u16 },
    /// PF4: one pool of 12,288 per instance; `join_grant` at the join, a leaver's indices back after `quarantine_ms`
    Pool {
        join_grant: u32,
        quarantine_ms: Millis,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberIndexReuse {
    /// len(members): never reused (Python default)
    Never,
    /// one more than the highest live or reserved index; the lowest free one when that reaches 19
    Above,
    /// the lowest free index
    Lowest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferScope {
    Instance,
    Member,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharedPromote {
    /// each member only for the rows its machine holds (ship)
    Holder,
    /// every member for every held row
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReservationMasks {
    Present,
    All,
}

/// Solo (`ah_shared_instance` off: one link, its own table) or shared (one instance, several links).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Solo,
    Shared,
}

/// A setting that may be scoped by scenario name: `true` / `false`, {"except": [...]}, {"only": [...]}.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScenarioScoped {
    Off,
    On,
    Except(Vec<String>),
    Only(Vec<String>),
}

impl ScenarioScoped {
    /// `Engine._lockstep_on` / `_sim_mask_mode`: the value for one scenario.
    pub fn resolve(&self, scenario: &str) -> bool {
        match self {
            ScenarioScoped::Off => false,
            ScenarioScoped::On => true,
            ScenarioScoped::Except(names) => !names.iter().any(|n| n == scenario),
            ScenarioScoped::Only(names) => names.iter().any(|n| n == scenario),
        }
    }
}

/// What the client is told about the activity (global_activity_state, world_globals_state): content the server looks up per
/// launch (scenarios.choose) and hands the instance at creation. The adapter encodes it.
#[derive(Clone, Debug, PartialEq)]
pub struct ScenarioInfo {
    pub name: String,
    pub bubble_states: Vec<i32>,
    pub activity_index: i32,
    /// `ah_start_bubble`: the bubble HANDLE the client heads for after the world transition
    pub start_bubble: i32,
    pub activity_checksum: u32,
    pub family_checksum: u32,
    /// `ah_start_zone` (R231): the spawn override of the start bubble's Lifetime rows
    pub start_zone: Option<u32>,
    pub server_time: Option<u64>,
}

impl ScenarioInfo {
    pub fn named(name: &str, bubbles: usize, start_bubble: i32) -> ScenarioInfo {
        ScenarioInfo {
            name: name.to_string(),
            bubble_states: vec![0; bubbles],
            activity_index: -1,
            start_bubble,
            activity_checksum: 0,
            family_checksum: 0,
            start_zone: None,
            server_time: None,
        }
    }
}

/// `ah_time_of_day`: a pin for every bubble, or per bubble index with a default.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum TimeOfDay {
    #[default]
    None,
    All(f32),
    PerBubble {
        bubbles: Vec<(u8, f32)>,
        default: Option<f32>,
    },
}

impl TimeOfDay {
    /// `Engine._time_of_day`: the pin for the bubble the client is in (a value outside [0, 1) is no pin).
    pub fn for_bubble(&self, bubble: Option<u8>) -> Option<f32> {
        let v = match self {
            TimeOfDay::None => None,
            TimeOfDay::All(v) => Some(*v),
            TimeOfDay::PerBubble { bubbles, default } => bubble
                .and_then(|b| bubbles.iter().find(|e| e.0 == b).map(|e| e.1))
                .or(*default),
        }?;
        (0.0..1.0).contains(&v).then_some(v)
    }
}

/// The settings the instance core reads. Defaults = `activityhost.DEFAULTS` (legacy); [`InstanceConfig::bt2`] fills in
/// `BUBBLE_PROTOCOL_BT2`; [`InstanceConfig::prod`] is today's composed world (sp1020_fixes + pt1018_fixes + xpc3).
#[derive(Clone, Debug)]
pub struct InstanceConfig {
    pub mode: Mode,
    pub epoch: u8,
    pub authority_sequence: u16,
    pub keepalive_ms: u32,
    pub world_tick_ms: f32,
    pub join_result: u32,
    /// activity time units per second (`ah_time_per_second`)
    pub time_per_second: u32,
    /// `ah_tick_interval`: an idle sensor_auth_update after this long without a send; 0 = never
    pub idle_interval_ms: Millis,
    /// `ah_bubble_ack`: acknowledge transfers in the membership rows
    pub bubble_ack: bool,
    /// `ah_relay_client_data="always"`: every kind 21 with a transfer block is relayed in a membership
    pub relay_always: bool,
    /// the scenario has a sensor dump: refreshes naming a bubble get a snapshot (`ah_authority="auto"` with ah_sensors_file)
    pub snapshots: bool,
    pub snapshot_without_bubble: bool,
    /// `ah_snapshot_wait`: 0 = off
    pub snapshot_wait_ms: Millis,
    /// `ah_spawn_delay`: the Lifetime spawn delta this long after the first real snapshot; None = never
    pub spawn_delay_ms: Option<Millis>,
    pub lifetime_state: u8,
    pub spawn_state: u8,
    /// `ah_lifetime_joinable` (Lifetime Auth +0x1)
    pub lifetime_joinable: bool,
    pub time_of_day: TimeOfDay,
    pub abdicate_regrant: bool,
    pub shared_promote: SharedPromote,
    pub shared_claims: SharedClaims,
    pub claim_abandoned: bool,
    pub claim_abdicated: bool,
    pub heir_guard: bool,
    pub epoch_lockstep: ScenarioScoped,
    pub epoch_level_kind: LevelKind,
    pub abdicate_unpromote: bool,
    pub transfer_per_member: bool,
    pub transfer_scope: TransferScope,
    pub transfer_arrival_limit_ms: Option<Millis>,
    pub leaver_purge: bool,
    pub leaver_purge_mode: LeaverPurgeMode,
    pub leaver_claim_delay_ms: Millis,
    pub leaver_claim_timeout_ms: Millis,
    pub leaver_purge_hold: bool,
    pub leaver_claim_give_up_ms: Millis,
    pub abandon_purge_all: bool,
    pub gone_owner: bool,
    pub regrant_after_entry: bool,
    pub sim_mask: ScenarioScoped,
    pub index_scheme: IndexScheme,
    pub index_grants: bool,
    /// `ah_index_reuse_delay`: purged indices grantable again after this; None = never
    pub index_reuse_delay_ms: Option<Millis>,
    pub member_index_reuse: MemberIndexReuse,
    pub member_timeout_ms: Millis,
    pub member_timeout_self: bool,
    pub supersede_rejoin: bool,
    pub reservations: bool,
    pub reservation_ttl_ms: Millis,
    pub release_requester_only: bool,
    pub reservation_masks: ReservationMasks,
    /// `ah_mm_host`: the membership names the lowest live member's machine at +0x5020
    pub mm_host: bool,
    /// the batched claims of one transfer go out this long after the first 25 / 32 (R159: 0.1 s)
    pub claim_batch_ms: Millis,
    /// `ah_transfer` settle default
    pub transfer_settle_ms: Millis,
    /// cosmo_roam keep_out (`xdr_cosmo.closed_bubbles[<scenario>]`, resolved for the instance's scenario): a transfer record
    /// naming one of these bubbles is not acknowledged (the client would load a bubble with no content: FR7-12)
    pub closed_bubbles: Vec<u8>,
}

impl Default for InstanceConfig {
    fn default() -> Self {
        InstanceConfig {
            mode: Mode::Shared,
            epoch: 1,
            authority_sequence: 1,
            keepalive_ms: 2000,
            world_tick_ms: 100.0,
            join_result: 0,
            time_per_second: 10,
            idle_interval_ms: 3000,
            bubble_ack: true,
            relay_always: false,
            snapshots: true,
            snapshot_without_bubble: false,
            snapshot_wait_ms: 3000,
            spawn_delay_ms: None,
            lifetime_state: 4,
            spawn_state: 3,
            lifetime_joinable: false,
            time_of_day: TimeOfDay::None,
            abdicate_regrant: true,
            shared_promote: SharedPromote::Holder,
            shared_claims: SharedClaims::SoloBubble,
            claim_abandoned: false,
            claim_abdicated: false,
            heir_guard: false,
            epoch_lockstep: ScenarioScoped::Off,
            epoch_level_kind: LevelKind::Purge,
            abdicate_unpromote: false,
            transfer_per_member: false,
            transfer_scope: TransferScope::Instance,
            transfer_arrival_limit_ms: Some(100_000),
            leaver_purge: false,
            leaver_purge_mode: LeaverPurgeMode::Handshake,
            leaver_claim_delay_ms: 1000,
            leaver_claim_timeout_ms: 5000,
            leaver_purge_hold: true,
            leaver_claim_give_up_ms: 120_000,
            abandon_purge_all: false,
            gone_owner: false,
            regrant_after_entry: false,
            sim_mask: ScenarioScoped::Off,
            index_scheme: IndexScheme::Slices { per_member: 4096 },
            index_grants: true,
            index_reuse_delay_ms: Some(60_000),
            member_index_reuse: MemberIndexReuse::Never,
            member_timeout_ms: 75_000,
            member_timeout_self: false,
            supersede_rejoin: false,
            reservations: false,
            reservation_ttl_ms: 90_000,
            release_requester_only: false,
            reservation_masks: ReservationMasks::Present,
            mm_host: false,
            claim_batch_ms: 100,
            transfer_settle_ms: 2000,
            closed_bubbles: Vec::new(),
        }
    }
}

impl InstanceConfig {
    /// `ah_bubble_protocol="bt2"`: BUBBLE_PROTOCOL_BT2 over the defaults (the keys a rule sets itself win: set them after).
    pub fn bt2() -> InstanceConfig {
        InstanceConfig {
            shared_claims: SharedClaims::Handoff,
            heir_guard: true,
            epoch_lockstep: ScenarioScoped::On,
            abdicate_unpromote: true,
            transfer_per_member: true,
            leaver_purge: true,
            abandon_purge_all: true,
            regrant_after_entry: true,
            ..InstanceConfig::default()
        }
    }

    /// Today's composed shared world (server/layers/pt1018_fixes.txt + sp1020_fixes.txt + composed xpc3): bt2, pool indices,
    /// member index reuse "above", gone owner, member timeout 20 s on its own timer, supersede rejoin, reservations, mm host.
    pub fn prod() -> InstanceConfig {
        InstanceConfig {
            claim_abandoned: true,
            claim_abdicated: true,
            index_scheme: IndexScheme::Pool {
                join_grant: 500,
                quarantine_ms: 300_000,
            },
            member_index_reuse: MemberIndexReuse::Above,
            gone_owner: true,
            member_timeout_ms: 20_000,
            member_timeout_self: true,
            supersede_rejoin: true,
            reservations: true,
            release_requester_only: true,
            mm_host: true,
            lifetime_joinable: true,
            ..InstanceConfig::bt2()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// test_epoch_lockstep.py LockstepScope (4 cases): {"except"/"only": [scenario names]}
    #[test]
    fn lockstep_scope_resolves_per_scenario() {
        let s = "cosmo_patrols_1";
        assert!(!ScenarioScoped::Except(vec![s.into()]).resolve(s));
        assert!(ScenarioScoped::Except(vec!["cosmo_portal_1".into()]).resolve(s));
        assert!(ScenarioScoped::Only(vec![s.into()]).resolve(s));
        assert!(!ScenarioScoped::Only(vec!["city_tower_default1".into()]).resolve(s));
    }

    /// test_bubble_protocol.py Preset / LivePath preset checks: bt2 fills in the protocol, legacy changes nothing
    #[test]
    fn bt2_preset_and_legacy_default() {
        let b = InstanceConfig::bt2();
        assert_eq!(b.shared_claims, SharedClaims::Handoff);
        assert!(
            b.heir_guard
                && b.abdicate_unpromote
                && b.transfer_per_member
                && b.leaver_purge
                && b.abandon_purge_all
        );
        assert!(b.regrant_after_entry);
        assert_eq!(b.epoch_lockstep, ScenarioScoped::On);
        assert!(
            !b.gone_owner,
            "test_gone_owner test_bt2_preset_does_not_turn_it_on"
        );
        let l = InstanceConfig::default();
        assert!(!l.heir_guard && !l.leaver_purge && !l.transfer_per_member);
        assert_eq!(l.shared_claims, SharedClaims::SoloBubble);
    }

    #[test]
    fn time_of_day_per_bubble() {
        let t = TimeOfDay::PerBubble {
            bubbles: vec![(14, 0.3)],
            default: Some(0.6),
        };
        assert_eq!(t.for_bubble(Some(14)), Some(0.3));
        assert_eq!(t.for_bubble(Some(3)), Some(0.6));
        assert_eq!(TimeOfDay::All(1.5).for_bubble(None), None);
    }
}
