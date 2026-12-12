//! Client -> host activity messages: decoding each kind's body, the typed views the server acts on, and the client's
//! authoritative record (kind 21) kept as the merge of its deltas.
//!
//! The generic decode mirrors `ah_ref.Host.decode_client` (image, presence flags, value); the typed views mirror what
//! `sre_server/activityhost.py` reads from the image (`_on_join`, `_answer_one`, `_entity_answer`, `_on_reservation`,
//! `on_notification`'s kind 21 / 18 / 37 handling) and the handlers that read kinds 44 / 45 (peer_watch_x360.py,
//! fr5_fairplay_x360.py `decode_link`).

use frontier_codec::{BitReader, Handle, Image, Schema, Value};

use crate::bodies::SlotRef;
use crate::envelope::{be_u32, be_u64, parse_manager_request_raw};
use crate::error::AhError;
use crate::kinds::{self, def, kind};

impl From<frontier_codec::CodecError> for AhError {
    fn from(e: frontier_codec::CodecError) -> AhError {
        AhError::Codec(e.to_string())
    }
}

/// One decoded client body (`ah_ref.Host.decode_client` -> (image, flags, value)).
#[derive(Debug, Clone, PartialEq)]
pub struct ClientBody {
    pub kind: u32,
    pub definition: Handle,
    /// None for a delta kind whose "anything changed" bit is 0 (the Python returns `(None, set(), {})`).
    pub image: Option<Image>,
    /// The value view; for a delta kind it holds only the members sent.
    pub value: Value,
    /// Bits of the body the decode used (the rest is the zero padding to a byte).
    pub bits_used: usize,
}

/// Decode a client body of a kind with a definition ([`kinds::c2h_definition`]). Kind 6 is not one of them
/// ([`crate::sense::decode_sense_update`]); an unknown kind is [`AhError::UnknownKind`].
pub fn decode_client(schema: &Schema, kind: u32, body: &[u8]) -> Result<ClientBody, AhError> {
    let definition: Handle = kinds::c2h_definition(kind)
        .ok_or(AhError::UnknownKind(kind))?
        .into();
    let mut r = BitReader::new(body);
    if kinds::is_delta(kind) && !r.read_bit()? {
        return Ok(ClientBody {
            kind,
            definition,
            image: None,
            value: Value::empty(),
            bits_used: r.pos(),
        });
    }
    let image = schema.decode_image(definition, &mut r)?;
    let value = schema.image_to_value(definition, &image)?;
    Ok(ClientBody {
        kind,
        definition,
        image: Some(image),
        value,
        bits_used: r.pos(),
    })
}

/// Encode a client body (the client's own send: every optional member present unless the image says otherwise). For
/// replay / load tests and round-trip checks; a delta kind gets its "changed" bit (1).
pub fn encode_client(schema: &Schema, kind: u32, image: &Image) -> Result<Vec<u8>, AhError> {
    let definition: Handle = kinds::c2h_definition(kind)
        .ok_or(AhError::UnknownKind(kind))?
        .into();
    let mut w = frontier_codec::BitWriter::new();
    if kinds::is_delta(kind) {
        w.write_bit(true);
    }
    schema.encode_image(definition, image, &mut w)?;
    Ok(w.finish())
}

/// As [`encode_client`] from a value (members the client sends, by offset).
pub fn encode_client_value(schema: &Schema, kind: u32, value: &Value) -> Result<Vec<u8>, AhError> {
    let definition: Handle = kinds::c2h_definition(kind)
        .ok_or(AhError::UnknownKind(kind))?
        .into();
    let image = schema.value_to_image(definition, value)?;
    encode_client(schema, kind, &image)
}

fn need(image: &Image, n: usize, what: &'static str) -> Result<(), AhError> {
    if image.bytes.len() < n {
        return Err(AhError::Truncated {
            what,
            need: n,
            have: image.bytes.len(),
        });
    }
    Ok(())
}

fn image_of(b: &ClientBody) -> Result<&Image, AhError> {
    b.image
        .as_ref()
        .ok_or(AhError::Invalid("no image (delta without change)"))
}

