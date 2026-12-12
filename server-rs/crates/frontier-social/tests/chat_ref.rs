//! Parity with XeniaDestiny/server/handlers/chat_x360.py: tools/chat_ref.py drove the Python chat layer through a scripted world and
//! a fake clock (tests/data/chat_ref.json: per step the notice messages sent, the requests, the api result, the log lines). The same
//! steps through frontier_social::chat over tests/common's world must give the same.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use frontier_social::admin::ChatApi;
use frontier_social::chat::{self, Chat};
use frontier_social::facts::{AccountView, CharacterView};
use serde_json::{json, Value};

fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

fn hexbytes(h: &str) -> Vec<u8> {
    (0..h.len() / 2)
        .filter_map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).ok())
        .collect()
}

#[test]
fn chat_matches_the_python() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/chat_ref.json");
    let doc: Value =
        serde_json::from_slice(&std::fs::read(path).expect("chat_ref.json")).expect("json");
    let t0 = doc["t0"].as_f64().unwrap_or(0.0);
    let world: Shared = Arc::new(Mutex::new(World {
        clock: t0,
        pvp: vec![46],
        ..World::default()
    }));
    {
        let mut g = world.lock().unwrap();
        for a in doc["accounts"].as_array().cloned().unwrap_or_default() {
            let x = s(&a["xuid"]);
            g.accounts.push(AccountView {
                account_id: doc["account_ids"][&x].as_i64().unwrap_or(0),
                xuid: x,
                characters: vec![CharacterView {
                    id: a["char"].as_i64().unwrap_or(0),
                    name: a["name"].as_str().map(String::from),
                    class: a["class"].as_i64(),
                    level: a["level"].as_i64(),
                    selected_t: t0 - a["selected_ago"].as_f64().unwrap_or(0.0),
                    profile_t: t0 - a["profile_ago"].as_f64().unwrap_or(0.0),
                    session: a["session"].as_str().map(hexbytes),
                }],
            });
        }
    }
    let tmp = std::env::temp_dir().join(format!("x4_chat_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let tmps = tmp.to_string_lossy().to_string();
    let logs: Arc<Mutex<Vec<Value>>> = Arc::default();
    let mut chat: Option<Arc<Chat>> = None;
    let (mut n, mut bad) = (0, Vec::new());
    let mut r1_4: Vec<usize> = Vec::new();
    let steps = doc["steps"].as_array().cloned().unwrap_or_default();
    let outputs = doc["outputs"].as_array().cloned().unwrap_or_default();
    for (i, (step, want)) in steps.iter().zip(&outputs).enumerate() {
        {
            let mut g = world.lock().unwrap();
            g.sent.clear();
            g.reqs.clear();
        }
        logs.lock().unwrap().clear();
        let mut got = json!({});
        match s(&step["op"]).as_str() {
            "settings" => {
                let mut cfg = step["chat"].as_object().cloned().unwrap_or_default();
                cfg.insert("state_file".into(), json!(tmp.join("chat_mutes.json")));
                cfg.insert("log_dir".into(), json!(tmp.join("chat")));
                let mut bap = serde_json::Map::new();
                bap.insert("xdr_chat".into(), Value::Object(cfg));
                let ccfg = chat::config(Some(&bap)).expect("chat cfg");
                let l2 = logs.clone();
                chat = Some(Chat::new(
                    ccfg,
                    bap,
                    Arc::new(FakeHub(world.clone())),
                    Arc::new(Facts(world.clone())),
                    Arc::new(SimEnv(world.clone())),
                    Arc::new(move |note: &str, f: Vec<(String, Value)>| {
                        let m: serde_json::Map<String, Value> = f.into_iter().collect();
                        l2.lock().unwrap().push(json!([note, m]));
                    }),
                    None,
                ));
            }
            "old_day" => {
                std::fs::create_dir_all(tmp.join("chat")).unwrap();
                std::fs::write(tmp.join("chat").join(s(&step["name"])), "{\"kind\":\"line\",\"t\":1,\"id\":0,\"ch\":\"global\",\"from_x\":\"X\",\"from\":\"old\",\"n\":0,\"reached\":0,\"text\":\"old\"}\n").unwrap();
                chat.as_ref().unwrap().prune(None);
            }
            "connect" => {
                let mut g = world.lock().unwrap();
                let c = g.conns.entry(s(&step["xuid"])).or_default();
                c.caps = step["caps"]
                    .as_array()
                    .map(|a| a.iter().map(s).collect())
                    .unwrap_or_default();
                if c.conns.is_empty() {
                    c.conns.push(false);
                }
            }
            "disconnect" => {
                world.lock().unwrap().conns.remove(&s(&step["xuid"]));
            }
            "instance" => {
                let mut g = world.lock().unwrap();
                g.next_inst += 1;
                let id = g.next_inst;
                g.insts.push(Inst {
                    id,
                    key: step["key"].clone(),
                    host_id: step["host_id"].as_u64().unwrap_or(0),
                    age: 0.0,
                    created: Some(5000.0 - step["age"].as_f64().unwrap_or(0.0)),
                    members: Vec::new(),
                });
                for m in step["members"].as_array().cloned().unwrap_or_default() {
                    g.add(&step["key"], &s(&m[0]), m[1].as_i64(), None);
                }
            }
            "leaders" => {
                let mut g = world.lock().unwrap();
                let pairs: Vec<(i64, i64)> = step["pairs"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|p| {
                        Some((
                            g.account(&s(&p[0]))?.account_id,
                            g.account(&s(&p[1]))?.account_id,
                        ))
                    })
                    .collect();
                g.leaders = pairs;
            }
            "ft_event" => chat
                .as_ref()
                .unwrap()
                .on_fireteam_event(&s(&step["xuid"]), &step["msg"]),
            "send" => chat
                .as_ref()
                .unwrap()
                .on_chat_send(&s(&step["xuid"]), &step["msg"], true),
            "tick" => got["tick"] = chat.as_ref().unwrap().tick(),
            "advance" => world.lock().unwrap().clock += step["s"].as_f64().unwrap_or(0.0),
            "reload_mutes" => chat.as_ref().unwrap().load_mutes(),
            "api" => {
                let c = chat.as_ref().unwrap();
                let a = step["args"].as_array().cloned().unwrap_or_default();
                let r = match s(&step["call"]).as_str() {
                    "mute" => {
                        let m = match &a[1] {
                            Value::String(x) if x == "inf" => Some(f64::INFINITY),
                            v => v.as_f64(),
                        };
                        c.mute(&s(&a[0]), m, &s(&a[2]))
                    }
                    "unmute" => c.unmute(&s(&a[0]), &s(&a[1])),
                    "mutes" => c.mutes(),
                    "say" => c.say(&s(&a[0]), &s(&a[1])),
                    "chatlog" => c.chatlog(a[0].as_i64().unwrap_or(50), a[1].as_str()),
                    other => panic!("api {other}"),
                };
                got["api"] = serde_json::from_str(&r.to_string().replace(&tmps, "<tmp>")).unwrap();
            }
            other => panic!("unknown op {other}"),
        }
        if want.is_null() {
            continue;
        }
        let g = world.lock().unwrap();
        got["sent"] = json!(g.sent);
        got["reqs"] = json!(g.reqs);
        got["logs"] = serde_json::from_str(
            &Value::Array(logs.lock().unwrap().clone())
                .to_string()
                .replace(&tmps, "<tmp>"),
        )
        .unwrap();
        n += 1;
        if let Some(d) = first_diff(want, &got, "") {
            if R1_4_STEPS.contains(&i) {
                r1_4.push(i);
            } else {
                bad.push(format!("step {i} {}: {d}", step));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    for b in &bad {
        eprintln!("DIFF {b}");
    }
    eprintln!(
        "chat_ref: {}/{} steps equal to the Python",
        n - bad.len(),
        n
    );
    assert!(n >= 55);
    assert!(bad.is_empty(), "{} of {n} steps differ", bad.len());
    // the R1-4 steps do differ (else the reference changed: re-check the list)
    assert_eq!(r1_4, R1_4_STEPS.to_vec(), "R1-4 steps");
}
/// R1-4 (X7b, a security fix; notes/STAGING_EXCEPTIONS.md CANDIDATES): the steps where the Python let the console's own
/// fireteam event override the server's view (step 29: E3 claims E2 while the server saw E1, the Python's source "client";
/// 31 and 80: the "last seen" set the claim had written). Rust keeps the server's set there (E1) and logs
/// chat_fireteam_claim refused.
const R1_4_STEPS: [usize; 3] = [29, 31, 80];
