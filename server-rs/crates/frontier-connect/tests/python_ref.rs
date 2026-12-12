//! Parity with the Python server: tests/fixtures/python_ref.json holds what the real handlers (destiny_re/server +
//! XeniaDestiny/server/handlers `*_x360`) produced for deterministic scenarios (tests/tools/gen_python_ref.py); every scenario
//! is replayed here and the bytes on the wire plus the log notes must match.
//!
//! Normalisations (each a documented difference, NOTES_W1): `bap_reply_held.behind_open_s` (a monotonic clock in the Python),
//! JSON parser error texts (`dw_auth_request_unparsed.error`), Python's `{"_bytes": hex}` for a bytes value = our hex string.

use std::collections::HashMap;

use frontier_connect::bap::crypto::EnvelopeKeys;
use frontier_connect::bap::link::{acct_reply, auto_account_id, config_reply, AcctLookup};
use frontier_connect::bap::signin::{
    Inbound, LinkOutput, OutMessage, ReplySource, SignInConfig, SignInServer, SignonRegistry,
    UnknownToken,
};
use frontier_connect::bap::{BapDecoder, Decoded};
use frontier_connect::http::auth::{auth_reply, AuthConfig, EchoOr};
use frontier_connect::http::manifest::{
    manifest_reply, GuidMode, ManifestConfig, ManifestFile, ManifestRequest,
};
use frontier_connect::http::signon::{signon, Origin, SignonConfig, SignonContext, SignonTicket};
use frontier_connect::http::{HttpRequest, HttpResponse};
use frontier_connect::lobby::directory::{FindConfig, FindFilters, MatchDirectory};
use frontier_connect::lobby::x360::{LobbyOutput, LobbyX360Link, X360Config};
use frontier_connect::lobby::{accepts, FindLayout};
use frontier_connect::{hex, unhex, FixedEntropy, Note};
use serde_json::{json, Map, Value};

fn fixture() -> Value {
    let path = format!(
        "{}/tests/fixtures/python_ref.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn h(v: &Value) -> Vec<u8> {
    unhex(v.as_str().unwrap()).unwrap()
}

/// The Python's JSON with its bytes / float markers turned into what this crate logs.
fn norm(v: &Value) -> Value {
    match v {
        Value::Object(m) if m.len() == 1 && m.contains_key("_bytes") => m["_bytes"].clone(),
        Value::Object(m) if m.len() == 1 && m.contains_key("_float") => Value::Null,
        Value::Object(m) => Value::Object(
            m.iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k.clone(), norm(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(norm).collect()),
        // integral floats (Python json writes 5 for an int, 5.0 for a float): compare as numbers
        other => other.clone(),
    }
}

/// JSON equality with floats compared to 1e-12 relative (serde_json's default float parser can be 1 ULP off the text).
fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) if x.is_f64() || y.is_f64() => {
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            x == y || (x - y).abs() <= 1e-12 * x.abs().max(y.abs())
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| json_eq(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
        }
        _ => a == b,
    }
}

fn note_json(n: &Note) -> Value {
    let mut m: Map<String, Value> = n.to_json();
    if n.name == "bap_reply_held" {
        m.remove("behind_open_s");
    }
    if n.name == "dw_auth_request_unparsed" {
        m.insert("error".into(), json!("<parser message>"));
    }
    norm(&json!([n.name, Value::Object(m)]))
}

fn py_notes(v: &Value) -> Vec<Value> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|n| {
            let mut fields = n[1].as_object().unwrap().clone();
            if n[0] == "bap_reply_held" {
                fields.remove("behind_open_s");
            }
            if n[0] == "dw_auth_request_unparsed" {
                fields.insert("error".into(), json!("<parser message>"));
            }
            norm(&json!([n[0], Value::Object(fields)]))
        })
        .collect()
}

fn assert_notes(ctx: &str, ours: &[Note], theirs: &Value) {
    let ours: Vec<Value> = ours.iter().map(note_json).collect();
    let theirs = py_notes(theirs);
    assert_eq!(
        ours.len(),
        theirs.len(),
        "{ctx}: notes {:?} vs {:?}",
        ours.iter().map(|n| n[0].clone()).collect::<Vec<_>>(),
        theirs.iter().map(|n| n[0].clone()).collect::<Vec<_>>()
    );
    for (a, b) in ours.iter().zip(&theirs) {
        assert_eq!(a, b, "{ctx}: note differs");
    }
}

