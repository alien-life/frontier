//! (b) Adapter-level differential against the Python: recorded staging sessions (server-rs/corpus/host/sessions.jsonl.gz, made by
//! tools/extract_sessions.py from pulled logs; git-ignored, real players' traffic) are replayed through the HostService + adapter +
//! instance with their recorded timing on tokio's paused clock, and what each link gets is compared with what the Python logged
//! (ah_send) step by step. Ignored by default (needs the corpus):
//! `CAP=6G server-rs/tools/capped.sh cargo test -p frontier-host --release --test differential -- --ignored --nocapture`
//!
//! Settings: XeniaDestiny/server/composed/settings_frontier_dev.txt + layers pt1018_fixes, sp1020_fixes, instance,
//! instance_fireteam (the bap-gateway lines; staging's composition on 10-20 / 10-21 is approximated by these). What cannot be
//! equal and is reported apart: rows the XeniaDestiny handlers add (beats, HUD, sandbox placements, player sensor: wave 3 / V5),
//! steps the handlers send (beat, rows), and bodies the Python logged cut at 512 bytes (compared on that prefix).

mod common;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use frontier_ah::envelope::build_client_notification;
use frontier_connect::bap::{Inbound, InnerHeader};
use frontier_host::{Collect, HostLink};
use frontier_instance::LinkId;
use frontier_shell::wire::BapMessage;
use serde_json::{Map, Value as J};

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .filter_map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok())
        .collect()
}

/// make_rules.py through frontier-shell's composer: destiny_re/server/rules.json + XeniaDestiny's rules_patch_x360.json + the settings
/// texts; the bap-gateway rule's settings, docker paths (/rpcs3/, /opt/xdr/rpcs3/) mapped to this checkout.
fn composed(files: &[&Path]) -> Map<String, J> {
    let repo = crate_dir().join("../../../..").canonicalize().unwrap();
    let home = format!("{}/", repo.display());
    let fix = |t: String| {
        t.replace("/opt/xdr/rpcs3/", &home)
            .replace("/rpcs3/", &home)
    };
    let base: J = serde_json::from_str(
        &std::fs::read_to_string(repo.join("destiny_re/server/rules.json")).unwrap(),
    )
    .unwrap();
    let patch: J = serde_json::from_str(&fix(std::fs::read_to_string(
        repo.join("XeniaDestiny/server/rules_patch_x360.json"),
    )
    .unwrap()))
    .unwrap();
    let texts: Vec<(String, String)> = files
        .iter()
        .filter_map(|f| {
            Some((
                f.display().to_string(),
                fix(std::fs::read_to_string(f).ok()?),
            ))
        })
        .collect();
    let rules = frontier_shell::config::compose(base, &patch, &texts).unwrap();
    rules["rules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "bap-gateway")
        .and_then(|r| r["settings"].as_object())
        .cloned()
        .unwrap_or_default()
}

fn manager_payload(e: &J) -> Vec<u8> {
    let options = unhex(e["options_hex"].as_str().unwrap_or(""));
    let stream = unhex(e["stream_hex"].as_str().unwrap_or(""));
    let mut p = vec![0u8; 0xC1F];
    p[0] = 3;
    let b = &mut p[1..1 + 0xA1C];
    b[0..2].copy_from_slice(&(options.len() as u16).to_be_bytes());
    b[2..2 + options.len().min(0x200)].copy_from_slice(&options[..options.len().min(0x200)]);
    b[0x202..0x204].copy_from_slice(&(stream.len() as u16).to_be_bytes());
    b[0x204..0x204 + stream.len().min(0x810)].copy_from_slice(&stream[..stream.len().min(0x810)]);
    b[0xA14..0xA1C].copy_from_slice(&e["trailer"].as_u64().unwrap_or(0).to_be_bytes());
    p
}

/// The domain fields both logs carry: membership generation + ack rows; snapshot / authority update promote + authority sequences.
fn domain(
    generation: Option<&J>,
    rows: Option<&J>,
    promote: Option<&J>,
    authority: Option<&J>,
) -> J {
    let auth = authority.and_then(J::as_object).map(|o| {
        J::Object(
            o.iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        v.as_array()
                            .and_then(|a| a.get(1))
                            .cloned()
                            .unwrap_or(v.clone()),
                    )
                })
                .collect(),
        )
    });
    match (generation, promote) {
        (Some(g), _) if !g.is_null() => {
            serde_json::json!({"g": g, "rows": rows.cloned().unwrap_or(J::Null)})
        }
        (_, Some(p)) if !p.is_null() => serde_json::json!({"promote": p, "authority": auth}),
        _ => J::Null,
    }
}

