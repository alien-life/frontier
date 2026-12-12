//! Decode / encode cost of the hot kinds (6, 21, 5, 11) on real bodies from the corpus (server-rs/corpus/ah):
//!     cargo run -p frontier-ah --release --example bench
//! Prints microseconds per message (median of 5 passes over the sample).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::time::Instant;

use frontier_ah::bodies::SlotRef;
use frontier_ah::client::{decode_client, encode_client, ClientRecord};
use frontier_ah::host::{AckRow, MemberRecord, Membership, MembershipBlock};
use frontier_ah::sense::decode_sense_update;
use frontier_ah::sensor::{decode_row_payload, parse_sensor_auth_update};
use frontier_codec::{Handle, Schema};
use serde_json::Value as J;

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn lines(p: &PathBuf) -> impl Iterator<Item = J> {
    BufReader::new(flate2::read::GzDecoder::new(
        std::fs::File::open(p).unwrap(),
    ))
    .lines()
    .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
}

fn time<F: FnMut() -> usize>(name: &str, n: usize, mut f: F) {
    let mut v = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        let k = f();
        v.push(t.elapsed().as_secs_f64() * 1e6 / k.max(1) as f64);
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!("{name:<48} {:>8.2} us/msg  ({n} messages)", v[2]);
}

fn main() {
    let s = Schema::embedded().unwrap();
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../corpus/ah");
    let mut slots_s = String::new();
    flate2::read::GzDecoder::new(std::fs::File::open(dir.join("slots.json.gz")).unwrap())
        .read_to_string(&mut slots_s)
        .unwrap();
    let sj: J = serde_json::from_str(&slots_s).unwrap();
    let mut slots: HashMap<SlotRef, (Option<Handle>, Option<Handle>)> = HashMap::new();
    for (k, v) in sj.as_object().unwrap() {
        let p: Vec<&str> = k.split('/').collect();
        let h = |x: &J| {
            x.as_str()
                .map(|s| Handle(u32::from_str_radix(s, 16).unwrap()))
        };
        slots.insert(
            SlotRef::new(
                u32::from_str_radix(p[0], 16).unwrap(),
                p[1].parse().unwrap(),
                p[2].parse().unwrap(),
            ),
            (h(&v[0]), h(&v[1])),
        );
    }
    let (mut k6, mut k21) = (Vec::new(), Vec::new());
    for r in lines(&dir.join("client.jsonl.gz")) {
        match r["k"].as_u64() {
            Some(6) if k6.len() < 20000 && r.get("s").is_some_and(|x| x["stopped"].is_null()) => {
                k6.push(hex(r["b"].as_str().unwrap()))
            }
            Some(21) if k21.len() < 20000 => k21.push(hex(r["b"].as_str().unwrap())),
            _ => {}
        }
    }
    let mut k5 = Vec::new();
    for r in lines(&dir.join("send.jsonl.gz")) {
        if r["k"].as_u64() == Some(5) && r.get("t").is_none() && k5.len() < 20000 {
            k5.push(hex(r["b"].as_str().unwrap()));
        }
    }
    let sense_of = |r: SlotRef| slots.get(&r).and_then(|x| x.1);
    time(
        "kind 6 sense update: decode (rows + values)",
        k6.len(),
        || {
            k6.iter()
                .filter(|b| decode_sense_update(s, b, sense_of).is_ok())
                .count()
        },
    );
    time("kind 21 record delta: decode + merge", k21.len(), || {
        let mut rec = ClientRecord::default();
        k21.iter()
            .filter(|b| {
                decode_client(s, 21, b)
                    .map(|d| {
                        rec.apply(&d.value);
                    })
                    .is_ok()
            })
            .count()
    });
    let imgs: Vec<_> = k21
        .iter()
        .filter_map(|b| decode_client(s, 21, b).ok()?.image)
        .collect();
    time("kind 21 record delta: encode (image)", imgs.len(), || {
        imgs.iter()
            .filter(|i| encode_client(s, 21, i).is_ok())
            .count()
    });
    time(
        "kind 5 sensor_auth_update: parse envelope",
        k5.len(),
        || {
            k5.iter()
                .filter(|b| parse_sensor_auth_update(s, b).is_ok())
                .count()
        },
    );
    let parsed: Vec<_> = k5
        .iter()
        .filter_map(|b| parse_sensor_auth_update(s, b).ok())
        .collect();
    time(
        "kind 5 sensor_auth_update: parse + rows decoded",
        k5.len(),
        || {
            k5.iter()
                .filter(|b| {
                    parse_sensor_auth_update(s, b).is_ok_and(|u| {
                        u.rows.iter().all(|r| {
                            let (a, se) = slots.get(&r.slot).copied().unwrap_or((None, None));
                            decode_row_payload(s, &r.payload, a, se).is_ok()
                        })
                    })
                })
                .count()
        },
    );
    time("kind 5 sensor_auth_update: encode", parsed.len(), || {
        parsed.iter().filter(|u| u.encode(s).is_ok()).count()
    });
    // kind 11: a 4-member membership with relayed records and 12 rows (a busy shared patrol)
    let recs: Vec<_> = k21
        .iter()
        .filter_map(|b| decode_client(s, 21, b).ok())
        .filter(|d| d.value.get(0).is_some())
        .take(4)
        .collect();
    let m = Membership {
        generation: 77,
        second: 1,
        members: (0..4u8)
            .map(|i| (i, frontier_ah::client::Identity([i + 1; 0x28])))
            .collect(),
        client_data: recs
            .iter()
            .enumerate()
            .map(|(i, d)| MemberRecord {
                index: i as u8,
                record: d.value.clone(),
                sync_override: None,
            })
            .collect(),
        masks: None,
        block: Some(MembershipBlock {
            epoch: 1,
            rows: (0..12)
                .map(|i| AckRow::new(i * 8, vec![(0, 1), (1, 2), (2, 1), (3, 4)]))
                .collect(),
            ..MembershipBlock::default()
        }),
    };
    time(
        "kind 11 membership (4 members, 12 rows): encode",
        2000,
        || (0..2000).filter(|_| m.encode(s).is_ok()).count(),
    );
    let body = m.encode(s).unwrap();
    println!("    (membership body {} bytes)", body.len());
    time("kind 11 membership: decode", 2000, || {
        (0..2000)
            .filter(|_| frontier_ah::host::decode_h2c(s, 11, &body).is_ok())
            .count()
    });
}
