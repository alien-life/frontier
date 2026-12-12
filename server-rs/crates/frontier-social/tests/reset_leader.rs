//! Y2 (L1 11:09Z, X7B live check 3/4): /reset-instance by the fireteam LEADER where resets run (the Python: instance_beacon_x360
//! loaded; here SocialFacts::can_reset) is allowed: the countdown line, then at reset_countdown_s the reset (SocialFacts::reset_instance)
//! and "Resetting the instance now.". Refusals in chat_cmd_x360 `_check_reset`'s order: a non-leader "not_leader", a stranger in the
//! instance "stranger", a dead boss "boss_dead", and only then a world without resets "unavailable" (the lane l1rsoc3's answer: its
//! composition has no instance_beacon_x360.py, so the Python answers the same).

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use frontier_social::chat::{self, Chat};
use frontier_social::chat_cmd::{self, ChatCmd};
use frontier_social::facts::{AccountView, CharacterView};
use serde_json::{json, Value};

type Calls = Arc<Mutex<Vec<(String, String, String, i64)>>>;
type Logs = Arc<Mutex<Vec<(String, Value)>>>;

const A: &str = "0009F10000000011"; // the leader
const B: &str = "0009F10000000012"; // A's fireteam
const S: &str = "0009F10000000013"; // a stranger

fn setup(stranger_in: bool, beacon: bool) -> (Shared, Arc<Chat>, Arc<ChatCmd>, Calls, Logs) {
    let world: Shared = Arc::new(Mutex::new(World {
        clock: 1_800_000_000.0,
        leaders: vec![(100, 100), (101, 100)],
        beacon,
        ..World::default()
    }));
    {
        let mut g = world.lock().unwrap();
        for (i, x) in [A, B, S].iter().enumerate() {
            g.accounts.push(AccountView {
                account_id: 100 + i as i64,
                xuid: x.to_string(),
                characters: vec![CharacterView {
                    id: 1000 + i as i64,
                    name: Some(format!("P{i}")),
                    class: Some(1),
                    level: Some(20),
                    selected_t: 1_799_999_000.0,
                    profile_t: 1_799_999_000.0,
                    session: None,
                }],
            });
            let c = g.conns.entry(x.to_string()).or_default();
            c.caps = ["chat".to_string()].into();
            c.conns.push(true);
        }
        g.next_inst = 1;
        g.insts.push(Inst {
            id: 1,
            key: json!(["activity", 40]),
            host_id: 7,
            age: 0.0,
            created: Some(1_799_999_000.0),
            members: Vec::new(),
        });
        let mut xs = vec![A, B];
        if stranger_in {
            xs.push(S);
        }
        for x in xs {
            g.add(&json!(["activity", 40]), x, Some(1), None);
        }
    }
    let tmp = std::env::temp_dir().join(format!("y2_reset_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let bap = json!({
        "ws_state_file": tmp.join("accounts.json"),
        "xdr_chat": {"channels": ["instance", "fireteam", "global"], "fireteam_keep_s": 600},
        "xdr_chat_cmd": {},
    })
    .as_object()
    .cloned()
    .unwrap();
    let logs: Logs = Arc::default();
    let l2 = logs.clone();
    let log: frontier_social::admin::LogFn = Arc::new(move |n: &str, f: Vec<(String, Value)>| {
        let m: serde_json::Map<String, Value> = f.into_iter().collect();
        l2.lock().unwrap().push((n.to_string(), Value::Object(m)));
    });
    let (hub, facts, env) = (
        Arc::new(FakeHub(world.clone())),
        Arc::new(Facts(world.clone())),
        Arc::new(SimEnv(world.clone())),
    );
    let c = Chat::new(
        chat::config(Some(&bap)).unwrap(),
        bap.clone(),
        hub,
        facts.clone(),
        env,
        log.clone(),
        None,
    );
    let k = ChatCmd::new(
        chat_cmd::config(Some(&bap)).unwrap(),
        bap,
        c.clone(),
        None,
        facts,
        log,
    );
    let q: Calls = Arc::default();
    let q2 = q.clone();
    c.set_command_hook(Some(Arc::new(
        move |x: &str, ch: &str, t: &str, cid: i64| {
            q2.lock()
                .unwrap()
                .push((x.into(), ch.into(), t.into(), cid))
        },
    )));
    (world, c, k, q, logs)
}

