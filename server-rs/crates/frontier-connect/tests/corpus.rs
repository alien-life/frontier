//! Parity against recorded traffic: server-rs/corpus/connect/ (git-ignored, real players' data; written by
//! tests/tools/extract_corpus.py from the pulled prod / staging / local server logs). Skipped when the corpus is absent.
//!
//! * http: every sign-on, Demonware auth and content-manifest exchange is answered again from its logged request; the reply
//!   body and the response headers must be the logged ones.
//! * lobby: every 360 lobby link is replayed in log order (one matchmaking directory per log file, the prod settings); every
//!   frame the server sent must come out again. Find-session answers depend on the other links' timing (the Python thread
//!   slept in `find_wait` while the other links went on), so they are counted apart.
//! * bap_message: `describe()` of every logged decrypted client message equals the fields the Python logged.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader};
use std::net::Ipv4Addr;

use frontier_connect::bap::crypto::EnvelopeKeys;
use frontier_connect::bap::link::describe;
use frontier_connect::http::auth::{auth_reply, AuthConfig};
use frontier_connect::http::manifest::{
    manifest_reply, ManifestConfig, ManifestFile, ManifestRequest,
};
use frontier_connect::http::signon::{signon, Origin, SignonConfig, SignonContext, SignonTicket};
use frontier_connect::http::{route, HttpRequest, Service};
use frontier_connect::lobby::directory::{FindConfig, FindFilters, MatchDirectory};
use frontier_connect::lobby::x360::{LobbyOutput, LobbyX360Link, X360Config};
use frontier_connect::lobby::FindLayout;
use frontier_connect::{hex, pb, unhex};
use serde_json::Value;

const ROOT: &str = "/home/cats/Documents/Development/Destiny";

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

