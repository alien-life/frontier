//! Activity message kinds: names, the definition of each body, direction, delta and image rules.
//!
//! Source: `destiny_re/tools/ah_ref.py` (`KIND`, `H2C_DEF`, `C2H_DEF`, `C2H_DELTA`), read there from the 1.00 client's
//! dispatch table 0x175CF5C and the located senders (game/ACTIVITY.md sections 6-9).

/// A definition handle of the game's codec (the 32-bit name of a struct definition, e.g. 0x80800E98).
pub type Handle = u32;

/// The kind numbers that the activity host and client exchange, with the names the client's own string table gives them
/// (`ah_ref.KIND`).
pub mod kind {
    pub const ENTITY_SLOTS_ALLOCATED: u32 = 0;
    pub const GLOBAL_ACTIVITY_STATE: u32 = 1;
    pub const WORLD_GLOBALS_STATE: u32 = 2;
    pub const JOIN_REQUEST: u32 = 3;
    pub const JOIN_RESULT: u32 = 4;
    pub const SENSOR_AUTH_UPDATE: u32 = 5;
    pub const SENSOR_SENSE_UPDATE: u32 = 6;
    pub const SENSOR_MESSAGE: u32 = 7;
    pub const REQUEST_ACTIVITY_HOST: u32 = 8;
    pub const START_ACTIVITY_HOST: u32 = 9;
    pub const START_ACTIVITY_HOST_RESPONSE: u32 = 10;
    pub const REPLICATE_MEMBERSHIP: u32 = 11;
    pub const REQUEST_PEER_RESERVATION: u32 = 12;
    pub const RELEASE_PEER_RESERVATION: u32 = 13;
    pub const PEER_LEAVE_REQUEST: u32 = 14;
    pub const KEEPALIVE_REQUEST: u32 = 15;
    pub const KEEPALIVE_RESPONSE: u32 = 16;
    pub const REQUEST_STATE_REFRESH: u32 = 17;
    pub const INCIDENT: u32 = 18;
    pub const ALLOCATE_ENTITY_INDICES: u32 = 19;
    pub const FREE_ENTITY_INDICES: u32 = 20;
    pub const CLIENT_AUTHORITATIVE_DATA_UPDATE: u32 = 21;
    pub const CLIENT_IDENTITY_UPDATE: u32 = 22;
    pub const CLAIM_ABANDONED_ENTITY_SLOTS: u32 = 23;
    pub const PURGE_ABANDONED_ENTITY_SLOTS: u32 = 24;
    pub const ABANDON_ENTITY_SLOTS: u32 = 25;
    pub const REQUEST_PURGE_ENTITY_SLOTS: u32 = 26;
    pub const RESET_AUTHORITY_MASK: u32 = 27;
    pub const RESET_AUTHORITY_MASK_ACK: u32 = 28;
    pub const QUERY_AUTHORITY_MASK: u32 = 29;
    pub const QUERY_AUTHORITY_MASK_RESPONSE: u32 = 30;
    pub const QUERY_AUTHORITY_MASK_RESPONSE_2: u32 = 31;
    pub const ABDICATE_AUTHORITY: u32 = 32;
    pub const PROCESS_DEBUG_COMMAND: u32 = 33;
    pub const DEBUG_REQUEST_MIGRATION: u32 = 34;
    pub const CONNECTIVITY_FAILURE: u32 = 35;
    pub const MEMBERSHIP_ACKNOWLEDGEMENT: u32 = 36;
    pub const SEND_CLIENT_HEARTBEAT: u32 = 37;
    pub const SCRIPT_STATE: u32 = 38;
    pub const SCRIPT_EVENT: u32 = 39;
    pub const REQUEST_SCRIPT_UPDATES: u32 = 40;
    pub const BUG_CLAW: u32 = 41;
    pub const ADVANCE_REPLICATION_EPOCH: u32 = 42;
    pub const RESERVATIONS_FAILED: u32 = 43;
    pub const REPORT_LAG_SWITCH: u32 = 44;
    pub const CONNECTION_QUALITY_REPORT: u32 = 45;
}

