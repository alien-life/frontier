//! The replay driver (NOTES_V3 V3-3): one recorded session's connections replayed against a server's funnel port the way the
//! gateway delivers a console: the SRX1 identity line, then the console's bytes. HTTP and lobby bytes go out as recorded; BAP links
//! sign in afresh (the replay's own sign-on token and keys) and send the recorded DECRYPTED messages re-sealed with this link's
//! AES-GCM session, rewritten (rewrite.rs). Every server message is recorded with its time.

use crate::model::{C2s, ConnKind, ConnRecord, SessionInfo};
use crate::rewrite::{clone_pairs, parse_xuid, Generations, Rewriter};
use frontier_connect::bap::crypto::{envelope_open, EnvelopeKeys, GcmSession, Side};
use frontier_connect::bap::frame::{
    build_message, encode_frame, inner_header, parse_inner, BapDecoder, Decoded, FRAME_GCM,
    FRAME_HELLO, FRAME_PLAIN,
};
use frontier_connect::bap::signin::{encode_hello, M_HELLO, M_HELLO_RSP};
use frontier_connect::pb;
use frontier_connect::srx1::{identity_line, Xuid};
use serde::Serialize;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Notify};
use tokio::time::{sleep_until, timeout, Instant};

/// One line of a replay recording (`replies.jsonl`).
#[derive(Debug, Clone, Serialize, serde::Deserialize, PartialEq)]
pub struct Ev {
    /// seconds since the run started
    pub t: f64,
    pub wall_us: u64,
    pub sess: String,
    /// the recorded connection id (stable across runs) and this run's local port (= the server log's peer port)
    pub conn: String,
    pub port: u16,
    /// `open`, `close`, `c2s`, `s2c`, `error`
    pub dir: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    /// c2s: the recorded message counter
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default)]
    pub len: usize,
    /// s2c payload (empty with --no-hex)
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hex: String,
    /// a reply: ms since its request went out
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Opts {
    pub addr: SocketAddr,
    /// speed factor: 2.0 = the recorded gaps halved
    pub speed: f64,
    /// stop each session this many recorded seconds after its start
    pub max_secs: f64,
    /// keep s2c payloads in the recording (differential runs); load runs keep only the length
    pub keep_hex: bool,
    /// seconds a connection stays open after its last recorded message (capped by the recorded close)
    pub linger: f64,
    /// how long a BAP link waits for the sign-on keys / the hello reply / a 0x07 before giving up
    pub wait: Duration,
    /// send a negative SRE1 socket id as its u32 (Xenia prints a signed int; the Python takes both, frontier-connect only the
    /// unsigned form: NOTES_V3 V3-7)
    pub sock_id_unsigned: bool,
}

/// A recorded session prepared for one replay (optionally cloned under another XUID).
#[derive(Debug, Clone)]
pub struct Plan {
    pub label: String,
    pub info: SessionInfo,
    pub conns: Vec<ConnRecord>,
    pub xuid: u64,
    pub clone_of: Option<u64>,
}

struct Shared {
    keys: Mutex<Option<(EnvelopeKeys, Vec<u8>)>>,
    keys_ready: Notify,
    rw: Mutex<Rewriter>,
}

#[derive(Clone)]
pub struct Recorder {
    tx: mpsc::UnboundedSender<Ev>,
    pub base: Instant,
}

impl Recorder {
    pub fn new(base: Instant) -> (Self, mpsc::UnboundedReceiver<Ev>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self { tx, base }, rx)
    }
    fn ev(&self, sess: &str, conn: &str, port: u16, dir: &str, key: String) -> Ev {
        Ev {
            t: self.base.elapsed().as_secs_f64(),
            wall_us: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_micros() as u64)
                .unwrap_or(0),
            sess: sess.to_string(),
            conn: conn.to_string(),
            port,
            dir: dir.to_string(),
            key,
            id: None,
            n: None,
            status: None,
            len: 0,
            hex: String::new(),
            lat_ms: None,
            note: None,
        }
    }
    fn send(&self, e: Ev) {
        let _ = self.tx.send(e);
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .filter_map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok())
        .collect()
}

/// A recorded sign-on request body of the 360 client (stg 2026-10-20, identical for every console of build 41375): used when
/// a session's own sign-on is not in the log.
pub const SIGNON_TEMPLATE_BODY: &str = "080112001a02656e2a0f34313334352d332d31323133323435321834313337352e31342e30372e30332e313530312e6c69766538";
const SIGNON_TARGET: &str = "/SignOn?platform=xenon&build=41375.14.07.03.1501.live";

