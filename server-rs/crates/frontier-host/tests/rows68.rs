//! (c) W2's leftover (NOTES_W2 W2-10, board 02:06Z): 68 kind-5 row payloads of slot ED3C5B0A / 32 / x (the log prints the bundle
//! as 3980155658 = 0xED3C5B0A) that frontier-ah's corpus test cannot decode exactly with the slot's Auth definition. Streams
//! server-rs/corpus/ah/send.jsonl.gz (git-ignored, real players' traffic): ignored by default.
//! `CAP=6G server-rs/tools/capped.sh cargo test -p frontier-host --test rows68 -- --ignored --nocapture`

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};

use frontier_ah::sensor::{decode_row_payload, parse_sensor_auth_update};
use frontier_codec::{BitReader, Handle, Schema};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

#[test]
#[ignore]
fn the_68_type_32_rows() {
    let s = Schema::embedded().unwrap();
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/ah/send.jsonl.gz");
    let f = std::fs::File::open(&path).unwrap();
    let r = BufReader::new(flate2::read::GzDecoder::new(f));
    let auth = Handle(0x8080_2A1B);
    let (mut ok, mut bad) = (0u64, 0u64);
    let mut classes: BTreeMap<String, (u64, String)> = BTreeMap::new();
    for line in r.lines() {
        let line = line.unwrap();
        if !line.contains("\"k\":5") {
            continue;
        }
        let j: serde_json::Value = serde_json::from_str(&line).unwrap();
        let Some(b) = j["b"].as_str() else { continue };
        let n = j["n"].as_u64().unwrap_or(1);
        let Ok(u) = parse_sensor_auth_update(s, &hex(b)) else {
            continue;
        };
        for row in &u.rows {
            if row.slot.bundle != 0xED3C_5B0A || row.slot.slot_type != 32 {
                continue;
            }
            if decode_row_payload(s, &row.payload, Some(auth), None).is_ok() {
                ok += n;
                continue;
            }
            bad += n;
            // how far does the Auth body get, and what is left?
            let bytes = row.payload.to_bytes();
            let mut rd = BitReader::new(&bytes);
            let reset = rd.read_bit().unwrap();
            let present = rd.read_bit().unwrap();
            let class = if present {
                match s.decode_image(auth, &mut rd) {
                    Ok(_) => {
                        let left = row.payload.bit_len() - rd.pos();
                        let rest = if left <= 64 {
                            rd.read(left as u32).unwrap_or(0)
                        } else {
                            u64::MAX
                        };
                        format!("auth decodes, {left} bits left (value {rest:#x})")
                    }
                    Err(e) => format!("auth decode fails: {e}"),
                }
            } else {
                format!("no body, {} bits", row.payload.bit_len())
            };
            let e = classes
                .entry(format!("{class} reset={reset} step={}", j["st"]))
                .or_insert((0, String::new()));
            e.0 += n;
            if e.1.is_empty() {
                e.1 = format!("index {} bits {}", row.slot.index, row.payload.bit_len());
            }
        }
    }
    eprintln!("slot ED3C5B0A/32: {ok} decode exactly, {bad} do not");
    for (c, (n, ex)) in &classes {
        eprintln!("  {n:5}  {c}  ({ex})");
    }
}
