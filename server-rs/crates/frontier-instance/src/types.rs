//! Domain types shared by the instance, its messages and the Feature API.

use std::any::Any;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

/// Milliseconds on the server's monotonic clock. Always an INPUT: the instance never reads a clock.
pub type Millis = u64;

/// One host link (a console's activity-host connection), named by the actor runtime. Messages go to links; a member is the
/// link that joined (Python: one `Engine` per host link, `activityhost.py`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LinkId(pub u64);

/// The console's 8-byte machine id (join identity bytes 0..8). Authority rows name machines, not links: the same console
/// back on a new link has the same machine id (DC2-5, BUBBLE_PROTOCOL G4).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct MachineId(pub [u8; 8]);

impl fmt::Debug for MachineId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

/// The 0x28-byte identity image of a join_request (bytes 0x10..0x38 of its struct): machine id, 8 more bytes, account id,
/// character id, a u64. The membership lists it per member entry (`ah_ref.replicate_membership`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JoinIdentity {
    pub machine: MachineId,
    pub second: [u8; 8],
    pub account_id: i64,
    pub character_id: i64,
    pub tail: u64,
}

impl JoinIdentity {
    pub fn new(machine: [u8; 8], account_id: i64, character_id: i64) -> JoinIdentity {
        JoinIdentity {
            machine: MachineId(machine),
            second: [0; 8],
            account_id,
            character_id,
            tail: 0,
        }
    }

    /// From the 0x28-byte image (big-endian, as the client writes it).
    pub fn from_image(b: &[u8; 0x28]) -> JoinIdentity {
        let mut machine = [0u8; 8];
        machine.copy_from_slice(&b[0..8]);
        let mut second = [0u8; 8];
        second.copy_from_slice(&b[8..16]);
        let i64_at = |o: usize| {
            let mut x = [0u8; 8];
            x.copy_from_slice(&b[o..o + 8]);
            i64::from_be_bytes(x)
        };
        let mut t = [0u8; 8];
        t.copy_from_slice(&b[0x20..0x28]);
        JoinIdentity {
            machine: MachineId(machine),
            second,
            account_id: i64_at(0x10),
            character_id: i64_at(0x18),
            tail: u64::from_be_bytes(t),
        }
    }

    pub fn to_image(&self) -> [u8; 0x28] {
        let mut b = [0u8; 0x28];
        b[0..8].copy_from_slice(&self.machine.0);
        b[8..16].copy_from_slice(&self.second);
        b[0x10..0x18].copy_from_slice(&self.account_id.to_be_bytes());
        b[0x18..0x20].copy_from_slice(&self.character_id.to_be_bytes());
        b[0x20..0x28].copy_from_slice(&self.tail.to_be_bytes());
        b
    }
}

/// Row 64 of the authority table is the domain (`mod.BUBBLES` in ah_ref.py); bubbles are 0..63.
pub const DOMAIN: u8 = 64;
/// The client's membership scans stop before entry 19 (`Engine.MAX_ENTRIES`, sub_1C9AB8 / sub_1C9A34).
pub const MAX_ENTRIES: u8 = 19;
/// The membership carries at most forty bubble rows (`ah_ref.MEMBERSHIP_ROWS`).
pub const MEMBERSHIP_ROWS: usize = 40;

/// A bubble HANDLE as the client names it in transfers and orders: index << 3 | state index.
pub fn handle_index(handle: i32) -> Option<u8> {
    if handle < 0 {
        return None;
    }
    u8::try_from(handle >> 3).ok().filter(|b| *b < 64)
}

