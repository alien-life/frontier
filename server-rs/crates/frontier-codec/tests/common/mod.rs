#![allow(dead_code)]
//! Shared helpers of the parity tests: gzip JSON lines, hex, the Python's presence-flag JSON.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use frontier_codec::{BitSet, Handle, Presence, Schema};

pub fn schema() -> &'static Schema {
    Schema::embedded().expect("embedded schema loads")
}

pub fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).expect("hex"))
        .collect()
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn handle(v: &serde_json::Value) -> Option<Handle> {
    let s = v.as_str()?;
    u32::from_str_radix(s.trim_start_matches("0x"), 16)
        .ok()
        .map(Handle)
}

/// {"top": [...], "poly": {"<abs offset>": [...]}} (extract_corpus.flags_json) -> Presence
pub fn presence(v: &serde_json::Value) -> Presence {
    let mut p = Presence::none();
    for i in v["top"].as_array().into_iter().flatten() {
        p.set(i.as_u64().expect("flag") as u32);
    }
    if let Some(m) = v["poly"].as_object() {
        for (k, list) in m {
            let set: BitSet = list
                .as_array()
                .into_iter()
                .flatten()
                .map(|i| i.as_u64().expect("flag") as u32)
                .collect();
            p.poly.insert(k.parse().expect("offset"), set);
        }
    }
    p
}

pub fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

pub fn corpus_dir() -> PathBuf {
    crate_dir().join("..").join("..").join("corpus").join("ws")
}

fn open(path: &Path) -> Box<dyn Read> {
    let f = std::fs::File::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    if path.extension().is_some_and(|e| e == "gz") {
        Box::new(flate2::read::GzDecoder::new(f))
    } else {
        Box::new(f)
    }
}

/// Every JSON line of a (gzip) JSONL file.
pub fn json_lines(path: &Path) -> impl Iterator<Item = serde_json::Value> {
    BufReader::new(open(path))
        .lines()
        .map(|l| serde_json::from_str(&l.expect("line")).expect("json"))
}

/// A whole (gzip) JSON document.
pub fn json_doc(path: &Path) -> serde_json::Value {
    let mut s = String::new();
    open(path).read_to_string(&mut s).expect("read");
    serde_json::from_str(&s).expect("json")
}

/// The first path where two JSON values differ, for failure messages.
pub fn first_diff(a: &serde_json::Value, b: &serde_json::Value, path: &str) -> Option<String> {
    use serde_json::Value as J;
    match (a, b) {
        (J::Object(x), J::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                match (x.get(k), y.get(k)) {
                    (Some(p), Some(q)) => {
                        if let Some(d) = first_diff(p, q, &format!("{path}.{k}")) {
                            return Some(d);
                        }
                    }
                    (p, q) => return Some(format!("{path}.{k}: {p:?} vs {q:?}")),
                }
            }
            None
        }
        (J::Array(x), J::Array(y)) if x.len() == y.len() => x
            .iter()
            .zip(y)
            .enumerate()
            .find_map(|(i, (p, q))| first_diff(p, q, &format!("{path}[{i}]"))),
        _ if a == b => None,
        _ => Some(format!("{path}: {a} vs {b}")),
    }
}

/// The Python's view of a real: CPython widens an f32 to a double through the FPU, which QUIETS a signalling NaN (sets
/// mantissa bit 22), so ws_codec.to_value reports 0x7F93.. as 0x7FD3... frontier-codec keeps the image's bits. Applied to
/// the Rust side of a value comparison (NOTES_W2: deviations).
pub fn python_reals(v: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value as J;
    match v {
        J::Object(m) if m.len() == 1 && m.contains_key("f32") => {
            let s = m["f32"].as_str().unwrap_or_default();
            let bits = u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or(0);
            let quiet = if bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
                bits | 0x0040_0000
            } else {
                bits
            };
            serde_json::json!({ "f32": format!("0x{quiet:08X}") })
        }
        J::Object(m) => J::Object(
            m.iter()
                .map(|(k, x)| (k.clone(), python_reals(x)))
                .collect(),
        ),
        J::Array(a) => J::Array(a.iter().map(python_reals).collect()),
        other => other.clone(),
    }
}

/// Outcome of one corpus record (extract_corpus.py format) checked against the Python's decode.
pub struct RecordCheck {
    /// "req 503", "rsp 206", "push", "obj 0x80801803"
    pub key: String,
    pub count: u64,
    /// Python decoded it (and so must Rust); false = both must refuse.
    pub py_ok: bool,
    /// None = Rust agrees in everything; Some(why) = a difference.
    pub mismatch: Option<String>,
    /// encode(decode(bytes)) == bytes on the Rust side.
    pub reencode_equal: Option<bool>,
}

