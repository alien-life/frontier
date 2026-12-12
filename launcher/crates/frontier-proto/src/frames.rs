//! Control frames, stream targets and datagrams.

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::manifest::Manifest;

/// Largest control frame accepted (the welcome carries the manifest with its patch files inline).
pub const MAX_FRAME: usize = 4 << 20;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Control {
    /// launcher -> gateway, first frame of the control stream.
    Hello { proto: u32, launcher_version: String, ticket: String },
    /// gateway -> launcher: the session.
    Welcome(Box<Welcome>),
    /// gateway -> launcher: refused (bad ticket, world asleep, launcher too old ...). The connection closes after it.
    Error { code: String, message: String },
    /// gateway -> launcher: a line for the status panel.
    Notice { text: String },
    /// gateway -> launcher: a fireteam invite (the 0x54-byte XINVITE_INFO, hex). `host` is the inviter's gamertag when the
    /// gateway can name it (the inviter is a console signed in on this gateway).
    Invite {
        xinvite_hex: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<String>,
    },
    /// launcher -> gateway: the invite was written for Xenia (`ok`) or refused (`detail` says why). The gateway acks the broker.
    InviteAck { ok: bool, detail: String },
    /// either side: keep-alive / round-trip probe.
    Ping { n: u64 },
    Pong { n: u64 },
    /// either side: closing.
    Bye { reason: String },
    /// CR (report.rs): launcher -> gateway, first frame of a crash-report connection (instead of `Hello`). `size` bytes of the
    /// zstd bundle follow once the gateway answers `ReportGo`; `sha256` is their digest (hex).
    ReportHello { proto: u32, launcher_version: String, ticket: String, info: crate::report::ReportInfo, size: u64, sha256: String },
    /// CR: gateway -> launcher: send the bundle now (at most `max_bytes`).
    ReportGo { max_bytes: u64 },
    /// CR: gateway -> launcher: the report is stored under `id`.
    ReportStored { id: String },
    /// VG (version.rs, NOTES_VG): launcher -> gateway, the first and only frame of a short check connection, no ticket: may this
    /// launcher version play? A gateway from before the gate refuses it as `Error { code: "proto" }` (read: no gate known).
    VersionCheck { launcher_version: String },
    /// VG: gateway -> launcher, the answer to `VersionCheck`. `ok` false = out of date: `min` is the oldest launcher allowed, `url`
    /// the download page, `message` the text the launcher shows. The connection closes after it.
    VersionStatus {
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default)]
        message: String,
    },
}

/// VG: `Error.code` of a Hello the version gate refused. Launchers from before the gate show the Error's message as text.
pub const LAUNCHER_OUTDATED: &str = "launcher_outdated";

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Welcome {
    pub xuid: String,
    pub gamertag: String,
    /// The console's virtual address (XNADDR IP), "10.99.x.y".
    pub vip: String,
    pub peer_cidr: String,
    pub manifest: Manifest,
}

/// Writes one control frame.
pub async fn write_control<W: AsyncWrite + Unpin>(w: &mut W, c: &Control) -> std::io::Result<()> {
    let body = serde_json::to_vec(c).map_err(std::io::Error::other)?;
    if body.len() > MAX_FRAME {
        return Err(std::io::Error::other("control frame too large"));
    }
    let mut buf = Vec::with_capacity(4 + body.len());
    buf.extend_from_slice(&(body.len() as u32).to_be_bytes());
    buf.extend_from_slice(&body);
    w.write_all(&buf).await?;
    w.flush().await
}

/// Reads one control frame; `Ok(None)` at a clean end of stream.
pub async fn read_control<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Option<Control>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let n = u32::from_be_bytes(len) as usize;
    if n > MAX_FRAME {
        return Err(std::io::Error::other("control frame too large"));
    }
    let mut body = vec![0u8; n];
    r.read_exact(&mut body).await?;
    serde_json::from_slice(&body).map(Some).map_err(std::io::Error::other)
}

/// The first byte of a data stream: which loopback service of the game server it reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Target {
    /// The funnel's TCP port (18080): Xenia's SRE1 connections.
    Funnel = 1,
    /// The notice hub (18090): Xenia's instance notices, beacons, the Ghost light.
    Notice = 2,
    /// A UNI-directional stream (either side opens one) carrying datagrams too large for a QUIC datagram
    /// (`Connection::max_datagram_size`): frames of `u16 BE length | Datagram::encode()`, handled exactly like datagrams.
    Datagrams = 3,
}

