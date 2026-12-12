//! The sign-on POST (`/SignOn?platform=xenon&build=41375...`): handlers/signon.py with the 360 overlay
//! XeniaDestiny/server/handlers/signon_x360.py (matchmaking playlist slots, CQ2).
//!
//! Reply (handlers/signon.json, nanopb table 0x11CA300; client side game/BAP_SIGNIN.md 5.1, game/CONNECT_STATES.md 4.1):
//! ```text
//! 1: varint 0 (success)
//! 2: { 1: 16 zero bytes | 2: envelope AES key[16] | 3: envelope HMAC key[16] | 4: token[32] (echoed in BAP 0x19)
//!      5: expiry (unix seconds, now + 86400) | 6: BAP gateway IPv4 (first octet in the low byte) | 7: gateway port }
//! 4: { 1: config id | 2: config version | 3: Engine Configuration {1: {2: manifest URL, 3: GUID}, 5: {7, 8, 9: ms}}
//!      [+ the playlist slots of signon_x360.py: fields 44 + 3k, 45 + 3k, 46 + 3k] }
//! ```
//! The Python's "random" fields are drawn once per server process (pb.py `_RANDOM`), so every sign-on of a process hands out
//! the same keys and token: [`SignonTicket::random`] at start, reused for every reply.

use std::net::Ipv4Addr;

use serde_json::{json, Value};

use super::manifest::{
    engine_configuration, signon_field4, ManifestFile, FALLBACK_GUID, MAX_GUID, MAX_URL,
};
use super::{HttpRequest, HttpResponse};
use crate::bap::EnvelopeKeys;
use crate::note::{opt, Note};
use crate::{hex, pb, Entropy};

/// The success ticket (reply field 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignonTicket {
    /// 2.1, no known use (zeros)
    pub id: [u8; 16],
    pub keys: EnvelopeKeys,
    pub token: Vec<u8>,
    /// 2.5 = now + this many seconds
    pub expiry_secs: i64,
    /// 2.6 / 2.7: the BAP gateway (any address works behind the gateway's funnel; 198.19.0.1:7500 by default)
    pub gateway_ip: Ipv4Addr,
    pub gateway_port: u64,
}

impl SignonTicket {
    /// signon.json's defaults with the random fields drawn in the Python's order (2.2, 2.3, 2.4: 16 + 16 + 32 bytes).
    pub fn random(entropy: &mut dyn Entropy) -> Self {
        let mut aes_key = [0u8; 16];
        let mut hmac_key = [0u8; 16];
        let mut token = vec![0u8; 32];
        entropy.fill(&mut aes_key);
        entropy.fill(&mut hmac_key);
        entropy.fill(&mut token);
        Self {
            id: [0; 16],
            keys: EnvelopeKeys { aes_key, hmac_key },
            token,
            expiry_secs: 86_400,
            gateway_ip: Ipv4Addr::new(198, 19, 0, 1),
            gateway_port: 7500,
        }
    }

    /// The reply's fields 1 and 2 (signon.json "message"), encoded as pb.py `encode_message` does.
    pub fn encode(&self, now_unix: i64) -> Vec<u8> {
        let ip_le = u32::from_le_bytes(self.gateway_ip.octets()) as u64;
        let ticket = [
            pb::bytes_field(1, &self.id),
            pb::bytes_field(2, &self.keys.aes_key),
            pb::bytes_field(3, &self.keys.hmac_key),
            pb::bytes_field(4, &self.token),
            pb::varint_field(5, (now_unix + self.expiry_secs) as u64),
            pb::varint_field(6, ip_le),
            pb::varint_field(7, self.gateway_port),
        ]
        .concat();
        [pb::varint_field(1, 0), pb::bytes_field(2, &ticket)].concat()
    }
}

