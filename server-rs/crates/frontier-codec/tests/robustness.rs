//! Malformed input is an error, never a panic: truncated messages, random bytes under every catalog / named definition,
//! junk values, short images.

mod common;

use common::*;
use frontier_codec::{BitReader, BitWriter, Handle, Image, Presence, Value};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

fn handles() -> Vec<Handle> {
    let s = schema();
    let mut v: Vec<Handle> = s
        .catalog()
        .iter()
        .flat_map(|r| [r.request, r.response])
        .flatten()
        .collect();
    v.extend(s.named_all().map(|(_, h)| h));
    v.sort();
    v.dedup();
    v
}

#[test]
fn truncated_messages_are_errors() {
    let s = schema();
    let mut n = 0;
    for rec in json_lines(&crate_dir().join("tests/data/ws_vectors_py.jsonl.gz")) {
        let Some(h) = handle(&rec["handle"]) else {
            continue;
        };
        let data = unhex(rec["hex"].as_str().unwrap());
        let is_msg = rec["kind"] != "obj";
        for cut in 0..data.len() {
            let r = if is_msg {
                s.decode_message(&data[..cut], |_| Ok(h)).map(|_| ())
            } else {
                s.decode_image(h, &mut BitReader::new(&data[..cut]))
                    .map(|_| ())
            };
            // a cut inside the zero padding can still decode; anything earlier must not
            if cut + 1 < data.len() {
                assert!(
                    r.is_err(),
                    "{h}: a body cut to {cut} of {} bytes decoded",
                    data.len()
                );
            }
            n += 1;
        }
    }
    assert!(n > 10_000);
}

#[test]
fn random_bytes_never_panic() {
    let s = schema();
    let mut rng = Rng(0x41375);
    let (mut ok, mut err) = (0, 0);
    for h in handles() {
        for len in [0usize, 1, 2, 3, 7, 16, 64, 300, 3000] {
            for _ in 0..8 {
                let data = rng.bytes(len);
                match s.decode_image(h, &mut BitReader::new(&data)) {
                    Ok(img) => {
                        ok += 1;
                        // what decodes also converts and re-encodes without panicking
                        let _ = s.image_to_value(h, &img).map(|v| s.value_to_image(h, &v));
                        let _ = s.encode_image_bytes(h, &img);
                    }
                    Err(_) => err += 1,
                }
                let _ = s.decode_partial(h, &data);
                let _ = s.decode_message(&data, |_| Ok(h));
                let _ = s.decode_request(&data);
                let _ = s.decode_response(&data);
                let _ = frontier_codec::parse_queuez_update(&data);
            }
        }
    }
    assert!(ok > 0 && err > 0, "{ok} decoded, {err} refused");
}

#[test]
fn random_definitions_from_input_handles() {
    // a polymorphic member names its body's definition in the input: any 32-bit value must be handled
    let s = schema();
    let h = Handle(0x80800D06); // kind 37: one polymorphic member
    let mut rng = Rng(7);
    for _ in 0..20_000 {
        let mut w = BitWriter::new();
        w.write_bit(true);
        w.write(rng.next() & 0xFFFF_FFFF, 32).unwrap();
        let mut data = w.finish();
        let n = (rng.next() % 64) as usize;
        data.extend(rng.bytes(n));
        let _ = s.decode_image(h, &mut BitReader::new(&data));
    }
}

#[test]
fn junk_values_and_short_images_are_errors() {
    let s = schema();
    let membership = s.named("ah.membership").unwrap();
    assert!(s.value_to_image(membership, &Value::Int(3)).is_err());
    assert!(
        s.value_to_image(membership, &Value::st([(1, Value::Int(0))]))
            .is_err(),
        "no member at +1"
    );
    assert!(
        s.value_to_image(membership, &Value::st([(0, Value::empty())]))
            .is_err(),
        "a struct for an integer"
    );
    assert!(
        s.value_to_image(Handle(0x1234), &Value::empty()).is_err(),
        "unknown handle"
    );
    let short = Image {
        bytes: vec![0; 3],
        presence: Presence::all(),
    };
    assert!(s
        .encode_image(membership, &short, &mut BitWriter::new())
        .is_err());
    let mut img = Image::zeroed(3);
    assert!(s
        .decode_into(membership, &mut BitReader::new(&[0xFF; 64]), &mut img)
        .is_err());
    // a value that does not fit its wire width (status code: 4 bits, bias 1 -> -1..14)
    let code_only = frontier_codec::CODE_ONLY;
    assert!(s
        .value_to_image(code_only, &Value::st([(0, Value::Int(15))]))
        .and_then(|i| s.encode_image_bytes(code_only, &i))
        .is_err());
    assert!(s
        .value_to_image(code_only, &Value::st([(0, Value::Int(14))]))
        .and_then(|i| s.encode_image_bytes(code_only, &i))
        .is_ok());
}
