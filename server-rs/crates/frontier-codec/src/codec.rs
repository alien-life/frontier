//! The bit codec on images and values: a port of ws_codec.Codec (_enc / _dec / to_value / _from) with
//! tools/actor_commands.Codec's member type 38. Every function cites the Python it mirrors; deviations are listed in
//! notes/NOTES_W2.md.

use std::collections::BTreeMap;

use crate::bits::{BitReader, BitWriter};
use crate::error::CodecError;
use crate::presence::Presence;
use crate::schema::{Definition, FieldKind, Handle, IntType, Schema, NO_HANDLE, POLY_BODY};
use crate::value::Value;
use crate::Image;

/// Struct nesting deeper than this is refused (a guard against stack exhaustion; the client's definitions nest far less).
const MAX_DEPTH: u32 = 64;
/// Offsets of the two parts of a type-38 entry (tools/actor_commands.py COMMAND_OFF / CONDITION_OFF).
const COMMAND_OFF: usize = 0x10;
const CONDITION_OFF: usize = 0x8;

// ---- quantised reals (ws_codec.quantize_real / dequantize_real) ------------------------------------------------------

/// Round a double to single precision the way Python's struct.pack(">f") does, refusing a finite value that overflows
/// (the Python raises OverflowError there).
fn f32_of(x: f64) -> Result<f32, CodecError> {
    let y = x as f32;
    if y.is_infinite() && x.is_finite() {
        return Err(CodecError::Quantise(format!(
            "{x} does not fit a single-precision float"
        )));
    }
    Ok(y)
}

/// real32 -> wire integer of a quantised member (sub_B11DA0 with "exact end points": 0 = lo, 2^bits - 1 = hi, the
/// values between in 2^bits - 2 equal steps, truncated). Mirrors ws_codec.quantize_real, including where it computes in
/// double precision.
pub fn quantize_real(value: f32, lo: f32, hi: f32, bits: u32) -> Result<u64, CodecError> {
    if bits == 0 || bits > 31 {
        return Err(CodecError::Quantise(format!(
            "{bits} bits is not a quantised width"
        )));
    }
    let count: u64 = 1 << bits;
    if value == lo {
        return Ok(0);
    }
    if value == hi {
        return Ok(count - 1);
    }
    let n = count - 2;
    if n == 0 {
        return Err(CodecError::Quantise(
            "a 1-bit member carries only its end points".into(),
        ));
    }
    let step = f32_of(f32_of(hi as f64 - lo as f64)? as f64 / n as f64)?;
    if step == 0.0 {
        return Err(CodecError::Quantise(format!("empty range {lo}..{hi}")));
    }
    let x = f32_of(f32_of(value as f64 - lo as f64)? as f64 / step as f64)? as f64;
    if !x.is_finite() {
        return Err(CodecError::Quantise(format!(
            "{value} cannot be quantised over {lo}..{hi}"
        )));
    }
    let q = x.trunc() + 1.0;
    Ok(q.clamp(1.0, n as f64) as u64)
}

/// wire integer -> real32 (sub_B11EC0): 0 -> lo, 2^bits - 1 -> hi, else the middle of step q - 1. Mirrors
/// ws_codec.dequantize_real (the product and the sum are taken in double precision, rounded once).
pub fn dequantize_real(q: u64, lo: f32, hi: f32, bits: u32) -> Result<f32, CodecError> {
    if bits == 0 || bits > 31 {
        return Err(CodecError::Quantise(format!(
            "{bits} bits is not a quantised width"
        )));
    }
    let count: u64 = 1 << bits;
    if q == 0 {
        return Ok(lo);
    }
    if q == count - 1 {
        return Ok(hi);
    }
    let step = f32_of(f32_of(hi as f64 - lo as f64)? as f64 / (count - 2) as f64)?;
    let half_lo = f32_of(step as f64 * 0.5 + lo as f64)?;
    f32_of(step as f64 * (q as f64 - 1.0) + half_lo as f64)
}

// ---- image access ------------------------------------------------------------------------------------------------

fn span(img: &[u8], off: usize, n: usize, h: Handle) -> Result<&[u8], CodecError> {
    img.get(off..off.saturating_add(n))
        .filter(|s| s.len() == n)
        .ok_or(CodecError::OutOfImage {
            handle: h,
            offset: off,
            size: n,
            image: img.len(),
        })
}