/// A member's 0x28-byte identity (definition 0x80800C2D): {+0 8-byte machine id, +8 8 bytes, +0x10 s64 account id, +0x18 s64
/// character id, +0x20 u64}. The same bytes travel in join_request +0x10, in the membership's member entries and in
/// request_peer_reservation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Identity(pub [u8; 0x28]);

impl Identity {
    pub fn from_slice(b: &[u8]) -> Option<Identity> {
        let mut a = [0u8; 0x28];
        a.copy_from_slice(b.get(..0x28)?);
        Some(Identity(a))
    }
    pub fn machine(&self) -> [u8; 8] {
        let mut a = [0u8; 8];
        a.copy_from_slice(&self.0[..8]);
        a
    }
    pub fn account_id(&self) -> i64 {
        be_u64(&self.0[0x10..0x18]) as i64
    }
    pub fn character_id(&self) -> i64 {
        be_u64(&self.0[0x18..0x20]) as i64
    }
}

/// join_request (kind 3, struct 0x80800E98): what `_on_join` reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinRequest {
    /// +0: echoed by join_result (the client takes a join_result only if it carries this nonce)
    pub nonce: u32,
    /// +8: the host id the client asks for (its session id when non-zero)
    pub session: u64,
    /// +0x10..0x38
    pub identity: Identity,
}

pub fn join_request(b: &ClientBody) -> Result<JoinRequest, AhError> {
    let i = image_of(b)?;
    need(i, 0x38, "join_request image")?;
    Ok(JoinRequest {
        nonce: be_u32(&i.bytes[0..4]),
        session: be_u64(&i.bytes[8..16]),
        identity: Identity::from_slice(&i.bytes[0x10..0x38]).ok_or(AhError::Invalid("identity"))?,
    })
}

/// activity_client_request_state_refresh (kind 17, struct 0x808009E7): the s32 at +4 = the bubble the client names (-1 =
/// none) (`_answer_one`).
pub fn refresh_bubble(b: &ClientBody) -> Result<i32, AhError> {
    let i = image_of(b)?;
    if i.bytes.len() < 8 {
        return Ok(-1);
    }
    Ok(be_u32(&i.bytes[4..8]) as i32)
}

/// membership_acknowledgement (kind 36, struct 0x80800BD0): the membership generation acknowledged (u32 +0).
pub fn membership_ack(b: &ClientBody) -> Result<u32, AhError> {
    let i = image_of(b)?;
    need(i, 4, "membership_acknowledgement image")?;
    Ok(be_u32(&i.bytes[0..4]))
}

/// allocate_entity_indices (kind 19, struct 0x80800D21): how many indices the client asks for (s32 +0).
pub fn allocate_count(b: &ClientBody) -> Result<i32, AhError> {
    let i = image_of(b)?;
    need(i, 4, "allocate_entity_indices image")?;
    Ok(be_u32(&i.bytes[0..4]) as i32)
}

/// A 12,288-bit entity index mask (0x600 bytes = 384 big-endian u32; index n = bit `n & 31` of word `n >> 5`, as
/// entity_slots_allocated and the client's 0x7DCD7C build it; `activityhost._mask_indices`).
#[derive(Clone, PartialEq, Eq)]
pub struct EntityMask(pub Box<[u8; 0x600]>);

impl std::fmt::Debug for EntityMask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EntityMask({} indices)", self.count())
    }
}

impl Default for EntityMask {
    fn default() -> EntityMask {
        EntityMask(Box::new([0u8; 0x600]))
    }
}

