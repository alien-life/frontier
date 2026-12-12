//! The scripted world of the reference runs (tools/admin_ref.py's FakeHub / Broker / Clock / accounts / instances), shared by the
//! parity tests: one state behind one lock, read through [`SocialFacts`] and [`Hub`], moved by [`SimEnv`]'s sleeps (the Python Clock).
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use frontier_social::facts::*;
use frontier_social::hub::{BoxFuture, Env, EventFn, Hub};
use serde_json::{json, Map, Value};

pub struct Inst {
    pub id: u64,
    pub key: Value,
    pub host_id: u64,
    pub age: f64,
    /// a fixed creation time (chat: the Python's monotonic `created` does not move with the fake clock); None = clock - age
    pub created: Option<f64>,
    /// (xuid, member index, bubble, identity)
    pub members: Vec<(String, i64, Option<i64>, String)>,
}

#[derive(Default)]
pub struct Conn {
    pub caps: BTreeSet<String>,
    /// (bound?) per connection
    pub conns: Vec<bool>,
}

pub type Hook = Box<dyn FnMut(&mut World) + Send>;

#[derive(Default)]
pub struct World {
    pub clock: f64,
    pub accounts: Vec<AccountView>,
    pub insts: Vec<Inst>,
    pub next_inst: u64,
    pub leaders: Vec<(i64, i64)>,
    pub conns: BTreeMap<String, Conn>,
    pub pos: BTreeMap<String, [f64; 3]>,
    pub ft: BTreeMap<String, Option<Value>>,
    pub snap: Option<[f64; 3]>,
    pub identity: bool,
    pub broker_on: bool,
    /// invitee -> (host, etag, instance id)
    pub invited: BTreeMap<String, (String, String, Option<u64>)>,
    pub ready: BTreeMap<String, String>,
    pub refuse: Option<(String, u16, Map<String, Value>)>,
    pub queued: Vec<(QueueKind, QueuedCommand)>,
    pub sent: Vec<Value>,
    pub reqs: Vec<Value>,
    pub hooks: Vec<Hook>,
    pub subs: BTreeMap<String, EventFn>,
    pub pvp: Vec<i64>,
    /// ghost_light requests: None = answer ok with the count, Some(n) = answer count n, "silent" = no reply
    pub ghost_count: Option<i64>,
    pub ghost_silent: bool,
    /// Y2: instance resets possible (the Python: instance_beacon_x360 loaded); the resets asked (instance id, requester, by)
    pub beacon: bool,
    pub resets: Vec<(u64, String, String)>,
    /// boss_actor_end's first ended boss per instance id
    pub ended: BTreeMap<u64, String>,
    /// CG-1: gifts possible (SocialFacts::give_item answers); the gives asked (to, query, n, by)
    pub gifts_on: bool,
    pub gives: Vec<(String, String, i64, String)>,
}

impl World {
    pub fn account(&self, x: &str) -> Option<&AccountView> {
        self.accounts.iter().find(|a| a.xuid == x)
    }
    pub fn inst_mut(&mut self, key: &Value) -> Option<&mut Inst> {
        self.insts.iter_mut().find(|i| &i.key == key)
    }
    pub fn add(&mut self, key: &Value, x: &str, bubble: Option<i64>, identity: Option<&str>) {
        let ident = identity.unwrap_or(x).to_string();
        if let Some(i) = self.inst_mut(key) {
            if !i.members.iter().any(|m| m.0 == x) {
                let idx = i.members.len() as i64;
                i.members.push((x.to_string(), idx, bubble, ident));
            }
        }
    }
    pub fn member_mut(
        &mut self,
        key: &Value,
        x: &str,
    ) -> Option<&mut (String, i64, Option<i64>, String)> {
        self.inst_mut(key)?.members.iter_mut().find(|m| m.0 == x)
    }
    fn view(&self, i: &Inst) -> InstanceView {
        InstanceView {
            id: i.id,
            key: i.key.clone(),
            activity_index: i.key.get(1).and_then(Value::as_i64),
            host_id: i.host_id,
            created: i.created.unwrap_or(self.clock - i.age),
            pending: 0,
            members: i
                .members
                .iter()
                .map(|(x, idx, b, ident)| MemberView {
                    index: Some(*idx),
                    xuid: Some(x.clone()),
                    identity: Some(ident.clone()),
                    character: self.account(x).and_then(|a| a.characters.first().cloned()),
                    bubble: *b,
                    machine: Some([2, 0, 0, 0, 0, 0, 0, *idx as u8]),
                })
                .collect(),
            reserved: Vec::new(),
        }
    }
    pub fn instances(&self) -> Vec<InstanceView> {
        self.insts.iter().map(|i| self.view(i)).collect()
    }
    fn instance_of(&self, x: &str) -> Option<u64> {
        self.insts
            .iter()
            .find(|i| i.members.iter().any(|m| m.0 == x))
            .map(|i| i.id)
    }
}

