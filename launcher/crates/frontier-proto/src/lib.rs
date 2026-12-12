//! THE FRONTIER edge protocol v1 (XeniaDestiny/research/release/PLAN_LAUNCHER.md section 3), shared by the launcher and the
//! gateway: control frames (u32 big-endian length + JSON), data-stream targets, datagram layouts, the session manifest and the
//! website's Ed25519 game tickets.

pub mod frames;
pub mod manifest;
#[cfg(feature = "pin")]
pub mod pin;
pub mod report;
pub mod ticket;
pub mod version;

/// QUIC ALPN of protocol v1.
pub const ALPN: &[u8] = b"frontier/1";
/// Protocol version the `hello` frame carries.
pub const PROTO: u32 = 1;
/// The virtual network the consoles' XNADDRs live in (one address per account, assigned by the website).
pub const PEER_CIDR: &str = "10.99.0.0/16";

/// Parses "a.b.c.d" into a host-order u32.
pub fn parse_ipv4(s: &str) -> Option<u32> {
    let mut out = 0u32;
    let mut n = 0;
    for part in s.split('.') {
        let v: u8 = part.parse().ok()?;
        out = (out << 8) | u32::from(v);
        n += 1;
    }
    (n == 4).then_some(out)
}

/// Formats a host-order u32 as "a.b.c.d".
pub fn ipv4_string(ip: u32) -> String {
    format!("{}.{}.{}.{}", ip >> 24, (ip >> 16) & 0xff, (ip >> 8) & 0xff, ip & 0xff)
}

/// True for an address inside 10.99.0.0/16.
pub fn is_virtual(ip: u32) -> bool {
    ip >> 16 == 0x0A63
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4_round_trip() {
        assert_eq!(parse_ipv4("10.99.0.2"), Some(0x0A63_0002));
        assert_eq!(ipv4_string(0x0A63_0102), "10.99.1.2");
        assert!(is_virtual(0x0A63_FFFE) && !is_virtual(0x0A62_0001));
        assert_eq!(parse_ipv4("10.99.0"), None);
        assert_eq!(parse_ipv4("10.99.0.256"), None);
    }
}