impl EntityMask {
    pub fn from_slice(b: &[u8]) -> Option<EntityMask> {
        let mut m = EntityMask::default();
        m.0.copy_from_slice(b.get(..0x600)?);
        Some(m)
    }
    pub fn from_indices<I: IntoIterator<Item = u16>>(it: I) -> EntityMask {
        let mut m = EntityMask::default();
        for n in it {
            m.insert(n);
        }
        m
    }
    /// byte and bit of index n: word n >> 5 is big-endian, so bit b of it is in byte 4 * word + 3 - b / 8
    fn at(n: u16) -> (usize, u8) {
        let (w, b) = (n as usize >> 5, n as usize & 31);
        (w * 4 + 3 - b / 8, 1 << (b % 8))
    }
    pub fn insert(&mut self, n: u16) {
        if (n as usize) < 12288 {
            let (i, m) = EntityMask::at(n);
            self.0[i] |= m;
        }
    }
    pub fn contains(&self, n: u16) -> bool {
        if (n as usize) >= 12288 {
            return false;
        }
        let (i, m) = EntityMask::at(n);
        self.0[i] & m != 0
    }
    pub fn union(&mut self, other: &EntityMask) {
        for (a, b) in self.0.iter_mut().zip(other.0.iter()) {
            *a |= *b;
        }
    }
    /// ascending (the order of `_mask_indices`)
    pub fn indices(&self) -> impl Iterator<Item = u16> + '_ {
        self.0.chunks_exact(4).enumerate().flat_map(|(w, c)| {
            let word = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
            (0..32u16)
                .filter(move |b| word >> b & 1 != 0)
                .map(move |b| w as u16 * 32 + b)
        })
    }
    pub fn count(&self) -> usize {
        self.0.iter().map(|b| b.count_ones() as usize).sum()
    }
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|&b| b == 0)
    }
}

/// free_entity_indices (kind 20, struct 0x80800E22): the indices given back (image +0..0x600).
pub fn free_indices(b: &ClientBody) -> Result<EntityMask, AhError> {
    let i = image_of(b)?;
    EntityMask::from_slice(&i.bytes).ok_or(AhError::Truncated {
        what: "free_entity_indices",
        need: 0x600,
        have: i.bytes.len(),
    })
}

/// abandon_entity_slots (kind 25, 0x80800E31) / abdicate_authority (kind 32, 0x80800A22) / request_purge_entity_slots (kind 26,
/// 0x80800CB8): a byte at +0 (25 / 32: the bubble; 26: the owner the purge must carry), the mask at +4, and (25 only) the s8
/// owner at +0x604 (`_entity_answer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityRelease {
    pub first: u8,
    pub mask: EntityMask,
    /// kind 25: +0x604 (the entity owner byte the claim carries); None for 26 / 32
    pub owner: Option<u8>,
}

pub fn entity_release(b: &ClientBody) -> Result<EntityRelease, AhError> {
    let i = image_of(b)?;
    need(i, 0x604, "entity release image")?;
    let owner = if b.kind == kind::ABANDON_ENTITY_SLOTS {
        i.bytes.get(0x604).copied()
    } else {
        None
    };
    Ok(EntityRelease {
        first: i.bytes[0],
        mask: EntityMask::from_slice(&i.bytes[4..0x604]).unwrap_or_default(),
        owner,
    })
}

/// request_peer_reservation (kind 12, 0x80800BB9: +0 u32, +8 u32 count, +0x10 up to 20 identities) / release_peer_reservation
/// (kind 13, 0x80800A1D: +0 u32, +4 u32, +8 the machine id) (`_on_reservation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reservation {
    Request {
        word: u32,
        identities: Vec<Identity>,
    },
    Release {
        word: u32,
        second: u32,
        machine: [u8; 8],
    },
}

pub fn reservation(b: &ClientBody) -> Result<Reservation, AhError> {
    let i = image_of(b)?;
    match b.kind {
        kind::REQUEST_PEER_RESERVATION => {
            need(i, 0x10, "request_peer_reservation image")?;
            let count = (be_u32(&i.bytes[8..12]) as usize).min(20);
            let identities = (0..count)
                .filter_map(|k| {
                    i.bytes
                        .get(0x10 + k * 0x28..0x38 + k * 0x28)
                        .and_then(Identity::from_slice)
                })
                .collect();
            Ok(Reservation::Request {
                word: be_u32(&i.bytes[0..4]),
                identities,
            })
        }
        kind::RELEASE_PEER_RESERVATION => {
            need(i, 0x10, "release_peer_reservation image")?;
            let mut machine = [0u8; 8];
            machine.copy_from_slice(&i.bytes[8..16]);
            Ok(Reservation::Release {
                word: be_u32(&i.bytes[0..4]),
                second: be_u32(&i.bytes[4..8]),
                machine,
            })
        }
        k => Err(AhError::UnknownKind(k)),
    }
}

