//! Y12 (staging push, AUDIT_A1 G1 PORTED-UNTESTED rows): the Rust against the Python's OWN functions, recorded by tools/y12_g1_ref.py
//! into tests/data/y12_g1_ref.json (instance_beacon_x360.py over server/tests/test_moon_raid.py's fakes, the real moon_beacons.json,
//! areas.json and the staging instance settings):
//!
//! * A `raid_respawn` (RAID2-S): the raid layer's Command "raid_phase" per phase (frontier_host::raid::RaidFeature) equals the Python's
//!   parsed adds, and frontier-features' script, told that command, respawns exactly the squads the Python's policy gives a respawn
//!   (live / cleared / not placed / after the phase is done; outside a raid the bubble's own policy).
//! * B `end_clear` defaults and settings (OW): frontier_host::area's clear_bubble commands (bubbles, delay after the boss's end, once)
//!   equal `end_clear_due` / `end_clear_tick`.
//! * C NETOPS-2 `raid_netops`: Crota's shield and Phogoth's clones on the health trigger / kill_then_restart: per step the raid_netops /
//!   raid_clones / raid_restart log lines, the netops calls and the notices equal the Python's raid_shield_tick / raid_clones_tick over a
//!   fake netops module.
//!
//! Regenerate the data: server-rs/tools/capped.sh python3 server-rs/crates/frontier-host/tools/y12_g1_ref.py

#[path = "../../frontier-instance/tests/common/mod.rs"]
mod icommon;
#[path = "../../frontier-features/tests/common/mod.rs"]
mod fcommon;

use std::collections::BTreeMap;
use std::sync::Arc;

use frontier_features::bus::{Claimed, SenseChange, SquadKill, SENSE, SQUAD_KILL, SQUAD_WIPED};
use frontier_host::area::AreaLayer;
use frontier_host::raid::{
    loopback_command, Job, LaunchBook, RMember, Raid, RaidCfg, RaidEnv, RaidLayer, RaidSpec,
};
use frontier_instance::*;
use serde_json::{json, Value as J};

fn data() -> J {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/y12_g1_ref.json");
    serde_json::from_str(&std::fs::read_to_string(p).expect("y12_g1_ref.json")).unwrap()
}

fn world() -> Option<J> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../server/instances/moon_beacons.json");
    let text = std::fs::read_to_string(p).ok()?; // a checkout without XeniaDestiny/server beside it
    Some(serde_json::from_str(&text).unwrap())
}

fn spec() -> Option<Arc<RaidSpec>> {
    Some(Arc::new(RaidSpec::from_doc(&world()?).unwrap().unwrap()))
}

fn slot_key(t: &str) -> SlotKey {
    let p: Vec<&str> = t.split('/').collect();
    SlotKey {
        bundle: u32::from_str_radix(p[0], 16).unwrap(),
        kind: p[1].parse().unwrap(),
        index: p[2].parse().unwrap(),
    }
}

fn icommands(s: &icommon::Scene, from: usize) -> Vec<(Millis, String, Vec<String>)> {
    s.out[from..]
        .iter()
        .filter_map(|(t, o)| match o {
            Output::Event(e) => loopback_command(e).and_then(|c| match c {
                Command::Feature { name, args } => Some((*t, name, args)),
                _ => None,
            }),
            _ => None,
        })
        .collect()
}

// ---- A. raid_respawn --------------------------------------------------------------------------------------------------------------------

/// The raid layer's Command "raid_phase" [respawn_s, adds...] at the first member of a phase's instance.
fn raid_phase_args(spec: &Arc<RaidSpec>, scenario: &str) -> Option<Vec<String>> {
    let l = RaidLayer {
        spec: spec.clone(),
        cfg: RaidCfg::default(),
        book: LaunchBook::default(),
    };
    let s = icommon::Scene::bare(InstanceConfig::default())
        .with_feature(Box::new(l.feature(scenario, None)))
        .joined();
    icommands(&s, 0)
        .into_iter()
        .find(|(_, n, _)| n == "raid_phase")
        .map(|(_, _, a)| a)
}

