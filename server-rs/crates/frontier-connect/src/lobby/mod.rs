//! The Demonware lobby ("LSG"): the console's partner-services link, raw TCP.
//!
//! * [`x360`]: the 360 build's older plaintext framing on ports 1020 / 1021 (3074 too), what every world of THE FRONTIER
//!   serves (XeniaDestiny/server/handlers/lobby_x360.py; FINDINGS X73).
//! * [`ps3`]: the PS3 1.00 protocol 210 (ab 81/82/83 handshake, AES-CBC + HMAC-SHA1 records; handlers/lobby.py,
//!   research/demonware_lobby.md), kept for the vectors and the PS3 path.
//! * [`tasks`]: the task layer both carry; [`directory`]: the matchmaking sessions across links.
//! * [`lobby_idle_action`]: server.py's keep-open rule for a quiet lobby link.

pub mod directory;
pub mod ps3;
pub mod tasks;
pub mod x360;

pub use directory::{
    Avoid, FindConfig, FindFilters, FindStep, MatchDirectory, MatchSession, FIND_POLL,
};
pub use tasks::{FindLayout, ReplyEntry, ReplyMode, ReplySpec, Task, TypedArg};

use crate::note::Note;

/// server.py DEFAULT_CONFIG `lobby_ports` + rules_patch_x360.json: original ports whose raw links are the lobby (the 360
/// finds it through an LSP title server tagged "dwl" on TCP 1020, 1021 on a flag path; FINDINGS X61).
pub const LOBBY_PORTS: [u16; 3] = [1020, 1021, 3074];
/// server.py `lobby_idle_timeout`: never closed for idleness while a BAP link is open, else after this many seconds.
pub const LOBBY_IDLE_TIMEOUT: f64 = 21_600.0;
/// server.py `lobby_quiet_log`: a `dw_lobby_quiet` line once the link has been silent this long.
pub const LOBBY_QUIET_LOG: f64 = 120.0;
/// server.py `idle_timeout`: any other raw link is closed after this much silence.
pub const IDLE_TIMEOUT: f64 = 300.0;
/// The client header / hello both start with u32le 200 (`c8 00 00 00`).
pub const HELLO_MAGIC: u32 = 200;
/// A frame length beyond this desynchronises the link (lobby.py MAX_FRAME).
pub const MAX_FRAME: usize = 0x10_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleAction {
    Keep,
    Close,
}

/// server.py `lobby_idle_action`: what to do with a lobby link quiet for `idle` seconds while the server has `bap_open` BAP
/// links open. The console's keep-alive (every 40 s) pauses now and then for 345-526 s while its gateway and activity-host
/// links carry on (runs R60-2, R126-headserver, play 045359Z, R139-promo); a closed link then ends the session with "Lost
/// connection to partner services ... caterpillar". So never close for idleness while a BAP link is open.
///
/// Note: the Python counts BAP links of the whole server (`self.bap_open`), not of this console.
pub fn lobby_idle_action(idle: f64, bap_open: u64, lobby_idle_timeout: f64) -> IdleAction {
    if bap_open > 0 || idle < lobby_idle_timeout {
        IdleAction::Keep
    } else {
        IdleAction::Close
    }
}

/// server.py `_raw_loop`'s `dw_lobby_quiet` event (an event of its own, not a handler note), logged once per quiet spell.
pub fn quiet_event(idle: f64, bap_open: u64) -> Note {
    Note::new("dw_lobby_quiet").with("idle", idle).with("bap_links_open", bap_open).with(
        "hint",
        "the console sent nothing on its lobby link (its keepalive comes every 40 s); kept open while its BAP links are \
         (caterpillar, R139-promo)",
    )
}

/// server.py's `dw_lobby_resumed` event: data after a logged quiet spell.
pub fn resumed_event(after_idle: f64) -> Note {
    Note::new("dw_lobby_resumed").with("after_idle", after_idle)
}

/// Both lobby handlers take a link only when its first bytes are (a prefix of) `c8 00 00 00`; anything else falls through to
/// the default (silence) as the Python's handlers return None.
pub fn accepts(head: &[u8]) -> bool {
    !head.is_empty()
        && HELLO_MAGIC
            .to_le_bytes()
            .starts_with(&head[..head.len().min(4)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_rule() {
        assert_eq!(
            lobby_idle_action(500.0, 1, LOBBY_IDLE_TIMEOUT),
            IdleAction::Keep
        );
        assert_eq!(
            lobby_idle_action(500.0, 0, LOBBY_IDLE_TIMEOUT),
            IdleAction::Keep
        );
        assert_eq!(
            lobby_idle_action(21_600.0, 0, LOBBY_IDLE_TIMEOUT),
            IdleAction::Close
        );
        assert_eq!(
            lobby_idle_action(1e9, 2, LOBBY_IDLE_TIMEOUT),
            IdleAction::Keep
        );
    }

    #[test]
    fn accepts_hello_prefix() {
        assert!(accepts(b"\xc8\x00\x00\x00\x00\x00\x01\x00"));
        assert!(accepts(b"\xc8"));
        assert!(!accepts(b""));
        assert!(!accepts(b"\x01\x02"));
    }
}