/// peer_leave_request (kind 14, 0x80800E84): {+0 u32, +4 u32, +8 machine id}. The Python acts on the kind alone.
pub fn peer_leave(b: &ClientBody) -> Result<(u32, u32, [u8; 8]), AhError> {
    let i = image_of(b)?;
    need(i, 0x10, "peer_leave_request image")?;
    let mut machine = [0u8; 8];
    machine.copy_from_slice(&i.bytes[8..16]);
    Ok((be_u32(&i.bytes[0..4]), be_u32(&i.bytes[4..8]), machine))
}

/// report_lag_switch (kind 44, 0x80800F1F): the machine ids of the peers whose stream to this console stalled
/// (fr5_fairplay_x360.decode_link: value +0 -> list +4 -> each entry's 8-byte machine at +0).
pub fn lag_switch_peers(b: &ClientBody) -> Vec<[u8; 8]> {
    let mut out = Vec::new();
    let Some(list) = b
        .value
        .get(0)
        .and_then(|v| v.get(4))
        .and_then(Value::as_list)
    else {
        return out;
    };
    for e in list.iter().flatten() {
        if let Some(m) = e.get(0).and_then(bytes8) {
            out.push(m);
        }
    }
    out
}

/// connection_quality_report (kind 45, 0x80800F23): (mean, max, jitter) in ms = value +0 -> +0x18 -> +0 / +4 / +8
/// (fr5_fairplay_x360.decode_link).
pub fn connection_quality(b: &ClientBody) -> Option<(i64, i64, i64)> {
    let t = b.value.get(0)?.get(0x18)?;
    Some((
        t.get(0)?.as_i64()?,
        t.get(4)?.as_i64()?,
        t.get(8)?.as_i64()?,
    ))
}

fn bytes8(v: &Value) -> Option<[u8; 8]> {
    let mut a = [0u8; 8];
    for (i, b) in a.iter_mut().enumerate() {
        *b = v.get(i as u32)?.as_int()? as u8;
    }
    Some(a)
}

/// send_client_heartbeat (kind 37, 0x80800D06): one polymorphic member; the definition of the telemetry body it carries
/// (0x80802F50 in runs H20) or None for the empty heartbeat (the single bit 0). The Python logs only this summary.
pub fn heartbeat_definition(b: &ClientBody) -> Option<Handle> {
    match b.value.get(0)? {
        Value::Poly { definition, .. } => *definition,
        _ => None,
    }
}

/// The incident (kind 18, 0x8080097D) as `on_notification` reads it: up to fifteen 11-bit integers ([`incident_records`]; the
/// first is taken to be the incident type), an optional list of u32 (+0x40), up to 500 bytes of event data (+0x84 -> +4).
#[derive(Debug, Clone, PartialEq)]
pub struct Incident {
    pub records: Vec<Vec<i64>>,
    pub data: Vec<u8>,
}

pub fn incident(b: &ClientBody) -> Incident {
    let data = b
        .value
        .get(0x84)
        .and_then(|d| d.get(4))
        .and_then(Value::as_list)
        .map(|l| {
            l.iter()
                .map(|x| x.as_ref().and_then(Value::as_int).unwrap_or(0) as u8)
                .collect()
        })
        .unwrap_or_default();
    Incident {
        records: incident_records(&b.value),
        data,
    }
}

/// The integer records of an incident value (`sre_server/loot.py incident_records`): value +0 -> +4; a list of plain integers
/// is ONE record; else every struct item of it is a record of its integer members in offset order.
pub fn incident_records(value: &Value) -> Vec<Vec<i64>> {
    let Some(rows) = value.get(0).and_then(|b| b.get(4)).and_then(Value::as_list) else {
        return Vec::new();
    };
    let ints: Option<Vec<i64>> = rows
        .iter()
        .map(|x| x.as_ref().and_then(Value::as_i64))
        .collect();
    match ints {
        Some(v) if !v.is_empty() => vec![v],
        _ => rows
            .iter()
            .flatten()
            .filter_map(Value::as_struct)
            .map(|m| m.values().filter_map(Value::as_i64).collect())
            .collect(),
    }
}

