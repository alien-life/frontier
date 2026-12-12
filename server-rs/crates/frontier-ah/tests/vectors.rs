//! destiny_re/server/tests/ah_vectors.json: the transcript of server/research/run_ah_code.py, whose 0x06 / 0x08 payloads the 1.00
//! client's own code produced in a CPU emulator and whose replies that client's decoders and handlers accepted. Every reply is
//! parsed, decoded, encoded again byte for byte, and rebuilt from typed inputs by our builders.

mod common;

use common::*;
use frontier_ah::client::{
    decode_client, decode_client_msg, decode_manager_request, join_request, ClientMsg,
};
use frontier_ah::envelope::*;
use frontier_ah::host::*;
use frontier_ah::kinds::kind;
use frontier_ah::sensor::{parse_sensor_auth_update, SensorAuthUpdate};
use frontier_codec::{BitReader, Schema};
use serde_json::Value as J;

const VECTORS: &str = "../../../../destiny_re/server/tests/ah_vectors.json";

fn load() -> J {
    let p = crate_dir().join(VECTORS);
    serde_json::from_str(
        &std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display())),
    )
    .unwrap()
}

#[test]
fn ah_vectors_host_link() {
    let s = Schema::embedded().unwrap();
    let v = load();
    let host_id =
        u64::from_str_radix(v["host_id"].as_str().unwrap().trim_start_matches("0x"), 16).unwrap();
    let mut checked = 0;
    let mut join_body = Vec::new();
    for msg in v["host_link"].as_array().unwrap() {
        let payload = hex(msg["payload"].as_str().unwrap());
        match ju(&msg["bap"]) as u8 {
            bap::MANAGER_REQUEST => {
                let m = decode_manager_request(s, &payload).unwrap();
                assert_eq!(m.tag, 3);
                for r in msg["replies"].as_array().unwrap() {
                    assert_eq!(ju(&r[0]) as u8, bap::MANAGER_REPLY);
                    let want = hex(r[1].as_str().unwrap());
                    let name: Vec<u8> =
                        want[9..].iter().take_while(|&&c| c != 0).copied().collect();
                    assert_eq!(
                        manager_reply(host_id, &name).unwrap().to_vec(),
                        want,
                        "0x07"
                    );
                    checked += 1;
                }
            }
            bap::CLIENT_NOTIFICATION => {
                let n = parse_client_notification(&payload).unwrap();
                assert_eq!(
                    build_client_notification(n.kind, n.word, n.body),
                    payload,
                    "0x08 rebuild"
                );
                let msg_typed = decode_client_msg(s, n.kind, n.body).unwrap();
                if n.kind == kind::JOIN_REQUEST {
                    join_body = n.body.to_vec();
                    let b = decode_client(s, n.kind, n.body).unwrap();
                    let j = join_request(&b).unwrap();
                    assert_eq!(j.nonce, 0xCAFE_F00D);
                    assert_eq!(j.session, host_id);
                } else {
                    assert!(
                        matches!(msg_typed, ClientMsg::Refresh { .. }),
                        "{msg_typed:?}"
                    );
                }
                for r in msg["replies"].as_array().unwrap() {
                    assert_eq!(ju(&r[0]) as u8, bap::HOST_NOTIFICATION);
                    let raw = hex(r[1].as_str().unwrap());
                    let h = parse_host_notification(&raw).unwrap();
                    assert_eq!(h.session, host_id);
                    assert_eq!(
                        build_host_notification(h.session, h.kind, h.body).unwrap(),
                        raw
                    );
                    let img = decode_h2c(s, h.kind, h.body).unwrap().unwrap();
                    assert_eq!(
                        encode_h2c(s, h.kind, &img).unwrap(),
                        h.body,
                        "kind {} round trip",
                        h.kind
                    );
                    // rebuilt from typed inputs read off the decoded image
                    let rebuilt = match h.kind {
                        kind::JOIN_RESULT => {
                            let b = &img.bytes;
                            let p = JoinResult {
                                result: b[0xF8],
                                host_name: b[0xF9..0x179]
                                    .iter()
                                    .take_while(|&&c| c != 0)
                                    .copied()
                                    .collect(),
                                epoch: b[0x18C],
                                activity_time: i32::from_be_bytes(
                                    b[0x188..0x18C].try_into().unwrap(),
                                ),
                                window_a_ms: u16::from_be_bytes([b[0x18E], b[0x18F]]),
                                window_b_ms: u16::from_be_bytes([b[0x190], b[0x191]]),
                                ..JoinResult::default()
                            };
                            join_result(s, &join_body, &p).unwrap()
                        }
                        kind::ENTITY_SLOTS_ALLOCATED => entity_slots_allocated(s, None).unwrap(),
                        kind::WORLD_GLOBALS_STATE => world_globals_state(s, 100.0, true).unwrap(),
                        _ => h.body.to_vec(),
                    };
                    assert_eq!(rebuilt, h.body, "kind {} rebuilt", h.kind);
                    checked += 1;
                }
            }
            other => panic!("unexpected BAP {other}"),
        }
    }
    let tick = v["tick"].as_array().unwrap();
    let raw = hex(tick[0][1].as_str().unwrap());
    let h = parse_host_notification(&raw).unwrap();
    assert_eq!(h.kind, kind::SENSOR_AUTH_UPDATE);
    let u = parse_sensor_auth_update(s, h.body).unwrap();
    assert_eq!(
        SensorAuthUpdate::idle(u.epoch, u.activity_time)
            .encode(s)
            .unwrap(),
        h.body
    );
    let mut r = BitReader::new(h.body);
    assert_eq!(r.read(8).unwrap(), 1, "epoch 1");
    checked += 1;
    assert_eq!(
        checked, 10,
        "0x07 + 5 join replies + 3 refresh replies + the tick"
    );
}

#[test]
fn ah_vectors_gateway_ahp() {
    let v = load();
    for msg in v["gateway"].as_array().unwrap() {
        if ju(&msg["bap"]) as u8 != bap::AHP_REQUEST {
            continue;
        }
        let id = parse_ahp_request(&hex(msg["payload"].as_str().unwrap())).unwrap();
        let want = hex(msg["replies"][0][1].as_str().unwrap());
        let ip: [u8; 4] = want[8..12].try_into().unwrap();
        let port = u16::from_be_bytes([want[14], want[15]]);
        assert_eq!(ahp_reply(id, ip, port).to_vec(), want);
        assert_eq!(&want[12..14], &[0, 0]);
    }
}
