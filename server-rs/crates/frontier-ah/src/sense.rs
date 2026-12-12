//! sensor_sense_update (client -> host kind 6): the client's Sense rows of the slots it simulates.
//!
//! Layout (writer sub_1CDB10; `ah_ref.Host.decode_sense_update`): `bit first | u8 replication epoch | bit 0 | rows { bit 1 |
//! slot reference | Sense state as a DELTA (bit "changed", then the struct with a presence bit per optional member) | u32 sense
//! sequence } | bit 0`. A row has no length, so the Sense definition of every slot must be known (`sense_of`; from the
//! scenario's sensor dump). An unknown slot stops the walk, as in the Python (`stopped`).

use frontier_codec::{BitReader, BitWriter, Handle, Image, Schema, Value};

use crate::bodies::SlotRef;
use crate::client::slot_ref_at;
use crate::error::AhError;
use crate::kinds::def;

#[derive(Debug, Clone, PartialEq)]
pub struct SenseRow {
    pub slot: SlotRef,
    /// None when the walk stopped at this row (its Sense definition is not known)
    pub changed: Option<bool>,
    /// the changed members (image + value of the Sense definition) when `changed`
    pub image: Option<Image>,
    pub value: Option<Value>,
    pub sequence: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SenseUpdate {
    pub first: bool,
    pub epoch: u8,
    pub flag: bool,
    pub rows: Vec<SenseRow>,
    /// why the walk stopped early (an unknown slot, a codec error); None = it reached the end bit
    pub stopped: Option<String>,
}

/// Decode a kind 6 body. Never fails after the 10-bit header: a problem in the rows ends the walk with `stopped` set
/// (the Python's behaviour; the rows before it are kept).
pub fn decode_sense_update<F>(
    schema: &Schema,
    body: &[u8],
    sense_of: F,
) -> Result<SenseUpdate, AhError>
where
    F: Fn(SlotRef) -> Option<Handle>,
{
    let mut r = BitReader::new(body);
    let first = r.read_bit()?;
    let epoch = r.read(8)? as u8;
    let flag = r.read_bit()?;
    let mut out = SenseUpdate {
        first,
        epoch,
        flag,
        rows: Vec::new(),
        stopped: None,
    };
    loop {
        match next_row(schema, &mut r, &sense_of, &mut out.rows) {
            Ok(true) => continue,
            Ok(false) => break,
            Err(e) => {
                out.stopped = Some(e);
                break;
            }
        }
    }
    Ok(out)
}

fn next_row<F>(
    schema: &Schema,
    r: &mut BitReader<'_>,
    sense_of: &F,
    rows: &mut Vec<SenseRow>,
) -> Result<bool, String>
where
    F: Fn(SlotRef) -> Option<Handle>,
{
    let more = r.read_bit().map_err(|e| e.to_string())?;
    if !more {
        return Ok(false);
    }
    let img = schema
        .decode_image(def::SLOT_REFERENCE.into(), r)
        .map_err(|e| e.to_string())?;
    let slot = slot_ref_at(&img.bytes, 0).ok_or("slot reference image")?;
    let Some(h) = sense_of(slot) else {
        rows.push(SenseRow {
            slot,
            changed: None,
            image: None,
            value: None,
            sequence: None,
        });
        return Err(format!(
            "no Sense definition known for slot {:08X} / {} / {} (bit {})",
            slot.bundle,
            slot.slot_type,
            slot.index,
            r.pos()
        ));
    };
    let changed = r.read_bit().map_err(|e| e.to_string())?;
    let (image, value) = if changed {
        let i = schema.decode_image(h, r).map_err(|e| e.to_string())?;
        let v = schema.image_to_value(h, &i).map_err(|e| e.to_string())?;
        (Some(i), Some(v))
    } else {
        (None, None)
    };
    let sequence = r.read(32).map_err(|e| e.to_string())? as u32;
    rows.push(SenseRow {
        slot,
        changed: Some(changed),
        image,
        value,
        sequence: Some(sequence),
    });
    Ok(true)
}

/// Encode a sense update (the client's writer; for replay / load tests and round trips). Rows must all be complete.
pub fn encode_sense_update<F>(
    schema: &Schema,
    u: &SenseUpdate,
    sense_of: F,
) -> Result<Vec<u8>, AhError>
where
    F: Fn(SlotRef) -> Option<Handle>,
{
    let mut w = BitWriter::new();
    w.write_bit(u.first);
    w.write(u.epoch as u64, 8)?;
    w.write_bit(u.flag);
    for row in &u.rows {
        let (Some(changed), Some(seq)) = (row.changed, row.sequence) else {
            return Err(AhError::Invalid("incomplete sense row"));
        };
        w.write_bit(true);
        schema.encode_value(def::SLOT_REFERENCE.into(), &row.slot.value(), &mut w)?;
        w.write_bit(changed);
        if changed {
            let h = sense_of(row.slot).ok_or(AhError::Invalid("no Sense definition for a row"))?;
            let img = row
                .image
                .as_ref()
                .ok_or(AhError::Invalid("changed row without image"))?;
            schema.encode_image(h, img, &mut w)?;
        }
        w.write(seq as u64, 32)?;
    }
    w.write_bit(false);
    Ok(w.finish())
}