/// A decoded client record (kind 21's member record, struct 0x80800C56): nested data keyed by struct OFFSET, the shape of the
/// codec's value view (frontier-codec `Value`; Python `ws_codec` dicts). Deltas are merged into the member's record the way
/// `activityhost._merge` does (a struct member a delta carries replaces the old one; nested structs merge). The instance reads
/// a few members (the transfer block +0xB8) and relays the rest unchanged; `Other` carries any codec form it does not need to
/// see (the wave-2 adapter maps it back losslessly).
#[derive(Clone, Debug)]
pub enum Record {
    Int(i128),
    Real(f32),
    Struct(BTreeMap<u32, Record>),
    List(Vec<Option<Record>>),
    Other(OpaqueValue),
}

/// A polymorphic member's value as features build it (a world object's property record: definition 0x8080279A + body; the
/// codec's `Value::Poly`). Carried as `Record::Other(OpaqueValue(Arc<PolyRecord>))`; the adapter maps it to the codec form.
#[derive(Clone, Debug, PartialEq)]
pub struct PolyRecord {
    pub definition: u32,
    pub body: Record,
}

impl Record {
    /// A polymorphic member (see [`PolyRecord`]).
    pub fn poly(definition: u32, body: Record) -> Record {
        Record::Other(OpaqueValue(Arc::new(PolyRecord { definition, body })))
    }

    /// The [`PolyRecord`] of a polymorphic member built with [`Record::poly`].
    pub fn as_poly(&self) -> Option<&PolyRecord> {
        match self {
            Record::Other(v) => v.0.downcast_ref::<PolyRecord>(),
            _ => None,
        }
    }
}

/// A codec value the instance does not interpret (a polymorphic member, an actor command). Compared by identity.
#[derive(Clone)]
pub struct OpaqueValue(pub Arc<dyn Any + Send + Sync>);

impl fmt::Debug for OpaqueValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OpaqueValue(..)")
    }
}

impl PartialEq for OpaqueValue {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl PartialEq for Record {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Record::Int(a), Record::Int(b)) => a == b,
            (Record::Real(a), Record::Real(b)) => a.to_bits() == b.to_bits(),
            (Record::Struct(a), Record::Struct(b)) => a == b,
            (Record::List(a), Record::List(b)) => a == b,
            (Record::Other(a), Record::Other(b)) => a == b,
            _ => false,
        }
    }
}

impl Default for Record {
    fn default() -> Record {
        Record::Struct(BTreeMap::new())
    }
}

impl Record {
    pub fn st<I: IntoIterator<Item = (u32, Record)>>(members: I) -> Record {
        Record::Struct(members.into_iter().collect())
    }

    pub fn int(v: i64) -> Record {
        Record::Int(v as i128)
    }

    pub fn get(&self, offset: u32) -> Option<&Record> {
        match self {
            Record::Struct(m) => m.get(&offset),
            _ => None,
        }
    }

    /// The integer at a path of struct offsets, if every step is there.
    pub fn int_at(&self, path: &[u32]) -> Option<i64> {
        let mut cur = self;
        for o in path {
            cur = cur.get(*o)?;
        }
        match cur {
            Record::Int(v) => i64::try_from(*v).ok(),
            _ => None,
        }
    }

    /// Sets the integer at a path of struct offsets, making the structs on the way.
    pub fn set_int_at(&mut self, path: &[u32], v: i64) {
        let Some((last, head)) = path.split_last() else {
            return;
        };
        let mut cur = self;
        for o in head {
            if !matches!(cur, Record::Struct(_)) {
                *cur = Record::default();
            }
            let Record::Struct(m) = cur else { return };
            cur = m.entry(*o).or_default();
        }
        if !matches!(cur, Record::Struct(_)) {
            *cur = Record::default();
        }
        if let Record::Struct(m) = cur {
            m.insert(*last, Record::int(v));
        }
    }

    /// `activityhost._merge`: the members a delta carries replace the old ones; struct members merge recursively.
    pub fn merge(&mut self, delta: &Record) {
        match (self, delta) {
            (Record::Struct(into), Record::Struct(d)) => {
                for (k, v) in d {
                    match (into.get_mut(k), v) {
                        (Some(old @ Record::Struct(_)), Record::Struct(_)) => old.merge(v),
                        _ => {
                            into.insert(*k, v.clone());
                        }
                    }
                }
            }
            (me, d) => *me = d.clone(),
        }
    }

