//! The golden vectors of tools/golden.py: every builder and the client decode against destiny_re/tools/ah_ref.py's own output
//! for the same (synthetic) inputs.

mod common;

use std::collections::BTreeMap;

use common::*;
use frontier_ah::bodies::*;
use frontier_ah::client::{decode_client, EntityMask, Identity};
use frontier_ah::host::*;
use frontier_ah::sensor::*;
use frontier_codec::{Handle, Schema, Value};
use serde_json::Value as J;

fn schema() -> &'static Schema {
    Schema::embedded().expect("embedded schema")
}

fn opt_i(j: &J, k: &str) -> Option<i128> {
    j.get(k).filter(|x| !x.is_null()).map(ju)
}

fn i(j: &J, k: &str) -> i128 {
    ju(&j[k])
}

fn slot3(j: &J) -> SlotRef {
    SlotRef::new(ju(&j[0]) as u32, ju(&j[1]) as i8, ju(&j[2]) as i16)
}

/// the sensor body value of an auth_payload / snapshot case (the Python builder named in `body`)
fn body_value(name: &str, a: &J) -> Option<Value> {
    Some(match name {
        "lifetime" => {
            let mut b = LifetimeBody::new(i(a, "state") as i8);
            b.flag = opt_i(a, "flag").unwrap_or(0) as u8;
            b.s32_4 = opt_i(a, "s32_4").unwrap_or(0) as i32;
            b.u32_8 = opt_i(a, "u32_8").unwrap_or(0) as u32;
            b.s32_c = opt_i(a, "s32_c").unwrap_or(0) as i32;
            b.time_of_day = a.get("time_of_day").and_then(J::as_f64);
            if let Some(x) = opt_i(a, "x984") {
                b.spawn_bubble = x as i32;
            }
            if let Some(x) = opt_i(a, "x988") {
                b.spawn_zone = x as u32;
            }
            b.value()
        }
        "player" => {
            let mut b = PlayerSensorBody::new(u64::from_be_bytes(
                hex(a["player_id"].as_str().unwrap()).try_into().unwrap(),
            ));
            b.faction = i(a, "faction") as i8;
            b.assigned = i(a, "assigned") != 0;
            b.bubble = i(a, "bubble") as i32;
            b.ready = opt_i(a, "ready").unwrap_or(1) != 0;
            b.has_object = opt_i(a, "has_object").unwrap_or(0) != 0;
            b.u32_4 = opt_i(a, "u32_4").unwrap_or(0) as u32;
            b.u8_20 = opt_i(a, "u8_20").unwrap_or(0) as u8;
            b.value()
        }
        "squad" => {
            let counts = a
                .get("counts")
                .filter(|x| !x.is_null())
                .map(|c| c.as_array().unwrap().iter().map(|x| ju(x) as i16).collect());
            let mut b = SquadBody::new(counts);
            b.generation = opt_i(a, "generation").map(|x| x as i32);
            b.mode = opt_i(a, "mode").unwrap_or(0) as i8;
            b.hold = opt_i(a, "hold").unwrap_or(0) as i8;
            b.ai_setting = opt_i(a, "ai_setting").map(|x| x as i8);
            b.x4c = opt_i(a, "x4c").map(|x| x as i32);
            b.seed = opt_i(a, "seed").map(|x| x as u32);
            b.hashes = a
                .get("hashes")
                .map(|h| h.as_array().unwrap().iter().map(|x| ju(x) as u32).collect());
            if let Some(l) = a.get("location") {
                let r = if l[0].is_null() {
                    None
                } else {
                    Some(slot3(&l[0]))
                };
                b.location = Some((r, ju(&l[1]) as i32, ju(&l[2]) as i32));
            }
            b.value()?
        }
        "actor" => {
            let mut b = ActorBody::new(a["spawn"].as_bool().unwrap());
            b.generation = i(a, "generation") as i32;
            b.hold = opt_i(a, "hold").unwrap_or(0) as i8;
            b.mode = opt_i(a, "mode").unwrap_or(0) as i8;
            if let Some(c) = a.get("commands") {
                b.extra.push((0x90, golden_value(c)));
            }
            b.value()
        }
        "object" => {
            let mut b = ObjectBody::new(a["exists"].as_bool().unwrap());
            b.generation = opt_i(a, "generation").unwrap_or(1) as i32;
            b.reference = a.get("reference").map(slot3);
            for r in a.get("records").and_then(J::as_array).into_iter().flatten() {
                let mut d = DeviceRecord::new();
                d.switch = r.get("switch").and_then(J::as_f64);
                d.serial = r.get("serial").map(|x| ju(x) as i32).unwrap_or(1);
                d.snap = r.get("snap").and_then(J::as_bool).unwrap_or(false);
                d.a = r.get("a").and_then(J::as_f64).unwrap_or(1.0);
                b.records.push(d);
            }
            b.value()?
        }
        "sequence" => {
            let mut b = SequenceBody::new(i(a, "start") as i32);
            b.serial = i(a, "serial") as i64;
            b.variants = a
                .get("variants")
                .and_then(J::as_array)
                .into_iter()
                .flatten()
                .map(|v| (ju(&v[0]) as u32, ju(&v[1]) as u32))
                .collect();
            b.value()
        }
        "player_objective" => {
            let mut b = PlayerObjectiveBody::new(i(a, "state") as i8);
            b.players = opt_i(a, "players").unwrap_or(-1) as i32;
            b.reference = a.get("reference").map(slot3);
            b.target = a.get("target").map(slot3);
            b.progress = opt_i(a, "progress").map(|x| x as i32);
            b.value()
        }
        "trigger" => trigger_body(a["armed"].as_bool().unwrap(), i(a, "since") as i32),
        "cinematic" => {
            let mut b = CinematicBody::new(i(a, "start") as i32);
            b.serial = i(a, "serial") as u32;
            b.playing = a["playing"].as_bool().unwrap();
            b.team = i(a, "team") as i8;
            b.value()
        }
        _ => return None,
    })
}

