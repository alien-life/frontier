//! The lines in front of a stream's game bytes (destiny_re/server/sre_server/wire.py).
//!
//! * `SRX1 XUID <16 hex digits>\n`: the gateway names the player its ticket signed in, on every stream it opens to the server
//!   (frontier-gateway conn.rs `identity_line`; SECURITY_AUDIT B1). The server believes it only from the gateway's address
//!   (`identity_from`, a policy of frontier-server) and, with `identity_required`, refuses a stream without it.
//! * `SRE1 TCP <ipv4> <port> <host|-> <socket id>\n`: the emulator's funnel preamble (where the game wanted to connect). It comes
//!   after the SRX1 line. Its port decides the routing of raw and BAP streams (lobby ports 1020 / 1021 / 3074, BAP port 7500).

use std::fmt;
use std::net::Ipv4Addr;

pub const IDENTITY_MAGIC: &[u8] = b"SRX1 ";
/// A longer line without its newline is malformed (wire.py MAX_IDENTITY).
pub const MAX_IDENTITY: usize = 64;
pub const PREAMBLE_MAGIC: &[u8] = b"SRE1 ";
/// A longer preamble without its newline is not a preamble (wire.py MAX_PREAMBLE).
pub const MAX_PREAMBLE: usize = 400;

/// A player's XUID (the 360 id; 16 hex digits on the wire and in the state files).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Xuid(pub u64);

impl Xuid {
    /// 16 upper-case hex digits, the form the Python keeps (`str(identity).upper()`).
    pub fn to_hex(self) -> String {
        format!("{:016X}", self.0)
    }

    /// The 360 platform id of a XUID: its 8 bytes padded with zeros to 36 (FINDINGS X77; wire.py `xuid_platform_id`).
    pub fn platform_id(self) -> [u8; 36] {
        let mut out = [0u8; 36];
        out[..8].copy_from_slice(&self.0.to_be_bytes());
        out
    }

    /// Parses 16 hex digits (either case).
    pub fn parse(text: &str) -> Option<Xuid> {
        if text.len() != 16 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u64::from_str_radix(text, 16).ok().map(Xuid)
    }
}

impl fmt::Display for Xuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016X}", self.0)
    }
}

/// What the first bytes of a stream say about an identity line (wire.py `parse_identity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Srx1 {
    /// A proper prefix of an identity line: read more (the Python waits up to `sniff_timeout`, then refuses the stream as
    /// "a malformed identity line").
    NeedMore,
    /// The line; `consumed` bytes (the line and its newline) belong to it and go no further.
    Identity { xuid: Xuid, consumed: usize },
    /// The stream does not start with `SRX1 `.
    NotSrx1,
    /// An `SRX1 ` line that does not parse: the stream is refused.
    Malformed,
}

/// wire.py `parse_identity`. An empty buffer is `NeedMore` (as in the Python: an empty prefix matches).
pub fn parse_srx1(buf: &[u8]) -> Srx1 {
    let n = buf.len().min(IDENTITY_MAGIC.len());
    if buf[..n] != IDENTITY_MAGIC[..n] {
        return Srx1::NotSrx1;
    }
    let Some(nl) = buf.iter().position(|&b| b == b'\n') else {
        return if buf.len() >= MAX_IDENTITY {
            Srx1::Malformed
        } else {
            Srx1::NeedMore
        };
    };
    let line = &buf[..nl];
    if !line.is_ascii() {
        return Srx1::Malformed;
    }
    let parts: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
    if parts.len() != 3 || parts[1] != b"XUID" {
        return Srx1::Malformed;
    }
    let digits = parts[2];
    // the Python upper-cases then checks for 16 characters of 0-9A-F: either case is accepted
    if digits.len() != 16 || !digits.iter().all(|b| b.is_ascii_hexdigit()) {
        return Srx1::Malformed;
    }
    match std::str::from_utf8(digits).ok().and_then(Xuid::parse) {
        Some(xuid) => Srx1::Identity {
            xuid,
            consumed: nl + 1,
        },
        None => Srx1::Malformed,
    }
}

