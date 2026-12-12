//! Differential reference against the Python (tests/fixtures/python_reference.json, made by
//! tests/fixtures/dump_python_reference.py from destiny_re's own Engine on a fake clock): the same synthetic scene played on
//! the Rust instance with frontier-features, compared at the domain level - every beat (order, name, the event that fired it,
//! its rows with their values), every take-back / respawn line, every loot event (character, source, slot, count, nonce,
//! unclaimed, table).
//!
//! Times: the Python fires a beat at the first tick with due <= now + 20 ms (ticks every 10 ms here) and expires a death at the
//! first tick after the window; the Rust instance fires at the due time itself. Times are compared within 60 ms + 3 % (a
//! repeat re-queues from the Python's early firing, so its drift adds up), and the
//! activity-time-derived members (a squad's seed +0x48 - index x 65213, a sequence's start +0x0) within one unit.

mod common;
use common::*;
use frontier_features::ContentStore;
use frontier_instance::*;
use serde_json::{json, Value};

const MA: [u8; 8] = [0x5c, 0, 0, 0, 0, 0, 0, 0xa1];
const MF: [u8; 8] = [0x5c, 0, 0, 0, 0, 0, 0, 0xf2];
const B7: u32 = 0xD7F6_8DA0;
const B13: u32 = 0x7556_A7BB;
const TOL_MS: i64 = 60;

/// the time tolerance at `t`: 60 ms, plus 3 % for the Python's drift (a repeat re-queues from its early firing time)
fn tol(t: i64) -> i64 {
    TOL_MS + t * 3 / 100
}

fn reference() -> Value {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/python_reference.json");
    serde_json::from_slice(&std::fs::read(p).expect("fixture")).expect("json")
}

fn slots() -> frontier_features::SlotList {
    let mut v = Vec::new();
    for (bubble, bundle) in [(6u32, 0x5A5A_0006u32), (7, B7), (13, B13)] {
        for i in 1..=3 {
            v.push(json!({"slot": 900 + bubble * 10 + i, "bundle": format!("{bundle:08X}"), "type": 1, "index": i,
                          "bubble": bubble, "auth": "8080071E", "sense": "80800357"}));
        }
    }
    dump(Value::Array(v))
}

fn sandbox_doc() -> Value {
    json!({"scenarios": {"cosmo_patrols_1": {"on_leave": "clear", "bubbles": {
        "7": {"squads": [{"select": format!("{B7:08X}/1/1"), "units": [2, 1]}, {"select": format!("{B7:08X}/1/2"), "units": [1]}],
              "respawn": {"after": "wipe", "seconds": 20}},
        "13": {"squads": [{"select": format!("{B13:08X}/1/3"), "units": [3]}], "delay": 0.5}}}}})
}

fn script() -> Value {
    let b7 = format!("{B7:08X}");
    json!([
        {"name": "pe_start", "on": {"event": "bubble", "bubble": 7}, "delay": 2.0,
         "rows": [{"slot": {"bundle": b7, "type": 5, "index": 1}, "builder": "sequence", "args": {"start": "$time"}}]},
        {"name": "pe_mid", "on": {"event": "beat", "name": "pe_start"}, "delay": 1.5,
         "rows": [{"slot": {"bundle": b7, "type": 32, "index": 2}, "builder": "player_objective", "args": {"state": 3, "players": -1}},
                  {"slot": {"bundle": b7, "type": 5, "index": 1}, "builder": "sequence",
                   "args": {"start": "$beat_time:pe_start", "serial": 2}}]},
        {"name": "pe_done", "on": {"event": "squad_wiped", "slot": format!("{b7}/1/2")}, "delay": 0.5, "loot": "pe_table",
         "loot_to": "instance",
         "rows": [{"slot": {"bundle": b7, "type": 32, "index": 2}, "builder": "player_objective", "args": {"state": 0, "players": -1}}]}
    ])
}

fn build(script: Value) -> Scene {
    build_with(script, sandbox_doc())
}

fn build_with(script: Value, doc: Value) -> Scene {
    let settings = json!({"ah_sandbox_file": "sb.json", "ah_script": script, "ah_player_sensor": false,
                          "ws_loot_tables": {"x": {"xp": 1}}});
    let mut setup = Setup::new("cosmo_patrols_1", settings, slots());
    setup.start_bubble = 56;
    let mut st = ContentStore::new();
    st.add_sandbox("sb.json", doc.to_string().as_bytes(), None)
        .unwrap();
    setup.store = st;
    let mut s = setup.build();
    s.join_as(1, MA, 21, 22);
    s.join_as(2, MF, 23, 24);
    s
}

