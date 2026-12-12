//! XeniaDestiny handlers/fireteam_broker.py (P9 FR4-I6, R2 roster invites, SECURITY_AUDIT B2, PF2-3; X1, wave 3): the invite broker's
//! core, without sockets or clocks (every call takes `now`, unix s). A friend's launcher (HTTP, [`crate::broker_http`]) or the roster
//! on the notice link ([`crate::roster`]) asks for the host's published session as the 84-byte XINVITE_INFO the 360 title takes.
//!
//! Ported: the invite bytes (`build_invite`, `invite_line`, `invite_info`), tokens (`mac_for`, `make_token`, `check_token`,
//! `load_secret`), `check_bind`, and `Broker` whole: `decide` / `_decide` (friends list, host_not_in_world, already_in /
//! already_joining, fireteam_full, the friend's and the host's settle waits), `status`, `invite` (as [`Broker::invite_poll`]: one
//! round of the long poll; the waiting is the HTTP side's), `ack`, `expire`, `pending_for`, `request`, `accept`, `admin_invite`,
//! `_take_ready`, `invited_by` (with ORBIT record_s), `forget`, `rate_ok`. The facts (StoreSource / DynamicHostSource /
//! PerHostSource) are a [`BrokerSource`]; the server's is [`crate::broker_facts::ServerSource`].
//! Parity: tests/broker_ref.rs replays tools/broker_ref.py's reference run of the Python Broker (results and log lines).

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use serde_json::{json, Map, Value as J};
use sha1::{Digest, Sha1};

pub const TITLE_ID: u32 = 0x4156_08F8;
pub const INVITE_SIZE: usize = 0x54;
pub const PREFIX: &[u8] = b"dre-broker-v1:";
pub const NOTE: &str = "fireteam_broker";

/// `build_invite`: XINVITE_INFO = invitee u64 | inviter u64 | title id u32 | the 60-byte session | from_game_invite u32 (1).
pub fn build_invite(inviter: u64, invitee: u64, session: &[u8; 60]) -> [u8; INVITE_SIZE] {
    let mut out = [0u8; INVITE_SIZE];
    out[0..8].copy_from_slice(&invitee.to_be_bytes());
    out[8..16].copy_from_slice(&inviter.to_be_bytes());
    out[16..20].copy_from_slice(&TITLE_ID.to_be_bytes());
    out[20..80].copy_from_slice(session);
    out[80..84].copy_from_slice(&1u32.to_be_bytes());
    out
}

pub fn sha1(data: &[u8]) -> [u8; 20] {
    Sha1::digest(data).into()
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `invite_line`: "DRE1X-" + urlsafe base64 (no padding) of the bytes and their sha1's first 4.
pub fn invite_line(data: &[u8]) -> String {
    let mut v = data.to_vec();
    v.extend_from_slice(&sha1(data)[..4]);
    format!(
        "DRE1X-{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v)
    )
}

/// `invite_info`: {"invitee", "inviter", "xnkid", "host_ina"} of an invite.
pub fn invite_info(data: &[u8; INVITE_SIZE]) -> Map<String, J> {
    let u = |a: usize| u64::from_be_bytes(data[a..a + 8].try_into().unwrap_or([0; 8]));
    let mut m = Map::new();
    m.insert("invitee".into(), json!(format!("{:016X}", u(0))));
    m.insert("inviter".into(), json!(format!("{:016X}", u(8))));
    m.insert("xnkid".into(), json!(hex(&data[0x14..0x1C])));
    m.insert(
        "host_ina".into(),
        json!(data[0x1C..0x20]
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(".")),
    );
    m
}

fn etag_of(inv: &[u8]) -> String {
    hex(&sha1(inv))[..12].to_string()
}

pub fn is_xuid(x: &str) -> bool {
    x.len() == 16
        && x.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())
}

/// `mac_for`: HMAC-SHA256(secret, PREFIX + XUID upper)[:16], hex.
pub fn mac_for(secret: &[u8], xuid: &str) -> String {
    let x = xuid.to_uppercase();
    let mac = frontier_connect::bap::crypto::hmac_sha256(secret, &[PREFIX, x.as_bytes()]);
    hex(&mac[..16])
}

pub fn make_token(secret: &[u8], xuid: &str) -> Option<String> {
    let x = xuid.to_uppercase();
    is_xuid(&x).then(|| format!("{x}.{}", mac_for(secret, &x)))
}

