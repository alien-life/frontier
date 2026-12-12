//! The HTTP connect service against the Python: rule table + settings mapping + process state, over W1's functions.
//!
//! * `python_ref_cases`: frontier-connect's tests/fixtures/python_ref.json (the real signon_x360 / auth_x360 / manifest
//!   handlers on fixed scenarios): each case's settings go into a rule table as the rule's `settings`; the response bytes
//!   and the note names must equal the Python's.
//! * `corpus_replay`: every sign-on / auth / manifest / other request of the pulled server logs (server-rs/corpus/connect,
//!   git-ignored; skipped without it), one service per logged server process, the 360 world's composed rules: status,
//!   headers and body must equal the logged response.
//! * `over_http`: the same service behind the real listener (W1's HttpConn): sign-on, manifest, auth, a 404, a respond
//!   rule, an action rule; the sign-on's keys land in the shared SignonRegistry.

mod common;

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use frontier_connect::bap::crypto::EnvelopeKeys;
use frontier_connect::bap::Credentials;
use frontier_connect::http::signon::SignonTicket;
use frontier_connect::http::HttpRequest;
use frontier_connect::{hex, pb, unhex, FixedEntropy};
use frontier_shell::config::{self, Settings};
use frontier_shell::connect::ConnectHttp;
use frontier_shell::services::{HttpAction, HttpCtx};
use frontier_shell::wire::SignonRef;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

const ROOT: &str = "/home/cats/Documents/Development/Destiny";
const DATE: &str = "Tue, 27 Oct 2026 01:21:37 GMT";

