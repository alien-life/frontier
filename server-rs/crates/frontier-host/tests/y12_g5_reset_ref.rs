//! Y12 parity (AUDIT_A1 G5: chat_cmd_x360 /reset-instance in a raid phase, PORTED-UNTESTED "wiring").
//! tests/data/y12_g5_reset_ref.json (tools/y12_g5_reset_ref.py) holds two halves of the Python path:
//! 1. chat_cmd_x360.fire_reset's hand-off to instance_beacon raid_restart: by "reset:<requester>", delay reset_raid_delay_s 2.0, the
//!    phase; the origin is the requester's link while it is live, else the first live member. frontier-server social_facts.rs
//!    reset_instance sends the same as Command::Feature "raid_reset" [{"by", "delay_s"}] (chat_cmd.rs builds by = "reset:{by}" and
//!    the delay from reset_raid_delay_s, default 2.0); the Rust host takes the first member as the origin.
//! 2. instance_beacon_x360.raid_restart over the real moon_beacons.json raid section: replayed here through the RaidFeature's
//!    Command "raid_reset" on a two-member instance of moon_portal_2 (A account 21 / character 22, F 23 / 24, as the Python's links),
//!    comparing per step the raid_restart / raid_clones lines and the chains (character, row, chain_s, serial).

#[path = "../../frontier-instance/tests/common/mod.rs"]
mod common;

use std::sync::Arc;

use common::*;
use frontier_host::raid::{LaunchBook, RaidCfg, RaidLayer, RaidSpec};
use frontier_instance::*;
use serde_json::{json, Value as J};

fn doc() -> J {
    let p =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/y12_g5_reset_ref.json");
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn layer() -> Option<RaidLayer> {
    let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../server/instances/moon_beacons.json");
    let text = std::fs::read_to_string(&d).ok()?;
    Some(RaidLayer {
        spec: Arc::new(
            RaidSpec::from_doc(&serde_json::from_str(&text).unwrap())
                .unwrap()
                .unwrap(),
        ),
        cfg: RaidCfg::default(),
        book: LaunchBook::default(),
    })
}

fn lv(v: &LogValue) -> J {
    match v {
        LogValue::I(i) => json!(i),
        LogValue::S(s) => json!(s),
        LogValue::B(b) => json!(b),
        LogValue::L(l) => json!(l),
        LogValue::J(t) => serde_json::from_str(t).unwrap_or(json!(t)),
    }
}

/// the fields the Python's line has, as the Rust line has them (numbers compared as f64)
fn line(n: &LogNote, keys: &[&str]) -> J {
    let mut o = serde_json::Map::new();
    for k in keys {
        let v = n.get(k).map(lv).unwrap_or(J::Null);
        o.insert((*k).into(), v.as_f64().map_or(v.clone(), |f| json!(f)));
    }
    J::Object(o)
}

fn pline(f: &J, keys: &[&str]) -> J {
    let mut o = serde_json::Map::new();
    for k in keys {
        let v = f.get(*k).cloned().unwrap_or(J::Null);
        o.insert((*k).into(), v.as_f64().map_or(v.clone(), |x| json!(x)));
    }
    J::Object(o)
}

const RESTART_KEYS: &[&str] = &[
    "what",
    "phase",
    "by",
    "n",
    "restart_in_s",
    "members",
    "first_by",
    "asks",
    "gate_forgotten",
];
const CLONES_KEYS: &[&str] = &["what", "phase", "row", "members", "chains", "by"];

fn chains_since(s: &Scene, from: usize) -> Vec<J> {
    s.out[from..]
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(WorldEvent::Content(ContentEvent::Chain {
                character_id,
                activity,
                seconds,
                beat,
                ..
            })) => Some(json!({"character": character_id, "row": activity, "chain_s": *seconds as f64, "serial": beat})),
            _ => None,
        })
        .collect()
}

fn logs_since(s: &Scene, from: usize, note: &str) -> Vec<LogNote> {
    s.out[from..]
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Log(n) if n.note == note => Some(n.clone()),
            _ => None,
        })
        .collect()
}

