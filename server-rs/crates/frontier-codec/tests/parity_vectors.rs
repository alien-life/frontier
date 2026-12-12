//! Parity with the Python reference on random struct images (tools/gen_vectors.py):
//! * tests/data/client_vectors.json.gz: the exact images run_ws_client_code.py fed the CLIENT's own encoder / decoder in
//!   Unicorn (checks A, B, D; 12/12 ok in its .out). Rust == the reference there => Rust == the client on those cases.
//! * corpus/ws/random_vectors.jsonl.gz (git-ignored; regenerate with `gen_vectors.py --all`): every definition the
//!   reference can encode, 4 random images each. Skipped when absent.

mod common;

use common::*;
use frontier_codec::{BitReader, BitWriter, Image, Presence};

#[derive(Default, Debug)]
struct Tally {
    cases: usize,
    failures: Vec<String>,
}

fn check_case(rec: &serde_json::Value, t: &mut Tally) {
    let s = schema();
    let h = handle(&rec["handle"]).expect("handle");
    t.cases += 1;
    let mut fail = |what: &str| t.failures.push(format!("{} {h}: {what}", rec["check"]));
    let image = Image {
        bytes: unhex(rec["image"].as_str().unwrap()),
        presence: presence(&rec["flags"]),
    };

    // encode with every flag on (the client's send) and with the image's flags
    let mut w = BitWriter::new();
    match s.encode_raw(h, &image.bytes, &Presence::all(), &mut w) {
        Ok(()) => {
            if w.bit_len() as u64 != rec["nbits_all"].as_u64().unwrap()
                || hex(&w.to_bytes()) != rec["bits_all"].as_str().unwrap()
            {
                fail("encode (all flags) differs");
            }
        }
        Err(e) => fail(&format!("encode (all flags): {e}")),
    }
    let mut w = BitWriter::new();
    match s.encode_image(h, &image, &mut w) {
        Ok(()) => {
            if w.bit_len() as u64 != rec["nbits"].as_u64().unwrap()
                || hex(&w.to_bytes()) != rec["bits"].as_str().unwrap()
            {
                fail("encode (flags) differs");
            }
        }
        Err(e) => fail(&format!("encode (flags): {e}")),
    }
    // decode the reference's bits back to the image and its flags
    let bits = unhex(rec["bits"].as_str().unwrap());
    let mut r = BitReader::new(&bits);
    match s.decode_image(h, &mut r) {
        Ok(img) => {
            if img.bytes != image.bytes {
                fail("decoded image differs");
            }
            if img.presence != image.presence {
                fail("decoded flags differ");
            }
            if r.pos() as u64 != rec["nbits"].as_u64().unwrap() {
                fail("decode consumed a different number of bits");
            }
        }
        Err(e) => fail(&format!("decode: {e}")),
    }
    // value view
    match s.image_to_value(h, &image) {
        Ok(v) => {
            if python_reals(&v.to_canonical_json()) != rec["value"] {
                fail(&format!(
                    "value differs: {:?}",
                    first_diff(&python_reals(&v.to_canonical_json()), &rec["value"], "")
                ));
            }
            match s.value_to_image(h, &v) {
                Ok(back) if back == image => {}
                Ok(_) => fail("value -> image differs"),
                Err(e) => fail(&format!("value -> image: {e}")),
            }
        }
        Err(e) => fail(&format!("to_value: {e}")),
    }
}

#[test]
fn client_executed_vectors() {
    let doc = json_doc(&crate_dir().join("tests/data/client_vectors.json.gz"));
    let mut t = Tally::default();
    for rec in doc.as_array().unwrap() {
        check_case(rec, &mut t);
    }
    assert!(
        t.failures.is_empty(),
        "{} of {} failed: {:#?}",
        t.failures.len(),
        t.cases,
        &t.failures[..t.failures.len().min(10)]
    );
    assert_eq!(
        t.cases, 360,
        "156 (A) + 156 (B) + 48 (D) as in run_ws_client_code.out"
    );
}

#[test]
fn random_vectors_all_definitions() {
    let path = corpus_dir().join("random_vectors.jsonl.gz");
    if !path.exists() {
        eprintln!(
            "skipped: {} not present (tools/gen_vectors.py --all)",
            path.display()
        );
        return;
    }
    let mut t = Tally::default();
    let mut not_encodable = 0;
    let mut defs = std::collections::BTreeSet::new();
    for rec in json_lines(&path) {
        if rec.get("error").is_some() {
            not_encodable += 1;
            continue;
        }
        defs.insert(rec["handle"].as_str().unwrap().to_string());
        check_case(&rec, &mut t);
    }
    eprintln!(
        "random vectors: {} cases over {} definitions, {} definitions the reference cannot encode",
        t.cases,
        defs.len(),
        not_encodable
    );
    assert!(
        t.failures.is_empty(),
        "{} of {} failed: {:#?}",
        t.failures.len(),
        t.cases,
        &t.failures[..t.failures.len().min(10)]
    );
}

#[test]
fn special_vectors_commands_poly_quantise() {
    let doc = json_doc(&crate_dir().join("tests/data/special_vectors.json.gz"));
    let mut t = Tally::default();
    for rec in doc["cases"].as_array().unwrap() {
        check_case(rec, &mut t);
    }
    assert!(t.failures.is_empty(), "{:#?}", t.failures);
    assert_eq!(t.cases, 32, "25 + 7 VEC3 (m5 marker patch) cases");
    let f = |v: &serde_json::Value| {
        f32::from_bits(
            u32::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap(),
        )
    };
    let mut n = 0;
    for q in doc["quantise"].as_array().unwrap() {
        let bits = q["bits"].as_u64().unwrap() as u32;
        let (x, lo, hi) = (f(&q["value"]), f(&q["lo"]), f(&q["hi"]));
        let got = frontier_codec::quantize_real(x, lo, hi, bits);
        match q["q"].as_u64() {
            Some(want) => assert_eq!(got, Ok(want), "quantise {q}"),
            None => assert!(
                got.is_err(),
                "quantise {q}: Python raised, Rust gave {got:?}"
            ),
        }
        let dq = frontier_codec::dequantize_real(q["r"].as_u64().unwrap(), lo, hi, bits).unwrap();
        assert_eq!(dq.to_bits(), f(&q["dq"]).to_bits(), "dequantise {q}");
        n += 1;
    }
    assert_eq!(n, 400);
}
