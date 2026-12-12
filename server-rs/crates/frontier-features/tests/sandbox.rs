//! The sandbox placements on a real Instance: a bubble's placement beat, the respawn after a wipe (`_sandbox_loss`), R133's
//! take-back on leaving and re-placement on re-entry (with BT2-R2's generation past the clear), a shared instance where another
//! member stays, DC2-7's take-back of a gone member's bubble, the in-snapshot form, and the real content files compiling.

mod common;
use common::*;
use frontier_features::{ContentStore, SlotList};
use frontier_instance::*;
use serde_json::{json, Value};

const SQUAD: &str = "D7F68DA0/1/35";

fn slots() -> SlotList {
    dump(json!([
        {"slot": 35, "bundle": "D7F68DA0", "type": 1, "index": 35, "bubble": 7, "auth": "8080071E", "sense": "80800357"},
        {"slot": 20, "bundle": "D7F68DA0", "type": 3, "index": 20, "bubble": 7, "auth": "808004FA", "sense": null},
        {"slot": 40, "bundle": "D7F68DA0", "type": 4, "index": 40, "bubble": 8, "auth": "808007D9", "sense": "80800387"},
        {"slot": 50, "bundle": "D7F68DA0", "type": 1, "index": 50, "bubble": 9, "auth": "8080071E", "sense": "80800357"}
    ]))
}

fn doc() -> Value {
    json!({"scenarios": {"cosmo_x": {"on_leave": "clear", "bubbles": {
        "7": {"squads": [{"select": SQUAD, "units": [2, 1], "objective": "D7F68DA0/3/20", "task": 1, "i54": 1}],
              "respawn": {"after": "wipe", "seconds": 30}},
        "8": {"devices": ["D7F68DA0/4/40"], "delay": 0.5},
        "9": {"in_snapshot": true, "squads": [{"select": "D7F68DA0/1/50", "units": 2}]}}}}})
}

fn scene(extra: Value, solo: bool, cfg: Option<InstanceConfig>) -> Scene {
    let mut settings = json!({"ah_sandbox_file": "sb.json", "ah_player_sensor": false,
                              "ws_loot_tables": {"x": {}}});
    for (k, v) in extra.as_object().unwrap() {
        settings[k] = v.clone();
    }
    let mut setup = Setup::new("cosmo_x", settings, slots());
    if let Some(c) = cfg {
        setup.cfg = c;
    }
    let mut st = ContentStore::new();
    st.add_sandbox("sb.json", doc().to_string().as_bytes(), None)
        .unwrap();
    setup.store = st;
    if solo {
        setup = setup.solo();
    }
    setup.build()
}

fn squad_rows(s: &Scene, n: u64, mark: usize) -> Vec<(i64, Option<i64>)> {
    s.feature_rows(n, mark)
        .iter()
        .flat_map(|(_, rows)| rows.iter())
        .filter(|r| r.slot == key(SQUAD))
        .map(|r| (val(r).int_at(&[0x44]).unwrap(), val(r).int_at(&[0x2C, 0])))
        .collect()
}

