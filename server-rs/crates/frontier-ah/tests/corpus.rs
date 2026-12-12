//! Parity against the prod corpus (server-rs/corpus/ah, made by tools/extract_corpus.py from the pulled server logs; git-ignored:
//! real players' traffic). Ignored by default:
//!     cargo test -p frontier-ah --test corpus -- --ignored --nocapture
//! (a) every client body: our decode == the Python's logged value (log form), and encode(decode(bytes)) == bytes;
//!     kind 6 against the Python's decode_sense_update; kind 18 against its incident summary; kind 21 streams against its
//!     merged transfer record.
//! (b) every server body the log holds whole: decode then encode == bytes (kind 5 down to each row's Auth / Sense images).
//! (c) builders from the logged inputs: ticks, activity_state, world_globals, authority updates, entity slots, claims, purges
//!     (whole or the logged 512-byte prefix), memberships of one-member instances (identity and relayed record rebuilt from
//!     the link's own join_request and kind 21 stream; the logged prefix).
//! Writes corpus/ah/report.json.

mod common;

use std::collections::{BTreeMap, HashMap};

use common::*;
use frontier_ah::bodies::SlotRef;
use frontier_ah::client::*;
use frontier_ah::host::*;
use frontier_ah::sense::{decode_sense_update, encode_sense_update};
use frontier_ah::sensor::*;
use frontier_codec::{Handle, Schema};
use serde_json::{json, Value as J};

#[derive(Default)]
struct Tally {
    /// check name -> (pass, total)
    counts: BTreeMap<String, (u64, u64)>,
    /// check name -> mismatch class -> (count, first example)
    classes: BTreeMap<String, BTreeMap<String, (u64, String)>>,
}

impl Tally {
    fn add(&mut self, check: &str, ok: bool, n: u64, class: impl FnOnce() -> (String, String)) {
        let e = self.counts.entry(check.to_string()).or_default();
        e.1 += n;
        if ok {
            e.0 += n;
        } else {
            let (c, ex) = class();
            let m = self
                .classes
                .entry(check.to_string())
                .or_default()
                .entry(c)
                .or_insert((0, ex));
            m.0 += n;
        }
    }
}

type SlotTable = HashMap<SlotRef, (Option<Handle>, Option<Handle>)>;

fn slot_table() -> SlotTable {
    let j: J = serde_json::from_str(&read_gz(&corpus_dir().join("slots.json.gz"))).unwrap();
    let h = |x: &J| {
        x.as_str()
            .map(|s| Handle(u32::from_str_radix(s, 16).unwrap()))
    };
    j.as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| {
            let p: Vec<&str> = k.split('/').collect();
            let slot = SlotRef::new(
                u32::from_str_radix(p[0], 16).unwrap(),
                p[1].parse().unwrap(),
                p[2].parse().unwrap(),
            );
            (slot, (h(&v[0]), h(&v[1])))
        })
        .collect()
}

/// the first path where two log-form values differ
fn diff_path(a: &J, b: &J, path: String) -> Option<String> {
    match (a, b) {
        (J::Object(x), J::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                match (x.get(k), y.get(k)) {
                    (Some(p), Some(q)) => {
                        if let Some(d) = diff_path(p, q, format!("{path}/{k}")) {
                            return Some(d);
                        }
                    }
                    _ => return Some(format!("{path}/{k} (only one side)")),
                }
            }
            None
        }
        (J::Array(x), J::Array(y)) if x.len() == y.len() => x
            .iter()
            .zip(y)
            .enumerate()
            .find_map(|(i, (p, q))| diff_path(p, q, format!("{path}[{i}]"))),
        _ if log_eq(a, b) => None,
        _ => Some(format!("{path}: ours {} python {}", short(a), short(b))),
    }
}

fn short(j: &J) -> String {
    j.to_string().chars().take(80).collect()
}