/// Half 2: the steps of raid_restart replayed through Command "raid_reset" in the social_facts form. Python times are seconds from
/// 1000.0; the scene starts at 1000 ms.
fn replay(compare_serial: bool) {
    let Some(l) = layer() else {
        eprintln!("skipped: no XeniaDestiny/server beside server-rs");
        return;
    };
    let d = doc();
    let mut s = Scene::bare(InstanceConfig::default())
        .with_feature(Box::new(l.feature("moon_portal_2", None)))
        .joined();
    // inputs move the scene's clock 1 ms each: the Python's 1000.0 is the time the first reset went in
    let mut t0 = None;
    let mut inputs = 0u64;
    let mut py_now = 1000.0f64;
    for (i, st) in d["raid_restart"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let m = s.out.len();
        match st["op"].as_str().unwrap() {
            "reset" => {
                // social_facts.rs reset_instance: Command::Feature "raid_reset" [{"by": by, "delay_s": raid_delay_s}]
                s.input(Input::Command(Command::Feature {
                    name: "raid_reset".into(),
                    args: vec![
                        json!({"by": st["args"]["by"], "delay_s": st["args"]["delay_s"]})
                            .to_string(),
                    ],
                }));
                t0.get_or_insert(s.now);
                inputs += 1;
            }
            "advance" => {
                let t0 = t0.unwrap();
                let to = st["args"]["to"].as_f64().unwrap();
                let target = t0 + ((to - 1000.0) * 1000.0) as u64 + (inputs - 1);
                s.advance(target - s.now);
                py_now = to;
            }
            op => panic!("{op}"),
        }
        let _ = py_now;
        let out = &st["out"];
        let want_restart: Vec<J> = out["logs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["note"] == "raid_restart")
            .map(|l| pline(&l["fields"], RESTART_KEYS))
            .collect();
        let got_restart: Vec<J> = logs_since(&s, m, "instance_beacon_raid_restart")
            .iter()
            .map(|n| line(n, RESTART_KEYS))
            .collect();
        assert_eq!(
            got_restart, want_restart,
            "step {i} {}: raid_restart lines",
            st["op"]
        );
        let want_clones: Vec<J> = out["logs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["note"] == "raid_clones")
            .map(|l| pline(&l["fields"], CLONES_KEYS))
            .collect();
        let got_clones: Vec<J> = logs_since(&s, m, "instance_beacon_raid_clones")
            .iter()
            .filter(|n| n.get("what") == Some(&LogValue::S("relaunch".into())))
            .map(|n| line(n, CLONES_KEYS))
            .collect();
        assert_eq!(
            got_clones, want_clones,
            "step {i} {}: raid_clones relaunch lines",
            st["op"]
        );
        let strip = |v: Vec<J>| -> Vec<J> {
            v.into_iter()
                .map(|mut c| {
                    if !compare_serial {
                        c.as_object_mut().unwrap().remove("serial");
                    }
                    c
                })
                .collect()
        };
        let want_chains = strip(out["chains"].as_array().unwrap().clone());
        let got_chains = strip(chains_since(&s, m));
        assert_eq!(got_chains, want_chains, "step {i} {}: chains", st["op"]);
    }
}

#[test]
fn raid_reset_command_equals_pythons_raid_restart() {
    replay(false);
}

/// The chain serial ("beacon:enter:raid:<row>:<seq>" in the Python) as the bus's `beat`.
#[test]
fn raid_reset_chain_serials_equal_the_pythons() {
    replay(true);
}

/// Half 1: fire_reset's hand-off. The values the Rust sends are fixed in chat_cmd.rs (by = format!("reset:{}", rec.by), delay =
/// cfg reset_raid_delay_s default 2.0) and social_facts.rs (the phase by row; ok = the command was delivered). This checks the recorded
/// Python hand-off has the same by / delay / phase, and records the origin rule.
#[test]
fn fire_reset_hands_raid_restart_the_same_by_and_delay() {
    let d = doc();
    let calls = d["fire_reset"]["calls"].as_array().unwrap();
    for c in calls {
        assert_eq!(
            c["by"], "reset:0009F10000000002",
            "by = reset:<requester> (chat_cmd.rs reset_tick)"
        );
        assert_eq!(
            c["delay_s"], 2.0,
            "reset_raid_delay_s default 2.0 (chat_cmd.rs DEFAULTS)"
        );
        assert_eq!(c["phase"], "phogoth");
    }
    // the Python's origin: the requester's link (F) while live, else the first live member (A). The Rust host: always the first member.
    let origins: Vec<&str> = calls
        .iter()
        .map(|c| c["origin"].as_str().unwrap())
        .collect();
    assert_eq!(origins, ["F", "A", "A"]);
    let lines: Vec<&str> = d["fire_reset"]["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert_eq!(
        lines,
        [
            "Resetting the instance now.",
            "Resetting the instance now.",
            "The reset did not start."
        ]
    );
    let results = d["fire_reset"]["results"].as_array().unwrap();
    assert_eq!(results[0]["res"]["how"], "raid_restart");
    assert_eq!(
        results[0]["cooldown"],
        json!(["0009F10000000021"]),
        "ok -> the leader's cooldown"
    );
    assert_eq!(results[2]["cooldown"], json!([]), "not ok -> no cooldown");
}
