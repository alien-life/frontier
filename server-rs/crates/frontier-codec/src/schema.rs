//! The definitions (ws_schema.Schema.definition) and the WorldServer catalog (ws_schema.Schema.messages), loaded from the
//! JSON that `tools/extract_schema.py` wrote once from `game/EBOOT.elf`.
//!
//! Field descriptor (0x28 bytes in the executable, game/WORLDSERVER.md section 2): +0 offset, +8 presence-flag index,
//! +0x10 type, +0x11 optional, +0x14 nested definition, +0x18 / +0x1C / +0x20 parameters. The JSON keeps the raw words;
//! [`FieldKind`] interprets them exactly as ws_schema.py does.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::OnceLock;

use serde::Deserialize;

use crate::error::{CodecError, SchemaError};

/// A definition handle: `0x80800000 | table << 13 | index` (sub_F466C).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Handle(pub u32);

impl fmt::Display for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:08X}", self.0)
    }
}

impl From<u32> for Handle {
    fn from(v: u32) -> Handle {
        Handle(v)
    }
}

/// "No handle" (a 32-bit handle member's absent value, an empty polymorphic member).
pub const NO_HANDLE: u32 = 0xFFFF_FFFF;
/// The body of a polymorphic member sits at member +0x10 (sub_D1A508).
pub const POLY_BODY: u32 = 0x10;
/// {s8: bias 1, 4 bits; s32: bias 0x80000000, 32 bits}: first member of every response found (ws_schema.STATUS_PAIR).
pub const STATUS_PAIR: Handle = Handle(0x8080_1796);
/// The 4-bit status code alone (worldserver.CODE_ONLY).
pub const CODE_ONLY: Handle = Handle(0x8080_185B);
/// Status pair + s64 (worldserver.STATUS_S64).
pub const STATUS_S64: Handle = Handle(0x8080_185D);

/// The integer member types 3..=10 (ws_schema.TYPE_NAMES, INT_BYTES).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntType {
    S8,
    S16,
    S32,
    S64,
    U8,
    U16,
    U32,
    U64,
}

impl IntType {
    pub fn from_type(ty: u8) -> Option<IntType> {
        Some(match ty {
            3 => IntType::S8,
            4 => IntType::S16,
            5 => IntType::S32,
            6 => IntType::S64,
            7 => IntType::U8,
            8 => IntType::U16,
            9 => IntType::U32,
            10 => IntType::U64,
            _ => return None,
        })
    }

    /// Bytes in the C struct.
    pub fn size(self) -> usize {
        match self {
            IntType::S8 | IntType::U8 => 1,
            IntType::S16 | IntType::U16 => 2,
            IntType::S32 | IntType::U32 => 4,
            IntType::S64 | IntType::U64 => 8,
        }
    }

    pub fn signed(self) -> bool {
        matches!(
            self,
            IntType::S8 | IntType::S16 | IntType::S32 | IntType::S64
        )
    }
}

/// What a member is, from its type byte and parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FieldKind {
    /// Type 1: a nested struct. `counted_by` = Some(offset of a u32 in the ENCLOSING struct, written earlier): only the
    /// first N fields of the nested definition are on the wire (an array; first parameter's top byte = 1).
    Struct {
        def: Handle,
        counted_by: Option<u32>,
    },
    /// Type 2: one byte in the struct, 1 bit on the wire (the low bit).
    Bool,
    /// Types 3..=10: `bits` wide on the wire, wire = (value + bias) mod 2^32 (2^64 for the 8-byte types, whose bias is
    /// sign-extended).
    Int { ty: IntType, bits: u32, bias: u32 },
    /// Type 11 with 32 bits: the raw f32 bits.
    Real32,
    /// Type 11 with 1..=31 bits: 0 = min, all ones = max, 2^bits - 2 equal steps between (sub_B11DA0 / sub_B11EC0).
    QuantisedReal { min: f32, max: f32, bits: u32 },
    /// Types 21 / 22 / 23: a 32-bit handle; 1 bit "is not -1", then 32 bits if it is not.
    Handle32 { ty: u8 },
    /// Type 34: header struct (the schema's `poly_header`) at +0, then the body by the handle the header names at +0x10.
    Polymorphic,
    /// Type 35: an 8-byte id, 64 bits.
    Id64,
    /// Type 38: an actor command entry (tools/actor_commands.py), 0x40 bytes.
    ActorCommand,
    /// Any other type (13, 25, ...): encoding or decoding it is an error naming the type.
    Unsupported { ty: u8 },
}