/// "14-15,19,22-30" -> indices; None when cut (activityhost `_ranges(...)[:400]`) or absent
fn ranges(f: &J) -> Option<Vec<u16>> {
    let s = f.get("indices")?.as_str()?;
    if s.len() >= 400 {
        return None;
    }
    let mut out = Vec::new();
    for part in s.split(',').filter(|p| !p.is_empty()) {
        let mut it = part.split('-');
        let a: u16 = it.next()?.parse().ok()?;
        let b: u16 = it.next().map(|x| x.parse().ok()).unwrap_or(Some(a))?;
        out.extend(a..=b);
    }
    Some(out)
}

fn prefix_eq(ours: &[u8], logged: &[u8], cut: bool) -> bool {
    if cut {
        ours.len() >= logged.len() && &ours[..logged.len()] == logged
    } else {
        ours == logged
    }
}

fn client_part(s: &Schema, slots: &SlotTable, t: &mut Tally) {
    let path = corpus_dir().join("client.jsonl.gz");
    let sense_of = |r: SlotRef| slots.get(&r).and_then(|x| x.1);
    for rec in gz_lines(&path) {
        let kind = ju(&rec["k"]) as u32;
        let body = hex(rec["b"].as_str().unwrap());
        let n = ju(&rec["n"]) as u64;
        if kind == 6 {
            let Some(py) = rec.get("s") else { continue };
            let ours = decode_sense_update(s, &body, sense_of);
            let ours = match ours {
                Ok(u) => u,
                Err(e) => {
                    t.add("c6 decode == python", false, n, || {
                        ("header error".into(), e.to_string())
                    });
                    continue;
                }
            };
            let rows: Vec<J> = ours
                .rows
                .iter()
                .map(|r| {
                    let mut o = json!({"bundle": format!("{:08X}", r.slot.bundle), "type": r.slot.slot_type, "index": r.slot.index});
                    if let Some(c) = r.changed {
                        o["changed"] = json!(c as u8);
                        if let Some(v) = &r.value {
                            o["value"] = log_json(v);
                        }
                        o["sequence"] = json!(r.sequence);
                    }
                    o
                })
                .collect();
            let mine = json!({"first": ours.first as u8, "epoch": ours.epoch, "flag": ours.flag as u8, "rows": rows});
            let theirs = json!({"first": py["first"], "epoch": py["epoch"], "flag": py["flag"], "rows": py["rows"]});
            let ok = log_eq(&mine, &theirs) && ours.stopped.is_some() == !py["stopped"].is_null();
            t.add("c6 decode == python", ok, n, || {
                let class = if ours.stopped.is_some() != !py["stopped"].is_null() {
                    format!(
                        "stopped: ours {:?} python {}",
                        ours.stopped.as_deref().map(|x| &x[..x.len().min(30)]),
                        short(&py["stopped"])
                    )
                } else {
                    diff_path(&mine, &theirs, String::new())
                        .unwrap_or_default()
                        .chars()
                        .take(90)
                        .collect()
                };
                (
                    class.split(": ours").next().unwrap_or("").to_string(),
                    format!("{} {}", rec["b"], class),
                )
            });
            if ours.stopped.is_none() {
                let back = encode_sense_update(s, &ours, sense_of)
                    .map(|b| b == body)
                    .unwrap_or(false);
                t.add("c6 re-encode == bytes", back, n, || {
                    ("re-encode".into(), rec["b"].to_string())
                });
            }
            continue;
        }
        if frontier_ah::kinds::c2h_definition(kind).is_none() {
            // kinds 15 / 22 have no located definition (ah_ref.C2H_DEF): the Python logs `definition: None` too
            t.add(
                &format!("c{kind:02} no definition (python neither)"),
                rec.get("v").is_none(),
                n,
                || ("python decoded it".into(), rec["b"].to_string()),
            );
            continue;
        }
        let decoded = decode_client(s, kind, &body);
        let b = match decoded {
            Ok(b) => b,
            Err(e) => {
                if let Some(u) = rec.get("u") {
                    // both fail: counted apart, with both errors (not a parity failure)
                    t.add(&format!("c{kind:02} undecodable by both"), false, n, || {
                        (
                            format!(
                                "ours: {}",
                                e.to_string().chars().take(70).collect::<String>()
                            ),
                            format!("python: {u} body {}", short(&rec["b"])),
                        )
                    });
                } else {
                    t.add(&format!("c{kind:02} decode"), false, n, || {
                        ("decode error".into(), format!("{e} {}", rec["b"]))
                    });
                }
                continue;
            }
        };
        t.add(
            &format!("c{kind:02} decode"),
            rec.get("u").is_none(),
            n,
            || {
                (
                    "python could not decode, we did".into(),
                    format!("{} {}", rec["u"], rec["b"]),
                )
            },
        );
        if let Some(v) = rec.get("v") {
            let mine = log_json(&b.value);
            let ok = log_eq(&mine, v);
            t.add(&format!("c{kind:02} value == python"), ok, n, || {
                let d = diff_path(&mine, v, String::new()).unwrap_or_default();
                (
                    d.split(": ours").next().unwrap_or("").to_string(),
                    format!("{} {d}", rec["b"]),
                )
            });
        }
        let back = match &b.image {
            Some(img) => encode_client(s, kind, img).ok(),
            None => Some(vec![0]),
        };
        // the client pads to a byte; anything after the decoded bits must be that padding
        let ok = back.as_deref() == Some(&body[..]);
        t.add(&format!("c{kind:02} re-encode == bytes"), ok, n, || {
            (
                "re-encode differs".into(),
                format!(
                    "{} ours {}",
                    rec["b"],
                    back.as_deref().map(to_hex).unwrap_or_default()
                ),
            )
        });
        if kind == 18 {
            if let Some(i) = rec.get("i") {
                let inc = incident(&b);
                let ints = i.get("ints");
                let want_ints: Option<Vec<i64>> = ints.and_then(J::as_array).and_then(|a| {
                    if a.iter().all(J::is_i64) {
                        Some(a.iter().map(|x| x.as_i64().unwrap()).collect())
                    } else {
                        None
                    }
                });
                if let Some(w) = want_ints {
                    let ok = inc.records.len() == 1 && inc.records[0] == w;
                    t.add("c18 incident ints == python", ok, n, || {
                        ("ints".into(), format!("{:?} vs {w:?}", inc.records))
                    });
                }
                if let Some(dh) = i.get("data_hex").and_then(J::as_str) {
                    let ok = dh.starts_with(&to_hex(&inc.data[..inc.data.len().min(256)]));
                    t.add("c18 incident data == python", ok, n, || {
                        ("data".into(), dh.to_string())
                    });
                }
                if let Some(ln) = i.get("loot_nonce").filter(|x| !x.is_null()) {
                    let ours = incident_loot_nonce(&inc.data);
                    let ok = ours.is_some_and(|o| {
                        o.serial as i128 == ju(&ln["serial"])
                            && o.kind as i128 == ju(&ln["kind"])
                            && o.id as i128 == ju(&ln["id"])
                    });
                    t.add("c18 loot nonce == python", ok, n, || {
                        ("nonce".into(), ln.to_string())
                    });
                }
            }
        }
    }
}