#[test]
fn a_raid_phase_command_carries_the_pythons_adds() {
    let Some(sp) = spec() else { return };
    let d = data();
    for ph in d["respawn"]["phases"].as_array().unwrap() {
        let args = raid_phase_args(&sp, ph["scenario"].as_str().unwrap())
            .unwrap_or_else(|| panic!("no raid_phase for {}", ph["id"]));
        let secs: f64 = args[0].parse().unwrap();
        assert_eq!(Some(secs), ph["respawn_s"].as_f64(), "{}: respawn_s", ph["id"]);
        let mut adds: Vec<String> = args[1..].to_vec();
        adds.sort();
        let want: Vec<String> = ph["adds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(adds, want, "{}: the adds", ph["id"]);
    }
    for scen in ["moon_patrols_1", "cosmo_patrols_1"] {
        assert_eq!(raid_phase_args(&sp, scen), None, "{scen}: no raid phase");
    }
}

/// frontier-features' script for one phase scenario: every key a placed squad at bubble 7 (`placed` false: in the slot list only), the
/// bubble's own policy a wipe respawn 60 s (the Python fake host's), `raid_phase` from the raid layer, then `before` commands, then every
/// key wiped. -> slot -> respawn seconds
fn script_respawns(
    scenario: &str,
    keys: &[String],
    raid_phase: Option<&[String]>,
    placed: bool,
    before: &[(&str, Vec<String>)],
) -> BTreeMap<String, f64> {
    let slots: Vec<J> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| {
            let p: Vec<&str> = k.split('/').collect();
            json!({"slot": i + 1, "bundle": p[0], "type": 1, "index": p[2].parse::<i64>().unwrap(), "bubble": 7,
                   "auth": "8080071E", "sense": "80800357"})
        })
        .collect();
    let squads: Vec<J> = if placed {
        keys.iter()
            .map(|k| json!({"select": k, "units": [1]}))
            .collect()
    } else {
        Vec::new()
    };
    let doc = json!({"scenarios": {scenario: {"bubbles": {"7": {"squads": squads, "respawn": {"after": "wipe", "seconds": 60}}}}}});
    let mut setup = fcommon::Setup::new(
        scenario,
        json!({"ah_sandbox_file": "sb.json", "ah_player_sensor": false}),
        fcommon::dump(J::Array(slots)),
    )
    .solo();
    let mut st = frontier_features::ContentStore::new();
    st.add_sandbox("sb.json", doc.to_string().as_bytes(), None)
        .unwrap();
    setup.store = st;
    let mut s = setup.build();
    s.join(1);
    if let Some(a) = raid_phase {
        let a: Vec<&str> = a.iter().map(String::as_str).collect();
        s.command("raid_phase", &a);
    }
    s.enter(1, 7);
    s.advance(3000);
    let row = |g: i64, alive: i64| Record::st([(0, Record::int(g)), (0xC, Record::int(alive))]);
    let ks: Vec<SlotKey> = keys.iter().map(|k| fcommon::key(k)).collect();
    s.sense(1, ks.iter().map(|k| (*k, row(1, 1))).collect());
    s.advance(100);
    for (name, args) in before {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        s.command(name, &a);
    }
    s.advance(100);
    s.sense(1, ks.iter().map(|k| (*k, row(1, 0))).collect());
    s.advance(1000);
    s.logs("sandbox_respawn")
        .iter()
        .filter_map(|n| {
            let slot = match n.get("slot") {
                Some(LogValue::S(x)) => x.clone(),
                _ => return None,
            };
            let ms = match n.get("seconds_ms") {
                Some(LogValue::I(ms)) => *ms,
                _ => return None,
            };
            Some((slot, ms as f64 / 1000.0))
        })
        .collect()
}