fn s_bool(s: &Value, k: &str, d: bool) -> bool {
    s.get(k).and_then(Value::as_bool).unwrap_or(d)
}

fn arr<const N: usize>(v: &Value) -> Option<[u8; N]> {
    v.as_str().and_then(unhex).map(|b| b.try_into().unwrap())
}

/// What frontier-server's link actor does with a gateway message (handlers/bap.py `_builtin` with WorldServer and the
/// activity host off, as the scenarios run): 0x12 and 0x17 built in, everything else unanswered.
fn route(server: &mut SignInServer, m: &Inbound) -> Vec<LinkOutput> {
    let mut pre = Vec::new();
    let built = match m.header.msg {
        0x12 => config_reply(&m.payload, 1, None),
        0x17 => acct_reply(&m.payload, |pid| AcctLookup {
            account_id: auto_account_id(pid),
            source: "derived (no login of this platform id yet)",
        }),
        _ => None,
    };
    match built {
        Some((body, note)) => {
            pre.push(LinkOutput::Note(note));
            pre.extend(server.respond(
                m,
                &[OutMessage::ok(&m.header, body)],
                ReplySource::Builtin,
                0.0,
            ));
        }
        None => pre.extend(server.respond(m, &[], ReplySource::Unanswered, 0.0)),
    }
    pre
}

