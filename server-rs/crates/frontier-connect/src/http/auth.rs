//! Demonware cross-authentication: `POST .../auth/` -> JSON (handlers/auth.py; the 360 overlay
//! XeniaDestiny/server/handlers/auth_x360.py; server/research/demonware_auth.md).
//!
//! Request (JSON, string values): `extra_data` (a JSON string; PS3: {"token": base64 NP ticket}, 360: {"version": "0"}),
//! `title_id`, `auth_task`, `iv_seed`. Reply, numbers as numbers:
//! `{"auth_task": 19 (PS3) / 43 (360), "code": 700, "iv_seed": <echo>, "client_ticket": b64, "server_ticket": b64
//!   [, "extra_data": "{\"dpi\":\"xdr-local\"}" (360 only: bdAuthXenon reads its "dpi", FINDINGS X71)]}`.
//! Tickets = a byte-packed bdAuthTicket, little endian: `0 u32 magic | 4 u8 type | 5 u32 title id | 9 u32 issued |
//! 13 u32 expires | 17 u64 licence | 25 u64 user id | 33 char[64] user name | 97 u8[24] session key`, zero-padded to the
//! ticket size (360: 128 / 128; PS3: client 145, server 128). The magic is the image's constant 0xEFBDADDE (360 0x820D3C20 =
//! PS3 0x127ABC8; the Python reads it from the EBOOT, here it is configuration: [`AUTH_TICKET_MAGIC`]).

use base64::Engine as _;
use serde_json::Value;

use super::HttpResponse;
use crate::note::{opt, Note};

/// The auth-ticket magic of build 41375 (prod `dw_auth_reply` lines: "magic": "0xefbdadde").
pub const AUTH_TICKET_MAGIC: u32 = 0xEFBD_ADDE;
pub const SESSION_KEY_OFFSET: usize = 97;
pub const SESSION_KEY_SIZE: usize = 24;

/// A setting that is a number or "echo" (the request's value).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EchoOr {
    Echo,
    Value(i64),
}

/// The `demonware-auth` rule settings (handlers/auth.py DEFAULTS + the 360 overlay's `dpi` / `extra_data_x360`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthConfig {
    /// 700: the only value handleReply accepts
    pub code: i64,
    pub server_ticket_size: usize,
    pub client_ticket_size: usize,
    pub iv_seed: EchoOr,
    /// the reply task id the dispatcher expects: PS3 19, 360 43 (rules_patch_x360.json)
    pub auth_task: EchoOr,
    /// `None` = the EBOOT could not be read (the Python then writes 0 and logs `dw_auth_no_magic`)
    pub magic: Option<u32>,
    pub client_ticket: Option<Vec<u8>>,
    pub server_ticket: Option<Vec<u8>>,
    pub session_key: Option<Vec<u8>>,
    /// a number, or `None` = "echo" the request's title_id
    pub ticket_title_id: Option<u32>,
    pub ticket_type: u8,
    pub ticket_time_issued: u32,
    pub ticket_time_expires: u32,
    pub ticket_license_id: u64,
    pub ticket_user_id: u64,
    pub ticket_username: String,
    /// 360: add `extra_data` = {"dpi": dpi} (`extra_data_x360`, default true on the 360 world); `None` = the PS3 reply
    pub dpi: Option<String>,
}

impl AuthConfig {
    /// handlers/auth.py DEFAULTS (the PS3 reply).
    pub fn ps3() -> Self {
        Self {
            code: 700,
            server_ticket_size: 128,
            client_ticket_size: 145,
            iv_seed: EchoOr::Echo,
            auth_task: EchoOr::Value(19),
            magic: Some(AUTH_TICKET_MAGIC),
            client_ticket: None,
            server_ticket: None,
            session_key: None,
            ticket_title_id: Some(0),
            ticket_type: 0,
            ticket_time_issued: 0,
            ticket_time_expires: 0,
            ticket_license_id: 0,
            ticket_user_id: 0,
            ticket_username: String::new(),
            dpi: None,
        }
    }

    /// The 360 world's settings (rules_patch_x360.json: auth_task 43, client_ticket_size 128; auth_x360.py: dpi "xdr-local").
    pub fn x360() -> Self {
        Self {
            auth_task: EchoOr::Value(43),
            client_ticket_size: 128,
            dpi: Some("xdr-local".into()),
            ..Self::ps3()
        }
    }
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self::x360()
    }
}

