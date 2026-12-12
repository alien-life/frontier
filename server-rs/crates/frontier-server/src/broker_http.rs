//! fireteam_broker.py `make_handler` / `serve` / `auto_binds` (X1, wave 3): the invite broker's HTTP routes for a friend's launcher,
//! on TCP 18360 of the loopback / private / tailnet addresses only (never a public one unless allow_any).
//!
//!   GET  /healthz                    -> "ok\n" (no token)
//!   GET  /v1/status                  -> Broker::status
//!   GET  /v1/invite[?wait=S&etag=E]  -> the long poll (wait up to 55 s; 204 on time-out), /v1/invite.bin = the 84 raw bytes
//!   POST /v1/ack {"etag", "state"}   -> Broker::ack
//!   POST /v1/invite_for {"target"}   -> Broker::request (the token's XUID invites)
//!   POST /v1/accept {"id"}           -> Broker::accept (the token's XUID accepts; the bytes come from GET /v1/invite)
//! Authorization: `Bearer <token>` (broker::check_token); 240 requests a minute per address (rate_ok). No access log (tokens).
//! The request parser is frontier-connect's HttpConn (keep-alive, Content-Length bodies; at most 2048 body bytes are read).

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use frontier_connect::http::{http_date, HttpConn, HttpEvent, HttpRequest, HttpResponse};
use serde_json::{json, Map, Value as J};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::broker::{check_bind, check_token, Broker};
use crate::broker_facts::now_s;

/// `local_addresses`: the IPv4 addresses of this namespace's interfaces (/proc/net/fib_trie "/32 host LOCAL"), loopback first.
pub fn local_addresses() -> Vec<IpAddr> {
    let mut out: Vec<IpAddr> = vec!["127.0.0.1".parse().unwrap_or(IpAddr::from([127, 0, 0, 1]))];
    if let Ok(t) = std::fs::read_to_string("/proc/net/fib_trie") {
        let mut last: Option<IpAddr> = None;
        for line in t.lines() {
            let l = line.trim_start_matches([' ', '|', '-', '+', '`']).trim();
            if let Ok(a) = l.parse::<IpAddr>() {
                last = Some(a);
            } else if l.contains("/32 host LOCAL") {
                if let Some(a) = last {
                    if !out.contains(&a) {
                        out.push(a);
                    }
                }
            }
        }
    }
    out.sort_by_key(|a| (!a.is_loopback(), a.to_string()));
    out
}

/// `auto_binds`: every local address check_bind accepts.
pub fn auto_binds() -> Vec<IpAddr> {
    local_addresses()
        .into_iter()
        .filter(|a| check_bind(*a, false))
        .collect()
}

/// `serve`: bind = "auto", one address or a list. -> the listeners' addresses. Refuses a public / unspecified address
/// unless allow_any. Port 0 picks a free port per address.
pub async fn serve(
    broker: Arc<Broker>,
    bind: &J,
    port: u16,
    allow_any: bool,
) -> Result<Vec<SocketAddr>, String> {
    let binds: Vec<IpAddr> = match bind {
        J::String(s) if s == "auto" => auto_binds(),
        J::String(s) => vec![s.parse().map_err(|e| format!("bind {s}: {e}"))?],
        J::Array(a) => a
            .iter()
            .filter_map(J::as_str)
            .map(|s| s.parse().map_err(|e| format!("bind {s}: {e}")))
            .collect::<Result<_, String>>()?,
        _ => auto_binds(),
    };
    for b in &binds {
        if !check_bind(*b, allow_any) {
            return Err(format!(
                "refusing to bind {b}: not a loopback / private / tailnet address (set allow_any to override)"
            ));
        }
    }
    let mut out = Vec::new();
    for b in binds {
        let l = TcpListener::bind((b, port))
            .await
            .map_err(|e| format!("{b}:{port}: {e}"))?;
        out.push(l.local_addr().map_err(|e| e.to_string())?);
        let br = broker.clone();
        tokio::spawn(async move {
            loop {
                let Ok((s, peer)) = l.accept().await else {
                    continue;
                };
                tokio::spawn(conn(br.clone(), s, peer));
            }
        });
    }
    Ok(out)
}

fn reply(code: u16, body: Option<&J>) -> HttpResponse {
    let payload = body.map(|b| b.to_string().into_bytes()).unwrap_or_default();
    let mut r = HttpResponse::new(code, "application/json", payload, false);
    if code == 204 && body.is_none() {
        r.headers.clear();
    }
    r.headers.push(("Cache-Control".into(), "no-store".into()));
    r.headers.push(("Server".into(), "dre-broker/1".into()));
    r
}

fn raw(code: u16, ctype: &str, data: Vec<u8>) -> HttpResponse {
    let mut r = HttpResponse::new(code, ctype, data, false);
    r.headers.push(("Cache-Control".into(), "no-store".into()));
    r.headers.push(("Server".into(), "dre-broker/1".into()));
    r
}

fn obj(m: Map<String, J>) -> J {
    J::Object(m)
}

