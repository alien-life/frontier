//! Parity of the invite broker (frontier_server::broker) with XeniaDestiny/server/handlers/fireteam_broker.py: tests/data/broker_ref.json
//! is a reference run of the Python Broker (tools/broker_ref.py) over scripted facts and a fake clock; every step is replayed here
//! with the same facts and compared: results (status, body, invite bytes) and the log lines.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use frontier_server::broker::{
    check_bind, check_token, invite_line, Broker, BrokerCfg, BrokerSource, FriendFacts, HostFacts,
    INVITE_SIZE,
};
use serde_json::{json, Map, Value as J};

#[derive(Default)]
struct Facts {
    hosts: Map<String, J>,
    friends: Map<String, J>,
    default: Option<String>,
    alive: HashSet<u64>,
}

#[derive(Default)]
struct Src(Mutex<Facts>);

fn unhex60(s: &str) -> [u8; 60] {
    let mut o = [0u8; 60];
    for (i, b) in o.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
    }
    o
}

impl BrokerSource for Src {
    fn default_host(&self) -> Option<String> {
        self.0.lock().unwrap().default.clone()
    }
    fn host(&self, x: &str, _now: f64) -> HostFacts {
        let f = self.0.lock().unwrap();
        let Some(h) = f.hosts.get(x) else {
            return HostFacts {
                xuid: Some(x.to_string()),
                ..HostFacts::default()
            };
        };
        HostFacts {
            xuid: h["xuid"].as_str().map(str::to_string),
            online: h["online"].as_bool().unwrap_or(false),
            session: h["session"].as_str().map(unhex60),
            members: h["members"].as_i64().unwrap_or(0),
            since: h["since"].as_f64(),
            name: h["name"].as_str().map(str::to_string),
            orbit: h.get("orbit").and_then(J::as_bool).unwrap_or(false),
            instance_age: h.get("instance_age").and_then(J::as_f64),
            instance_id: h.get("instance_id").and_then(J::as_u64),
        }
    }
    fn friend(&self, host: &str, x: &str, _now: f64) -> FriendFacts {
        let f = self.0.lock().unwrap();
        let Some(d) = f.friends.get(&format!("{host}|{x}")) else {
            return FriendFacts::default();
        };
        FriendFacts {
            known: d["known"].as_bool().unwrap_or(false),
            selected_age: d["selected_age"].as_f64(),
            member: d["member"].as_bool().unwrap_or(false),
            joining: d.get("joining").and_then(J::as_bool).unwrap_or(false),
            co_located: d.get("co_located").and_then(J::as_bool).unwrap_or(false),
        }
    }
    fn instance_alive(&self, id: u64) -> bool {
        self.0.lock().unwrap().alive.contains(&id)
    }
}

