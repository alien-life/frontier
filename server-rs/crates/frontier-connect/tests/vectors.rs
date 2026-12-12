//! The transcripts of the 1.00 client's own code (destiny_re/server/tests/{bap,lobby}_vectors.json, made by
//! server/research/run_bap_code.py and run_lobby_code.py in a CPU emulator; copied to tests/fixtures): the server frames that
//! code accepted must come out of this crate byte for byte (selftest.py `bap_vectors`, `dw_lobby_vectors`).

use frontier_connect::bap::crypto::{EnvelopeKeys, GcmSession, Side};
use frontier_connect::bap::signin::{
    LinkOutput, ReplySource, SignInClient, SignInConfig, SignInServer, SignonRegistry,
};
use frontier_connect::bap::{BapDecoder, Decoded};
use frontier_connect::lobby::directory::MatchDirectory;
use frontier_connect::lobby::ps3::{derive_keys, LobbyPs3Link, Ps3Config, Ps3Output};
use frontier_connect::{hex, unhex, FixedEntropy};
use serde_json::Value;

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn h(v: &Value) -> Vec<u8> {
    unhex(v.as_str().unwrap()).unwrap()
}

fn arr<const N: usize>(v: &Value) -> [u8; N] {
    h(v).try_into().unwrap()
}

fn bap_keys(v: &Value) -> (EnvelopeKeys, Vec<u8>) {
    let ticket = v["signon_message"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["field"] == 2)
        .unwrap()["value"]
        .as_array()
        .unwrap()
        .clone();
    let get = |n: u64| ticket.iter().find(|f| f["field"] == n).unwrap()["hex"].clone();
    (
        EnvelopeKeys {
            aes_key: arr(&get(2)),
            hmac_key: arr(&get(3)),
        },
        h(&get(4)),
    )
}

/// selftest.py `bap_vectors`: replay the client's frames; every s2c frame must equal the one its code accepted.
#[test]
fn bap_vectors_server_frames_byte_for_byte() {
    let v = fixture("bap_vectors.json");
    let (keys, token) = bap_keys(&v);
    let mut reg = SignonRegistry::new();
    reg.put(token.clone(), keys);
    let s = &v["settings"];
    let cfg = SignInConfig {
        gcm_key: Some(arr(&s["gcm_key_hex"])),
        gcm_nonce: Some(arr(&s["gcm_nonce_hex"])),
        envelope_iv: Some(arr(&s["envelope_iv_hex"])),
        ..SignInConfig::default()
    };
    let mut server = SignInServer::new(cfg);
    let mut entropy = FixedEntropy::new(0);
    let mut dec = BapDecoder::new();
    let mut sent: Vec<Vec<u8>> = Vec::new();
    let mut expected: Vec<Vec<u8>> = Vec::new();
    let mut ws_payload = None;
    let mut record = None;
    for step in v["exchange"].as_array().unwrap() {
        let (dir, data) = (step[0].as_str().unwrap(), h(&step[1]));
        if dir == "s2c" {
            expected.push(data);
            continue;
        }
        for d in dec.push_frames(&data) {
            let Decoded::Frame(f) = d else {
                panic!("desync")
            };
            for out in server.on_frame(&f, &reg, &mut entropy, 0.0) {
                match out {
                    LinkOutput::Send(b) => sent.push(b),
                    LinkOutput::Message(m) => {
                        if m.header.msg == 0x0A {
                            ws_payload = Some(m.payload.clone());
                        }
                        // the vectors' server answers nothing else (the gateway leaves 0x0A unanswered)
                        let r = server.respond(&m, &[], ReplySource::Unanswered, 0.0);
                        assert!(!r.iter().any(|o| matches!(o, LinkOutput::Send(_))));
                    }
                    LinkOutput::Note(n)
                        if n.name == "bap_message" && n.get("msg") == Some(&Value::from(0x12E)) =>
                    {
                        record = n.get("address_record").cloned();
                    }
                    _ => {}
                }
            }
        }
    }
    assert_eq!(sent.len(), expected.len(), "number of server frames");
    for (i, (a, b)) in sent.iter().zip(&expected).enumerate() {
        assert_eq!(
            hex(a),
            hex(b),
            "server frame {i} differs from the one the client's code accepted"
        );
    }
    assert_eq!(hex(&ws_payload.unwrap()), v["ws_payload"].as_str().unwrap());
    assert_eq!(record.unwrap(), v["address_record"]);
    assert!(server.established());
}