#[derive(Default, Debug)]
struct Tally {
    /// step -> (python sends, rust sends, paired, equal, prefix-only equal)
    steps: BTreeMap<String, [u64; 6]>,
    examples: BTreeMap<String, String>,
    shown: usize,
}

#[tokio::test(start_paused = true)]
#[ignore]
async fn recorded_sessions_against_the_python() {
    let file = std::env::var("DIFF_FILE").unwrap_or_else(|_| "sessions.jsonl.gz".into());
    let path = crate_dir().join("../../corpus/host").join(file);
    let Ok(f) = std::fs::File::open(&path) else {
        eprintln!(
            "no corpus at {} (tools/extract_sessions.py)",
            path.display()
        );
        return;
    };
    let xd = crate_dir().join("../../..");
    let files: Vec<std::path::PathBuf> = [
        "composed/settings_frontier_dev.txt",
        "layers/pt1018_fixes.txt",
        "layers/sp1020_fixes.txt",
        "layers/instance.txt",
        "layers/instance_fireteam.txt",
    ]
    .iter()
    .map(|p| xd.join("server").join(p))
    .collect();
    let refs: Vec<&Path> = files.iter().map(|p| p.as_path()).collect();
    let settings = composed(&refs);
    let destiny_re = xd.join("../destiny_re").canonicalize().unwrap();
    let mut t = Tally::default();
    let mut sessions = 0;
    let mut skipped = 0;
    for line in BufReader::new(flate2::read::GzDecoder::new(f)).lines() {
        let s: J = serde_json::from_str(&line.unwrap()).unwrap();
        if s.get("created_in_log") == Some(&J::Bool(false)) {
            // the instance existed before the log starts (a rotation / pull window): its generations, epochs and pool are
            // unknown here, nothing of it is comparable
            skipped += 1;
            continue;
        }
        sessions += 1;
        replay(&s, &settings, &destiny_re, &mut t).await;
    }
    eprintln!("{sessions} sessions replayed, {skipped} skipped (instance created before the log)");
    eprintln!(
        "{:<22} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7}",
        "step", "python", "rust", "paired", "equal", "prefix=", "domain="
    );
    for (k, v) in &t.steps {
        eprintln!(
            "{k:<22} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7}",
            v[0], v[1], v[2], v[3], v[4], v[5]
        );
    }
    for (k, v) in &t.examples {
        eprintln!("  first difference {k}: {v}");
    }
}