pub type Shared = Arc<Mutex<World>>;

pub struct Facts(pub Shared);
pub struct FakeHub(pub Shared);
pub struct SimEnv(pub Shared);

fn w(s: &Shared) -> std::sync::MutexGuard<'_, World> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

impl SocialFacts for Facts {
    fn accounts(&self) -> Vec<AccountView> {
        w(&self.0).accounts.clone()
    }
    fn instances(&self) -> Vec<InstanceView> {
        w(&self.0).instances()
    }
    fn fireteam_leaders(&self) -> Vec<(i64, i64)> {
        w(&self.0).leaders.clone()
    }
    fn pvp_rows(&self) -> Vec<i64> {
        w(&self.0).pvp.clone()
    }
    fn has_broker(&self) -> bool {
        w(&self.0).broker_on
    }
    fn admin_invite(
        &self,
        host: &str,
        invitee: &str,
        deliver: &str,
        force: bool,
    ) -> Option<InviteAnswer> {
        let mut g = w(&self.0);
        if !g.broker_on {
            return None;
        }
        let r = g.refuse.clone().filter(|r| r.0 == invitee);
        if let Some((_, code, body)) = &r {
            if !(force && *code == 425) {
                return Some(InviteAnswer {
                    code: *code,
                    body: body.clone(),
                    invite: None,
                });
            }
        }
        let etag = format!(
            "E{}{}",
            &host[host.len() - 4..],
            &invitee[invitee.len() - 4..]
        );
        let inv: Vec<u8> = (0..16)
            .map(|i| {
                u8::from_str_radix(&format!("{host}{invitee}")[2 * i..2 * i + 2], 16).unwrap_or(0)
            })
            .collect();
        let members = 1 + g.invited.values().filter(|i| i.0 == host).count();
        let mut body = json!({"ok": true, "etag": etag, "members": members})
            .as_object()
            .cloned()
            .unwrap_or_default();
        if let Some((_, _, b)) = &r {
            body.insert(
                "forced".into(),
                b.get("reason").cloned().unwrap_or(Value::Null),
            );
        }
        let iid = g.instance_of(host);
        g.invited
            .insert(invitee.to_string(), (host.to_string(), etag.clone(), iid));
        if deliver == "ready" {
            g.ready.insert(invitee.to_string(), etag);
        }
        Some(InviteAnswer {
            code: 200,
            body,
            invite: Some(inv),
        })
    }
    fn invited_by(&self, claimant: &str, leader: &str) -> Option<bool> {
        let g = w(&self.0);
        g.broker_on
            .then(|| g.invited.get(claimant).is_some_and(|i| i.0 == leader))
    }
    fn drop_invite(&self, invitee: &str, etag: Option<&str>, instance_id: u64) -> bool {
        let mut g = w(&self.0);
        let mut dropped = false;
        if g.invited
            .get(invitee)
            .is_some_and(|i| i.2 == Some(instance_id))
        {
            g.invited.remove(invitee);
            dropped = true;
        }
        if g.ready.get(invitee).map(String::as_str) == etag && etag.is_some() {
            g.ready.remove(invitee);
            dropped = true;
        }
        dropped
    }
    fn queue_command(&self, kind: QueueKind, cmd: QueuedCommand) -> bool {
        w(&self.0).queued.push((kind, cmd));
        true
    }
    fn boss_ended(&self, instance_id: u64) -> Option<String> {
        w(&self.0).ended.get(&instance_id).cloned()
    }
    fn can_reset(&self) -> bool {
        w(&self.0).beacon
    }
    fn reset_instance(
        &self,
        instance_id: u64,
        requester: &str,
        by: &str,
        _raid_delay_s: f64,
    ) -> Option<ResetOutcome> {
        let mut g = w(&self.0);
        if !g.beacon {
            return None;
        }
        g.resets
            .push((instance_id, requester.to_string(), by.to_string()));
        Some(ResetOutcome {
            ok: true,
            how: "launch_targets".into(),
            extra: Map::new(),
        })
    }
    fn give_item(
        &self,
        to: &str,
        query: &str,
        n: i64,
        by: &str,
    ) -> Option<Result<GiftOutcome, String>> {
        let mut g = w(&self.0);
        if !g.gifts_on {
            return None;
        }
        g.gives
            .push((to.to_string(), query.to_string(), n, by.to_string()));
        Some(match query.to_lowercase().as_str() {
            "admin cloak" => Ok(GiftOutcome {
                gift: format!("g1-{}", g.gives.len()),
                index: -1,
                name: "Admin Cloak".into(),
            }),
            _ => Err(format!("No item called {query}.")),
        })
    }
}