fn span_mut(img: &mut [u8], off: usize, n: usize, h: Handle) -> Result<&mut [u8], CodecError> {
    let len = img.len();
    match img.get_mut(off..off.saturating_add(n)) {
        Some(s) if s.len() == n => Ok(s),
        _ => Err(CodecError::OutOfImage {
            handle: h,
            offset: off,
            size: n,
            image: len,
        }),
    }
}

fn be(img: &[u8], off: usize, n: usize, h: Handle) -> Result<u64, CodecError> {
    Ok(span(img, off, n, h)?
        .iter()
        .fold(0u64, |a, &b| (a << 8) | b as u64))
}

fn u32_at(img: &[u8], off: usize, h: Handle) -> Result<u32, CodecError> {
    Ok(be(img, off, 4, h)? as u32)
}

fn put_be(img: &mut [u8], off: usize, n: usize, v: u64, h: Handle) -> Result<(), CodecError> {
    let s = span_mut(img, off, n, h)?;
    for (i, b) in s.iter_mut().enumerate() {
        *b = (v >> (8 * (n - 1 - i))) as u8;
    }
    Ok(())
}

/// An integer member's value as the Python reads it (int.from_bytes, signed for types 3-6).
fn int_value(img: &[u8], off: usize, ty: IntType, h: Handle) -> Result<i128, CodecError> {
    let n = ty.size();
    let raw = be(img, off, n, h)?;
    Ok(if ty.signed() {
        let shift = 64 - 8 * n as u32;
        (((raw << shift) as i64) >> shift) as i128
    } else {
        raw as i128
    })
}

fn size_mask(n: usize) -> u128 {
    (1u128 << (8 * n)) - 1
}

/// The bias as the client applies it: sign-extended for the 8-byte types (ws_codec._enc / _dec).
fn effective_bias(ty: IntType, bias: u32) -> i128 {
    if ty.size() == 8 && bias & 0x8000_0000 != 0 {
        bias as i128 - (1i128 << 32)
    } else {
        bias as i128
    }
}

fn write_wide(w: &mut BitWriter, v: u64, bits: u32) -> Result<(), CodecError> {
    if bits > 64 {
        let mut zeros = bits - 64;
        while zeros > 0 {
            let n = zeros.min(64);
            w.write(0, n)?;
            zeros -= n;
        }
        w.write(v, 64)
    } else {
        w.write(v, bits)
    }
}

fn read_wide(r: &mut BitReader<'_>, bits: u32) -> Result<u64, CodecError> {
    if bits > 64 {
        let mut high = bits - 64;
        while high > 0 {
            let n = high.min(64);
            r.read(n)?;
            high -= n;
        }
        r.read(64)
    } else {
        r.read(bits)
    }
}

/// Result of [`Schema::decode_partial`] (ws_codec.Codec.decode_partial).
#[derive(Clone, Debug)]
pub struct PartialDecode {
    /// What was decoded before the error; the rest is zero.
    pub image: Image,
    /// The value of that image, if it converts.
    pub value: Option<Value>,
    pub error: Option<CodecError>,
    pub bits_used: usize,
}

impl Schema {
    // ---- image -> bits (ws_codec.Codec.encode_image / _enc) ----------------------------------------------------

    /// Encode an image by its definition. `image.presence.all` = every optional member present (the client's send).
    pub fn encode_image(
        &self,
        handle: Handle,
        image: &Image,
        w: &mut BitWriter,
    ) -> Result<(), CodecError> {
        self.encode_raw(handle, &image.bytes, &image.presence, w)
    }

    /// [`Schema::encode_image`] over borrowed bytes and presence.
    pub fn encode_raw(
        &self,
        handle: Handle,
        bytes: &[u8],
        presence: &Presence,
        w: &mut BitWriter,
    ) -> Result<(), CodecError> {
        let d = self.get(handle)?;
        self.enc(d, bytes, 0, 0, None, presence, w, 0)
    }

    /// Encode an image into a fresh byte vector (padded to a byte).
    pub fn encode_image_bytes(&self, handle: Handle, image: &Image) -> Result<Vec<u8>, CodecError> {
        let mut w = BitWriter::new();
        self.encode_image(handle, image, &mut w)?;
        Ok(w.finish())
    }