async fn replay(s: &J, settings: &Map<String, J>, base: &Path, t: &mut Tally) {
    let sink = Arc::new(Collect::default());
    let svc = Arc::new(
        frontier_host::HostService::new(frontier_host::HostDeps {
            settings: settings.clone(),
            base: base.to_path_buf(),
            sink: sink.clone(),
            bus: None,
            accounts: None,
            share: None,
            features: std::env::var("DIFF_FEATURES")
                .is_ok()
                .then(frontier_host::features::content_features),
            placement: frontier_actor::Placement::Current,
            instance_mailbox: 65536,
            log_hex: true,
        })
        .unwrap(),
    );
    let links = s["links"].as_array().unwrap();
    let mut events: Vec<(f64, usize, &J)> = Vec::new();
    let mut fakes = Vec::new();
    for (i, l) in links.iter().enumerate() {
        fakes.push(Arc::new(FakeLink {
            id: LinkId(i as u64 + 1),
            conn: l["conn"].as_str().unwrap().to_string(),
            xuid: None,
            got: Default::default(),
            closed: Default::default(),
            cap: None,
        }));
        for e in l["events"].as_array().unwrap() {
            events.push((e["t"].as_f64().unwrap(), i, e));
        }
    }
    events.sort_by(|a, b| a.0.total_cmp(&b.0));
    let Some(t0) = events.first().map(|e| e.0) else {
        return;
    };
    let start = tokio::time::Instant::now();
    let mut next_id = vec![1000u32; links.len()];
    for (ts, i, e) in &events {
        tokio::time::sleep_until(start + Duration::from_secs_f64(ts - t0)).await;
        let link: Arc<dyn HostLink> = fakes[*i].clone();
        next_id[*i] += 1;
        let mk = |msg: u16, payload: Vec<u8>, id: u32| BapMessage {
            inbound: Inbound {
                header: InnerHeader {
                    msg,
                    id,
                    status: None,
                    extra: None,
                },
                payload,
                frame_type: 0x20,
                n: id as u64,
            },
            arrived: tokio::time::Instant::now(),
        };
        match e["type"].as_str() {
            Some("mgr") => svc.on_message(
                link,
                &mk(6, manager_payload(e), e["id"].as_u64().unwrap_or(1) as u32),
            ),
            Some("c2h") => {
                let body = unhex(e["body_hex"].as_str().unwrap_or(""));
                let word = e["word"].as_u64().map(|w| w as u32);
                let p = build_client_notification(e["kind"].as_u64().unwrap() as u32, word, &body);
                svc.on_message(link, &mk(8, p, next_id[*i]));
            }
            Some("close") => svc.on_closed(fakes[*i].id),
            _ => {}
        }
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    // what each link got (Rust, from the ah_send lines with their body_hex) vs what the Python logged
    let lines = sink.take();
    for (i, l) in links.iter().enumerate() {
        let conn = l["conn"].as_str().unwrap();
        let mut ours: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut ours_dom: BTreeMap<String, Vec<J>> = BTreeMap::new();
        let mut theirs_dom: BTreeMap<String, Vec<J>> = BTreeMap::new();
        for (c, line) in &lines {
            if c != conn || line.note != "ah_send" || line.get("sent").is_some() {
                continue;
            }
            let step = line
                .get("step")
                .and_then(J::as_str)
                .unwrap_or("?")
                .to_string();
            if step == "manager_reply" {
                continue;
            }
            ours.entry(step.clone()).or_default().push(
                line.get("body_hex")
                    .and_then(J::as_str)
                    .unwrap_or("")
                    .to_string(),
            );
            ours_dom.entry(step).or_default().push(domain(
                line.get("generation"),
                line.get("rows"),
                line.get("promote"),
                line.get("authority"),
            ));
        }
        let mut theirs: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for x in l["sends"].as_array().unwrap() {
            if x.get("sent").is_some() || x["step"] == "manager_reply" {
                continue;
            }
            let step = x["step"].as_str().unwrap_or("?").to_string();
            theirs
                .entry(step.clone())
                .or_default()
                .push(x["body_hex"].as_str().unwrap_or("").to_string());
            theirs_dom.entry(step).or_default().push(domain(
                x.get("generation"),
                x.get("rows"),
                x.get("promote"),
                x.get("authority"),
            ));
        }
        if std::env::var("DIFF_CONN").ok().as_deref() == Some(conn) {
            let py: Vec<String> = l["sends"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| {
                    format!(
                        "{:.3} {} g={} {}",
                        x["t"].as_f64().unwrap_or(0.0)
                            - s["links"][0]["events"][0]["t"].as_f64().unwrap_or(0.0),
                        x["step"],
                        x["generation"],
                        x["body_hex"]
                            .as_str()
                            .unwrap_or("")
                            .chars()
                            .take(60)
                            .collect::<String>()
                    )
                })
                .collect();
            let rs: Vec<String> = lines
                .iter()
                .filter(|(c, line)| c == conn && line.note == "ah_send")
                .map(|(_, line)| {
                    format!(
                        "{} g={} {}",
                        line.get("step").unwrap(),
                        line.get("generation").cloned().unwrap_or(J::Null),
                        line.get("body_hex")
                            .and_then(J::as_str)
                            .unwrap_or("")
                            .chars()
                            .take(60)
                            .collect::<String>()
                    )
                })
                .collect();
            let n: usize = std::env::var("DIFF_N")
                .ok()
                .and_then(|x| x.parse().ok())
                .unwrap_or(40);
            for k in 0..n.min(py.len().max(rs.len())) {
                eprintln!(
                    "PY {:<90} | RS {}",
                    py.get(k).map_or("", |x| x.as_str()),
                    rs.get(k).map_or("", |x| x.as_str())
                );
            }
            for (c, line) in lines
                .iter()
                .filter(|(c, l)| c == conn && l.note != "ah_send" && l.note != "ah_client")
                .take(30)
            {
                eprintln!("LOG {c} {} {:?}", line.note, line.fields);
            }
        }
        let _ = i;
        let steps: std::collections::BTreeSet<String> =
            ours.keys().chain(theirs.keys()).cloned().collect();
        for st in steps {
            let a = theirs.get(&st).cloned().unwrap_or_default();
            let b = ours.get(&st).cloned().unwrap_or_default();
            let e = t.steps.entry(st.clone()).or_default();
            e[0] += a.len() as u64;
            e[1] += b.len() as u64;
            let da = theirs_dom.get(&st).cloned().unwrap_or_default();
            let db = ours_dom.get(&st).cloned().unwrap_or_default();
            for (p, q) in da.iter().zip(db.iter()) {
                if !p.is_null() && p == q {
                    e[5] += 1;
                }
            }
            for (k, (x, y)) in a.iter().zip(b.iter()).enumerate() {
                e[2] += 1;
                let cut = x.ends_with("...");
                let xs = x.trim_end_matches('.');
                let ys = y.trim_end_matches('.');
                if !cut
                    && matches!(
                        st.as_str(),
                        "beat" | "spawn" | "rows" | "time_of_day" | "authority_update"
                    )
                {
                    // kind 5 equal but for the activity time (the Python's clock read vs the recorded time of the event)
                    let parse = |h: &str| {
                        frontier_ah::sensor::parse_sensor_auth_update(schema(), &unhex(h)).ok()
                    };
                    if let (Some(mut p), Some(r)) = (parse(xs), parse(ys)) {
                        if (p.activity_time as i64 - r.activity_time as i64).abs() <= 3 {
                            p.activity_time = r.activity_time;
                            if p == r {
                                e[4] += 1;
                                continue;
                            }
                        }
                    }
                }
                if st == "tick" {
                    // the idle update's activity time: the Python polled (link ticks, 0.02-0.25 s late), the Rust timer fires on time
                    let at = |h: &str| {
                        frontier_ah::sensor::parse_sensor_auth_update(schema(), &unhex(h))
                            .ok()
                            .map(|u| u.activity_time as i64)
                    };
                    if let (Some(p), Some(r)) = (at(xs), at(ys)) {
                        if (p - r).abs() <= 3 {
                            e[4] += 1;
                            continue;
                        }
                    }
                }
                if !cut && xs == ys {
                    e[3] += 1;
                } else if cut && ys.starts_with(xs) {
                    e[4] += 1;
                } else if std::env::var("DIFF_SHOW").ok().as_deref() == Some(st.as_str())
                    && t.shown < 6
                {
                    t.shown += 1;
                    let at = xs
                        .bytes()
                        .zip(ys.bytes())
                        .position(|(p, q)| p != q)
                        .unwrap_or(0);
                    if st == "activity_state" {
                        let name = |h: &str| {
                            frontier_ah::host::decode_h2c(schema(), 1, &unhex(h))
                                .ok()
                                .flatten()
                                .map(|i| {
                                    let b = &i.bytes[0x9F4..0x9F4 + 40];
                                    let n: String = b
                                        .iter()
                                        .take_while(|c| **c != 0)
                                        .map(|c| *c as char)
                                        .collect();
                                    let count =
                                        u32::from_be_bytes(i.bytes[0x10..0x14].try_into().unwrap());
                                    let index = i16::from_be_bytes(
                                        i.bytes[0x9F0..0x9F2].try_into().unwrap(),
                                    );
                                    format!(
                                        "{n} bubbles {count} index {index} start {}",
                                        i32::from_be_bytes(i.bytes[0x54..0x58].try_into().unwrap())
                                    )
                                })
                        };
                        eprintln!(
                            "{conn} activity_state #{k}: py {:?} rs {:?}",
                            name(xs),
                            name(ys)
                        );
                    }
                    eprintln!(
                        "{conn} {st} #{k} differ at byte {}:\n  py {}\n  rs {}",
                        at / 2,
                        &xs[at.saturating_sub(80)..(at + 80).min(xs.len())],
                        &ys[at.saturating_sub(80)..(at + 80).min(ys.len())]
                    );
                } else if !t.examples.contains_key(&st) {
                    let at = xs
                        .bytes()
                        .zip(ys.bytes())
                        .position(|(p, q)| p != q)
                        .unwrap_or(xs.len().min(ys.len()));
                    t.examples.insert(
                        st.clone(),
                        format!(
                            "{conn}: byte {} of {}/{}: py {} rs {}",
                            at / 2,
                            xs.len() / 2,
                            ys.len() / 2,
                            &xs[at.saturating_sub(8)..(at + 24).min(xs.len())],
                            &ys[at.saturating_sub(8)..(at + 24).min(ys.len())]
                        ),
                    );
                }
            }
        }
    }
    for f in &fakes {
        svc.on_closed(f.id);
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
}
