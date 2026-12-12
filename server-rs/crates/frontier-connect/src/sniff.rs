//! Which protocol a new stream speaks, from its first bytes (destiny_re/server/sre_server/server.py `_tcp_conn` step 2,
//! `_stream`, `_is_bap`; `tlsutil.py` `looks_like_tls`).
//!
//! The order is the Python's: the SRX1 line and the SRE1 preamble are taken off first ([`crate::srx1`]), then
//! 1. TLS (a ClientHello record or an SSLv2-compatible hello),
//! 2. HTTP (the first bytes start with one of [`HTTP_METHODS`]),
//! 3. BAP when the preamble's port is a BAP port (7500), or (`bap_sniff`) the first 6 bytes are a plausible BAP header,
//! 4. anything else is raw (the Demonware lobby on ports 1020 / 1021 / 3074, [`crate::lobby`]).
//!
//! Timing, which the caller owns (the Python's values, `__main__.py` DEFAULT_CONFIG):
//! * no byte within `sniff_timeout` (2 s): the client is silent; the Python fires the raw "connect" event (a server-first
//!   banner, unused by the game) and keeps waiting up to `idle_timeout` (300 s).
//! * [`Sniff::NeedMore`] with some bytes: wait for more, at most the Python's settle time (0.3 s), then call [`sniff`] again
//!   with `settled = true`, which always decides.
//!
//! One deliberate difference: the Python decided HTTP on its first `recv`, so a first segment holding only `"GE"` went to
//! the raw path; here a strict prefix of a method waits for more (up to the settle time). The emulator sends a request in one
//! write; no prod log shows a split method (INFERRED from the 0 `bap_desync` / `unmatched` raw HTTP lines, NOTES_W1).

/// server.py HTTP_METHODS.
pub const HTTP_METHODS: [&[u8]; 9] = [
    b"GET ",
    b"POST ",
    b"PUT ",
    b"HEAD ",
    b"DELETE ",
    b"OPTIONS ",
    b"PATCH ",
    b"CONNECT ",
    b"TRACE ",
];