/// `check_token` -> the XUID (upper-case hex) the token was minted for, or None (bad form, bad mac, denied).
pub fn check_token(secret: &[u8], token: &str, deny: &HashSet<String>) -> Option<String> {
    let (x, mac) = token.trim().split_once('.')?;
    let x = x.to_uppercase();
    if !is_xuid(&x) {
        return None;
    }
    let want = mac_for(secret, &x);
    // compare_digest: constant time over equal lengths
    let got = mac.to_lowercase();
    if want.len() != got.len()
        || want
            .bytes()
            .zip(got.bytes())
            .fold(0u8, |a, (p, q)| a | (p ^ q))
            != 0
    {
        return None;
    }
    if deny.contains(&x) {
        return None;
    }
    Some(x)
}

/// `load_secret`: the hex key in `path` (at least 32 hex chars); otherwise (absent, short, not hex) a new random 32-byte key
/// written 0600 when `create`. A file that exists but cannot be read is never replaced (session p9a3): Err with create, Ok(None)
/// without.
pub fn load_secret(path: &Path, create: bool) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read_to_string(path) {
        Ok(s) => {
            let s = s.trim();
            if s.len() >= 32 {
                if let Some(b) = unhex(s) {
                    return Ok(Some(b));
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return if create { Err(e) } else { Ok(None) };
        }
        Err(_) => {}
    }
    if !create {
        return Ok(None);
    }
    let mut key = [0u8; 32];
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")?.read_exact(&mut key)?;
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(format!("{}\n", hex(&key)).as_bytes())?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(Some(key.to_vec()))
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// `check_bind`: loopback, private (RFC 1918), link-local and CGNAT 100.64.0.0/10 (Tailscale) are fine; 0.0.0.0 and public
/// addresses need allow_any.
pub fn check_bind(addr: IpAddr, allow_any: bool) -> bool {
    if allow_any {
        return true;
    }
    match addr {
        IpAddr::V4(a) => {
            if a.is_unspecified() {
                return false;
            }
            let o = a.octets();
            a.is_loopback()
                || a.is_private()
                || a.is_link_local()
                || (o[0] == 100 && (o[1] & 0xC0) == 64)
        }
        IpAddr::V6(a) => {
            if a.is_unspecified() {
                return false;
            }
            let s = a.segments();
            a.is_loopback() || (s[0] & 0xFE00) == 0xFC00 || (s[0] & 0xFFC0) == 0xFE80
        }
    }
}

/// What the broker is told about a host (StoreSource.host's dict).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostFacts {
    pub xuid: Option<String>,
    pub online: bool,
    pub session: Option<[u8; 60]>,
    pub members: i64,
    pub since: Option<f64>,
    pub name: Option<String>,
    /// PF2-3: online by its published session in orbit (no instance)
    pub orbit: bool,
    /// seconds since the host's instance was created
    pub instance_age: Option<f64>,
    /// the host's instance (the invite record's lifetime; never in an HTTP body)
    pub instance_id: Option<u64>,
}

/// What the broker is told about a friend relative to a host (StoreSource.friend's dict).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FriendFacts {
    pub known: bool,
    pub selected_age: Option<f64>,
    pub member: bool,
    pub joining: bool,
    pub co_located: bool,
}

/// The broker's sources of fact (DynamicHostSource with for_host = PerHostSource / StoreSource per host).
pub trait BrokerSource: Send + Sync {
    /// DynamicHostSource.host_xuid: the configured host, else the creator of the oldest live instance (None: nobody)
    fn default_host(&self) -> Option<String>;
    /// StoreSource(host).host()
    fn host(&self, host: &str, now: f64) -> HostFacts;
    /// StoreSource(host).friend(xuid)
    fn friend(&self, host: &str, xuid: &str, now: f64) -> FriendFacts;
    /// the instance an invite was served for still exists
    fn instance_alive(&self, id: u64) -> bool;
}

#[derive(Debug, Clone)]
pub struct BrokerCfg {
    pub capacity: i64,
    pub settle_s: f64,
    pub host_settle_s: f64,
    pub deny: HashSet<String>,
    /// None = every minted token
    pub friends: Option<HashSet<String>>,
    pub auto_invite: bool,
    pub invite_ttl_s: f64,
    pub rate_per_min: usize,
    /// fireteam_broker.ORBIT record_s: an orbit invite's family-7 record lasts this long
    pub orbit_record_s: f64,
}

