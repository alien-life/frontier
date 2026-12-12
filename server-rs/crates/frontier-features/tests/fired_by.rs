//! Y8: `fired_by` of the `ah_beat` / `ah_transfer_order` lines is the Python's `why` dict (activityhost `_script_match`,
//! `_beat_tick`, `_run_beat`), value for value - the lane plans read it as a dict (`(e.get("fired_by") or {}).get("event")`).
//! Each event kind below is compared with the dict the Python writes for it (shapes from the l1p lane logs of 2026-10-28).
//! With `Y8_DUMP=<file>` the lines are also written as server.jsonl lines (LogValue::J parsed, as frontier-host's actor
//! does) for tools/y8_plan_parse_check.py (run with `-- --test-threads=1`).

mod common;
use common::*;
use frontier_features::ContentStore;
use frontier_instance::*;
use serde_json::{json, Map, Value};

fn store(beats: Value) -> ContentStore {
    let mut st = ContentStore::new();
    st.add_script(
        "chain.json",
        serde_json::to_vec(&json!({ "beats": beats }))
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    st
}

fn scene(beats: Value) -> Scene {
    let mut setup = Setup::new(
        "act_x",
        json!({"ah_script_file": "chain.json", "ah_player_sensor": false}),
        dump(json!([
            {"slot": 1, "bundle": "6F9FB620", "type": 1, "index": 9, "bubble": 19, "auth": "8080071E", "sense": "80800357"},
            {"slot": 2, "bundle": "6F9FB620", "type": 28, "index": 4, "bubble": 19, "auth": "808006EB", "sense": "808005C3"}
        ])),
    );
    setup.store = store(beats);
    setup.solo().build()
}

fn objective(index: u16, state: i64) -> Value {
    json!({"slot": {"bundle": "6F9FB620", "type": 32, "index": index}, "builder": "player_objective",
           "args": {"state": state, "players": -1}})
}

/// A log line as server.jsonl carries it (frontier-host actor.rs: LogValue::J is parsed into the value).
fn line(n: &LogNote) -> Value {
    let mut o = Map::new();
    o.insert("event".into(), json!("handler"));
    o.insert("note".into(), json!(n.note));
    for (k, v) in &n.fields {
        o.insert(
            k.to_string(),
            match v {
                LogValue::I(i) => json!(i),
                LogValue::S(s) => json!(s),
                LogValue::B(b) => json!(b),
                LogValue::L(l) => json!(l),
                LogValue::J(j) => serde_json::from_str(j).unwrap_or(Value::String(j.clone())),
            },
        );
    }
    Value::Object(o)
}

fn dump_lines(s: &Scene, tag: &str) {
    let Ok(path) = std::env::var("Y8_DUMP") else {
        return;
    };
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    for note in ["ah_beat", "ah_transfer_order"] {
        for n in s.logs(note) {
            let mut l = line(&n);
            l["test"] = json!(tag);
            writeln!(f, "{l}").unwrap();
        }
    }
}

/// fired_by of each `ah_beat` line of `beat` (sent or not), as the jsonl value.
fn fired(s: &Scene, beat: &str) -> Vec<Value> {
    s.logs("ah_beat")
        .iter()
        .filter(|n| n.get("beat") == Some(&LogValue::S(beat.into())))
        .map(|n| line(n)["fired_by"].clone())
        .collect()
}

#[test]
fn bubble_beat_all_squad_wiped_incident() {
    let beats = json!([
        {"name": "s1_show", "on": {"event": "bubble", "bubble": 19}, "delay": 2.0, "rows": [objective(6, 1)]},
        {"name": "s1_shown", "on": {"event": "beat", "name": "s1_show"}, "delay": 2.0, "rows": [objective(6, 3)]},
        {"name": "s1_done", "on": {"event": "all", "of": [{"event": "squad_wiped", "slot": "6F9FB620/1/9"},
                                                         {"event": "beat", "name": "s1_shown"}]},
         "delay": 0.5, "rows": [objective(6, 0)]},
        {"name": "late", "on": {"event": "bubble", "bubble": 19, "delay": 30.0}, "delay": 0.5, "rows": [objective(8, 1)]},
        {"name": "trig", "on": {"event": "incident", "match": "trigger"}, "rows": []},
        {"name": "wipe", "on": {"event": "incident", "match": "player_death", "bubble": 19}, "once": false, "rows": []}
    ]);
    let mut s = scene(beats);
    s.join(1);
    s.enter(1, 19);
    s.advance(4000);
    // Python: {"event": "bubble", "bubble": 7}
    assert_eq!(
        fired(&s, "s1_show"),
        vec![json!({"event": "bubble", "bubble": 19})]
    );
    // Python `_describe_rows`: with_body [{slot, bundle, type, index, auth, payload_bits, source}] (no payload_bits here), reset_only []
    let show = s
        .logs("ah_beat")
        .into_iter()
        .find(|n| n.get("beat") == Some(&LogValue::S("s1_show".into())))
        .unwrap();
    let wb = &line(&show)["with_body"];
    assert_eq!(wb[0]["bundle"], "6F9FB620");
    assert_eq!(wb[0]["type"], 32);
    assert_eq!(wb[0]["index"], 6);
    assert_eq!(wb[0]["source"], "ah_script[s1_show][0]");
    assert!(wb[0]["auth"].is_string());
    assert_eq!(line(&show)["reset_only"], json!([]));
    // Python: {"event": "beat", "after_beat": "sandbox:cosmo_patrols_1:pe_start"}
    assert_eq!(
        fired(&s, "s1_shown"),
        vec![json!({"event": "beat", "after_beat": "s1_show"})]
    );
    let squad = key("6F9FB620/1/9");
    s.sense(1, vec![(squad, squad_sense(1, 3))]);
    s.sense(1, vec![(squad, squad_sense(1, 0))]);
    s.advance(500);
    // Python: {"event": "squad_wiped", "slot": ["4C63792C", 1, 40], "all": 4, "delay": 1.5} (the group's delay = the beat's: no key)
    assert_eq!(
        fired(&s, "s1_done"),
        vec![json!({"event": "squad_wiped", "slot": ["6F9FB620", 1, 9], "all": 2})]
    );
    s.advance(30_000);
    // Python: {"event": "bubble", "bubble": 21, "delay": 30.0} - an event's own delay that differs from the beat's
    assert_eq!(
        fired(&s, "late"),
        vec![json!({"event": "bubble", "bubble": 19, "delay": 30.0})]
    );
    // Python: {"event": "incident", "ints": [1191], "names": ["trigger"], "slots": [["ED3C5B0A", 29, 174]]}; no slot = null
    s.incident(
        1,
        Incident {
            records: vec![vec![1191]],
            ..Default::default()
        },
    );
    s.advance(600);
    assert_eq!(
        fired(&s, "trig"),
        vec![json!({"event": "incident", "ints": [1191], "names": ["trigger"], "slots": null})]
    );
    s.incident(
        1,
        Incident {
            records: vec![vec![270, 649, 750, 977]],
            ..Default::default()
        },
    );
    s.advance(600);
    let w = fired(&s, "wipe");
    assert_eq!(w.len(), 1);
    assert_eq!(w[0]["event"], "incident");
    assert_eq!(w[0]["ints"], json!([270, 649, 750, 977]));
    assert!(w[0]["names"]
        .as_array()
        .unwrap()
        .contains(&json!("player_death")));
    dump_lines(&s, "bubble_beat_all_squad_wiped_incident");
}

#[test]
fn squad_kill_nth_and_event_delay() {
    let beats = json!([
        {"name": "second_kill", "on": {"event": "squad_kill", "slot": "6F9FB620/1/9", "nth": 2, "delay": 3.0}, "delay": 0.5,
         "rows": [objective(2, 3)]}
    ]);
    let mut s = scene(beats);
    s.join(1);
    s.enter(1, 19);
    let squad = key("6F9FB620/1/9");
    s.sense(1, vec![(squad, squad_sense(1, 4))]);
    s.sense(1, vec![(squad, squad_sense(1, 3))]);
    s.sense(1, vec![(squad, squad_sense(1, 2))]);
    s.advance(3000);
    assert_eq!(
        fired(&s, "second_kill"),
        vec![json!({"event": "squad_kill", "slot": ["6F9FB620", 1, 9], "delay": 3.0})]
    );
    dump_lines(&s, "squad_kill_nth_and_event_delay");
}

#[test]
fn sense_beat() {
    let beats = json!([
        {"name": "plate", "on": {"event": "sense", "slot": "6F9FB620/28/4", "member": "count", "at_least": 1}, "once": false,
         "delay": 0, "rows": [objective(3, 3)]}
    ]);
    let mut s = scene(beats);
    s.join(1);
    s.enter(1, 19);
    let mon = key("6F9FB620/28/4");
    let m = |count: i64| {
        Record::st([
            (0, Record::int((count > 0) as i64)),
            (4, Record::int(count)),
        ])
    };
    s.sense(1, vec![(mon, m(1))]);
    s.advance(10);
    // Python: {"event": "sense", "slot": "634863C2/1/3", "sense": {"slot": "634863C2/1/3", "any": 1, "count": 1, "was": 1}}
    // (no "was" on the first report: the count held before is unknown)
    assert_eq!(
        fired(&s, "plate"),
        vec![
            json!({"event": "sense", "slot": "6F9FB620/28/4", "sense": {"slot": "6F9FB620/28/4", "any": 1, "count": 1}})
        ]
    );
    dump_lines(&s, "sense_beat");
}

#[test]
fn timer_spawn_and_repeat() {
    let beats = json!([
        {"name": "late", "on": {"event": "timer", "after": "snapshot", "seconds": 10}, "rows": [objective(4, 1)]},
        {"name": "wave", "on": {"event": "bubble", "bubble": 19}, "delay": 1.0, "repeat": 5,
         "rows": [{"slot": {"bundle": "6F9FB620", "type": 1, "index": 9}, "auth": "8080071E", "has_sense": true,
                   "value": {"0x2C": {"0": 1, "4": [2]}, "0x44": 1}}]}
    ]);
    let mut s = scene(beats);
    s.join(1);
    s.enter(1, 19);
    s.advance(11_500);
    // Python: {"event": "timer", "after": "snapshot", "seconds": 10}
    assert_eq!(
        fired(&s, "late"),
        vec![json!({"event": "timer", "after": "snapshot", "seconds": 10})]
    );
    // Python: the first by its event, then {"event": "repeat", "repeat": n, "bubble": where}
    assert_eq!(
        fired(&s, "wave"),
        vec![
            json!({"event": "bubble", "bubble": 19}),
            json!({"event": "repeat", "repeat": 1, "bubble": 19}),
            json!({"event": "repeat", "repeat": 2, "bubble": 19}),
        ]
    );
    dump_lines(&s, "timer_spawn_and_repeat");
}

#[test]
fn beat_transfer_order_and_command() {
    let beats = json!([
        {"name": "go", "on": {"event": "bubble", "bubble": 19}, "delay": 0.1, "transfer": {"bubble": 20, "members": "all"},
         "rows": [objective(5, 3)]},
        {"name": "by_hand", "on": {"event": "beat", "name": "never"}, "rows": [objective(5, 1)]}
    ]);
    let mut s = scene(beats);
    s.join(1);
    s.enter(1, 19);
    s.advance(200);
    // Python: ah_transfer_order fired_by={"beat": name}
    let t = s.logs("ah_transfer_order");
    assert_eq!(t.len(), 1);
    assert_eq!(line(&t[0])["fired_by"], json!({"beat": "go"}));
    s.command("beat", &["by_hand"]);
    s.advance(10);
    assert_eq!(fired(&s, "by_hand"), vec![json!({"event": "command"})]);
    dump_lines(&s, "beat_transfer_order_and_command");
}