fn row_round_trip(s: &Schema, slots: &SlotTable, u: &SensorAuthUpdate, t: &mut Tally, n: u64) {
    for row in &u.rows {
        let Some(&(auth, sense)) = slots.get(&row.slot) else {
            t.add("s05 row decode (slot known)", false, n, || {
                ("slot not in any dump".into(), format!("{:?}", row.slot))
            });
            continue;
        };
        match decode_row_payload(s, &row.payload, auth, sense) {
            Ok(st) => {
                let back = encode_row_state(s, &st, auth, sense)
                    .map(|w| w == row.payload)
                    .unwrap_or(false);
                t.add("s05 row decode (slot known)", true, n, || unreachable!());
                t.add("s05 row re-encode == bits", back, n, || {
                    ("row re-encode".into(), format!("{:?}", row.slot))
                });
            }
            // NOTES_V2 V2-4: the Python's defend HUD rows before FR23-J (cosmo_defend_x360.py hud(), 2026-10-23) carried a Sense
            // bit for a slot with no Sense state (ED3C5B0A/32/x); with that one bit it is the slot's own payload
            Err(_) if sense.is_none() && spurious_sense_bit(s, &row.payload, auth) => {
                t.add("s05 row decode (slot known)", true, n, || unreachable!());
                t.add(
                    "s05 rows with the Python's spurious Sense bit (pre FR23-J defend HUD)",
                    false,
                    n,
                    || {
                        (
                            "one trailing 0 bit for a slot without Sense".into(),
                            format!("{:?}", row.slot),
                        )
                    },
                );
            }
            Err(e) => t.add("s05 row decode (slot known)", false, n, || {
                (
                    format!("{e}").chars().take(60).collect(),
                    format!("{:?} type {}", row.slot, row.slot.slot_type),
                )
            }),
        }
    }
}

