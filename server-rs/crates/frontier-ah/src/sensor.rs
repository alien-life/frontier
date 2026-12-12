//! sensor_auth_update (host -> client kind 5): the authority table, the promote mask, the snapshot flag and the sensor rows.
//!
//! The 1.00 client parses (sub_1C85E0, rows in sub_1CE4A4; `ah_ref.Host.sensor_auth_update`):
//! ```text
//!     u8  epoch            rows are applied only if this equals the membership's epoch (+0x5008)
//!     bit has table
//!       65 bits            promote mask, entry 0 first (64 bubbles + entry 64)
//!       bit, table         one presence bit + struct 0x80800CF7, decoded over the client's current table
//!     u32 activity time
//!     bit snapshot         until one update with this bit set has arrived the client ignores all rows
//!     rows                 bit 1 | slot reference (54 bits) | u32 payload length in bits | payload
//!     bit 0
//! ```
//! A row's payload (`ah_ref.Host.auth_payload`): `[bit reset | bit body present | Auth body]` when the slot type has an Auth
//! state, then `[bit sense present [| bit flag | bit reset | bit body present | Sense body | u32 sense sequence]]` when it has a
//! Sense state.

use std::collections::BTreeMap;

use frontier_codec::{BitReader, BitWriter, Handle, Image, Schema, Value};

use crate::bodies::{byte_array, int, SlotRef};
use crate::error::AhError;
use crate::kinds::{def, BUBBLES};

/// One entry of the authority table (struct 0x80800CF7 +4 + 0xC * i): `{opt 8-byte machine, opt u16 sequence, bool}`.
/// The machine named holds the authority over that bubble (entry 64: the domain); a new sequence with the promote bit grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AuthorityEntry {
    pub machine: Option<[u8; 8]>,
    pub sequence: Option<u16>,
    pub flag: bool,
}

/// The authority table as the host sends it (`ah_ref.Host.authority_table`): optional bubble count, entries by index 0..=64.
/// Entries left out are absent on the wire (the client keeps its copy: the table is decoded over the current one).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AuthorityTable {
    pub bubble_count: Option<i32>,
    pub entries: BTreeMap<u8, AuthorityEntry>,
}

impl AuthorityTable {
    pub fn value(&self) -> Value {
        let mut v = Value::empty();
        if let Some(c) = self.bubble_count {
            v.set(0, int(c));
        }
        let rows = Value::st(self.entries.iter().map(|(i, e)| {
            let mut r = Value::st([(0xA, int(e.flag as u8))]);
            if let Some(m) = e.machine {
                r.set(0, byte_array(&m));
            }
            if let Some(s) = e.sequence {
                r.set(8, int(s));
            }
            (*i as u32 * 0xC, r)
        }));
        v.set(4, rows);
        v
    }

    pub fn image(&self, schema: &Schema) -> Result<Image, AhError> {
        Ok(schema.value_to_image(def::AUTHORITY_TABLE.into(), &self.value())?)
    }
}

/// The table part of an update: the image (from [`AuthorityTable::image`] or as parsed) and the 65 promote bits (bit i =
/// entry i).
#[derive(Debug, Clone, PartialEq)]
pub struct AuthorityPart {
    pub promote: u128,
    /// None = the table's presence bit is 0 (the Python never sends that; parsed for completeness)
    pub table: Option<Image>,
}

/// The promote mask of a list of entries (0..=64).
pub fn promote_mask<I: IntoIterator<Item = u8>>(entries: I) -> u128 {
    entries
        .into_iter()
        .filter(|&e| (e as usize) <= BUBBLES)
        .fold(0u128, |m, e| m | (1u128 << e))
}

/// One sensor row: the slot and its payload bits.
#[derive(Debug, Clone, PartialEq)]
pub struct SensorRow {
    pub slot: SlotRef,
    pub payload: BitWriter,
}

/// A whole sensor_auth_update.
#[derive(Debug, Clone, PartialEq)]
pub struct SensorAuthUpdate {
    pub epoch: u8,
    pub activity_time: u32,
    pub authority: Option<AuthorityPart>,
    pub snapshot: bool,
    pub rows: Vec<SensorRow>,
}

impl SensorAuthUpdate {
    /// The idle update (the Python's "tick"): epoch, no table, time, no snapshot, no rows = 6 bytes.
    pub fn idle(epoch: u8, activity_time: u32) -> SensorAuthUpdate {
        SensorAuthUpdate {
            epoch,
            activity_time,
            authority: None,
            snapshot: false,
            rows: Vec::new(),
        }
    }

    /// A table-only update (W5 HostMsg::Authority; activityhost._authority_update, the "authority" step).
    pub fn authority(
        schema: &Schema,
        epoch: u8,
        activity_time: u32,
        table: &AuthorityTable,
        promote: u128,
    ) -> Result<SensorAuthUpdate, AhError> {
        Ok(SensorAuthUpdate {
            epoch,
            activity_time,
            authority: Some(AuthorityPart {
                promote,
                table: Some(table.image(schema)?),
            }),
            snapshot: false,
            rows: Vec::new(),
        })
    }

