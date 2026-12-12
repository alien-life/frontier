//! frontier-world's Rules for the server's own readers (/give, the sandbox control's `catalog`): built from the live settings once per
//! settings version, as WorldService::rules does for its players (that cache is private to frontier-world).

use std::sync::{Arc, Mutex};

use frontier_shell::Settings;

pub struct RulesCache {
    rx: tokio::sync::watch::Receiver<Arc<Settings>>,
    cur: Mutex<Option<(Arc<Settings>, Arc<frontier_world::Rules>)>>,
}

impl RulesCache {
    pub fn new(rx: tokio::sync::watch::Receiver<Arc<Settings>>) -> RulesCache {
        RulesCache {
            rx,
            cur: Mutex::new(None),
        }
    }

    /// The Rules of the current settings (None when they do not build: the WorldServer logs that itself).
    pub fn get(&self) -> Option<Arc<frontier_world::Rules>> {
        let cur = self.rx.borrow().clone();
        let mut c = self.cur.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((s, r)) = c.as_ref() {
            if Arc::ptr_eq(s, &cur) {
                return Some(r.clone());
            }
        }
        let bap = cur.bap().map().cloned().unwrap_or_default();
        let r = Arc::new(
            frontier_world::Rules::new(&bap, &frontier_world::service::content_root(&bap)).ok()?,
        );
        *c = Some((cur, r.clone()));
        Some(r)
    }
}
