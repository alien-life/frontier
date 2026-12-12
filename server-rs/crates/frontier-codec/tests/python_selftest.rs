//! The fixed vectors of ws_codec._selftest and ah_ref._selftest, and the schema's coverage.

use frontier_codec::{BitReader, BitWriter, FieldKind, Handle, Presence, Schema, Value};

fn schema() -> &'static Schema {
    Schema::embedded().expect("embedded schema loads")
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn st(pairs: &[(u32, Value)]) -> Value {
    Value::st(pairs.iter().cloned())
}

#[test]
fn schema_header_and_coverage() {
    let s = schema();
    assert_eq!(
        s.header().eboot_sha256,
        "e14e1cedaf85a10ef08a3d4b86d86ff942f222cd27fde9a68d612947169846c6"
    );
    assert_eq!(
        s.len(),
        4418,
        "every definition with a bit-pack field list + the VEC3 patch definition"
    );
    assert_eq!(s.catalog().len(), 66);
    // every handle the Python codecs name resolves
    for (name, h) in s.named_all() {
        assert!(s.try_get(h).is_some(), "{name} {h} missing");
    }
    assert_eq!(s.poly_header().unwrap(), Handle(0x80800046));
    assert_eq!(s.catalog().request(503), Some(Handle(0x80801726)));
    assert_eq!(s.catalog().response(503), Some(Handle(0x80801825)));
}

#[test]
fn login_503_vector() {
    // ws_codec._selftest: the two messages of the login, by hand
    let s = schema();
    let v = st(&[
        (0, st(&[(0, 0.into()), (4, 0.into())])),
        (8, Value::Int(0x1122334455667788)),
        (0x10, 7.into()),
        (0x14, 9.into()),
        (0x18, Value::empty()),
    ]);
    let body = s
        .encode_message_value(503, Handle(0x80801825), &v, &[])
        .unwrap();
    assert_eq!(
        hex(&body),
        format!("01f7{}000", "18000000011223344556677880000000700000009")
    );
    let m = s.decode_message(&body, |_| Ok(Handle(0x80801825))).unwrap();
    assert_eq!(m.number, 503);
    assert_eq!(m.bits_used, 187);
    assert!(m.attachment.is_empty());
    assert_eq!(
        s.message_value(&m).unwrap().get(8),
        Some(&Value::Int(0x1122334455667788))
    );
    let req = s
        .encode_message_value(
            206,
            Handle(0x80801774),
            &st(&[(0, 3.into()), (8, Value::Int(0x0102030405060708))]),
            &[],
        )
        .unwrap();
    assert_eq!(hex(&req), "00ce401020304050607080");
}

#[test]
fn ah_world_globals_and_kind21_delta() {
    let s = schema();
    // ah_ref: world_globals_state is 33 bits (5 bytes): bool + 100.0
    let mut w = BitWriter::new();
    s.encode_value(
        Handle(0x80800DC1),
        &st(&[(0, st(&[(0, 1.into()), (4, Value::Real(100.0))]))]),
        &mut w,
    )
    .unwrap();
    assert_eq!(hex(&w.finish()), "a164000000");
    // kind 21 is a delta: presence bit, then "+0 changed, byte +0 = 7"
    let body = unhex("ee0000");
    let mut r = BitReader::new(&body);
    assert!(r.read_bit().unwrap());
    let img = s.decode_image(Handle(0x80800C56), &mut r).unwrap();
    assert_eq!(img.presence, Presence::from_flags([0, 1]));
    assert_eq!(
        s.image_to_value(Handle(0x80800C56), &img).unwrap(),
        st(&[(0, st(&[(0, 7.into())]))])
    );
    let mut w = BitWriter::new();
    w.write_bit(true);
    s.encode_value(
        Handle(0x80800C56),
        &st(&[(0, st(&[(0, 7.into())]))]),
        &mut w,
    )
    .unwrap();
    assert_eq!(w.finish(), body);
}