/// relative ms since the instance started (1000)
fn at(s: &mut Scene, ms: u64) {
    let target = 1000 + ms;
    if target > s.now {
        s.advance(target - s.now);
    }
}

fn incident(first: u8, ints: &[u16], attacker: Option<i64>) -> Incident {
    let mut data = vec![first];
    data.extend(1u8..20);
    Incident {
        records: vec![ints.to_vec()],
        names: vec![],
        slots: vec![],
        killer: Some(Party {
            player: attacker,
            type_hash: if attacker.is_none() {
                Some(0xF0B8_19F4)
            } else {
                None
            },
        }),
        victim: Some(Party {
            player: None,
            type_hash: Some(0xF0B8_19F4),
        }),
        data,
    }
}

fn squad(index: u16, bundle: u32) -> SlotKey {
    SlotKey {
        bundle,
        kind: 1,
        index,
    }
}

fn record_json(r: &Record) -> Value {
    match r {
        Record::Int(v) => json!(*v as i64),
        Record::Real(f) => json!(*f as f64),
        Record::Struct(m) => Value::Object(
            m.iter()
                .map(|(k, v)| (k.to_string(), record_json(v)))
                .collect(),
        ),
        Record::List(l) => Value::Array(
            l.iter()
                .map(|x| x.as_ref().map_or(Value::Null, record_json))
                .collect(),
        ),
        Record::Other(_) => match r.as_poly() {
            Some(p) => json!({"definition": p.definition, "body": record_json(&p.body)}),
            None => Value::Null,
        },
    }
}

