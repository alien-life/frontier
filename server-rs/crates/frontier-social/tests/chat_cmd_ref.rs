//! Parity with XeniaDestiny/server/handlers/chat_cmd_x360.py (on top of chat_x360 and admin_x360): tools/chat_cmd_ref.py drove the
//! Python layers through tests/data/chat_cmd_ref.json's steps; the same steps through frontier_social::{chat, admin, chat_cmd} over
//! tests/common's world must send the same messages, write the same log lines, files and reports. A /roll's number is masked.

#![allow(clippy::type_complexity)]

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use frontier_social::admin::{Admin, AdminCfg, ChatApi};
use frontier_social::chat::{self, Chat};
use frontier_social::chat_cmd::{self, ChatCmd};
use frontier_social::facts::{AccountView, CharacterView};
use serde_json::{json, Value};

fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

/// "rolls 17" -> "rolls N", "roll":17 -> "roll":0 (the Python ref's mask)
fn mask(v: &Value) -> Value {
    let text = v.to_string();
    let mut out = String::new();
    let mut rest = text.as_str();
    loop {
        let a = rest.find("rolls ");
        let b = rest.find("\"roll\":");
        let (i, pat, rep) = match (a, b) {
            (Some(a), Some(b)) if a < b => (a, "rolls ", "rolls N"),
            (Some(a), None) => (a, "rolls ", "rolls N"),
            (_, Some(b)) => (b, "\"roll\":", "\"roll\":0"),
            (None, None) => break,
        };
        let after = &rest[i + pat.len()..];
        let digits = after.chars().take_while(char::is_ascii_digit).count();
        out.push_str(&rest[..i]);
        if digits > 0 {
            out.push_str(rep);
        } else {
            out.push_str(pat);
        }
        rest = &after[digits..];
    }
    out.push_str(rest);
    serde_json::from_str(&out).expect("masked json")
}

