//! WorldServer parity: destiny_re/server/tests/ws_vectors.json (tests/data/ws_vectors_py.jsonl.gz, with the Python's
//! decode) and the corpus of the pulled server logs (corpus/ws/ws_corpus.jsonl.gz, tools/extract_corpus.py; skipped when
//! absent). For every message: Rust decodes exactly what the Python decodes (image, presence flags, value, attachment,
//! bits used), refuses what it refuses, and encode(decode(bytes)) == bytes.

mod common;

use std::collections::BTreeMap;

use common::*;

#[derive(Default)]
struct Row {
    unique: u64,
    seen: u64,
    py_refused: u64,
    reencoded_equal: u64,
}

fn run(path: &std::path::Path) -> (BTreeMap<String, Row>, Vec<String>) {
    let mut rows: BTreeMap<String, Row> = BTreeMap::new();
    let mut bad = Vec::new();
    for rec in json_lines(path) {
        let c = check_record(&rec);
        let row = rows.entry(c.key.clone()).or_default();
        row.unique += 1;
        row.seen += c.count;
        row.py_refused += (!c.py_ok) as u64;
        row.reencoded_equal += (c.reencode_equal == Some(true)) as u64;
        if let Some(m) = c.mismatch {
            bad.push(format!(
                "{}: {m} ({}...)",
                c.key,
                &rec["hex"].as_str().unwrap_or_default()
                    [..rec["hex"].as_str().unwrap_or_default().len().min(40)]
            ));
        }
    }
    (rows, bad)
}

fn print(title: &str, rows: &BTreeMap<String, Row>) {
    eprintln!(
        "{title}\n  {:<40} {:>8} {:>9} {:>11} {:>10}",
        "message", "unique", "seen", "py refused", "re-enc =="
    );
    for (k, r) in rows {
        eprintln!(
            "  {k:<40} {:>8} {:>9} {:>11} {:>10}",
            r.unique, r.seen, r.py_refused, r.reencoded_equal
        );
    }
}

#[test]
fn ws_vectors_json() {
    let (rows, bad) = run(&crate_dir().join("tests/data/ws_vectors_py.jsonl.gz"));
    print("ws_vectors.json", &rows);
    assert!(bad.is_empty(), "{bad:#?}");
    let total: u64 = rows.values().map(|r| r.unique).sum();
    let equal: u64 = rows.values().map(|r| r.reencoded_equal).sum();
    assert_eq!(
        (total, equal),
        (41, 41),
        "every request, reply, push and object re-encodes to its bytes"
    );
}

/// About 60 s in release, 4 min in debug: run with `cargo test -p frontier-codec --release --test parity_ws -- --ignored`.
#[test]
#[ignore = "the prod-log corpus (git-ignored, ~200k messages): --release -- --ignored"]
fn prod_log_corpus() {
    let path = corpus_dir().join("ws_corpus.jsonl.gz");
    if !path.exists() {
        eprintln!(
            "skipped: {} not present (tools/extract_corpus.py)",
            path.display()
        );
        return;
    }
    let (rows, bad) = run(&path);
    print("pulled server logs", &rows);
    assert!(
        bad.is_empty(),
        "{} mismatches: {:#?}",
        bad.len(),
        &bad[..bad.len().min(20)]
    );
}