/// (t, kind, fields) of the Rust run, in the fixture's shape
fn rust_log(s: &Scene) -> Vec<Value> {
    let mut out = Vec::new();
    let mut last_rows: Vec<SensorRow> = Vec::new();
    for (t, o) in &s.out {
        let rel = *t as i64 - 1000;
        match o {
            Output::Send {
                msg: HostMsg::Rows(r),
                ..
            } if r.why == RowsWhy::Feature => last_rows = r.rows.clone(),
            Output::Log(n) if n.note == "ah_beat" && n.get("rows").is_some() => {
                let sent = n.get("sent") == Some(&LogValue::B(true));
                let rows: Vec<Value> = if sent {
                    last_rows
                        .iter()
                        .map(|r| {
                            json!({"slot": frontier_features::slots::key_text(&r.slot), "auth": format!("{:08X}", r.auth),
                                   "reset": r.reset, "value": match &r.body { RowBody::Value(v) => record_json(v), RowBody::Reset => Value::Null }})
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let s_ = |k: &str| match n.get(k) {
                    Some(LogValue::S(x)) => x.clone(),
                    _ => String::new(),
                };
                let at_ = match n.get("activity_time") {
                    Some(LogValue::I(x)) => *x,
                    _ => 0,
                };
                // fired_by is the Python's why dict (JSON): its "event"
                let event = match n.get("fired_by") {
                    Some(LogValue::J(j)) => serde_json::from_str::<Value>(j).unwrap_or_default()
                        ["event"]
                        .as_str()
                        .unwrap_or("")
                        .to_string(),
                    _ => String::new(),
                };
                out.push(json!({"t": rel, "note": "beat", "beat": s_("beat"), "event": event, "sent": sent,
                                "activity_time": at_, "rows": rows}));
            }
            Output::Log(n)
                if ["ah_on_leave", "sandbox_respawn", "ah_gone_take_back"].contains(&n.note) =>
            {
                let i = |k: &str| match n.get(k) {
                    Some(LogValue::I(x)) => json!(x),
                    Some(LogValue::B(b)) => json!(b),
                    Some(LogValue::S(x)) => json!(x),
                    _ => Value::Null,
                };
                out.push(json!({"t": rel, "note": n.note, "bubble": i("bubble"), "skipped": i("skipped"),
                                "cleared": if n.note == "ah_on_leave" { i("cleared") } else { Value::Null },
                                "slot": i("slot"), "generation": i("generation")}));
            }
            _ => {}
        }
    }
    out
}

fn rust_loot(s: &Scene) -> Vec<Value> {
    s.out
        .iter()
        .filter_map(|(t, o)| match o {
            Output::Event(WorldEvent::Content(ContentEvent::Loot(l))) => Some((*t as i64 - 1000, l.clone())),
            _ => None,
        })
        .map(|(t, l)| {
            let slot = |k: &Option<SlotKey>| {
                k.map_or(Value::Null, |k| json!([format!("{:08X}", k.bundle), k.kind, k.index]))
            };
            let (source, sl, count, unclaimed, table) = match &l.source {
                LootSource::SquadKill {
                    slot: k,
                    count,
                    unclaimed,
                    ..
                } => ("squad_kill", slot(k), json!(count), *unclaimed, Value::Null),
                LootSource::SquadWiped { slot: k, .. } => ("squad_wiped", slot(&Some(*k)), Value::Null, false, Value::Null),
                LootSource::Incident { .. } => ("incident", Value::Null, Value::Null, false, Value::Null),
                LootSource::Table { table, .. } => ("table", Value::Null, Value::Null, false, json!(table)),
            };
            json!({"t": t, "character": l.character_id, "source": source, "slot": sl, "count": count,
                   "nonce": l.nonce.is_some(), "unclaimed": unclaimed, "table": table})
        })
        .collect()
}

/// numbers equal, except the activity-time-derived members within one unit
fn same_value(
    py: &Value,
    rs: &Value,
    auth: &str,
    path: &str,
    index: i64,
    at_py: i64,
    at_rs: i64,
) -> Result<(), String> {
    match (py, rs) {
        (Value::Object(a), Value::Object(b)) => {
            let ka: Vec<&String> = a.keys().collect();
            let kb: Vec<&String> = b.keys().collect();
            if ka != kb {
                return Err(format!("{path}: keys {ka:?} != {kb:?}"));
            }
            for k in a.keys() {
                same_value(
                    &a[k],
                    &b[k],
                    auth,
                    &format!("{path}.{k}"),
                    index,
                    at_py,
                    at_rs,
                )?;
            }
            Ok(())
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return Err(format!("{path}: lengths {} != {}", a.len(), b.len()));
            }
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                same_value(x, y, auth, &format!("{path}[{i}]"), index, at_py, at_rs)?;
            }
            Ok(())
        }
        (Value::Number(x), Value::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            let timed =
                (auth == "8080071E" && path == ".72") || (auth == "808029A1" && path == ".0");
            if timed {
                let off = if auth == "8080071E" { index * 65213 } else { 0 };
                let (dx, dy) = (x as i64 - off, y as i64 - off);
                if (dx - dy).abs() <= 1
                    && (path != ".72" || (dx - at_py).abs() <= 1 && (dy - at_rs).abs() <= 1)
                {
                    return Ok(());
                }
                return Err(format!("{path}: time {dx} != {dy}"));
            }
            if (x - y).abs() > 1e-6 {
                return Err(format!("{path}: {x} != {y}"));
            }
            Ok(())
        }
        (Value::Null, Value::Null) => Ok(()),
        _ => Err(format!("{path}: {py} != {rs}")),
    }
}

/// -> (beats, rows, lines, loot) compared
fn compare(name: &str, py: &Value, s: &Scene) -> (usize, usize, usize, usize) {
    let rlog = rust_log(s);
    let plog: Vec<Value> = py["log"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let mut e = e.clone();
            e.as_object_mut().unwrap().remove("who");
            e
        })
        .collect();
    let names = |l: &[Value]| -> Vec<String> {
        l.iter()
            .map(|e| {
                format!(
                    "{}:{}",
                    e["note"].as_str().unwrap(),
                    e["beat"].as_str().or(e["slot"].as_str()).unwrap_or("")
                )
            })
            .collect()
    };
    assert_eq!(
        names(&plog),
        names(&rlog),
        "{name}: the same lines in the same order"
    );
    let (mut beats, mut rows, mut lines) = (0, 0, 0);
    for (p, r) in plog.iter().zip(&rlog) {
        let dt = p["t"].as_i64().unwrap() - r["t"].as_i64().unwrap();
        assert!(
            dt.abs() <= tol(p["t"].as_i64().unwrap()),
            "{name}: {p} at {} vs {}",
            p["t"],
            r["t"]
        );
        if p["note"] == "beat" {
            beats += 1;
            assert_eq!(p["event"], r["event"], "{name}: fired_by of {}", p["beat"]);
            assert_eq!(
                p["sent"].as_bool(),
                r["sent"].as_bool(),
                "{name}: {}",
                p["beat"]
            );
            let (pr, rr) = (p["rows"].as_array().unwrap(), r["rows"].as_array().unwrap());
            assert_eq!(
                pr.len(),
                rr.len(),
                "{name}: rows of {}: {pr:?} vs {rr:?}",
                p["beat"]
            );
            for (a, b) in pr.iter().zip(rr) {
                rows += 1;
                assert_eq!(a["slot"], b["slot"], "{name} {}", p["beat"]);
                assert_eq!(a["auth"], b["auth"], "{name} {}", p["beat"]);
                assert_eq!(a["reset"], b["reset"], "{name} {}", p["beat"]);
                let index = a["slot"]
                    .as_str()
                    .unwrap()
                    .rsplit('/')
                    .next()
                    .unwrap()
                    .parse::<i64>()
                    .unwrap();
                if let Err(e) = same_value(
                    &a["value"],
                    &b["value"],
                    a["auth"].as_str().unwrap(),
                    "",
                    index,
                    p["activity_time"].as_i64().unwrap(),
                    r["activity_time"].as_i64().unwrap(),
                ) {
                    panic!(
                        "{name}: beat {} row {}: {e}\n py {}\n rs {}",
                        p["beat"], a["slot"], a["value"], b["value"]
                    );
                }
            }
        } else {
            lines += 1;
            for k in ["bubble", "skipped", "cleared", "slot", "generation"] {
                let (a, b) = (&p[k], &r[k]);
                let same = a == b
                    || (a.is_null() && b == &json!(false))
                    || (b.is_null() && a == &json!(false));
                assert!(same, "{name}: {} {k}: {a} vs {b}", p["note"]);
            }
        }
    }
    let rl = rust_loot(s);
    let pl = py["loot"].as_array().unwrap();
    assert_eq!(
        pl.len(),
        rl.len(),
        "{name}: loot events\n py {pl:?}\n rs {rl:?}"
    );
    for (a, b) in pl.iter().zip(&rl) {
        let dt = a["t"].as_i64().unwrap() - b["t"].as_i64().unwrap();
        assert!(
            dt.abs() <= tol(a["t"].as_i64().unwrap()),
            "{name}: loot {a} vs {b}"
        );
        for k in [
            "character",
            "source",
            "slot",
            "count",
            "nonce",
            "unclaimed",
            "table",
        ] {
            assert_eq!(a[k], b[k], "{name}: loot {k}: {a} vs {b}");
        }
    }
    (beats, rows, lines, pl.len())
}