fn sense_part(j: &J) -> SensePart {
    match j {
        J::Null => SensePart::NoSense,
        J::Bool(false) => SensePart::Absent,
        J::Object(o) => SensePart::Present {
            handle: Handle(ju(&o["handle"]) as u32),
            value: golden_value(&o["value"]),
            flag: o["flag"].as_bool().unwrap(),
            reset: o["reset"].as_bool().unwrap(),
            sequence: ju(&o["sequence"]) as u32,
        },
        _ => panic!("sense {j}"),
    }
}

fn membership(a: &J) -> Membership {
    let members = a["members"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| {
            (
                k.parse().unwrap(),
                Identity::from_slice(&hex(v.as_str().unwrap())).unwrap(),
            )
        })
        .collect();
    let client_data = a
        .get("client_data")
        .and_then(J::as_object)
        .map(|o| {
            o.iter()
                .map(|(k, v)| MemberRecord {
                    index: k.parse().unwrap(),
                    record: golden_value(v),
                    sync_override: a
                        .get("sync_override")
                        .and_then(|o| o.get(k.as_str()))
                        .map(|x| ju(x) as u8),
                })
                .collect()
        })
        .unwrap_or_default();
    let masks = a
        .get("masks")
        .and_then(J::as_array)
        .map(|m| [ju(&m[0]) as u32, ju(&m[1]) as u32, ju(&m[2]) as u32]);
    let block = opt_i(a, "epoch").map(|epoch| MembershipBlock {
        epoch: epoch as u8,
        rows: a
            .get("rows")
            .and_then(J::as_array)
            .into_iter()
            .flatten()
            .map(|r| AckRow {
                handle: ju(&r["id"]) as i32,
                kind: opt_i(r, "kind").unwrap_or(0) as i8,
                sequence: opt_i(r, "sequence").unwrap_or(0) as u8,
                state: opt_i(r, "state").unwrap_or(0) as i8,
                member: opt_i(r, "member").unwrap_or(-1) as i8,
                acks: r["ack"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.parse().unwrap(), ju(v) as u8))
                    .collect(),
            })
            .collect(),
        block_byte: opt_i(a, "block_byte").map(|x| x as i8),
        transfer: a
            .get("transfer_request")
            .filter(|t| !t.is_null())
            .map(|t| TransferOrder {
                state: i(t, "state") as i8,
                sync: i(t, "sync") as u8,
                handle: i(t, "bubble") as i32,
                zone: opt_i(t, "zone")
                    .map(|z| z as u32)
                    .unwrap_or(frontier_ah::kinds::NO_HASH),
            }),
        mm_host: a
            .get("mm_host")
            .and_then(J::as_str)
            .map(|m| hex(m).try_into().unwrap()),
    });
    Membership {
        generation: i(a, "generation") as u32,
        second: opt_i(a, "second").unwrap_or(1) as u32,
        members,
        client_data,
        masks,
        block,
    }
}

