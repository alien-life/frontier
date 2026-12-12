//! X7: control.py ported (frontier_server::sandbox_control). (1) Parity: the same command lines through control.py (tools/control_ref.py ->
//! tests/data/control_ref.json) and through the Rust Control on the same clock: every results.jsonl line equal (the JSON decoder's own
//! message aside), status.json after each look equal, the loot overrides equal. (2) Routing: a host command goes to the instance the
//! world names and is answered; a character command is offered on the bus until "sandbox_taken", answered by "sandbox_result"; the
//! server's own "sandbox_queue_host" is taken like a host command; "control_report" rows show in status.

use std::sync::{Arc, Mutex};

use frontier_actor::{EventBus, Recipient};
use frontier_instance::{Record, WorldEvent};
use frontier_server::sandbox_control::{Cmd, Control, ControlCfg, ControlWorld};
use serde_json::{json, Map, Value};

#[derive(Default)]
struct World {
    instance: Mutex<bool>,
    sent: Mutex<Vec<Cmd>>,
}
impl ControlWorld for World {
    fn host(&self, c: &Cmd) -> Option<Value> {
        if !*self.instance.lock().unwrap() {
            return None;
        }
        self.sent.lock().unwrap().push(c.clone());
        Some(json!({"sent_to": "stub"}))
    }
    fn rows(&self) -> Vec<(String, Map<String, Value>)> {
        Vec::new()
    }
    fn catalog(&self, _a: &[String]) -> Result<Value, String> {
        Err("stub".into())
    }
}

fn log(dir: &std::path::Path) -> frontier_shell::log::Logger {
    frontier_shell::log::Logger::open(
        &dir.join("server.jsonl"),
        64,
        frontier_shell::log::BlobPolicy {
            hex: false,
            limit: 0,
        },
    )
    .unwrap()
}

fn tmp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("frontier-sandbox-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn append(dir: &std::path::Path, lines: &[&str]) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("commands.jsonl"))
        .unwrap();
    for l in lines {
        writeln!(f, "{l}").unwrap();
    }
}