#[test]
fn patrol_beats_kill_wipe_takeback() {
    let py = reference();
    let mut s = build(script());
    s.enter(1, 7);
    at(&mut s, 4000);
    s.enter(2, 7);
    at(&mut s, 5000);
    s.sense(1, vec![(squad(2, B7), squad_sense(1, 1))]);
    at(&mut s, 5100);
    s.incident(
        1,
        incident(0xA2, &[270, 649, 855, 899, 1142, 1364], Some(24)),
    );
    at(&mut s, 5200);
    s.sense(1, vec![(squad(2, B7), squad_sense(1, 0))]);
    at(&mut s, 8000);
    s.enter(1, 13);
    at(&mut s, 9000);
    s.enter(2, 13);
    at(&mut s, 10000);
    s.enter(2, 7);
    at(&mut s, 30000);
    let n = compare("patrol", &py["patrol"], &s);
    eprintln!("patrol: {n:?} (beats, rows, lines, loot) equal to the Python");
}

#[test]
fn kill_credit_shared() {
    let py = reference();
    let mut s = build(json!([]));
    s.enter(1, 7);
    at(&mut s, 100);
    s.enter(2, 7);
    at(&mut s, 2000);
    s.sense(1, vec![(squad(1, B7), squad_sense(1, 3))]);
    at(&mut s, 2100);
    s.incident(1, incident(0xA2, &[270, 649, 855], Some(24)));
    at(&mut s, 2200);
    s.sense(1, vec![(squad(1, B7), squad_sense(1, 2))]);
    at(&mut s, 3000);
    s.incident(1, incident(0xA1, &[270, 649, 855], Some(22)));
    at(&mut s, 3100);
    s.sense(1, vec![(squad(1, B7), squad_sense(1, 1))]);
    at(&mut s, 4000);
    s.incident(1, incident(0xAA, &[270, 649, 855], None));
    at(&mut s, 4100);
    s.sense(1, vec![(squad(1, B7), squad_sense(1, 0))]);
    at(&mut s, 5000);
    s.sense(1, vec![(squad(2, B7), squad_sense(1, 1))]);
    at(&mut s, 5100);
    s.incident(1, incident(0xA2, &[270, 649, 855], Some(24)));
    at(&mut s, 7000);
    s.sense(1, vec![(squad(2, B7), squad_sense(1, 0))]);
    at(&mut s, 8000);
    let n = compare("kill_credit", &py["kill_credit"], &s);
    eprintln!("kill_credit: {n:?} (beats, rows, lines, loot) equal to the Python");
}