#[test]
fn placement_respawn_takeback_replace() {
    let mut s = scene(json!({}), true, None);
    s.join(1);
    let m = s.mark();
    s.enter(1, 7);
    s.advance(1000);
    assert_eq!(s.fired(), vec!["sandbox:cosmo_x:7"]);
    let rows = s.feature_rows(1, m);
    let r = &rows[0].1[0];
    assert_eq!(r.auth, 0x8080_071E);
    let v = val(r);
    assert_eq!(v.int_at(&[0x44]), Some(1));
    assert_eq!(v.int_at(&[0x2C, 0]), Some(2));
    assert_eq!(
        v.int_at(&[0, 0]),
        Some(0xD7F6_8DA0),
        "the AI objective's reference"
    );
    assert_eq!(v.int_at(&[0x58]), Some(1), "task");
    let t = s.inst.view().activity_time() as i64;
    assert_eq!(
        v.int_at(&[0x48]),
        Some(t + 35 * 65213),
        "seed = index x 65213 + time"
    );
    // the client counts 3, a kill takes the last: wiped -> the respawn 30 s later, generation 2
    let sq = key(SQUAD);
    s.sense(1, vec![(sq, squad_sense(1, 3))]);
    s.incident(1, kill(Some(101)));
    s.sense(1, vec![(sq, squad_sense(1, 0))]);
    assert_eq!(s.logs("sandbox_respawn").len(), 1);
    s.advance(29_000);
    assert_eq!(squad_rows(&s, 1, m), vec![(1, Some(2))]);
    s.advance(1_000);
    assert_eq!(squad_rows(&s, 1, m), vec![(1, Some(2)), (2, Some(2))]);
    // R133: leaving 7 for 8 takes the placements back (generation 3, counts 0)
    s.enter(1, 8);
    assert_eq!(s.logs("ah_on_leave").len(), 1);
    s.advance(10);
    assert_eq!(squad_rows(&s, 1, m).last(), Some(&(3, Some(2))));
    let cleared = s.feature_rows(1, m).last().unwrap().1[0].clone();
    assert_eq!(val(&cleared).int_at(&[0x2C, 4]), None);
    assert_eq!(
        val(&cleared).get(0x2C).and_then(|c| c.get(4)),
        Some(&Record::List(vec![
            Some(Record::int(0)),
            Some(Record::int(0))
        ]))
    );
    // a snapshot of bubble 8 leaves bubble 7's rows out
    let m8 = s.mark();
    s.enter(1, 8);
    assert!(s.snapshots(1, m8)[0].rows.iter().all(|r| r.slot != sq));
    // back into 7: placed afresh (the compiled generation 1: no BT2-R2 here)
    let m2 = s.mark();
    s.enter(1, 7);
    s.advance(1000);
    assert_eq!(squad_rows(&s, 1, m2), vec![(1, Some(2))]);
}

#[test]
fn replace_new_generation_goes_past_the_clear() {
    let mut s = scene(json!({"ah_replace_new_generation": true}), true, None);
    s.join(1);
    s.enter(1, 7);
    s.advance(1000);
    s.enter(1, 8);
    s.advance(10);
    let m = s.mark();
    s.enter(1, 7);
    s.advance(1000);
    // BT2-R2: one past the clear's generation 2
    assert_eq!(squad_rows(&s, 1, m), vec![(3, Some(2))]);
}

#[test]
fn shared_takeback_waits_for_the_last_member() {
    let mut s = scene(json!({}), false, None);
    s.join(1);
    s.join(2);
    s.enter(1, 7);
    s.enter(2, 7);
    s.advance(1000);
    s.enter(1, 8);
    let skip = s.logs("ah_on_leave");
    assert!(
        !skip.is_empty()
            && skip
                .iter()
                .all(|n| n.get("skipped") == Some(&LogValue::B(true)))
    );
    let m = s.mark();
    s.enter(2, 8);
    s.advance(10);
    assert_eq!(
        squad_rows(&s, 1, m),
        vec![(2, Some(2))],
        "the last one out takes them back, for everyone"
    );
    assert_eq!(squad_rows(&s, 2, m), vec![(2, Some(2))]);
}

#[test]
fn gone_member_takeback_dc2_7() {
    let cfg = InstanceConfig {
        gone_owner: true,
        idle_interval_ms: 0,
        snapshot_wait_ms: 0,
        ..InstanceConfig::bt2()
    };
    let mut s = scene(json!({"ah_bubble_protocol": "bt2"}), false, Some(cfg));
    s.join(1);
    s.join(2);
    s.enter(1, 7);
    s.advance(1000);
    s.enter(2, 8);
    let m = s.mark();
    s.close(1);
    s.advance(10);
    assert_eq!(s.logs("ah_gone_take_back").len(), 1);
    assert_eq!(squad_rows(&s, 2, m), vec![(2, Some(2))]);
    // member 2 walks into 7: placed afresh one past the clear (BT2-R1 instance mark + BT2-R2)
    let m2 = s.mark();
    s.enter(2, 7);
    s.advance(1000);
    assert_eq!(squad_rows(&s, 2, m2), vec![(3, Some(2))]);
}

