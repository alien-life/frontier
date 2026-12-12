//! The config loader against make_rules.py on the real layer files (read-only): every `XeniaDestiny/server/composed/*.txt`
//! and `server/settings_*.txt` composed over destiny_re/server/rules.json + rules_patch_x360.json.
//!
//! Without `FRONTIER_PARITY_DIR` the test only checks that the files compose. With it (a directory holding make_rules.py's
//! output `<name>.json` per settings file and `<name>.err` where it refused, made by the command in notes/NOTES_W4.md W4-3),
//! the composed rule lists must be equal JSON, and Rust must refuse exactly the files Python refused.

use std::path::{Path, PathBuf};

use frontier_shell::config::{compose, read_json, RuleSet};

fn xenia() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

#[test]
fn composed_layers_match_make_rules() {
    let x = xenia();
    let base_path = x.join("../destiny_re/server/rules.json");
    let patch_path = x.join("server/rules_patch_x360.json");
    if !base_path.exists() || !patch_path.exists() {
        eprintln!("skipped: no rules files at {}", base_path.display());
        return;
    }
    let base = read_json(&base_path).unwrap();
    let patch = read_json(&patch_path).unwrap();
    // server/composed/ is git-ignored (made by play_x360.sh): a fresh checkout has none
    let Ok(composed) = std::fs::read_dir(x.join("server/composed")) else {
        eprintln!("skipped: no composed layers at {} (git-ignored; run play_x360.sh --dry-run to make them)", x.join("server/composed").display());
        return;
    };
    let mut files: Vec<PathBuf> = composed.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    files.extend(
        std::fs::read_dir(x.join("server"))
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("settings_"))
                    && p.extension().is_some_and(|e| e == "txt")
            }),
    );
    files.sort();
    let parity = std::env::var_os("FRONTIER_PARITY_DIR").map(PathBuf::from);
    let (mut ok, mut refused, mut compared) = (0, 0, 0);
    for f in &files {
        let name = f.file_stem().unwrap().to_string_lossy().into_owned();
        if let Some(d) = &parity {
            // other sessions compose layer files all the time: compare only the files the Python snapshot saw
            if !d.join(format!("{name}.json")).exists() && !d.join(format!("{name}.err")).exists() {
                continue;
            }
        }
        let Ok(text) = std::fs::read_to_string(f) else {
            continue;
        };
        let out = compose(base.clone(), &patch, &[(f.display().to_string(), text)]);
        let expected = parity.as_ref().map(|d| d.join(format!("{name}.json")));
        match out {
            Ok(doc) => {
                ok += 1;
                RuleSet::from_doc(&doc, None, &serde_json::Map::new()).unwrap();
                if let Some(exp) = expected {
                    assert!(exp.exists(), "{name}: Rust composed, make_rules.py refused");
                    let py = read_json(&exp).unwrap();
                    assert_eq!(doc["rules"], py["rules"], "{name}: rules differ");
                    assert_eq!(
                        doc["_xenia_overlay"]["settings_lines"],
                        py["_xenia_overlay"]["settings_lines"]
                    );
                    compared += 1;
                }
            }
            Err(e) => {
                refused += 1;
                if let Some(exp) = expected {
                    assert!(
                        !exp.exists(),
                        "{name}: make_rules.py composed, Rust refused: {e}"
                    );
                }
            }
        }
    }
    eprintln!(
        "composed {ok}, refused {refused}, compared with make_rules.py {compared} (of {} files)",
        files.len()
    );
    assert!(ok > 0);
}
