//! Whole WorldServer messages, the body of BAP 0x0A requests / 0x0B responses (ws_codec.Codec.encode_message /
//! decode_message; the client's sub_B4E208 / sub_B4E444):
//!
//! ```text
//! 16 bits   message number
//! body      the request (0x0A) or response (0x0B) definition of that number
//! 1 bit     attachment present
//! [16 bits  attachment length in bytes, then the bytes at the current bit position, no alignment]
//! ```
//! zero-padded to a byte.

use crate::bits::{BitReader, BitWriter};
use crate::error::CodecError;
use crate::schema::{Handle, Schema};
use crate::value::Value;
use crate::Image;

/// The longest attachment the 16-bit length can carry.
pub const ATTACHMENT_MAX: usize = 0xFFFF;

/// A decoded WorldServer message (ws_codec.Codec.decode_message's dict).
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub number: u16,
    pub handle: Handle,
    pub image: Image,
    pub attachment: Vec<u8>,
    pub bits_used: usize,
    pub padding_bits: usize,
}

impl Schema {
    /// Bytes of a message body from an image (`image.presence.all` = every optional member present).
    pub fn encode_message(
        &self,
        number: u16,
        handle: Handle,
        image: &Image,
        attachment: &[u8],
    ) -> Result<Vec<u8>, CodecError> {
        if attachment.len() > ATTACHMENT_MAX {
            return Err(CodecError::AttachmentTooLong(attachment.len()));
        }
        let mut w = BitWriter::with_capacity(image.bytes.len() / 4 + attachment.len() + 8);
        w.write(number as u64, 16)?;
        self.encode_image(handle, image, &mut w)?;
        if attachment.is_empty() {
            w.write_bit(false);
        } else {
            w.write_bit(true);
            w.write(attachment.len() as u64, 16)?;
            w.write_bytes(attachment);
        }
        Ok(w.finish())
    }

    /// Bytes of a message body from a value (members left out are zero / absent).
    pub fn encode_message_value(
        &self,
        number: u16,
        handle: Handle,
        value: &Value,
        attachment: &[u8],
    ) -> Result<Vec<u8>, CodecError> {
        let image = self.value_to_image(handle, value)?;
        self.encode_message(number, handle, &image, attachment)
    }

    /// Decode a message body; `resolve` maps its number to the definition of the body.
    pub fn decode_message<F>(&self, data: &[u8], resolve: F) -> Result<Message, CodecError>
    where
        F: FnOnce(u16) -> Result<Handle, CodecError>,
    {
        let mut r = BitReader::new(data);
        let number = r.read(16)? as u16;
        let handle = resolve(number)?;
        let image = self.decode_image(handle, &mut r)?;
        let attachment = if r.read(1)? != 0 {
            let n = r.read(16)? as usize;
            r.read_bytes(n)?
        } else {
            Vec::new()
        };
        Ok(Message {
            number,
            handle,
            image,
            attachment,
            bits_used: r.pos(),
            padding_bits: r.total() - r.pos(),
        })
    }

    /// Decode a client request (BAP 0x0A) by the catalog's request definition.
    pub fn decode_request(&self, data: &[u8]) -> Result<Message, CodecError> {
        self.decode_message(data, |n| {
            self.catalog()
                .request(n)
                .ok_or(CodecError::UnknownMessage(n, "request"))
        })
    }

    /// Decode a server response (BAP 0x0B) by the catalog's response definition.
    pub fn decode_response(&self, data: &[u8]) -> Result<Message, CodecError> {
        self.decode_message(data, |n| {
            self.catalog()
                .response(n)
                .ok_or(CodecError::UnknownMessage(n, "response"))
        })
    }

    /// The value of a decoded message's body.
    pub fn message_value(&self, m: &Message) -> Result<Value, CodecError> {
        self.image_to_value(m.handle, &m.image)
    }
}

/// The 16-bit message number at the front of a body, if there are two bytes.
pub fn message_number(data: &[u8]) -> Option<u16> {
    Some(u16::from_be_bytes([*data.first()?, *data.get(1)?]))
}