async fn conn(broker: Arc<Broker>, mut s: TcpStream, peer: SocketAddr) {
    let mut http = HttpConn::new();
    let mut buf = vec![0u8; 4096];
    loop {
        let n = match tokio::time::timeout(Duration::from_secs(120), s.read(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => n,
            _ => return,
        };
        for ev in http.feed(&buf[..n]) {
            match ev {
                HttpEvent::Send(b) => {
                    if s.write_all(&b).await.is_err() {
                        return;
                    }
                }
                HttpEvent::Request(req) => {
                    let close = req.client_close();
                    let resp = handle(&broker, &req, &peer.ip().to_string()).await;
                    let bytes = resp.to_bytes(&req.method, close, &http_date(now_s() as i64));
                    if s.write_all(&bytes).await.is_err() || close {
                        return;
                    }
                }
                _ => return,
            }
        }
    }
}

/// `_auth`: the token of an `Authorization: Bearer <token>` header, "" otherwise. R1-10: the header is latin-1 decoded (a byte
/// >= 0x80 is a 2-byte char), so no byte-index slicing: a non-ASCII value used to panic the connection's task.
fn bearer(h: &str) -> &str {
    match h.get(..7) {
        Some(p) if p.eq_ignore_ascii_case("bearer ") => h[7..].trim(),
        _ => "",
    }
}

/// One request (`do_GET` / `do_POST`).
pub async fn handle(broker: &Arc<Broker>, req: &HttpRequest, ip: &str) -> HttpResponse {
    if req.method == "GET" && req.path == "/healthz" {
        return raw(200, "text/plain", b"ok\n".to_vec());
    }
    // _auth
    let tok = bearer(req.header("authorization").unwrap_or(""));
    if !broker.rate_ok(ip, 240, 60.0, now_s()) {
        return reply(429, Some(&json!({"ok": false, "reason": "rate_limited"})));
    }
    let Some(xuid) = check_token(&broker.secret, tok, &broker.cfg.deny) else {
        broker_bad_token(broker, ip);
        return reply(401, Some(&json!({"ok": false, "reason": "bad_token"})));
    };
    let q = |k: &str| {
        req.params()
            .into_iter()
            .find(|(a, _)| a == k)
            .map(|(_, v)| v)
    };
    let body_json = || -> Result<J, ()> {
        let b = &req.body[..req.body.len().min(2048)];
        if b.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_slice(b).map_err(|_| ())
    };
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/status") => reply(200, Some(&broker.status(&xuid, now_s()))),
        ("GET", p @ ("/v1/invite" | "/v1/invite.bin")) => {
            let wait = q("wait")
                .and_then(|w| w.parse::<f64>().ok())
                .unwrap_or(0.0)
                .clamp(0.0, 55.0);
            let etag = q("etag");
            let (code, body, inv) = invite_wait(broker, &xuid, etag.as_deref(), wait).await;
            match (p.ends_with(".bin"), code, inv) {
                (true, 200, Some(inv)) => raw(200, "application/octet-stream", inv.to_vec()),
                (_, 204, _) => reply(204, None),
                _ => reply(code, Some(&obj(body))),
            }
        }
        ("POST", p @ ("/v1/accept" | "/v1/invite_for")) => {
            let Ok(d) = body_json() else {
                return reply(400, Some(&json!({"ok": false, "reason": "bad_json"})));
            };
            let s = |k: &str| match d.get(k) {
                Some(J::String(v)) => v.clone(),
                Some(J::Null) | None => String::new(),
                Some(v) => v.to_string(),
            };
            if p == "/v1/invite_for" {
                let (code, body) = broker.request(&xuid, &s("target"), now_s());
                return reply(code, Some(&obj(body)));
            }
            let (code, mut body, _) = broker.accept(&xuid, &s("id"), "ready", now_s());
            body.remove("invite_b64");
            body.remove("line");
            reply(code, Some(&obj(body)))
        }
        ("POST", "/v1/ack") => {
            let Ok(d) = body_json() else {
                return reply(400, Some(&json!({"ok": false, "reason": "bad_json"})));
            };
            let s = |k: &str, dflt: &str| match d.get(k) {
                Some(J::String(v)) => v.clone(),
                None => dflt.to_string(),
                Some(v) => v.to_string(),
            };
            let rec = broker.ack(&xuid, &s("etag", ""), &s("state", "taken"), now_s());
            reply(200, Some(&json!({"ok": true, "ack": rec})))
        }
        _ => reply(404, Some(&json!({"ok": false, "reason": "no_such_path"}))),
    }
}

fn broker_bad_token(broker: &Broker, ip: &str) {
    // the Python logs bad_token with the address (never the token)
    broker.log_line(vec![("what", json!("bad_token")), ("ip", json!(ip))]);
}

/// `invite`'s long poll: asks again when the broker is notified or every second, until `wait` s passed.
pub async fn invite_wait(
    broker: &Arc<Broker>,
    xuid: &str,
    etag: Option<&str>,
    wait: f64,
) -> crate::broker::Decision {
    let deadline = now_s() + wait;
    loop {
        let notified = broker.notify.notified();
        if let Some(r) = broker.invite_poll(xuid, etag, now_s(), deadline) {
            return r;
        }
        let left = (deadline - now_s()).clamp(0.05, 1.0);
        let _ = tokio::time::timeout(Duration::from_secs_f64(left), notified).await;
    }
}

#[cfg(test)]
mod r1_10 {
    use super::bearer;

    #[test]
    fn non_ascii_authorization_does_not_panic() {
        assert_eq!(bearer("Bearer abc "), "abc");
        assert_eq!(bearer("bearer x"), "x");
        assert_eq!(bearer("Basic abc"), "");
        assert_eq!(bearer(""), "");
        // latin-1 decoded bytes >= 0x80: a 2-byte char straddles byte 7
        assert_eq!(bearer("Bearer\u{e9}abc"), "");
        assert_eq!(bearer("\u{ff}\u{ff}\u{ff}\u{ff}"), "");
        assert_eq!(bearer("Bearer \u{e9}"), "\u{e9}");
    }
}