/// The `signon` rule settings (handlers/signon.py SETTINGS + signon_x360.py `xdr_mm_slots`).
#[derive(Debug, Clone, PartialEq)]
pub struct SignonConfig {
    /// false: no field 4 at all (the pre-manifest behaviour)
    pub engine_config: bool,
    /// `None` = "auto": http://<Host header><port unless 0 / 80 / 443><manifest_path>
    pub manifest_url: Option<String>,
    pub manifest_path: String,
    /// `None` = "auto": the manifest file's GUID ([`FALLBACK_GUID`] without one)
    pub manifest_guid: Option<String>,
    /// Engine Configuration 5.7 Demonware connect, 5.8 BAP sign-in, 5.9 account login; `None` = the client's defaults
    pub timeouts_ms: Option<Vec<u64>>,
    pub config_id: u64,
    pub config_version: u64,
    /// signon_x360.py `xdr_mm_slots` as the setting holds it ([[row, quorum, timeout_s], ...] or objects)
    pub mm_slots: Option<Value>,
    pub status: u16,
}

impl Default for SignonConfig {
    fn default() -> Self {
        Self {
            engine_config: true,
            manifest_url: None,
            manifest_path: "/content_manifest/manifest_en.pb".into(),
            manifest_guid: None,
            timeouts_ms: Some(vec![10000, 30000, 60000]),
            config_id: 1,
            config_version: 1,
            mm_slots: None,
            status: 200,
        }
    }
}

/// Where the request came from (the server core's view: the SRE1 preamble and the TLS state).
#[derive(Debug, Clone, Default)]
pub struct Origin<'a> {
    /// the preamble's hostname (the conn's host); the Host header wins when present
    pub conn_host: &'a str,
    /// the preamble's address and port
    pub ip: &'a str,
    pub port: u16,
    pub tls: bool,
}

/// What a sign-on produced.
#[derive(Debug, Clone)]
pub struct SignonOutput {
    pub response: HttpResponse,
    /// (token, keys) for the BAP hello lookup ([`crate::bap::SignonRegistry::put`])
    pub credentials: Option<(Vec<u8>, EnvelopeKeys)>,
    /// (GUID, URL) the manifest GET must serve (registry "manifest"/"current")
    pub manifest_current: Option<(String, String)>,
    pub notes: Vec<Note>,
}

/// The per-request facts of a sign-on that are not in the request.
#[derive(Debug, Clone, Copy, Default)]
pub struct SignonContext {
    /// the clock (the ticket's expiry is now + `expiry_secs`)
    pub now_unix: i64,
    /// this process's sign-on count (the note's `n`)
    pub n: u64,
    /// the 360 overlay still logs its `signon_mm_slots` line (it stops after 50 per process)
    pub log_mm_slots: bool,
}