#[test]
fn in_snapshot_section_and_devices() {
    let mut s = scene(json!({}), true, None);
    s.join(1);
    let m = s.mark();
    s.enter(1, 9);
    let snap = &s.snapshots(1, m)[0];
    let row = snap
        .rows
        .iter()
        .find(|r| r.slot == key("D7F68DA0/1/50"))
        .expect("in-snapshot squad");
    assert_eq!(val(row).int_at(&[0x2C, 0]), Some(1));
    // devices: an object row with a device record (polymorphic 0x8080279A) switched to 1.0
    let m8 = s.mark();
    s.enter(1, 8);
    s.advance(600);
    let rows = s.feature_rows(1, m8);
    let dev = rows
        .iter()
        .flat_map(|(_, r)| r.iter())
        .find(|r| r.slot == key("D7F68DA0/4/40"))
        .expect("device row");
    assert_eq!(dev.auth, 0x8080_07D9);
    let rec = val(dev)
        .get(0x10)
        .and_then(|p| p.get(0x10))
        .expect("records");
    let Record::List(l) = rec else { panic!() };
    let poly = l[0].as_ref().unwrap().as_poly().expect("device record");
    assert_eq!(poly.definition, 0x8080_279A);
    assert_eq!(poly.body.get(0x20), Some(&Record::Real(1.0)));
}

