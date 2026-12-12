//! The client side of the fireteam invite broker inside the game server (XeniaDestiny/server/handlers/fireteam_broker.py).
//!
//! Plain HTTP/1.1 over TCP on the game server's private network, one request per connection (`Connection: close`). The token
//! is the broker's own: `<XUID16 upper-case>.<hex>` where hex = HMAC-SHA256(secret, "dre-broker-v1:" + XUID)[:16 bytes].
//! The broker's secret is a hex string in a file (the gateway reads the same file the server reads).

use std::net::SocketAddr;
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// The broker's HMAC label (fireteam_broker.py PREFIX).
pub const PREFIX: &[u8] = b"dre-broker-v1:";
/// The XINVITE_INFO size the title takes (fireteam_broker.py SIZE).
pub const INVITE_LEN: usize = 0x54;
/// Long-poll wait asked of the broker (the broker caps it at 55 s).
pub const WAIT_S: u64 = 50;

/// Where the broker is and the key it checks tokens with.
#[derive(Clone)]
pub struct BrokerCfg {
    pub addr: SocketAddr,
    pub secret: Vec<u8>,
}

impl std::fmt::Debug for BrokerCfg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BrokerCfg {{ addr: {}, secret: <{} bytes> }}", self.addr, self.secret.len())
    }
}

/// The 16-byte MAC of `xuid` as lower-case hex (32 digits).
pub fn mac_for(secret: &[u8], xuid: &str) -> String {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(secret).expect("HMAC takes any key length");
    m.update(PREFIX);
    m.update(xuid.to_ascii_uppercase().as_bytes());
    let full = m.finalize().into_bytes();
    hex(&full[..16])
}

/// The bearer token for `xuid`: `<XUID upper-case>.<mac>`.
pub fn token_for(secret: &[u8], xuid: &str) -> String {
    let x = xuid.to_ascii_uppercase();
    format!("{x}.{}", mac_for(secret, &x))
}

/// Parses the broker's secret file text: hex digits (the file may end with a newline), at least 16 bytes.
pub fn parse_secret(text: &str) -> Result<Vec<u8>, String> {
    let t = text.trim();
    if t.len() < 32 || t.len() % 2 != 0 || !t.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("the broker secret must be at least 32 hex digits (an even count)".into());
    }
    Ok((0..t.len()).step_by(2).map(|i| u8::from_str_radix(&t[i..i + 2], 16).unwrap()).collect())
}

pub fn hex(b: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for &x in b {
        s.push(D[(x >> 4) as usize] as char);
        s.push(D[(x & 15) as usize] as char);
    }
    s
}

/// A parsed HTTP response (the whole reply, read to the end of the connection).
#[derive(Debug, PartialEq)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Parses an HTTP/1.x reply. The body is cut to Content-Length when the reply has one, else it is everything after the headers.
pub fn parse_response(raw: &[u8]) -> Result<Response, String> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or("no end of headers")?;
    let head = std::str::from_utf8(&raw[..end]).map_err(|_| "headers are not text")?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or("empty reply")?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(format!("not an HTTP/1 reply: {status_line:?}"));
    }
    let status: u16 = parts.next().unwrap_or("").parse().map_err(|_| format!("bad status line {status_line:?}"))?;
    let mut len: Option<usize> = None;
    for h in lines {
        if let Some((k, v)) = h.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                len = Some(v.trim().parse().map_err(|_| "bad Content-Length")?);
            }
        }
    }
    let rest = &raw[end + 4..];
    let body = match len {
        Some(n) if n <= rest.len() => rest[..n].to_vec(),
        Some(_) => return Err("the reply is shorter than its Content-Length".into()),
        None => rest.to_vec(),
    };
    Ok(Response { status, body })
}

/// One request: connect, send, read the reply to its end. `timeout` covers the whole exchange.
pub async fn request(addr: SocketAddr, method: &str, path: &str, bearer: Option<&str>, body: Option<&[u8]>, timeout: Duration) -> Result<Response, String> {
    let exchange = async {
        let mut s = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr))
            .await
            .map_err(|_| "connect timed out".to_string())?
            .map_err(|e| format!("connect: {e}"))?;
        let _ = s.set_nodelay(true);
        let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: application/json\r\n");
        if let Some(t) = bearer {
            head.push_str(&format!("Authorization: Bearer {t}\r\n"));
        }
        let body = body.unwrap_or(&[]);
        if !body.is_empty() || method == "POST" {
            head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body.len()));
        }
        head.push_str("\r\n");
        s.write_all(head.as_bytes()).await.map_err(|e| format!("send: {e}"))?;
        s.write_all(body).await.map_err(|e| format!("send: {e}"))?;
        let mut raw = Vec::new();
        s.read_to_end(&mut raw).await.map_err(|e| format!("read: {e}"))?;
        parse_response(&raw)
    };
    tokio::time::timeout(timeout, exchange).await.map_err(|_| "the broker did not answer in time".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc4231_case_1() {
        // RFC 4231 test case 1: key = 0x0b * 20, data = "Hi There"
        let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(&[0x0b; 20]).unwrap();
        m.update(b"Hi There");
        assert_eq!(hex(&m.finalize().into_bytes()), "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");
    }

    #[test]
    fn token_matches_the_broker() {
        // the same bytes as fireteam_broker.make_token(bytes.fromhex(SECRET), "0009f10000000001") (python 3, run 2026-10-16)
        let secret = parse_secret("00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff").unwrap();
        assert_eq!(token_for(&secret, "0009f10000000001"), "0009F10000000001.3aa84dc324bbc8d8f181c6afb75bee85");
        // lower-case input, upper-case token; a different XUID is a different MAC
        assert_ne!(mac_for(&secret, "0009F10000000002"), mac_for(&secret, "0009F10000000001"));
    }

    #[test]
    fn secret_file_text() {
        assert!(parse_secret("abcd").is_err());
        assert!(parse_secret("zz11223344556677889900aabbccddee").is_err());
        assert_eq!(parse_secret("0011223344556677889900aabbccddee\n").unwrap().len(), 16);
    }

    #[test]
    fn parses_broker_replies() {
        let ok = parse_response(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}").unwrap();
        assert_eq!(ok, Response { status: 200, body: b"{}".to_vec() });
        // 204 with no body (the broker's wait ran out)
        let none = parse_response(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nCache-Control: no-store\r\n\r\n").unwrap();
        assert_eq!((none.status, none.body.len()), (204, 0));
        // a refusal carries JSON with a reason
        let refused = parse_response(b"HTTP/1.1 409 Conflict\r\ncontent-length: 14\r\n\r\n{\"reason\":\"x\"}\r\n").unwrap();
        assert_eq!(refused.status, 409);
        assert_eq!(refused.body, b"{\"reason\":\"x\"}");
        // no Content-Length: the body is the rest
        assert_eq!(parse_response(b"HTTP/1.0 200 OK\r\n\r\nabc").unwrap().body, b"abc");
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc").is_err());
        assert!(parse_response(b"SSH-2.0\r\n\r\n").is_err());
        assert!(parse_response(b"HTTP/1.1 200 OK").is_err());
    }
}