    #[allow(clippy::too_many_arguments)]
    fn enc(
        &self,
        d: &Definition,
        img: &[u8],
        base: usize,
        flag_base: u32,
        count: Option<u64>,
        pres: &Presence,
        w: &mut BitWriter,
        depth: u32,
    ) -> Result<(), CodecError> {
        if depth > MAX_DEPTH {
            return Err(CodecError::Value(format!(
                "definition {} nests deeper than {MAX_DEPTH}",
                d.handle
            )));
        }
        let fields = match count {
            None => &d.fields[..],
            Some(n) => {
                if n > d.fields.len() as u64 {
                    return Err(CodecError::CountTooLarge {
                        count: n,
                        fields: d.fields.len(),
                        handle: d.handle,
                    });
                }
                &d.fields[..n as usize]
            }
        };
        let h = d.handle;
        for f in fields {
            if f.optional {
                let on = pres.is_on(flag_base.wrapping_add(f.flag));
                w.write_bit(on);
                if !on {
                    continue;
                }
            }
            let off = base + f.offset as usize;
            match f.kind {
                FieldKind::Struct { def, counted_by } => {
                    let n = match counted_by {
                        Some(c) => Some(u32_at(img, base + c as usize, h)? as u64),
                        None => None,
                    };
                    let sub = self.get(def)?;
                    self.enc(
                        sub,
                        img,
                        off,
                        flag_base
                            .wrapping_add(f.flag)
                            .wrapping_add(f.optional as u32),
                        n,
                        pres,
                        w,
                        depth + 1,
                    )?;
                }
                FieldKind::Bool => w.write_bit(span(img, off, 1, h)?[0] & 1 != 0),
                FieldKind::QuantisedReal { min, max, bits } => {
                    let v = f32::from_bits(u32_at(img, off, h)?);
                    w.write(quantize_real(v, min, max, bits)?, bits)?;
                }
                FieldKind::Real32 => w.write(u32_at(img, off, h)? as u64, 32)?,
                FieldKind::Handle32 { .. } => {
                    let v = u32_at(img, off, h)?;
                    w.write_bit(v != NO_HANDLE);
                    if v != NO_HANDLE {
                        w.write(v as u64, 32)?;
                    }
                }
                FieldKind::Id64 => w.write(be(img, off, 8, h)?, 64)?,
                FieldKind::Polymorphic => {
                    let header = self.get(self.poly_header()?)?;
                    self.enc(header, img, off, 0, None, &Presence::all(), w, depth + 1)?;
                    let bh = u32_at(img, off, h)?;
                    if bh != NO_HANDLE {
                        let body = self.get(Handle(bh))?;
                        self.enc(
                            body,
                            img,
                            off + POLY_BODY as usize,
                            0,
                            None,
                            &pres.nested(off as u32),
                            w,
                            depth + 1,
                        )?;
                    }
                }
                FieldKind::ActorCommand => self.enc_command(img, off, w, depth)?,
                FieldKind::Int { ty, bits, bias } => {
                    let v = int_value(img, off, ty, h)?;
                    let wire = if ty.size() == 8 {
                        ((v + effective_bias(ty, bias)) & u64::MAX as i128) as u64
                    } else {
                        ((v + bias as i128) & 0xFFFF_FFFF) as u64
                    };
                    if bits < 64 && wire >> bits != 0 {
                        return Err(CodecError::FieldOverflow {
                            handle: h,
                            offset: f.offset,
                            value: v,
                            bias,
                            bits,
                        });
                    }
                    write_wide(w, wire, bits)?;
                }
                FieldKind::Unsupported { ty } => {
                    return Err(CodecError::Unsupported {
                        ty,
                        offset: f.offset,
                        handle: h,
                    })
                }
            }
        }
        Ok(())
    }