async fn say(w: &Shared, c: &Arc<Chat>, k: &Arc<ChatCmd>, q: &Calls, x: &str, text: &str) -> String {
    w.lock().unwrap().sent.clear();
    c.on_chat_send(
        x,
        &json!({"event": "chat_send", "ch": "global", "text": text, "cid": 1}),
        true,
    );
    let calls: Vec<_> = std::mem::take(&mut *q.lock().unwrap());
    for (x, ch, t, cid) in calls {
        k.clone().on_command(x, ch, t, cid).await;
    }
    serde_json::to_string(&w.lock().unwrap().sent).unwrap()
}

fn why(logs: &Logs) -> Vec<Value> {
    logs.lock()
        .unwrap()
        .iter()
        .filter(|(n, f)| n == "chat_cmd" && f["cmd"] == "reset-instance")
        .map(|(_, f)| f["why"].clone())
        .collect()
}

#[tokio::test]
async fn the_leader_resets_where_resets_run() {
    let (w, c, k, q, logs) = setup(false, true);
    let installed = logs
        .lock()
        .unwrap()
        .iter()
        .find(|(n, _)| n == "chat_cmd_admin")
        .map(|(_, f)| f["beacon"].clone());
    assert_eq!(installed, Some(json!(true)), "the installed line says resets run");
    // a non-leader first: refused, nothing counts down
    let out = say(&w, &c, &k, &q, B, "/reset-instance").await;
    assert!(out.contains("Only the fireteam leader"), "{out}");
    // the leader: allowed, the countdown reaches the fireteam
    let out = say(&w, &c, &k, &q, A, "/reset-instance").await;
    assert!(out.contains("is resetting the instance in 10 s"), "{out}");
    assert!(out.contains(B), "the fireteam hears it: {out}");
    assert_eq!(why(&logs), vec![json!("not_leader"), Value::Null]);
    assert!(w.lock().unwrap().resets.is_empty(), "not before the countdown ends");
    w.lock().unwrap().sent.clear();
    w.lock().unwrap().clock += 10.5;
    k.tick();
    let g = w.lock().unwrap();
    assert_eq!(g.resets, vec![(1, A.to_string(), format!("reset:{A}"))]);
    assert!(serde_json::to_string(&g.sent).unwrap().contains("Resetting the instance now."));
    drop(g);
    let fired = logs
        .lock()
        .unwrap()
        .iter()
        .any(|(n, f)| n == "chat_cmd_reset" && f["what"] == "fired" && f["how"] == "launch_targets");
    assert!(fired);
}

#[tokio::test]
async fn refusals_in_the_pythons_order() {
    // a stranger in the instance: "stranger" even where resets run
    let (w, c, k, q, logs) = setup(true, true);
    let out = say(&w, &c, &k, &q, A, "/reset-instance").await;
    assert!(out.contains("Someone outside your fireteam"), "{out}");
    // the boss is dead: "boss_dead" (before "unavailable")
    let (w2, c2, k2, q2, logs2) = setup(false, false);
    w2.lock().unwrap().ended.insert(1, "crota".into());
    let out = say(&w2, &c2, &k2, &q2, A, "/reset-instance").await;
    assert!(out.contains("The boss of this instance is dead"), "{out}");
    // no resets on this world (no instance_beacon_x360): "unavailable" for the leader
    w2.lock().unwrap().ended.clear();
    let (w3, c3, k3, q3, logs3) = setup(false, false);
    let out = say(&w3, &c3, &k3, &q3, A, "/reset-instance").await;
    assert!(out.contains("Instance resets are not available on this world."), "{out}");
    assert_eq!(why(&logs), vec![json!("stranger")]);
    assert_eq!(why(&logs2), vec![json!("boss_dead")]);
    assert_eq!(why(&logs3), vec![json!("unavailable")]);
    assert!(w.lock().unwrap().resets.is_empty() && w3.lock().unwrap().resets.is_empty());
}