    /// The body bytes (`ah_ref.Host.sensor_auth_update`).
    pub fn encode(&self, schema: &Schema) -> Result<Vec<u8>, AhError> {
        let mut w = BitWriter::with_capacity(
            16 + self
                .rows
                .iter()
                .map(|r| r.payload.bit_len() / 8 + 12)
                .sum::<usize>(),
        );
        w.write(self.epoch as u64, 8)?;
        match &self.authority {
            None => w.write_bit(false),
            Some(a) => {
                w.write_bit(true);
                for i in 0..=BUBBLES {
                    w.write_bit(a.promote >> i & 1 != 0);
                }
                match &a.table {
                    Some(t) => {
                        w.write_bit(true);
                        schema.encode_image(def::AUTHORITY_TABLE.into(), t, &mut w)?;
                    }
                    None => w.write_bit(false),
                }
            }
        }
        w.write(self.activity_time as u64, 32)?;
        w.write_bit(self.snapshot);
        for row in &self.rows {
            w.write_bit(true);
            schema.encode_value(def::SLOT_REFERENCE.into(), &row.slot.value(), &mut w)?;
            w.write(row.payload.bit_len() as u64, 32)?;
            w.append(&row.payload);
        }
        w.write_bit(false);
        Ok(w.finish())
    }
}

/// Parse a sensor_auth_update body (the reverse of [`SensorAuthUpdate::encode`]; rows keep their payload bits, decoded
/// separately with [`decode_row_payload`] when the slot's definitions are known). The trailing bits after the end bit must be
/// the zero padding.
pub fn parse_sensor_auth_update(schema: &Schema, body: &[u8]) -> Result<SensorAuthUpdate, AhError> {
    let mut r = BitReader::new(body);
    let epoch = r.read(8)? as u8;
    let authority = if r.read_bit()? {
        let mut promote = 0u128;
        for i in 0..=BUBBLES {
            if r.read_bit()? {
                promote |= 1u128 << i;
            }
        }
        let table = if r.read_bit()? {
            Some(schema.decode_image(def::AUTHORITY_TABLE.into(), &mut r)?)
        } else {
            None
        };
        Some(AuthorityPart { promote, table })
    } else {
        None
    };
    let activity_time = r.read(32)? as u32;
    let snapshot = r.read_bit()?;
    let mut rows = Vec::new();
    while r.read_bit()? {
        let img = schema.decode_image(def::SLOT_REFERENCE.into(), &mut r)?;
        let slot = crate::client::slot_ref_at(&img.bytes, 0)
            .ok_or(AhError::Invalid("slot reference image"))?;
        let n = r.read(32)? as usize;
        if n > r.remaining() {
            return Err(AhError::Truncated {
                what: "sensor row payload (bits)",
                need: n,
                have: r.remaining(),
            });
        }
        rows.push(SensorRow {
            slot,
            payload: read_bits(&mut r, n)?,
        });
    }
    if r.remaining() >= 8 || (r.remaining() > 0 && r.read(r.remaining() as u32)? != 0) {
        return Err(AhError::Invalid("bits after the end of the rows"));
    }
    Ok(SensorAuthUpdate {
        epoch,
        activity_time,
        authority,
        snapshot,
        rows,
    })
}

fn read_bits(r: &mut BitReader<'_>, mut n: usize) -> Result<BitWriter, AhError> {
    let mut w = BitWriter::with_capacity(n / 8 + 1);
    while n > 0 {
        let k = n.min(64) as u32;
        w.write(r.read(k)?, k)?;
        n -= k as usize;
    }
    Ok(w)
}

/// The Sense part of a row payload.
#[derive(Debug, Clone, PartialEq)]
pub enum SensePart {
    /// the slot type has no Sense state: nothing on the wire (`sense=None`)
    NoSense,
    /// it has one, not sent: one bit 0 (`sense=False`)
    Absent,
    /// it has one, sent: `(handle, value, flag, reset, sequence)` of `ah_ref`
    Present {
        handle: Handle,
        value: Value,
        flag: bool,
        reset: bool,
        sequence: u32,
    },
}

/// One row payload (`ah_ref.Host.auth_payload`). `auth` = the slot type's Auth definition (None = no Auth state, nothing
/// written for it); `value` = its body (None = 'no body': the definition's defaults after a reset).
pub fn auth_payload(
    schema: &Schema,
    auth: Option<Handle>,
    value: Option<&Value>,
    reset: bool,
    sense: &SensePart,
) -> Result<BitWriter, AhError> {
    let mut w = BitWriter::new();
    if let Some(h) = auth {
        w.write_bit(reset);
        match value {
            None => w.write_bit(false),
            Some(v) => {
                let img = schema.value_to_image(h, v)?;
                w.write_bit(true);
                schema.encode_image(h, &img, &mut w)?;
            }
        }
    }
    match sense {
        SensePart::NoSense => {}
        SensePart::Absent => w.write_bit(false),
        SensePart::Present {
            handle,
            value,
            flag,
            reset,
            sequence,
        } => {
            let img = schema.value_to_image(*handle, value)?;
            w.write_bit(true);
            w.write_bit(*flag);
            w.write_bit(*reset);
            w.write_bit(true);
            schema.encode_image(*handle, &img, &mut w)?;
            w.write(*sequence as u64, 32)?;
        }
    }
    Ok(w)
}