fn obj(i: u16, state: i64) -> Value {
    json!({"slot": {"bundle": format!("{B7:08X}"), "type": 32, "index": i}, "builder": "player_objective",
           "args": {"state": state, "players": -1}})
}

#[test]
fn script_event_forms() {
    let py = reference();
    let b7 = format!("{B7:08X}");
    let script = json!([
        {"name": "c_show", "on": {"event": "bubble", "bubble": 7}, "delay": 1.0, "rows": [obj(2, 1)]},
        {"name": "c_timer", "on": {"event": "timer", "after": "snapshot", "seconds": 3}, "rows": [obj(2, 2)]},
        {"name": "c_all", "on": {"event": "all", "of": [{"event": "squad_kill", "slot": format!("{b7}/1/1")}, {"event": "beat", "name": "c_show"}]},
         "delay": 0.5, "rows": [obj(2, 3)]},
        {"name": "c_nth", "on": {"event": "squad_kill", "slot": format!("{b7}/1/1"), "nth": 2}, "rows": [obj(3, 3)]},
        {"name": "c_wipe", "on": {"event": "incident", "match": "player_death", "bubble": 7}, "once": false, "delay": 0.2,
         "rows": [{"slot": {"bundle": b7, "type": 5, "index": 1}, "builder": "sequence", "args": {"start": "$time"}}]},
        {"name": "c_repeat", "on": {"event": "beat", "name": "c_show"}, "repeat": 2, "delay": 0.5,
         "rows": [{"slot": {"bundle": b7, "type": 1, "index": 3}, "auth": "8080071E", "has_sense": true,
                   "value": {"0x2C": {"0": 1, "4": [1]}, "0x44": 1}}]}
    ]);
    let mut s = build_with(script, json!({"scenarios": {}}));
    s.enter(1, 7);
    at(&mut s, 2000);
    s.sense(1, vec![(squad(1, B7), squad_sense(1, 3))]);
    at(&mut s, 2100);
    s.incident(1, incident(0xA1, &[270, 649, 855], Some(22)));
    at(&mut s, 2200);
    s.sense(1, vec![(squad(1, B7), squad_sense(1, 2))]);
    at(&mut s, 3100);
    s.incident(1, incident(0xA1, &[270, 649, 855], Some(22)));
    at(&mut s, 3200);
    s.sense(1, vec![(squad(1, B7), squad_sense(1, 1))]);
    at(&mut s, 4000);
    s.incident(1, incident(0xAA, &[270, 649, 750, 977], None));
    at(&mut s, 4500);
    s.incident(1, incident(0xAA, &[270, 649, 750, 977], None));
    at(&mut s, 6000);
    s.enter(1, 13);
    at(&mut s, 9000);
    let n = compare("script_forms", &py["script_forms"], &s);
    eprintln!("script_forms: {n:?} (beats, rows, lines, loot) equal to the Python");
}