    /// One type-38 entry (actor_commands.Codec._enc): kind, condition kind, command payload, condition payload.
    fn enc_command(
        &self,
        img: &[u8],
        off: usize,
        w: &mut BitWriter,
        depth: u32,
    ) -> Result<(), CodecError> {
        let (k, c, defs) = self.command_kinds(img, off)?;
        let all = Presence::all();
        self.enc(
            self.get(defs.command_enum)?,
            &[k as u8],
            0,
            0,
            None,
            &all,
            w,
            depth + 1,
        )?;
        self.enc(
            self.get(defs.condition_enum)?,
            &[c as u8],
            0,
            0,
            None,
            &all,
            w,
            depth + 1,
        )?;
        self.enc(
            self.get(defs.command_kinds[k as usize])?,
            img,
            off + COMMAND_OFF,
            0,
            None,
            &all,
            w,
            depth + 1,
        )?;
        self.enc(
            self.get(defs.condition_kinds[c as usize])?,
            img,
            off + CONDITION_OFF,
            0,
            None,
            &all,
            w,
            depth + 1,
        )
    }

    fn command_kinds(
        &self,
        img: &[u8],
        off: usize,
    ) -> Result<(i8, i8, &crate::schema::ActorCommandDefs), CodecError> {
        let defs = self
            .actor_commands()
            .ok_or_else(|| CodecError::Value("the schema has no type-38 definitions".into()))?;
        let k = span(img, off, 1, defs.command_enum)?[0] as i8;
        let c = span(img, off + 4, 1, defs.command_enum)?[0] as i8;
        if k < 0
            || k as usize >= defs.command_kinds.len()
            || c < 0
            || c as usize >= defs.condition_kinds.len()
        {
            return Err(CodecError::CommandKind {
                offset: off,
                kind: k,
                condition: c,
            });
        }
        Ok((k, c, defs))
    }

    // ---- bits -> image (ws_codec.Codec.decode_image / _dec) ----------------------------------------------------

    /// Decode one definition into a fresh zeroed image (absent members stay zero).
    pub fn decode_image(&self, handle: Handle, r: &mut BitReader<'_>) -> Result<Image, CodecError> {
        let d = self.get(handle)?;
        let mut image = Image::zeroed(d.size as usize);
        self.dec(d, &mut image.bytes, 0, 0, None, &mut image.presence, r, 0)?;
        Ok(image)
    }

    /// Decode OVER an existing image: absent members keep what the image holds (what the client does with a server
    /// object or the membership struct, game/WORLDSERVER.md section 2). Presence flags that come on are added to
    /// `image.presence`. The image must be at least the definition's size.
    pub fn decode_into(
        &self,
        handle: Handle,
        r: &mut BitReader<'_>,
        image: &mut Image,
    ) -> Result<(), CodecError> {
        let d = self.get(handle)?;
        if image.bytes.len() < d.size as usize {
            return Err(CodecError::OutOfImage {
                handle,
                offset: 0,
                size: d.size as usize,
                image: image.bytes.len(),
            });
        }
        image.presence.all = false;
        self.dec(d, &mut image.bytes, 0, 0, None, &mut image.presence, r, 0)
    }