/// The shipped content compiles: every row of the roam chains and the patrol / raid / strike sandbox documents resolves
/// (facts of a fired run; synthetic empty dump, so only explicit slots), and every beat parses. Skipped when the files are
/// not in this checkout.
#[test]
fn shipped_content_resolves() {
    use frontier_features::rows::{resolve_row, Facts, RowCtx};
    use frontier_features::script::Beat;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut facts = Facts::default();
    facts.set("time", 1000);
    for n in ["pe_start", "pw_start"] {
        facts.set(format!("beat_time:{n}"), 900);
    }
    let empty = SlotList::default();
    let ctx = RowCtx {
        slots: &empty,
        facts: &facts,
        lifetime_flag: 0,
        marker_sub: 0,
        images: None,
        marker_kind: None,
    };
    let (mut beats, mut rows, mut errors) = (0, 0, Vec::new());
    let chains = root.join("server/scenarios_roam/chains");
    let Ok(dir) = std::fs::read_dir(&chains) else {
        eprintln!("skipped: {} not here", chains.display());
        return;
    };
    for f in dir.flatten() {
        let doc: Value = serde_json::from_slice(&std::fs::read(f.path()).unwrap()).unwrap();
        for b in doc["beats"].as_array().unwrap() {
            let beat = Beat::from_json(b);
            beats += 1;
            for e in &beat.rows {
                rows += 1;
                if let Err(err) = resolve_row(e, &ctx) {
                    errors.push(format!("{}: {}: {err}", f.path().display(), beat.name));
                }
            }
        }
    }
    assert!(beats > 100, "{beats} beats");
    assert!(
        errors.is_empty(),
        "{} of {rows} rows: {:?}",
        errors.len(),
        &errors[..errors.len().min(5)]
    );
    // the sandbox documents: every scenario's bubbles placed (no dump: explicit slots only) and resolved
    let mut placed = 0;
    let mut needs_dump = 0;
    for name in [
        "destiny_re/play/sandbox_patrol.json",
        "destiny_re/play/sandbox_strike.json",
        "destiny_re/play/sandbox_raid.json",
    ] {
        let p = root.join("..").join(name);
        let Ok(bytes) = std::fs::read(&p) else {
            continue;
        };
        let mut st = ContentStore::new();
        st.add_sandbox(name, &bytes, None).unwrap();
        let sd = st.sandbox(name).unwrap();
        let scen: Vec<String> = sd.doc["scenarios"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        for sc in scen {
            for b in frontier_features::sandbox::bubbles_named(&sd.doc, &sc) {
                let mut rng = frontier_features::rng::Rng::new(1);
                let p = frontier_features::sandbox::placement_rows(
                    &sd,
                    0,
                    &sc,
                    b,
                    &[],
                    &Default::default(),
                    frontier_features::sandbox::SectionSource::Bubble,
                    &mut rng,
                );
                placed += p.placed.len();
                for e in &p.rows {
                    rows += 1;
                    match resolve_row(e, &ctx) {
                        // a value row that takes its Auth from the dump (none here): the Python refuses it the same way
                        Err(err) if err.starts_with("a body needs the Auth definition") => {
                            needs_dump += 1
                        }
                        Err(err) => errors.push(format!("{name} {sc} {b}: {err}")),
                        Ok(_) => {}
                    }
                }
            }
        }
    }
    assert!(
        errors.is_empty(),
        "{} errors: {:?}",
        errors.len(),
        &errors[..errors.len().min(5)]
    );
    assert!(needs_dump <= 10, "{needs_dump}");
    eprintln!("shipped content: {beats} chain beats, {rows} rows, {placed} squads placed, {needs_dump} rows need the dump's Auth, 0 errors");
}

/// X9 (G1 08:55Z, replay_runs/g1b_k8, host s006 t00114 leaving by kind 14 at 219 s): activityhost._leave runs DC2-7's
/// `_gone_take_back` for EVERY leave (ah_gone_owner), not only a gone link: the host was the last member in bubble 2, so the members
/// left got the clear form of its 8 squads (51F665BA/1/16, 18, 13, 15, 5, 9, 7, 11: one beat each, in the order they were placed =
/// the Python's `self.placed` dict order). Rust had sent none (the take-back was gated on a gone link) and in slot order.
#[test]
fn leave_request_takes_back_in_placement_order() {
    let slots = dump(json!([
        {"slot": 16, "bundle": "51F665BA", "type": 1, "index": 16, "bubble": 2, "auth": "8080071E", "sense": "80800357"},
        {"slot": 13, "bundle": "51F665BA", "type": 1, "index": 13, "bubble": 2, "auth": "8080071E", "sense": "80800357"},
        {"slot": 5, "bundle": "51F665BA", "type": 1, "index": 5, "bubble": 2, "auth": "8080071E", "sense": "80800357"}
    ]));
    let doc = json!({"scenarios": {"cosmo_x": {"on_leave": "clear", "bubbles": {
        "2": {"squads": [{"select": "51F665BA/1/16", "units": 2}, {"select": "51F665BA/1/13", "units": 1},
                         {"select": "51F665BA/1/5", "units": 3}]}}}}});
    let settings = json!({"ah_sandbox_file": "sb.json", "ah_player_sensor": false, "ah_bubble_protocol": "bt2",
                          "ws_loot_tables": {"x": {}}});
    let mut setup = Setup::new("cosmo_x", settings, slots);
    setup.cfg = InstanceConfig {
        gone_owner: true,
        idle_interval_ms: 0,
        snapshot_wait_ms: 0,
        ..InstanceConfig::bt2()
    };
    let mut st = ContentStore::new();
    st.add_sandbox("sb.json", doc.to_string().as_bytes(), None)
        .unwrap();
    setup.store = st;
    let mut s = setup.build();
    s.join(1);
    s.join(2);
    s.enter(1, 2);
    s.advance(1500);
    s.enter(2, 3);
    s.advance(100);
    let m = s.mark();
    s.send(1, ClientMsg::Leave);
    s.advance(100);
    assert_eq!(
        s.logs("ah_gone_take_back").len(),
        1,
        "{:?}",
        s.logs("ah_gone_take_back")
    );
    let cleared: Vec<(String, Option<i64>)> = s
        .feature_rows(2, m)
        .iter()
        .flat_map(|(_, rows)| rows.iter())
        .filter(|r| r.slot.bundle == 0x51F6_65BA)
        .map(|r| (format!("{}", r.slot.index), val(r).int_at(&[0x44])))
        .collect();
    assert_eq!(
        cleared,
        vec![
            ("16".to_string(), Some(2)),
            ("13".to_string(), Some(2)),
            ("5".to_string(), Some(2))
        ],
        "one clear per squad, placement order, one generation past the placement"
    );
}