/// One member of a definition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Field {
    /// Offset in the C struct.
    pub offset: u32,
    /// Presence-flag index (relative to the running flag base).
    pub flag: u32,
    /// Optional: one presence bit on the wire, the member only if it is 1.
    pub optional: bool,
    /// The raw type byte.
    pub ty: u8,
    pub kind: FieldKind,
    /// What ws_schema.py calls the field's `bits`: 1 for a bool, the wire width of a real, else the second parameter
    /// (also for types without a width of their own; [`Schema::bits`] counts it as the Python does).
    pub bits_param: u32,
}

impl Field {
    /// From the raw descriptor words (ws_schema.Schema.definition).
    #[allow(clippy::too_many_arguments)]
    pub fn from_raw(
        offset: u32,
        flag: u32,
        ty: u8,
        optional: bool,
        sub: u32,
        p0: u32,
        p1: u32,
        p2: u32,
    ) -> Field {
        let kind = match ty {
            1 => FieldKind::Struct {
                def: Handle(sub),
                counted_by: (p0 >> 24 == 1).then_some(p1),
            },
            2 => FieldKind::Bool,
            11 => {
                if p2 > 0 && p2 < 32 {
                    FieldKind::QuantisedReal {
                        min: f32::from_bits(p0),
                        max: f32::from_bits(p1),
                        bits: p2,
                    }
                } else {
                    FieldKind::Real32
                }
            }
            21..=23 => FieldKind::Handle32 { ty },
            34 => FieldKind::Polymorphic,
            35 => FieldKind::Id64,
            38 => FieldKind::ActorCommand,
            _ => match IntType::from_type(ty) {
                Some(it) => FieldKind::Int {
                    ty: it,
                    bits: p1,
                    bias: p0,
                },
                None => FieldKind::Unsupported { ty },
            },
        };
        let bits_param = match ty {
            1 => 0,
            2 => 1,
            11 => {
                if p2 > 0 && p2 < 32 {
                    p2
                } else {
                    32
                }
            }
            _ => p1,
        };
        Field {
            offset,
            flag,
            optional,
            ty,
            kind,
            bits_param,
        }
    }

    /// Bytes this member occupies in the image (0 for nested structs, whose own members are checked).
    pub fn image_size(&self) -> usize {
        match self.kind {
            FieldKind::Struct { .. } | FieldKind::Unsupported { .. } => 0,
            FieldKind::Bool => 1,
            FieldKind::Int { ty, .. } => ty.size(),
            FieldKind::Real32 | FieldKind::QuantisedReal { .. } | FieldKind::Handle32 { .. } => 4,
            FieldKind::Polymorphic => 4,
            FieldKind::Id64 => 8,
            FieldKind::ActorCommand => 0x40,
        }
    }
}

/// One definition with a bit-pack field list.
#[derive(Clone, Debug, PartialEq)]
pub struct Definition {
    pub handle: Handle,
    /// Definition +4: the u32 name hash (unique; a queuez object's type id).
    pub name_hash: u32,
    /// Size of the C struct.
    pub size: u32,
    pub align: u32,
    /// Number of presence flags (field list +0x10).
    pub presence_flags: u32,
    pub fields: Vec<Field>,
}