/// The sign-on reply's ticket: 2.2 aes key, 2.3 hmac key, 2.4 token (frontier-connect http::signon `SignonTicket::encode`).
pub fn signon_ticket(body: &[u8]) -> Option<(EnvelopeKeys, Vec<u8>)> {
    let top = pb::fields(body).ok()?;
    let ticket = top.iter().find(|f| f.number == 2)?;
    let pb::FieldValue::Bytes(t) = &ticket.value else {
        return None;
    };
    let inner = pb::fields(t).ok()?;
    let get = |n: u64| {
        inner
            .iter()
            .find(|f| f.number == n)
            .and_then(|f| match &f.value {
                pb::FieldValue::Bytes(b) => Some(b.clone()),
                _ => None,
            })
    };
    let aes_key: [u8; 16] = get(2)?.try_into().ok()?;
    let hmac_key: [u8; 16] = get(3)?.try_into().ok()?;
    Some((EnvelopeKeys { aes_key, hmac_key }, get(4)?))
}

/// The key of a server message: `ws:<number>` (0x0B), `ah:<kind>` (0x09 on an activity-host link), `push` (0x09 elsewhere),
/// `bap:0x..` otherwise.
pub fn s2c_key(msg: u16, payload: &[u8], ah_link: bool) -> String {
    match msg {
        0x0B if payload.len() >= 2 => {
            format!("ws:{}", u16::from_be_bytes([payload[0], payload[1]]))
        }
        0x09 if ah_link => match frontier_ah::envelope::parse_host_notification(payload) {
            Ok(n) => format!("ah:{}", n.kind),
            Err(_) => "ah:?".into(),
        },
        0x09 => "push".into(),
        _ => format!("bap:0x{msg:02X}"),
    }
}

pub fn c2s_key(msg: u16, payload: &[u8]) -> String {
    match msg {
        0x0A if payload.len() >= 2 => {
            format!("ws:{}", u16::from_be_bytes([payload[0], payload[1]]))
        }
        0x08 => match frontier_ah::envelope::parse_client_notification(payload) {
            Ok(n) => format!("ah:{}", n.kind),
            Err(_) => "ah:?".into(),
        },
        _ => format!("bap:0x{msg:02X}"),
    }
}

/// Replays one session; returns when all its connections ended.
pub async fn run_session(plan: Plan, opts: Arc<Opts>, rec: Recorder, start: Instant) {
    let shared = Arc::new(Shared {
        keys: Mutex::new(None),
        keys_ready: Notify::new(),
        rw: Mutex::new(Rewriter::new()),
    });
    if let Some(orig) = plan.clone_of {
        if let Ok(mut rw) = shared.rw.lock() {
            clone_pairs(&mut rw, orig, plan.xuid);
        }
    }
    let t0 = plan.info.start_ts;
    let horizon = t0 + opts.max_secs;
    let mut tasks = Vec::new();
    if !plan
        .conns
        .iter()
        .any(|c| c.kind == ConnKind::Http && has_signon(c))
    {
        let c = synthetic_signon(&plan);
        tasks.push(tokio::spawn(run_conn(
            c,
            plan.clone(),
            opts.clone(),
            rec.clone(),
            shared.clone(),
            start,
        )));
    }
    for c in plan.conns.iter().filter(|c| c.open_ts <= horizon) {
        if matches!(c.kind, ConnKind::Other) {
            continue;
        }
        let at = start + Duration::from_secs_f64(((c.open_ts - t0) / opts.speed).max(0.0));
        let c = c.clone();
        let (p, o, r, s) = (plan.clone(), opts.clone(), rec.clone(), shared.clone());
        tasks.push(tokio::spawn(async move {
            sleep_until(at).await;
            run_conn(c, p, o, r, s, at).await
        }));
    }
    for t in tasks {
        let _ = t.await;
    }
}

fn has_signon(c: &ConnRecord) -> bool {
    c.c2s
        .iter()
        .any(|x| matches!(x, C2s::Http { target, .. } if target.starts_with("/SignOn")))
}

