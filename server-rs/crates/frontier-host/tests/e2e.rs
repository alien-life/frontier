//! A kill and a scripted beat through the whole path: wire (0x08 bodies the client's way) -> adapter -> instance + V5's
//! features -> wire (0x09) / the event bus. Two consoles in the fixture's patrol scenario, bubble 7:
//! - beat: an inline `ah_script` beat on the bubble entry sends a player-objective row (slot 22220007/32/7, Auth 0x80802A1B);
//!   it arrives on 0x09 as a kind-5 row that decodes with the slot's Auth definition and carries the objective's state.
//! - kill: A holds bubble 7 and reports its squad's Sense rows (kind 6: alive 3), B's kill incident (kind 18 with a real kill
//!   payload layout: B's character as the attacker, an AI victim) on A's link, then alive 2 -> the combat feature credits the
//!   kill to B's character: a Content(Loot) event on the bus with B's character id.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use frontier_actor::{EventBus, Recipient};
use frontier_ah::client::encode_client_value;
use frontier_ah::sense::{encode_sense_update, SenseRow, SenseUpdate};
use frontier_ah::sensor::{decode_row_payload, parse_sensor_auth_update};
use frontier_codec::{BitWriter, FieldKind, Handle, IntType, Schema, Value};
use frontier_host::{Collect, HostDeps, HostService};
use frontier_instance::{ContentEvent, WorldEvent};
use serde_json::json;

const SQUAD: (u32, i8, i16) = (0x2222_0007, 1, 4);

/// The inverse of frontier_host::incident's walk: a kind-18 payload of `h` from `v` (members absent in `v`: an optional one is
/// left out, a plain one is zero; type 13 = three raw floats).
fn put(s: &Schema, h: Handle, v: Option<&Value>, w: &mut BitWriter, count: Option<usize>) {
    let d = s.get(h).unwrap();
    let n = count.unwrap_or(d.fields.len()).min(d.fields.len());
    for f in &d.fields[..n] {
        let m = v.and_then(|v| v.get(f.offset));
        if f.optional {
            w.write_bit(m.is_some());
            if m.is_none() {
                continue;
            }
        }
        let int = m.and_then(Value::as_int).unwrap_or(0);
        match f.kind {
            FieldKind::Struct { def, counted_by } => {
                let c = counted_by.map(|o| {
                    v.and_then(|v| v.get(o))
                        .and_then(Value::as_int)
                        .unwrap_or(0) as usize
                });
                put(s, def, m, w, c);
            }
            FieldKind::Bool => w.write_bit(int != 0),
            FieldKind::Int { ty, bits, bias } => {
                let b = if matches!(ty, IntType::S64 | IntType::U64) {
                    bias as i32 as i64 as i128
                } else {
                    bias as i128
                };
                let raw = (int + b) as u128 & ((1u128 << bits) - 1);
                w.write(raw as u64, bits).unwrap();
            }
            FieldKind::Real32 => w
                .write(
                    m.and_then(Value::as_real).unwrap_or(0.0).to_bits() as u64,
                    32,
                )
                .unwrap(),
            FieldKind::QuantisedReal { bits, .. } => w.write(int as u64, bits).unwrap(),
            FieldKind::Handle32 { .. } => {
                w.write_bit(m.is_some());
                if m.is_some() {
                    w.write(int as u64, 32).unwrap();
                }
            }
            FieldKind::Id64 => w.write(int as u64, 64).unwrap(),
            FieldKind::Unsupported { ty: 13 } => {
                for _ in 0..3 {
                    w.write(0, 32).unwrap();
                }
            }
            other => panic!("member kind {other:?} in a kill payload"),
        }
    }
}

fn kill_payload(attacker_character: i64) -> Vec<u8> {
    let s = schema();
    let party = |ai: bool, ty: u32, character: i64| {
        Value::st([
            (
                0,
                Value::st([(0, Value::int(ai as u8)), (4, Value::int(ty))]),
            ),
            (0x14, Value::int(character)),
        ])
    };
    let v = Value::st([
        (0x58, party(false, 0x811C_9DC5, attacker_character)),
        (0x80, party(true, 0xF0B8_19F4, 0)),
    ]);
    let mut w = BitWriter::new();
    put(
        s,
        Handle(frontier_host::incident::KILL_PAYLOAD),
        Some(&v),
        &mut w,
        None,
    );
    let p = w.finish();
    let parties = frontier_host::incident::kill_parties(s, &p).expect("the payload walks back");
    assert_eq!(parties.killer.player, Some(attacker_character));
    assert_eq!(parties.victim.type_hash, Some(0xF0B8_19F4));
    p
}

fn incident_body(ints: &[u16], data: &[u8]) -> Vec<u8> {
    let list = |xs: Vec<i128>| Value::List(xs.into_iter().map(|x| Some(Value::Int(x))).collect());
    let v = Value::st([
        (
            0,
            Value::st([
                (0, Value::int(ints.len() as u32)),
                (4, list(ints.iter().map(|x| *x as i128).collect())),
            ]),
        ),
        (
            0x84,
            Value::st([
                (0, Value::int(data.len() as u32)),
                (4, list(data.iter().map(|x| *x as i128).collect())),
            ]),
        ),
    ]);
    let body = encode_client_value(schema(), 18, &v).unwrap();
    let b = frontier_ah::client::decode_client(schema(), 18, &body).unwrap();
    let inc = frontier_ah::client::incident(&b);
    assert_eq!(inc.data, data, "the incident carries the payload");
    body
}