/// The Python's answers for one (phase, state): slot -> respawn seconds (the slots with a policy)
fn python_respawns(d: &J, phase: Option<&str>, scenario: &str, state: &str) -> (Vec<String>, BTreeMap<String, f64>) {
    let mut keys = Vec::new();
    let mut out = BTreeMap::new();
    for c in d["respawn"]["cases"].as_array().unwrap() {
        if c["phase"].as_str() != phase || c["scenario"] != scenario || c["state"] != state {
            continue;
        }
        let k = c["slot"].as_str().unwrap().to_string();
        if let Some(p) = c["policy"].as_object() {
            assert_eq!(p["after"], "wipe");
            out.insert(k.clone(), p["seconds"].as_f64().unwrap());
        }
        keys.push(k);
    }
    (keys, out)
}

#[test]
fn a_script_respawns_what_the_pythons_raid_respawn_gives() {
    let Some(sp) = spec() else { return };
    let d = data();
    for ph in d["respawn"]["phases"].as_array().unwrap() {
        let (id, scen) = (ph["id"].as_str().unwrap(), ph["scenario"].as_str().unwrap());
        let args = raid_phase_args(&sp, scen).unwrap();
        let clear = vec![("clear_bubble", vec!["7".to_string(), "y12 cleared".to_string()])];
        let done = vec![("darkness_raid_done", Vec::new())];
        for (state, placed, before) in [
            ("live", true, &Vec::new()),
            ("cleared", true, &clear),
            ("none", false, &Vec::new()),
            ("done", true, &done),
        ] {
            let (keys, want) = python_respawns(&d, Some(id), scen, state);
            assert!(!keys.is_empty(), "{id} {state}: python cases");
            let got = script_respawns(scen, &keys, Some(&args), placed, before);
            assert_eq!(got, want, "{id} {state}: respawned squads and seconds (Rust vs the Python's raid_respawn)");
        }
    }
    // outside a raid scenario: no raid_phase, the bubble's own policy (the Python keeps the host's)
    for scen in ["moon_patrols_1@moon", "cosmo_patrols_1"] {
        let (keys, want) = python_respawns(&d, None, scen, "live");
        let got = script_respawns(scen.split('@').next().unwrap(), &keys, None, true, &[]);
        assert_eq!(got, want, "{scen}");
    }
}

// ---- B. end_clear ---------------------------------------------------------------------------------------------------------------------------

struct Driver;

impl Feature for Driver {
    fn name(&self) -> &'static str {
        "y12_driver"
    }
    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        let InstanceEvent::Command { name, args } = ev else {
            return;
        };
        match name.as_str() {
            "kill" => {
                let k = SquadKill {
                    link: LinkId(1),
                    slot: slot_key(&args[0]),
                    count: 1,
                    wiped: true,
                    bubble: Some(10),
                    death: Some(Claimed {
                        character: Some(22),
                        nonce: None,
                    }),
                };
                api.raise_any(SQUAD_KILL, Arc::new(k.clone()));
                api.raise_any(SQUAD_WIPED, Arc::new(k));
            }
            "actor_dead" => {
                let s = SenseChange {
                    link: LinkId(1),
                    key: slot_key(&args[0]),
                    bubble: Some(10),
                    before: [(0x30u32, 0.0)].into_iter().collect(),
                    after: [(0x30u32, 1.0)].into_iter().collect(),
                    raw: Record::default(),
                    monitor: false,
                };
                api.raise_any(SENSE, Arc::new(s));
            }
            _ => {}
        }
    }
}

fn area_layer(instance: &J, end_clear: &J) -> AreaLayer {
    let mut beacon = json!({"raid": false});
    if !end_clear.is_null() {
        beacon["end_clear"] = end_clear.clone();
    }
    let s = json!({"xdr_handlers_early": ["instance_x360.py"], "xdr_handlers": ["instance_beacon_x360.py"],
                   "xdr_instance_beacon": beacon, "xdr_instance": instance});
    AreaLayer::from_settings(
        s.as_object().unwrap(),
        std::path::Path::new("/nonexistent/destiny_re"),
    )
    .expect("area layer")
}

