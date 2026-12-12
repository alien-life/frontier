//! kill_parties against the Python's own `killer` / `victim` of every distinct kill incident in server-rs/corpus/ah (ignored:
//! git-ignored corpus). `CAP=6G server-rs/tools/capped.sh cargo test -p frontier-host --release --test kills -- --ignored --nocapture`

use std::io::{BufRead, BufReader};

use frontier_codec::Schema;
use frontier_host::incident::kill_parties;

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .filter_map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok())
        .collect()
}

#[test]
#[ignore]
fn kill_parties_equal_the_pythons() {
    let s = Schema::embedded().unwrap();
    let p =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/ah/client.jsonl.gz");
    let f = std::fs::File::open(p).unwrap();
    let (mut n, mut ok, mut cut) = (0, 0, 0);
    let mut first = None;
    for line in BufReader::new(flate2::read::GzDecoder::new(f)).lines() {
        let line = line.unwrap();
        if !line.starts_with("{\"k\":18") || !line.contains("\"killer\"") {
            continue;
        }
        let j: serde_json::Value = serde_json::from_str(&line).unwrap();
        let i = &j["i"];
        let data = unhex(i["data_hex"].as_str().unwrap_or(""));
        if i["data_bytes"].as_u64() != Some(data.len() as u64) {
            cut += 1; // the Python logged 256 bytes of a longer payload
            continue;
        }
        n += 1;
        let want = |p: &serde_json::Value| {
            let ai = p["ai"].as_bool().unwrap_or(false);
            (
                if ai { None } else { p["character"].as_i64() },
                p["type_hash"]
                    .as_str()
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .filter(|h| *h != 0x811C_9DC5),
            )
        };
        let got = kill_parties(s, &data).map(|p| {
            (
                (p.killer.player, p.killer.type_hash),
                (p.victim.player, p.victim.type_hash),
            )
        });
        if got == Some((want(&i["killer"]), want(&i["victim"]))) {
            ok += 1;
        } else if first.is_none() {
            first = Some(format!("{got:?} vs {} / {}", i["killer"], i["victim"]));
        }
    }
    eprintln!("kill parties: {ok}/{n} equal to the Python ({cut} cut payloads skipped); first difference {first:?}");
    assert_eq!(ok, n);
}