/// handlers/signon.py `handle` + signon_x360.py. `manifest` = the file the sign-on rule names (its `manifest_file`, by
/// default destiny_re's game/manifest/manifest_en.pb) or (path, load error).
pub fn signon(
    req: &HttpRequest,
    origin: &Origin<'_>,
    ticket: &SignonTicket,
    cfg: &SignonConfig,
    manifest: Result<&ManifestFile, (&str, &str)>,
    ctx: SignonContext,
) -> SignonOutput {
    let SignonContext {
        now_unix,
        n,
        log_mm_slots,
    } = ctx;
    let host = if req.host().is_empty() {
        origin.conn_host
    } else {
        req.host()
    };
    let params: serde_json::Map<String, Value> = req
        .params()
        .into_iter()
        .map(|(k, v)| (k, Value::from(v)))
        .collect();
    let headers: serde_json::Map<String, Value> = req
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), Value::from(v.clone())))
        .collect();
    let mut notes = vec![Note::new("signon_request")
        .with("n", n)
        .with("host", host)
        .with("tls", origin.tls)
        .with("method", req.method.clone())
        .with("path", req.path.clone())
        .with("query", req.query.clone())
        .with("params", Value::Object(params))
        .with("headers", Value::Object(headers))
        .with("body_size", req.body.len())
        .with("body_hex", hex(&req.body))
        .with(
            "body_protobuf",
            if req.body.is_empty() {
                Value::Null
            } else {
                pb::try_decode(&req.body)
            },
        )];

    let mut body = ticket.encode(now_unix);
    let mut engine = serde_json::Map::new();
    let mut manifest_current = None;
    if !cfg.engine_config {
        engine.insert("sent".into(), json!(false));
        engine.insert(
            "reason".into(),
            json!("rule setting engine_config is false"),
        );
    } else {
        let (file_guid, path, ok, err) = match manifest {
            Ok(f) => (f.guid.clone(), f.path.clone(), true, None),
            Err((p, e)) => (None, p.to_string(), false, Some(e.to_string())),
        };
        let guid = cfg
            .manifest_guid
            .clone()
            .unwrap_or_else(|| file_guid.unwrap_or_else(|| FALLBACK_GUID.to_string()));
        let url = cfg.manifest_url.clone().unwrap_or_else(|| {
            let h = if !host.is_empty() {
                host
            } else if !origin.ip.is_empty() {
                origin.ip
            } else {
                "localhost"
            };
            let port = if matches!(origin.port, 0 | 80 | 443) {
                String::new()
            } else {
                format!(":{}", origin.port)
            };
            let p = &cfg.manifest_path;
            format!(
                "http://{h}{port}{}",
                if p.starts_with('/') {
                    p.clone()
                } else {
                    format!("/{p}")
                }
            )
        });
        engine.insert("sent".into(), json!(true));
        engine.insert("manifest_url".into(), json!(url));
        engine.insert("manifest_guid".into(), json!(guid));
        engine.insert("timeouts_ms".into(), opt(cfg.timeouts_ms.clone()));
        engine.insert("manifest_file".into(), json!(path));
        engine.insert("manifest_ok".into(), json!(ok));
        let mut problems: Vec<String> = Vec::new();
        match (manifest, err) {
            (Ok(f), _) => {
                engine.insert("manifest_entries".into(), json!(f.count));
                problems.extend(f.problems.iter().cloned());
            }
            (Err(_), Some(e)) => problems.push(format!(
                "{e} - the URL is handed out anyway and its GET will fail (client: 0x7B)"
            )),
            _ => {}
        }
        if url.chars().count() > MAX_URL {
            problems.push(format!(
                "URL is {} characters, the client's field holds {MAX_URL}",
                url.chars().count()
            ));
        }
        if guid.chars().count() > MAX_GUID {
            problems.push(format!(
                "GUID is {} characters, the client's field holds {MAX_GUID}",
                guid.chars().count()
            ));
        }
        if !problems.is_empty() {
            engine.insert("problems".into(), json!(problems));
        }
        let blob = engine_configuration(&url, &guid, cfg.timeouts_ms.as_deref());
        let field = signon_field4(cfg.config_id, cfg.config_version, &blob);
        engine.insert("engine_configuration_size".into(), json!(blob.len()));
        engine.insert("field4_size".into(), json!(field.len()));
        body.extend(field);
        manifest_current = Some((guid, url));
        if !problems.is_empty() {
            notes.push(
                Note::new("signon_manifest_error")
                    .with("problems", json!(problems))
                    .with("manifest_file", path)
                    .with(
                        "hint",
                        "see server/README.md 'Content manifest'; the file is game-modding's game/manifest/manifest_en.pb \
                         (tools/make_manifest.py)",
                    ),
            );
        }
    }
    let creds = Some((ticket.token.clone(), ticket.keys));
    notes.push(
        Note::new("signon_reply")
            .with("status", cfg.status)
            .with("body_size", body.len())
            .with("body_hex", hex(&body))
            .with("body_protobuf", pb::try_decode(&body))
            .with("bap_credentials_registered", true)
            .with("bap_token", hex(&ticket.token))
            .with("engine_config", Value::Object(engine))
            .with("unverified", true),
    );

    if let Some(value) = cfg.mm_slots.as_ref().filter(|v| is_truthy(v)) {
        let (rows, problems) = parse_slots(value);
        let mut desc = serde_json::Map::new();
        if rows.is_empty() {
            desc.insert("added".into(), json!(false));
            desc.insert("reason".into(), json!("no valid row"));
        } else {
            match add_slots(&body, &rows) {
                Ok((b, d)) => {
                    body = b;
                    desc = d;
                }
                Err(e) => {
                    desc.insert("added".into(), json!(false));
                    desc.insert("reason".into(), json!(format!("reply not decodable: {e}")));
                }
            }
        }
        if log_mm_slots {
            let mut note = Note::new("signon_mm_slots")
                .with("problems", if problems.is_empty() { Value::Null } else { json!(problems) })
                .with("unverified", true)
                .with("hint", "XeniaDestiny handlers/signon_x360.py: Engine Configuration playlist slots (research/pvp/NOTES_CQ2.md)");
            for (k, v) in desc {
                note.fields.push((leak_key(&k), v));
            }
            notes.push(note);
        }
    }
    let response = HttpResponse {
        status: cfg.status,
        reason: None,
        headers: vec![("Content-Type".into(), "application/x-protobuf".into())],
        body,
        close: false,
        no_content_length: false,
    };
    SignonOutput {
        response,
        credentials: creds,
        manifest_current,
        notes,
    }
}

