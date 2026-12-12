//! Errors of the activity-host layer. Input-derived failures are values, never panics (ARCHITECTURE.md section 4).

use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum AhError {
    #[error("{what}: {need} bytes needed, {have} there")]
    Truncated {
        what: &'static str,
        need: usize,
        have: usize,
    },
    #[error("{what}: tag {tag}")]
    BadTag { what: &'static str, tag: u8 },
    #[error("activity message body of {0} bytes is longer than 0x1DFF0")]
    BodyTooLong(usize),
    #[error("kind {0} has no known definition")]
    UnknownKind(u32),
    #[error("{0}")]
    Invalid(&'static str),
    #[error("codec: {0}")]
    Codec(String),
}