    /// Decode as far as it goes (ws_codec.Codec.decode_partial): never fails, says where it stopped.
    pub fn decode_partial(&self, handle: Handle, data: &[u8]) -> PartialDecode {
        let mut r = BitReader::new(data);
        let d = match self.get(handle) {
            Ok(d) => d,
            Err(e) => {
                return PartialDecode {
                    image: Image::zeroed(0),
                    value: None,
                    error: Some(e),
                    bits_used: 0,
                }
            }
        };
        let mut image = Image::zeroed(d.size as usize);
        let error = self
            .dec(
                d,
                &mut image.bytes,
                0,
                0,
                None,
                &mut image.presence,
                &mut r,
                0,
            )
            .err();
        let value = self.image_to_value(handle, &image).ok();
        PartialDecode {
            image,
            value,
            error,
            bits_used: r.pos(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dec(
        &self,
        d: &Definition,
        img: &mut [u8],
        base: usize,
        flag_base: u32,
        count: Option<u64>,
        pres: &mut Presence,
        r: &mut BitReader<'_>,
        depth: u32,
    ) -> Result<(), CodecError> {
        if depth > MAX_DEPTH {
            return Err(CodecError::Value(format!(
                "definition {} nests deeper than {MAX_DEPTH}",
                d.handle
            )));
        }
        let fields = match count {
            None => &d.fields[..],
            Some(n) => {
                if n > d.fields.len() as u64 {
                    return Err(CodecError::CountTooLarge {
                        count: n,
                        fields: d.fields.len(),
                        handle: d.handle,
                    });
                }
                &d.fields[..n as usize]
            }
        };
        let h = d.handle;
        for f in fields {
            if f.optional {
                if r.read(1)? == 0 {
                    continue;
                }
                pres.set(flag_base.wrapping_add(f.flag));
            }
            let off = base + f.offset as usize;
            match f.kind {
                FieldKind::Struct { def, counted_by } => {
                    let n = match counted_by {
                        Some(c) => Some(u32_at(img, base + c as usize, h)? as u64),
                        None => None,
                    };
                    let sub = self.get(def)?;
                    self.dec(
                        sub,
                        img,
                        off,
                        flag_base
                            .wrapping_add(f.flag)
                            .wrapping_add(f.optional as u32),
                        n,
                        pres,
                        r,
                        depth + 1,
                    )?;
                }
                FieldKind::Bool => {
                    let v = r.read(1)? as u8;
                    span_mut(img, off, 1, h)?[0] = v;
                }
                FieldKind::QuantisedReal { min, max, bits } => {
                    let v = dequantize_real(r.read(bits)?, min, max, bits)?;
                    put_be(img, off, 4, v.to_bits() as u64, h)?;
                }
                FieldKind::Real32 => {
                    let v = r.read(32)?;
                    put_be(img, off, 4, v, h)?;
                }
                FieldKind::Handle32 { .. } => {
                    let v = if r.read(1)? != 0 {
                        r.read(32)?
                    } else {
                        NO_HANDLE as u64
                    };
                    put_be(img, off, 4, v, h)?;
                }
                FieldKind::Id64 => {
                    let v = r.read(64)?;
                    put_be(img, off, 8, v, h)?;
                }
                FieldKind::Polymorphic => {
                    let header = self.get(self.poly_header()?)?;
                    let mut discard = Presence::none();
                    self.dec(header, img, off, 0, None, &mut discard, r, depth + 1)?;
                    let bh = u32_at(img, off, h)?;
                    if bh != NO_HANDLE {
                        let body = self.get(Handle(bh))?;
                        if off + POLY_BODY as usize + body.size as usize > img.len() {
                            return Err(CodecError::PolyBodyTooLarge {
                                body: body.handle,
                                size: body.size,
                                offset: off,
                            });
                        }
                        let mut sub = Presence::none();
                        let res = self.dec(
                            body,
                            img,
                            off + POLY_BODY as usize,
                            0,
                            None,
                            &mut sub,
                            r,
                            depth + 1,
                        );
                        pres.store_nested(off as u32, sub);
                        res?;
                    }
                }
                FieldKind::ActorCommand => self.dec_command(img, off, r, depth)?,
                FieldKind::Int { ty, bits, bias } => {
                    let n = ty.size();
                    let wire = read_wide(r, bits)? as i128;
                    let v = ((wire - effective_bias(ty, bias)) as u128 & size_mask(n)) as u64;
                    put_be(img, off, n, v, h)?;
                }
                FieldKind::Unsupported { ty } => {
                    return Err(CodecError::Unsupported {
                        ty,
                        offset: f.offset,
                        handle: h,
                    })
                }
            }
        }
        Ok(())
    }

    /// One type-38 entry (actor_commands.Codec._dec).
    fn dec_command(
        &self,
        img: &mut [u8],
        off: usize,
        r: &mut BitReader<'_>,
        depth: u32,
    ) -> Result<(), CodecError> {
        let defs = self
            .actor_commands()
            .ok_or_else(|| CodecError::Value("the schema has no type-38 definitions".into()))?;
        let mut discard = Presence::none();
        let mut tk = [0u8; 1];
        let mut tc = [0u8; 1];
        self.dec(
            self.get(defs.command_enum)?,
            &mut tk,
            0,
            0,
            None,
            &mut discard,
            r,
            depth + 1,
        )?;
        self.dec(
            self.get(defs.condition_enum)?,
            &mut tc,
            0,
            0,
            None,
            &mut discard,
            r,
            depth + 1,
        )?;
        span_mut(img, off, 1, defs.command_enum)?[0] = tk[0];
        span_mut(img, off + 4, 1, defs.command_enum)?[0] = tc[0];
        let (k, c, defs) = self.command_kinds(img, off)?;
        self.dec(
            self.get(defs.command_kinds[k as usize])?,
            img,
            off + COMMAND_OFF,
            0,
            None,
            &mut discard,
            r,
            depth + 1,
        )?;
        self.dec(
            self.get(defs.condition_kinds[c as usize])?,
            img,
            off + CONDITION_OFF,
            0,
            None,
            &mut discard,
            r,
            depth + 1,
        )
    }

    // ---- image -> value (ws_codec.Codec.to_value) --------------------------------------------------------------

    /// The value view of an image.
    pub fn image_to_value(&self, handle: Handle, image: &Image) -> Result<Value, CodecError> {
        self.to_value(handle, &image.bytes, &image.presence, 0, 0, None, 0)
    }

    #[allow(clippy::too_many_arguments)]
    fn to_value(
        &self,
        handle: Handle,
        img: &[u8],
        pres: &Presence,
        base: usize,
        flag_base: u32,
        count: Option<u64>,
        depth: u32,
    ) -> Result<Value, CodecError> {
        if depth > MAX_DEPTH {
            return Err(CodecError::Value(format!(
                "definition {handle} nests deeper than {MAX_DEPTH}"
            )));
        }
        let d = self.get(handle)?;
        // the Python slices: a count beyond the field list is cut, not refused
        let fields = match count {
            None => &d.fields[..],
            Some(n) => &d.fields[..(n.min(d.fields.len() as u64) as usize)],
        };
        let has_cmd = fields.iter().any(|f| f.kind == FieldKind::ActorCommand);
        let mut list: Vec<Option<Value>> = Vec::new();
        let mut map: BTreeMap<u32, Value> = BTreeMap::new();
        for f in fields {
            if has_cmd && f.kind != FieldKind::ActorCommand {
                return Err(CodecError::Value(format!(
                    "mixed type-38 definitions are not supported ({handle})"
                )));
            }
            let on = !f.optional || pres.is_on(flag_base.wrapping_add(f.flag));
            let off = base + f.offset as usize;
            let v = if !on {
                None
            } else {
                Some(match f.kind {
                    FieldKind::Struct { def, counted_by } => {
                        let n = match counted_by {
                            Some(c) => Some(u32_at(img, base + c as usize, handle)? as u64),
                            None => None,
                        };
                        self.to_value(
                            def,
                            img,
                            pres,
                            off,
                            flag_base
                                .wrapping_add(f.flag)
                                .wrapping_add(f.optional as u32),
                            n,
                            depth + 1,
                        )?
                    }
                    FieldKind::Real32 | FieldKind::QuantisedReal { .. } => {
                        Value::Real(f32::from_bits(u32_at(img, off, handle)?))
                    }
                    FieldKind::Handle32 { .. } => Value::Int(u32_at(img, off, handle)? as i128),
                    FieldKind::Id64 => Value::Int(be(img, off, 8, handle)? as i128),
                    FieldKind::Polymorphic => {
                        let bh = u32_at(img, off, handle)?;
                        if bh == NO_HANDLE {
                            Value::Poly {
                                definition: None,
                                body: None,
                            }
                        } else {
                            let body = self.to_value(
                                Handle(bh),
                                img,
                                &pres.nested(off as u32),
                                off + POLY_BODY as usize,
                                0,
                                None,
                                depth + 1,
                            )?;
                            Value::Poly {
                                definition: Some(Handle(bh)),
                                body: Some(Box::new(body)),
                            }
                        }
                    }
                    FieldKind::ActorCommand => {
                        let (k, c, defs) = self.command_kinds(img, off)?;
                        let all = Presence::all();
                        Value::Command {
                            kind: k,
                            condition: c,
                            command: Box::new(self.to_value(
                                defs.command_kinds[k as usize],
                                img,
                                &all,
                                off + COMMAND_OFF,
                                0,
                                None,
                                depth + 1,
                            )?),
                            wait: Box::new(self.to_value(
                                defs.condition_kinds[c as usize],
                                img,
                                &all,
                                off + CONDITION_OFF,
                                0,
                                None,
                                depth + 1,
                            )?),
                        }
                    }
                    FieldKind::Bool => Value::Int(span(img, off, 1, handle)?[0] as i128),
                    FieldKind::Int { ty, .. } => Value::Int(int_value(img, off, ty, handle)?),
                    FieldKind::Unsupported { ty } => {
                        return Err(CodecError::Unsupported {
                            ty,
                            offset: f.offset,
                            handle,
                        })
                    }
                })
            };
            if count.is_some() {
                list.push(v);
            } else if let Some(v) = v {
                map.insert(f.offset, v);
            }
        }
        Ok(if count.is_some() {
            Value::List(list)
        } else {
            Value::Struct(map)
        })
    }

    // ---- value -> image (ws_codec.Codec.from_value / _from) ----------------------------------------------------

    /// The image of a value. Members left out of a struct value are zero; optional members left out are absent.
    pub fn value_to_image(&self, handle: Handle, value: &Value) -> Result<Image, CodecError> {
        let d = self.get(handle)?;
        let mut image = Image::zeroed(d.size as usize);
        self.fill_value(
            d,
            value,
            &mut image.bytes,
            0,
            0,
            &mut image.presence,
            false,
            0,
        )?;
        Ok(image)
    }

    /// value -> bits in one go (from_value + encode_image).
    pub fn encode_value(
        &self,
        handle: Handle,
        value: &Value,
        w: &mut BitWriter,
    ) -> Result<(), CodecError> {
        let image = self.value_to_image(handle, value)?;
        self.encode_image(handle, &image, w)
    }

    /// bits -> value in one go (decode_image + to_value).
    pub fn decode_value(&self, handle: Handle, r: &mut BitReader<'_>) -> Result<Value, CodecError> {
        let image = self.decode_image(handle, r)?;
        self.image_to_value(handle, &image)
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_value(
        &self,
        d: &Definition,
        value: &Value,
        img: &mut [u8],
        base: usize,
        flag_base: u32,
        pres: &mut Presence,
        counted: bool,
        depth: u32,
    ) -> Result<(), CodecError> {
        if depth > MAX_DEPTH {
            return Err(CodecError::Value(format!(
                "definition {} nests deeper than {MAX_DEPTH}",
                d.handle
            )));
        }
        let h = d.handle;
        let has_cmd = d.fields.iter().any(|f| f.kind == FieldKind::ActorCommand);
        if has_cmd && d.fields.iter().any(|f| f.kind != FieldKind::ActorCommand) {
            return Err(CodecError::Value(format!(
                "mixed type-38 definitions are not supported ({h})"
            )));
        }
        let pairs: Vec<(&crate::schema::Field, Option<&Value>)> = if counted {
            let items = value.as_list().ok_or_else(|| {
                CodecError::Value(format!("a counted member of {h} needs a list"))
            })?;
            if items.len() > d.fields.len() {
                return Err(CodecError::Value(format!(
                    "{} items, definition {h} holds at most {}",
                    items.len(),
                    d.fields.len()
                )));
            }
            d.fields
                .iter()
                .zip(items.iter().map(Option::as_ref))
                .collect()
        } else {
            let members = value
                .as_struct()
                .ok_or_else(|| CodecError::Value(format!("definition {h} needs a struct value")))?;
            if !has_cmd {
                let unknown: Vec<String> = members
                    .keys()
                    .filter(|k| !d.fields.iter().any(|f| f.offset == **k))
                    .map(|k| format!("+0x{k:X}"))
                    .collect();
                if !unknown.is_empty() {
                    return Err(CodecError::Value(format!(
                        "definition {h} has no member at offset(s) {}",
                        unknown.join(", ")
                    )));
                }
            }
            d.fields
                .iter()
                .map(|f| (f, members.get(&f.offset)))
                .collect()
        };
        for (f, v) in pairs {
            let Some(v) = v else {
                if f.kind == FieldKind::Polymorphic && !f.optional {
                    put_be(img, base + f.offset as usize, 4, NO_HANDLE as u64, h)?;
                    // an empty polymorphic member
                }
                continue;
            };
            if f.optional {
                pres.set(flag_base.wrapping_add(f.flag));
            }
            let off = base + f.offset as usize;
            match f.kind {
                FieldKind::Struct { def, counted_by } => {
                    let sub = self.get(def)?;
                    if let Some(c) = counted_by {
                        let n = v
                            .as_list()
                            .ok_or_else(|| {
                                CodecError::Value(format!(
                                    "{h} +0x{:X}: a counted member needs a list",
                                    f.offset
                                ))
                            })?
                            .len();
                        put_be(img, base + c as usize, 4, n as u64, h)?;
                    }
                    self.fill_value(
                        sub,
                        v,
                        img,
                        off,
                        flag_base
                            .wrapping_add(f.flag)
                            .wrapping_add(f.optional as u32),
                        pres,
                        counted_by.is_some(),
                        depth + 1,
                    )?;
                }
                FieldKind::Real32 | FieldKind::QuantisedReal { .. } => {
                    let x = match v {
                        Value::Real(x) => *x,
                        Value::Int(i) => f32_of(*i as f64)?,
                        _ => {
                            return Err(CodecError::Value(format!(
                                "{h} +0x{:X}: a real member needs a number",
                                f.offset
                            )))
                        }
                    };
                    put_be(img, off, 4, x.to_bits() as u64, h)?;
                }
                FieldKind::Handle32 { .. } => put_be(
                    img,
                    off,
                    4,
                    (int_of(v, h, f.offset)? & 0xFFFF_FFFF) as u64,
                    h,
                )?,
                FieldKind::Id64 => put_be(
                    img,
                    off,
                    8,
                    (int_of(v, h, f.offset)? & u64::MAX as i128) as u64,
                    h,
                )?,
                FieldKind::Polymorphic => {
                    let (definition, body) = match v {
                        Value::Poly { definition, body } => (*definition, body.as_deref()),
                        _ => {
                            return Err(CodecError::Value(format!(
                                "{h} +0x{:X}: a polymorphic member needs a Poly value",
                                f.offset
                            )))
                        }
                    };
                    put_be(img, off, 4, definition.map_or(NO_HANDLE, |d| d.0) as u64, h)?;
                    if let Some(bh) = definition {
                        let bd = self.get(bh)?;
                        if off + POLY_BODY as usize + bd.size as usize > img.len() {
                            return Err(CodecError::PolyBodyTooLarge {
                                body: bh,
                                size: bd.size,
                                offset: off,
                            });
                        }
                        let empty = Value::empty();
                        let mut sub = Presence::none();
                        self.fill_value(
                            bd,
                            body.unwrap_or(&empty),
                            img,
                            off + POLY_BODY as usize,
                            0,
                            &mut sub,
                            false,
                            depth + 1,
                        )?;
                        pres.store_nested(off as u32, sub);
                    }
                }
                FieldKind::ActorCommand => {
                    let Value::Command {
                        kind,
                        condition,
                        command,
                        wait,
                    } = v
                    else {
                        return Err(CodecError::Value(format!(
                            "{h} +0x{:X}: a type-38 member needs a Command value",
                            f.offset
                        )));
                    };
                    span_mut(img, off, 1, h)?[0] = *kind as u8;
                    span_mut(img, off + 4, 1, h)?[0] = *condition as u8;
                    let (k, c, defs) = self.command_kinds(img, off)?;
                    let mut discard = Presence::none();
                    self.fill_value(
                        self.get(defs.command_kinds[k as usize])?,
                        command,
                        img,
                        off + COMMAND_OFF,
                        0,
                        &mut discard,
                        false,
                        depth + 1,
                    )?;
                    self.fill_value(
                        self.get(defs.condition_kinds[c as usize])?,
                        wait,
                        img,
                        off + CONDITION_OFF,
                        0,
                        &mut discard,
                        false,
                        depth + 1,
                    )?;
                }
                FieldKind::Bool => put_be(img, off, 1, (int_of(v, h, f.offset)? & 0xFF) as u64, h)?,
                FieldKind::Int { ty, .. } => {
                    let n = ty.size();
                    put_be(
                        img,
                        off,
                        n,
                        (int_of(v, h, f.offset)? as u128 & size_mask(n)) as u64,
                        h,
                    )?;
                }
                FieldKind::Unsupported { ty } => {
                    return Err(CodecError::Unsupported {
                        ty,
                        offset: f.offset,
                        handle: h,
                    })
                }
            }
        }
        Ok(())
    }
}

/// `int(v)` of the Python: an integer, or a real truncated toward zero.
fn int_of(v: &Value, h: Handle, offset: u32) -> Result<i128, CodecError> {
    match v {
        Value::Int(i) => Ok(*i),
        Value::Real(x) if x.is_finite() => Ok(x.trunc() as i128),
        _ => Err(CodecError::Value(format!(
            "{h} +0x{offset:X}: an integer member needs an integer"
        ))),
    }
}