impl Target {
    pub fn from_byte(b: u8) -> Option<Target> {
        match b {
            1 => Some(Target::Funnel),
            2 => Some(Target::Notice),
            3 => Some(Target::Datagrams),
            _ => None,
        }
    }
}

/// Largest datagram a `Target::Datagrams` frame carries.
pub const MAX_STREAM_DATAGRAM: usize = 65535;

/// Writes one `Target::Datagrams` frame.
pub async fn write_stream_datagram<W: AsyncWrite + Unpin>(w: &mut W, encoded: &[u8]) -> std::io::Result<()> {
    if encoded.len() > MAX_STREAM_DATAGRAM {
        return Err(std::io::Error::other("datagram too large"));
    }
    let mut buf = Vec::with_capacity(2 + encoded.len());
    buf.extend_from_slice(&(encoded.len() as u16).to_be_bytes());
    buf.extend_from_slice(encoded);
    w.write_all(&buf).await
}

/// Reads one `Target::Datagrams` frame; `Ok(None)` at the end of the stream.
pub async fn read_stream_datagram<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 2];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let mut body = vec![0u8; u16::from_be_bytes(len) as usize];
    r.read_exact(&mut body).await?;
    Ok(Some(body))
}

pub const DG_SERVER: u8 = 0x01;
pub const DG_PEER: u8 = 0x02;