fn status_of(dir: &std::path::Path) -> Value {
    std::fs::read_to_string(dir.join("status.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

#[tokio::test]
async fn control_matches_control_py() {
    let r: Value = serde_json::from_str(include_str!("data/control_ref.json")).unwrap();
    let dir = tmp("ref");
    let bap = json!({"sandbox_control_dir": dir.display().to_string(), "sandbox_command_timeout": 30,
                     "ws_loot_squads": {"11111111/1/1": {"kill": "base"}}});
    let bap = bap.as_object().unwrap().clone();
    let cfg = ControlCfg::from_settings(&bap, None).unwrap();
    let c = Control::new(cfg, &bap, Arc::new(World::default()), None, log(&dir));
    append(&dir, &[r#"{"serial": "old", "cmd": "status", "args": []}"#]);
    let mut clock = 1000.0;
    let mut statuses = Vec::new();
    let steps: Vec<(&str, Vec<&str>)> = vec![
        ("first_look", vec![]),
        (
            "lines",
            vec![
                r#"{"serial": "s1", "t": 1.0, "cmd": "status", "args": []}"#,
                r#"{"serial": "s2", "cmd": "loot", "args": ["7ae7a451/1/4", "squad_kill"]}"#,
                r#"{"serial": "s3", "cmd": "loot", "args": ["fallen", "kind_table"]}"#,
                r#"{"serial": "s4", "cmd": "loot", "args": ["zz/1/4", "t"]}"#,
                r#"{"serial": "s5", "cmd": "loot", "args": ["one"]}"#,
                r#"{"serial": "s6", "cmd": "dance", "args": []}"#,
                r#"{"serial": "s7", "cmd": "time", "args": "0.5"}"#,
                "garbage",
                "[1, 2]",
                r#"{"serial": "s8", "cmd": "time", "args": [0.5], "player": "Guardian"}"#,
                r#"{"serial": "s9", "cmd": "level", "args": [5], "player": 1234}"#,
                r#"{"serial": "s10", "cmd": "status"}"#,
            ],
        ),
        ("expire", vec![]),
    ];
    for (step, lines) in steps {
        append(&dir, &lines);
        if step == "expire" {
            clock += 31.0;
        }
        c.poll(clock);
        clock += 1.0;
        statuses.push(json!({"step": step, "status": status_of(&dir)}));
    }
    let got: Vec<String> = std::fs::read_to_string(dir.join("results.jsonl"))
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    let want: Vec<String> = r["results_raw"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(got.len(), want.len(), "{got:#?}");
    for (g, w) in got.iter().zip(&want) {
        // the line's head is byte-equal (world_sandbox.py greps `"serial": "<s>"`), the whole line equal as JSON
        let head = |s: &str| {
            s.split(", \"result\"")
                .next()
                .unwrap()
                .split(", \"error\"")
                .next()
                .unwrap()
                .to_string()
        };
        assert_eq!(head(g), head(w));
        let (mut gv, mut wv): (Value, Value) = (
            serde_json::from_str(g).unwrap(),
            serde_json::from_str(w).unwrap(),
        );
        if wv["error"]
            .as_str()
            .is_some_and(|e| e.starts_with("Expecting value"))
        {
            // the JSON decoder's own message (Python: json.JSONDecodeError; Rust: serde_json)
            gv["error"] = Value::Null;
            wv["error"] = Value::Null;
        }
        assert_eq!(gv, wv);
    }
    assert_eq!(Value::Array(statuses), r["status"]);
    assert_eq!(Value::Object(c.loot_overrides()), r["overrides"]);
}

#[tokio::test]
async fn host_and_character_routing() {
    let dir = tmp("route");
    let bap = json!({"sandbox_control_dir": dir.display().to_string()});
    let bap = bap.as_object().unwrap().clone();
    let bus: EventBus<WorldEvent> = EventBus::default();
    let offers: Arc<Mutex<Vec<Value>>> = Arc::default();
    let o2 = offers.clone();
    let _s = bus.subscribe_filtered(
        Recipient::from_sink("offers", move |e: WorldEvent| {
            if let WorldEvent::Custom {
                data: Record::Other(o),
                ..
            } = &e
            {
                o2.lock()
                    .unwrap()
                    .push(o.0.downcast_ref::<Value>().unwrap().clone());
            }
        }),
        |e| matches!(e, WorldEvent::Custom { topic, .. } if topic == "sandbox_character"),
    );
    let world = Arc::new(World::default());
    let c = Control::new(
        ControlCfg::from_settings(&bap, None).unwrap(),
        &bap,
        world.clone(),
        Some(bus.clone()),
        log(&dir),
    );
    c.poll(100.0); // the first look (no file yet)
    append(
        &dir,
        &[
            r#"{"serial": "h1", "cmd": "time", "args": ["0.25"], "player": "22"}"#,
            r#"{"serial": "c1", "cmd": "level", "args": ["7"], "player": "22"}"#,
        ],
    );
    c.poll(101.0);
    // no instance yet: the host command waits; the character command is offered
    assert!(world.sent.lock().unwrap().is_empty());
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let first = offers.lock().unwrap().clone();
    assert_eq!(first.len(), 1);
    assert_eq!(
        (
            first[0]["cmd"].clone(),
            first[0]["args"].clone(),
            first[0]["player"].clone()
        ),
        (json!("level"), json!(["7"]), json!("22"))
    );
    let offer = first[0]["offer"].clone();
    // an instance appears: taken and answered
    *world.instance.lock().unwrap() = true;
    c.poll(102.0);
    assert_eq!(world.sent.lock().unwrap()[0].cmd, "time");
    // the WorldServer takes the character command: no more offers; its result is the answer
    c.on_event("sandbox_taken", &json!({"offer": offer}), 102.5);
    let n = offers.lock().unwrap().len();
    c.poll(103.0);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        offers.lock().unwrap().len(),
        n,
        "a taken command is not offered again"
    );
    c.on_event("sandbox_result", &json!({"offer": offer, "serial": "c1", "cmd": "level", "ok": true, "result": {"level": 7}}), 104.0);
    // the server's own chain_end, and a reported row
    c.on_event("sandbox_queue_host", &json!({"serial": "c1/end", "cmd": "chain_end", "args": ["3"], "player": "22", "activity": 40}), 104.0);
    c.on_event(
        "control_report",
        &json!({"key": "gateway:x", "info": {"kind": "gateway", "character_id": 22}}),
        104.0,
    );
    c.poll(105.0);
    let sent = world.sent.lock().unwrap().clone();
    assert_eq!(
        (sent[1].cmd.as_str(), sent[1].extra.get("activity")),
        ("chain_end", Some(&json!(40)))
    );
    let res: Vec<Value> = std::fs::read_to_string(dir.join("results.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let by = |s: &str| res.iter().find(|r| r["serial"] == s).cloned().unwrap();
    assert_eq!(by("h1")["ok"], true);
    assert_eq!(by("c1")["result"], json!({"level": 7}));
    assert_eq!(by("c1/end")["cmd"], "chain_end");
    let st = c.status(106.0);
    assert_eq!(st["players"][0]["character_id"], 22);
    assert_eq!(st["queued"], Value::Null);
}