/// chain_end (worldserver `_chain` -> control.queue_host, R178 step 3), as V4 sends it back into the instance:
/// Command::Feature{"chain_end", [seconds, activity, character_id]} -> the run-time beat "lifetime:chain_end" after the delay,
/// Lifetime state 8 with the joinable flag and the character's bubble's time-of-day pin, to every member.
#[test]
fn chain_end_lifetime_8() {
    let py = reference();
    let mut dumped = slots();
    dumped.push(frontier_features::SlotInfo {
        key: SlotKey {
            bundle: 0x0BAD_F00D,
            kind: 16,
            index: 3,
        },
        slot: Some(1),
        bubble: -1,
        auth: Some(0x8080_08A3),
        sense: None,
        record: true,
    });
    let settings = json!({"ah_player_sensor": false, "ah_lifetime_joinable": true});
    let mut setup = Setup::new("cosmo_patrols_1", settings, dumped);
    setup.start_bubble = 56;
    setup.cfg.time_of_day = TimeOfDay::PerBubble {
        bubbles: vec![(7, 0.25)],
        default: Some(0.75),
    };
    let mut s = setup.build();
    s.join_as(1, MA, 21, 22);
    s.join_as(2, MF, 23, 24);
    s.enter(1, 7);
    at(&mut s, 100);
    s.enter(2, 7);
    at(&mut s, 1000);
    s.command("chain_end", &["2", "427", "22"]);
    at(&mut s, 4000);
    let n = compare("chain_end", &py["chain_end"], &s);
    eprintln!("chain_end: {n:?} (beats, rows, lines, loot) equal to the Python");
    // the beat went to both members
    for m in [1, 2] {
        assert!(s.feature_rows(m, 0).iter().any(|(_, rows)| rows
            .iter()
            .any(|r| r.slot.kind == 16 && val(r).int_at(&[0]) == Some(8))));
    }
}

/// X5-12: sandbox_ctl's host commands (objects, devices, sequence, spawn of a slot with units + task, a form with a timed step, clear)
/// and squad_objectives.clear_bubble (a fired script beat's squad, a placed squad; a not-yet-fired placing beat blocked) against the
/// Python's Engine._command / clear_bubble (fixture scenario "sandbox_ctl").
#[test]
fn sandbox_ctl_commands_and_clear_bubble() {
    let py = reference();
    let b7 = format!("{B7:08X}");
    let b13 = format!("{B13:08X}");
    let doc = json!({"forms": {"ambush": {"cosmo_patrols_1": {"13": {"squads": [{"select": format!("{b13}/1/3"), "units": [2]}],
                                                                    "then": [{"delay": 1.5, "squads": [{"select": format!("{b13}/1/3"), "units": [1]}]}]}}}},
                     "scenarios": {"cosmo_patrols_1": {"bubbles": {"7": {"squads": [{"select": format!("{b7}/1/1"), "units": [2, 1]}]}}}}});
    let script = json!([
        {"name": "w1", "on": {"event": "bubble", "bubble": 7}, "delay": 0.5,
         "rows": [{"slot": {"bundle": b7, "type": 1, "index": 2}, "builder": "squad", "args": {"counts": [2], "generation": 1}}]},
        {"name": "w2", "on": {"event": "beat", "name": "never"},
         "rows": [{"slot": {"bundle": b7, "type": 1, "index": 2}, "builder": "squad", "args": {"counts": [3], "generation": 2}}]}
    ]);
    let mut s = build_with(script, doc);
    s.enter(1, 7);
    at(&mut s, 100);
    s.enter(2, 7);
    let ctl = |s: &mut Scene, args: &[&str]| {
        let mut a = vec!["22"];
        a.extend_from_slice(args);
        s.command("sandbox_ctl", &a);
    };
    at(&mut s, 2000);
    ctl(
        &mut s,
        &["objects", "7", &format!("{b7}/4/9,{b7}/4/10"), "on"],
    );
    at(&mut s, 2200);
    ctl(&mut s, &["devices", "7", &format!("{b7}/4/9"), "0.5"]);
    at(&mut s, 2400);
    ctl(&mut s, &["sequence", &format!("{b7}/5/1")]);
    at(&mut s, 2600);
    ctl(&mut s, &["spawn", "7", &format!("{b7}/1/2"), "4", "1"]);
    at(&mut s, 2800);
    ctl(&mut s, &["spawn", "13", "ambush"]);
    at(&mut s, 4000);
    ctl(&mut s, &["objects", "7", &format!("{b7}/4/9"), "off"]);
    at(&mut s, 4200);
    ctl(&mut s, &["clear", "13"]);
    at(&mut s, 5000);
    s.command("clear_bubble", &["7", "raid lens"]);
    at(&mut s, 8000);
    let n = compare("sandbox_ctl", &py["sandbox_ctl"], &s);
    eprintln!("sandbox_ctl: {n:?} (beats, rows, lines, loot) equal to the Python");
    assert!(n.0 >= 12, "{n:?}");
}
