//! The game's definition-driven bit codec (images and values) with its schema extracted from the EBOOT, and the WorldServer
//! message catalog (ARCHITECTURE.md section 4). Owner W2.
//!
//! A port of `destiny_re/tools/ws_codec.py` (with `tools/actor_commands.py`'s member type 38). The client's registered
//! definitions (tag handles `0x8080xxxx`, a table of 12,935 in the executable at 0xF12F90, `game/WORLDSERVER.md` section 1)
//! describe C structs; one bit-packed, most-significant-bit-first wire format walks them (section 2 there). WorldServer
//! requests / responses (BAP 0x0A / 0x0B), queuez object payloads (BAP 0x7B) and every activity-host message body use it.
//!
//! The definitions come from `data/schema_41375.json`, written once by `tools/extract_schema.py` from `game/EBOOT.elf`;
//! the server never reads the EBOOT ([`Schema::embedded`]).
//!
//! Two views of a struct, as in the Python:
//! * [`Image`]: the C struct as the client holds it (big-endian bytes, the definition's `size` long) plus the
//!   [`Presence`] flags of its optional members. [`Schema::encode_image`] / [`Schema::decode_image`] mirror the client.
//! * [`Value`]: nested data keyed by struct OFFSET (the binary has no field names). [`Schema::image_to_value`] /
//!   [`Schema::value_to_image`] convert.
//!
//! Nothing here panics on input: malformed bytes, values that do not fit and unknown handles are a [`CodecError`].

mod bits;
mod codec;
mod error;
mod message;
mod presence;
mod queuez;
mod schema;
mod value;

pub use bits::{BitReader, BitWriter};
pub use codec::{dequantize_real, quantize_real, PartialDecode};
pub use error::{CodecError, SchemaError};
pub use message::{message_number, Message, ATTACHMENT_MAX};
pub use presence::{BitSet, Presence};
pub use queuez::{parse_queuez_update, queuez_update, QueuezFamily, QueuezObject};
pub use schema::{
    ActorCommandDefs, Catalog, Definition, Field, FieldKind, Handle, IntType, MessageRow, Schema,
    SchemaHeader, CODE_ONLY, NO_HANDLE, POLY_BODY, STATUS_PAIR, STATUS_S64,
};
pub use value::Value;

/// An image of one definition: the C struct's bytes (big-endian, `Definition::size` long) and its presence flags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub bytes: Vec<u8>,
    pub presence: Presence,
}

impl Image {
    /// A zeroed image of `size` bytes with no presence flag on.
    pub fn zeroed(size: usize) -> Image {
        Image {
            bytes: vec![0; size],
            presence: Presence::default(),
        }
    }
}