/// the payload ends in one 0 bit and decodes exactly without it
fn spurious_sense_bit(s: &Schema, p: &frontier_codec::BitWriter, auth: Option<Handle>) -> bool {
    let n = p.bit_len();
    if n == 0 {
        return false;
    }
    let bytes = p.to_bytes();
    let last = n - 1;
    bytes[last / 8] >> (7 - last % 8) & 1 == 0
        && decode_row_payload(s, &trim_last_bit(p), auth, None).is_ok()
}

fn trim_last_bit(p: &frontier_codec::BitWriter) -> frontier_codec::BitWriter {
    let bytes = p.to_bytes();
    let mut r = frontier_codec::BitReader::new(&bytes);
    let mut w = frontier_codec::BitWriter::new();
    let mut left = p.bit_len() - 1;
    while left > 0 {
        let k = left.min(64) as u32;
        w.write(r.read(k).unwrap(), k).unwrap();
        left -= k as usize;
    }
    w
}

fn send_part(s: &Schema, slots: &SlotTable, t: &mut Tally) {
    let path = corpus_dir().join("send.jsonl.gz");
    for rec in gz_lines(&path) {
        let kind = ju(&rec["k"]) as u32;
        let step = rec["st"].as_str().unwrap_or("").to_string();
        let body = hex(rec["b"].as_str().unwrap());
        let cut = rec.get("t").is_some();
        let n = ju(&rec["n"]) as u64;
        let f = &rec["f"];
        let tag = format!("s{kind:02} {step}");
        // (b) round trips of whole bodies
        if !cut {
            if kind == 5 {
                match parse_sensor_auth_update(s, &body) {
                    Ok(u) => {
                        let back = u.encode(s).map(|b| b == body).unwrap_or(false);
                        t.add(&format!("{tag}: decode + encode == bytes"), back, n, || {
                            ("envelope re-encode".into(), rec["b"].to_string())
                        });
                        row_round_trip(s, slots, &u, t, n);
                    }
                    Err(e) => t.add(
                        &format!("{tag}: decode + encode == bytes"),
                        false,
                        n,
                        || (e.to_string(), rec["b"].to_string()),
                    ),
                }
            } else {
                let ok = decode_h2c(s, kind, &body)
                    .ok()
                    .flatten()
                    .and_then(|img| encode_h2c(s, kind, &img).ok())
                    .is_some_and(|b| b == body);
                t.add(&format!("{tag}: decode + encode == bytes"), ok, n, || {
                    ("re-encode".into(), rec["b"].to_string())
                });
            }
        }
        // (c) builders from the logged inputs
        let epoch = f.get("epoch").filter(|x| x.is_u64()).map(|x| ju(x) as u8);
        let when = f
            .get("activity_time")
            .filter(|x| x.is_u64())
            .map(|x| ju(x) as u32);
        let built: Option<Vec<u8>> = match (kind, step.as_str()) {
            (5, "tick") => Some(
                SensorAuthUpdate::idle(epoch.unwrap(), when.unwrap())
                    .encode(s)
                    .unwrap(),
            ),
            (2, "world_globals") => {
                Some(world_globals_state(s, f["tick_ms"].as_f64().unwrap(), true).unwrap())
            }
            (1, "activity_state") => {
                let states = f["bubble_states"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|x| ju(x) as i8)
                    .collect();
                let mut g =
                    GlobalActivityState::new(f["scenario"].as_str().unwrap().as_bytes(), states);
                g.activity_index = ju(&f["activity_index"]) as i16;
                g.s32_54 = ju(&f["start_bubble"]) as i32;
                let hx = |k: &str| {
                    f.get(k)
                        .and_then(J::as_str)
                        .map(|x| u32::from_str_radix(x.trim_start_matches("0x"), 16).unwrap())
                };
                g.activity_checksum = hx("activity_checksum").unwrap_or(0);
                g.family_checksum = hx("family_checksum").unwrap_or(0);
                g.server_time = f
                    .get("server_time")
                    .filter(|x| !x.is_null())
                    .map(|x| ju(x) as u64)
                    .unwrap_or(0);
                // activity_settings_x360 (NF5 / STRIKE-LV) fills the world list; its entries are not on this log line: taken from
                // the body (so this checks the list's encoding, not the handler's choice)
                if let Ok(Some(img)) = decode_h2c(s, 1, &body) {
                    let v = s.image_to_value(Handle(0x8080_0E76), &img).unwrap();
                    let list = v
                        .get(0)
                        .and_then(|g| g.get(0x60))
                        .and_then(|w| w.get(0x10))
                        .and_then(|l| l.get(0x10));
                    for e in list
                        .and_then(frontier_codec::Value::as_list)
                        .into_iter()
                        .flatten()
                        .flatten()
                    {
                        let hash = e
                            .get(0)
                            .and_then(frontier_codec::Value::as_int)
                            .unwrap_or(0) as u32;
                        if let Some(frontier_codec::Value::Poly {
                            definition: Some(d),
                            body: Some(b),
                        }) = e.get(0x10)
                        {
                            let x = b.get(0);
                            let value = match d.0 {
                                0x8080_0A25 => {
                                    SettingValue::Bool(x.and_then(|x| x.as_int()).unwrap_or(0) != 0)
                                }
                                0x8080_0D14 => {
                                    SettingValue::Real32(x.and_then(|x| x.as_real()).unwrap_or(0.0))
                                }
                                0x8080_0BDC => {
                                    SettingValue::S32(x.and_then(|x| x.as_int()).unwrap_or(0) as i32)
                                }
                                _ => {
                                    SettingValue::U32(x.and_then(|x| x.as_int()).unwrap_or(0) as u32)
                                }
                            };
                            g.settings.push(ActivitySetting { hash, value });
                        }
                    }
                }
                Some(g.encode(s).unwrap())
            }
            (5, "authority_update")
            | (5, "abdicate_release")
            | (5, "abdicate_regrant")
            | (5, "regrant_after_entry")
                if f.get("authority").is_some() && f.get("promote").is_some() =>
            {
                // bubble count from the body's own table (not logged on this line); entries and promote from the log
                let count = parse_sensor_auth_update(s, &body).ok().and_then(|u| {
                    u.authority
                        .and_then(|a| a.table)
                        .map(|img| i32::from_be_bytes(img.bytes[0..4].try_into().unwrap()))
                });
                let entries = f["authority"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(b, e)| {
                        let m = e[0]
                            .as_str()
                            .map(|m| hex(m).try_into().unwrap())
                            .unwrap_or([0u8; 8]);
                        (
                            b.parse().unwrap(),
                            AuthorityEntry {
                                machine: Some(m),
                                sequence: Some(ju(&e[1]) as u16),
                                flag: false,
                            },
                        )
                    })
                    .collect();
                let table = AuthorityTable {
                    bubble_count: count,
                    entries,
                };
                Some(
                    SensorAuthUpdate {
                        epoch: epoch.unwrap(),
                        activity_time: when.unwrap(),
                        authority: Some(AuthorityPart {
                            promote: promote_mask(
                                f["promote"].as_array().unwrap().iter().map(|x| ju(x) as u8),
                            ),
                            table: Some(table.image(s).unwrap()),
                        }),
                        snapshot: false,
                        rows: vec![],
                    }
                    .encode(s)
                    .unwrap(),
                )
            }
            (0, "entity_slots") if f["slots"].as_str() == Some("all 12288") => {
                Some(entity_slots_allocated(s, None).unwrap())
            }
            (0, _) => ranges(f).map(|v| entity_slots_allocated(s, Some(&v)).unwrap()),
            (23, _) => ranges(f).map(|v| {
                claim(
                    s,
                    ju(&f["epoch"]) as u8,
                    &EntityMask::from_indices(v),
                    ju(&f["owner"]) as u8,
                )
                .unwrap()
            }),
            (24, _) if f.get("owner").is_some() => ranges(f).map(|v| {
                purge(
                    s,
                    ju(&f["owner"]) as u8,
                    ju(&f["sequence"]) as u8,
                    &EntityMask::from_indices(v),
                )
                .unwrap()
            }),
            _ => None,
        };
        if let Some(out) = built {
            let ok = prefix_eq(&out, &body, cut);
            let check = format!(
                "{tag}: builder(logged inputs) == {}",
                if cut {
                    "logged 512-byte prefix"
                } else {
                    "bytes"
                }
            );
            t.add(&check, ok, n, || {
                let i = out
                    .iter()
                    .zip(&body)
                    .position(|(a, b)| a != b)
                    .unwrap_or(out.len().min(body.len()));
                (
                    format!("differs (len ours {} logged {})", out.len(), body.len()),
                    format!("{} at byte {i}", rec["b"]),
                )
            });
        }
    }
}