fn mask_of(a: &J) -> EntityMask {
    EntityMask::from_slice(&hex(a["mask"].as_str().unwrap())).unwrap()
}

/// one case -> the bytes our builder makes (None = case not for a builder)
fn build(s: &Schema, c: &J) -> Option<Vec<u8>> {
    let a = &c["args"];
    Some(match c["builder"].as_str().unwrap() {
        "join_result" => {
            let p = JoinResult {
                result: i(a, "result") as u8,
                host_name: hex(a["host_name"].as_str().unwrap()),
                epoch: i(a, "epoch") as u8,
                activity_time: i(a, "activity_time") as i32,
                window_a_ms: i(a, "window_a_ms") as u16,
                window_b_ms: i(a, "window_b_ms") as u16,
                u32_17c: i(a, "u32_17c") as u32,
                s32_180: i(a, "s32_180") as i32,
                u32_184: i(a, "u32_184") as u32,
                u32_194: i(a, "u32_194") as u32,
            };
            join_result(s, &hex(a["request"].as_str().unwrap()), &p).unwrap()
        }
        "entity_slots_allocated" => {
            let v: Option<Vec<u16>> = a["slots"]
                .as_array()
                .map(|l| l.iter().map(|x| ju(x) as u16).collect());
            entity_slots_allocated(s, v.as_deref()).unwrap()
        }
        "world_globals_state" => {
            world_globals_state(s, a["tick_ms"].as_f64().unwrap(), i(a, "valid") != 0).unwrap()
        }
        "global_activity_state" => {
            let states = a["bubble_states"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| ju(x) as i8)
                .collect();
            let mut g = GlobalActivityState::new(&hex(a["name"].as_str().unwrap()), states);
            g.activity_index = i(a, "activity_index") as i16;
            g.valid = i(a, "valid") != 0;
            g.scenario = i(a, "scenario") != 0;
            g.draining = i(a, "draining") != 0;
            g.instance = i(a, "instance") as u64;
            g.s32_54 = i(a, "s32_54") as i32;
            g.family_checksum = opt_i(a, "family_checksum").unwrap_or(i(a, "u32_58")) as u32;
            g.activity_checksum = opt_i(a, "activity_checksum").unwrap_or(i(a, "u32_5c")) as u32;
            g.world_valid = i(a, "world_valid") != 0;
            g.world_u32 = i(a, "world_u32") as u32;
            g.world_flag = i(a, "world_flag") != 0;
            g.server_time = i(a, "server_time") as u64;
            g.s16_992 = i(a, "s16_992") as i16;
            for e in a
                .get("settings")
                .and_then(J::as_array)
                .into_iter()
                .flatten()
            {
                let v = &e["value"];
                let value = match e["type"].as_str().unwrap() {
                    "bool" => SettingValue::Bool(ju(v) != 0),
                    "real32" => SettingValue::Real32(v.as_f64().unwrap() as f32),
                    "s32" => SettingValue::S32(ju(v) as i32),
                    _ => SettingValue::U32(ju(v) as u32),
                };
                g.settings.push(ActivitySetting {
                    hash: ju(&e["hash"]) as u32,
                    value,
                });
            }
            g.encode(s).unwrap()
        }
        "replicate_membership" => membership(a).encode(s).unwrap(),
        "sensor_auth_update" => {
            let authority = a.get("table").filter(|t| !t.is_null()).map(|t| {
                let table = AuthorityTable {
                    bubble_count: opt_i(t, "bubble_count").map(|x| x as i32),
                    entries: t["entries"]
                        .as_object()
                        .unwrap()
                        .iter()
                        .map(|(k, e)| {
                            (
                                k.parse().unwrap(),
                                AuthorityEntry {
                                    machine: e[0].as_str().map(|m| hex(m).try_into().unwrap()),
                                    sequence: if e[1].is_null() {
                                        None
                                    } else {
                                        Some(ju(&e[1]) as u16)
                                    },
                                    flag: e[2].as_bool().unwrap(),
                                },
                            )
                        })
                        .collect(),
                };
                AuthorityPart {
                    promote: promote_mask(
                        a["promote"].as_array().unwrap().iter().map(|x| ju(x) as u8),
                    ),
                    table: Some(table.image(s).unwrap()),
                }
            });
            SensorAuthUpdate {
                epoch: i(a, "epoch") as u8,
                activity_time: i(a, "activity_time") as u32,
                authority,
                snapshot: a["snapshot"].as_bool().unwrap(),
                rows: vec![],
            }
            .encode(s)
            .unwrap()
        }
        "auth_payload" => {
            let auth = opt_i(a, "auth").map(|h| Handle(h as u32));
            let value = a["body"].as_str().and_then(|n| body_value(n, a));
            let p = auth_payload(
                s,
                auth,
                value.as_ref(),
                a["reset"].as_bool().unwrap(),
                &sense_part(&a["sense"]),
            )
            .unwrap();
            assert_eq!(p.bit_len() as i128, ju(&c["bits"]), "payload bit count");
            p.finish()
        }
        "snapshot" => {
            let h = |x: &J| {
                x.as_str()
                    .map(|v| Handle(u32::from_str_radix(v, 16).unwrap()))
            };
            let slots: Vec<SlotInfo> = a["slots"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| SlotInfo {
                    slot: SlotRef::new(
                        u32::from_str_radix(x["bundle"].as_str().unwrap(), 16).unwrap(),
                        ju(&x["type"]) as i8,
                        ju(&x["index"]) as i16,
                    ),
                    bubble: x
                        .get("bubble")
                        .filter(|b| !b.is_null())
                        .map(|b| ju(b) as i32),
                    record: x.get("record").and_then(J::as_bool).unwrap_or(true),
                    auth: h(&x["auth"]),
                    sense: h(&x["sense"]),
                })
                .collect();
            let mut bodies = BTreeMap::new();
            for b in a["bodies"].as_array().unwrap() {
                let slot = SlotRef::new(
                    u32::from_str_radix(b[0].as_str().unwrap(), 16).unwrap(),
                    ju(&b[1]) as i8,
                    ju(&b[2]) as i16,
                );
                bodies.insert(slot, body_value(b[3].as_str().unwrap(), &b[4]).unwrap());
            }
            let bubble = opt_i(a, "bubble").map(|x| x as i32);
            let rows = snapshot_rows(s, &slots, bubble, &bodies).unwrap();
            SensorAuthUpdate {
                epoch: i(a, "epoch") as u8,
                activity_time: i(a, "activity_time") as u32,
                authority: None,
                snapshot: true,
                rows,
            }
            .encode(s)
            .unwrap()
        }
        "advance_replication_epoch" => {
            advance_replication_epoch(s, i(a, "sequence") as u8).unwrap()
        }
        "claim" => claim(s, i(a, "epoch") as u8, &mask_of(a), i(a, "owner") as u8).unwrap(),
        "purge" => purge(s, i(a, "owner") as u8, i(a, "epoch") as u8, &mask_of(a)).unwrap(),
        _ => return None,
    })
}