/// The definitions behind type 38 (tools/actor_commands.py): the two enum definitions and the payload definition of each
/// command kind / condition kind.
#[derive(Clone, Debug, PartialEq)]
pub struct ActorCommandDefs {
    pub command_enum: Handle,
    pub condition_enum: Handle,
    pub command_kinds: Vec<Handle>,
    pub condition_kinds: Vec<Handle>,
}

/// A WorldServer message number's definitions (ws_schema.Schema.messages joined with the live table game/ws_table.json,
/// which is what the Python server runs with: ws_table_file).
#[derive(Clone, Debug, PartialEq)]
pub struct MessageRow {
    pub number: u16,
    /// The Dec-2013 alpha's name, where known (not from 1.00).
    pub name: Option<String>,
    pub request: Option<Handle>,
    pub response: Option<Handle>,
}

/// Message number -> its request / response definitions.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    rows: BTreeMap<u16, MessageRow>,
}

impl Catalog {
    pub fn get(&self, number: u16) -> Option<&MessageRow> {
        self.rows.get(&number)
    }

    pub fn request(&self, number: u16) -> Option<Handle> {
        self.rows.get(&number).and_then(|r| r.request)
    }

    pub fn response(&self, number: u16) -> Option<Handle> {
        self.rows.get(&number).and_then(|r| r.response)
    }