impl Hub for FakeHub {
    fn players(&self) -> Vec<String> {
        w(&self.0).conns.keys().cloned().collect()
    }
    fn caps(&self, p: &str) -> Vec<String> {
        w(&self.0)
            .conns
            .get(&p.to_uppercase())
            .map(|c| c.caps.iter().cloned().collect())
            .unwrap_or_default()
    }
    fn connections(&self, p: &str) -> usize {
        w(&self.0).conns.get(p).map_or(0, |c| c.conns.len())
    }
    fn send(&self, p: &str, msg: &Value) -> usize {
        let mut g = w(&self.0);
        let p = p.to_uppercase();
        if !g.conns.contains_key(&p) {
            return 0;
        }
        g.sent.push(json!([p, msg]));
        1
    }
    fn show(&self, p: &str, nid: &str, title: &str, sub: &str, ttl_s: f64) -> usize {
        self.send(
            p,
            &json!({"type": "show", "id": nid, "title": title, "sub": sub, "ttl_s": ttl_s}),
        )
    }
    fn request(
        &self,
        p: &str,
        kind: &str,
        payload: Map<String, Value>,
        _timeout_s: f64,
    ) -> Option<BoxFuture<Option<Value>>> {
        let mut g = w(&self.0);
        let p = p.to_uppercase();
        if !g.conns.contains_key(&p) {
            return None;
        }
        g.reqs.push(json!([p, kind, payload]));
        let reply = match kind {
            "where" => Some(match g.pos.get(&p) {
                Some(pos) => {
                    json!({"reply": "where", "ok": true, "x": pos[0], "y": pos[1], "z": pos[2]})
                }
                None => json!({"reply": "where", "ok": false, "why": "no player"}),
            }),
            "teleport" => {
                let f = |k: &str| payload.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                let tgt = [f("x"), f("y"), f("z")];
                let max_m = payload
                    .get("max_m")
                    .and_then(Value::as_f64)
                    .unwrap_or(500.0);
                match g.pos.get(&p).copied() {
                    Some(cur)
                        if ((cur[0] - tgt[0]).powi(2)
                            + (cur[1] - tgt[1]).powi(2)
                            + (cur[2] - tgt[2]).powi(2))
                        .sqrt()
                            <= max_m =>
                    {
                        g.pos.insert(p.clone(), tgt);
                        if let Some(snap) = g.snap {
                            let p2 = p.clone();
                            let mut done = false;
                            g.hooks.push(Box::new(move |w: &mut World| {
                                if !done {
                                    w.pos.insert(p2.clone(), snap);
                                    done = true;
                                }
                            }));
                        }
                        Some(json!({"reply": "teleport", "ok": true, "after": tgt, "tries": 1}))
                    }
                    _ => Some(json!({"reply": "teleport", "ok": false, "why": "too far"})),
                }
            }
            "ghost_light" if g.ghost_silent => None,
            "ghost_light" => {
                let n = g.ghost_count.unwrap_or(
                    payload
                        .get("boxes")
                        .and_then(Value::as_array)
                        .map_or(0, |a| a.len() as i64),
                );
                Some(json!({"reply": "ghost_light", "ok": true, "count": n}))
            }
            "fireteam" => {
                g.ft.get(payload.get("op").and_then(Value::as_str).unwrap_or(""))
                    .cloned()
                    .flatten()
            }
            _ => None,
        };
        Some(Box::pin(async move { reply }))
    }
    fn request_noreply(&self, p: &str, kind: &str, payload: Map<String, Value>) -> bool {
        let mut g = w(&self.0);
        let p = p.to_uppercase();
        if !g.conns.contains_key(&p) {
            return false;
        }
        g.reqs.push(json!([p, kind, payload]));
        true
    }
    fn link_status(&self, p: &str) -> (usize, usize) {
        let g = w(&self.0);
        g.conns.get(p).map_or((0, 0), |c| {
            let b = c.conns.iter().filter(|b| **b).count();
            (b, c.conns.len() - b)
        })
    }
    fn identity_world(&self) -> bool {
        w(&self.0).identity
    }
    fn subscribe(&self, kind: &str, _key: &str, f: Option<EventFn>) {
        let mut g = w(&self.0);
        match f {
            Some(f) => {
                g.subs.insert(kind.to_string(), f);
            }
            None => {
                g.subs.remove(kind);
            }
        }
    }
}

