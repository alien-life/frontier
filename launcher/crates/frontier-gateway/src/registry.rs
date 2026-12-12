//! Live sessions: one per account id, indexed by virtual IP for peer relaying.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

use crate::relay::Link;

pub struct Session {
    pub conn_id: u64,
    pub vip: u32,
    /// The ticket's XUID (16 upper-case hex digits) and gamertag.
    pub xuid: String,
    pub tag: String,
    pub conn: Arc<Link>,
    /// Sending a reason here makes the session's control task send `Bye{reason}` and close.
    pub kick: mpsc::Sender<String>,
}

#[derive(Default)]
pub struct Registry {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    by_aid: HashMap<u64, Session>,
    by_vip: HashMap<u32, u64>,
}

impl Registry {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Installs `s` for `aid`; returns the session it replaced, if any.
    pub fn register(&self, aid: u64, s: Session) -> Option<Session> {
        let mut g = self.lock();
        g.by_vip.insert(s.vip, aid);
        g.by_aid.insert(aid, s)
    }

    /// Removes `aid`'s session if it is still the one `conn_id` installed (a replaced connection leaves the new one alone).
    pub fn remove_if(&self, aid: u64, conn_id: u64) {
        let mut g = self.lock();
        if g.by_aid.get(&aid).is_some_and(|s| s.conn_id == conn_id) {
            if let Some(s) = g.by_aid.remove(&aid) {
                if g.by_vip.get(&s.vip) == Some(&aid) {
                    g.by_vip.remove(&s.vip);
                }
            }
        }
    }

    /// The gamertag of the signed-in console with this XUID (16 hex digits, any case).
    pub fn tag_for_xuid(&self, xuid: &str) -> Option<String> {
        let g = self.lock();
        g.by_aid.values().find(|s| s.xuid.eq_ignore_ascii_case(xuid)).map(|s| s.tag.clone())
    }

    /// The connection of the console that owns `vip`, if it is signed in.
    pub fn conn_for_vip(&self, vip: u32) -> Option<Arc<Link>> {
        let g = self.lock();
        let aid = g.by_vip.get(&vip)?;
        g.by_aid.get(aid).map(|s| s.conn.clone())
    }
}