fn leak_key(k: &str) -> &'static str {
    match k {
        "added" => "added",
        "reason" => "reason",
        "rows" => "rows",
        "engine_configuration_size" => "engine_configuration_size",
        "body_size" => "body_size",
        _ => "detail",
    }
}

fn is_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
    }
}

/// Python's `repr` of a JSON value (the `%r` of signon_x360.py's problem lines): `[1, 2]`, `{'row': 2}`, `'x'`, `True`, `None`.
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")),
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("'{k}': {}", py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// signon_x360.py MAX_SLOTS: the client has five playlist slots.
pub const MAX_SLOTS: usize = 5;

/// One playlist slot: (activity row, quorum, time-out seconds).
pub type SlotRow = (u64, u64, u64);

fn int_of(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.trunc() as i64)),
        Value::Bool(b) => Some(*b as i64),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// signon_x360.py `parse_slots`: the setting -> (rows, problems); a bad item is skipped and named, more than five are cut.
pub fn parse_slots(value: &Value) -> (Vec<SlotRow>, Vec<String>) {
    let mut rows: Vec<SlotRow> = Vec::new();
    let mut problems = Vec::new();
    let Some(items) = value.as_array() else {
        return (rows, vec!["xdr_mm_slots is not a list".into()]);
    };
    for item in items {
        let parsed = if let Some(o) = item.as_object() {
            match o.get("row").and_then(int_of) {
                Some(row) => {
                    let q = o.get("quorum").map(int_of).unwrap_or(Some(0));
                    let t = o.get("timeout_s").map(int_of).unwrap_or(Some(0));
                    q.zip(t).map(|(q, t)| (row, q, t))
                }
                None => None,
            }
        } else if let Some(a) = item.as_array() {
            let mut v: Vec<Option<i64>> = a.iter().map(int_of).collect();
            v.extend([Some(0), Some(0)]);
            match (v[0], v[1], v[2]) {
                (Some(r), Some(q), Some(t)) if !a.is_empty() => Some((r, q, t)),
                _ => None,
            }
        } else {
            None
        };
        let Some((row, quorum, timeout)) = parsed else {
            problems.push(format!(
                "not a [row, quorum, timeout_s] item: {}",
                py_repr(item)
            ));
            continue;
        };
        if row < 0 || quorum < 0 || timeout < 0 || quorum > 20 || timeout > 600 {
            problems.push(format!(
                "out of range (row >= 0, quorum 0..20, timeout_s 0..600): {}",
                py_repr(item)
            ));
            continue;
        }
        if rows.iter().any(|r| r.0 == row as u64) {
            problems.push(format!("row {row} named twice: the first item is kept"));
            continue;
        }
        rows.push((row as u64, quorum as u64, timeout as u64));
    }
    if rows.len() > MAX_SLOTS {
        let left: Vec<u64> = rows[MAX_SLOTS..].iter().map(|r| r.0).collect();
        problems.push(format!(
            "the client has {MAX_SLOTS} slots: rows {left:?} are left out"
        ));
        rows.truncate(MAX_SLOTS);
    }
    (rows, problems)
}

