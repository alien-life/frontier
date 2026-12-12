//! MSB-first bit I/O (ws_codec.BitWriter / BitReader; the client's 64-bit accumulator flushed big-endian, sub_B4E208).

use crate::error::CodecError;

#[inline]
fn mask(bits: u32) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

/// Writes bits most significant first; [`BitWriter::finish`] zero-pads to a whole byte.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BitWriter {
    bytes: Vec<u8>,
    acc: u64,
    acc_bits: u32,
}

impl BitWriter {
    pub fn new() -> BitWriter {
        BitWriter::default()
    }

    pub fn with_capacity(bytes: usize) -> BitWriter {
        BitWriter {
            bytes: Vec::with_capacity(bytes),
            acc: 0,
            acc_bits: 0,
        }
    }

    /// Number of bits written so far.
    pub fn bit_len(&self) -> usize {
        self.bytes.len() * 8 + self.acc_bits as usize
    }

    /// Write the low `bits` bits of `v` (0..=64). A value wider than `bits` is an error, as in the Python (the client's
    /// encoder would corrupt the neighbouring members).
    pub fn write(&mut self, v: u64, bits: u32) -> Result<(), CodecError> {
        if bits > 64 || (bits < 64 && v >> bits != 0) {
            return Err(CodecError::ValueTooWide { value: v, bits });
        }
        self.put(v, bits);
        Ok(())
    }

    /// A single bit.
    pub fn write_bit(&mut self, on: bool) {
        self.put(on as u64, 1);
    }

    /// Bytes at the current bit position (no alignment), as the attachment of a message.
    pub fn write_bytes(&mut self, data: &[u8]) {
        if self.acc_bits == 0 {
            self.bytes.extend_from_slice(data);
            return;
        }
        for &b in data {
            self.put(b as u64, 8);
        }
    }

    /// Append everything another writer holds, bit-exact (ah_ref._append: a sensor row payload after its length).
    pub fn append(&mut self, other: &BitWriter) {
        self.write_bytes(&other.bytes);
        if other.acc_bits > 0 {
            self.put(other.acc & mask(other.acc_bits), other.acc_bits);
        }
    }

    #[inline]
    fn put(&mut self, v: u64, bits: u32) {
        if bits == 0 {
            return;
        }
        let free = 64 - self.acc_bits;
        if bits < free {
            self.acc = (self.acc << bits) | v;
            self.acc_bits += bits;
        } else {
            let rest = bits - free;
            let top = if rest == 0 { v } else { v >> rest };
            let acc = if free == 64 {
                top
            } else {
                (self.acc << free) | top
            };
            self.bytes.extend_from_slice(&acc.to_be_bytes());
            self.acc = v & mask(rest);
            self.acc_bits = rest;
        }
    }

    /// The bytes written so far, zero-padded to a whole byte (ws_codec.BitWriter.getvalue).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.bytes.len() + 8);
        out.extend_from_slice(&self.bytes);
        self.tail_into(&mut out);
        out
    }

    /// Consume the writer: the padded bytes.
    pub fn finish(mut self) -> Vec<u8> {
        let mut tail = Vec::with_capacity(8);
        self.tail_into(&mut tail);
        self.bytes.extend_from_slice(&tail);
        self.bytes
    }

    fn tail_into(&self, out: &mut Vec<u8>) {
        if self.acc_bits == 0 {
            return;
        }
        let n = self.acc_bits.div_ceil(8);
        let aligned = self.acc << (64 - self.acc_bits);
        out.extend_from_slice(&aligned.to_be_bytes()[..n as usize]);
    }
}

/// Reads bits most significant first from a byte slice.
#[derive(Clone, Debug)]
pub struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> BitReader<'a> {
        BitReader { data, pos: 0 }
    }

    /// Bit position (bits consumed).
    pub fn pos(&self) -> usize {
        self.pos
    }

    /// Total number of bits.
    pub fn total(&self) -> usize {
        self.data.len() * 8
    }

    pub fn remaining(&self) -> usize {
        self.total() - self.pos
    }

    /// Read `bits` (0..=64) bits.
    pub fn read(&mut self, bits: u32) -> Result<u64, CodecError> {
        let total = self.total();
        if bits > 64 || self.pos + bits as usize > total {
            return Err(CodecError::ReadPastEnd {
                wanted: bits,
                pos: self.pos,
                total,
            });
        }
        if bits == 0 {
            return Ok(0);
        }
        let start = self.pos / 8;
        let off = (self.pos % 8) as u32;
        let nbytes = (off + bits).div_ceil(8) as usize;
        let mut acc: u128 = 0;
        for &b in &self.data[start..start + nbytes] {
            acc = (acc << 8) | b as u128;
        }
        let shift = nbytes as u32 * 8 - off - bits;
        self.pos += bits as usize;
        Ok(((acc >> shift) as u64) & mask(bits))
    }

    pub fn read_bit(&mut self) -> Result<bool, CodecError> {
        Ok(self.read(1)? != 0)
    }

    /// `n` bytes at the current bit position (no alignment).
    pub fn read_bytes(&mut self, n: usize) -> Result<Vec<u8>, CodecError> {
        if self.pos + n * 8 > self.total() {
            return Err(CodecError::ReadPastEnd {
                wanted: (n * 8).min(u32::MAX as usize) as u32,
                pos: self.pos,
                total: self.total(),
            });
        }
        if self.pos % 8 == 0 {
            let s = self.pos / 8;
            self.pos += n * 8;
            return Ok(self.data[s..s + n].to_vec());
        }
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.read(8)? as u8);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_reader_round_trip_all_widths() {
        let mut w = BitWriter::new();
        let mut expect = Vec::new();
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for bits in (0..=64).chain((0..=64).rev()) {
            x = x.rotate_left(7) ^ 0x1234_5678_9ABC_DEF1;
            let v = x & mask(bits);
            w.write(v, bits).unwrap();
            expect.push((v, bits));
        }
        let n = w.bit_len();
        let bytes = w.finish();
        assert_eq!(bytes.len(), n.div_ceil(8));
        let mut r = BitReader::new(&bytes);
        for (v, bits) in expect {
            assert_eq!(r.read(bits).unwrap(), v);
        }
        assert!(r.read(9).is_err());
    }

    #[test]
    fn msb_first_and_padding() {
        let mut w = BitWriter::new();
        w.write(503, 16).unwrap();
        w.write(1, 1).unwrap();
        w.write(3, 3).unwrap();
        assert_eq!(w.to_bytes(), vec![0x01, 0xF7, 0xB0]);
        assert!(w.write(4, 2).is_err());
        assert!(w.write(0, 65).is_err());
    }

    #[test]
    fn append_and_unaligned_bytes() {
        let mut a = BitWriter::new();
        a.write(1, 1).unwrap();
        a.write_bytes(&[0xAB, 0xCD]);
        let mut b = BitWriter::new();
        b.write(0b101, 3).unwrap();
        b.append(&a);
        assert_eq!(b.bit_len(), 20);
        let bytes = b.finish();
        let mut r = BitReader::new(&bytes);
        assert_eq!(r.read(3).unwrap(), 0b101);
        assert_eq!(r.read(1).unwrap(), 1);
        assert_eq!(r.read_bytes(2).unwrap(), vec![0xAB, 0xCD]);
        assert!(r.read_bytes(1).is_err());
    }
}
