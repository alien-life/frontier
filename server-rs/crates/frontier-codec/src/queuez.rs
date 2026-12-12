//! queuez updates: the body of a BAP 0x7B push, or the attachment of a 206 response (ws_codec.queuez_update; layout
//! read in sub_51C7EC / sub_51C6AC / sub_4198D8):
//!
//! ```text
//! u32 family count | per family: u32 family, u64 root, i32 version, u8 flags (bit 0 = full snapshot), u32 object count,
//!                    per object: u32 type id (the definition's name hash), u64 object id, u32 payload length, payload
//! ```
//! A payload is the object's image bit-packed by its definition; an empty payload removes the object.

use crate::error::CodecError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuezObject {
    /// The name hash of the object's definition ([`crate::Schema::by_name_hash`]).
    pub type_id: u32,
    pub object_id: u64,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuezFamily {
    pub family: u32,
    pub root: u64,
    /// Any for a snapshot, previous + 1 for a delta.
    pub version: i32,
    /// Bit 0 = full snapshot (required for the first update of a subscription).
    pub flags: u8,
    pub objects: Vec<QueuezObject>,
}

/// Bytes of a queuez update.
pub fn queuez_update(families: &[QueuezFamily]) -> Result<Vec<u8>, CodecError> {
    let too_many = |what: &str| CodecError::Queuez(format!("more than 2^32 {what}"));
    let mut out = Vec::new();
    out.extend_from_slice(
        &u32::try_from(families.len())
            .map_err(|_| too_many("families"))?
            .to_be_bytes(),
    );
    for f in families {
        out.extend_from_slice(&f.family.to_be_bytes());
        out.extend_from_slice(&f.root.to_be_bytes());
        out.extend_from_slice(&f.version.to_be_bytes());
        out.push(f.flags);
        out.extend_from_slice(
            &u32::try_from(f.objects.len())
                .map_err(|_| too_many("objects"))?
                .to_be_bytes(),
        );
        for o in &f.objects {
            out.extend_from_slice(&o.type_id.to_be_bytes());
            out.extend_from_slice(&o.object_id.to_be_bytes());
            out.extend_from_slice(
                &u32::try_from(o.payload.len())
                    .map_err(|_| too_many("payload bytes"))?
                    .to_be_bytes(),
            );
            out.extend_from_slice(&o.payload);
        }
    }
    Ok(out)
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], CodecError> {
        let s = self
            .data
            .get(self.pos..self.pos.saturating_add(n))
            .filter(|s| s.len() == n)
            .ok_or_else(|| {
                CodecError::Queuez(format!(
                    "truncated: {n} bytes wanted at {} of {}",
                    self.pos,
                    self.data.len()
                ))
            })?;
        self.pos += n;
        Ok(s)
    }

    fn u32(&mut self) -> Result<u32, CodecError> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, CodecError> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_be_bytes(a))
    }
}

/// Parse a queuez update. Trailing bytes are an error.
pub fn parse_queuez_update(data: &[u8]) -> Result<Vec<QueuezFamily>, CodecError> {
    let mut c = Cursor { data, pos: 0 };
    let n = c.u32()?;
    let mut families = Vec::new();
    for _ in 0..n {
        let family = c.u32()?;
        let root = c.u64()?;
        let version = c.u32()? as i32;
        let flags = c.take(1)?[0];
        let count = c.u32()?;
        let mut objects = Vec::new();
        for _ in 0..count {
            let type_id = c.u32()?;
            let object_id = c.u64()?;
            let len = c.u32()? as usize;
            let payload = c.take(len)?.to_vec();
            objects.push(QueuezObject {
                type_id,
                object_id,
                payload,
            });
        }
        families.push(QueuezFamily {
            family,
            root,
            version,
            flags,
            objects,
        });
    }
    if c.pos != data.len() {
        return Err(CodecError::Queuez(format!(
            "{} trailing bytes",
            data.len() - c.pos
        )));
    }
    Ok(families)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_selftest_vector() {
        // ws_codec._selftest: queuez_update([(4, 5, 1, 1, [(0x88190FE1, 5, b"\xAA\xBB")])])
        let f = [QueuezFamily {
            family: 4,
            root: 5,
            version: 1,
            flags: 1,
            objects: vec![QueuezObject {
                type_id: 0x88190FE1,
                object_id: 5,
                payload: vec![0xAA, 0xBB],
            }],
        }];
        let b = queuez_update(&f).unwrap();
        let want = "00000001000000040000000000000005000000010100000001\
                    88190fe1000000000000000500000002aabb";
        assert_eq!(
            b.iter().map(|x| format!("{x:02x}")).collect::<String>(),
            want
        );
        assert_eq!(parse_queuez_update(&b).unwrap(), f);
        for cut in 0..b.len() {
            assert!(parse_queuez_update(&b[..cut]).is_err());
        }
    }
}
