//! Who killed whom: the parties of a kill / death incident's payload (kind 18 data, definition 0x80803021;
//! activityhost.kill_parties, H87 / F780). +0x58 the attacker, +0x80 the victim (0x80803020 each): +0 {bool AI, .., +4 u32 type
//! name hash (0x811C9DC5 = none: a player), +0xA faction}, +0x14 the player's CHARACTER id (0 for an AI unit), +0x20 the session.
//! None for another payload or one that does not decode to its length (as the Python).

use frontier_codec::{BitReader, FieldKind, Handle, IntType, Schema, Value};
use frontier_instance::Party;

pub const KILL_PAYLOAD: u32 = 0x8080_3021;

#[derive(Debug, Clone, PartialEq)]
pub struct Parties {
    pub killer: Party,
    pub victim: Party,
    pub position: Option<[f32; 3]>,
}

fn party(v: Option<&Value>) -> Party {
    let head = v.and_then(|p| p.get(0));
    let character = v
        .and_then(|p| p.get(0x14))
        .and_then(Value::as_i64)
        .filter(|c| *c != 0);
    let ai = head
        .and_then(|h| h.get(0))
        .and_then(Value::as_int)
        .unwrap_or(0)
        != 0;
    Party {
        player: if ai { None } else { character },
        // the FNV basis = no type name: a player (frontier-features' Party convention: None)
        type_hash: head
            .and_then(|h| h.get(4))
            .and_then(Value::as_int)
            .map(|x| x as u32)
            .filter(|h| *h != 0x811C_9DC5),
    }
}

/// activityhost._walk_payload: the client's mode-1 walk of a kind-18 payload, with member type 13 as three raw IEEE floats (the
/// walker sub_273D2C reads them raw while the quantisation flag is clear; frontier-codec leaves type 13 unimplemented outside
/// the patched marker). -> the value keyed by offset (reals as Value::Real, type 13 as a struct {0, 4, 8}).
fn walk(
    schema: &Schema,
    h: Handle,
    r: &mut BitReader<'_>,
    count: Option<usize>,
    depth: u32,
) -> Option<Value> {
    if depth > 16 {
        return None;
    }
    let d = schema.get(h).ok()?;
    let mut out = std::collections::BTreeMap::new();
    let n = count.unwrap_or(d.fields.len()).min(d.fields.len());
    for f in &d.fields[..n] {
        if f.optional && !r.read_bit().ok()? {
            continue;
        }
        let v = match f.kind {
            FieldKind::Struct { def, counted_by } => {
                let c = counted_by
                    .and_then(|o| out.get(&o))
                    .and_then(Value::as_int)
                    .map(|x: i128| x.max(0) as usize);
                walk(schema, def, r, c, depth + 1)?
            }
            FieldKind::Bool => Value::Int(r.read_bit().ok()? as i128),
            FieldKind::Int { ty, bits, bias } => {
                let raw = r.read(bits).ok()? as u128;
                let (size, signed) = match ty {
                    IntType::S8 => (8, true),
                    IntType::S16 => (16, true),
                    IntType::S32 => (32, true),
                    IntType::S64 => (64, true),
                    IntType::U8 => (8, false),
                    IntType::U16 => (16, false),
                    IntType::U32 => (32, false),
                    IntType::U64 => (64, false),
                };
                let v: u128 = if size == 64 {
                    // the 8-byte types' bias is sign-extended
                    let b = bias as i32 as i64 as u64 as u128;
                    raw.wrapping_sub(b) & u64::MAX as u128
                } else {
                    (raw.wrapping_sub(bias as u128) & 0xFFFF_FFFF) & ((1u128 << size) - 1)
                };
                let v = v as i128;
                Value::Int(if signed && v >= 1i128 << (size - 1) {
                    v - (1i128 << size)
                } else {
                    v
                })
            }
            FieldKind::Real32 => Value::Real(f32::from_bits(r.read(32).ok()? as u32)),
            FieldKind::QuantisedReal { bits, .. } => Value::Int(r.read(bits).ok()? as i128),
            FieldKind::Handle32 { .. } => {
                if r.read_bit().ok()? {
                    Value::Int(r.read(32).ok()? as i128)
                } else {
                    continue;
                }
            }
            FieldKind::Id64 => Value::Int(r.read(64).ok()? as i128),
            FieldKind::Unsupported { ty: 13 } => {
                let mut v = std::collections::BTreeMap::new();
                for o in [0u32, 4, 8] {
                    v.insert(o, Value::Real(f32::from_bits(r.read(32).ok()? as u32)));
                }
                Value::Struct(v)
            }
            _ => return None,
        };
        out.insert(f.offset, v);
    }
    Some(Value::Struct(out))
}

pub fn kill_parties(schema: &Schema, data: &[u8]) -> Option<Parties> {
    if data.is_empty() {
        return None;
    }
    let mut r = BitReader::new(data);
    let v = walk(schema, Handle(KILL_PAYLOAD), &mut r, None, 0)?;
    if data.len() * 8 - r.pos() >= 8 {
        return None;
    }
    let head = v.get(0).and_then(|x| x.get(0));
    let position = head.and_then(|h| h.get(0x20)).and_then(|p| {
        Some([
            p.get(0)?.as_real()?,
            p.get(4)?.as_real()?,
            p.get(8)?.as_real()?,
        ])
    });
    Some(Parties {
        killer: party(v.get(0x58)),
        victim: party(v.get(0x80)),
        position,
    })
}