    pub fn iter(&self) -> impl Iterator<Item = &MessageRow> {
        self.rows.values()
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

/// Where the schema came from.
#[derive(Clone, Debug, PartialEq)]
pub struct SchemaHeader {
    pub format: String,
    pub eboot_sha256: String,
    pub extractor: String,
}

/// All definitions the codecs use, the special definitions and the WorldServer catalog. Immutable once loaded; share it
/// (`&'static` from [`Schema::embedded`], or an `Arc`).
#[derive(Clone, Debug)]
pub struct Schema {
    header: SchemaHeader,
    defs: Vec<Definition>,
    /// handle & 0xFFFF -> index into `defs` + 1 (0 = none), for handles 0x8080xxxx.
    index: Vec<u32>,
    /// Handles outside 0x8080xxxx: the synthetic definitions of the runtime patches (`specials.patches`, e.g. VEC3 0x80FF5013).
    extra: HashMap<u32, u32>,
    by_hash: HashMap<u32, Handle>,
    poly_header: Option<Handle>,
    actor_commands: Option<ActorCommandDefs>,
    named: BTreeMap<String, Handle>,
    catalog: Catalog,
}

// ---- the JSON file ----------------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct FileDoc {
    format: String,
    eboot_sha256: String,
    extractor: String,
    specials: FileSpecials,
    messages: Vec<FileMessage>,
    /// [handle, name hash, size, align, presence flags, [[offset, flag, type, optional, sub, p0, p1, p2], ...]]
    definitions: Vec<FileDefinition>,
}

type FileDefinition = (String, String, u32, u32, u32, Vec<[u32; 8]>);

#[derive(Deserialize)]
struct FileSpecials {
    poly_header: Option<String>,
    actor_command: Option<FileActorCommand>,
    #[serde(default)]
    named: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct FileActorCommand {
    command_enum: String,
    condition_enum: String,
    command_kinds: Vec<String>,
    condition_kinds: Vec<String>,
}

#[derive(Deserialize)]
struct FileMessage {
    number: u16,
    name: Option<String>,
    request: Option<String>,
    response: Option<String>,
}

fn hex(s: &str) -> Result<u32, SchemaError> {
    let t = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u32::from_str_radix(t, 16)
        .map_err(|e| SchemaError::Invalid(format!("not a hex number {s:?}: {e}")))
}

const EMBEDDED_JSON: &str = include_str!("../data/schema_41375.json");

impl Schema {
    /// The schema committed with this crate (data/schema_41375.json), parsed once.
    pub fn embedded() -> Result<&'static Schema, SchemaError> {
        static CELL: OnceLock<Result<Schema, SchemaError>> = OnceLock::new();
        CELL.get_or_init(|| Schema::load(EMBEDDED_JSON.as_bytes()))
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Parse a schema file written by tools/extract_schema.py.
    pub fn load(json: &[u8]) -> Result<Schema, SchemaError> {
        let doc: FileDoc =
            serde_json::from_slice(json).map_err(|e| SchemaError::Json(e.to_string()))?;
        let mut defs = Vec::with_capacity(doc.definitions.len());
        for (h, nh, size, align, pf, raw) in &doc.definitions {
            let fields = raw
                .iter()
                .map(|r| Field::from_raw(r[0], r[1], r[2] as u8, r[3] != 0, r[4], r[5], r[6], r[7]))
                .collect();
            defs.push(Definition {
                handle: Handle(hex(h)?),
                name_hash: hex(nh)?,
                size: *size,
                align: *align,
                presence_flags: *pf,
                fields,
            });
        }
        let mut index = vec![0u32; 0x10000];
        let mut extra: HashMap<u32, u32> = HashMap::new();
        let mut by_hash = HashMap::with_capacity(defs.len());
        for (i, d) in defs.iter().enumerate() {
            let slot = if d.handle.0 >> 16 == 0x8080 {
                &mut index[(d.handle.0 & 0xFFFF) as usize]
            } else {
                extra.entry(d.handle.0).or_insert(0)
            };
            if *slot != 0 {
                return Err(SchemaError::Invalid(format!(
                    "definition {} listed twice",
                    d.handle
                )));
            }
            *slot = i as u32 + 1;
            // the synthetic patch definitions have no name hash (0): not a queuez type id
            if d.name_hash != 0 {
                by_hash.insert(d.name_hash, d.handle);
            }
        }
        let opt = |s: &Option<String>| -> Result<Option<Handle>, SchemaError> {
            s.as_deref().map(hex).transpose().map(|o| o.map(Handle))
        };
        let actor_commands = match &doc.specials.actor_command {
            None => None,
            Some(a) => Some(ActorCommandDefs {
                command_enum: Handle(hex(&a.command_enum)?),
                condition_enum: Handle(hex(&a.condition_enum)?),
                command_kinds: a
                    .command_kinds
                    .iter()
                    .map(|s| hex(s).map(Handle))
                    .collect::<Result<_, _>>()?,
                condition_kinds: a
                    .condition_kinds
                    .iter()
                    .map(|s| hex(s).map(Handle))
                    .collect::<Result<_, _>>()?,
            }),
        };
        let mut rows = BTreeMap::new();
        for m in &doc.messages {
            rows.insert(
                m.number,
                MessageRow {
                    number: m.number,
                    name: m.name.clone(),
                    request: opt(&m.request)?,
                    response: opt(&m.response)?,
                },
            );
        }
        let mut named = BTreeMap::new();
        for (k, v) in &doc.specials.named {
            named.insert(k.clone(), Handle(hex(v)?));
        }
        let schema = Schema {
            header: SchemaHeader {
                format: doc.format,
                eboot_sha256: doc.eboot_sha256,
                extractor: doc.extractor,
            },
            defs,
            index,
            extra,
            by_hash,
            poly_header: opt(&doc.specials.poly_header)?,
            actor_commands,
            named,
            catalog: Catalog { rows },
        };
        schema.validate()?;
        Ok(schema)
    }

