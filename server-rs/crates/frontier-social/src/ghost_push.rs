//! PT5-B2 the Ghost light push (XeniaDestiny/server/handlers/ghost_light_x360.py `on_tick_hook` / `_send` / `_on_reply`): which boxes a
//! console's Ghost light uses is decided in the instance (frontier-features ghost.rs, X3), which publishes the custom world event
//! "ghost_light" {account_id, key: [activity, period], boxes, names} per member whenever the key or the boxes change. This module pushes
//! it: the hub request {"type": "ghost_light", "req", "boxes"} to a console with the `ghost_light` cap, acknowledged by
//! {"reply": "ghost_light", "ok": true, "count": k} with k = the number sent; retried every retry_s for fast_tries, then every
//! slow_retry_s; once acknowledged, sent again every heartbeat_s (a restarted Xenia gets it back). Stops when the member leaves its
//! instance (MemberLeft) or has no notice connection. One entry per player (the Python's "one owning link": the newest set wins).
//! `ghost_light` lines (what = activity / push / reply / caps / data_changed / stop).

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use crate::admin::{num, LogFn};
use crate::hub::{Env, Hub};

pub const CAP: &str = "ghost_light";

#[derive(Debug, Clone)]
struct Ent {
    key: Value,
    boxes: Vec<Value>,
    names: Value,
    acked: bool,
    next: f64,
    tries: u64,
    last_ok: f64,
    req: u64,
    /// generation of the set (a reply to an older set is stale)
    gen: u64,
}

pub struct GhostPush {
    cfg: Map<String, Value>,
    hub: Arc<dyn Hub>,
    env: Arc<dyn Env>,
    log: LogFn,
    players: Mutex<HashMap<String, Ent>>,
    no_caps_logged: Mutex<BTreeSet<String>>,
    gen: Mutex<u64>,
}

/// `xdr_ghost_light` (None = off)
pub fn config(bap: &Map<String, Value>) -> Option<Map<String, Value>> {
    let raw = bap.get("xdr_ghost_light")?.as_object()?;
    if raw
        .get("on")
        .is_some_and(|v| !frontier_shell::config::truthy(v))
    {
        return None;
    }
    let mut cfg = json!({"heartbeat_s": 120.0, "retry_s": 3.0, "fast_tries": 10, "slow_retry_s": 30.0, "ack_timeout_s": 5.0, "throttle_s": 1.0})
        .as_object()
        .cloned()
        .unwrap_or_default();
    cfg.extend(raw.clone());
    Some(cfg)
}

impl GhostPush {
    pub fn new(
        cfg: Map<String, Value>,
        hub: Arc<dyn Hub>,
        env: Arc<dyn Env>,
        log: LogFn,
    ) -> Arc<GhostPush> {
        Arc::new(GhostPush {
            cfg,
            hub,
            env,
            log,
            players: Mutex::new(HashMap::new()),
            no_caps_logged: Mutex::new(BTreeSet::new()),
            gen: Mutex::new(0),
        })
    }
    fn f(&self, k: &str, d: f64) -> f64 {
        self.cfg.get(k).and_then(num).unwrap_or(d)
    }
    fn line(&self, what: &str, f: Vec<(&str, Value)>) {
        let mut v: Vec<(String, Value)> = vec![("what".into(), json!(what))];
        v.extend(f.into_iter().map(|(k, v)| (k.to_string(), v)));
        (self.log)("ghost_light", v);
    }
    pub fn throttle_s(&self) -> f64 {
        self.f("throttle_s", 1.0).max(0.1)
    }

    /// The instance's "ghost_light" event for `xuid`: a new set (or the same set again: nothing changes).
    pub fn on_set(self: &Arc<Self>, xuid: &str, key: Value, boxes: Vec<Value>, names: Value) {
        let x = xuid.to_ascii_uppercase();
        let gen = {
            let mut g = self.gen.lock().unwrap_or_else(|e| e.into_inner());
            *g += 1;
            *g
        };
        {
            let mut p = self.players.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(e) = p.get(&x) {
                if e.key == key && e.boxes == boxes {
                    return;
                }
            }
            let data_changed = p.get(&x).is_some_and(|e| e.key == key);
            p.insert(
                x.clone(),
                Ent {
                    key: key.clone(),
                    boxes: boxes.clone(),
                    names,
                    acked: false,
                    next: 0.0,
                    tries: 0,
                    last_ok: 0.0,
                    req: 0,
                    gen,
                },
            );
            drop(p);
            if data_changed {
                self.line(
                    "data_changed",
                    vec![
                        ("player", json!(x)),
                        ("key", key.clone()),
                        ("boxes", json!(boxes.len())),
                    ],
                );
            } else {
                self.line(
                    "activity",
                    vec![
                        ("player", json!(x)),
                        ("key", key.clone()),
                        ("boxes", json!(boxes.len())),
                        ("owner_changed", json!(false)),
                        (
                            "hint",
                            json!("PT5-B2: the set of this activity and time of day"),
                        ),
                    ],
                );
            }
        }
        self.tick();
    }