impl Default for BrokerCfg {
    fn default() -> Self {
        BrokerCfg {
            capacity: 8,
            settle_s: 20.0,
            host_settle_s: 15.0,
            deny: HashSet::new(),
            friends: None,
            auto_invite: true,
            invite_ttl_s: 60.0,
            rate_per_min: 6,
            orbit_record_s: 1800.0,
        }
    }
}

/// A broker log line: the fields after `note` (fireteam_broker), "what" first.
pub type BrokerLog = Arc<dyn Fn(Vec<(&'static str, J)>) + Send + Sync>;

/// (status, body, invite bytes)
pub type Decision = (u16, Map<String, J>, Option<[u8; INVITE_SIZE]>);

#[derive(Debug, Clone)]
struct Pending {
    id: String,
    inviter: String,
    target: String,
    t: f64,
    expires: f64,
    accepted: bool,
}

impl Pending {
    fn to_json(&self) -> J {
        json!({"id": self.id, "inviter": self.inviter, "target": self.target, "t": self.t, "expires": self.expires,
               "accepted": self.accepted})
    }
}

/// SECURITY_AUDIT B2: who invited whom (invited_by).
#[derive(Debug, Clone)]
struct Invited {
    host: String,
    etag: String,
    t: f64,
    acked: bool,
    instance_id: Option<u64>,
    orbit: bool,
}

/// (etag, invite, body)
type Ready = (String, [u8; INVITE_SIZE], Map<String, J>);

#[derive(Default)]
struct State {
    pending: HashMap<String, Pending>,
    /// target -> (etag, invite, body) for its GET /v1/invite
    ready: HashMap<String, Ready>,
    requests: HashMap<String, Vec<f64>>,
    acks: Vec<J>,
    served: HashMap<String, u64>,
    invited: HashMap<String, Invited>,
    rate: HashMap<String, (f64, u64)>,
}

pub struct Broker {
    pub cfg: BrokerCfg,
    pub secret: Vec<u8>,
    source: Arc<dyn BrokerSource>,
    log: Option<BrokerLog>,
    st: Mutex<State>,
    /// woken when an invite becomes ready or an ack arrives (the long poll's Condition)
    pub notify: tokio::sync::Notify,
}

fn r1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn base(members: i64, capacity: i64, host: &HostFacts) -> Map<String, J> {
    let mut m = Map::new();
    m.insert("members".into(), json!(members));
    m.insert("capacity".into(), json!(capacity));
    m.insert("open".into(), json!((capacity - members).max(0)));
    m.insert("host".into(), json!(host.name));
    m
}

fn with(mut m: Map<String, J>, kv: &[(&str, J)]) -> Map<String, J> {
    for (k, v) in kv {
        m.insert((*k).to_string(), v.clone());
    }
    m
}

fn refusal(reason: &str) -> Map<String, J> {
    with(
        Map::new(),
        &[("ok", json!(false)), ("reason", json!(reason))],
    )
}

fn reason_of(b: &Map<String, J>) -> J {
    b.get("reason").cloned().unwrap_or(J::Null)
}

impl Broker {
    pub fn new(
        source: Arc<dyn BrokerSource>,
        secret: Vec<u8>,
        cfg: BrokerCfg,
        log: Option<BrokerLog>,
    ) -> Broker {
        Broker {
            cfg,
            secret,
            source,
            log,
            st: Mutex::new(State::default()),
            notify: tokio::sync::Notify::new(),
        }
    }

    fn with_st<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let mut g = self.st.lock().unwrap_or_else(|p| p.into_inner());
        f(&mut g)
    }

    fn line(&self, fields: Vec<(&'static str, J)>) {
        if let Some(l) = &self.log {
            l(fields);
        }
    }

    /// A `fireteam_broker` line from outside the core (the HTTP side's bad_token).
    pub fn log_line(&self, fields: Vec<(&'static str, J)>) {
        self.line(fields);
    }

    pub fn source(&self) -> &Arc<dyn BrokerSource> {
        &self.source
    }

    /// The host facts for `who` (None = the broker's own source: the default host, else an empty offline host).
    fn host_of(&self, who: Option<&str>, now: f64) -> (Option<String>, HostFacts) {
        let hx = who
            .map(str::to_string)
            .or_else(|| self.source.default_host());
        let h = hx
            .as_deref()
            .map(|x| self.source.host(x, now))
            .unwrap_or_default();
        (hx, h)
    }

    /// `decide`: the broker's own host.
    pub fn decide(&self, xuid: &str, now: f64) -> Decision {
        let (c, b, i, _) = self.decide_for(xuid, None, false, now);
        (c, b, i)
    }

    /// `_decide(xuid, source, admin)`: -> (status, body, invite, the host's facts).
    pub fn decide_for(
        &self,
        xuid: &str,
        who: Option<&str>,
        admin: bool,
        now: f64,
    ) -> (u16, Map<String, J>, Option<[u8; INVITE_SIZE]>, HostFacts) {
        if !admin {
            if let Some(f) = &self.cfg.friends {
                if !f.contains(xuid) {
                    return (403, refusal("not_invited"), None, HostFacts::default());
                }
            }
        }
        let (hx, host) = self.host_of(who, now);
        let Some(session) = host.session.filter(|_| host.online) else {
            let b = with(
                refusal("host_not_in_world"),
                &[("host_online", json!(host.online))],
            );
            return (404, b, None, host);
        };
        let friend = self
            .source
            .friend(hx.as_deref().unwrap_or("0000000000000000"), xuid, now);
        let members = host.members;
        let free = self.cfg.capacity - members;
        let b = base(members, self.cfg.capacity, &host);
        let no = |code: u16, reason: &str, extra: &[(&str, J)]| {
            let m = with(
                with(
                    b.clone(),
                    &[("ok", json!(false)), ("reason", json!(reason))],
                ),
                extra,
            );
            (code, m, None, host.clone())
        };
        if friend.member {
            return no(409, "already_in", &[]);
        }
        if friend.joining {
            return no(409, "already_joining", &[]);
        }
        if free <= 0 {
            return no(409, "fireteam_full", &[]);
        }
        let Some(age) = friend.selected_age else {
            return no(425, "friend_not_signed_in", &[("retry_after", json!(5))]);
        };
        if age < self.cfg.settle_s {
            let r = ((self.cfg.settle_s - age) as i64 + 1).max(1);
            return no(425, "friend_not_in_orbit_yet", &[("retry_after", json!(r))]);
        }
        if let Some(h) = host.instance_age {
            if h < self.cfg.host_settle_s {
                let r = ((self.cfg.host_settle_s - h) as i64 + 1).max(1);
                return no(425, "host_not_settled", &[("retry_after", json!(r))]);
            }
        }
        let inviter = host
            .xuid
            .as_deref()
            .and_then(|x| u64::from_str_radix(x, 16).ok())
            .unwrap_or(0);
        let invitee = u64::from_str_radix(xuid, 16).unwrap_or(0);
        let inv = build_invite(inviter, invitee, &session);
        let mut m = with(b, &[("ok", json!(true)), ("etag", json!(etag_of(&inv)))]);
        m.extend(invite_info(&inv));
        (200, m, Some(inv), host)
    }

    /// `status`: what /v1/status answers.
    pub fn status(&self, xuid: &str, now: f64) -> J {
        let (hx, host) = self.host_of(None, now);
        let friend = self
            .source
            .friend(hx.as_deref().unwrap_or("0000000000000000"), xuid, now);
        let members = host.members;
        let (code, body, _) = self.decide(xuid, now);
        let (served, acks) = self.with_st(|s| {
            let a: Vec<J> = s
                .acks
                .iter()
                .filter(|a| a["xuid"] == json!(xuid))
                .cloned()
                .collect();
            let n = a.len();
            (
                s.served.get(xuid).copied().unwrap_or(0),
                a[n.saturating_sub(3)..].to_vec(),
            )
        });
        json!({"ok": true, "you": xuid,
               "host": {"name": host.name, "online": host.online, "members": members, "capacity": self.cfg.capacity,
                        "open": (self.cfg.capacity - members).max(0), "session_published": host.session.is_some()},
               "friend": {"known": friend.known, "selected_age": friend.selected_age, "member": friend.member},
               "invite_ready": code == 200, "reason": if code == 200 { J::Null } else { reason_of(&body) },
               "served": served, "acks": acks, "auto_invite": self.cfg.auto_invite, "pending": self.pending_for(xuid, now)})
    }

    /// One round of `invite`'s long poll: Some(answer) when it is final at `now` (an accepted roster invite, a new automatic
    /// invite, or the deadline passed), None = wait for [`Broker::notify`] (or up to a second) and ask again.
    pub fn invite_poll(
        &self,
        xuid: &str,
        etag: Option<&str>,
        now: f64,
        deadline: f64,
    ) -> Option<Decision> {
        if let Some(r) = self.take_ready(xuid, etag) {
            return Some(r);
        }
        if !self.cfg.auto_invite {
            return (now >= deadline).then(|| {
                (
                    204,
                    with(
                        Map::new(),
                        &[("ok", json!(true)), ("reason", json!("no_roster_invite"))],
                    ),
                    None,
                )
            });
        }
        let (code, body, inv, host) = self.decide_for(xuid, None, false, now);
        let et = body.get("etag").and_then(J::as_str).map(str::to_string);
        if let (200, Some(inv), Some(et)) = (code, inv, et.as_deref()) {
            if Some(et) != etag {
                self.with_st(|s| {
                    *s.served.entry(xuid.to_string()).or_default() += 1;
                    s.invited.insert(
                        xuid.to_string(),
                        Invited {
                            host: host.xuid.clone().unwrap_or_default().to_uppercase(),
                            etag: et.to_string(),
                            t: r1(now),
                            acked: false,
                            instance_id: host.instance_id,
                            orbit: false,
                        },
                    );
                });
                self.line(vec![
                    ("what", json!("invite_served")),
                    ("xuid", json!(xuid)),
                    ("etag", json!(et)),
                    ("members", body["members"].clone()),
                    ("open", body["open"].clone()),
                ]);
                let out = with(
                    body,
                    &[
                        (
                            "invite_b64",
                            json!(base64::engine::general_purpose::STANDARD.encode(inv)),
                        ),
                        ("line", json!(invite_line(&inv))),
                    ],
                );
                return Some((200, out, Some(inv)));
            }
        }
        if now >= deadline {
            if code == 200 {
                return Some((
                    204,
                    with(
                        Map::new(),
                        &[("ok", json!(true)), ("reason", json!("unchanged"))],
                    ),
                    None,
                ));
            }
            return Some((code, body, None));
        }
        None
    }

    /// `invite` with wait 0 (the synchronous form; the HTTP side waits between polls).
    pub fn invite_now(&self, xuid: &str, etag: Option<&str>, now: f64) -> Decision {
        self.invite_poll(xuid, etag, now, now)
            .unwrap_or_else(|| (204, Map::new(), None))
    }

    pub fn ack(&self, xuid: &str, etag: &str, state: &str, now: f64) -> J {
        let etag: String = etag.chars().take(32).collect();
        let state: String = state.chars().take(16).collect();
        let rec = json!({"xuid": xuid, "etag": etag, "state": state, "t": r1(now)});
        self.with_st(|s| {
            s.acks.push(rec.clone());
            let n = s.acks.len();
            if n > 50 {
                s.acks.drain(..n - 50);
            }
            if let Some(i) = s.invited.get_mut(xuid) {
                if i.etag == etag {
                    i.acked = true;
                }
            }
        });
        self.line(vec![
            ("what", json!("ack")),
            ("xuid", json!(xuid)),
            ("etag", json!(etag)),
            ("state", json!(state)),
            ("t", json!(r1(now))),
        ]);
        self.notify.notify_waiters();
        rec
    }

    /// `expire`: drops the pending roster invites past their time. -> the dropped records.
    pub fn expire(&self, now: f64) -> Vec<J> {
        let gone: Vec<Pending> = self.with_st(|s| {
            let ids: Vec<String> = s
                .pending
                .values()
                .filter(|p| p.expires <= now)
                .map(|p| p.id.clone())
                .collect();
            ids.iter().filter_map(|i| s.pending.remove(i)).collect()
        });
        for p in &gone {
            self.line(vec![
                ("what", json!("roster_invite_expired")),
                ("id", json!(p.id)),
                ("inviter", json!(p.inviter)),
                ("target", json!(p.target)),
            ]);
        }
        gone.iter().map(Pending::to_json).collect()
    }

    pub fn pending_for(&self, target: &str, now: f64) -> J {
        self.with_st(|s| {
            J::Array(
                s.pending
                    .values()
                    .filter(|p| p.target == target && p.expires > now)
                    .map(|p| json!({"id": p.id, "inviter": p.inviter, "age_s": r1(now - p.t), "accepted": p.accepted}))
                    .collect(),
            )
        })
    }

    /// `request`: a roster invite from `inviter` (the caller's bound identity) to `target`, decided for the inviter's own
    /// fireteam. -> (status, body); body "id" names the pending invite. A target still settling (425) is pending too.
    pub fn request(&self, inviter: &str, target: &str, now: f64) -> (u16, Map<String, J>) {
        let inviter = inviter.to_uppercase();
        let target = target.to_uppercase();
        if !is_xuid(&target) {
            return (400, refusal("bad_target"));
        }
        if inviter == target {
            return (400, refusal("self"));
        }
        let limited = self.with_st(|s| {
            let mut times: Vec<f64> = s
                .requests
                .get(&inviter)
                .map(|v| v.iter().copied().filter(|t| now - t < 60.0).collect())
                .unwrap_or_default();
            if times.len() >= self.cfg.rate_per_min {
                s.requests.insert(inviter.clone(), times);
                return true;
            }
            times.push(now);
            s.requests.insert(inviter.clone(), times);
            false
        });
        if limited {
            return (429, refusal("rate_limited"));
        }
        let (code, body, _inv, _host) = self.decide_for(&target, Some(&inviter), false, now);
        if code != 200 && code != 425 {
            self.line(vec![
                ("what", json!("roster_invite_refused")),
                ("inviter", json!(inviter)),
                ("target", json!(target)),
                ("reason", reason_of(&body)),
            ]);
            return (code, body);
        }
        let ttl = self.cfg.invite_ttl_s;
        let repeat = self.with_st(|s| {
            for p in s.pending.values_mut() {
                if p.inviter == inviter && p.target == target && p.expires > now {
                    p.expires = now + ttl;
                    return Some(p.id.clone());
                }
            }
            None
        });
        if let Some(id) = repeat {
            return (
                200,
                with(
                    Map::new(),
                    &[
                        ("ok", json!(true)),
                        ("id", json!(id)),
                        ("repeat", json!(true)),
                        ("inviter", json!(inviter)),
                        ("target", json!(target)),
                        ("ttl_s", json!(ttl)),
                    ],
                ),
            );
        }
        let pid = hex(&sha1(format!("{inviter}:{target}:{now:.6}").as_bytes()))[..12].to_string();
        self.with_st(|s| {
            s.pending.insert(
                pid.clone(),
                Pending {
                    id: pid.clone(),
                    inviter: inviter.clone(),
                    target: target.clone(),
                    t: now,
                    expires: now + ttl,
                    accepted: false,
                },
            );
        });
        let decided = match body.get("reason") {
            Some(J::String(r)) if !r.is_empty() => json!(r),
            _ => json!("ready"),
        };
        self.line(vec![
            ("what", json!("roster_invite_requested")),
            ("id", json!(pid)),
            ("inviter", json!(inviter)),
            ("target", json!(target)),
            ("decided", decided),
        ]);
        (
            200,
            with(
                Map::new(),
                &[
                    ("ok", json!(true)),
                    ("id", json!(pid)),
                    ("inviter", json!(inviter)),
                    ("target", json!(target)),
                    ("ttl_s", json!(ttl)),
                ],
            ),
        )
    }

    /// `accept`: the target took roster invite `pid`; decided again now for the inviter. `deliver` "ready" keeps the bytes for
    /// the target's GET /v1/invite, "notice" leaves the delivery to the caller.
    pub fn accept(&self, target: &str, pid: &str, deliver: &str, now: f64) -> Decision {
        let target = target.to_uppercase();
        enum Found {
            None,
            Expired,
            Some(Pending),
        }
        let found = self.with_st(|s| match s.pending.get(pid) {
            None => Found::None,
            Some(p) if p.expires <= now => {
                s.pending.remove(pid);
                Found::Expired
            }
            Some(p) => Found::Some(p.clone()),
        });
        let p = match found {
            Found::Expired => return (410, refusal("expired"), None),
            Found::None => return (404, refusal("no_such_invite"), None),
            Found::Some(p) => p,
        };
        if p.target != target {
            self.line(vec![
                ("what", json!("roster_accept_foreign")),
                ("id", json!(pid)),
                ("by", json!(target)),
                ("target", json!(p.target)),
            ]);
            return (403, refusal("not_yours"), None);
        }
        self.with_st(|s| {
            if let Some(q) = s.pending.get_mut(pid) {
                q.accepted = true;
            }
        });
        let (code, body, inv, host) = self.decide_for(&target, Some(&p.inviter), false, now);
        if code == 425 {
            return (425, body, None);
        }
        self.with_st(|s| s.pending.remove(pid));
        let (200, Some(inv)) = (code, inv) else {
            self.line(vec![
                ("what", json!("roster_invite_refused")),
                ("id", json!(pid)),
                ("inviter", json!(p.inviter)),
                ("target", json!(target)),
                ("reason", reason_of(&body)),
                ("at", json!("accept")),
            ]);
            return (code, body, None);
        };
        let etag = body["etag"].as_str().unwrap_or("").to_string();
        let members = body["members"].clone();
        let out = with(
            body,
            &[
                (
                    "invite_b64",
                    json!(base64::engine::general_purpose::STANDARD.encode(inv)),
                ),
                ("line", json!(invite_line(&inv))),
                ("inviter", json!(p.inviter)),
            ],
        );
        self.with_st(|s| {
            *s.served.entry(target.clone()).or_default() += 1;
            s.invited.insert(
                target.clone(),
                Invited {
                    host: p.inviter.clone(),
                    etag: etag.clone(),
                    t: r1(now),
                    acked: false,
                    instance_id: host.instance_id,
                    orbit: host.orbit,
                },
            );
            if deliver == "ready" {
                s.ready
                    .insert(target.clone(), (etag.clone(), inv, out.clone()));
            }
        });
        if deliver == "ready" {
            self.notify.notify_waiters();
        }
        self.line(vec![
            ("what", json!("roster_invite_accepted")),
            ("id", json!(pid)),
            ("inviter", json!(p.inviter)),
            ("target", json!(target)),
            ("etag", json!(etag)),
            ("members", members),
            ("deliver", json!(deliver)),
            ("orbit", if host.orbit { json!(true) } else { J::Null }),
        ]);
        (200, out, Some(inv))
    }

    /// PLAN_SA SA1 `admin_invite`: an invite into HOST's own fireteam for INVITEE, made by the admin layer (no friends list,
    /// deny list, rate limit or auto_invite; the settle waits unless `force`).
    pub fn admin_invite(
        &self,
        host_xuid: &str,
        invitee_xuid: &str,
        deliver: &str,
        force: bool,
        now: f64,
    ) -> Decision {
        let host = host_xuid.to_uppercase();
        let invitee = invitee_xuid.to_uppercase();
        if !is_xuid(&host) || !is_xuid(&invitee) {
            return (400, refusal("bad_target"), None);
        }
        if host == invitee {
            return (400, refusal("self"), None);
        }
        let (mut code, mut body, mut inv, info) = self.decide_for(&invitee, Some(&host), true, now);
        if code == 425 && force {
            if let Some(session) = info.session {
                let i = build_invite(
                    info.xuid
                        .as_deref()
                        .and_then(|x| u64::from_str_radix(x, 16).ok())
                        .unwrap_or(0),
                    u64::from_str_radix(&invitee, 16).unwrap_or(0),
                    &session,
                );
                let forced = reason_of(&body);
                body.remove("reason");
                body.remove("retry_after");
                body.insert("ok".into(), json!(true));
                body.insert("etag".into(), json!(etag_of(&i)));
                body.insert("forced".into(), forced);
                body.extend(invite_info(&i));
                code = 200;
                inv = Some(i);
            }
        }
        let (200, Some(inv)) = (code, inv) else {
            self.line(vec![
                ("what", json!("admin_invite_refused")),
                ("host", json!(host)),
                ("invitee", json!(invitee)),
                ("reason", reason_of(&body)),
            ]);
            return (code, body, None);
        };
        let etag = body["etag"].as_str().unwrap_or("").to_string();
        let members = body.get("members").cloned().unwrap_or(J::Null);
        let forced = body.get("forced").cloned().unwrap_or(J::Null);
        let out = with(
            body,
            &[
                (
                    "invite_b64",
                    json!(base64::engine::general_purpose::STANDARD.encode(inv)),
                ),
                ("line", json!(invite_line(&inv))),
                ("inviter", json!(host)),
            ],
        );
        self.with_st(|s| {
            *s.served.entry(invitee.clone()).or_default() += 1;
            s.invited.insert(
                invitee.clone(),
                Invited {
                    host: host.clone(),
                    etag: etag.clone(),
                    t: r1(now),
                    acked: false,
                    instance_id: info.instance_id,
                    orbit: false,
                },
            );
            if deliver == "ready" {
                s.ready
                    .insert(invitee.clone(), (etag.clone(), inv, out.clone()));
            }
        });
        if deliver == "ready" {
            self.notify.notify_waiters();
        }
        self.line(vec![
            ("what", json!("admin_invite")),
            ("host", json!(host)),
            ("invitee", json!(invitee)),
            ("etag", json!(etag)),
            ("members", members),
            ("deliver", json!(deliver)),
            ("forced", forced),
        ]);
        (200, out, Some(inv))
    }

    /// `_take_ready`: an accepted roster / admin invite for GET /v1/invite.
    pub fn take_ready(&self, xuid: &str, etag: Option<&str>) -> Option<Decision> {
        let r = self.with_st(|s| {
            let r = s.ready.get(xuid)?;
            if Some(r.0.as_str()) == etag {
                return None;
            }
            s.ready.remove(xuid)
        })?;
        self.line(vec![
            ("what", json!("invite_served")),
            ("xuid", json!(xuid)),
            ("etag", json!(r.0)),
            ("via", json!("roster")),
        ]);
        Some((200, r.2, Some(r.1)))
    }

    /// SECURITY_AUDIT B2 `invited_by`: this broker served `claimant` an invite from `leader` and the host instance it was for
    /// still exists (an orbit invite's record: record_s).
    pub fn invited_by(&self, claimant: &str, leader: &str, now: f64) -> bool {
        let claimant = claimant.to_uppercase();
        let leader = leader.to_uppercase();
        let Some(inv) = self.with_st(|s| s.invited.get(&claimant).cloned()) else {
            return false;
        };
        if leader.is_empty() || inv.host != leader {
            return false;
        }
        if let Some(id) = inv.instance_id {
            if !self.source.instance_alive(id) {
                self.forget(&claimant, "the host's instance ended", Some(id));
                return false;
            }
        }
        if inv.instance_id.is_none() && inv.orbit && now - inv.t > self.cfg.orbit_record_s {
            self.forget(&claimant, "the orbit invite's record ran out", None);
            return false;
        }
        true
    }

    /// `forget`: drops `xuid`'s invite record (only the one for `instance_id` when given). -> one was dropped.
    pub fn forget(&self, xuid: &str, why: &str, instance_id: Option<u64>) -> bool {
        let x = xuid.to_uppercase();
        let gone = self.with_st(|s| {
            let inv = s.invited.get(&x)?;
            if instance_id.is_some() && inv.instance_id != instance_id {
                return None;
            }
            s.invited.remove(&x)
        });
        let Some(inv) = gone else {
            return false;
        };
        self.line(vec![
            ("what", json!("invite_forgotten")),
            ("xuid", json!(x)),
            ("host", json!(inv.host)),
            ("why", json!(why)),
        ]);
        true
    }

    /// `rate_ok`: at most `limit` HTTP requests per `window` s per address.
    pub fn rate_ok(&self, ip: &str, limit: u64, window: f64, now: f64) -> bool {
        self.with_st(|s| match s.rate.get_mut(ip) {
            Some(w) if now - w.0 <= window => {
                w.1 += 1;
                w.1 <= limit
            }
            _ => {
                s.rate.insert(ip.to_string(), (now, 1));
                true
            }
        })
    }

    /// Whether any invite record exists (tests / stats).
    pub fn invited_count(&self) -> usize {
        self.with_st(|s| s.invited.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binds() {
        for (a, ok) in [
            ("127.0.0.1", true),
            ("0.0.0.0", false),
            ("10.1.2.3", true),
            ("100.64.1.1", true),
            ("100.128.0.1", false),
            ("8.8.8.8", false),
        ] {
            assert_eq!(check_bind(a.parse().unwrap(), false), ok, "{a}");
        }
    }

    #[test]
    fn secret_file() {
        let d = std::env::temp_dir().join(format!("frontier-broker-{}", std::process::id()));
        let p = d.join("sub").join("secret");
        let a = load_secret(&p, true).unwrap().unwrap();
        let b = load_secret(&p, true).unwrap().unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), 32);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