    pub fn is_empty_struct(&self) -> bool {
        matches!(self, Record::Struct(m) if m.is_empty())
    }
}

/// The transfer block of a member record (kind 21, block +0xB8) as the Python reads it (`on_notification`): destination
/// handle +0xA0.+0, source handle +0.+0, transfer sequence +0x140, sub-stage +0x142, order sync +0x141.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct TransferBlock {
    pub destination: Option<i32>,
    pub source: Option<i32>,
    pub sequence: Option<u8>,
    pub sub_stage: Option<i32>,
    pub sync: Option<u8>,
}

pub const REC_TRANSFER: u32 = 0xB8;
pub const REC_DESTINATION: u32 = 0xA0;
pub const REC_SEQUENCE: u32 = 0x140;
pub const REC_SYNC: u32 = 0x141;
pub const REC_SUB_STAGE: u32 = 0x142;

impl TransferBlock {
    /// The block of a (merged) record, or None when it has no +0xB8 struct.
    pub fn of(record: &Record) -> Option<TransferBlock> {
        let b = record.get(REC_TRANSFER)?;
        if !matches!(b, Record::Struct(_)) {
            return None;
        }
        let small = |v: Option<i64>| v.and_then(|x| i32::try_from(x).ok());
        Some(TransferBlock {
            destination: small(b.int_at(&[REC_DESTINATION, 0])),
            source: small(b.int_at(&[0, 0])),
            sequence: b.int_at(&[REC_SEQUENCE]).map(|x| x as u8),
            sub_stage: small(b.int_at(&[REC_SUB_STAGE])),
            sync: b.int_at(&[REC_SYNC]).map(|x| x as u8),
        })
    }

    /// A kind-21 record naming a transfer (tests and features): destination / source handles, sequence, sub-stage.
    pub fn record(destination: i32, source: Option<i32>, sequence: u8, sub_stage: i32) -> Record {
        let mut b = Record::st([
            (
                REC_DESTINATION,
                Record::st([(0, Record::int(destination as i64))]),
            ),
            (REC_SEQUENCE, Record::int(sequence as i64)),
            (REC_SUB_STAGE, Record::int(sub_stage as i64)),
        ]);
        if let (Some(src), Record::Struct(m)) = (source, &mut b) {
            m.insert(0, Record::st([(0, Record::int(src as i64))]));
        }
        Record::st([(REC_TRANSFER, b)])
    }

    /// The destination bubble index when the destination is a real handle (>= 0).
    pub fn destination_index(&self) -> Option<u8> {
        self.destination.and_then(handle_index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_replaces_members_and_merges_structs() {
        let mut r = TransferBlock::record(56, Some(48), 2, 3);
        r.merge(&Record::st([(
            REC_TRANSFER,
            Record::st([(REC_SUB_STAGE, Record::int(4))]),
        )]));
        let b = TransferBlock::of(&r).unwrap();
        assert_eq!(b.destination, Some(56));
        assert_eq!(b.source, Some(48));
        assert_eq!(b.sub_stage, Some(4));
        assert_eq!(b.sequence, Some(2));
    }

    #[test]
    fn identity_image_round_trip() {
        let id = JoinIdentity {
            machine: MachineId([0x5c, 0, 0, 0, 0, 0, 0, 0xa1]),
            second: [1; 8],
            account_id: -5,
            character_id: 77,
            tail: 3,
        };
        assert_eq!(JoinIdentity::from_image(&id.to_image()), id);
    }

    #[test]
    fn set_int_at_makes_the_path() {
        let mut r = Record::default();
        r.set_int_at(&[REC_TRANSFER, REC_SYNC], 9);
        assert_eq!(TransferBlock::of(&r).unwrap().sync, Some(9));
    }
}