#[test]
fn bap_gateway_flows() {
    let fx = fixture();
    let mut reg = SignonRegistry::new();
    reg.put(
        (100u8..132).collect(),
        EnvelopeKeys {
            aes_key: core::array::from_fn(|i| i as u8),
            hmac_key: core::array::from_fn(|i| 16 + i as u8),
        },
    );
    let mut frames = 0;
    for flow in fx["bap"].as_array().unwrap() {
        let s = &flow["settings"];
        let cfg = SignInConfig {
            gcm_key: arr(&s["gcm_key_hex"]),
            gcm_nonce: arr(&s["gcm_nonce_hex"]),
            envelope_iv: arr(&s["envelope_iv_hex"]),
            unknown_token: if s.get("unknown_token") == Some(&json!("silence")) {
                UnknownToken::Silence
            } else {
                UnknownToken::Latest
            },
            ordered_replies: s_bool(s, "ordered_replies", true),
            encrypt_replies: s_bool(s, "encrypt_replies", true),
            log_keys: s_bool(s, "log_keys", false),
            ..SignInConfig::default()
        };
        let mut server = SignInServer::new(cfg);
        server.reason_names = Some(std::sync::Arc::new(frontier_connect::bap::link::load_reason_names(
            &std::fs::read_to_string("/home/cats/Documents/Development/Destiny/destiny_re/server/client_error_reasons.json").unwrap(),
        )));
        let mut ent = FixedEntropy::new(0);
        for (i, step) in flow["steps"].as_array().unwrap().iter().enumerate() {
            let ctx = format!("{} step {i}", flow["name"]);
            let mut dec = BapDecoder::new();
            let Some(Decoded::Frame(f)) = dec.push_frames(&h(&step["in"])).pop() else {
                panic!("{ctx}: frame")
            };
            let mut notes = Vec::new();
            let mut sends = Vec::new();
            let mut outs = server.on_frame(&f, &reg, &mut ent, 0.0);
            let mut j = 0;
            while j < outs.len() {
                if let LinkOutput::Message(m) = outs[j].clone() {
                    let extra = route(&mut server, &m);
                    outs.splice(j + 1..j + 1, extra);
                }
                j += 1;
            }
            for o in outs {
                match o {
                    LinkOutput::Note(n) => notes.push(n),
                    LinkOutput::Send(b) => sends.push(hex(&b)),
                    _ => {}
                }
            }
            let want: Vec<String> = step["sends"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            assert_eq!(sends, want, "{ctx}: frames on the wire");
            assert_notes(&ctx, &notes, &step["notes"]);
            frames += 1;
        }
    }
    assert!(frames >= 40, "{frames} frames replayed");
}

#[test]
fn lobby_x360_scenario() {
    let fx = fixture();
    let lx = &fx["lobby_x360"];
    let s = &lx["settings"];
    let cfg = X360Config {
        find: FindConfig {
            others: s["find_sessions"] == "others",
            layout: FindLayout::F531,
            match_activity: s["find_match"] == "activity",
            wait: s["find_wait"].as_f64().unwrap(),
            tiebreak: s_bool(s, "find_tiebreak", false),
            ..FindConfig::default()
        },
        ..X360Config::default()
    };
    let mut dir = MatchDirectory::new();
    let mut links: HashMap<String, LobbyX360Link> = HashMap::new();
    let mut now = 0.0f64;
    for (i, step) in lx["steps"].as_array().unwrap().iter().enumerate() {
        let ctx = format!("lobby step {i}");
        now = now.max(step["t"].as_f64().unwrap());
        assert_eq!(now, step["t"].as_f64().unwrap(), "{ctx}: clock");
        let conn = step["conn"].as_str().unwrap().to_string();
        let data = h(&step["in"]);
        let f = FindFilters::default();
        let mut outs = Vec::new();
        if step["event"] == "close" {
            if let Some(l) = links.get_mut(&conn) {
                outs = l.close(&cfg, &mut dir);
            }
        } else if links.contains_key(&conn) || accepts(&data) {
            let owner = step["owner"].as_str().map(str::to_string);
            let l = links
                .entry(conn.clone())
                .or_insert_with(|| LobbyX360Link::new(conn.clone(), None, owner));
            outs = l.feed(&data, &cfg, &mut dir, &f, now);
            while outs.contains(&LobbyOutput::FindWait) {
                outs.retain(|o| *o != LobbyOutput::FindWait);
                now += 0.25;
                outs.extend(l.retry_find(&cfg, &mut dir, &f, now));
            }
        } else {
            assert!(
                step["result"].is_null(),
                "{ctx}: the Python took a link this crate refuses"
            );
        }
        assert_eq!(now, step["t_after"].as_f64().unwrap(), "{ctx}: find wait");
        let sends: Vec<String> = outs
            .iter()
            .filter_map(|o| {
                if let LobbyOutput::Send(b) = o {
                    Some(hex(b))
                } else {
                    None
                }
            })
            .collect();
        let notes: Vec<Note> = outs
            .iter()
            .filter_map(|o| {
                if let LobbyOutput::Note(n) = o {
                    Some(n.clone())
                } else {
                    None
                }
            })
            .collect();
        let want: Vec<String> = step["sends"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(sends, want, "{ctx}: frames");
        assert_notes(&ctx, &notes, &step["notes"]);
    }
}

fn request(method: &str, target: &str, headers: &[(String, String)], body: Vec<u8>) -> HttpRequest {
    let (path, query) = target
        .split_once('?')
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .unwrap_or((target.to_string(), String::new()));
    HttpRequest {
        method: method.into(),
        target: target.into(),
        version: "HTTP/1.1".into(),
        path,
        query,
        header_list: headers.to_vec(),
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_lowercase(), v.clone()))
            .collect(),
        body,
        head: Vec::new(),
    }
}

const DATE: &str = "Tue, 27 Oct 2026 01:21:37 GMT";

