//! Activity-host messages on frontier-codec: the envelope, kinds, client images and deltas, sensor rows, membership / authority /
//! snapshot bodies (ARCHITECTURE.md section 4). Owner W3.
//!
//! The activity host is the server role a console talks to while it is in an activity: BAP 0x06 / 0x07 (manager request /
//! reply), 0x08 (client -> host) and 0x09 (host -> client) activity messages. Reference: `destiny_re/tools/ah_ref.py` and the
//! wire parts of `destiny_re/server/sre_server/activityhost.py`. Sans-IO: bytes in, typed values out, and back.

pub mod envelope;
pub mod error;
pub mod kinds;

pub use error::AhError;
pub mod bodies;
pub mod client;
pub mod host;
pub mod logform;
pub mod sense;
pub mod sensor;