/// The gateway's line for `xuid` (wire.py `make_identity`; frontier-gateway `identity_line`).
pub fn identity_line(xuid: Xuid) -> Vec<u8> {
    format!("SRX1 XUID {}\n", xuid.to_hex()).into_bytes()
}

/// The emulator's funnel preamble (wire.py `Preamble`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preamble {
    /// where the game wanted to connect
    pub ip: Ipv4Addr,
    pub port: u16,
    /// the hostname the game resolved ("" for `-`)
    pub host: String,
    /// the lv2 / Xenia socket id as the emulator wrote it: SIGNED (xdr_net.cc `tcp_preamble(int sock_id)`; prod 2026-10-24
    /// logged -134217216 for a lobby link, -134217140 for a BAP gateway link), kept as the Python's `int()` keeps it
    pub sock_id: i64,
    /// bytes of the line and its newline
    pub consumed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreambleParse {
    NeedMore,
    Preamble(Preamble),
    /// not a preamble: the bytes are the game's (the Python then keeps the listener's own address and port)
    NotPreamble,
}

/// wire.py `parse_tcp_preamble`. Differences (unreachable from the emulator, which writes `make_tcp_preamble`'s form): the port
/// must be plain decimal digits in range and the socket id decimal digits with an optional leading '-' (Xenia writes a C `int`,
/// negative on real consoles: frontier-replay gate, NOTES_V3) within the i32 / u32 range (Python's `int()` also took `+5`, `5_0`,
/// any size and ports above 65535), and the address must be a dotted quad (`inet_aton` also took `127.1`).
pub fn parse_preamble(buf: &[u8]) -> PreambleParse {
    let n = buf.len().min(PREAMBLE_MAGIC.len());
    if buf[..n] != PREAMBLE_MAGIC[..n] {
        return PreambleParse::NotPreamble;
    }
    let Some(nl) = buf.iter().position(|&b| b == b'\n') else {
        return if buf.len() >= MAX_PREAMBLE {
            PreambleParse::NotPreamble
        } else {
            PreambleParse::NeedMore
        };
    };
    let Ok(line) = std::str::from_utf8(&buf[..nl]) else {
        return PreambleParse::NotPreamble;
    };
    if !line.is_ascii() {
        return PreambleParse::NotPreamble;
    }
    let parts: Vec<&str> = line.split(' ').collect();
    if parts.len() != 6 || parts[1] != "TCP" {
        return PreambleParse::NotPreamble;
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let signed_digits = |s: &str| digits(s.strip_prefix('-').unwrap_or(s));
    let (Ok(ip), true, true) = (
        parts[2].parse::<Ipv4Addr>(),
        digits(parts[3]),
        signed_digits(parts[5]),
    ) else {
        return PreambleParse::NotPreamble;
    };
    let (Ok(port), Ok(sock_id)) = (parts[3].parse::<u16>(), parts[5].parse::<i64>()) else {
        return PreambleParse::NotPreamble;
    };
    if !(i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(&sock_id) {
        return PreambleParse::NotPreamble;
    }
    let host = if parts[4] == "-" {
        String::new()
    } else {
        parts[4].to_string()
    };
    PreambleParse::Preamble(Preamble {
        ip,
        port,
        host,
        sock_id,
        consumed: nl + 1,
    })
}

/// wire.py `make_tcp_preamble`.
pub fn preamble_line(ip: Ipv4Addr, port: u16, host: &str, sock_id: impl Into<i64>) -> Vec<u8> {
    let sock_id: i64 = sock_id.into();
    format!(
        "SRE1 TCP {ip} {port} {} {sock_id}\n",
        if host.is_empty() { "-" } else { host }
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_lines() {
        let line = b"SRX1 XUID 0009f10000000002\nrest";
        assert_eq!(
            parse_srx1(line),
            Srx1::Identity {
                xuid: Xuid(0x0009F10000000002),
                consumed: 27
            }
        );
        assert_eq!(
            identity_line(Xuid(0x0009F10000000002)),
            b"SRX1 XUID 0009F10000000002\n"
        );
        assert_eq!(parse_srx1(b""), Srx1::NeedMore);
        assert_eq!(parse_srx1(b"SRX"), Srx1::NeedMore);
        assert_eq!(parse_srx1(b"SRX1 XUID 0009"), Srx1::NeedMore);
        assert_eq!(parse_srx1(b"GET / HTTP/1.1\r\n"), Srx1::NotSrx1);
        assert_eq!(parse_srx1(b"\x01\x02"), Srx1::NotSrx1);
        assert_eq!(parse_srx1(b"SRX1 XUID 0009F1000000000\n"), Srx1::Malformed);
        assert_eq!(parse_srx1(b"SRX1 XUID 0009F1000000000G\n"), Srx1::Malformed);
        assert_eq!(
            parse_srx1(b"SRX1 XUIDS 0009F10000000002\n"),
            Srx1::Malformed
        );
        assert_eq!(
            parse_srx1(b"SRX1 XUID 0009F10000000002 x\n"),
            Srx1::Malformed
        );
        assert_eq!(
            parse_srx1(&[b"SRX1 ".as_slice(), &[b'A'; 70]].concat()),
            Srx1::Malformed
        );
        assert_eq!(
            parse_srx1(b"SRX1 XUID 0009F1000000\xff002\n"),
            Srx1::Malformed
        );
    }

    #[test]
    fn platform_id_pads() {
        let p = Xuid(0x0009000000D35771).platform_id();
        assert_eq!(&p[..8], &[0x00, 0x09, 0, 0, 0, 0xD3, 0x57, 0x71]);
        assert!(p[8..].iter().all(|&b| b == 0));
    }

    #[test]
    fn preambles() {
        let line = preamble_line(
            Ipv4Addr::new(198, 18, 0, 1),
            443,
            "www6.signon.gravityshavings.net",
            7,
        );
        let PreambleParse::Preamble(p) = parse_preamble(&[line.as_slice(), b"POST"].concat())
        else {
            panic!()
        };
        assert_eq!(
            (p.port, p.host.as_str(), p.sock_id, p.consumed),
            (443, "www6.signon.gravityshavings.net", 7, line.len())
        );
        let PreambleParse::Preamble(p) = parse_preamble(b"SRE1 TCP 198.19.0.1 7500 - 0\n") else {
            panic!()
        };
        assert_eq!(p.host, "");
        // real consoles: Xenia writes a signed int (prod 2026-10-24 tcp_open sock_id -134217216 lobby, -134217140 BAP gateway)
        for id in [
            -134_217_216_i64,
            -134_217_140,
            i64::from(i32::MIN),
            i64::from(u32::MAX),
        ] {
            let line = preamble_line(Ipv4Addr::new(198, 19, 0, 1), 7500, "", id);
            let PreambleParse::Preamble(p) = parse_preamble(&line) else {
                panic!("{id}")
            };
            assert_eq!((p.sock_id, p.consumed), (id, line.len()));
        }
        for bad in [
            &b"SRE1 TCP 1.2.3.4 80 - -\n"[..],
            b"SRE1 TCP 1.2.3.4 80 - --5\n",
            b"SRE1 TCP 1.2.3.4 80 - -2147483649\n",
            b"SRE1 TCP 1.2.3.4 80 - 4294967296\n",
            b"SRE1 TCP 1.2.3.4 -80 - 5\n",
        ] {
            assert_eq!(
                parse_preamble(bad),
                PreambleParse::NotPreamble,
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        assert_eq!(
            parse_preamble(b"SRE1 TCP 1.2.3.4 80"),
            PreambleParse::NeedMore
        );
        assert_eq!(parse_preamble(b"SR"), PreambleParse::NeedMore);
        assert_eq!(parse_preamble(b"\x01\x02\x00"), PreambleParse::NotPreamble);
        assert_eq!(
            parse_preamble(b"SRE1 UDP 1.2.3.4 80 - 0\n"),
            PreambleParse::NotPreamble
        );
        assert_eq!(
            parse_preamble(b"SRE1 TCP 1.2.3 80 - 0\n"),
            PreambleParse::NotPreamble
        );
        assert_eq!(
            parse_preamble(b"SRE1 TCP 1.2.3.4 99999 - 0\n"),
            PreambleParse::NotPreamble
        );
        assert_eq!(
            parse_preamble(&[b"SRE1 ".as_slice(), &[b'A'; 400]].concat()),
            PreambleParse::NotPreamble
        );
    }
}
