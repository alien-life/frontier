//! Host -> client bodies other than sensor_auth_update (crate::sensor): join_result (4), entity_slots_allocated (0),
//! world_globals_state (2), global_activity_state (1), replicate_membership (11), claim (23), purge (24), and a generic
//! encode / decode of every one-definition kind.
//!
//! Each builder takes plain data and mirrors one builder of `destiny_re/tools/ah_ref.py` (`Host.join_result`, ...) or of
//! `sre_server/activityhost.py` (`_claim`, `_purge_requested`, `_MMHost`); the client-side meaning of each member is said
//! there.

use frontier_codec::{BitReader, BitWriter, Handle, Image, Schema, Value};

use crate::bodies::{byte_array, chars, int, st};
use crate::client::{EntityMask, Identity};
use crate::error::AhError;
use crate::kinds::{self, def, BUBBLES, MEMBERSHIP_ROWS, NO_HASH};

/// Encode a host body of a one-definition kind from its image (kind 11 gets its presence bit).
pub fn encode_h2c(schema: &Schema, kind: u32, image: &Image) -> Result<Vec<u8>, AhError> {
    let h: Handle = kinds::h2c_definition(kind)
        .ok_or(AhError::UnknownKind(kind))?
        .into();
    let mut w = BitWriter::with_capacity(image.bytes.len() / 4);
    if kinds::h2c_presence_bit(kind) {
        w.write_bit(true);
    }
    schema.encode_image(h, image, &mut w)?;
    Ok(w.finish())
}

/// Decode a host body of a one-definition kind (for replay and round trips). Kind 11 with its presence bit 0 -> None.
pub fn decode_h2c(schema: &Schema, kind: u32, body: &[u8]) -> Result<Option<Image>, AhError> {
    let h: Handle = kinds::h2c_definition(kind)
        .ok_or(AhError::UnknownKind(kind))?
        .into();
    let mut r = BitReader::new(body);
    if kinds::h2c_presence_bit(kind) && !r.read_bit()? {
        return Ok(None);
    }
    Ok(Some(schema.decode_image(h, &mut r)?))
}

/// join_result's own members (struct 0x80800A58, 0x198 bytes; `ah_ref.Host.join_result`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinResult {
    /// +0xF8 (3 bits, bias 1): 0 = accepted
    pub result: u8,
    /// +0xF9: up to 127 characters
    pub host_name: Vec<u8>,
    /// +0x18C: the console's first ENTITY epoch S (ah_epoch_lockstep levels a late joiner with it)
    pub epoch: u8,
    /// +0x188
    pub activity_time: i32,
    /// +0x18E
    pub window_a_ms: u16,
    /// +0x190: the interval after which the client sends its keepalive (kind 15)
    pub window_b_ms: u16,
    pub u32_17c: u32,
    pub s32_180: i32,
    pub u32_184: u32,
    pub u32_194: u32,
}

impl JoinResult {
    /// What activityhost._step sends: `keepalive_ms` in both windows, activity time 0 (W5 HostMsg::JoinResult).
    pub fn new(result: u8, epoch: u8, keepalive_ms: u16, host_name: &[u8]) -> JoinResult {
        JoinResult {
            result,
            epoch,
            window_a_ms: keepalive_ms,
            window_b_ms: keepalive_ms,
            host_name: host_name.to_vec(),
            ..JoinResult::default()
        }
    }
}

impl Default for JoinResult {
    fn default() -> JoinResult {
        JoinResult {
            result: 0,
            host_name: Vec::new(),
            epoch: 0,
            activity_time: 0,
            window_a_ms: 2000,
            window_b_ms: 2000,
            u32_17c: 0,
            s32_180: 0,
            u32_184: 0,
            u32_194: 0,
        }
    }
}

/// join_result (kind 4): the client's join_request body echoed bit for bit (its struct is the first 0xF8 bytes; its presence
/// flags are kept), then `p`'s members.
pub fn join_result(
    schema: &Schema,
    join_request_body: &[u8],
    p: &JoinResult,
) -> Result<Vec<u8>, AhError> {
    let req = schema.decode_image(
        def::JOIN_REQUEST.into(),
        &mut BitReader::new(join_request_body),
    )?;
    join_result_from_image(schema, &req, p)
}