fn ctx_part(s: &Schema, t: &mut Tally) {
    for rec in gz_lines(&corpus_dir().join("ctx.jsonl.gz")) {
        if let Some(stream) = rec.get("stream") {
            let mut record = ClientRecord::default();
            let mut based = false;
            for item in stream.as_array().unwrap() {
                let Ok(b) = decode_client(s, 21, &hex(item[0].as_str().unwrap())) else {
                    t.add("c21 stream: transfer == python", false, 1, || {
                        ("decode".into(), item[0].to_string())
                    });
                    continue;
                };
                let tr = record.apply(&b.value);
                // the link's first (full) record carries +0xB8 +0; a stream that starts after it (the log rotated while the link
                // lived: extract_corpus.py reads the files in name order) cannot reproduce the merged state
                based |= b.value.get(0xB8).and_then(|x| x.get(0)).is_some();
                let py = &item[1];
                let mine = tr.map(|x| {
                    json!({"destination": x.destination, "source": x.source, "sequence": x.sequence, "sub_stage": x.sub_stage})
                });
                let ok = match (&mine, py.is_null()) {
                    (None, true) => true,
                    (Some(m), false) => m == py,
                    _ => false,
                };
                let check = if based {
                    "c21 stream: transfer == python"
                } else {
                    "c21 stream (before the link's first full record is in the log): transfer == python"
                };
                t.add(check, ok, 1, || {
                    (
                        "transfer differs".into(),
                        format!("ours {mine:?} python {py}"),
                    )
                });
            }
            continue;
        }
        // a one-member membership: identity from the link's join_request, relayed record = merge of its kind 21 stream
        let f = &rec["f"];
        let body = hex(rec["b"].as_str().unwrap());
        let cut = rec["t"].as_bool().unwrap_or(false);
        let mi = f
            .get("member_index")
            .filter(|x| !x.is_null())
            .map(|x| ju(x) as u8)
            .unwrap_or(0);
        let Ok(jb) = decode_client(s, 3, &hex(rec["join"].as_str().unwrap())) else {
            continue;
        };
        let Ok(join) = join_request(&jb) else {
            continue;
        };
        let mut record = ClientRecord::default();
        for k in rec["k21"].as_array().unwrap() {
            if let Ok(b) = decode_client(s, 21, &hex(k.as_str().unwrap())) {
                record.apply(&b.value);
            }
        }
        let rows = f
            .get("rows")
            .and_then(J::as_array)
            .into_iter()
            .flatten()
            .map(|r| {
                AckRow::new(
                    ju(&r["id"]) as i32,
                    r["ack"]
                        .as_object()
                        .unwrap()
                        .iter()
                        .map(|(k, v)| (k.parse().unwrap(), ju(v) as u8))
                        .collect(),
                )
            })
            .collect();
        let transfer = f
            .get("transfer_order")
            .filter(|x| !x.is_null())
            .map(|o| TransferOrder {
                state: ju(&o["state"]) as i8,
                sync: ju(&o["sync"]) as u8,
                handle: ju(&o["bubble"]) as i32,
                zone: o
                    .get("zone")
                    .map(|z| ju(z) as u32)
                    .unwrap_or(frontier_ah::kinds::NO_HASH),
            });
        let m = Membership {
            generation: ju(&f["generation"]) as u32,
            second: 1,
            members: vec![(mi, join.identity)],
            client_data: record
                .value
                .map(|v| {
                    vec![MemberRecord {
                        index: mi,
                        record: v,
                        sync_override: None,
                    }]
                })
                .unwrap_or_default(),
            masks: None,
            block: f
                .get("epoch")
                .filter(|x| !x.is_null())
                .map(|e| MembershipBlock {
                    epoch: ju(e) as u8,
                    rows,
                    block_byte: None,
                    transfer,
                    mm_host: None,
                }),
        };
        let out = m.encode(s);
        let ok = out.as_ref().is_ok_and(|o| prefix_eq(o, &body, cut));
        // on a mismatch: is it the relayed record (the log says whether the Python relayed one; the same bytes without ours?)
        let relayed_logged = f.get("client_data_relayed").and_then(J::as_bool);
        let ours_relays = !m.client_data.is_empty();
        let without = Membership {
            client_data: vec![],
            ..m.clone()
        }
        .encode(s)
        .ok();
        t.add(
            &format!(
                "s11 membership (one member): builder == logged {}",
                if cut { "prefix" } else { "bytes" }
            ),
            ok,
            1,
            || {
                let o = out.clone().unwrap_or_default();
                let i = o.iter().zip(&body).position(|(a, b)| a != b).unwrap_or(0);
                let matches_without = without.as_deref().is_some_and(|w| prefix_eq(w, &body, cut));
                (
                    format!(
                        "relayed record: python logged {relayed_logged:?}, ours relays {ours_relays}; without ours the prefix {}",
                        if matches_without { "MATCHES" } else { "still differs" }
                    ),
                    format!("gen {} at byte {i}", f["generation"]),
                )
            },
        );
    }
}