fn data() -> J {
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/broker_ref.json");
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn bytes_j(b: Option<[u8; INVITE_SIZE]>) -> J {
    b.map_or(
        J::Null,
        |b| json!({"hex": b.iter().map(|x| format!("{x:02x}")).collect::<String>()}),
    )
}

fn dec(d: (u16, Map<String, J>, Option<[u8; INVITE_SIZE]>)) -> J {
    json!([d.0, J::Object(d.1), bytes_j(d.2)])
}

/// JSON numbers compared as values (Python writes 60.0 where Rust may hold 60).
fn same(a: &J, b: &J) -> bool {
    match (a, b) {
        (J::Number(x), J::Number(y)) => x.as_f64() == y.as_f64(),
        (J::Array(x), J::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
        }
        (J::Object(x), J::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

fn cfg_of(c: &J) -> BrokerCfg {
    let mut cfg = BrokerCfg::default();
    if let Some(v) = c.get("capacity").and_then(J::as_i64) {
        cfg.capacity = v;
    }
    if let Some(v) = c.get("settle_s").and_then(J::as_f64) {
        cfg.settle_s = v;
    }
    if let Some(v) = c.get("host_settle_s").and_then(J::as_f64) {
        cfg.host_settle_s = v;
    }
    if let Some(v) = c.get("auto_invite").and_then(J::as_bool) {
        cfg.auto_invite = v;
    }
    if let Some(v) = c.get("invite_ttl_s").and_then(J::as_f64) {
        cfg.invite_ttl_s = v;
    }
    if let Some(v) = c.get("rate_per_min").and_then(J::as_u64) {
        cfg.rate_per_min = v as usize;
    }
    if let Some(f) = c.get("friends").and_then(J::as_array) {
        cfg.friends = Some(
            f.iter()
                .filter_map(J::as_str)
                .map(str::to_uppercase)
                .collect(),
        );
    }
    cfg
}

#[test]
fn tokens_equal_python() {
    let d = data();
    let t = &d["tokens"];
    let secret: Vec<u8> = (0..32).collect();
    assert_eq!(
        t["secret"],
        json!(secret
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect::<String>())
    );
    assert_eq!(
        frontier_server::broker::make_token(&secret, "0009000000a00002").unwrap(),
        t["token_alice"].as_str().unwrap()
    );
    assert_eq!(
        frontier_server::broker::make_token(&secret, "0009000000A00003").unwrap(),
        t["token_bob"].as_str().unwrap()
    );
    let mut n = 0;
    for c in t["checks"].as_array().unwrap() {
        let deny: HashSet<String> = c["deny"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().to_uppercase())
            .collect();
        let got = check_token(&secret, c["token"].as_str().unwrap(), &deny);
        assert_eq!(got.map_or(J::Null, J::from), c["xuid"], "token {c}");
        n += 1;
    }
    assert_eq!(n, 22);
    let session: [u8; 60] = {
        let mut s = [0u8; 60];
        s[..12].copy_from_slice(&[0, 0x58, 0x44, 0x52, 0, 0, 0, 1, 0x0A, 0x4D, 0x6E, 0x0B]);
        for (i, b) in s[12..].iter_mut().enumerate() {
            *b = i as u8;
        }
        s
    };
    let inv =
        frontier_server::broker::build_invite(0x0009000000A00001, 0x0009000000A00002, &session);
    assert_eq!(invite_line(&inv), t["invite_line"].as_str().unwrap());
    for b in t["binds"].as_array().unwrap() {
        assert_eq!(
            J::Bool(check_bind(b[0].as_str().unwrap().parse().unwrap(), false)),
            b[1],
            "{b}"
        );
    }
}

#[test]
fn broker_steps_equal_python() {
    let d = data();
    let mut total = 0;
    for sc in d["scenarios"].as_array().unwrap() {
        let src = Arc::new(Src::default());
        let lines: Arc<Mutex<Vec<J>>> = Arc::default();
        let l2 = lines.clone();
        let b = Broker::new(
            src.clone(),
            (0..32).collect(),
            cfg_of(&sc["cfg"]),
            Some(Arc::new(move |f: Vec<(&'static str, J)>| {
                let mut m: Map<String, J> =
                    f.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
                m.insert("event".into(), json!("fireteam_broker"));
                l2.lock().unwrap().push(J::Object(m));
            })),
        );
        for (i, st) in sc["steps"].as_array().unwrap().iter().enumerate() {
            {
                let f = &st["facts"];
                let mut g = src.0.lock().unwrap();
                g.hosts = f["hosts"].as_object().unwrap().clone();
                g.friends = f["friends"].as_object().unwrap().clone();
                g.default = f["default"].as_str().map(str::to_string);
                g.alive = f["alive"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(J::as_u64)
                    .collect();
            }
            lines.lock().unwrap().clear();
            let now = st["now"].as_f64().unwrap();
            let a = st["args"].as_array().unwrap();
            let kw = &st["kw"];
            let s = |i: usize| a[i].as_str().unwrap_or("").to_string();
            let got = match st["op"].as_str().unwrap() {
                "decide" => dec(b.decide(&s(0), now)),
                "status" => b.status(&s(0), now),
                "invite" => dec(b.invite_now(&s(0), a[2].as_str(), now)),
                "invited_by" => json!(b.invited_by(&s(0), &s(1), now)),
                "ack" => b.ack(&s(0), &s(1), &s(2), now),
                "forget" => json!(b.forget(&s(0), &s(1), kw["instance_id"].as_u64())),
                "rate_ok" => {
                    json!(b.rate_ok(&s(0), a[1].as_u64().unwrap(), a[2].as_f64().unwrap(), now))
                }
                "request" => {
                    let (c, body) = b.request(&s(0), &s(1), now);
                    json!([c, J::Object(body)])
                }
                "accept" => {
                    dec(b.accept(&s(0), &s(1), kw["deliver"].as_str().unwrap_or("ready"), now))
                }
                "pending_for" => b.pending_for(&s(0), now),
                "expire" => J::Array(b.expire(now)),
                "admin_invite" => dec(b.admin_invite(
                    &s(0),
                    &s(1),
                    kw["deliver"].as_str().unwrap_or("ready"),
                    kw["force"].as_bool().unwrap_or(false),
                    now,
                )),
                op => panic!("unknown op {op}"),
            };
            let want = &st["result"];
            assert!(
                same(&got, want),
                "{} step {i} {}: rust {got}\n python {want}",
                sc["name"],
                st["op"]
            );
            let got_lines = J::Array(lines.lock().unwrap().clone());
            assert!(
                same(&got_lines, &st["lines"]),
                "{} step {i} {} lines: rust {got_lines}\n python {}",
                sc["name"],
                st["op"],
                st["lines"]
            );
            total += 1;
        }
    }
    assert_eq!(total, 77);
}
