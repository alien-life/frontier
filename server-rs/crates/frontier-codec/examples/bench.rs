//! Decode / encode cost per typical message (NOTES_W2 W2 performance). `cargo run -p frontier-codec --release --example bench`
//! Inputs: tests/data (ws_vectors.json bodies with the Python's decode, the client-executed random images).

use std::io::Read;
use std::time::Instant;

use frontier_codec::{BitReader, BitWriter, Handle, Image, Presence, Schema};

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap_or(0))
        .collect()
}

fn gz(path: &str) -> String {
    let mut s = String::new();
    let f = std::fs::File::open(format!("{}/{path}", env!("CARGO_MANIFEST_DIR"))).expect("vectors");
    flate2::read::GzDecoder::new(f)
        .read_to_string(&mut s)
        .expect("gzip");
    s
}

fn time<F: FnMut()>(mut f: F) -> f64 {
    let mut n = 0u64;
    let start = Instant::now();
    while start.elapsed().as_millis() < 300 {
        for _ in 0..16 {
            f();
        }
        n += 16;
    }
    start.elapsed().as_secs_f64() * 1e6 / n as f64
}

fn main() {
    let s = Schema::embedded().expect("schema");
    let t = Instant::now();
    let fresh = Schema::load(include_bytes!("../data/schema_41375.json")).expect("schema");
    println!(
        "schema load (parse + index of {} definitions): {:.1} ms",
        fresh.len(),
        t.elapsed().as_secs_f64() * 1e3
    );
    println!(
        "{:<44} {:>7} {:>11} {:>11} {:>11}",
        "message", "bytes", "decode µs", "encode µs", "to_value µs"
    );
    let mut seen = std::collections::BTreeSet::new();
    for line in gz("tests/data/ws_vectors_py.jsonl.gz").lines() {
        let rec: serde_json::Value = serde_json::from_str(line).expect("json");
        let Some(h) = rec["handle"]
            .as_str()
            .and_then(|x| u32::from_str_radix(x.trim_start_matches("0x"), 16).ok())
            .map(Handle)
        else {
            continue;
        };
        let kind = rec["kind"].as_str().unwrap_or_default().to_string();
        let data = unhex(rec["hex"].as_str().unwrap_or_default());
        let label = format!(
            "{kind} {} ({h})",
            rec["number"]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or_default()
        );
        if !seen.insert(label.clone()) {
            continue;
        }
        if kind == "obj" {
            let img = s
                .decode_image(h, &mut BitReader::new(&data))
                .expect("decode");
            let d = time(|| {
                let _ = s.decode_image(h, &mut BitReader::new(&data));
            });
            let e = time(|| {
                let _ = s.encode_image_bytes(h, &img);
            });
            let v = time(|| {
                let _ = s.image_to_value(h, &img);
            });
            println!(
                "{label:<44} {:>7} {d:>11.2} {e:>11.2} {v:>11.2}",
                data.len()
            );
        } else {
            let m = s.decode_message(&data, |_| Ok(h)).expect("decode");
            let d = time(|| {
                let _ = s.decode_message(&data, |_| Ok(h));
            });
            let e = time(|| {
                let _ = s.encode_message(m.number, h, &m.image, &m.attachment);
            });
            let v = time(|| {
                let _ = s.message_value(&m);
            });
            println!(
                "{label:<44} {:>7} {d:>11.2} {e:>11.2} {v:>11.2}",
                data.len()
            );
        }
    }
    // activity-host bodies: the client-executed membership and client-authoritative record images (check D)
    let doc: serde_json::Value =
        serde_json::from_str(&gz("tests/data/client_vectors.json.gz")).expect("json");
    for (want, name) in [
        ("0x808009ED", "ah membership (kind 11)"),
        ("0x80800C56", "ah client record (kind 21)"),
        ("0x808022A5", "ah player Auth"),
    ] {
        let Some(rec) = doc.as_array().unwrap().iter().find(|r| r["handle"] == want) else {
            continue;
        };
        let h = Handle(u32::from_str_radix(&want[2..], 16).unwrap());
        let img = Image {
            bytes: unhex(rec["image"].as_str().unwrap()),
            presence: Presence::all(),
        };
        let bits = s.encode_image_bytes(h, &img).expect("encode");
        let d = time(|| {
            let _ = s.decode_image(h, &mut BitReader::new(&bits));
        });
        let e = time(|| {
            let mut w = BitWriter::new();
            let _ = s.encode_image(h, &img, &mut w);
        });
        let v = time(|| {
            let _ = s.image_to_value(h, &img);
        });
        println!(
            "{:<44} {:>7} {d:>11.2} {e:>11.2} {v:>11.2}",
            format!("{name} ({h}, random image)"),
            bits.len()
        );
    }
}