/// A row payload decoded with the slot's definitions.
#[derive(Debug, Clone, PartialEq)]
pub struct RowState {
    /// the Auth part (None when the slot type has no Auth state): (reset, body image when present)
    pub auth: Option<(bool, Option<Image>)>,
    /// the Sense part (None when it has no Sense state or it was not sent): (flag, reset, body image, sequence)
    pub sense: Option<(bool, bool, Option<Image>, u32)>,
    /// whether the slot type has a Sense state (so 'not sent' is a 0 bit)
    pub has_sense: bool,
}

/// Decode a row payload; the payload must be used exactly (a row has its length on the wire).
pub fn decode_row_payload(
    schema: &Schema,
    payload: &BitWriter,
    auth: Option<Handle>,
    sense: Option<Handle>,
) -> Result<RowState, AhError> {
    let bytes = payload.to_bytes();
    let mut r = BitReader::new(&bytes);
    let mut st = RowState {
        auth: None,
        sense: None,
        has_sense: sense.is_some(),
    };
    if let Some(h) = auth {
        let reset = r.read_bit()?;
        let body = if r.read_bit()? {
            Some(schema.decode_image(h, &mut r)?)
        } else {
            None
        };
        st.auth = Some((reset, body));
    }
    if let Some(h) = sense {
        if r.read_bit()? {
            let flag = r.read_bit()?;
            let reset = r.read_bit()?;
            let body = if r.read_bit()? {
                Some(schema.decode_image(h, &mut r)?)
            } else {
                None
            };
            let seq = r.read(32)? as u32;
            st.sense = Some((flag, reset, body, seq));
        }
    }
    if r.pos() != payload.bit_len() {
        return Err(AhError::Invalid(
            "row payload not used exactly by its definitions",
        ));
    }
    Ok(st)
}

/// Encode a decoded row payload again (round trip of [`decode_row_payload`]).
pub fn encode_row_state(
    schema: &Schema,
    st: &RowState,
    auth: Option<Handle>,
    sense: Option<Handle>,
) -> Result<BitWriter, AhError> {
    let mut w = BitWriter::new();
    if let (Some(h), Some((reset, body))) = (auth, &st.auth) {
        w.write_bit(*reset);
        w.write_bit(body.is_some());
        if let Some(b) = body {
            schema.encode_image(h, b, &mut w)?;
        }
    }
    if let Some(h) = sense {
        match &st.sense {
            None => w.write_bit(false),
            Some((flag, reset, body, seq)) => {
                w.write_bit(true);
                w.write_bit(*flag);
                w.write_bit(*reset);
                w.write_bit(body.is_some());
                if let Some(b) = body {
                    schema.encode_image(h, b, &mut w)?;
                }
                w.write(*seq as u64, 32)?;
            }
        }
    }
    Ok(w)
}

/// One slot of a scenario's sensor dump (tools/sensor_dump.py "slots"): what [`snapshot_rows`] needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotInfo {
    pub slot: SlotRef,
    /// the slot's bubble (-1 / > 127 = global); None = not known (no row)
    pub bubble: Option<i32>,
    /// false = no replication record (the dump's "record": false): local to the client, no row
    pub record: bool,
    pub auth: Option<Handle>,
    pub sense: Option<Handle>,
}

/// The rows of a snapshot (`ah_ref.Host.snapshot_rows`): every slot with a record that is global (bubble < 0 or > 127) or of
/// `bubble` gets a row, because the client applies a bubble's Auth state only when no such slot is still waiting for its first
/// one. A slot without a body in `bodies` gets 'reset, no body'; the Sense part of a slot with a Sense definition is 'absent'.
pub fn snapshot_rows(
    schema: &Schema,
    slots: &[SlotInfo],
    bubble: Option<i32>,
    bodies: &BTreeMap<SlotRef, Value>,
) -> Result<Vec<SensorRow>, AhError> {
    let mut rows = Vec::new();
    for s in slots {
        let Some(b) = s.bubble else { continue };
        if !s.record {
            continue;
        }
        let global = !(0..=0x7F).contains(&b);
        if !global && Some(b) != bubble {
            continue;
        }
        let sense = if s.sense.is_some() {
            SensePart::Absent
        } else {
            SensePart::NoSense
        };
        let payload = auth_payload(schema, s.auth, bodies.get(&s.slot), true, &sense)?;
        rows.push(SensorRow {
            slot: s.slot,
            payload,
        });
    }
    Ok(rows)
}