fn synthetic_signon(plan: &Plan) -> ConnRecord {
    let body = SIGNON_TEMPLATE_BODY.to_string();
    ConnRecord {
        source: plan.info.source.clone(),
        conn: "signon*".into(),
        xuid: plan.info.xuid.clone(),
        kind: ConnKind::Http,
        preamble: Some(crate::model::Preamble {
            ip: "198.18.0.1".into(),
            port: 443,
            host: "www6.signon.deadorbit.net".into(),
            sock_id: 3,
        }),
        open_ts: plan.info.start_ts,
        close_ts: Some(plan.info.start_ts),
        c2s: vec![C2s::Http {
            t: 0.0,
            method: "POST".into(),
            target: SIGNON_TARGET.into(),
            headers: vec![
                ("Host".into(), "www6.signon.deadorbit.net".into()),
                ("Content-Type".into(), "application/octet-stream".into()),
                ("Content-Length".into(), (body.len() / 2).to_string()),
            ],
            body,
        }],
        s2c: vec![],
        complete_prefix: 1,
        problems: vec![],
    }
}

async fn connect(opts: &Opts, xuid: u64, c: &ConnRecord) -> std::io::Result<TcpStream> {
    let mut s = TcpStream::connect(opts.addr).await?;
    s.set_nodelay(true)?;
    let mut head = identity_line(Xuid(xuid));
    if let Some(p) = &c.preamble {
        let mut p = p.clone();
        if opts.sock_id_unsigned {
            p.sock_id = (p.sock_id as i32) as u32 as i64;
        }
        head.extend(p.line());
    }
    s.write_all(&head).await?;
    Ok(s)
}

async fn run_conn(
    c: ConnRecord,
    plan: Plan,
    opts: Arc<Opts>,
    rec: Recorder,
    shared: Arc<Shared>,
    at: Instant,
) {
    let sess = plan.label.clone();
    let mut s = match connect(&opts, plan.xuid, &c).await {
        Ok(s) => s,
        Err(e) => {
            let mut ev = rec.ev(&sess, &c.conn, 0, "error", "connect".into());
            ev.note = Some(e.to_string());
            rec.send(ev);
            return;
        }
    };
    let port = s.local_addr().map(|a| a.port()).unwrap_or(0);
    let mut ev = rec.ev(
        &sess,
        &c.conn,
        port,
        "open",
        format!("{:?}", c.kind).to_lowercase(),
    );
    ev.note = Some(c.problems.join("; "));
    rec.send(ev);
    let ctx = ConnCtx {
        sess,
        conn: c.conn.clone(),
        port,
        rec: rec.clone(),
        opts: opts.clone(),
        at,
    };
    let horizon = plan.info.start_ts + opts.max_secs - c.open_ts;
    let res = match c.kind {
        ConnKind::Http => run_http(&mut s, &c, &ctx, &shared, horizon).await,
        ConnKind::Raw => run_raw(&mut s, &c, &ctx, horizon).await,
        _ => run_bap(&mut s, &c, &ctx, &shared, horizon).await,
    };
    let mut ev = rec.ev(&ctx.sess, &c.conn, port, "close", String::new());
    if let Err(e) = res {
        ev.note = Some(e);
    }
    rec.send(ev);
}

struct ConnCtx {
    sess: String,
    conn: String,
    port: u16,
    rec: Recorder,
    opts: Arc<Opts>,
    at: Instant,
}

impl ConnCtx {
    fn due(&self, t: f64) -> Instant {
        self.at + Duration::from_secs_f64((t / self.opts.speed).max(0.0))
    }
    fn ev(&self, dir: &str, key: String) -> Ev {
        self.rec.ev(&self.sess, &self.conn, self.port, dir, key)
    }
    fn linger_until(&self, c: &ConnRecord, last_t: f64) -> Instant {
        let end = c
            .close_ts
            .map(|x| x - c.open_ts)
            .unwrap_or(last_t + self.opts.linger);
        let linger = (end - last_t).clamp(0.0, self.opts.linger);
        self.due(last_t) + Duration::from_secs_f64(linger / self.opts.speed)
    }
}

/// Reads one HTTP/1.1 response (Content-Length bodies, as the Python's replies are). -> (status, body)
async fn read_http_response(
    s: &mut TcpStream,
    buf: &mut Vec<u8>,
) -> Result<(u16, Vec<u8>), String> {
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).to_string();
            let status = head
                .split_whitespace()
                .nth(1)
                .and_then(|x| x.parse().ok())
                .unwrap_or(0);
            let len = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            while buf.len() < end + 4 + len {
                read_more(s, buf).await?;
            }
            let body = buf[end + 4..end + 4 + len].to_vec();
            buf.drain(..end + 4 + len);
            return Ok((status, body));
        }
        read_more(s, buf).await?;
    }
}

