//! The notice hub as the social services use it ([`Hub`]), implemented for the shell's [`NoticeHub`] (notice_x360.py `Hub`), and
//! the clock / task environment ([`Env`]). Tests replace both (the Python's tests did the same with FakeHub and a fake clock).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use frontier_shell::NoticeHub;
use serde_json::{Map, Value};

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// A client event subscriber: (player, event line).
pub type EventFn = Arc<dyn Fn(&str, &Value) + Send + Sync>;

pub trait Hub: Send + Sync + 'static {
    fn players(&self) -> Vec<String>;
    fn caps(&self, player: &str) -> Vec<String>;
    fn connections(&self, player: &str) -> usize;
    /// `Hub.send` (a message with a "type") -> connections reached
    fn send(&self, player: &str, msg: &Value) -> usize;
    /// `Hub.show(player, nid, title, sub, ttl_s=ttl)` (style default, no countdown, no class)
    fn show(&self, player: &str, nid: &str, title: &str, sub: &str, ttl_s: f64) -> usize;
    /// `Hub.request` with a callback: None = the player has no connection (nothing sent); else the reply (None after the timeout)
    fn request(
        &self,
        player: &str,
        kind: &str,
        payload: Map<String, Value>,
        timeout_s: f64,
    ) -> Option<BoxFuture<Option<Value>>>;
    /// `Hub.request` without a callback (fire and forget) -> sent
    fn request_noreply(&self, player: &str, kind: &str, payload: Map<String, Value>) -> bool;
    /// `Hub.link_ids`: an identity of the player's current connections (a reconnect changes it)
    fn link_ids(&self, player: &str) -> Vec<u64> {
        vec![if self.connections(player) > 0 { 0 } else { 1 }]
    }
    /// admin_x360 `link_status`: (connections the gateway's SRX1 line bound to this XUID, the others)
    fn link_status(&self, player: &str) -> (usize, usize) {
        (0, self.connections(player))
    }
    /// the hub binds by the gateway's SRX1 line (identity_from / require_identity)
    fn identity_world(&self) -> bool {
        false
    }
    fn subscribe(&self, kind: &str, key: &str, f: Option<EventFn>);
}

impl Hub for NoticeHub {
    fn players(&self) -> Vec<String> {
        NoticeHub::players(self)
    }
    fn caps(&self, player: &str) -> Vec<String> {
        NoticeHub::caps(self, player)
    }
    fn connections(&self, player: &str) -> usize {
        NoticeHub::connections(self, player)
    }
    fn send(&self, player: &str, msg: &Value) -> usize {
        NoticeHub::send(self, player, msg)
    }
    fn show(&self, player: &str, nid: &str, title: &str, sub: &str, ttl_s: f64) -> usize {
        NoticeHub::show(self, player, nid, title, sub, None, ttl_s, "default", None)
    }
    fn request(
        &self,
        player: &str,
        kind: &str,
        payload: Map<String, Value>,
        timeout_s: f64,
    ) -> Option<BoxFuture<Option<Value>>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let n = NoticeHub::request(
            self,
            player,
            kind,
            Some(payload),
            Some(Box::new(move |reply| {
                let _ = tx.send(reply);
            })),
            Duration::from_secs_f64(timeout_s.max(0.0)),
        );
        if n == 0 {
            return None;
        }
        Some(Box::pin(async move { rx.await.ok().flatten() }))
    }
    fn request_noreply(&self, player: &str, kind: &str, payload: Map<String, Value>) -> bool {
        NoticeHub::request(self, player, kind, Some(payload), None, Duration::ZERO) != 0
    }
    fn link_ids(&self, player: &str) -> Vec<u64> {
        NoticeHub::link_ids(self, player)
    }
    fn link_status(&self, player: &str) -> (usize, usize) {
        NoticeHub::link_status(self, player)
    }
    fn identity_world(&self) -> bool {
        NoticeHub::identity_world(self)
    }
    fn subscribe(&self, kind: &str, key: &str, f: Option<EventFn>) {
        let f = f.map(|f| -> frontier_shell::notice_hub::EventFn { f });
        NoticeHub::subscribe(self, kind, key, f)
    }
}

/// The clock and the task spawner. The Python's admin state took `clock` / `sleep` / `sync` the same way.
pub trait Env: Send + Sync + 'static {
    /// unix seconds
    fn now(&self) -> f64;
    fn sleep(&self, secs: f64) -> BoxFuture<()>;
    /// Run a background job. Tests return false and the caller awaits the job inline (the Python's `sync`).
    fn spawn(&self, fut: BoxFuture<()>) -> bool;
}

/// The server's environment: wall clock, tokio sleeps, tokio tasks on the current runtime.
pub struct RealEnv {
    pub rt: tokio::runtime::Handle,
}

impl RealEnv {
    pub fn current() -> RealEnv {
        RealEnv {
            rt: tokio::runtime::Handle::current(),
        }
    }
}

pub fn unix_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

impl Env for RealEnv {
    fn now(&self) -> f64 {
        unix_now()
    }
    fn sleep(&self, secs: f64) -> BoxFuture<()> {
        Box::pin(tokio::time::sleep(Duration::from_secs_f64(secs.max(0.0))))
    }
    fn spawn(&self, fut: BoxFuture<()>) -> bool {
        self.rt.spawn(fut);
        true
    }
}

/// Python `round(x, n)`: correctly rounded, ties to even on the exact binary value (round(3.125, 2) = 3.12). Rust's float formatting
/// does the same, so the digits are formatted and read back.
pub fn round_to(x: f64, n: i32) -> f64 {
    if !x.is_finite() || n < 0 {
        return x;
    }
    format!("{:.*}", n as usize, x).parse().unwrap_or(x)
}

/// `_hex16`: a 16-hex XUID, upper case, or None.
pub fn hex16(x: &str) -> Option<String> {
    let x = x.trim().to_ascii_uppercase();
    (x.len() == 16 && x.bytes().all(|b| b.is_ascii_hexdigit())).then_some(x)
}

/// A value as a JSON hex16 (the Python's `_hex16(v)` on any JSON value: str() first).
pub fn hex16_value(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => hex16(s),
        Value::Null => None,
        other => hex16(&other.to_string()),
    }
}