impl Env for SimEnv {
    fn now(&self) -> f64 {
        w(&self.0).clock
    }
    /// the Python Clock.sleep: the clock moves, then every hook runs (a hook added by a hook runs from the next sleep on)
    fn sleep(&self, secs: f64) -> BoxFuture<()> {
        let mut g = w(&self.0);
        g.clock += secs;
        let mut hooks = std::mem::take(&mut g.hooks);
        for h in hooks.iter_mut() {
            h(&mut g);
        }
        let added = std::mem::take(&mut g.hooks);
        hooks.extend(added);
        g.hooks = hooks;
        Box::pin(async {})
    }
    fn spawn(&self, _fut: BoxFuture<()>) -> bool {
        false
    }
}

/// JSON equality with float tolerance (math.hypot vs libm hypot may differ in the last bit).
pub fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y)) => x == y || (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1.0),
            _ => x == y,
        },
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| json_eq(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
        }
        _ => a == b,
    }
}

/// The first difference between two values, as a path.
pub fn first_diff(a: &Value, b: &Value, path: &str) -> Option<String> {
    match (a, b) {
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => x
            .iter()
            .zip(y)
            .enumerate()
            .find_map(|(i, (a, b))| first_diff(a, b, &format!("{path}[{i}]"))),
        (Value::Object(x), Value::Object(y)) => {
            let keys: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            keys.into_iter().find_map(|k| match (x.get(k), y.get(k)) {
                (Some(a), Some(b)) => first_diff(a, b, &format!("{path}.{k}")),
                (a, b) => Some(format!("{path}.{k}: python {a:?} rust {b:?}")),
            })
        }
        _ if json_eq(a, b) => None,
        _ => Some(format!("{path}: python {a} rust {b}")),
    }
}
