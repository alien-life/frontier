//! Parity with XeniaDestiny/server/handlers/admin_x360.py: tools/admin_ref.py ran the Python admin over a scripted world and wrote
//! tests/data/admin_ref.json (the steps and, per command, the result line, the job lines written to admin_results.jsonl, the notice
//! messages sent, the requests made, the control queue and the clock after it). This test replays the SAME steps through
//! frontier_social::admin over the same scripted world (tests/common) and compares all of it.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use frontier_social::admin::{Admin, AdminCfg};
use frontier_social::facts::{AccountView, CharacterView, QueueKind};
use serde_json::{json, Map, Value};

fn load() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/admin_ref.json");
    serde_json::from_slice(&std::fs::read(path).expect("admin_ref.json")).expect("json")
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

#[tokio::test]
async fn admin_matches_the_python() {
    let doc = load();
    let t0 = doc["t0"].as_f64().unwrap_or(0.0);
    let world: Shared = Arc::new(Mutex::new(World {
        clock: t0,
        broker_on: true,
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
    let lines: Arc<Mutex<Vec<Value>>> = Arc::default();
    let mut admin: Option<Arc<Admin>> = None;
    let (mut n, mut bad) = (0, Vec::new());
    let steps = doc["steps"].as_array().cloned().unwrap_or_default();
    let outputs = doc["outputs"].as_array().cloned().unwrap_or_default();
    for (i, (step, want)) in steps.iter().zip(&outputs).enumerate() {
        let op = s(&step["op"]);
        match op.as_str() {
            "settings" => {
                let mut bap: Map<String, Value> =
                    step["bap"].as_object().cloned().unwrap_or_default();
                bap.insert("xdr_admin".into(), step["admin"].clone());
                let cfg = AdminCfg::from_settings(Some(&bap)).expect("admin cfg");
                let l2 = lines.clone();
                admin = Some(Admin::new(
                    cfg,
                    bap,
                    Arc::new(FakeHub(world.clone())),
                    Arc::new(Facts(world.clone())),
                    Arc::new(SimEnv(world.clone())),
                    Arc::new(|_n: &str, _f: Vec<(String, Value)>| {}),
                    Arc::new(move |v: &Value| l2.lock().unwrap().push(v.clone())),
                ));
            }
            "cmd" => {
                let a = admin.as_ref().expect("settings first");
                {
                    let mut g = world.lock().unwrap();
                    g.sent.clear();
                    g.reqs.clear();
                    g.queued.clear();
                }
                lines.lock().unwrap().clear();
                let mut r = a.run_command(&step["doc"]).await;
                // CG-1's `give` is Rust only (the Python admin has none): the unknown-command list as the Python's
                if let Some(d) = r["detail"].as_str().filter(|d| d.starts_with("known: ")) {
                    r["detail"] = json!(d.replace(", give", ""));
                }
                let g = world.lock().unwrap();
                let mut queued = Map::new();
                for (kind, name) in [
                    (QueueKind::Host, "host"),
                    (QueueKind::Character, "character"),
                ] {
                    let q: Vec<Value> = g
                        .queued
                        .iter()
                        .filter(|(k, _)| *k == kind)
                        .map(|(_, c)| json!({"serial": c.serial, "cmd": c.cmd, "args": c.args, "player": c.player}))
                        .collect();
                    if !q.is_empty() {
                        queued.insert(name.into(), json!(q));
                    }
                }
                let got = json!({"result": r, "job_lines": *lines.lock().unwrap(), "sent": g.sent, "requests": g.reqs,
                                 "queued": queued, "clock": g.clock});
                n += 1;
                if let Some(d) = first_diff(want, &got, "") {
                    bad.push(format!("step {i} {}: {d}", step["doc"]));
                }
            }
            _ => apply(&world, admin.as_ref(), step),
        }
    }
    for b in &bad {
        eprintln!("DIFF {b}");
    }
    eprintln!(
        "admin_ref: {}/{} commands equal to the Python",
        n - bad.len(),
        n
    );
    assert!(n >= 60, "the reference holds {n} commands");
    assert!(bad.is_empty(), "{} of {n} commands differ", bad.len());
}

fn hook(world: &Shared, step: &Value) -> Option<Hook> {
    let key = step["key"].clone();
    let x = s(&step["xuid"]);
    let bubble = step["bubble"].as_i64();
    let pos = step["pos"].as_array().map(|a| {
        [
            a[0].as_f64().unwrap_or(0.0),
            a[1].as_f64().unwrap_or(0.0),
            a[2].as_f64().unwrap_or(0.0),
        ]
    });
    let _ = world;
    match step["name"].as_str()? {
        "arrive" => Some(Box::new(move |w: &mut World| w.add(&key, &x, bubble, None))),
        "arrive_far" => Some(Box::new(move |w: &mut World| {
            match w.member_mut(&key, &x).map(|m| m.2) {
                None => w.add(&key, &x, None, None),
                Some(None) => {
                    if let Some(m) = w.member_mut(&key, &x) {
                        m.2 = bubble;
                    }
                    if let Some(p) = pos {
                        w.pos.insert(x.clone(), p);
                    }
                }
                Some(Some(_)) => {}
            }
        })),
        "follow" => Some(Box::new(move |w: &mut World| {
            let b = w
                .queued
                .iter()
                .find(|(k, c)| *k == QueueKind::Host && c.cmd == "transfer")
                .and_then(|(_, c)| c.args.first()?.parse::<i64>().ok());
            if let Some(b) = b {
                if let Some(m) = w.member_mut(&key, &x) {
                    m.2 = Some(b);
                }
            }
        })),
        "launch" => Some(Box::new(move |w: &mut World| {
            let chained = w
                .queued
                .iter()
                .any(|(k, c)| *k == QueueKind::Character && c.cmd == "chain");
            if chained && w.member_mut(&key, &x).is_none() {
                w.add(&key, &x, bubble, None);
                if let Some(p) = pos {
                    w.pos.insert(x.clone(), p);
                }
            }
        })),
        _ => None,
    }
}

fn apply(world: &Shared, admin: Option<&Arc<Admin>>, step: &Value) {
    let op = s(&step["op"]);
    if op == "hook" {
        let h = hook(world, step);
        world.lock().unwrap().hooks = h.into_iter().collect();
        return;
    }
    let mut g = world.lock().unwrap();
    let pos3 = |v: &Value| {
        v.as_array().map(|a| {
            [
                a[0].as_f64().unwrap_or(0.0),
                a[1].as_f64().unwrap_or(0.0),
                a[2].as_f64().unwrap_or(0.0),
            ]
        })
    };
    match op.as_str() {
        "instance" => {
            g.next_inst += 1;
            let id = g.next_inst;
            g.insts.push(Inst {
                id,
                key: step["key"].clone(),
                host_id: step["host_id"].as_u64().unwrap_or(0),
                age: step["age"].as_f64().unwrap_or(0.0),
                created: None,
                members: Vec::new(),
            });
            for m in step["members"].as_array().cloned().unwrap_or_default() {
                g.add(&step["key"], &s(&m[0]), m[1].as_i64(), None);
            }
        }
        "add" => g.add(
            &step["key"],
            &s(&step["xuid"]),
            step["bubble"].as_i64(),
            step["identity"].as_str(),
        ),
        "remove" => {
            let x = s(&step["xuid"]);
            if let Some(i) = g.inst_mut(&step["key"]) {
                i.members.retain(|m| m.0 != x);
            }
        }
        "bubble" => {
            if let Some(m) = g.member_mut(&step["key"], &s(&step["xuid"])) {
                m.2 = step["bubble"].as_i64();
            }
        }
        "connect" => {
            let x = s(&step["xuid"]);
            let replace = step["replace"].as_bool().unwrap_or(false);
            let c = g.conns.entry(x).or_default();
            if replace {
                c.conns.clear();
            }
            c.caps = step["caps"]
                .as_array()
                .map(|a| a.iter().map(s).collect())
                .unwrap_or_default();
            c.conns.push(step["bound"].as_bool().unwrap_or(false));
        }
        "caps" => {
            if let Some(c) = g.conns.get_mut(&s(&step["xuid"])) {
                c.caps = step["caps"]
                    .as_array()
                    .map(|a| a.iter().map(s).collect())
                    .unwrap_or_default();
            }
        }
        "pos" => {
            if let Some(p) = pos3(&step["pos"]) {
                g.pos.insert(s(&step["xuid"]), p);
            }
        }
        "teleport_snap" => g.snap = pos3(&step["pos"]),
        "leaders" => {
            let ids: Vec<(i64, i64)> = step["pairs"]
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
            g.leaders = ids;
        }
        "broker" => g.broker_on = step["on"].as_bool().unwrap_or(false),
        "broker_refuse" => {
            g.refuse = step["invitee"].as_str().map(|x| {
                (
                    x.to_string(),
                    step["code"].as_u64().unwrap_or(0) as u16,
                    step["body"].as_object().cloned().unwrap_or_default(),
                )
            })
        }
        "fireteam_reply" => {
            g.ft.insert(
                s(&step["op_name"]),
                (!step["reply"].is_null()).then(|| step["reply"].clone()),
            );
        }
        "identity" => g.identity = step["on"].as_bool().unwrap_or(false),
        "admins_add" | "admins_del" | "admin_cfg" | "bap" => {
            drop(g);
            let a = admin.expect("settings first");
            match op.as_str() {
                "admins_add" => {
                    a.cfg
                        .lock()
                        .unwrap()
                        .admins
                        .insert(s(&step["xuid"]), s(&step["label"]));
                }
                "admins_del" => {
                    a.cfg.lock().unwrap().admins.remove(&s(&step["xuid"]));
                }
                "admin_cfg" => {
                    a.cfg
                        .lock()
                        .unwrap()
                        .raw
                        .insert(s(&step["key"]), step["value"].clone());
                }
                _ => {
                    a.settings
                        .lock()
                        .unwrap()
                        .insert(s(&step["key"]), step["value"].clone());
                }
            }
        }
        other => panic!("unknown op {other}"),
    }
}