#[test]
fn golden_builders_match_ah_ref() {
    let s = schema();
    let doc: J =
        serde_json::from_str(&read_gz(&crate_dir().join("tests/data/golden.json.gz"))).unwrap();
    let mut counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut failures = Vec::new();
    for c in doc["cases"].as_array().unwrap() {
        let name = c["builder"].as_str().unwrap().to_string();
        let ok = if name == "decode_client" {
            let kind = ju(&c["args"]["kind"]) as u32;
            match (
                c.get("hex"),
                decode_client(s, kind, &hex(c["hex"].as_str().unwrap_or(""))),
            ) {
                (Some(_), Ok(b)) => {
                    let want = golden_value(&c["value"]);
                    let back = match &b.image {
                        Some(img) => frontier_ah::client::encode_client(s, kind, img).unwrap(),
                        None => vec![0],
                    };
                    b.value == want && to_hex(&back) == c["hex"].as_str().unwrap()
                }
                (None, Err(_)) => true,
                _ => false,
            }
        } else {
            match build(s, c) {
                Some(out) => {
                    let ok = to_hex(&out) == c["hex"].as_str().unwrap();
                    if !ok {
                        eprintln!("ours {}\nwant {}", to_hex(&out), c["hex"].as_str().unwrap());
                    }
                    ok
                }
                None => false,
            }
        };
        let e = counts.entry(name.clone()).or_default();
        e.1 += 1;
        if ok {
            e.0 += 1;
        } else {
            failures.push(format!(
                "{name} {}",
                c["args"].to_string().chars().take(200).collect::<String>()
            ));
        }
    }
    eprintln!("golden: {counts:?}");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