fn squad_sense(alive: i64, sequence: u32) -> Vec<u8> {
    let s = schema();
    let slot = frontier_ah::bodies::SlotRef::new(SQUAD.0, SQUAD.1, SQUAD.2);
    let sense = Handle(0x8080_0357);
    let value = Value::st([(0, Value::int(1)), (0xC, Value::int(alive))]);
    let image = s.value_to_image(sense, &value).unwrap();
    let u = SenseUpdate {
        first: false,
        epoch: 1,
        flag: false,
        rows: vec![SenseRow {
            slot,
            changed: Some(true),
            image: Some(image),
            value: Some(value),
            sequence: Some(sequence),
        }],
        stopped: None,
    };
    encode_sense_update(s, &u, |r| (r == slot).then_some(sense)).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::result_large_err)] // the bus's own Recipient signature
async fn a_kill_and_a_scripted_beat_go_wire_to_wire() {
    let sink = Arc::new(Collect::default());
    let bus: EventBus<WorldEvent> = EventBus::default();
    let seen: Arc<Mutex<Vec<WorldEvent>>> = Arc::default();
    let s2 = seen.clone();
    let _sub = bus.subscribe(Recipient::from_fn("test", move |e: WorldEvent| {
        s2.lock().unwrap().push(e);
        Ok(())
    }));
    let settings = fixture_settings(json!({
        "ah_shared_instance": true, "ah_bubble_protocol": "bt2", "ah_player_sensor": false,
        "ws_loot_tables": {"squad_kill": {"xp": 5}},
        "ah_script": [{"name": "objective_shown", "on": {"event": "bubble", "bubble": 7}, "delay": 0.1,
                       "rows": [{"slot": {"bundle": "22220007", "type": 32, "index": 7}, "builder": "player_objective",
                                 "args": {"state": 3, "players": -1}}]}]
    }));
    let svc = Arc::new(
        HostService::new(HostDeps {
            settings,
            base: crate_dir(),
            sink: sink.clone(),
            bus: Some(bus.clone()),
            accounts: None,
            share: None,
            features: Some(frontier_host::features::content_features()),
            placement: frontier_actor::Placement::Current,
            instance_mailbox: 4096,
            log_hex: false,
        })
        .unwrap(),
    );
    let mut a = Console::new(1, 0xA1, 1001, None);
    let mut b = Console::new(2, 0xB2, 1002, None);
    let m = a.manager_request(40);
    svc.on_message(a.dyn_link(), &m);
    let host = u64::from_be_bytes(a.take()[0].body[1..9].try_into().unwrap());
    for c in [&mut a, &mut b] {
        let j = c.join(host);
        svc.on_message(c.dyn_link(), &j);
        let t = c.transfer(56, -1, 1, 4);
        svc.on_message(c.dyn_link(), &t);
        let r = c.refresh(7);
        svc.on_message(c.dyn_link(), &r);
    }
    // the beat: a kind-5 row of the objective slot reaches A, its Auth body the objective's state 3
    let s = schema();
    let objective = frontier_ah::bodies::SlotRef::new(0x2222_0007, 32, 7);
    let mut got_beat = false;
    until("the beat's row on A", || {
        for g in a.take() {
            if g.kind != 5 {
                continue;
            }
            let u = parse_sensor_auth_update(s, &g.body).unwrap();
            for r in u.rows.iter().filter(|r| r.slot == objective) {
                let st = decode_row_payload(s, &r.payload, Some(Handle(0x8080_2A1B)), None)
                    .expect("the slot's own payload");
                // (the snapshot's own row of the slot is "reset, no body")
                let Some(body) = st.auth.and_then(|a| a.1) else {
                    continue;
                };
                assert_eq!(body.bytes[0], 3, "the objective's state");
                got_beat = true;
            }
        }
        got_beat
    })
    .await;

    // the kill: A (the holder of bubble 7) reports its squad, B's kill, the squad's fall
    let k6 = squad_sense(3, 1);
    let m = a.notification(6, &k6);
    svc.on_message(a.dyn_link(), &m);
    let inc = incident_body(
        &[270, 649, 855, 899, 1142, 1364],
        &kill_payload(b.character),
    );
    let m = a.notification(18, &inc);
    svc.on_message(a.dyn_link(), &m);
    let k6 = squad_sense(2, 2);
    let m = a.notification(6, &k6);
    svc.on_message(a.dyn_link(), &m);
    until("the kill's loot for B on the bus", || {
        seen.lock().unwrap().iter().any(|e| {
            matches!(e, WorldEvent::Content(ContentEvent::Loot(l)) if l.character_id == b.character)
        })
    })
    .await;
    let lines = sink.notes("ah_client");
    let k18 = lines
        .iter()
        .find(|(_, l)| l.get("kind") == Some(&json!(18)))
        .unwrap();
    assert_eq!(
        k18.1.get("incident").unwrap()["killer"]["character"],
        json!(b.character)
    );
    // Y8: the kind 6 line carries the Python's decoded rows (ah_sense_log "auto": under ah_max_log_value characters)
    let k6 = lines
        .iter()
        .find(|(_, l)| l.get("kind") == Some(&json!(6)))
        .unwrap();
    let sense = k6.1.get("sense").unwrap();
    let row = &sense["rows"][0];
    assert!(
        row["bundle"].is_string() && row["type"].is_number() && row["index"].is_number(),
        "{sense}"
    );
    assert_eq!(row["changed"], json!(1), "{sense}");
    assert!(row["value"].is_object(), "{sense}");
    assert!(sense["first"].is_number(), "{sense}");
}