#[test]
fn kind37_polymorphic() {
    let s = schema();
    let h = Handle(0x80800D06);
    let v = st(&[(
        0,
        Value::Poly {
            definition: Some(Handle(0x80802F50)),
            body: Some(Box::new(st(&[(4, 5.into()), (8, 3.into())]))),
        },
    )]);
    let mut w = BitWriter::new();
    s.encode_value(h, &v, &mut w).unwrap();
    let beat = w.finish();
    let mut r = BitReader::new(&beat);
    assert_eq!(r.read(33).unwrap(), (1 << 32) | 0x80802F50);
    let back = s.decode_value(h, &mut BitReader::new(&beat)).unwrap();
    let body = match back.get(0) {
        Some(Value::Poly {
            definition: Some(d),
            body: Some(b),
        }) => {
            assert_eq!(*d, Handle(0x80802F50));
            b.clone()
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(body.get(4), Some(&Value::Int(5)));
    assert_eq!(body.get(8), Some(&Value::Int(3)));
    // kind 37 without a body is the single bit 0
    let mut w = BitWriter::new();
    s.encode_value(h, &Value::empty(), &mut w).unwrap();
    let empty = w.finish();
    assert_eq!(empty, vec![0]);
    assert_eq!(
        s.decode_value(h, &mut BitReader::new(&empty)).unwrap(),
        st(&[(
            0,
            Value::Poly {
                definition: None,
                body: None
            }
        )])
    );
}

#[test]
fn every_definition_round_trips_zero_and_full_images() {
    // A zeroed image with every presence flag on encodes and decodes back for every definition whose members the codec
    // implements (unimplemented member types are an error, never a panic).
    let s = schema();
    let (mut ok, mut unsupported) = (0, 0);
    for d in s.definitions() {
        let mut img = frontier_codec::Image::zeroed(d.size as usize);
        img.presence = Presence::all();
        // polymorphic members: an empty one is NO_HANDLE
        for f in &d.fields {
            if f.kind == FieldKind::Polymorphic {
                img.bytes[f.offset as usize..f.offset as usize + 4].copy_from_slice(&[0xFF; 4]);
            }
        }
        let mut w = BitWriter::new();
        match s.encode_image(d.handle, &img, &mut w) {
            Ok(()) => {
                let bytes = w.finish();
                let back = s.decode_image(d.handle, &mut BitReader::new(&bytes));
                assert!(back.is_ok(), "{}: {:?}", d.handle, back);
                ok += 1;
            }
            Err(_) => unsupported += 1,
        }
    }
    assert_eq!(
        (ok, unsupported),
        (2677, 1741),
        "{ok} ok, {unsupported} not encodable"
    );
}

#[test]
fn catalog_and_named_definitions_are_encodable() {
    // Every definition a message or a Python constant names encodes (zero image, all flags) - except the ones listed,
    // whose member types neither the Python nor the client's network walker implement here.
    let s = schema();
    let mut handles: Vec<(String, Handle)> =
        s.named_all().map(|(n, h)| (n.to_string(), h)).collect();
    for r in s.catalog().iter() {
        for (k, h) in [("request", r.request), ("response", r.response)] {
            if let Some(h) = h {
                handles.push((format!("ws.{}.{k}", r.number), h));
            }
        }
    }
    let mut bad = Vec::new();
    for (name, h) in handles {
        let d = s.get(h).unwrap();
        let mut img = frontier_codec::Image::zeroed(d.size as usize);
        img.presence = Presence::all();
        for f in &d.fields {
            if f.kind == FieldKind::Polymorphic {
                img.bytes[f.offset as usize..f.offset as usize + 4].copy_from_slice(&[0xFF; 4]);
            }
        }
        if let Err(e) = s.encode_image(h, &img, &mut BitWriter::new()) {
            bad.push(format!("{name} {h}: {e}"));
        }
    }
    // type 13 (sub_273D2C) is not implemented in ws_codec either: the incident payload is read raw (ah_ref.incident_loot_nonce),
    // and the player objective's timer block (+0xC / +0x10) is an optional member the Python never sends.
    assert_eq!(
        bad,
        vec!["ah.incident_payload 0x80803021: member type 13 (field +0x20 of 0x808009C2) is not implemented".to_string(),
        ]
    );
}
