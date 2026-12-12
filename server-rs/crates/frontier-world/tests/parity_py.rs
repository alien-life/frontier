//! State-transition parity with the Python WorldServer: tests/data/py_vectors.json.gz holds scenarios (sequences of
//! WorldServer inputs on one or more sessions) and what worldserver.Engine answered to each, plus the state file after the
//! last step (tools/gen_vectors.py, tools/py_ref.py). Here the same inputs drive frontier_world::Session; every Out (BAP
//! type, id, status, payload bytes) and the final state document must be equal.

mod common;

use std::collections::BTreeMap;

use common::*;

/// Scenarios whose differences are known and listed in NOTES_V4 (the characters with items: items.refresh_extras and the
/// catalog content are not ported yet); they are counted and printed, not failed.
const KNOWN_GAPS: &[&str] = &[];

#[test]
fn python_reference_scenarios() {
    let mut counts = BTreeMap::new();
    let mut all = Vec::new();
    let mut gaps = Vec::new();
    let only = std::env::var("PARITY_ONLY").ok();
    for v in vectors() {
        if only
            .as_deref()
            .is_some_and(|o| v["name"].as_str() != Some(o))
        {
            continue;
        }
        let d = run(&v, &mut counts);
        if KNOWN_GAPS.contains(&v["name"].as_str().unwrap_or("")) {
            gaps.extend(d);
        } else {
            all.extend(d);
        }
    }
    for (k, (ok, n)) in &counts {
        eprintln!("{k:>24}: {ok}/{n}");
    }
    eprintln!("known gaps (reported, not failed): {}", gaps.len());
    for d in gaps.iter().take(2) {
        eprintln!("GAP {}\n", &d[..d.len().min(600)]);
    }
    for d in all.iter().take(12) {
        eprintln!("DIFF {d}\n");
    }
    assert!(all.is_empty(), "{} differences", all.len());
}
