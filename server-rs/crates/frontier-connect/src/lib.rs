//! Sans-IO protocols before the world (ARCHITECTURE.md section 4; owner W1).
//!
//! Everything a console says before and around the WorldServer and activity-host traffic, as plain state machines and
//! functions: bytes, events and the current time go in, bytes, events and log notes come out. No sockets, no async, no clock
//! reads, no randomness of its own ([`Entropy`] is an input), no panics on malformed input (an `Err`).
//!
//! | module | what | Python reference |
//! |---|---|---|
//! | [`srx1`] | the gateway's `SRX1 XUID <hex>` identity line, the emulator's `SRE1` preamble | `sre_server/wire.py` |
//! | [`sniff`] | which protocol a new stream speaks (HTTP, TLS, BAP, raw) | `sre_server/server.py` `_tcp_conn`, `_stream`, `_is_bap`; `tlsutil.py` |
//! | [`bap`] | BAP framing, the sign-in key exchange (0x19 / 0x1A), AES-128-GCM, the reply order, link helpers | `sre_server/bap.py`, `handlers/bap.py`, `handlers/bap_x360.py` |
//! | [`http`] | HTTP/1.1 request parser / response writer, sign-on, Demonware auth, content manifest | `server.py` `_http_loop`, `handlers/{signon,auth,manifest}.py`, `content_manifest.py`, the `_x360` overlays |
//! | [`settings`] | rule settings -> the configs above, with the handlers' DEFAULTS | the handlers' `DEFAULTS` / `SETTINGS` |
//! | [`lobby`] | the Demonware lobby: PS3 protocol 210 and the 360's plaintext LSG framing, the matchmaking directory, the idle rule | `handlers/lobby.py`, `XeniaDestiny/server/handlers/lobby_x360.py`, `server.py` `lobby_idle_action` |
//!
//! UDP (STUN, DNS) is not ported: nothing reaches the game server over UDP in the 360 deployment (NOTES_W1 W1-3).

#![forbid(unsafe_code)]

pub mod bap;
pub mod http;
pub mod lobby;
pub mod note;
pub mod pb;
pub mod settings;
pub mod sniff;
pub mod srx1;

pub use note::Note;

/// Randomness the protocols need (GCM keys and nonces, envelope IVs, lobby nonces and record IVs), handed in by the caller so the
/// state machines stay deterministic. frontier-server implements it over the OS generator; tests use [`FixedEntropy`].
pub trait Entropy {
    fn fill(&mut self, out: &mut [u8]);
}

/// Deterministic [`Entropy`] for tests and replays: a repeating byte pattern starting at `seed`, incremented per byte.
#[derive(Debug, Clone)]
pub struct FixedEntropy {
    next: u8,
}

impl FixedEntropy {
    pub fn new(seed: u8) -> Self {
        Self { next: seed }
    }
}

impl Entropy for FixedEntropy {
    fn fill(&mut self, out: &mut [u8]) {
        for b in out {
            *b = self.next;
            self.next = self.next.wrapping_add(1);
        }
    }
}

impl<F: FnMut(&mut [u8])> Entropy for F {
    fn fill(&mut self, out: &mut [u8]) {
        self(out)
    }
}

/// Lower-case hex of bytes (the Python's `bytes.hex()`), for log notes.
pub fn hex(data: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(data.len() * 2);
    for b in data {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    out
}

/// Bytes from hex, whitespace ignored (the Python's `bytes.fromhex("".join(text.split()))`). `None` when it is not hex.
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.len() % 2 != 0 {
        return None;
    }
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    clean
        .chunks(2)
        .map(|p| Some(val(p[0])? << 4 | val(p[1])?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        assert_eq!(hex(&[0, 0xAB, 0x10]), "00ab10");
        assert_eq!(unhex("00 AB\n10").unwrap(), vec![0, 0xAB, 0x10]);
        assert!(unhex("0g").is_none());
        assert!(unhex("abc").is_none());
    }

    #[test]
    fn fixed_entropy_counts() {
        let mut e = FixedEntropy::new(0xFE);
        let mut b = [0u8; 4];
        e.fill(&mut b);
        assert_eq!(b, [0xFE, 0xFF, 0, 1]);
    }
}