fn request_of(r: &Value) -> Option<HttpRequest> {
    let target = r["target"].as_str()?.to_string();
    let (path, query) = target
        .split_once('?')
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .unwrap_or((target.clone(), String::new()));
    let header_list: Vec<(String, String)> = r["headers"]
        .as_array()?
        .iter()
        .map(|p| {
            (
                p[0].as_str().unwrap_or("").to_string(),
                p[1].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let mut headers: Vec<(String, String)> = Vec::new();
    for (k, v) in &header_list {
        let key = k.trim().to_lowercase();
        match headers.iter_mut().find(|(x, _)| *x == key) {
            Some(e) => e.1 = format!("{}, {v}", e.1),
            None => headers.push((key, v.clone())),
        }
    }
    Some(HttpRequest {
        method: r["method"].as_str()?.into(),
        target,
        version: r["version"].as_str().unwrap_or("HTTP/1.1").into(),
        path,
        query,
        header_list,
        headers,
        body: blob(&r["body"])?,
        head: Vec::new(),
    })
}

fn logged_headers(resp: &Value) -> Vec<(String, String)> {
    resp["headers"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|p| {
                    (
                        p[0].as_str().unwrap().to_string(),
                        p[1].as_str().unwrap().to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The playlist slots inside a logged reply (Engine Configuration fields 44 + 3k {1: row, 37: time-out}, 45 + 3k {1: quorum}),
/// for replies whose `signon_mm_slots` line the overlay no longer logged (its cap of 50 lines per process).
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
        rows.push(serde_json::json!([
            varint(&slot, 1).unwrap_or(0),
            quorum,
            varint(&slot, 37).unwrap_or(0)
        ]));
    }
    (!rows.is_empty()).then(|| Value::from(rows))
}

#[derive(Default, Debug)]
struct Tally {
    equal: u64,
    differ: u64,
    skipped: u64,
}

#[test]
fn corpus_http() {
    let Some(lines) = corpus("http") else {
        eprintln!("SKIP: no corpus (run tests/tools/extract_corpus.py)");
        return;
    };
    let ps3_manifest_path = format!("{ROOT}/destiny_re/game/manifest/manifest_en.pb");
    let ps3_manifest = ManifestFile::from_bytes(
        &ps3_manifest_path,
        std::fs::read(&ps3_manifest_path).unwrap(),
    )
    .unwrap();
    let x360_path = "/rpcs3/XeniaDestiny/server/manifest/manifest_en_x360.pb";
    let x360_manifest = ManifestFile::from_bytes(
        x360_path,
        std::fs::read(format!(
            "{ROOT}/XeniaDestiny/server/manifest/manifest_en_x360.pb"
        ))
        .unwrap(),
    )
    .unwrap();
    let mut pending: HashMap<(String, String), (Value, Vec<Value>)> = HashMap::new();
    let mut t: HashMap<&str, Tally> = HashMap::new();
    let mut diffs: Vec<String> = Vec::new();
    // the 360 overlay logs its slots line only 50 times per process: later replies carry the same slots unlogged
    let mut last_slots: HashMap<String, Value> = HashMap::new();
    for d in lines {
        let key = (
            d["_src"].as_str().unwrap_or("").to_string(),
            d["conn"].as_str().unwrap_or("").to_string(),
        );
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
                let Some(req) = request_of(&rq) else {
                    t.entry("unreadable request").or_default().skipped += 1;
                    continue;
                };
                let date = logged_headers(&d)
                    .iter()
                    .find(|(k, _)| k == "Date")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default();
                let close = req.client_close();
                let want_body = blob(&d["body"]);
                let note = |n: &str| notes.iter().find(|x| x["note"] == n);
                let (kind, got) = match route(&req) {
                    Service::SignOn => {
                        let Some(body) = &want_body else { continue };
                        // the process's ticket: read back from the reply (random once per server process)
                        let top = pb::fields(body).unwrap();
                        let pb::FieldValue::Bytes(tk) =
                            &top.iter().find(|f| f.number == 2).unwrap().value
                        else {
                            panic!()
                        };
                        let tf = pb::fields(tk).unwrap();
                        let b = |n: u64| match &tf.iter().find(|f| f.number == n).unwrap().value {
                            pb::FieldValue::Bytes(b) => b.clone(),
                            _ => panic!(),
                        };
                        let v = |n: u64| match tf.iter().find(|f| f.number == n).unwrap().value {
                            pb::FieldValue::Varint(x) => x,
                            _ => panic!(),
                        };
                        let ticket = SignonTicket {
                            id: b(1).try_into().unwrap(),
                            keys: EnvelopeKeys {
                                aes_key: b(2).try_into().unwrap(),
                                hmac_key: b(3).try_into().unwrap(),
                            },
                            token: b(4),
                            expiry_secs: 86_400,
                            gateway_ip: Ipv4Addr::from((v(6) as u32).to_le_bytes()),
                            gateway_port: v(7),
                        };
                        let slots = match note("signon_mm_slots") {
                            Some(n) => {
                                let rows = (n["added"] == true).then(|| n["rows"].clone());
                                match &rows {
                                    Some(r) => last_slots.insert(key.0.clone(), r.clone()),
                                    None => last_slots.remove(&key.0),
                                };
                                rows
                            }
                            None => last_slots
                                .get(&key.0)
                                .cloned()
                                .or_else(|| slots_in_reply(body)),
                        };
                        let cfg = SignonConfig {
                            mm_slots: slots,
                            ..SignonConfig::default()
                        };
                        let origin = Origin {
                            conn_host: rq["conn_host"].as_str().unwrap_or(""),
                            ip: rq["orig_ip"].as_str().unwrap_or(""),
                            port: rq["orig_port"].as_u64().unwrap_or(0) as u16,
                            tls: false,
                        };
                        let out = signon(
                            &req,
                            &origin,
                            &ticket,
                            &cfg,
                            Ok(&ps3_manifest),
                            SignonContext {
                                now_unix: v(5) as i64 - 86_400,
                                n: 1,
                                log_mm_slots: true,
                            },
                        );
                        ("signon", Some((out.response, close)))
                    }
                    Service::DemonwareAuth if d["rule"].is_null() => {
                        // the Python handler raised (2026-10-10: auth.py's dw_auth_no_magic passed note=, since fixed) and the
                        // rule table fell back to its default 404
                        t.entry("auth (Python handler bug, fixed since)")
                            .or_default()
                            .skipped += 1;
                        continue;
                    }
                    Service::DemonwareAuth => {
                        match auth_reply(&req.body, req.host(), &AuthConfig::x360(), 1) {
                            Ok(out) => ("auth", Some((out.response, close))),
                            Err(_) => (
                                "auth (handler raised -> default 404)",
                                Some((frontier_connect::http::HttpResponse::not_found(), close)),
                            ),
                        }
                    }
                    Service::ContentManifest => {
                        let Some(served) = note("manifest_served") else {
                            continue;
                        };
                        if served["file_sha1"].as_str() != Some(x360_manifest.sha1.as_str()) {
                            t.entry("manifest (another file version)")
                                .or_default()
                                .skipped += 1;
                            continue;
                        }
                        let mreq = ManifestRequest {
                            host: req.host(),
                            path: &req.path,
                            query: &req.query,
                            user_agent: req.header("user-agent"),
                            transaction_id: req.header("x-transactionid"),
                        };
                        let (resp, _) = manifest_reply(
                            &mreq,
                            Ok(&x360_manifest),
                            served["guid"].as_str(),
                            &ManifestConfig::default(),
                            1,
                        );
                        ("manifest", Some((resp, close)))
                    }
                    Service::NotFound => (
                        "not found",
                        Some((frontier_connect::http::HttpResponse::not_found(), close)),
                    ),
                };
                let Some((resp, close)) = got else { continue };
                let close = close || resp.close;
                let ok_body = want_body.as_ref().is_none_or(|w| *w == resp.body);
                let ok_head = resp.logged_headers(close, &date) == logged_headers(&d)
                    && Some(resp.status as u64) == d["status"].as_u64();
                let e = t.entry(kind).or_default();
                if ok_body && ok_head {
                    e.equal += 1;
                } else {
                    e.differ += 1;
                    if diffs.len() < 5 {
                        diffs.push(format!(
                            "{kind} {:?}: body {ok_body} head {ok_head}: ours {:?} logged {:?}",
                            key,
                            resp.logged_headers(close, &date),
                            logged_headers(&d)
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    eprintln!("corpus http: {t:?}");
    for x in &diffs {
        eprintln!("  {x}");
    }
    assert!(diffs.is_empty(), "http corpus differences");
    assert!(t.values().map(|x| x.equal).sum::<u64>() > 900);
}

#[test]
fn corpus_lobby() {
    let Some(lines) = corpus("lobby") else {
        eprintln!("SKIP: no corpus");
        return;
    };
    let cfg = X360Config {
        find: FindConfig {
            others: true,
            layout: FindLayout::F531,
            match_activity: true,
            wait: 15.0,
            tiebreak: true,
            ..FindConfig::default()
        },
        ..X360Config::default()
    };
    let f = FindFilters::default();
    let mut src = String::new();
    let mut dir = MatchDirectory::new();
    let mut links: HashMap<String, LobbyX360Link> = HashMap::new();
    // per link: the frames we produced and not yet matched, each tagged "find" or not
    let mut queued: HashMap<String, VecDeque<(Vec<u8>, bool)>> = HashMap::new();
    let mut waiting: HashMap<String, bool> = HashMap::new();
    let (mut equal, mut differ, mut find_equal, mut find_differ, mut extra, mut unsent) =
        (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    let mut diffs = Vec::new();
    fn take(out: Vec<LobbyOutput>, q: &mut VecDeque<(Vec<u8>, bool)>, waiting: &mut bool) {
        let mut find = false;
        for o in out {
            match o {
                LobbyOutput::Note(n) if n.name == "dw_lobby_x360_reply" => {
                    find = n.get("task") == Some(&Value::from(5))
                }
                LobbyOutput::Send(b) => {
                    q.push_back((b, find));
                    find = false;
                }
                LobbyOutput::FindWait => *waiting = true,
                _ => {}
            }
        }
    }
    for d in lines {
        let s = d["_src"].as_str().unwrap_or("").to_string();
        if s != src {
            unsent += queued.values().map(|q| q.len() as u64).sum::<u64>();
            src = s;
            dir = MatchDirectory::new();
            links.clear();
            queued.clear();
            waiting.clear();
        }
        let conn = d["conn"].as_str().unwrap_or("").to_string();
        let now = d["ts"].as_f64().unwrap_or(0.0);
        match d["event"].as_str() {
            Some("tcp_open") => {
                let owner = d["identity"].as_str().map(str::to_string);
                links.insert(
                    conn.clone(),
                    LobbyX360Link::new(conn.clone(), d["peer"].as_str().map(str::to_string), owner),
                );
                queued.insert(conn.clone(), VecDeque::new());
            }
            Some("tcp_data") => {
                let (Some(l), Some(data)) = (links.get_mut(&conn), blob(&d["data"])) else {
                    continue;
                };
                let out = l.feed(&data, &cfg, &mut dir, &f, now);
                take(
                    out,
                    queued.entry(conn.clone()).or_default(),
                    waiting.entry(conn.clone()).or_default(),
                );
            }
            Some("tcp_send") => {
                let Some(want) = blob(&d["data"]) else {
                    continue;
                };
                // a find the Python answered now (it slept meanwhile): answer it at this time
                if waiting.get(&conn) == Some(&true) {
                    if let Some(l) = links.get_mut(&conn) {
                        let mut t = now;
                        loop {
                            let w = waiting.entry(conn.clone()).or_default();
                            *w = false;
                            let out = l.retry_find(&cfg, &mut dir, &f, t);
                            take(out, queued.entry(conn.clone()).or_default(), w);
                            if !*w {
                                break;
                            }
                            t += 0.25;
                        }
                    }
                }
                let Some(q) = queued.get_mut(&conn) else {
                    continue;
                };
                match q.pop_front() {
                    Some((got, is_find)) => {
                        let same = got == want;
                        match (is_find, same) {
                            (true, true) => find_equal += 1,
                            (true, false) => find_differ += 1,
                            (false, true) => equal += 1,
                            (false, false) => {
                                differ += 1;
                                if diffs.len() < 5 {
                                    diffs.push(format!(
                                        "{src} {conn}: ours {} logged {}",
                                        hex(&got),
                                        hex(&want)
                                    ));
                                }
                            }
                        }
                    }
                    None => extra += 1,
                }
            }
            Some("tcp_close") => {
                if let Some(l) = links.get_mut(&conn) {
                    let _ = l.close(&cfg, &mut dir);
                }
            }
            _ => {}
        }
    }
    eprintln!(
        "corpus lobby: frames equal {equal}, differ {differ}; find answers equal {find_equal}, differ {find_differ}; logged frames we did not produce {extra}; produced, never logged {unsent}"
    );
    for x in &diffs {
        eprintln!("  {x}");
    }
    assert_eq!(differ, 0, "lobby frames differ");
    assert!(equal > 1000);
}

#[test]
fn corpus_bap_message_describe() {
    let Some(lines) = corpus("bap_message") else {
        eprintln!("SKIP: no corpus");
        return;
    };
    let (mut equal, mut skipped) = (0u64, 0u64);
    let mut diffs = Vec::new();
    for d in lines {
        let Some(payload) = blob(&d["payload"]) else {
            skipped += 1;
            continue;
        };
        let msg = d["msg"].as_u64().unwrap() as u16;
        let (fields, _) = describe(msg, &payload);
        let mut ok = true;
        for (k, v) in &fields {
            if v.is_null() {
                ok &= d.get(*k).is_none();
                continue;
            }
            ok &= d.get(*k) == Some(v);
        }
        if ok {
            equal += 1;
        } else if diffs.len() < 5 {
            diffs.push(format!("0x{msg:X} {}: {:?}", hex(&payload), fields));
        }
    }
    eprintln!(
        "corpus bap_message: describe equal {equal}, skipped (truncated) {skipped}, differ {}",
        diffs.len()
    );
    for x in &diffs {
        eprintln!("  {x}");
    }
    assert!(diffs.is_empty());
    assert!(equal > 1000);
}