fn same_image(
    py: &serde_json::Value,
    img: &frontier_codec::Image,
    bits_used: usize,
) -> Option<String> {
    if hex(&img.bytes) != py["image"].as_str().unwrap_or_default() {
        return Some("image differs".into());
    }
    if img.presence != presence(&py["flags"]) {
        return Some("presence differs".into());
    }
    if bits_used as u64 != py["bits_used"].as_u64().unwrap_or(u64::MAX) {
        return Some(format!("bits used {bits_used} vs {}", py["bits_used"]));
    }
    None
}

pub fn check_record(rec: &serde_json::Value) -> RecordCheck {
    use frontier_codec::{parse_queuez_update, queuez_update, BitReader};
    let s = schema();
    let kind = rec["kind"].as_str().unwrap_or_default();
    let data = unhex(rec["hex"].as_str().unwrap_or_default());
    let py = &rec["py"];
    let py_ok = py["ok"].as_bool().unwrap_or(false);
    let count = rec["count"].as_u64().unwrap_or(1);
    let h = handle(&rec["handle"]);
    let mut out = RecordCheck {
        key: String::new(),
        count,
        py_ok,
        mismatch: None,
        reencode_equal: None,
    };
    match kind {
        "push" => {
            out.key = "push (0x7B queuez update)".into();
            match parse_queuez_update(&data) {
                Ok(f) => {
                    let n: usize = f.iter().map(|x| x.objects.len()).sum();
                    if !py_ok || n as u64 != py["objects"].as_u64().unwrap_or(0) {
                        out.mismatch =
                            Some(format!("{n} objects vs the Python's {}", py["objects"]));
                    }
                    out.reencode_equal = Some(queuez_update(&f).ok().as_deref() == Some(&data[..]));
                }
                Err(e) => {
                    if py_ok {
                        out.mismatch = Some(format!("Rust refused: {e}"));
                    }
                }
            }
        }
        "req" | "rsp" => {
            out.key = format!("{kind} {}", rec["number"]);
            let Some(h) = h else {
                out.key += " (no definition)";
                return out;
            };
            match s.decode_message(&data, |_| Ok(h)) {
                Ok(m) => {
                    if !py_ok {
                        out.mismatch = Some(format!(
                            "Rust decoded what the Python refused ({})",
                            py["error"]
                        ));
                        return out;
                    }
                    out.mismatch = same_image(py, &m.image, m.bits_used)
                        .or_else(|| {
                            (hex(&m.attachment) != py["attachment"].as_str().unwrap_or_default())
                                .then(|| "attachment differs".into())
                        })
                        .or_else(|| match s.message_value(&m) {
                            Ok(v) => {
                                let j = python_reals(&v.to_canonical_json());
                                (j != py["value"]).then(|| {
                                    format!(
                                        "value differs at {:?}",
                                        first_diff(&j, &py["value"], "")
                                    )
                                })
                            }
                            Err(e) => Some(format!("value: {e}")),
                        });
                    let again = s.encode_message(m.number, h, &m.image, &m.attachment);
                    out.reencode_equal = Some(again.as_deref().ok() == Some(&data[..]));
                    if out.reencode_equal != py["reencode_equal"].as_bool()
                        && out.mismatch.is_none()
                    {
                        out.mismatch = Some(format!(
                            "re-encode equal {:?} vs the Python's {}",
                            out.reencode_equal, py["reencode_equal"]
                        ));
                    }
                }
                Err(e) => {
                    if py_ok {
                        out.mismatch = Some(format!("Rust refused: {e}"));
                    }
                }
            }
        }
        "obj" => {
            out.key = format!(
                "obj {}",
                rec["handle"].as_str().unwrap_or("(unknown type id)")
            );
            let Some(h) = h.filter(|_| !data.is_empty()) else {
                return out;
            };
            let mut r = BitReader::new(&data);
            match s.decode_image(h, &mut r) {
                Ok(img) => {
                    if !py_ok {
                        out.mismatch = Some(format!(
                            "Rust decoded what the Python refused ({})",
                            py["error"]
                        ));
                        return out;
                    }
                    out.mismatch =
                        same_image(py, &img, r.pos()).or_else(|| match s.image_to_value(h, &img) {
                            Ok(v) => {
                                let j = python_reals(&v.to_canonical_json());
                                (j != py["value"]).then(|| {
                                    format!(
                                        "value differs at {:?}",
                                        first_diff(&j, &py["value"], "")
                                    )
                                })
                            }
                            Err(e) => Some(format!("value: {e}")),
                        });
                    out.reencode_equal =
                        Some(s.encode_image_bytes(h, &img).ok().as_deref() == Some(&data[..]));
                    if out.reencode_equal != py["reencode_equal"].as_bool()
                        && out.mismatch.is_none()
                    {
                        out.mismatch = Some(format!(
                            "re-encode equal {:?} vs the Python's {}",
                            out.reencode_equal, py["reencode_equal"]
                        ));
                    }
                }
                Err(e) => {
                    if py_ok {
                        out.mismatch = Some(format!("Rust refused: {e}"));
                    }
                }
            }
        }
        other => out.key = format!("unknown kind {other}"),
    }
    out
}