const NAMES: [&str; 46] = [
    "entity_slots_allocated",
    "global_activity_state",
    "world_globals_state",
    "join_request",
    "join_result",
    "sensor_auth_update",
    "sensor_sense_update",
    "sensor_message",
    "request_activity_host",
    "start_activity_host",
    "start_activity_host_response",
    "replicate_membership",
    "request_peer_reservation",
    "release_peer_reservation",
    "peer_leave_request",
    "activity_client_keepalive_request",
    "activity_client_keepalive_response",
    "activity_client_request_state_refresh",
    "incident",
    "allocate_entity_indices",
    "free_entity_indices",
    "client_authoritative_data_update",
    "client_identity_update",
    "claim_authority_over_abandoned_entity_slots",
    "purge_abandoned_entity_slots",
    "abandon_entity_slots",
    "request_purge_entity_slots",
    "reset_entity_slot_authority_mask",
    "reset_entity_slot_authority_mask_acknowledgement",
    "query_entity_slot_authority_mask",
    "query_entity_slot_authority_mask_response",
    "query_entity_slot_authority_mask_response_2",
    "abdicate_authority",
    "process_debug_command",
    "debug_request_migration",
    "connectivity_failure",
    "membership_acknowledgement",
    "send_client_heartbeat",
    "script_state",
    "script_event",
    "request_script_updates",
    "bug_claw",
    "advance_replication_epoch",
    "reservations_failed",
    "report_lag_switch",
    "connection_quality_report",
];

/// The client's name of a kind (the `kind_name` field of the Python's `ah_client` / `ah_send` log lines).
pub fn name(kind: u32) -> Option<&'static str> {
    NAMES.get(kind as usize).copied()
}

/// Host -> client kinds the 1.00 client has a handler for, with the definition of their one-struct body (`ah_ref.H2C_DEF`).
/// Kind 5 (sensor_auth_update) is not here: it is a hand-built bit envelope (crate::sensor). Kind 11's body has one presence
/// bit in front of its struct.
pub const H2C_DEF: [(u32, Handle); 13] = [
    (0, 0x8080_0D64),
    (1, 0x8080_0E76),
    (2, 0x8080_0DC1),
    (4, 0x8080_0A58),
    (11, 0x8080_09ED),
    (18, 0x8080_097D),
    (23, 0x8080_0D58),
    (24, 0x8080_0D10),
    (27, 0x8080_0D31),
    (29, 0x8080_0B09),
    (39, 0x8080_0C0A),
    (42, 0x8080_0ADC),
    (43, 0x8080_0F1A),
];

/// Client -> host kinds with a located sender and their definition (`ah_ref.C2H_DEF`). Kind 6 (sensor_sense_update) is not
/// here: its rows have no length and are walked with the slots' Sense definitions (crate::sense).
pub const C2H_DEF: [(u32, Handle); 21] = [
    (3, 0x8080_0E98),
    (12, 0x8080_0BB9),
    (13, 0x8080_0A1D),
    (14, 0x8080_0E84),
    (17, 0x8080_09E7),
    (18, 0x8080_097D),
    (19, 0x8080_0D21),
    (20, 0x8080_0E22),
    (21, 0x8080_0C56),
    (25, 0x8080_0E31),
    (26, 0x8080_0CB8),
    (28, 0x8080_0C9C),
    (30, 0x8080_0CD2),
    (31, 0x8080_0CF6),
    (32, 0x8080_0A22),
    (33, 0x8080_0A3D),
    (35, 0x8080_0A17),
    (36, 0x8080_0BD0),
    (37, 0x8080_0D06),
    (44, 0x8080_0F1F),
    (45, 0x8080_0F23),
];

fn lookup(table: &[(u32, Handle)], kind: u32) -> Option<Handle> {
    table.iter().find(|(k, _)| *k == kind).map(|(_, h)| *h)
}

/// The definition of a host -> client body of this kind, if it is a plain one-definition body.
pub fn h2c_definition(kind: u32) -> Option<Handle> {
    lookup(&H2C_DEF, kind)
}

/// The definition of a client -> host body of this kind, if the client sends it as one struct image.
pub fn c2h_definition(kind: u32) -> Option<Handle> {
    lookup(&C2H_DEF, kind)
}

/// Kinds the client sends as a DELTA against what it sent before (`ah_ref.C2H_DELTA`; sub_1CA00C): one bit "anything
/// changed", then the struct with a presence bit per optional member = "this member changed"; an absent member keeps its last
/// value. Only kind 21 (client_authoritative_data_update; the first after a join carries the whole record).
pub fn is_delta(kind: u32) -> bool {
    kind == kind::CLIENT_AUTHORITATIVE_DATA_UPDATE
}