/// As [`join_result`] from the decoded join_request image.
pub fn join_result_from_image(
    schema: &Schema,
    request: &Image,
    p: &JoinResult,
) -> Result<Vec<u8>, AhError> {
    if p.host_name.len() > 127 {
        return Err(AhError::Invalid("host name longer than 127 characters"));
    }
    let mut out = vec![0u8; 0x198];
    let n = request.bytes.len().min(0xF8);
    out[..n].copy_from_slice(&request.bytes[..n]);
    out[0xF8] = p.result;
    out[0xF9..0xF9 + p.host_name.len()].copy_from_slice(&p.host_name);
    out[0x17C..0x180].copy_from_slice(&p.u32_17c.to_be_bytes());
    out[0x180..0x184].copy_from_slice(&p.s32_180.to_be_bytes());
    out[0x184..0x188].copy_from_slice(&p.u32_184.to_be_bytes());
    out[0x188..0x18C].copy_from_slice(&p.activity_time.to_be_bytes());
    out[0x18C] = p.epoch;
    out[0x18E..0x190].copy_from_slice(&p.window_a_ms.to_be_bytes());
    out[0x190..0x192].copy_from_slice(&p.window_b_ms.to_be_bytes());
    out[0x194..0x198].copy_from_slice(&p.u32_194.to_be_bytes());
    let img = Image {
        bytes: out,
        presence: request.presence.clone(),
    };
    let mut w = BitWriter::with_capacity(0x120);
    schema.encode_image(def::JOIN_RESULT.into(), &img, &mut w)?;
    Ok(w.finish())
}

/// entity_slots_allocated (kind 0, struct 0x80800D64): 384 x u32 = a 12,288-bit mask, bit n of word n >> 5 = `1 << (n & 31)`
/// (NOT the MSB-first order of [`EntityMask`]). `None` = all (`ah_ref.Host.entity_slots_allocated`); indices >= 12288 are
/// ignored (the Python raises IndexError).
pub fn entity_slots_allocated(schema: &Schema, slots: Option<&[u16]>) -> Result<Vec<u8>, AhError> {
    let mut words = [if slots.is_none() { u32::MAX } else { 0 }; 384];
    for &n in slots.unwrap_or(&[]) {
        if (n as usize) < 12288 {
            words[n as usize >> 5] |= 1 << (n & 31);
        }
    }
    let mut bytes = Vec::with_capacity(1536);
    for w in words {
        bytes.extend_from_slice(&w.to_be_bytes());
    }
    let img = Image {
        bytes,
        presence: frontier_codec::Presence::all(),
    };
    Ok(schema.encode_image_bytes(def::ENTITY_SLOTS.into(), &img)?)
}

/// As [`entity_slots_allocated`] from a mask of [`EntityMask`] form.
pub fn entity_slots_from_mask(schema: &Schema, mask: &EntityMask) -> Result<Vec<u8>, AhError> {
    let v: Vec<u16> = mask.indices().collect();
    entity_slots_allocated(schema, Some(&v))
}

/// world_globals_state (kind 2, struct 0x80800DC1 = {bool, real32}): `ah_ref.Host.world_globals_state`.
pub fn world_globals_state(schema: &Schema, tick_ms: f64, valid: bool) -> Result<Vec<u8>, AhError> {
    let v = st([(
        0,
        st([(0, int(valid as u8)), (4, Value::Real(tick_ms as f32))]),
    )]);
    let mut w = BitWriter::new();
    schema.encode_value(def::WORLD_GLOBALS.into(), &v, &mut w)?;
    Ok(w.finish())
}

/// global_activity_state (kind 1, struct 0x80800E76 = {0x80800B8F}): `ah_ref.Host.global_activity_state`. The client loads the
/// scenario NAMED here (+0x994 of the world block) and checks the bubble count and states against it; +0x5C (the activity
/// checksum) must equal the scenario tag's or the world transition fails (hub reason 54).
#[derive(Debug, Clone, PartialEq)]
pub struct GlobalActivityState {
    pub name: Vec<u8>,
    /// per bubble the state index to load (-1 = bubble not used); at most 64
    pub bubble_states: Vec<i8>,
    pub activity_index: i16,
    pub valid: bool,
    pub scenario: bool,
    pub draining: bool,
    pub instance: u64,
    /// +0x54: the start bubble HANDLE (index << 3 | state)
    pub s32_54: i32,
    /// +0x58 family checksum
    pub family_checksum: u32,
    /// +0x5C activity checksum
    pub activity_checksum: u32,
    pub world_valid: bool,
    pub world_u32: u32,
    pub world_flag: bool,
    pub server_time: u64,
    pub s16_992: i16,
    /// the world block's list (+0x60 +0x10, at most 50): the activity's named settings the client's gameplay code reads
    /// (a burn's damage factor, the Nightfall's -1.0 values, the difficulty tier ...); XeniaDestiny
    /// server/handlers/activity_settings_x360.py (NF5, STRIKE-LV) fills it, the bare Python sends it empty
    pub settings: Vec<ActivitySetting>,
}