#[tokio::test]
async fn chat_cmd_matches_the_python() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/chat_cmd_ref.json");
    let doc: Value =
        serde_json::from_slice(&std::fs::read(path).expect("chat_cmd_ref.json")).expect("json");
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
                    session: None,
                }],
            });
        }
    }
    let tmp = std::env::temp_dir().join(format!("x4_chatcmd_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let tmps = tmp.to_string_lossy().to_string();
    let adm = "0009F10000000002";
    let bap = json!({
        "ws_state_file": tmp.join("accounts.json"),
        "xdr_admin": {"admins": {adm: "testplayer2"}},
        "xdr_chat": {"channels": ["instance", "fireteam", "global"], "burst": 10, "refill_s": 1.5},
        // KC-1's kill counts / drop lines are Rust only (the Python reference has no /kc): off here, tests/kc_drops.rs covers them
        "xdr_chat_cmd": {"titles": {"alpha": true}, "playtime_save_s": 60, "kc": {"on": false}, "drops": {"on": false}},
        "xdr_title_seed": {"dev": ["0009000000F00002"], "nope": ["0009000000F00001"]},
    })
    .as_object()
    .cloned()
    .unwrap();
    let logs: Arc<Mutex<Vec<Value>>> = Arc::default();
    let l2 = logs.clone();
    let log: frontier_social::admin::LogFn =
        Arc::new(move |note: &str, f: Vec<(String, Value)>| {
            let m: serde_json::Map<String, Value> = f.into_iter().collect();
            l2.lock().unwrap().push(json!([note, m]));
        });
    let hub = Arc::new(FakeHub(world.clone()));
    let facts = Arc::new(Facts(world.clone()));
    let env = Arc::new(SimEnv(world.clone()));
    let mut cc: Option<Arc<ChatCmd>> = None;
    let mut ch: Option<Arc<Chat>> = None;
    let queue: Arc<Mutex<Vec<(String, String, String, i64)>>> = Arc::default();
    let (mut n, mut bad) = (0, Vec::new());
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
                let c = Chat::new(
                    chat::config(Some(&bap)).unwrap(),
                    bap.clone(),
                    hub.clone(),
                    facts.clone(),
                    env.clone(),
                    log.clone(),
                    None,
                );
                let cdir = tmp.clone();
                let a = Admin::new(
                    AdminCfg::from_settings(Some(&bap)).unwrap(),
                    bap.clone(),
                    hub.clone(),
                    facts.clone(),
                    env.clone(),
                    log.clone(),
                    Arc::new(move |l: &Value| {
                        let _ = frontier_social::control::write_result(&cdir, l);
                    }),
                );
                let api: Arc<dyn ChatApi> = c.clone();
                let _ = a.chat.set(api);
                let k = ChatCmd::new(
                    chat_cmd::config(Some(&bap)).unwrap(),
                    bap.clone(),
                    c.clone(),
                    Some(a),
                    facts.clone(),
                    log.clone(),
                );
                // the hook as the test sees it: queued, then awaited below (SimEnv does not spawn)
                let q = queue.clone();
                c.set_command_hook(Some(Arc::new(
                    move |x: &str, ch: &str, t: &str, cid: i64| {
                        q.lock().unwrap().push((x.into(), ch.into(), t.into(), cid))
                    },
                )));
                cc = Some(k);
                ch = Some(c);
                logs.lock().unwrap().clear();
                continue;
            }
            "raid_first" => {
                std::fs::write(tmp.join("raid_first.json"), step["doc"].to_string()).unwrap()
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
            "pos" => {
                let p = &step["pos"];
                world.lock().unwrap().pos.insert(
                    s(&step["xuid"]),
                    [
                        p[0].as_f64().unwrap(),
                        p[1].as_f64().unwrap(),
                        p[2].as_f64().unwrap(),
                    ],
                );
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
            "advance" => world.lock().unwrap().clock += step["s"].as_f64().unwrap_or(0.0),
            "tick" => {
                got["tick"] = cc.as_ref().unwrap().tick();
                got["chat_tick"] = ch.as_ref().unwrap().tick();
            }
            "cmd" | "chat" => {
                let msg = json!({"event": "chat_send", "ch": step.get("ch").and_then(Value::as_str).unwrap_or("global"), "text": step["text"],
                                 "cid": step.get("cid").and_then(Value::as_i64).unwrap_or(1)});
                ch.as_ref()
                    .unwrap()
                    .on_chat_send(&s(&step["xuid"]), &msg, true);
                let calls: Vec<_> = std::mem::take(&mut *queue.lock().unwrap());
                for (x, c, t, cid) in calls {
                    cc.as_ref().unwrap().clone().on_command(x, c, t, cid).await;
                }
            }
            "title_set" => cc.as_ref().unwrap().on_title_set(
                &s(&step["xuid"]),
                &json!({"event": "title_set", "id": step["id"]}),
            ),
            "raid_complete" => {
                got["granted"] = json!(cc.as_ref().unwrap().on_raid_complete(&step["ev"]))
            }
            "files" => {
                if let Some(c) = cc.as_ref() {
                    c.flush_files(); // R1-3: the writes are write-behind
                }
                let rd = |p: &std::path::Path| -> Value {
                    serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
                };
                let mut reps = Vec::new();
                let mut names: Vec<_> = std::fs::read_dir(tmp.join("reports"))
                    .unwrap()
                    .filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .collect();
                names.sort();
                for p in names {
                    reps.extend(
                        std::fs::read_to_string(p)
                            .unwrap()
                            .lines()
                            .map(|l| serde_json::from_str::<Value>(l).unwrap()),
                    );
                }
                got["files"] = json!({"titles.json": rd(&tmp.join("titles.json")), "playtime.json": rd(&tmp.join("playtime.json"))});
                got["reports"] = json!(reps);
            }
            other => panic!("unknown op {other}"),
        }
        if want.is_null() {
            continue;
        }
        let g = world.lock().unwrap();
        got["sent"] = json!(g.sent);
        got["reqs"] = json!(g.reqs);
        got["logs"] = Value::Array(logs.lock().unwrap().clone());
        let got: Value = serde_json::from_str(
            // the alpha title reads PLAYTESTER since 2026-10-31 (the Python reference: ALPHA)
            &mask(&got)
                .to_string()
                .replace(&tmps, "<tmp>")
                .replace("PLAYTESTER", "ALPHA")
                .replace("Playtester", "Alpha"),
        )
        .unwrap();
        n += 1;
        if let Some(d) = first_diff(want, &got, "") {
            bad.push(format!("step {i} {}: {d}", step));
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    for b in &bad {
        eprintln!("DIFF {}", b.chars().take(600).collect::<String>());
    }
    eprintln!(
        "chat_cmd_ref: {}/{} steps equal to the Python",
        n - bad.len(),
        n
    );
    assert!(n >= 65);
    assert!(bad.is_empty(), "{} of {n} steps differ", bad.len());
}