/// Host bodies with one presence bit in front of the struct (`replicate_membership`; ah_ref `presence_bit=True`).
pub fn h2c_presence_bit(kind: u32) -> bool {
    kind == kind::REPLICATE_MEMBERSHIP
}

/// Definition handles used by the activity-host bodies (ah_ref.py constants; where each was read is said there).
pub mod def {
    use super::Handle;
    /// the 0x750-byte struct inside BAP 0x06
    pub const MANAGER_REQUEST: Handle = 0x8080_09C5;
    /// request struct of the WorldServer-style message 1303 inside BAP 0x06
    pub const STARTUP_OPTIONS: Handle = 0x8080_186E;
    pub const STARTUP_OPTIONS_NUMBER: u16 = 1303;
    pub const JOIN_REQUEST: Handle = 0x8080_0E98;
    pub const JOIN_RESULT: Handle = 0x8080_0A58;
    /// {8 bytes machine id, 8 bytes, s64, s64, u64}; 0x28 bytes
    pub const IDENTITY: Handle = 0x8080_0C2D;
    pub const MEMBERSHIP: Handle = 0x8080_09ED;
    /// the client's authoritative record (kind 21 body; the second half of a membership member entry)
    pub const CLIENT_DATA: Handle = 0x8080_0C56;
    /// opt s32 bubble count, 65 x {opt 8 bytes machine, opt u16 sequence, bool}
    pub const AUTHORITY_TABLE: Handle = 0x8080_0CF7;
    /// u32 bundle, s8 type (6 bits, bias 1), s16 index (bias 0x8000)
    pub const SLOT_REFERENCE: Handle = 0x8080_04B1;
    pub const ENTITY_SLOTS: Handle = 0x8080_0D64;
    pub const GLOBAL_ACTIVITY_STATE: Handle = 0x8080_0E76;
    pub const WORLD_GLOBALS: Handle = 0x8080_0DC1;
    pub const CLAIM: Handle = 0x8080_0D58;
    pub const PURGE: Handle = 0x8080_0D10;
    pub const HEARTBEAT: Handle = 0x8080_0D06;
    pub const INCIDENT: Handle = 0x8080_097D;
    pub const LIFETIME_TYPE: i8 = 16;
    pub const LIFETIME_AUTH: Handle = 0x8080_08A3;
    pub const PLAYER_TYPE: i8 = 12;
    pub const PLAYER_AUTH: Handle = 0x8080_22A5;
    pub const PLAYER_SENSE: Handle = 0x8080_2C30;
    pub const SQUAD_AUTH: Handle = 0x8080_071E;
    pub const SQUAD_SENSE: Handle = 0x8080_0357;
    pub const ACTOR_AUTH: Handle = 0x8080_0868;
    pub const ACTOR_SENSE: Handle = 0x8080_05D9;
    pub const OBJECT_AUTH: Handle = 0x8080_07D9;
    pub const OBJECT_SENSE: Handle = 0x8080_0387;
    pub const SEQUENCE_AUTH: Handle = 0x8080_29A1;
    pub const PLAYER_OBJECTIVE_AUTH: Handle = 0x8080_2A1B;
    pub const TRIGGER_AUTH: Handle = 0x8080_0463;
    pub const CINEMATIC_AUTH: Handle = 0x8080_254D;
    pub const DEVICE_RECORD: Handle = 0x8080_279A;
}

/// The FNV-1 offset basis: the client's "no name" hash.
pub const NO_HASH: u32 = 0x811C_9DC5;
/// The authority table has 65 entries: 64 bubbles + entry 64 (the domain).
pub const BUBBLES: usize = 64;
/// Bubble rows of the membership's block at +0x2E48 (struct 0x80800C6F, 0xD8 bytes each).
pub const MEMBERSHIP_ROWS: usize = 40;
/// Member entries of a membership (0x250 bytes each from +8).
pub const MEMBERS: usize = 20;
/// Largest activity message body the client takes (ah_ref.notification).
pub const MAX_BODY: usize = 0x1DFF0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_python_numbering() {
        assert_eq!(name(0), Some("entity_slots_allocated"));
        assert_eq!(name(21), Some("client_authoritative_data_update"));
        assert_eq!(name(45), Some("connection_quality_report"));
        assert_eq!(name(46), None);
        assert_eq!(c2h_definition(21), Some(0x8080_0C56));
        assert_eq!(h2c_definition(11), Some(def::MEMBERSHIP));
        assert_eq!(c2h_definition(6), None);
        assert!(is_delta(21) && !is_delta(3));
    }
}