#[test]
fn b_end_clear_equals_the_pythons_end_clear_due() {
    let d = data();
    let ec = &d["end_clear"];
    let areas = ec["instance"]["areas_file"].as_str().unwrap();
    if !std::path::Path::new(areas).exists() {
        return;
    }
    for c in ec["cases"].as_array().unwrap() {
        let variant = c["variant"].as_str().unwrap();
        let l = area_layer(&ec["instance"], &ec["variants"][variant]);
        let scen = c["scenario"].as_str().unwrap();
        let mut s = icommon::Scene::bare(InstanceConfig::default())
            .with_feature(Box::new(Driver))
            .with_feature(Box::new(l.feature(scen).expect("area feature")))
            .joined();
        let ends: Vec<String> = c["ends"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        let boss = c["boss"].as_str().unwrap();
        for e in &ends {
            let name = if e == boss { "kill" } else { "actor_dead" };
            s.input(Input::Command(Command::Feature {
                name: name.into(),
                args: vec![e.clone()],
            }));
        }
        let t_end = s.now;
        let m = s.mark();
        s.advance(25_000);
        let clears: Vec<(Millis, String, Vec<String>)> = icommands(&s, m)
            .into_iter()
            .filter(|(_, n, _)| n == "clear_bubble")
            .collect();
        let bubbles: Vec<i64> = clears.iter().map(|(_, _, a)| a[0].parse().unwrap()).collect();
        let want: Vec<i64> = c["cleared"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b[0].as_i64().unwrap())
            .collect();
        let tag = format!("{variant} {}", c["area"]);
        assert_eq!(bubbles, want, "{tag}: bubbles cleared (once)");
        if let Some(due) = c["due_ms"].as_u64() {
            let at = clears[0].0 - t_end;
            assert!(at.abs_diff(due) <= 5, "{tag}: cleared {at} ms after the end, the Python {due} ms");
            assert!(clears.iter().all(|x| x.0 == clears[0].0), "{tag}: one moment");
            // the Python's due result names the same bubbles
            let due_b: Vec<i64> = c["due"][1].as_array().unwrap().iter().map(|b| b.as_i64().unwrap()).collect();
            assert_eq!(bubbles, due_b, "{tag}");
        } else {
            assert!(clears.is_empty(), "{tag}: the Python never clears");
        }
    }
}

// ---- C. NETOPS-2 ---------------------------------------------------------------------------------------------------------------------------

#[derive(Default)]
struct Env {
    now: f64,
    netops: Vec<(String, J)>,
    notices: Vec<J>,
    logs: Vec<(String, J)>,
    jobs: Vec<Job>,
}

fn m(link: u64) -> RMember {
    RMember {
        link,
        account: 10 + link as i64,
        character: 110 + link as i64,
        transferring: false,
    }
}

impl RaidEnv for Env {
    fn now(&self) -> f64 {
        self.now
    }
    fn wall(&self) -> f64 {
        self.now
    }
    fn members(&self) -> Vec<RMember> {
        vec![m(1), m(2)]
    }
    fn holder(&self, _b: u8) -> Option<RMember> {
        Some(m(1))
    }
    fn later(&mut self, _d: f64, job: Job) {
        self.jobs.push(job);
    }
    fn notice(
        &mut self,
        _m: &RMember,
        nid: &str,
        _title: &str,
        _sub: &str,
        countdown: Option<f64>,
        _ttl: f64,
        _cls: Option<&str>,
    ) {
        self.notices.push(json!([nid, countdown, false]));
    }
    fn cancel(&mut self, _m: &RMember, nid: &str) {
        self.notices.push(json!([nid, null, true]));
    }
    fn chain(&mut self, _c: i64, _r: i64, _s: f64, _serial: &str) {}
    fn host_cmd(&mut self, _r: i64, _c: &str, _a: &[String], _s: &str) {}
    fn event(&mut self, _t: &str, _f: J) {}
    fn player(&self, _m: &RMember) -> Option<String> {
        None
    }
    fn darkness_done(&mut self) {}
    fn clear_bubble(&mut self, _b: u8, _w: &str) {}
    fn host_id(&self) -> u64 {
        7
    }
    fn netops(&mut self, topic: &str, fields: J) {
        self.netops.push((topic.to_string(), fields));
    }
    fn log(&mut self, note: &'static str, fields: J) {
        self.logs.push((note.to_string(), fields));
    }
}

/// The Rust's netops world events as the Python's netops calls (tests/data: FakeN's ops), sorted.
fn ops(e: &Env) -> Vec<J> {
    let mut out = Vec::new();
    let mut kills = 0;
    for (t, f) in &e.netops {
        match t.as_str() {
            "netops_watch" => out.push(json!(["watch", f["squad"],
                f["thresholds"].as_array().unwrap().iter().map(|x| (x.as_f64().unwrap() * 1e4).round() / 1e4).collect::<Vec<_>>(),
                f.get("hits").and_then(J::as_bool).unwrap_or(false), f.get("hits_from").cloned().unwrap_or(J::Null)])),
            "netops_unwatch" => out.push(json!(["unwatch",
                if f["tag"].as_str().unwrap_or("").starts_with("raid:health") { "health" } else { "shield" }])),
            "netops_hold" if f.get("squad").is_some() => {
                out.push(json!(["hold", f["squad"], f["immune"], f["targets"], f["except"]]))
            }
            "netops_hold" => out.push(json!(["hold_update", f["immune"]])),
            "netops_release" => out.push(json!(["release"])),
            "netops_set" if f.get("stagger").is_some() => out.push(json!(["stagger", f["squad"]])),
            "netops_kill" => kills += 1,
            other => out.push(json!(["?", other, f])),
        }
    }
    if kills > 0 {
        out.push(json!(["wipe", kills]));
    }
    out.sort_by_key(|v| v.to_string());
    out
}

fn logs(e: &Env) -> Vec<J> {
    e.logs
        .iter()
        .filter_map(|(n, f)| match n.as_str() {
            "raid_netops" | "raid_clones" => Some(json!([n, f["what"]])),
            "raid_restart" if f["what"] == "restart" => Some(json!([n, "restart", f["by"]])),
            _ => None,
        })
        .collect()
}

fn sorted(v: &J) -> Vec<J> {
    let mut v = v.as_array().unwrap().clone();
    v.sort_by_key(|x| x.to_string());
    v
}

fn run_netops(seq: &J, sp: &Arc<RaidSpec>) -> Vec<String> {
    let name = seq["name"].as_str().unwrap();
    let cfg = RaidCfg {
        raid_netops: true,
        netops: seq["netops"].as_bool().unwrap(),
        ..RaidCfg::default()
    };
    let scen = seq["scenario"].as_str().unwrap();
    let mut r = Raid::new(sp.clone(), cfg, LaunchBook::default(), scen);
    let boss = sp.phase_of(scen).unwrap().boss.clone();
    let mut e = Env {
        now: 100.0,
        ..Env::default()
    };
    let mut watch_tag = String::new();
    let mut diffs = Vec::new();
    for (i, st) in seq["steps"].as_array().unwrap().iter().enumerate() {
        let step = &st["step"];
        if let Some(t) = step["t"].as_f64() {
            e.now = t;
        }
        e.netops.clear();
        e.notices.clear();
        e.logs.clear();
        match step["op"].as_str().unwrap() {
            "place" => r.boss_rows(&e, step["gen"].as_i64()),
            "tick" => r.tick(&mut e, &m(1)),
            "event" => {
                let mut ev = step["ev"].clone();
                ev["tag"] = J::from(watch_tag.clone());
                r.netops_event(&mut e, &ev);
            }
            "status" => {
                r.netops_event(&mut e, &json!({"tag": watch_tag, "status": step["status"]}))
            }
            "done" => {
                r.claim(&e, &boss);
                r.wiped(&mut e, &m(1), &boss);
            }
            other => panic!("{other}"),
        }
        for (t, f) in &e.netops {
            if t == "netops_watch" {
                watch_tag = f["tag"].as_str().unwrap().to_string();
            }
        }
        let (gl, go, gn) = (json!(logs(&e)), ops(&e), {
            let mut n = e.notices.clone();
            n.sort_by_key(|x| x.to_string());
            n
        });
        let (wl, wo, wn) = (&st["logs"], sorted(&st["ops"]), sorted(&st["notices"]));
        if &gl != wl || go != wo || gn != wn {
            diffs.push(format!(
                "{name} step {i} {step}:\n  logs rust {gl}\n       py   {wl}\n  ops  rust {}\n       py   {}\n  notices rust {}\n          py   {}",
                J::from(go), J::from(wo), J::from(gn), J::from(wn)
            ));
        }
    }
    diffs
}

#[test]
fn c_netops_forms_equal_the_pythons_shield_and_clones() {
    let Some(sp) = spec() else { return };
    let d = data();
    let mut diffs = Vec::new();
    for seq in d["netops"].as_array().unwrap() {
        diffs.extend(run_netops(seq, &sp));
    }
    assert!(diffs.is_empty(), "{}", diffs.join("\n"));
}

// ---- D. raid_respawn on phase forms the staging world file does not have (latent) ---------------------------------------------------------

/// Y12 DIFFERS (latent: every phase of moon_beacons.json has adds with respawn_s 15, so staging never takes these paths): (1) a raid phase
/// WITHOUT "adds": the Python's raid_respawn gives NO squad of the phase's scenario a respawn; the Rust raid layer sends no "raid_phase",
/// so the script keeps the bubble's own policy (the boss and every squad respawn). (2) adds without respawn_s: the Python's _raid_adds
/// defaults to 15 s; the Rust raid layer sends "0" (raid.rs RaidFeature MemberJoined `map_or_else(|| "0".into(), ...)`).
#[test]
#[ignore = "Y12: differs, see NOTES_Y12"]
fn d_phase_without_adds_or_respawn_s() {
    let d = data();
    let lt = &d["latent"];
    let sp = Arc::new(RaidSpec::from_doc(&lt["world"]).unwrap().unwrap());
    let mut diffs = Vec::new();
    for (id, scen) in [("noadds", "act_moon_m6_reactor"), ("nosecs", "moon_portal_2")] {
        let args = raid_phase_args(&sp, scen);
        let want = &lt["adds"][id];
        let got = args.as_ref().map(|a| json!({"respawn_s": a[0].parse::<f64>().unwrap(), "slots": a[1..].to_vec()}));
        if got.as_ref() != Some(want) && !(want.is_null() && got.is_none()) {
            diffs.push(format!("{id}: raid_phase {got:?}, the Python's _raid_adds {want}"));
        }
        let keys: Vec<String> = lt["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["scenario"] == scen)
            .map(|c| c["slot"].as_str().unwrap().to_string())
            .collect();
        let want: BTreeMap<String, f64> = lt["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["scenario"] == scen && c["policy"].is_object())
            .map(|c| (c["slot"].as_str().unwrap().to_string(), c["policy"]["seconds"].as_f64().unwrap()))
            .collect();
        let got = script_respawns(scen, &keys, args.as_deref(), true, &[]);
        if got != want {
            diffs.push(format!("{id}: respawns Rust {got:?}, Python {want:?}"));
        }
    }
    assert!(diffs.is_empty(), "{}", diffs.join("\n"));
}