    /// Every member (and every count) lies inside its struct.
    fn validate(&self) -> Result<(), SchemaError> {
        for d in &self.defs {
            for f in &d.fields {
                // A nested definition without a bit-pack list (some exist, e.g. 0x808021FC +0x7C -> 0x808014B8) is an error
                // only when it is walked, as in the Python (ws_codec.Codec.definition).
                if let FieldKind::Struct {
                    counted_by: Some(c),
                    ..
                } = f.kind
                {
                    if c as u64 + 4 > d.size as u64 {
                        return Err(SchemaError::Invalid(format!(
                            "{} +0x{:X}: count at +0x{c:X} outside the struct",
                            d.handle, f.offset
                        )));
                    }
                }
                if f.offset as u64 + f.image_size() as u64 > d.size as u64 {
                    return Err(SchemaError::Invalid(format!(
                        "{} +0x{:X}: member outside the 0x{:X}-byte struct",
                        d.handle, f.offset, d.size
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn header(&self) -> &SchemaHeader {
        &self.header
    }

    /// The definition behind a handle, or None.
    #[inline]
    pub fn try_get(&self, h: Handle) -> Option<&Definition> {
        let i = if h.0 >> 16 == 0x8080 {
            self.index[(h.0 & 0xFFFF) as usize]
        } else {
            self.extra.get(&h.0).copied().unwrap_or(0)
        };
        match i {
            0 => None,
            i => self.defs.get(i as usize - 1),
        }
    }

    /// The definition behind a handle; an unknown handle is [`CodecError::NoDefinition`].
    #[inline]
    pub fn get(&self, h: Handle) -> Result<&Definition, CodecError> {
        self.try_get(h).ok_or(CodecError::NoDefinition(h))
    }

    /// The definition whose name hash is `hash` (a queuez object's type id).
    pub fn by_name_hash(&self, hash: u32) -> Option<Handle> {
        self.by_hash.get(&hash).copied()
    }

    /// All definitions in the schema, by handle.
    pub fn definitions(&self) -> impl Iterator<Item = &Definition> {
        self.defs.iter()
    }

    pub fn len(&self) -> usize {
        self.defs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }

    /// The header definition of a polymorphic member (behind the pointer variable 0x17AEB80; 0x80800046 in 1.00).
    pub fn poly_header(&self) -> Result<Handle, CodecError> {
        self.poly_header.ok_or_else(|| {
            CodecError::Value("the schema names no polymorphic header definition".into())
        })
    }

    /// A definition the Python codecs name as a constant (`"ah.membership"`, `"ah.c2h.21.client_authoritative_data_update"`,
    /// `"ws.status_pair"`, ...; the full list is `specials.named` in the schema file).
    pub fn named(&self, name: &str) -> Option<Handle> {
        self.named.get(name).copied()
    }

    /// All named definitions.
    pub fn named_all(&self) -> impl Iterator<Item = (&str, Handle)> {
        self.named.iter().map(|(k, v)| (k.as_str(), *v))
    }

    pub fn actor_commands(&self) -> Option<&ActorCommandDefs> {
        self.actor_commands.as_ref()
    }

    /// The WorldServer message catalog.
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// (minimum, maximum) number of body bits of a definition (ws_schema.Schema.bits, including its simplification:
    /// handles, polymorphic and command members count their `bits_param`).
    pub fn bits(&self, h: Handle) -> Result<(u64, u64), CodecError> {
        self.bits_depth(h, 0)
    }

    fn bits_depth(&self, h: Handle, depth: u32) -> Result<(u64, u64), CodecError> {
        if depth > 64 {
            return Err(CodecError::Value(format!(
                "definition {h} nests deeper than 64"
            )));
        }
        let d = self.get(h)?;
        let (mut lo, mut hi) = (0u64, 0u64);
        for f in &d.fields {
            let (slo, shi) = match f.kind {
                FieldKind::Struct { def, counted_by } => {
                    let (a, b) = self.bits_depth(def, depth + 1)?;
                    if counted_by.is_some() {
                        (0, b)
                    } else {
                        (a, b)
                    }
                }
                _ => (f.bits_param as u64, f.bits_param as u64),
            };
            if f.optional {
                lo += 1;
                hi += 1 + shi;
            } else {
                lo += slo;
                hi += shi;
            }
        }
        Ok((lo, hi))
    }
}