async fn read_more(s: &mut TcpStream, buf: &mut Vec<u8>) -> Result<(), String> {
    let mut tmp = [0u8; 16384];
    let n = s.read(&mut tmp).await.map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("server closed".into());
    }
    buf.extend_from_slice(&tmp[..n]);
    Ok(())
}

async fn run_http(
    s: &mut TcpStream,
    c: &ConnRecord,
    ctx: &ConnCtx,
    shared: &Shared,
    horizon: f64,
) -> Result<(), String> {
    let mut buf = Vec::new();
    for item in &c.c2s[..c.complete_prefix] {
        let C2s::Http {
            t,
            method,
            target,
            headers,
            body,
        } = item
        else {
            continue;
        };
        if *t > horizon {
            break;
        }
        sleep_until(ctx.due(*t)).await;
        let mut req = format!("{method} {target} HTTP/1.1\r\n");
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        let mut bytes = req.into_bytes();
        bytes.extend(unhex(body));
        let path = target.split('?').next().unwrap_or("").to_string();
        let mut ev = ctx.ev("c2s", format!("http:{path}"));
        ev.len = bytes.len();
        ctx.rec.send(ev);
        let sent = Instant::now();
        s.write_all(&bytes).await.map_err(|e| e.to_string())?;
        let (status, rbody) = timeout(ctx.opts.wait, read_http_response(s, &mut buf))
            .await
            .map_err(|_| "http reply timed out")??;
        let mut ev = ctx.ev("s2c", format!("http:{path}"));
        ev.status = Some(status);
        ev.len = rbody.len();
        ev.lat_ms = Some(sent.elapsed().as_secs_f64() * 1e3);
        if ctx.opts.keep_hex {
            ev.hex = hex(&rbody);
        }
        if path.starts_with("/SignOn") {
            match signon_ticket(&rbody) {
                Some(k) => {
                    if let Ok(mut g) = shared.keys.lock() {
                        *g = Some(k);
                    }
                    shared.keys_ready.notify_waiters();
                }
                None => ev.note = Some("sign-on reply without a ticket".into()),
            }
        }
        ctx.rec.send(ev);
    }
    Ok(())
}

async fn run_raw(
    s: &mut TcpStream,
    c: &ConnRecord,
    ctx: &ConnCtx,
    horizon: f64,
) -> Result<(), String> {
    let mut last_t = 0.0;
    let mut tmp = vec![0u8; 65536];
    let items: Vec<(f64, Vec<u8>)> = c.c2s[..c.complete_prefix]
        .iter()
        .filter_map(|x| match x {
            C2s::Raw { t, hex } if *t <= horizon => Some((*t, unhex(hex))),
            _ => None,
        })
        .collect();
    let mut i = 0;
    loop {
        let deadline = if i < items.len() {
            ctx.due(items[i].0)
        } else {
            ctx.linger_until(c, last_t)
        };
        tokio::select! {
            r = s.read(&mut tmp) => {
                let n = r.map_err(|e| e.to_string())?;
                if n == 0 { return Ok(()); }
                let mut ev = ctx.ev("s2c", "raw".into());
                ev.len = n;
                if ctx.opts.keep_hex { ev.hex = hex(&tmp[..n]); }
                ctx.rec.send(ev);
            }
            _ = sleep_until(deadline) => {
                if i >= items.len() { return Ok(()); }
                let (t, bytes) = &items[i];
                s.write_all(bytes).await.map_err(|e| e.to_string())?;
                let mut ev = ctx.ev("c2s", "raw".into());
                ev.len = bytes.len();
                ctx.rec.send(ev);
                last_t = *t;
                i += 1;
            }
        }
    }
}

/// What a BAP link waits for before it sends its next recorded message.
#[derive(Debug, PartialEq)]
enum Gate {
    Open,
    /// the hello went out: encrypted messages wait for 0x1A
    Hello,
    /// a 0x06 went out: the next messages carry the host id of its 0x07
    Manager,
}