/// One named activity setting (struct 0x80800D17 = {u32 name hash, polymorphic value}; activity_settings_x360.world_list).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActivitySetting {
    pub hash: u32,
    pub value: SettingValue,
}

/// The value of a setting with the definition it travels under (activity_settings_x360.TYPE_DEF).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettingValue {
    /// 0x80800A25
    Bool(bool),
    /// 0x80800D14
    Real32(f32),
    /// 0x80800BDC
    S32(i32),
    /// 0x80800A7D
    U32(u32),
}

impl SettingValue {
    pub fn definition(&self) -> u32 {
        match self {
            SettingValue::Bool(_) => 0x8080_0A25,
            SettingValue::Real32(_) => 0x8080_0D14,
            SettingValue::S32(_) => 0x8080_0BDC,
            SettingValue::U32(_) => 0x8080_0A7D,
        }
    }
    fn value(&self) -> Value {
        match *self {
            SettingValue::Bool(b) => int(b as u8),
            SettingValue::Real32(f) => Value::Real(f),
            SettingValue::S32(v) => int(v),
            SettingValue::U32(v) => int(v),
        }
    }
}

/// Max entries of the world list (struct 0x8080522B: 50 x 0x80800D17).
pub const MAX_SETTINGS: usize = 50;

impl GlobalActivityState {
    pub fn new(name: &[u8], bubble_states: Vec<i8>) -> GlobalActivityState {
        GlobalActivityState {
            name: name.to_vec(),
            bubble_states,
            activity_index: -1,
            valid: true,
            scenario: true,
            draining: false,
            instance: 0,
            s32_54: 0,
            family_checksum: 0,
            activity_checksum: 0,
            world_valid: true,
            world_u32: 0,
            world_flag: false,
            server_time: 0,
            s16_992: -1,
            settings: Vec::new(),
        }
    }

    pub fn value(&self) -> Result<Value, AhError> {
        if self.bubble_states.len() > BUBBLES {
            return Err(AhError::Invalid("at most 64 bubbles"));
        }
        let name = chars(&self.name, 40)
            .ok_or(AhError::Invalid("scenario name does not fit 40 characters"))?;
        let states = Value::st((0..BUBBLES).map(|i| {
            (
                i as u32,
                int(self.bubble_states.get(i).copied().unwrap_or(-1)),
            )
        }));
        let list = if self.settings.is_empty() {
            st([(0, int(0))])
        } else {
            let items = self.settings.iter().take(MAX_SETTINGS).map(|e| {
                let poly = Value::Poly {
                    definition: Some(e.value.definition().into()),
                    body: Some(Box::new(st([(0, e.value.value())]))),
                };
                Some(st([(0, int(e.hash)), (0x10, poly)]))
            });
            st([
                (0, int(self.settings.len().min(MAX_SETTINGS) as u32)),
                (0x10, Value::List(items.collect())),
            ])
        };
        let world = st([
            (0, int(self.world_valid as u8)),
            (0x10, list),
            (0x980, int(self.world_u32)),
            (0x984, int(self.world_flag as u8)),
            (0x988, int(self.server_time)),
            (0x990, int(self.activity_index)),
            (0x992, int(self.s16_992)),
            (0x994, name),
        ]);
        let gas = st([
            (0, int(self.valid as u8)),
            (1, int(self.scenario as u8)),
            (2, int(self.draining as u8)),
            (8, int(self.instance)),
            (0x10, int(self.bubble_states.len() as u32)),
            (0x14, states),
            (0x54, int(self.s32_54)),
            (0x58, int(self.family_checksum)),
            (0x5C, int(self.activity_checksum)),
            (0x60, world),
        ]);
        Ok(st([(0, gas)]))
    }

    pub fn encode(&self, schema: &Schema) -> Result<Vec<u8>, AhError> {
        let mut w = BitWriter::with_capacity(200);
        schema.encode_value(def::GLOBAL_ACTIVITY_STATE.into(), &self.value()?, &mut w)?;
        Ok(w.finish())
    }
}

/// One bubble row of the membership block (struct 0x80800C6F at +0x2E48 + 0xD8 * i; `ah_ref` rows): the client enters a bubble
/// only when the row whose `handle` is its destination carries ITS transfer sequence at its member index.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AckRow {
    /// +0: the bubble handle (index << 3 | state); -1 = unused (the client's scan stops there)
    pub handle: i32,
    /// +4 (s8, 2 bits)
    pub kind: i8,
    /// +8 {u8 sequence, s8 state, s8 member}
    pub sequence: u8,
    pub state: i8,
    pub member: i8,
    /// +0x28 +0x10: per member index the transfer sequence acknowledged
    pub acks: Vec<(u8, u8)>,
}