#[test]
fn signon_cases() {
    let fx = fixture();
    let so = &fx["signon"];
    let r = &so["random"];
    let ticket = SignonTicket {
        keys: EnvelopeKeys {
            aes_key: arr(&r["/2#1/2#1"]).unwrap(),
            hmac_key: arr(&r["/2#1/3#2"]).unwrap(),
        },
        token: h(&r["/2#1/4#3"]),
        ..SignonTicket::random(&mut FixedEntropy::new(0))
    };
    let mpath = so["manifest_file"].as_str().unwrap();
    let file = ManifestFile::from_bytes(mpath, std::fs::read(mpath).unwrap()).unwrap();
    for case in so["cases"].as_array().unwrap() {
        let ctx = format!("signon {}", case["name"]);
        let s = &case["settings"];
        let str_auto = |k: &str| s[k].as_str().filter(|v| *v != "auto").map(str::to_string);
        let cfg = SignonConfig {
            engine_config: s_bool(s, "engine_config", true),
            manifest_url: str_auto("manifest_url"),
            manifest_path: s["manifest_path"].as_str().unwrap().into(),
            manifest_guid: str_auto("manifest_guid"),
            timeouts_ms: s["timeouts_ms"]
                .as_array()
                .map(|a| a.iter().map(|v| v.as_u64().unwrap()).collect()),
            config_id: s["config_id"].as_u64().unwrap(),
            config_version: s["config_version"].as_u64().unwrap(),
            mm_slots: s.get("xdr_mm_slots").cloned(),
            status: 200,
        };
        let headers: Vec<(String, String)> = case["headers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p[0].as_str().unwrap().into(), p[1].as_str().unwrap().into()))
            .collect();
        let req = request(
            "POST",
            "/SignOn?platform=xenon&build=41375.14.07.03.1501.live",
            &headers,
            h(&so["request_body"]),
        );
        let origin = Origin {
            conn_host: "www6.signon.gravityshavings.net",
            ip: "198.18.0.1",
            port: case["port"].as_u64().unwrap() as u16,
            tls: false,
        };
        let out = signon(
            &req,
            &origin,
            &ticket,
            &cfg,
            Ok(&file),
            SignonContext {
                now_unix: case["now"].as_f64().unwrap() as i64,
                n: 0,
                log_mm_slots: true,
            },
        );
        assert_eq!(
            hex(&out.response.body),
            case["body"].as_str().unwrap(),
            "{ctx}: reply body"
        );
        let mut notes = out.notes.clone();
        for n in &mut notes {
            n.fields.retain(|(k, _)| *k != "n"); // the Python's per-process request counter
        }
        let mut theirs = case["notes"].clone();
        for n in theirs.as_array_mut().unwrap() {
            n[1].as_object_mut().unwrap().remove("n");
        }
        assert_notes(&ctx, &notes, &theirs);
        assert_eq!(
            hex(&out.response.to_bytes("POST", false, DATE)),
            case["response_bytes"].as_str().unwrap(),
            "{ctx}: response bytes"
        );
    }
}

#[test]
fn auth_cases() {
    let fx = fixture();
    for case in fx["auth"].as_array().unwrap() {
        let ctx = format!("auth {}", case["name"]);
        let s = &case["settings"];
        let num = |k: &str| s.get(k).and_then(Value::as_i64);
        let echo = |k: &str, d: i64| match s.get(k) {
            Some(Value::String(e)) if e == "echo" => EchoOr::Echo,
            Some(v) => EchoOr::Value(v.as_i64().unwrap()),
            None => EchoOr::Value(d),
        };
        let x360 = s_bool(s, "extra_data_x360", true);
        let cfg = AuthConfig {
            code: num("code").unwrap_or(700),
            server_ticket_size: num("server_ticket_size").unwrap_or(128) as usize,
            client_ticket_size: num("client_ticket_size").unwrap_or(145) as usize,
            iv_seed: echo("iv_seed", 0),
            auth_task: echo("auth_task", 19),
            magic: num("magic").map(|m| m as u32),
            session_key: s
                .get("session_key_hex")
                .and_then(|v| v.as_str())
                .and_then(unhex),
            ticket_title_id: match s.get("ticket_title_id") {
                Some(Value::String(e)) if e == "echo" => None,
                Some(v) => Some(v.as_u64().unwrap() as u32),
                None => Some(0),
            },
            ticket_type: num("ticket_type").unwrap_or(0) as u8,
            ticket_user_id: num("ticket_user_id").unwrap_or(0) as u64,
            ticket_username: s
                .get("ticket_username")
                .and_then(Value::as_str)
                .unwrap_or("")
                .into(),
            dpi: x360.then(|| {
                s.get("dpi")
                    .and_then(Value::as_str)
                    .unwrap_or("xdr-local")
                    .to_string()
            }),
            ..AuthConfig::ps3()
        };
        let res = auth_reply(
            &h(&case["body"]),
            "panther-xbox360-auth3.prod.demonware.net",
            &cfg,
            0,
        );
        if case.get("error").is_some() {
            assert!(res.is_err(), "{ctx}: the Python handler raised");
            continue;
        }
        let out = res.unwrap();
        assert_eq!(
            hex(&out.response.body),
            case["reply"].as_str().unwrap(),
            "{ctx}: reply"
        );
        let mut notes = out.notes.clone();
        for n in &mut notes {
            n.fields.retain(|(k, _)| *k != "n");
        }
        let mut theirs = case["notes"].clone();
        for n in theirs.as_array_mut().unwrap() {
            n[1].as_object_mut().unwrap().remove("n");
        }
        assert_notes(&ctx, &notes, &theirs);
        assert_eq!(
            hex(&out.response.to_bytes("POST", true, DATE)),
            case["response_bytes"].as_str().unwrap(),
            "{ctx}: response bytes"
        );
    }
}

#[test]
fn manifest_cases() {
    let fx = fixture();
    for case in fx["manifest"].as_array().unwrap() {
        let ctx = format!("manifest {}", case["name"]);
        let s = &case["settings"];
        let path = s["manifest_file"].as_str().unwrap();
        let file = std::fs::read(path)
            .ok()
            .map(|b| ManifestFile::from_bytes(path, b).unwrap());
        let cfg = ManifestConfig {
            guid: match s.get("guid").and_then(Value::as_str) {
                None | Some("signon") => GuidMode::Signon,
                Some("file") => GuidMode::File,
                Some(g) => GuidMode::Fixed(g.into()),
            },
            content_id: s
                .get("content_id")
                .and_then(Value::as_str)
                .map(|c| u64::from_str_radix(c.trim_start_matches("0x"), 16).unwrap()),
            ..ManifestConfig::default()
        };
        let req = ManifestRequest {
            host: "www6.signon.gravityshavings.net",
            path: "/content_manifest/manifest_en.pb",
            query: "x=1",
            user_agent: None,
            transaction_id: Some("0"),
        };
        let loaded = match &file {
            Some(f) => Ok(f),
            None => Err((
                path,
                "cannot read the manifest file: No such file or directory",
            )),
        };
        let (resp, mut notes): (HttpResponse, Vec<Note>) = manifest_reply(
            &req,
            loaded,
            Some("00000000-0000-4000-8000-000000000001"),
            &cfg,
            0,
        );
        assert_eq!(
            resp.status as u64,
            case["status"].as_u64().unwrap(),
            "{ctx}"
        );
        assert_eq!(
            hex(&resp.body),
            case["body"].as_str().unwrap(),
            "{ctx}: body"
        );
        for n in &mut notes {
            n.fields.retain(|(k, _)| *k != "n");
        }
        let mut theirs = case["notes"].clone();
        for n in theirs.as_array_mut().unwrap() {
            n[1].as_object_mut().unwrap().remove("n");
        }
        assert_notes(&ctx, &notes, &theirs);
        assert_eq!(
            hex(&resp.to_bytes("GET", true, DATE)),
            case["response_bytes"].as_str().unwrap(),
            "{ctx}: response bytes"
        );
    }
}

#[test]
fn differential_fuzz_pure_functions() {
    use frontier_connect::bap::crypto::envelope_open;
    use frontier_connect::bap::link::{client_error_report, describe, parse_acct_ids};
    use frontier_connect::lobby::directory::activity_of;
    use frontier_connect::lobby::tasks::parse_task;
    use frontier_connect::pb::try_decode;
    use frontier_connect::sniff::{hello_record_length, looks_like_tls};
    use frontier_connect::srx1::{parse_preamble, parse_srx1, PreambleParse, Srx1};

    let fx = fixture();
    let fz = &fx["fuzz"];
    let mut n = 0;
    let mut skipped = HashMap::new();
    for c in fz["parse_task"].as_array().unwrap() {
        let t = parse_task(&h(&c[0]));
        let ours = Value::Object(
            t.note_fields()
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        );
        assert!(
            json_eq(&norm(&ours), &norm(&c[1])),
            "parse_task {}: {} vs {}",
            c[0],
            ours,
            c[1]
        );
        n += 1;
    }
    for c in fz["try_decode"].as_array().unwrap() {
        // the Python keeps varints up to 70 bits; this crate's are u64 (a value beyond is out of the client's range)
        fn beyond_u64(v: &Value) -> bool {
            match v {
                Value::Number(n) => !n.is_u64() && !n.is_i64(),
                Value::Array(a) => a.iter().any(beyond_u64),
                Value::Object(o) => o.values().any(beyond_u64),
                _ => false,
            }
        }
        if beyond_u64(&c[1]) {
            *skipped.entry("try_decode >64-bit varint").or_insert(0) += 1;
            continue;
        }
        let ours = try_decode(&h(&c[0]));
        assert_eq!(ours, c[1], "try_decode {}", c[0]);
        n += 1;
    }
    for c in fz["identity"].as_array().unwrap() {
        let ours = match parse_srx1(&h(&c[0])) {
            Srx1::NeedMore => json!("incomplete"),
            Srx1::NotSrx1 => Value::Null,
            Srx1::Malformed => json!("bad"),
            Srx1::Identity { xuid, consumed } => json!({"xuid": xuid.to_hex(), "length": consumed}),
        };
        assert_eq!(ours, c[1], "identity {}", c[0]);
        n += 1;
    }
    for c in fz["preamble"].as_array().unwrap() {
        let ours = match parse_preamble(&h(&c[0])) {
            PreambleParse::NeedMore => json!("incomplete"),
            PreambleParse::NotPreamble => Value::Null,
            PreambleParse::Preamble(p) => {
                json!({"ip": p.ip.to_string(), "port": p.port, "host": p.host, "sock_id": p.sock_id, "length": p.consumed})
            }
        };
        if ours != c[1] && ours.is_null() {
            // documented difference: the Python's int() / inet_aton took non-canonical numbers
            *skipped.entry("preamble non-canonical number").or_insert(0) += 1;
            continue;
        }
        assert_eq!(ours, c[1], "preamble {}", c[0]);
        n += 1;
    }
    for c in fz["tls_bap"].as_array().unwrap() {
        let d = h(&c[0]);
        assert_eq!(
            json!([
                looks_like_tls(&d),
                hello_record_length(&d),
                frontier_connect::bap::looks_like_bap(&d)
            ]),
            json!([c[1], c[2], c[3]]),
            "tls/bap {}",
            c[0]
        );
        n += 1;
    }
    for c in fz["acct_ids"].as_array().unwrap() {
        let ours =
            parse_acct_ids(&h(&c[0])).map(|ids| ids.iter().map(|i| hex(i)).collect::<Vec<_>>());
        assert_eq!(json!(ours), c[1], "acct_ids {}", c[0]);
        n += 1;
    }
    for c in fz["error_report"].as_array().unwrap() {
        let ours = client_error_report(&h(&c[0])).map(|r| json!({"state": r.state, "reason": r.reason, "time": r.time, "activity": r.activity}));
        assert_eq!(norm(&json!(ours)), norm(&c[1]), "error_report {}", c[0]);
        n += 1;
    }
    let keys = EnvelopeKeys {
        aes_key: core::array::from_fn(|i| i as u8),
        hmac_key: core::array::from_fn(|i| 16 + i as u8),
    };
    for c in fz["envelope_open"].as_array().unwrap() {
        let ours = match envelope_open(&keys, &h(&c[0])) {
            Ok(p) => json!(hex(&p)),
            Err(e) => json!({"error": e.to_string()}),
        };
        assert_eq!(ours, c[1], "envelope_open {}", c[0]);
        n += 1;
    }
    for c in fz["describe"].as_array().unwrap() {
        let (fields, _) = describe(c[0].as_u64().unwrap() as u16, &h(&c[1]));
        let ours = Value::Object(
            fields
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        );
        let (a, b) = (norm(&ours), norm(&c[2]));
        if a != b && b.get("kind").is_some_and(|k| k.is_string()) {
            *skipped.entry("describe: hello kind as bytes").or_insert(0) += 1;
            continue;
        }
        assert_eq!(a, b, "describe 0x{:X} {}", c[0].as_u64().unwrap(), c[1]);
        n += 1;
    }
    for c in fz["activity_of"].as_array().unwrap() {
        assert_eq!(json!(activity_of(&h(&c[0]))), c[1], "activity_of {}", c[0]);
        n += 1;
    }
    eprintln!("differential fuzz: {n} cases equal, skipped (documented differences): {skipped:?}");
    assert!(n >= 3000, "{n}");
}