async fn run_bap(
    s: &mut TcpStream,
    c: &ConnRecord,
    ctx: &ConnCtx,
    shared: &Shared,
    horizon: f64,
) -> Result<(), String> {
    let ah_link = c.kind == ConnKind::ActivityHost;
    let mut gens = Generations::new(
        c.s2c
            .iter()
            .filter(|x| x.key == "ah:11")
            .filter_map(|x| x.generation)
            .collect(),
    );
    let mut mgr_recorded = c
        .s2c
        .iter()
        .filter(|x| x.key == "ah_mgr")
        .filter_map(|x| x.value)
        .collect::<Vec<_>>()
        .into_iter();
    let items: Vec<&C2s> = c.c2s[..c.complete_prefix]
        .iter()
        .filter(|x| x.t() <= horizon)
        .collect();
    let mut dec = BapDecoder::new();
    let mut gcm: Option<GcmSession> = None;
    let mut keys: Option<EnvelopeKeys> = None;
    let mut gate = Gate::Open;
    let mut gate_since = Instant::now();
    let mut pending: HashMap<u32, (Instant, String)> = HashMap::new();
    let mut tmp = vec![0u8; 65536];
    let mut i = 0;
    let mut last_t = 0.0;
    loop {
        let deadline = if gate != Gate::Open {
            gate_since + ctx.opts.wait
        } else if i < items.len() {
            ctx.due(items[i].t())
        } else {
            ctx.linger_until(c, last_t)
        };
        tokio::select! {
            r = s.read(&mut tmp) => {
                let n = r.map_err(|e| e.to_string())?;
                if n == 0 { return if i < items.len() { Err(format!("server closed the link at message {i} of {}", items.len())) } else { Ok(()) }; }
                dec.push(&tmp[..n]);
                while let Some(d) = dec.next_frame() {
                    let Decoded::Frame(frame) = d else { return Err("server sent a frame the decoder could not frame (desync)".into()) };
                    let body = if frame.frame_type == FRAME_GCM {
                        let g = gcm.as_mut().ok_or("encrypted frame before the hello reply")?;
                        g.open(&frame.payload).map_err(|_| "a server frame did not decrypt")?
                    } else {
                        frame.payload.clone()
                    };
                    let (h, payload) = parse_inner(&body).map_err(|e| format!("inner header: {e:?}"))?;
                    if h.msg == M_HELLO_RSP && gcm.is_none() {
                        let k = keys.as_ref().ok_or("hello reply without keys")?;
                        let plain = envelope_open(k, payload).map_err(|e| format!("hello reply envelope: {e}"))?;
                        if plain.len() != 28 { return Err(format!("hello envelope {} bytes", plain.len())); }
                        let nonce: [u8; 12] = plain[..12].try_into().map_err(|_| "nonce")?;
                        let key: [u8; 16] = plain[12..].try_into().map_err(|_| "key")?;
                        gcm = Some(GcmSession::new(Side::Client, key, nonce));
                        if gate == Gate::Hello { gate = Gate::Open; }
                    }
                    let key = s2c_key(h.msg, payload, ah_link);
                    if h.msg == 0x07 && payload.len() >= 9 {
                        let host = u64::from_be_bytes(payload[1..9].try_into().unwrap_or([0; 8]));
                        if let Some(old) = mgr_recorded.next() {
                            if let Ok(mut rw) = shared.rw.lock() { rw.learn(old, host); }
                        }
                        if gate == Gate::Manager { gate = Gate::Open; }
                    }
                    if key == "ah:11" {
                        if let Ok(n) = frontier_ah::envelope::parse_host_notification(payload) {
                            if let Some(g) = crate::extract::membership_generation(&hex(&n.body[..n.body.len().min(5)])) {
                                gens.replay.push(g);
                            }
                        }
                    }
                    let mut ev = ctx.ev("s2c", key);
                    ev.id = Some(h.id);
                    ev.status = h.status;
                    ev.len = payload.len();
                    if h.status.is_some() {
                        if let Some((sent, _)) = pending.remove(&h.id) { ev.lat_ms = Some(sent.elapsed().as_secs_f64() * 1e3); }
                    }
                    if ctx.opts.keep_hex { ev.hex = hex(payload); }
                    ctx.rec.send(ev);
                }
            }
            _ = sleep_until(deadline) => {
                if gate != Gate::Open {
                    let mut ev = ctx.ev("error", "gate".into());
                    ev.note = Some(format!("no {} within {:?}", if gate == Gate::Hello { "hello reply" } else { "0x07" }, ctx.opts.wait));
                    ctx.rec.send(ev);
                    return Err("gate timed out".into());
                }
                if i >= items.len() { return Ok(()); }
                let C2s::Bap { t, n, msg, id, frame_type, extra, hex: phex, hello_kind } = items[i] else { i += 1; continue };
                let mut payload = unhex(phex);
                let frame = if *msg == M_HELLO {
                    let k = wait_keys(shared, ctx.opts.wait).await.ok_or("no sign-on keys (the sign-on failed or timed out)")?;
                    keys = Some(k.0);
                    gate = Gate::Hello;
                    gate_since = Instant::now();
                    build_message(M_HELLO, *id, &encode_hello(&k.1, hello_kind.unwrap_or(if ah_link { 2 } else { 1 })), None, FRAME_HELLO)
                } else if *frame_type == FRAME_PLAIN || gcm.is_none() {
                    build_message(*msg, *id, &payload, None, FRAME_PLAIN)
                } else {
                    let mut inner = inner_header(*msg, *id, None);
                    if let Ok(mut rw) = shared.rw.lock() {
                        rw.apply(&mut payload);
                        if *msg == 0x08 {
                            inner.extend_from_slice(&rw.map_u64(extra.unwrap_or(0)).to_be_bytes());
                        }
                    }
                    if *msg == 0x08 { gens.rewrite_ack(&mut payload); }
                    inner.extend_from_slice(&payload);
                    let g = gcm.as_mut().ok_or("not keyed")?;
                    g.seal(&inner)
                };
                let key = c2s_key(*msg, &payload);
                if *msg == 0x06 { gate = Gate::Manager; gate_since = Instant::now(); }
                s.write_all(&frame).await.map_err(|e| e.to_string())?;
                if frontier_connect::bap::frame::is_request(*msg) { pending.insert(*id, (Instant::now(), key.clone())); }
                let mut ev = ctx.ev("c2s", key);
                ev.id = Some(*id);
                ev.n = Some(*n);
                ev.len = payload.len();
                ctx.rec.send(ev);
                last_t = *t;
                i += 1;
            }
        }
    }
}