/// handlers/auth.py `_ticket`: the override bytes, or the bdAuthTicket layout; cut / zero-padded to `size`.
pub fn ticket(
    size: usize,
    magic: Option<u32>,
    override_bytes: Option<&[u8]>,
    cfg: &AuthConfig,
    title_id: u32,
) -> Vec<u8> {
    let mut blob = match override_bytes {
        Some(b) => b.to_vec(),
        None => {
            let mut b = Vec::with_capacity(121);
            b.extend_from_slice(&magic.unwrap_or(0).to_le_bytes());
            b.push(cfg.ticket_type);
            b.extend_from_slice(&title_id.to_le_bytes());
            b.extend_from_slice(&cfg.ticket_time_issued.to_le_bytes());
            b.extend_from_slice(&cfg.ticket_time_expires.to_le_bytes());
            b.extend_from_slice(&cfg.ticket_license_id.to_le_bytes());
            b.extend_from_slice(&cfg.ticket_user_id.to_le_bytes());
            let mut name = cfg.ticket_username.as_bytes().to_vec();
            // the Python cuts the UTF-8 bytes at 63 and pads to 64
            name.truncate(63);
            name.resize(64, 0);
            b.extend_from_slice(&name);
            let mut key = cfg.session_key.clone().unwrap_or_default();
            key.truncate(SESSION_KEY_SIZE);
            key.resize(SESSION_KEY_SIZE, 0);
            b.extend_from_slice(&key);
            b
        }
    };
    blob.truncate(size);
    blob.resize(size, 0);
    blob
}

/// The request's fields (all strings in the client's JSON).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthRequest {
    pub title_id: Option<String>,
    pub auth_task: Option<String>,
    pub iv_seed: Option<String>,
    /// length of the base64 NP ticket in extra_data.token (PS3), 0 when absent
    pub token_decoded_len: usize,
    /// the parse error (the Python's `dw_auth_request_unparsed`)
    pub unparsed: Option<String>,
    /// valid JSON but not an object: the Python handler raises (AttributeError)
    pub not_object: bool,
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    match v.get(key)? {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

/// Parses the request body as handlers/auth.py does.
pub fn parse_request(body: &[u8]) -> AuthRequest {
    let mut out = AuthRequest::default();
    let parsed: Result<Value, String> = std::str::from_utf8(body)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(t).map_err(|e| e.to_string()));
    let v = match parsed {
        Ok(v @ Value::Object(_)) => v,
        Ok(_) => {
            // the Python calls .get on it: AttributeError, the handler raises
            out.not_object = true;
            return out;
        }
        Err(e) => {
            out.unparsed = Some(e);
            return out;
        }
    };
    out.title_id = str_field(&v, "title_id");
    out.auth_task = str_field(&v, "auth_task");
    out.iv_seed = str_field(&v, "iv_seed");
    let extra = v.get("extra_data").and_then(Value::as_str).unwrap_or("{}");
    match serde_json::from_str::<Value>(extra) {
        Ok(e) => {
            if let Some(tok) = e.get("token").and_then(Value::as_str) {
                match base64::engine::general_purpose::STANDARD.decode(tok) {
                    Ok(b) => out.token_decoded_len = b.len(),
                    Err(err) => out.unparsed = Some(err.to_string()),
                }
            }
        }
        Err(e) => out.unparsed = Some(e.to_string()),
    }
    out
}

/// Python's `int(text or 0)` for the request's decimal strings.
fn py_int(s: &Option<String>) -> Result<i64, String> {
    match s.as_deref() {
        None | Some("") => Ok(0),
        Some(t) => t
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("invalid literal for int() with base 10: '{t}'")),
    }
}

/// JSON string escaping as Python's `json.dumps` (ensure_ascii): non-ASCII as \uXXXX.
fn json_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7E => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{:04x}", u));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// What the auth POST produced.
#[derive(Debug, Clone)]
pub struct AuthOutput {
    pub response: HttpResponse,
    pub request: AuthRequest,
    pub notes: Vec<Note>,
}