/// A QUIC datagram of protocol v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Datagram<'a> {
    /// `01 | host_port u16 | SRU1 datagram`: what Xenia's host socket on `host_port` sent to the stub (launcher -> gateway),
    /// or the game server's reply for that socket (gateway -> launcher).
    Server { host_port: u16, data: &'a [u8] },
    /// `02 | vip u32 | port_a u16 | port_b u16 | payload`. Launcher -> gateway: vip = destination, port_a = destination guest
    /// port, port_b = source guest port. Gateway -> launcher: vip = source, port_a = source guest port, port_b = destination
    /// guest port.
    Peer { vip: u32, port_a: u16, port_b: u16, data: &'a [u8] },
}

impl<'a> Datagram<'a> {
    pub fn encode(&self) -> Vec<u8> {
        match *self {
            Datagram::Server { host_port, data } => {
                let mut v = Vec::with_capacity(3 + data.len());
                v.push(DG_SERVER);
                v.extend_from_slice(&host_port.to_be_bytes());
                v.extend_from_slice(data);
                v
            }
            Datagram::Peer { vip, port_a, port_b, data } => {
                let mut v = Vec::with_capacity(9 + data.len());
                v.push(DG_PEER);
                v.extend_from_slice(&vip.to_be_bytes());
                v.extend_from_slice(&port_a.to_be_bytes());
                v.extend_from_slice(&port_b.to_be_bytes());
                v.extend_from_slice(data);
                v
            }
        }
    }

    pub fn decode(b: &'a [u8]) -> Option<Datagram<'a>> {
        match *b.first()? {
            DG_SERVER if b.len() >= 3 => Some(Datagram::Server { host_port: u16::from_be_bytes([b[1], b[2]]), data: &b[3..] }),
            DG_PEER if b.len() >= 9 => Some(Datagram::Peer {
                vip: u32::from_be_bytes([b[1], b[2], b[3], b[4]]),
                port_a: u16::from_be_bytes([b[5], b[6]]),
                port_b: u16::from_be_bytes([b[7], b[8]]),
                data: &b[9..],
            }),
            _ => None,
        }
    }
}

/// The funnel's UDP framing (destiny_re/server/sre_server/wire.py): "SRU1" | ipv4[4] | port[2, BE] | sock id[2, BE] |
/// hostlen[1] | host | payload.
pub mod sru1 {
    pub const MAGIC: &[u8; 4] = b"SRU1";
    pub const FIXED: usize = 13;

    pub struct Header<'a> {
        pub ip: u32,
        pub port: u16,
        pub sock_id: u16,
        pub host: &'a [u8],
        pub payload: &'a [u8],
    }

    pub fn decap(b: &[u8]) -> Option<Header<'_>> {
        if b.len() < FIXED || &b[..4] != MAGIC {
            return None;
        }
        let hl = b[12] as usize;
        if FIXED + hl > b.len() {
            return None;
        }
        Some(Header {
            ip: u32::from_be_bytes([b[4], b[5], b[6], b[7]]),
            port: u16::from_be_bytes([b[8], b[9]]),
            sock_id: u16::from_be_bytes([b[10], b[11]]),
            host: &b[13..13 + hl],
            payload: &b[13 + hl..],
        })
    }

    pub fn encap(ip: u32, port: u16, sock_id: u16, payload: &[u8]) -> Vec<u8> {
        let mut v = Vec::with_capacity(FIXED + payload.len());
        v.extend_from_slice(MAGIC);
        v.extend_from_slice(&ip.to_be_bytes());
        v.extend_from_slice(&port.to_be_bytes());
        v.extend_from_slice(&sock_id.to_be_bytes());
        v.push(0);
        v.extend_from_slice(payload);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datagrams_round_trip() {
        let d = Datagram::Server { host_port: 40123, data: b"SRU1xyz" };
        assert_eq!(Datagram::decode(&d.encode()), Some(d));
        let p = Datagram::Peer { vip: 0x0A63_0002, port_a: 1000, port_b: 1001, data: b"\x01\x02" };
        assert_eq!(Datagram::decode(&p.encode()), Some(p));
        assert_eq!(Datagram::decode(&[0x02, 1, 2]), None);
        assert_eq!(Datagram::decode(&[0x07, 0, 0, 0]), None);
    }

    #[test]
    fn sru1_round_trip() {
        let v = sru1::encap(0x0A63_0003, 3074, 7, b"XDRQOS02");
        let h = sru1::decap(&v).unwrap();
        assert_eq!((h.ip, h.port, h.sock_id, h.host.len(), h.payload), (0x0A63_0003, 3074, 7, 0, &b"XDRQOS02"[..]));
        // a header with a host name (as Xenia sends for named servers)
        let mut w = b"SRU1\xc6\x12\x00\x01\x00\x50\x00\x01\x03abc".to_vec();
        w.extend_from_slice(b"GET");
        let h = sru1::decap(&w).unwrap();
        assert_eq!((h.ip, h.port, h.host, h.payload), (0xC612_0001, 80, &b"abc"[..], &b"GET"[..]));
        assert!(sru1::decap(b"SRU1\x00").is_none());
    }

    #[tokio::test]
    async fn stream_datagrams_round_trip() {
        let d = Datagram::Peer { vip: 0x0A63_0002, port_a: 1000, port_b: 1000, data: &[9u8; 3000] }.encode();
        let mut buf = Vec::new();
        write_stream_datagram(&mut buf, &d).await.unwrap();
        write_stream_datagram(&mut buf, b"\x01\x00\x01").await.unwrap();
        let mut r = &buf[..];
        assert_eq!(read_stream_datagram(&mut r).await.unwrap(), Some(d));
        assert_eq!(read_stream_datagram(&mut r).await.unwrap().unwrap().len(), 3);
        assert_eq!(read_stream_datagram(&mut r).await.unwrap(), None);
    }

    #[tokio::test]
    async fn invite_frames_round_trip() {
        let frames = [
            Control::Invite { xinvite_hex: "00ff".into(), host: Some("Guardian".into()) },
            Control::Invite { xinvite_hex: "00ff".into(), host: None },
            Control::InviteAck { ok: true, detail: "written".into() },
        ];
        let mut buf = Vec::new();
        for c in &frames {
            write_control(&mut buf, c).await.unwrap();
        }
        let mut r = &buf[..];
        for c in &frames {
            assert_eq!(read_control(&mut r).await.unwrap().as_ref(), Some(c));
        }
        // an older launcher's frame (no host field) still reads
        let old = br#"{"t":"invite","xinvite_hex":"00ff"}"#;
        let mut wire = (old.len() as u32).to_be_bytes().to_vec();
        wire.extend_from_slice(old);
        assert_eq!(read_control(&mut &wire[..]).await.unwrap(), Some(Control::Invite { xinvite_hex: "00ff".into(), host: None }));
    }

    #[tokio::test]
    async fn control_frames_round_trip() {
        let c = Control::Hello { proto: 1, launcher_version: "0.1.0".into(), ticket: "ft1.a.b".into() };
        let mut buf = Vec::new();
        write_control(&mut buf, &c).await.unwrap();
        let mut r = &buf[..];
        assert_eq!(read_control(&mut r).await.unwrap(), Some(c));
        assert_eq!(read_control(&mut r).await.unwrap(), None);
    }
}