async fn wait_keys(shared: &Shared, wait: Duration) -> Option<(EnvelopeKeys, Vec<u8>)> {
    let end = Instant::now() + wait;
    loop {
        let notified = shared.keys_ready.notified();
        if let Some(k) = shared.keys.lock().ok().and_then(|g| g.clone()) {
            return Some(k);
        }
        if timeout(end.saturating_duration_since(Instant::now()), notified)
            .await
            .is_err()
        {
            return shared.keys.lock().ok().and_then(|g| g.clone());
        }
    }
}

/// A session's XUID from its index entry.
pub fn session_xuid(info: &SessionInfo) -> u64 {
    parse_xuid(&info.xuid).unwrap_or(0)
}

/// Writes a frame the way the gateway would (kept for tests of the framing).
pub fn plain_frame(msg: u16, id: u32, body: &[u8]) -> Vec<u8> {
    let mut inner = inner_header(msg, id, None);
    inner.extend_from_slice(body);
    encode_frame(FRAME_PLAIN, &inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontier_connect::http::signon::SignonTicket;
    use std::net::Ipv4Addr;

    #[test]
    fn ticket_from_a_signon_reply() {
        let t = SignonTicket {
            id: [0; 16],
            keys: EnvelopeKeys {
                aes_key: [1; 16],
                hmac_key: [2; 16],
            },
            token: vec![3; 32],
            expiry_secs: 10,
            gateway_ip: Ipv4Addr::new(198, 19, 0, 1),
            gateway_port: 7500,
        };
        let (k, tok) = signon_ticket(&t.encode(1000)).unwrap();
        assert_eq!(k.aes_key, [1; 16]);
        assert_eq!(k.hmac_key, [2; 16]);
        assert_eq!(tok, vec![3; 32]);
        assert!(signon_ticket(b"\x08\x01").is_none());
    }

    #[test]
    fn keys_of_messages() {
        assert_eq!(s2c_key(0x0B, &[0x01, 0xF7, 0], false), "ws:503");
        assert_eq!(c2s_key(0x0A, &[0x01, 0xF7],), "ws:503");
        let n =
            frontier_ah::envelope::build_host_notification(7, 11, &[0x80, 0, 0, 0, 0x80]).unwrap();
        assert_eq!(s2c_key(0x09, &n, true), "ah:11");
        assert_eq!(s2c_key(0x09, &n, false), "push");
        let c = frontier_ah::envelope::build_client_notification(36, Some(0), &[0, 0, 0, 2]);
        assert_eq!(c2s_key(0x08, &c), "ah:36");
        assert_eq!(s2c_key(0x13, &[], false), "bap:0x13");
        assert_eq!(unhex(&hex(&[0, 255, 16])), [0, 255, 16]);
    }
}