/// The Python's default BAP port list (`bap.ports`).
pub const DEFAULT_BAP_PORTS: [u16; 1] = [7500];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sniff {
    /// Not decidable yet: wait for more bytes (or the settle time, then call again with `settled = true`).
    NeedMore,
    Http,
    Tls,
    Bap,
    Raw,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SniffConfig {
    /// original destination ports (the SRE1 preamble's) always parsed as BAP (`bap.ports`, default [7500])
    pub bap_ports: Vec<u16>,
    /// also treat any stream starting `01 {00,01,02} <u32be length>` as BAP (`bap.sniff`, default true)
    pub bap_sniff: bool,
}

impl Default for SniffConfig {
    fn default() -> Self {
        Self {
            bap_ports: DEFAULT_BAP_PORTS.to_vec(),
            bap_sniff: true,
        }
    }
}

/// Decides the protocol of a stream from its first bytes. `orig_port` is the SRE1 preamble's port (or the listener's own
/// port without a preamble); `settled` = the caller waited the settle time and has no more bytes: decide now.
pub fn sniff(head: &[u8], orig_port: u16, cfg: &SniffConfig, settled: bool) -> Sniff {
    if head.is_empty() {
        return Sniff::NeedMore;
    }
    // server.py: "A TLS verdict needs 5 bytes; give a slow first segment a moment to complete"
    if head.len() < 5 && !settled {
        return Sniff::NeedMore;
    }
    if looks_like_tls(head) {
        return Sniff::Tls;
    }
    let first8 = &head[..head.len().min(8)];
    if HTTP_METHODS.iter().any(|m| first8.starts_with(m)) {
        return Sniff::Http;
    }
    if !settled
        && HTTP_METHODS
            .iter()
            .any(|m| m.len() > first8.len() && m.starts_with(first8))
    {
        return Sniff::NeedMore;
    }
    if cfg.bap_ports.contains(&orig_port) {
        return Sniff::Bap;
    }
    if cfg.bap_sniff {
        if head.len() < 6 && !settled {
            return Sniff::NeedMore;
        }
        if crate::bap::looks_like_bap(&head[..head.len().min(6)]) {
            return Sniff::Bap;
        }
    }
    Sniff::Raw
}

/// tlsutil.py `looks_like_tls`: true when the first bytes can only be a TLS / SSL ClientHello.
pub fn looks_like_tls(buf: &[u8]) -> bool {
    if buf.len() >= 3 && buf[0] == 0x16 && buf[1] == 0x03 && buf[2] <= 0x04 {
        return true;
    }
    // SSLv2-compatible hello: 2-byte length with the top bit set, msg type 1, then a version
    buf.len() >= 5
        && buf[0] & 0x80 != 0
        && buf[2] == 0x01
        && matches!(
            (buf[3], buf[4]),
            (0x03, 0x00) | (0x03, 0x01) | (0x03, 0x02) | (0x03, 0x03) | (0x00, 0x02)
        )
}

/// tlsutil.py `hello_record_length`: total bytes of the first record, or `None` if more header bytes are needed.
pub fn hello_record_length(buf: &[u8]) -> Option<usize> {
    if buf.len() < 5 {
        return None;
    }
    if buf[0] == 0x16 {
        return Some(5 + u16::from_be_bytes([buf[3], buf[4]]) as usize);
    }
    Some(2 + (((buf[0] as usize) & 0x7F) << 8 | buf[1] as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(head: &[u8], port: u16, settled: bool) -> Sniff {
        sniff(head, port, &SniffConfig::default(), settled)
    }

    #[test]
    fn decisions() {
        assert_eq!(
            s(b"POST /SignOn?platform=xenon HTTP/1.1\r\n", 443, false),
            Sniff::Http
        );
        assert_eq!(
            s(b"GET /content_manifest/manifest_en.pb HTTP/1.1", 80, false),
            Sniff::Http
        );
        assert_eq!(s(b"\x16\x03\x01\x00\x10", 443, false), Sniff::Tls);
        assert_eq!(s(b"\x80\x2e\x01\x03\x01", 443, false), Sniff::Tls);
        // BAP: the port decides, or the header looks right
        assert_eq!(
            s(b"\x01\x02\x00\x00\x00\x2a\x00\x19", 7500, false),
            Sniff::Bap
        );
        assert_eq!(
            s(b"\x01\x02\x00\x00\x00\x2a\x00\x19", 7777, false),
            Sniff::Bap
        );
        assert_eq!(s(b"\x09\x09\x09\x09\x09\x09", 7500, false), Sniff::Bap);
        assert_eq!(s(b"\x01\x02\x00\x00\x00\x02", 7777, false), Sniff::Raw); // length < 6
                                                                             // the 360 lobby's client header
        assert_eq!(
            s(b"\xc8\x00\x00\x00\x00\x00\x01\x00", 1020, false),
            Sniff::Raw
        );
        // partial input
        assert_eq!(s(b"", 80, false), Sniff::NeedMore);
        assert_eq!(s(b"GE", 80, false), Sniff::NeedMore);
        assert_eq!(s(b"GE", 80, true), Sniff::Raw);
        assert_eq!(s(b"OPTION", 80, false), Sniff::NeedMore);
        assert_eq!(s(b"\x01\x02\x00\x00\x00", 7777, false), Sniff::NeedMore);
        assert_eq!(s(b"\x01\x02\x00\x00\x00", 7777, true), Sniff::Raw);
        let no_sniff = SniffConfig {
            bap_ports: vec![],
            bap_sniff: false,
        };
        assert_eq!(
            sniff(b"\x01\x02\x00\x00\x00\x2a", 7500, &no_sniff, false),
            Sniff::Raw
        );
    }

    #[test]
    fn tls_record_length() {
        assert_eq!(hello_record_length(b"\x16\x03\x01\x02\x00"), Some(5 + 512));
        assert_eq!(hello_record_length(b"\x80\x2e\x01\x03\x01"), Some(2 + 0x2e));
        assert_eq!(hello_record_length(b"\x16\x03"), None);
    }
}