#[test]
#[ignore]
fn corpus_parity() {
    if !corpus_dir().join("client.jsonl.gz").exists() {
        eprintln!("SKIP: no corpus (run tools/extract_corpus.py)");
        return;
    }
    let s = Schema::embedded().unwrap();
    let slots = slot_table();
    let mut t = Tally::default();
    client_part(s, &slots, &mut t);
    send_part(s, &slots, &mut t);
    ctx_part(s, &mut t);
    let mut report = serde_json::Map::new();
    for (k, (p, n)) in &t.counts {
        eprintln!("{p:>9} / {n:<9} {k}");
        let classes: BTreeMap<_, _> = t
            .classes
            .get(k)
            .map(|m| {
                m.iter()
                    .map(|(c, (cnt, ex))| (c.clone(), json!({"count": cnt, "example": ex})))
                    .collect()
            })
            .unwrap_or_default();
        for (c, v) in &classes {
            eprintln!(
                "            {:>8}  {c}  e.g. {}",
                v["count"],
                short(&v["example"])
            );
        }
        report.insert(
            k.clone(),
            json!({"pass": p, "total": n, "mismatch_classes": classes}),
        );
    }
    std::fs::write(
        corpus_dir().join("report.json"),
        serde_json::to_string_pretty(&J::Object(report)).unwrap(),
    )
    .unwrap();
}