impl AckRow {
    /// A row acknowledging transfers (`{"id": handle, "ack": {member: sequence}}` in the Python).
    pub fn new(handle: i32, acks: Vec<(u8, u8)>) -> AckRow {
        AckRow {
            handle,
            kind: 0,
            sequence: 0,
            state: 0,
            member: -1,
            acks,
        }
    }
}

/// The host's order to move every member to another bubble slice (struct 0x80800BF9 at +0x5010; `transfer_request`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferOrder {
    /// 1 / 2 = go (stage 5), 3 = arrived -> respawn, 0 = none
    pub state: i8,
    pub sync: u8,
    /// the destination HANDLE (index << 3 | state)
    pub handle: i32,
    /// the spawn zone name hash (NO_HASH = none)
    pub zone: u32,
}

/// The block at +0x2E48 (struct 0x80800BD7): the forty rows, the epoch every sensor_auth_update must repeat (+0x5008), the s8
/// next to it (+0x5009; non-zero blocks every spawn), the transfer order, and the matchmaking host's machine (+0x5020,
/// `activityhost._MMHost`, H-ST5).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MembershipBlock {
    pub epoch: u8,
    pub rows: Vec<AckRow>,
    pub block_byte: Option<i8>,
    pub transfer: Option<TransferOrder>,
    pub mm_host: Option<[u8; 8]>,
}

/// replicate_membership (kind 11): one presence bit, then struct 0x808009ED (0x5038 bytes), decoded OVER the client's copy.
/// `ah_ref.Host.replicate_membership` (+ `activityhost._MMHost`).
#[derive(Debug, Clone, PartialEq)]
pub struct Membership {
    /// +0: the client acknowledges it with kind 36
    pub generation: u32,
    /// +4 (ah_ref `second`, 1)
    pub second: u32,
    /// member entries (+8 + 0x250 * index): the identity
    pub members: Vec<(u8, Identity)>,
    /// the members' relayed records (entry +0x28; the merged kind 21 value)
    pub client_data: Vec<MemberRecord>,
    /// (+0x5028, +0x502C, +0x5030); None = the members' bits in all three
    pub masks: Option<[u32; 3]>,
    /// None = the block is not sent (a delta that only moves the generation)
    pub block: Option<MembershipBlock>,
}

impl Membership {
    pub fn value(&self) -> Result<Value, AhError> {
        let mut entries = std::collections::BTreeMap::<u32, Value>::new();
        let mut used = 0u32;
        for (i, id) in &self.members {
            if *i as usize >= kinds::MEMBERS {
                return Err(AhError::Invalid("member index >= 20"));
            }
            let b = &id.0;
            let be = |o: usize| {
                let mut a = [0u8; 8];
                a.copy_from_slice(&b[o..o + 8]);
                a
            };
            let identity = st([
                (0, byte_array(&b[0..8])),
                (8, byte_array(&b[8..16])),
                (0x10, int(i64::from_be_bytes(be(0x10)))),
                (0x18, int(i64::from_be_bytes(be(0x18)))),
                (0x20, int(u64::from_be_bytes(be(0x20)))),
            ]);
            entries.insert(*i as u32 * 0x250, st([(0, identity)]));
            used |= 1 << i;
        }
        for r in &self.client_data {
            let mut data = r.record.clone();
            if let Some(sync) = r.sync_override {
                // BT2-T5 (activityhost._membership_body): the receiver's view of a member outside its order carries the
                // order's sync at +0xB8 +0x141 (only a record that has the +0xB8 block)
                if let Some(b) = data.get_mut(0xB8).filter(|b| b.as_struct().is_some()) {
                    b.set(0x141, int(sync));
                }
            }
            entries
                .entry(r.index as u32 * 0x250)
                .or_insert_with(Value::empty)
                .set(0x28, data);
        }
        let [m0, m1, m2] = self.masks.unwrap_or([used, used, used]);
        let mut v = st([
            (0, int(self.generation)),
            (4, int(self.second)),
            (8, Value::Struct(entries)),
            (0x5028, int(m0)),
            (0x502C, int(m1)),
            (0x5030, int(m2)),
        ]);
        if let Some(b) = &self.block {
            if b.rows.len() > MEMBERSHIP_ROWS {
                return Err(AhError::Invalid("at most 40 rows"));
            }
            let table = Value::st((0..MEMBERSHIP_ROWS).map(|i| {
                let row = match b.rows.get(i) {
                    Some(r) => st([
                        (0, int(r.handle)),
                        (4, int(r.kind)),
                        (
                            8,
                            st([(0, int(r.sequence)), (1, int(r.state)), (2, int(r.member))]),
                        ),
                        (
                            0x28,
                            st([(
                                0x10,
                                Value::st(r.acks.iter().map(|(m, s)| (*m as u32, int(*s)))),
                            )]),
                        ),
                    ]),
                    None => st([(0, int(-1)), (8, st([(2, int(-1))]))]),
                };
                (i as u32 * 0xD8, row)
            }));
            let mut epoch = st([(0, int(b.epoch))]);
            if let Some(x) = b.block_byte {
                epoch.set(1, int(x));
            }
            let mut block = st([(0, table), (0x21C0, epoch)]);
            if let Some(t) = &b.transfer {
                block.set(
                    0x21C8,
                    st([
                        (0, int(t.state)),
                        (
                            4,
                            st([(0, int(t.sync)), (4, int(t.handle)), (8, int(t.zone))]),
                        ),
                    ]),
                );
            }
            if let Some(m) = &b.mm_host {
                block.set(0x21D8, byte_array(m));
            }
            v.set(0x2E48, block);
        }
        Ok(v)
    }