/// signon_x360.py `slot_fields`: the bytes of Engine Configuration fields 44.. for slots 0..
pub fn slot_fields(rows: &[SlotRow]) -> Vec<u8> {
    let mut out = Vec::new();
    for (k, &(act, quorum, timeout)) in rows.iter().take(MAX_SLOTS).enumerate() {
        let k = k as u64;
        let mut slot = pb::varint_field(1, act);
        if timeout != 0 {
            slot.extend(pb::varint_field(37, timeout));
        }
        out.extend(pb::bytes_field(44 + 3 * k, &slot));
        for team in 0..2 {
            let body = if quorum != 0 {
                pb::varint_field(1, quorum)
            } else {
                Vec::new()
            };
            out.extend(pb::bytes_field(45 + 3 * k + team, &body));
        }
    }
    out
}

/// signon_x360.py `add_slots`: appends the slot fields to the reply's field 4.3. -> (body, description for the note)
pub fn add_slots(
    body: &[u8],
    rows: &[SlotRow],
) -> Result<(Vec<u8>, serde_json::Map<String, Value>), String> {
    let top = pb::top_level(body)?;
    let mut desc = serde_json::Map::new();
    let f4: Vec<usize> = top
        .iter()
        .enumerate()
        .filter(|(_, f)| f.number == 4 && f.wire == 2)
        .map(|(i, _)| i)
        .collect();
    if f4.len() != 1 {
        desc.insert("added".into(), json!(false));
        desc.insert(
            "reason".into(),
            json!(format!(
                "the reply has {} field-4 entries (body_hex reply or engine_config off)",
                f4.len()
            )),
        );
        return Ok((body.to_vec(), desc));
    }
    let pb::FieldValue::Bytes(f4_value) = &top[f4[0]].value else {
        return Ok((body.to_vec(), desc));
    };
    let inner = pb::top_level(f4_value)?;
    let last = |n: u64| {
        inner
            .iter()
            .rev()
            .find(|f| f.number == n)
            .map(|f| f.value.clone())
    };
    let Some(pb::FieldValue::Bytes(engine)) = last(3) else {
        desc.insert("added".into(), json!(false));
        desc.insert(
            "reason".into(),
            json!("field 4 carries no Engine Configuration (4.3)"),
        );
        return Ok((body.to_vec(), desc));
    };
    if pb::top_level(&engine)?.iter().any(|f| f.number >= 44) {
        desc.insert("added".into(), json!(false));
        desc.insert(
            "reason".into(),
            json!("the Engine Configuration has fields >= 44 already: left as it is"),
        );
        return Ok((body.to_vec(), desc));
    }
    let int = |v: Option<pb::FieldValue>| match v {
        Some(pb::FieldValue::Varint(x)) => x,
        _ => 1,
    };
    let blob = [engine, slot_fields(rows)].concat();
    let field = signon_field4(int(last(1)), int(last(2)), &blob);
    let out: Vec<u8> = top
        .iter()
        .enumerate()
        .flat_map(|(i, f)| {
            if i == f4[0] {
                field.clone()
            } else {
                f.raw.clone()
            }
        })
        .collect();
    desc.insert("added".into(), json!(true));
    desc.insert(
        "rows".into(),
        json!(rows.iter().map(|r| vec![r.0, r.1, r.2]).collect::<Vec<_>>()),
    );
    desc.insert("engine_configuration_size".into(), json!(blob.len()));
    desc.insert("body_size".into(), json!(out.len()));
    Ok((out, desc))
}
