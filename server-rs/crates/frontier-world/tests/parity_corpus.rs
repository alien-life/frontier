//! Request -> reply differential on real client requests (the ws corpus, git-ignored): tools/gen_corpus_diff.py ran the
//! Python worldserver.Engine on every unique corpus request per message number after a common prelude; the same inputs
//! drive frontier_world::Session here. Ignored by default (needs server-rs/corpus/ws/v4_differential.json.gz):
//!     server-rs/tools/capped.sh cargo test -p frontier-world --test parity_corpus -- --ignored --nocapture

mod common;

use std::collections::BTreeMap;

use common::*;

#[test]
#[ignore]
fn corpus_requests_answer_as_the_python() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../corpus/ws/v4_differential.json.gz"
    );
    if !std::path::Path::new(path).exists() {
        eprintln!("no {path}: run tools/gen_corpus_diff.py");
        return;
    }
    let mut counts = BTreeMap::new();
    let mut diffs = Vec::new();
    for v in read_gz(path) {
        diffs.extend(run(&v, &mut counts));
    }
    for (k, (ok, n)) in &counts {
        eprintln!("{k:>24}: {ok}/{n}");
    }
    for d in diffs.iter().take(6) {
        eprintln!("DIFF {}\n", &d[..d.len().min(1500)]);
    }
    assert!(diffs.is_empty(), "{} differences", diffs.len());
}