    /// The member left its instance: no more pushes until the next set.
    pub fn stop(&self, xuid: &str) {
        if self
            .players
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&xuid.to_ascii_uppercase())
            .is_some()
        {
            self.line("stop", vec![("player", json!(xuid.to_ascii_uppercase()))]);
        }
    }

    /// One round (every throttle_s): every due set is sent. -> requests sent
    pub fn tick(self: &Arc<Self>) -> usize {
        let now = self.env.now();
        let due: Vec<(String, Ent)> = {
            let p = self.players.lock().unwrap_or_else(|e| e.into_inner());
            p.iter()
                .filter(|(_, e)| {
                    (!e.acked && now >= e.next)
                        || (e.acked && now - e.last_ok >= self.f("heartbeat_s", 120.0))
                })
                .map(|(k, e)| (k.clone(), e.clone()))
                .collect()
        };
        let mut n = 0;
        for (x, e) in due {
            if self.hub.connections(&x) == 0 {
                continue;
            }
            if !self.hub.caps(&x).iter().any(|c| c == CAP) {
                if self
                    .no_caps_logged
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(x.clone())
                {
                    self.line(
                        "caps",
                        vec![
                            ("player", json!(x)),
                            ("has_cap", json!(false)),
                            (
                                "why",
                                json!("the console's hello lacks ghost_light: no set sent"),
                            ),
                        ],
                    );
                }
                continue;
            }
            self.send(&x, &e, now);
            n += 1;
        }
        n
    }

    fn send(self: &Arc<Self>, x: &str, e: &Ent, now: f64) {
        let mut payload = Map::new();
        payload.insert("boxes".into(), json!(e.boxes));
        let count = e.boxes.len();
        let fut = self
            .hub
            .request(x, CAP, payload, self.f("ack_timeout_s", 5.0));
        let tries = {
            let mut p = self.players.lock().unwrap_or_else(|e| e.into_inner());
            let Some(ent) = p.get_mut(x).filter(|ent| ent.gen == e.gen) else {
                return;
            };
            ent.req = u64::from(fut.is_some());
            ent.tries += 1;
            let fast = self.f("fast_tries", 10.0) as u64;
            ent.next = now
                + if ent.tries <= fast {
                    self.f("retry_s", 3.0)
                } else {
                    self.f("slow_retry_s", 30.0)
                };
            if ent.acked {
                ent.last_ok = now; // a heartbeat: the next one heartbeat_s later even if this reply is lost
            }
            ent.tries
        };
        self.line(
            "push",
            vec![
                ("player", json!(x)),
                ("key", e.key.clone()),
                ("boxes", json!(count)),
                ("tries", json!(tries)),
                (
                    "names",
                    if fut.is_some() {
                        e.names.clone()
                    } else {
                        Value::Null
                    },
                ),
                (
                    "why",
                    if fut.is_some() {
                        Value::Null
                    } else {
                        json!("no connection (retry)")
                    },
                ),
            ],
        );
        let Some(fut) = fut else { return };
        let me = self.clone();
        let (pl, gen, key) = (x.to_string(), e.gen, e.key.clone());
        let task = Box::pin(async move {
            let reply = fut.await;
            me.on_reply(&pl, gen, &key, count, reply);
        });
        if let Err(t) = spawn_or_back(&*self.env, task) {
            drop(t);
        }
    }

    /// `_on_reply`
    pub fn on_reply(&self, x: &str, gen: u64, key: &Value, count: usize, msg: Option<Value>) {
        let now = self.env.now();
        let mut p = self.players.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ent) = p.get_mut(x).filter(|e| e.gen == gen) else {
            return;
        };
        let Some(m) = msg else {
            ent.acked = false;
            drop(p);
            self.line(
                "reply",
                vec![
                    ("player", json!(x)),
                    ("key", key.clone()),
                    ("ok", json!(false)),
                    ("why", json!("no reply in time (retry)")),
                ],
            );
            return;
        };
        let good = m.get("ok").is_some_and(frontier_shell::config::truthy)
            && m.get("count").and_then(num).map(|c| c as i64) == Some(count as i64);
        ent.acked = good;
        if good {
            ent.last_ok = now;
            ent.tries = 0;
        }
        drop(p);
        self.line(
            "reply",
            vec![
                ("player", json!(x)),
                ("key", key.clone()),
                ("ok", json!(good)),
                ("count", m.get("count").cloned().unwrap_or(Value::Null)),
                ("sent", json!(count)),
                (
                    "why",
                    if good {
                        Value::Null
                    } else {
                        json!("the client refused the set or counted another number")
                    },
                ),
            ],
        );
    }

    /// For tests: (acked, tries) of a player's entry.
    pub fn state(&self, xuid: &str) -> Option<(bool, u64)> {
        self.players
            .lock()
            .ok()?
            .get(&xuid.to_ascii_uppercase())
            .map(|e| (e.acked, e.tries))
    }
}

fn spawn_or_back(
    env: &dyn Env,
    fut: crate::hub::BoxFuture<()>,
) -> Result<(), crate::hub::BoxFuture<()>> {
    let slot = Arc::new(Mutex::new(Some(fut)));
    let s2 = slot.clone();
    let w: crate::hub::BoxFuture<()> = Box::pin(async move {
        let f = s2.lock().ok().and_then(|mut g| g.take());
        if let Some(f) = f {
            f.await;
        }
    });
    if env.spawn(w) {
        return Ok(());
    }
    match slot.lock().ok().and_then(|mut g| g.take()) {
        Some(f) => Err(f),
        None => Ok(()),
    }
}