    pub fn encode(&self, schema: &Schema) -> Result<Vec<u8>, AhError> {
        let img = schema.value_to_image(def::MEMBERSHIP.into(), &self.value()?)?;
        encode_h2c(schema, kinds::kind::REPLICATE_MEMBERSHIP, &img)
    }
}

/// One member's relayed record in a membership (W5 HostMsg::Membership client_data).
#[derive(Debug, Clone, PartialEq)]
pub struct MemberRecord {
    pub index: u8,
    /// the merged kind 21 value ([`crate::client::ClientRecord`])
    pub record: Value,
    /// Some(sync): written at +0xB8 +0x141 of this copy (BT2-T5)
    pub sync_override: Option<u8>,
}

/// advance_replication_epoch (kind 42, struct 0x80800ADC = {u8}): the console's new entity epoch S
/// (`activityhost._epoch_lockstep` "advance_epoch"; Unicorn-checked there, not live).
pub fn advance_replication_epoch(schema: &Schema, sequence: u8) -> Result<Vec<u8>, AhError> {
    let img = Image {
        bytes: vec![sequence],
        presence: frontier_codec::Presence::all(),
    };
    encode_h2c(schema, kinds::kind::ADVANCE_REPLICATION_EPOCH, &img)
}

/// A transfer order with no zone (`zone` = NO_HASH, ah_ref's default).
pub fn transfer_order(state: i8, sync: u8, handle: i32) -> TransferOrder {
    TransferOrder {
        state,
        sync,
        handle,
        zone: NO_HASH,
    }
}

/// claim_authority_over_abandoned_entity_slots (kind 23, struct 0x80800D58, 0x608 bytes): `u8 entity epoch | mask | s8:3 owner`
/// (`activityhost._claim`). The client answers with request_purge_entity_slots (26) for the same mask.
pub fn claim(schema: &Schema, epoch: u8, mask: &EntityMask, owner: u8) -> Result<Vec<u8>, AhError> {
    let mut out = vec![0u8; 0x608];
    out[0] = epoch;
    out[4..0x604].copy_from_slice(&mask.0[..]);
    out[0x604] = owner;
    Ok(schema.encode_image_bytes(
        def::CLAIM.into(),
        &Image {
            bytes: out,
            presence: frontier_codec::Presence::all(),
        },
    )?)
}

/// purge_abandoned_entity_slots (kind 24, struct 0x80800D10, 0x604 bytes): `s8:3 owner | u8 entity epoch | mask`
/// (`activityhost._purge_requested` / `_purge_peers`). The epoch must be the client's entity epoch S + 1 (R157 / F659).
pub fn purge(schema: &Schema, owner: u8, epoch: u8, mask: &EntityMask) -> Result<Vec<u8>, AhError> {
    let mut out = vec![0u8; 0x604];
    out[0] = owner;
    out[1] = epoch;
    out[4..0x604].copy_from_slice(&mask.0[..]);
    Ok(schema.encode_image_bytes(
        def::PURGE.into(),
        &Image {
            bytes: out,
            presence: frontier_codec::Presence::all(),
        },
    )?)
}