/// A kill's loot nonce from an incident's payload bytes (`ah_ref.incident_loot_nonce`): u32 = bits 0-31, s8 = bits 32-34
/// minus 1, s64 = bits 35-98. None below 13 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LootNonce {
    pub serial: u32,
    pub kind: i8,
    pub id: i64,
}

pub fn incident_loot_nonce(data: &[u8]) -> Option<LootNonce> {
    if data.len() < 13 {
        return None;
    }
    let mut r = BitReader::new(&data[..13]);
    let serial = r.read(32).ok()? as u32;
    let kind = r.read(3).ok()? as i8 - 1;
    let id = r.read(64).ok()? as i64;
    Some(LootNonce { serial, kind, id })
}

/// The client's authoritative record (kind 21, struct 0x80800C56) as the host holds it: the deep merge of every delta the
/// link received (`activityhost._merge`: members a delta carries replace the old ones, nested structs merge, lists are
/// replaced whole). The value is what the membership relays in the member's entry (+0x28).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClientRecord {
    pub value: Option<Value>,
}

/// The transfer state a kind 21 reports (block +0xB8 of the merged record; `on_notification`): `destination` = +0xB8 +0xA0
/// +0 (a bubble handle, -1 = arrived / none), `source` = +0xB8 +0 +0, `sequence` = +0x140, `sync` = +0x141, `sub_stage` =
/// +0x142. Reported only when the delta carries the +0xB8 block, as the Python's `transfer` note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TransferRecord {
    pub destination: Option<i64>,
    pub source: Option<i64>,
    pub sequence: Option<i64>,
    pub sync: Option<i64>,
    pub sub_stage: Option<i64>,
}

impl ClientRecord {
    /// Merge one kind 21 body's value; -> the transfer record when the delta carried the +0xB8 block.
    pub fn apply(&mut self, delta: &Value) -> Option<TransferRecord> {
        match &mut self.value {
            Some(v) => merge(v, delta),
            None => self.value = Some(delta.clone()),
        }
        delta.get(0xB8).filter(|b| b.as_struct().is_some())?;
        let merged = self.value.as_ref()?.get(0xB8)?;
        Some(TransferRecord {
            destination: merged
                .get(0xA0)
                .and_then(|d| d.get(0))
                .and_then(Value::as_i64),
            source: merged.get(0).and_then(|d| d.get(0)).and_then(Value::as_i64),
            sequence: merged.get(0x140).and_then(Value::as_i64),
            sync: merged.get(0x141).and_then(Value::as_i64),
            sub_stage: merged.get(0x142).and_then(Value::as_i64),
        })
    }
}

/// `activityhost._merge`: deep merge of a codec value; struct members of `delta` replace or merge into `into`.
pub fn merge(into: &mut Value, delta: &Value) {
    let (Value::Struct(a), Value::Struct(d)) = (into, delta) else {
        return;
    };
    for (k, v) in d {
        match (a.get_mut(k), v) {
            (Some(old @ Value::Struct(_)), Value::Struct(_)) => merge(old, v),
            _ => {
                a.insert(*k, v.clone());
            }
        }
    }
}