fn fixture() -> Value {
    let p = format!(
        "{}/../frontier-connect/tests/fixtures/python_ref.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

/// Settings from a rules document written to `dir` (rule `settings` as given) plus extra server config.
fn settings_from_rules(dir: &Path, rules: Value, server: Value) -> Settings {
    let rf = dir.join("rules.json");
    std::fs::write(&rf, serde_json::to_vec(&rules).unwrap()).unwrap();
    let cf = dir.join("config.json");
    std::fs::write(&cf, serde_json::to_vec(&server).unwrap()).unwrap();
    let args: Vec<String> = [
        "--run-dir",
        &dir.display().to_string(),
        "--rules",
        &rf.display().to_string(),
        "--config",
        &cf.display().to_string(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    config::load(&args, &HashMap::new()).unwrap()
}

fn three_rules(signon: Value, manifest: Value, auth: Value) -> Value {
    json!({"rules": [
        {"name": "signon", "match": {"proto": "http", "path_regex": "(?i)/SignOn"}, "handler": "/x/handlers/signon_x360.py:handle", "settings": signon},
        {"name": "content-manifest", "match": {"proto": "http", "method": "GET", "path": "/content_manifest/*"}, "handler": "handlers/manifest.py:handle", "settings": manifest},
        {"name": "demonware-auth", "match": {"proto": "http", "path_regex": "(?i)/auth/"}, "handler": "/x/handlers/auth_x360.py:handle", "settings": auth},
    ]})
}

fn service(s: Settings) -> ConnectHttp {
    let (_tx, rx) = watch::channel(Arc::new(s));
    ConnectHttp::new(rx, SignonRef::default(), common_log())
}

fn common_log() -> frontier_shell::log::Logger {
    static LOG: std::sync::OnceLock<frontier_shell::log::Logger> = std::sync::OnceLock::new();
    LOG.get_or_init(new_log).clone()
}

fn new_log() -> frontier_shell::log::Logger {
    let d = common::run_dir("http-log");
    frontier_shell::log::Logger::open(
        &d.join("server.jsonl"),
        4096,
        frontier_shell::log::BlobPolicy {
            hex: false,
            limit: 1024,
        },
    )
    .unwrap()
}

fn request(method: &str, target: &str, headers: &[(String, String)], body: Vec<u8>) -> HttpRequest {
    let (path, query) = target
        .split_once('?')
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .unwrap_or((target.to_string(), String::new()));
    let mut hs: Vec<(String, String)> = Vec::new();
    for (k, v) in headers {
        let key = k.trim().to_lowercase();
        match hs.iter_mut().find(|(x, _)| *x == key) {
            Some(e) => e.1 = format!("{}, {v}", e.1),
            None => hs.push((key, v.clone())),
        }
    }
    HttpRequest {
        method: method.into(),
        target: target.into(),
        version: "HTTP/1.1".into(),
        path,
        query,
        header_list: headers.to_vec(),
        headers: hs,
        body,
        head: Vec::new(),
    }
}

fn ctx(host: &str, conn_host: &str, ip: &str, port: u16) -> HttpCtx {
    HttpCtx {
        conn: Arc::from("t00001"),
        tls: false,
        host: host.into(),
        conn_host: conn_host.into(),
        orig_ip: ip.into(),
        orig_port: port,
        identity: None,
    }
}

fn names(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|n| n[0].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn python_ref_cases() {
    let fx = fixture();
    let dir = common::run_dir("pyref");
    // sign-on: the fixture's random ticket fields; its manifest file named on the rule
    let so = &fx["signon"];
    let r = &so["random"];
    let arr = |v: &Value| -> [u8; 16] { unhex(v.as_str().unwrap()).unwrap().try_into().unwrap() };
    let ticket = SignonTicket {
        keys: EnvelopeKeys {
            aes_key: arr(&r["/2#1/2#1"]),
            hmac_key: arr(&r["/2#1/3#2"]),
        },
        token: unhex(r["/2#1/4#3"].as_str().unwrap()).unwrap(),
        ..SignonTicket::random(&mut FixedEntropy::new(0))
    };
    let mut n = 0;
    for case in so["cases"].as_array().unwrap() {
        let mut s = case["settings"].clone();
        s["manifest_file"] = so["manifest_file"].clone();
        let svc = service(settings_from_rules(
            &dir,
            three_rules(s, json!({}), json!({})),
            json!({}),
        ))
        .with_ticket(ticket.clone());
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
            unhex(so["request_body"].as_str().unwrap()).unwrap(),
        );
        let port = case["port"].as_u64().unwrap() as u16;
        let reply = svc.decide_at(
            &ctx(
                req.host(),
                "www6.signon.gravityshavings.net",
                "198.18.0.1",
                port,
            ),
            &req,
            case["now"].as_f64().unwrap() as i64,
        );
        let name = &case["name"];
        assert_eq!(reply.rule.as_deref(), Some("signon"), "{name}");
        assert_eq!(
            hex(&reply.resp.body),
            case["body"].as_str().unwrap(),
            "signon {name}: body"
        );
        assert_eq!(
            hex(&reply.resp.to_bytes("POST", false, DATE)),
            case["response_bytes"].as_str().unwrap(),
            "signon {name}"
        );
        let ours: Vec<&str> = reply.notes.iter().map(|n| n.name).collect();
        assert_eq!(ours, names(&case["notes"]), "signon {name}: notes");
        n += 1;
    }
    for case in fx["auth"].as_array().unwrap() {
        let svc = service(settings_from_rules(
            &dir,
            three_rules(json!({}), json!({}), case["settings"].clone()),
            json!({}),
        ));
        let req = request(
            "POST",
            "/auth/",
            &[(
                "Host".into(),
                "panther-xbox360-auth3.prod.demonware.net".into(),
            )],
            unhex(case["body"].as_str().unwrap()).unwrap(),
        );
        let reply = svc.decide_at(
            &ctx(
                "panther-xbox360-auth3.prod.demonware.net",
                "",
                "198.18.0.1",
                80,
            ),
            &req,
            0,
        );
        let name = &case["name"];
        if case.get("error").is_some() {
            // rules.py: the handler raised -> handler_error, no other rule -> the default 404
            assert_eq!(
                (reply.rule.clone(), reply.resp.status),
                (None, 404),
                "auth {name}"
            );
            n += 1;
            continue;
        }
        assert_eq!(
            hex(&reply.resp.to_bytes("POST", true, DATE)),
            case["response_bytes"].as_str().unwrap(),
            "auth {name}"
        );
        let ours: Vec<&str> = reply.notes.iter().map(|n| n.name).collect();
        assert_eq!(ours, names(&case["notes"]), "auth {name}: notes");
        n += 1;
    }
    for case in fx["manifest"].as_array().unwrap() {
        let svc = service(settings_from_rules(
            &dir,
            three_rules(json!({}), case["settings"].clone(), json!({})),
            json!({}),
        ));
        svc.remember_manifest("00000000-0000-4000-8000-000000000001", "http://x/y");
        let req = request(
            "GET",
            "/content_manifest/manifest_en.pb?x=1",
            &[("X-TransactionId".into(), "0".into())],
            Vec::new(),
        );
        let reply = svc.decide_at(
            &ctx("www6.signon.gravityshavings.net", "", "198.18.0.1", 80),
            &req,
            0,
        );
        let name = &case["name"];
        assert_eq!(
            reply.resp.status as u64,
            case["status"].as_u64().unwrap(),
            "manifest {name}"
        );
        assert_eq!(
            hex(&reply.resp.to_bytes("GET", true, DATE)),
            case["response_bytes"].as_str().unwrap(),
            "manifest {name}"
        );
        let ours: Vec<&str> = reply.notes.iter().map(|n| n.name).collect();
        assert_eq!(ours, names(&case["notes"]), "manifest {name}: notes");
        n += 1;
    }
    eprintln!("python_ref through ConnectHttp: {n} cases equal");
    assert!(n >= 18);
}

// ---- corpus -------------------------------------------------------------------------------------------------------------

fn corpus(name: &str) -> Option<impl Iterator<Item = Value>> {
    let path = format!(
        "{}/../../corpus/connect/{name}.jsonl.gz",
        env!("CARGO_MANIFEST_DIR")
    );
    let f = std::fs::File::open(path).ok()?;
    let r = BufReader::new(flate2::read::GzDecoder::new(f));
    Some(
        r.lines()
            .map_while(Result::ok)
            .filter_map(|l| serde_json::from_str(&l).ok()),
    )
}

fn blob(v: &Value) -> Option<Vec<u8>> {
    if v.get("truncated").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    unhex(v.get("hex")?.as_str()?)
}

fn pairs(v: &Value) -> Vec<(String, String)> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|p| {
                    (
                        p[0].as_str().unwrap_or("").into(),
                        p[1].as_str().unwrap_or("").into(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The 360 world's rule table as XeniaDestiny/server/run.sh composes it (make_rules.py; W4's native composition), with
/// `/rpcs3/` mapped to the checkout.
fn world_settings(dir: &Path) -> Settings {
    let cf = dir.join("config.json");
    std::fs::write(
        &cf,
        serde_json::to_vec(&json!({"path_map": {"/rpcs3/": format!("{ROOT}/")}})).unwrap(),
    )
    .unwrap();
    let args: Vec<String> = vec![
        "--run-dir".into(),
        dir.display().to_string(),
        "--config".into(),
        cf.display().to_string(),
        "--rules-base".into(),
        format!("{ROOT}/destiny_re/server/rules.json"),
        "--rules-patch".into(),
        format!("{ROOT}/XeniaDestiny/server/rules_patch_x360.json"),
        "--settings".into(),
        format!("{ROOT}/XeniaDestiny/server/settings_x360.txt"),
    ];
    config::load(&args, &HashMap::new()).unwrap()
}

fn ticket_of(body: &[u8]) -> Option<(SignonTicket, i64)> {
    let top = pb::fields(body).ok()?;
    let pb::FieldValue::Bytes(tk) = &top.iter().find(|f| f.number == 2)?.value else {
        return None;
    };
    let tf = pb::fields(tk).ok()?;
    let b = |n: u64| match &tf.iter().find(|f| f.number == n)?.value {
        pb::FieldValue::Bytes(b) => Some(b.clone()),
        _ => None,
    };
    let v = |n: u64| match tf.iter().find(|f| f.number == n)?.value {
        pb::FieldValue::Varint(x) => Some(x),
        _ => None,
    };
    Some((
        SignonTicket {
            id: b(1)?.try_into().ok()?,
            keys: EnvelopeKeys {
                aes_key: b(2)?.try_into().ok()?,
                hmac_key: b(3)?.try_into().ok()?,
            },
            token: b(4)?,
            expiry_secs: 86_400,
            gateway_ip: std::net::Ipv4Addr::from((v(6)? as u32).to_le_bytes()),
            gateway_port: v(7)?,
        },
        v(5)? as i64 - 86_400,
    ))
}

struct Proc {
    svc: ConnectHttp,
    tx: watch::Sender<Arc<Settings>>,
    slots: Option<Value>,
}

#[derive(Default, Debug)]
struct Tally {
    equal: u64,
    differ: u64,
    skipped: u64,
}

#[test]
fn corpus_replay() {
    let Some(lines) = corpus("http") else {
        eprintln!("SKIP: no corpus (frontier-connect tests/tools/extract_corpus.py)");
        return;
    };
    let dir = common::run_dir("corpus");
    let base = world_settings(&dir);
    let x360_sha1 = {
        let b = std::fs::read(format!(
            "{ROOT}/XeniaDestiny/server/manifest/manifest_en_x360.pb"
        ))
        .unwrap();
        frontier_connect::http::manifest::ManifestFile::from_bytes("x", b)
            .unwrap()
            .sha1
    };
    let mut procs: HashMap<String, Proc> = HashMap::new();
    let mut pending: HashMap<(String, String), (Value, Vec<Value>)> = HashMap::new();
    let mut t: HashMap<String, Tally> = HashMap::new();
    let mut diffs = Vec::new();
    for d in lines {
        let src = d["_src"].as_str().unwrap_or("").to_string();
        let key = (src.clone(), d["conn"].as_str().unwrap_or("").to_string());
        match d["event"].as_str() {
            Some("http_request") => {
                pending.insert(key, (d, Vec::new()));
            }
            Some("handler") => {
                if let Some(p) = pending.get_mut(&key) {
                    p.1.push(d);
                }
            }
            Some("http_response") => {
                let Some((rq, notes)) = pending.remove(&key) else {
                    continue;
                };
                let Some(body) = blob(&rq["body"]) else {
                    continue;
                };
                let headers = pairs(&rq["headers"]);
                let req = request(
                    rq["method"].as_str().unwrap_or("GET"),
                    rq["target"].as_str().unwrap_or("/"),
                    &headers,
                    body,
                );
                let want = blob(&d["body"]);
                let note = |n: &str| notes.iter().find(|x| x["note"] == n).cloned();
                let rule = d["rule"].as_str().unwrap_or("(default)").to_string();
                if d["rule"].is_null() && req.path.to_lowercase().contains("/auth/") {
                    // 20261010T195736Z: the Python auth handler raised (fixed since; NOTES_W1 W1-6): ours answers
                    t.entry("auth (Python handler bug, fixed since)".into())
                        .or_default()
                        .skipped += 1;
                    continue;
                }
                // one service per logged server process; its sign-on ticket is read back from its first reply
                let mut now = 0;
                if rule == "signon" {
                    let Some((tk, at)) = want.as_deref().and_then(ticket_of) else {
                        continue;
                    };
                    now = at;
                    // a new token = a new server process in the same log (a restart: SignonTicket is random once per process)
                    if procs
                        .get(&src)
                        .is_none_or(|p| p.svc.ticket().token != tk.token)
                    {
                        let (tx, rx) = watch::channel(Arc::new(base.clone()));
                        let svc = ConnectHttp::new(rx, SignonRef::default(), common_log())
                            .with_ticket(tk);
                        procs.insert(
                            src.clone(),
                            Proc {
                                svc,
                                tx,
                                slots: None,
                            },
                        );
                    }
                    // the world's signon.xdr_mm_slots (a layer setting): from the overlay's line, else read in the reply
                    let p = procs.get_mut(&src).unwrap();
                    let slots = match note("signon_mm_slots") {
                        Some(n) => (n["added"] == true).then(|| n["rows"].clone()),
                        None => p
                            .slots
                            .clone()
                            .or_else(|| slots_in_reply(want.as_deref().unwrap_or(&[]))),
                    };
                    if slots != p.slots
                        || p.tx.borrow().rule("signon").get("xdr_mm_slots").is_some()
                            != slots.is_some()
                    {
                        let mut s = base.clone();
                        if let Some(r) = s.rules.rules.iter_mut().find(|r| r.name == "signon") {
                            match &slots {
                                Some(v) => {
                                    r.settings.insert("xdr_mm_slots".into(), v.clone());
                                }
                                None => {
                                    r.settings.remove("xdr_mm_slots");
                                }
                            }
                        }
                        p.tx.send_replace(Arc::new(s));
                        p.slots = slots;
                    }
                }
                if rule == "content-manifest" {
                    match note("manifest_served") {
                        Some(sv) if sv["file_sha1"].as_str() == Some(x360_sha1.as_str()) => {}
                        _ => {
                            t.entry("manifest (another file version)".into())
                                .or_default()
                                .skipped += 1;
                            continue;
                        }
                    }
                }
                let Some(p) = procs.get(&src) else {
                    t.entry(format!(
                        "{rule} (before the process's first sign-on in this log)"
                    ))
                    .or_default()
                    .skipped += 1;
                    continue;
                };
                if rule == "content-manifest"
                    && note("manifest_served")
                        .is_some_and(|n| n["guid_source"] != "newest sign-on reply")
                {
                    t.entry("manifest (the Python had no sign-on yet)".into())
                        .or_default()
                        .skipped += 1;
                    continue;
                }
                let host = req.host().to_string();
                let c = ctx(
                    if host.is_empty() {
                        rq["conn_host"].as_str().unwrap_or("")
                    } else {
                        &host
                    },
                    rq["conn_host"].as_str().unwrap_or(""),
                    rq["orig_ip"].as_str().unwrap_or(""),
                    rq["orig_port"].as_u64().unwrap_or(0) as u16,
                );
                let reply = p.svc.decide_at(&c, &req, now);
                let date = pairs(&d["headers"])
                    .into_iter()
                    .find(|(k, _)| k == "Date")
                    .map(|(_, v)| v)
                    .unwrap_or_default();
                let close = reply.resp.close || req.client_close();
                let ok = reply.action == HttpAction::Respond
                    && Some(reply.resp.status as u64) == d["status"].as_u64()
                    && reply.resp.logged_headers(close, &date) == pairs(&d["headers"])
                    && want.as_ref().is_none_or(|w| *w == reply.resp.body)
                    && reply.rule.as_deref().unwrap_or("(default)") == rule;
                let e = t.entry(rule.clone()).or_default();
                if ok {
                    e.equal += 1;
                } else {
                    e.differ += 1;
                    if diffs.len() < 5 {
                        diffs.push(format!(
                            "{rule} {key:?}: status {} rule {:?}",
                            reply.resp.status, reply.rule
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    eprintln!("corpus replay through ConnectHttp: {t:?}");
    for x in &diffs {
        eprintln!("  {x}");
    }
    assert!(diffs.is_empty(), "differences");
    assert!(t.values().map(|x| x.equal).sum::<u64>() > 900);
}

/// The playlist slots inside a logged reply (as frontier-connect's corpus test reads them).
fn slots_in_reply(body: &[u8]) -> Option<Value> {
    let get = |data: &[u8], n: u64| {
        pb::fields(data)
            .ok()?
            .into_iter()
            .find(|f| f.number == n)
            .and_then(|f| match f.value {
                pb::FieldValue::Bytes(b) => Some(b),
                _ => None,
            })
    };
    let varint = |data: &[u8], n: u64| {
        pb::fields(data)
            .ok()
            .and_then(|fs| fs.into_iter().find(|f| f.number == n))
            .map(|f| match f.value {
                pb::FieldValue::Varint(x) => x,
                _ => 0,
            })
    };
    let engine = get(&get(body, 4)?, 3)?;
    let mut rows = Vec::new();
    for k in 0..5u64 {
        let Some(slot) = get(&engine, 44 + 3 * k) else {
            break;
        };
        let quorum = get(&engine, 45 + 3 * k)
            .and_then(|q| varint(&q, 1))
            .unwrap_or(0);
        rows.push(json!([
            varint(&slot, 1).unwrap_or(0),
            quorum,
            varint(&slot, 37).unwrap_or(0)
        ]));
    }
    (!rows.is_empty()).then(|| Value::from(rows))
}

// ---- over a socket ------------------------------------------------------------------------------------------------------

async fn http(addr: std::net::SocketAddr, raw: &[u8]) -> Vec<u8> {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(raw).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), s.read_to_end(&mut out)).await;
    out
}

fn status_and_body(resp: &[u8]) -> (u16, Vec<u8>) {
    let text = String::from_utf8_lossy(resp);
    let status = text
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let at = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(resp.len(), |i| i + 4);
    (status, resp[at..].to_vec())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn over_http() {
    let dir = common::run_dir("overhttp");
    let mut s = world_settings(&dir);
    // a canned rule and an action rule at the front of the table
    let canned = json!({"name": "canned", "match": {"proto": "http", "path": "/hello*"}, "respond": {"status": 201, "json": {"a": 1}, "close": true}});
    let shut =
        json!({"name": "shut", "match": {"proto": "http", "path": "/shut"}, "action": "close"});
    for (i, raw) in [canned, shut].into_iter().enumerate() {
        let mut r = s.rules.rules[0].clone();
        r.name = raw["name"].as_str().unwrap().into();
        r.handler = None;
        r.settings = Default::default();
        r.raw = raw;
        s.rules.rules.insert(i, r);
    }
    s.server.tcp_port = 0;
    s.server.rules_reload_s = 0.0;
    let core = frontier_shell::Core::open(s).unwrap();
    let signon = core.signon();
    let mut services = frontier_shell::Services::stubs(&core.log);
    services.http = Arc::new(ConnectHttp::new(
        core.settings_rx.clone(),
        signon.clone(),
        core.log.clone(),
    ));
    services.signon = signon.clone();
    let server = frontier_shell::Server::start(core, services).await.unwrap();
    let a = server.funnel;

    let r = http(a, b"POST /SignOn?platform=xenon&build=41375.14.07.03.1501.live HTTP/1.1\r\nHost: www6.signon.gravityshavings.net\r\nContent-Length: 2\r\nConnection: close\r\n\r\n\x08\x01").await;
    let (st, body) = status_and_body(&r);
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&r));
    let (tk, _) = ticket_of(&body).expect("a sign-on ticket");
    assert!(
        signon.read().unwrap().by_token(&tk.token).is_some(),
        "the sign-on's keys are registered for the BAP hello"
    );

    let r = http(a, b"GET /content_manifest/manifest_en.pb HTTP/1.1\r\nHost: www6.signon.gravityshavings.net\r\n\r\n").await;
    let (st, body) = status_and_body(&r);
    assert_eq!(st, 200);
    let served = frontier_connect::http::manifest::parse(&body).unwrap();
    // the GUID of the sign-on reply (registry "manifest"/"current"), read back from its Engine Configuration
    assert!(served.guid.is_some());

    let auth_body = br#"{"title_id":"1","auth_task":"43","iv_seed":"5","extra_data":"{}"}"#;
    let req = format!(
        "POST /auth/ HTTP/1.1\r\nHost: xb.demonware.net\r\nContent-Length: {}\r\n\r\n",
        auth_body.len()
    );
    let r = http(a, &[req.as_bytes(), auth_body].concat()).await;
    let (st, body) = status_and_body(&r);
    assert_eq!(st, 200);
    let j: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        (j["auth_task"].as_i64(), j["code"].as_i64()),
        (Some(43), Some(700))
    );
    assert!(j["extra_data"].as_str().unwrap().contains("dpi"));

    let r = http(a, b"GET /nothing HTTP/1.1\r\nConnection: close\r\n\r\n").await;
    assert_eq!(status_and_body(&r).0, 404);
    let r = http(a, b"GET /hello/x HTTP/1.1\r\n\r\n").await;
    assert_eq!(status_and_body(&r), (201, br#"{"a":1}"#.to_vec()));
    let r = http(a, b"GET /shut HTTP/1.1\r\n\r\n").await;
    assert!(r.is_empty(), "closed by rule");
    server.shutdown().await;

    let lines = common::log_lines(&dir);
    let rules: Vec<Value> = common::events(&lines, "http_response")
        .iter()
        .map(|l| l["rule"].clone())
        .collect();
    assert_eq!(
        rules,
        vec![
            json!("signon"),
            json!("content-manifest"),
            json!("demonware-auth"),
            Value::Null,
            json!("canned"),
            json!("shut")
        ]
    );
    let notes: Vec<String> = common::events(&lines, "handler")
        .iter()
        .filter_map(|l| l["note"].as_str().map(str::to_string))
        .collect();
    for n in [
        "signon_request",
        "signon_reply",
        "manifest_request",
        "manifest_served",
        "dw_auth_request",
        "dw_auth_reply",
        "dw_auth_reply_x360",
    ] {
        assert!(notes.iter().any(|x| x == n), "{n} in {notes:?}");
    }
    let _ = PathBuf::new();
}

/// R1-7: the process's sign-on registry is bounded (a loop of sign-ons no longer grows it for the process's life).
#[tokio::test]
async fn signon_registry_is_bounded() {
    let dir = common::run_dir("signonmax");
    let mut s = world_settings(&dir);
    s.server.tcp_port = 0;
    s.server.rules_reload_s = 0.0;
    let core = frontier_shell::Core::open(s).unwrap();
    let signon = core.signon();
    let keys = frontier_shell::wire::EnvelopeKeys {
        aes_key: [1; 16],
        hmac_key: [2; 16],
    };
    for i in 0..(frontier_shell::wire::SIGNON_MAX_ENTRIES as u32 + 500) {
        signon.write().unwrap().put(i.to_be_bytes().to_vec(), keys);
    }
    let r = signon.read().unwrap();
    assert_eq!(r.len(), frontier_shell::wire::SIGNON_MAX_ENTRIES);
    use frontier_shell::wire::Credentials;
    assert!(r.by_token(&0u32.to_be_bytes()).is_none(), "the oldest went");
    assert!(r
        .by_token(&(frontier_shell::wire::SIGNON_MAX_ENTRIES as u32 + 499).to_be_bytes())
        .is_some());
}