/// The client side reproduces the client's own c2s frames of the transcript (same keys, ids from 0).
#[test]
fn bap_vectors_client_side_matches_the_client() {
    let v = fixture("bap_vectors.json");
    let (keys, token) = bap_keys(&v);
    let ex: Vec<(String, Vec<u8>)> = v["exchange"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s[0].as_str().unwrap().to_string(), h(&s[1])))
        .collect();
    let mut client = SignInClient::new(keys, token, 1);
    assert_eq!(hex(&client.hello()), hex(&ex[0].1));
    // the hello reply keys the client
    let mut dec = BapDecoder::new();
    let Decoded::Frame(f) = dec.push_frames(&ex[1].1).remove(0) else {
        panic!()
    };
    client.on_frame(&f).unwrap();
    assert!(client.signed_in());
    // then the client's encrypted frames: decrypt each with a server-side session to get its inner message, re-seal it on
    // the client: the bytes must be the transcript's
    let s = &v["settings"];
    let mut server_view = GcmSession::new(
        Side::Server,
        arr(&s["gcm_key_hex"]),
        arr(&s["gcm_nonce_hex"]),
    );
    for (dir, data) in &ex[2..] {
        let Decoded::Frame(f) = dec.push_frames(data).remove(0) else {
            panic!()
        };
        if dir == "c2s" {
            let inner = server_view.open(&f.payload).unwrap();
            let msg = u16::from_be_bytes([inner[0], inner[1]]);
            let id = u32::from_be_bytes([inner[2], inner[3], inner[4], inner[5]]);
            assert_eq!(id, client.next_id());
            let (_, frame) = client.send(msg, &inner[6..]).unwrap();
            assert_eq!(hex(&frame), hex(data));
        } else {
            let _ = server_view.seal(&[0; 8]); // keep the server's send nonce in step
            client.on_frame(&f).unwrap();
        }
    }
}

/// selftest.py `dw_lobby_vectors`: header_ack, auth_done and the reply record the client's code accepted, byte for byte; the
/// client's record decrypts with the session key taken from the echoed server_ticket.
#[test]
fn lobby_vectors_byte_for_byte() {
    let v = fixture("lobby_vectors.json");
    let s = &v["settings"];
    let cfg = Ps3Config {
        server_nonce: Some(h(&s["server_nonce_hex"])),
        connection_id: s["connection_id"].as_u64().unwrap(),
        iv: Some(arr(&s["iv_hex"])),
        ..Ps3Config::default()
    };
    let mut dir = MatchDirectory::new();
    let mut e = FixedEntropy::new(0);
    let mut link = LobbyPs3Link::new("t1", None);
    let sends = |out: Vec<Ps3Output>| -> Vec<Vec<u8>> {
        out.into_iter()
            .filter_map(|o| {
                if let Ps3Output::Send(b) = o {
                    Some(b)
                } else {
                    None
                }
            })
            .collect()
    };
    let notes = |out: &[Ps3Output], name: &str| -> Vec<frontier_connect::Note> {
        out.iter()
            .filter_map(|o| {
                if let Ps3Output::Note(n) = o {
                    (n.name == name).then(|| n.clone())
                } else {
                    None
                }
            })
            .collect()
    };
    let ack = sends(link.feed(&h(&v["hello"]), &cfg, &mut dir, &mut e, 0.0));
    assert_eq!(hex(&ack[0]), v["server_header_ack"].as_str().unwrap());
    let out = link.feed(&h(&v["client_auth"]), &cfg, &mut dir, &mut e, 0.0);
    let auth = notes(&out, "dw_lobby_client_auth");
    assert_eq!(auth[0].get("client_response_ok"), Some(&Value::Bool(true)));
    assert!(
        auth[0].get("session_key").is_none(),
        "no key material without log_keys"
    );
    assert_eq!(hex(&sends(out)[0]), v["server_auth_done"].as_str().unwrap());
    // the derived keys: run_lobby_code.py's keys_sha1 = SHA1 over the six keys sorted by name
    let k = link.keys().unwrap().clone();
    use sha1::{Digest, Sha1};
    let mut d = Sha1::new();
    for part in [
        &k.aes_c2s[..],
        &k.aes_s2c,
        &k.client_response,
        &k.mac_c2s,
        &k.mac_s2c,
        &k.server_response,
    ] {
        d.update(part);
    }
    assert_eq!(hex(&d.finalize()), v["keys_sha1"].as_str().unwrap());
    let direct = derive_keys(
        &h(&v["hello"]),
        &h(&v["server_header_ack"]),
        &h(&v["client_auth"]),
        &h(&v["session_key"]),
    );
    assert_eq!(
        direct, k,
        "the session key in the echoed ticket is the transcript's"
    );
    let out = link.feed(&h(&v["client_record"]), &cfg, &mut dir, &mut e, 0.0);
    let rec = notes(&out, "dw_lobby_record");
    assert_eq!(
        rec[0].get("payload").unwrap()["hex"],
        v["client_record_payload"]
    );
    assert_eq!(
        (rec[0].get("mac_ok"), rec[0].get("counter_ok")),
        (Some(&Value::Bool(true)), Some(&Value::Bool(true)))
    );
    assert_eq!(
        hex(&sends(out)[0]),
        v["server_reply_record"].as_str().unwrap()
    );
}