/// The decoded BAP 0x06 (`ah_ref.parse_manager_request`).
#[derive(Debug, Clone, PartialEq)]
pub struct ManagerRequest {
    pub tag: u8,
    pub command_line: Option<Vec<u8>>,
    pub trailer: u64,
    /// options: message 1303 (struct 0x8080186E): activity index (+0), type (+2), flags (+3, +4)
    pub options: Option<StartupOptions>,
    /// the stream: struct 0x808009C5
    pub request: Option<ManagerRequestImage>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StartupOptions {
    pub number: u16,
    pub activity_index: i128,
    pub kind: i128,
    pub flag_3: i128,
    pub flag_4: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerRequestImage {
    pub image: Vec<u8>,
    pub kind: i8,
    pub nonce: u32,
    pub activity_type: i8,
    pub activity_index: i16,
    pub activity_byte: i8,
    pub strings: [Vec<u8>; 4],
    pub member_count: i32,
    pub members: Vec<Identity>,
    pub machine: [u8; 8],
    pub trailer: i64,
    pub allowance_ms: u32,
}

pub fn decode_manager_request(schema: &Schema, payload: &[u8]) -> Result<ManagerRequest, AhError> {
    let raw = parse_manager_request_raw(payload)?;
    let mut out = ManagerRequest {
        tag: raw.tag,
        command_line: raw.command_line.map(<[u8]>::to_vec),
        trailer: raw.trailer,
        options: None,
        request: None,
    };
    if !raw.options.is_empty() {
        let mut r = BitReader::new(raw.options);
        let number = r.read(16)? as u16;
        let image = schema.decode_image(def::STARTUP_OPTIONS.into(), &mut r)?;
        let v = schema.image_to_value(def::STARTUP_OPTIONS.into(), &image)?;
        let g = |o: u32| v.get(o).and_then(Value::as_int).unwrap_or(0);
        out.options = Some(StartupOptions {
            number,
            activity_index: g(0),
            kind: g(2),
            flag_3: g(3),
            flag_4: g(4),
        });
    }
    if !raw.stream.is_empty() {
        let mut r = BitReader::new(raw.stream);
        let img = schema
            .decode_image(def::MANAGER_REQUEST.into(), &mut r)?
            .bytes;
        if img.len() < 0x74C {
            return Err(AhError::Truncated {
                what: "manager request image",
                need: 0x74C,
                have: img.len(),
            });
        }
        let s = |o: usize| {
            img[o..o + 0x100]
                .split(|&c| c == 0)
                .next()
                .unwrap_or(&[])
                .to_vec()
        };
        let member_count = be_u32(&img[0x410..0x414]) as i32;
        let members = (0..member_count.clamp(0, 20) as usize)
            .filter_map(|i| Identity::from_slice(&img[0x418 + i * 0x28..]))
            .collect();
        let mut machine = [0u8; 8];
        machine.copy_from_slice(&img[0x738..0x740]);
        out.request = Some(ManagerRequestImage {
            kind: img[0] as i8,
            nonce: be_u32(&img[4..8]),
            activity_type: img[8] as i8,
            activity_index: i16::from_be_bytes([img[0xA], img[0xB]]),
            activity_byte: img[0xC] as i8,
            strings: [s(0xE), s(0x10E), s(0x20E), s(0x30E)],
            member_count,
            members,
            machine,
            trailer: be_u64(&img[0x740..0x748]) as i64,
            allowance_ms: be_u32(&img[0x748..0x74C]),
            image: img,
        });
    }
    Ok(out)
}

/// A typed client message: what the server acts on, decoded once on the link's task.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientMsg {
    Join(JoinRequest),
    Refresh {
        bubble: i32,
    },
    /// kind 21: the delta value (merge it with [`ClientRecord::apply`])
    AuthoritativeData(Value),
    Keepalive,
    MembershipAck {
        generation: u32,
    },
    Heartbeat {
        definition: Option<Handle>,
    },
    Allocate {
        count: i32,
    },
    Free(EntityMask),
    Abandon(EntityRelease),
    PurgeRequest(EntityRelease),
    Abdicate(EntityRelease),
    Reservation(Reservation),
    PeerLeave {
        machine: [u8; 8],
    },
    Incident(Incident),
    LagSwitch {
        peers: Vec<[u8; 8]>,
    },
    ConnectionQuality {
        mean: i64,
        max: i64,
        jitter: i64,
    },
    /// kind 6: the raw body; its rows need the slots' Sense definitions ([`crate::sense::decode_sense_update`])
    SenseUpdate(Vec<u8>),
    /// any other kind with a definition: its decoded body
    Other(ClientBody),
    /// a kind without a known definition (the Python logs `definition: None` and the bytes)
    Unknown {
        kind: u32,
        body: Vec<u8>,
    },
}

/// Decode a client body into the typed message the server acts on.
pub fn decode_client_msg(schema: &Schema, kind: u32, body: &[u8]) -> Result<ClientMsg, AhError> {
    if kind == kind::SENSOR_SENSE_UPDATE {
        return Ok(ClientMsg::SenseUpdate(body.to_vec()));
    }
    if kinds::c2h_definition(kind).is_none() {
        return Ok(ClientMsg::Unknown {
            kind,
            body: body.to_vec(),
        });
    }
    let b = decode_client(schema, kind, body)?;
    Ok(match kind {
        kind::JOIN_REQUEST => ClientMsg::Join(join_request(&b)?),
        kind::REQUEST_STATE_REFRESH => ClientMsg::Refresh {
            bubble: refresh_bubble(&b)?,
        },
        kind::CLIENT_AUTHORITATIVE_DATA_UPDATE => ClientMsg::AuthoritativeData(b.value),
        kind::KEEPALIVE_REQUEST => ClientMsg::Keepalive,
        kind::MEMBERSHIP_ACKNOWLEDGEMENT => ClientMsg::MembershipAck {
            generation: membership_ack(&b)?,
        },
        kind::SEND_CLIENT_HEARTBEAT => ClientMsg::Heartbeat {
            definition: heartbeat_definition(&b),
        },
        kind::ALLOCATE_ENTITY_INDICES => ClientMsg::Allocate {
            count: allocate_count(&b)?,
        },
        kind::FREE_ENTITY_INDICES => ClientMsg::Free(free_indices(&b)?),
        kind::ABANDON_ENTITY_SLOTS => ClientMsg::Abandon(entity_release(&b)?),
        kind::REQUEST_PURGE_ENTITY_SLOTS => ClientMsg::PurgeRequest(entity_release(&b)?),
        kind::ABDICATE_AUTHORITY => ClientMsg::Abdicate(entity_release(&b)?),
        kind::REQUEST_PEER_RESERVATION | kind::RELEASE_PEER_RESERVATION => {
            ClientMsg::Reservation(reservation(&b)?)
        }
        kind::PEER_LEAVE_REQUEST => ClientMsg::PeerLeave {
            machine: peer_leave(&b)?.2,
        },
        kind::INCIDENT => ClientMsg::Incident(incident(&b)),
        kind::REPORT_LAG_SWITCH => ClientMsg::LagSwitch {
            peers: lag_switch_peers(&b),
        },
        kind::CONNECTION_QUALITY_REPORT => match connection_quality(&b) {
            Some((mean, max, jitter)) => ClientMsg::ConnectionQuality { mean, max, jitter },
            None => ClientMsg::Other(b),
        },
        _ => ClientMsg::Other(b),
    })
}

/// A slot reference read from an image at `off` (u32 bundle, s8 type at +4, s16 index at +6).
pub fn slot_ref_at(image: &[u8], off: usize) -> Option<SlotRef> {
    let b = image.get(off..off + 8)?;
    Some(SlotRef::new(
        be_u32(b),
        b[4] as i8,
        i16::from_be_bytes([b[6], b[7]]),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // activityhost._mask_indices: index n = bit n & 31 of big-endian word n >> 5
    #[test]
    fn entity_mask_word_order() {
        let m = EntityMask::from_indices([0, 1, 31, 32, 12287, 12288]);
        assert_eq!(&m.0[0..8], &[0x80, 0, 0, 0x03, 0, 0, 0, 0x01]);
        assert_eq!(m.0[0x5FC], 0x80);
        assert_eq!(m.indices().collect::<Vec<_>>(), vec![0, 1, 31, 32, 12287]);
        assert!(m.contains(31) && !m.contains(30) && !m.contains(12288));
        assert_eq!(m.count(), 5);
    }

    #[test]
    fn loot_nonce_bits() {
        // ah_ref._selftest: u32 0x1082E893, 3 bits 2, s64 0x0123456789ABCDEF, then 8 bits
        let mut w = frontier_codec::BitWriter::new();
        w.write(0x1082_E893, 32).unwrap();
        w.write(2, 3).unwrap();
        w.write(0x0123_4567_89AB_CDEF, 64).unwrap();
        w.write(0x5A, 8).unwrap();
        let n = incident_loot_nonce(&w.finish()).unwrap();
        assert_eq!(
            n,
            LootNonce {
                serial: 0x1082_E893,
                kind: 1,
                id: 0x0123_4567_89AB_CDEF
            }
        );
        assert!(incident_loot_nonce(&[0; 12]).is_none());
    }
}
