use crate::schema::Handle;

/// Every failure of the codec. Malformed input is always one of these, never a panic.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CodecError {
    /// ws_codec.BitReader.read: "read past the end".
    #[error("read past the end ({wanted} bits wanted at bit {pos} of {total})")]
    ReadPastEnd {
        wanted: u32,
        pos: usize,
        total: usize,
    },
    /// ws_codec.BitWriter.write: "value 0x.. does not fit N bits".
    #[error("value {value:#X} does not fit {bits} bits")]
    ValueTooWide { value: u64, bits: u32 },
    /// No definition with a bit-pack field list under this handle (ws_codec.Codec.definition).
    #[error("no bit-pack definition for handle {0}")]
    NoDefinition(Handle),
    /// A member type the codec does not implement (13, 25, ...; ws_codec._int_size).
    #[error("member type {ty} (field +{offset:#X} of {handle}) is not implemented")]
    Unsupported { ty: u8, offset: u32, handle: Handle },
    /// A counted struct whose count is larger than its definition's field list.
    #[error("count {count} exceeds the {fields} fields of definition {handle}")]
    CountTooLarge {
        count: u64,
        fields: usize,
        handle: Handle,
    },
    /// An integer member whose value plus bias does not fit its wire width (the client would corrupt its neighbours).
    #[error(
        "field +{offset:#X} of {handle}: value {value} + bias {bias:#X} does not fit {bits} bits"
    )]
    FieldOverflow {
        handle: Handle,
        offset: u32,
        value: i128,
        bias: u32,
        bits: u32,
    },
    /// A member lies outside the image (an image shorter than its definition, or an inconsistent definition).
    #[error(
        "member at +{offset:#X} ({size} bytes) lies outside the {image} byte image of {handle}"
    )]
    OutOfImage {
        handle: Handle,
        offset: usize,
        size: usize,
        image: usize,
    },
    /// A polymorphic body that does not fit its member (ws_codec._dec).
    #[error("polymorphic body {body} ({size:#X} bytes) does not fit the member at +{offset:#X}")]
    PolyBodyTooLarge {
        body: Handle,
        size: u32,
        offset: usize,
    },
    /// quantize_real on a value it cannot carry (NaN, infinity, an empty range); the Python raises ValueError /
    /// ZeroDivisionError / OverflowError there.
    #[error("quantise: {0}")]
    Quantise(String),
    /// A value whose shape does not match the definition (ws_codec._from).
    #[error("value: {0}")]
    Value(String),
    /// An attachment longer than 65535 bytes.
    #[error("attachment of {0} bytes is longer than 65535")]
    AttachmentTooLong(usize),
    /// A message number the catalog has no definition for.
    #[error("message {0}: no {1} definition known")]
    UnknownMessage(u16, &'static str),
    /// A type-38 actor command entry with an out-of-range kind (tools/actor_commands.py _kinds).
    #[error("type-38 entry at +{offset:#X}: command kind {kind} / condition kind {condition} out of range")]
    CommandKind {
        offset: usize,
        kind: i8,
        condition: i8,
    },
    /// A malformed queuez update.
    #[error("queuez: {0}")]
    Queuez(String),
}

/// A schema file that cannot be used.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SchemaError {
    #[error("schema JSON: {0}")]
    Json(String),
    #[error("schema: {0}")]
    Invalid(String),
}