/// handlers/auth.py `handle` (+ auth_x360.py). `Err` = the Python handler raised (a request iv_seed / auth_task that is
/// not a decimal number): the rule table then falls through to the default 404 and logs the error.
pub fn auth_reply(body: &[u8], host: &str, cfg: &AuthConfig, n: u64) -> Result<AuthOutput, String> {
    let request = parse_request(body);
    if request.not_object {
        return Err("the body is JSON but not an object".into());
    }
    let mut notes = Vec::new();
    if let Some(e) = &request.unparsed {
        notes.push(
            Note::new("dw_auth_request_unparsed")
                .with("error", e.clone())
                .with("body_size", body.len()),
        );
    }
    let req_auth_task = py_int(&request.auth_task)?;
    let req_iv_seed = py_int(&request.iv_seed)?;
    notes.push(
        Note::new("dw_auth_request")
            .with("n", n)
            .with("host", host)
            .with("title_id", opt(request.title_id.clone()))
            .with("auth_task", opt(request.auth_task.clone()))
            .with("iv_seed", opt(request.iv_seed.clone()))
            .with("token_decoded_len", request.token_decoded_len),
    );
    if cfg.magic.is_none() {
        notes.push(Note::new("dw_auth_no_magic").with(
            "hint",
            "could not read the ticket magic from game/EBOOT.elf; set the 'magic' setting",
        ));
    }
    let title = match cfg.ticket_title_id {
        Some(t) => t,
        None => request
            .title_id
            .as_deref()
            .and_then(|t| t.trim().parse::<i64>().ok())
            .unwrap_or(0) as u32,
    };
    let auth_task = match cfg.auth_task {
        EchoOr::Echo => req_auth_task,
        EchoOr::Value(v) => v,
    };
    let iv_seed = match cfg.iv_seed {
        EchoOr::Echo => req_iv_seed,
        EchoOr::Value(v) => v,
    };
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let client = ticket(
        cfg.client_ticket_size,
        cfg.magic,
        cfg.client_ticket.as_deref(),
        cfg,
        title,
    );
    let server = ticket(
        cfg.server_ticket_size,
        cfg.magic,
        cfg.server_ticket.as_deref(),
        cfg,
        title,
    );
    // json.dumps(reply, separators=(",", ":")) in the Python's key order
    let mut json = format!(
        "{{\"auth_task\":{auth_task},\"code\":{},\"iv_seed\":{iv_seed},\"client_ticket\":\"{}\",\"server_ticket\":\"{}\"",
        cfg.code,
        b64(&client),
        b64(&server)
    );
    let session_key = cfg
        .session_key
        .as_deref()
        .map(crate::hex)
        .unwrap_or_else(|| "00".repeat(SESSION_KEY_SIZE));
    notes.push(
        Note::new("dw_auth_reply")
            .with("code", cfg.code)
            .with("magic", opt(cfg.magic.map(|m| format!("0x{m:08x}"))))
            .with("server_ticket_size", cfg.server_ticket_size)
            .with("client_ticket_size", cfg.client_ticket_size)
            .with("session_key", session_key)
            .with("ticket_title_id", title)
            .with("unverified", true),
    );
    if let Some(dpi) = &cfg.dpi {
        let extra = format!("{{\"dpi\":{}}}", json_str(dpi));
        json.push_str(&format!(",\"extra_data\":{}", json_str(&extra)));
    }
    json.push('}');
    if let Some(dpi) = &cfg.dpi {
        notes.push(
            Note::new("dw_auth_reply_x360")
                .with("extra_data_dpi", dpi.clone())
                .with("body_len", json.len()),
        );
    }
    let response = HttpResponse::new(200, "application/json", json.into_bytes(), true);
    Ok(AuthOutput {
        response,
        request,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x360_reply_shape() {
        let body = br#"{"extra_data": "{\"version\": \"0\"}", "title_id": "18407", "auth_task": "42", "iv_seed": "387389820"}"#;
        let out = auth_reply(
            body,
            "panther-xbox360-auth3.prod.demonware.net",
            &AuthConfig::x360(),
            1,
        )
        .unwrap();
        let v: Value = serde_json::from_slice(&out.response.body).unwrap();
        assert_eq!(
            (
                v["auth_task"].as_i64(),
                v["code"].as_i64(),
                v["iv_seed"].as_i64()
            ),
            (Some(43), Some(700), Some(387389820))
        );
        assert_eq!(v["extra_data"], Value::from("{\"dpi\":\"xdr-local\"}"));
        let ct = base64::engine::general_purpose::STANDARD
            .decode(v["client_ticket"].as_str().unwrap())
            .unwrap();
        assert_eq!(ct.len(), 128);
        assert_eq!(&ct[..4], &[0xDE, 0xAD, 0xBD, 0xEF]);
        // the prod body is 468 bytes (prod_20261027T0300Z dw_auth_reply_x360 body_len)
        assert_eq!(out.response.body.len(), 468);
    }

    #[test]
    fn ps3_reply_and_errors() {
        let tok = base64::engine::general_purpose::STANDARD.encode([0u8; 294]);
        let body = format!(
            r#"{{"extra_data": "{{\"token\": \"{tok}\"}}", "title_id": "5378", "auth_task": "18", "iv_seed": "110790112"}}"#
        );
        let mut cfg = AuthConfig::ps3();
        cfg.magic = Some(0x11223344);
        let out = auth_reply(body.as_bytes(), "h", &cfg, 1).unwrap();
        assert_eq!(out.request.token_decoded_len, 294);
        let v: Value = serde_json::from_slice(&out.response.body).unwrap();
        assert_eq!(v["auth_task"].as_i64(), Some(19));
        let st = base64::engine::general_purpose::STANDARD
            .decode(v["server_ticket"].as_str().unwrap())
            .unwrap();
        assert_eq!((st.len(), &st[..4]), (128, &[0x44, 0x33, 0x22, 0x11][..]));
        assert!(auth_reply(br#"{"iv_seed": "x"}"#, "h", &cfg, 2).is_err());
        let out = auth_reply(b"not json", "h", &cfg, 3).unwrap();
        assert_eq!(out.notes[0].name, "dw_auth_request_unparsed");
        assert_eq!(json_str("a\u{e9}\""), "\"a\\u00e9\\\"\"");
    }
}
