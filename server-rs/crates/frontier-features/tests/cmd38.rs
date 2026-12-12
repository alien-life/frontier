//! Gate cause 3 (X3-1): type-38 actor command entries in row values ({"kind", "condition", "command", "wait"} at actor Auth
//! 0x80800868 +0x90, sandbox forms carrier_b7 / carrier_b7_drop / carrier_b7_depart). The row goes through the real
//! placement path (form section -> placement_rows -> resolve_row), its value through rows::codec_value (= what the host adapter
//! hands the encoder) and frontier-codec; the bits must equal the Python's (fixtures/cmd38_reference.json, made by
//! fixtures/dump_cmd38_reference.py from activityhost._subst + worldserver.codec()).

use std::collections::BTreeMap;

use frontier_codec::{BitWriter, Handle, Schema};
use frontier_features::rows::{
    as_command, codec_value, resolve_row, subst, to_record, Facts, RowCtx,
};
use frontier_features::sandbox::{form_section, placement_rows, SectionSource};
use frontier_features::{ContentStore, SlotList};
use frontier_instance::{Record, RowBody};
use serde_json::Value;

const ACTOR_AUTH: u32 = 0x8080_0868;

fn reference() -> Vec<Value> {
    let p = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/cmd38_reference.json"
    );
    serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
}

fn encode(r: &Record) -> String {
    let schema = Schema::embedded().unwrap();
    let mut w = BitWriter::new();
    schema
        .encode_value(Handle(ACTOR_AUTH), &codec_value(r), &mut w)
        .unwrap();
    w.finish().iter().map(|b| format!("{b:02x}")).collect()
}

fn facts() -> Facts {
    let mut f = Facts::default();
    f.set("time", 1234);
    f
}

#[test]
fn command_entries_encode_as_the_python() {
    let refs = reference();
    assert_eq!(refs.len(), 4);
    for r in &refs {
        let v = to_record(&subst(&r["value"], &facts()).unwrap()).unwrap();
        // the command list's entries are command values, not offset structs
        let list = match &v {
            Record::Struct(m) => &m[&0x90],
            _ => panic!(),
        };
        let entries = match list {
            Record::Struct(m) => match &m[&8] {
                Record::Struct(c) => match &c[&8] {
                    Record::List(l) => l.clone(),
                    _ => panic!(),
                },
                _ => panic!(),
            },
            _ => panic!(),
        };
        assert!(entries
            .iter()
            .all(|e| e.as_ref().and_then(as_command).is_some()));
        assert_eq!(encode(&v), r["hex"].as_str().unwrap(), "{}", r["name"]);
    }
}

#[test]
fn carrier_forms_resolve_through_the_placement_path() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let name = "destiny_re/play/sandbox_patrol.json";
    let Ok(bytes) = std::fs::read(root.join(name)) else {
        eprintln!("skipped: {name} not here");
        return;
    };
    let mut st = ContentStore::new();
    st.add_sandbox(name, &bytes, None).unwrap();
    let sd = st.sandbox(name).unwrap();
    let refs = reference();
    let f = facts();
    let empty = SlotList::default();
    let ctx = RowCtx {
        slots: &empty,
        facts: &f,
        lifetime_flag: 0,
        marker_sub: 0,
        images: None,
        marker_kind: None,
    };
    for form in ["carrier_b7", "carrier_b7_drop", "carrier_b7_depart"] {
        let section = form_section(&sd.doc, form, "cosmo_patrols_1", 7).unwrap();
        let mut rng = frontier_features::rng::Rng::new(1);
        let p = placement_rows(
            &sd,
            0,
            "cosmo_patrols_1",
            7,
            &[],
            &BTreeMap::new(),
            SectionSource::Given(&section),
            &mut rng,
        );
        let actor: Vec<_> = p
            .rows
            .iter()
            .map(|e| resolve_row(e, &ctx).unwrap())
            .filter(|r| r.auth == ACTOR_AUTH)
            .collect();
        assert_eq!(actor.len(), 1, "{form}");
        let RowBody::Value(v) = &actor[0].body else {
            panic!("{form}: no body")
        };
        let want = refs.iter().find(|r| r["name"] == form).unwrap();
        assert_eq!(encode(v), want["hex"].as_str().unwrap(), "{form}");
    }
}

#[test]
fn a_command_entry_without_kind_is_an_offset_struct_error() {
    // only an object whose keys are the command keywords (and has "kind") is a command entry
    let v: Value = serde_json::json!({"kind": 3, "other": 1});
    assert!(to_record(&v).unwrap_err().contains("is not an offset"));
    let v: Value = serde_json::json!({"kind": 300});
    assert!(to_record(&v).unwrap_err().contains("out of range"));
}
