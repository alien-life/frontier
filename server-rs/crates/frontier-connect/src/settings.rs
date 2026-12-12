//! Rule settings -> the configs of this crate's protocols, with the Python handlers' DEFAULTS and their way of reading a value
//! (`cfg.get(k, default)`, truthiness, `int(x)`, `int(x, 0)` for "0x.." strings). A rule's `settings` object is a JSON map
//! (rules.py `Rule.settings`, read per request); the caller passes it as it is now (a reload gives a new map).
//!
//! | function | rule (rules.json) | Python |
//! |---|---|---|
//! | [`signon_config`] | `signon` | handlers/signon.py SETTINGS + signon_x360.py `xdr_mm_slots` |
//! | [`auth_config`] | `demonware-auth` | handlers/auth.py DEFAULTS + auth_x360.py `dpi` / `extra_data_x360` |
//! | [`manifest_config`] | `content-manifest` | handlers/manifest.py DEFAULTS |
//! | [`lobby_x360_config`] | `demonware-lobby` | handlers/lobby.py DEFAULTS overlaid with lobby_x360.py DEFAULTS_X360 |
//!
//! The BAP gateway's sign-in settings are mapped in frontier-shell (`wire::sign_in_config`).

use serde_json::{Map, Value};

use crate::http::auth::{AuthConfig, EchoOr, AUTH_TICKET_MAGIC};
use crate::http::manifest::{GuidMode, ManifestConfig};
use crate::http::signon::SignonConfig;
use crate::lobby::directory::FindConfig;
use crate::lobby::tasks::{FindLayout, ReplyEntry, ReplyMode, ReplySpec, MSG_TASK_REPLY};
use crate::lobby::x360::{SendConnectionId, X360Config};
use crate::unhex;

/// Python truthiness of a setting (`if cfg.get(k)`).
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn flag(m: &Map<String, Value>, k: &str, default: bool) -> bool {
    m.get(k).map_or(default, truthy)
}

/// Python `int(v)` of a JSON value: numbers (floats truncated), bools, decimal strings. `None` for anything else.
pub fn int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::Bool(b) => Some(i64::from(*b)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Python `int(v, 0)` for strings ("0x..", "0o..", "0b..", decimal), `int(v)` otherwise.
pub fn int0(v: &Value) -> Option<i64> {
    let Value::String(s) = v else { return int(v) };
    let t = s.trim().replace('_', "");
    let (neg, t) = t
        .strip_prefix('-')
        .map_or((false, t.as_str()), |r| (true, r));
    let lower = t.to_ascii_lowercase();
    let n = if let Some(h) = lower.strip_prefix("0x") {
        i64::from_str_radix(h, 16).ok()?
    } else if let Some(o) = lower.strip_prefix("0o") {
        i64::from_str_radix(o, 8).ok()?
    } else if let Some(b) = lower.strip_prefix("0b") {
        i64::from_str_radix(b, 2).ok()?
    } else {
        lower.parse().ok()?
    };
    Some(if neg { -n } else { n })
}

fn float(v: Option<&Value>, default: f64) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(default),
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        _ => default,
    }
}

/// `float(cfg.get(k) or default)` (a falsy value takes the default).
fn float_or(m: &Map<String, Value>, k: &str, default: f64) -> f64 {
    match m.get(k) {
        Some(v) if truthy(v) => float(Some(v), default),
        _ => default,
    }
}

fn int_or(m: &Map<String, Value>, k: &str, default: i64) -> i64 {
    m.get(k).and_then(int).unwrap_or(default)
}

fn auto_str(m: &Map<String, Value>, k: &str) -> Option<String> {
    match m.get(k) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s == "auto" => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(other.to_string()),
    }
}

/// The handler a rule names, without directory and function (`/rpcs3/.../auth_x360.py:handle` -> `auth_x360.py`).
pub fn handler_file(spec: &str) -> &str {
    let path = spec.split_once(':').map_or(spec, |(p, _)| p);
    path.rsplit('/').next().unwrap_or(path)
}

/// The `signon` rule: (config, `manifest_file` setting). `x360` = the rule's handler is signon_x360.py (only it reads
/// `xdr_mm_slots`).
pub fn signon_config(m: &Map<String, Value>, x360: bool) -> (SignonConfig, Option<String>) {
    let d = SignonConfig::default();
    let path = match m.get("manifest_path") {
        Some(v) if truthy(v) => v.as_str().map_or_else(|| v.to_string(), str::to_string),
        _ => d.manifest_path.clone(),
    };
    let timeouts = match m.get("timeouts_ms") {
        None => d.timeouts_ms.clone(),
        Some(Value::Array(a)) if !a.is_empty() => Some(
            a.iter()
                .filter_map(|v| int(v).map(|n| n.max(0) as u64))
                .collect(),
        ),
        Some(_) => None,
    };
    let cfg = SignonConfig {
        engine_config: flag(m, "engine_config", true),
        manifest_url: auto_str(m, "manifest_url"),
        manifest_path: path,
        manifest_guid: auto_str(m, "manifest_guid"),
        timeouts_ms: timeouts,
        config_id: int_or(m, "config_id", 1).max(0) as u64,
        config_version: int_or(m, "config_version", 1).max(0) as u64,
        mm_slots: if x360 {
            m.get("xdr_mm_slots").filter(|v| truthy(v)).cloned()
        } else {
            None
        },
        status: d.status,
    };
    (cfg, manifest_file(m))
}

fn manifest_file(m: &Map<String, Value>) -> Option<String> {
    m.get("manifest_file")
        .filter(|v| truthy(v))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn echo_or(m: &Map<String, Value>, k: &str, default: EchoOr) -> EchoOr {
    match m.get(k) {
        None => default,
        Some(Value::Null) => EchoOr::Echo,
        Some(Value::String(s)) if s == "echo" => EchoOr::Echo,
        Some(v) => int(v).map_or(default, EchoOr::Value),
    }
}

fn hex_setting(m: &Map<String, Value>, k: &str) -> Option<Vec<u8>> {
    m.get(k)
        .filter(|v| truthy(v))
        .and_then(Value::as_str)
        .and_then(unhex)
}

/// The `demonware-auth` rule. `x360` = the rule's handler is auth_x360.py (the reply gets `extra_data` {"dpi"} unless
/// `extra_data_x360` is false). The ticket magic: the setting `magic`, else the u32 the Python reads from the EBOOT
/// (0xEFBDADDE on both platforms; rules_patch_x360.json's note, FINDINGS X71); this server never reads the EBOOT.
pub fn auth_config(m: &Map<String, Value>, x360: bool) -> AuthConfig {
    let d = AuthConfig::ps3();
    let num = |k: &str| m.get(k).filter(|v| truthy(v)).and_then(int).unwrap_or(0);
    AuthConfig {
        code: int_or(m, "code", d.code),
        server_ticket_size: int_or(m, "server_ticket_size", d.server_ticket_size as i64).max(0)
            as usize,
        client_ticket_size: int_or(m, "client_ticket_size", d.client_ticket_size as i64).max(0)
            as usize,
        iv_seed: echo_or(m, "iv_seed", EchoOr::Echo),
        auth_task: echo_or(m, "auth_task", EchoOr::Value(19)),
        magic: Some(
            m.get("magic")
                .filter(|v| !v.is_null())
                .and_then(int)
                .map_or(AUTH_TICKET_MAGIC, |v| v as u32),
        ),
        client_ticket: hex_setting(m, "client_ticket_hex"),
        server_ticket: hex_setting(m, "server_ticket_hex"),
        session_key: hex_setting(m, "session_key_hex"),
        ticket_title_id: match m.get("ticket_title_id") {
            Some(Value::String(s)) if s == "echo" => None,
            Some(v) if truthy(v) => Some(int(v).unwrap_or(0) as u32),
            _ => Some(0),
        },
        ticket_type: num("ticket_type") as u8,
        ticket_time_issued: num("ticket_time_issued") as u32,
        ticket_time_expires: num("ticket_time_expires") as u32,
        ticket_license_id: num("ticket_license_id") as u64,
        ticket_user_id: num("ticket_user_id") as u64,
        ticket_username: m
            .get("ticket_username")
            .filter(|v| truthy(v))
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
            .unwrap_or_default(),
        dpi: (x360 && flag(m, "extra_data_x360", true)).then(|| {
            m.get("dpi").map_or_else(
                || "xdr-local".to_string(),
                |v| v.as_str().map_or_else(|| v.to_string(), str::to_string),
            )
        }),
    }
}

/// The `content-manifest` rule: (config, `manifest_file` setting).
pub fn manifest_config(m: &Map<String, Value>) -> (ManifestConfig, Option<String>) {
    let d = ManifestConfig::default();
    let cfg = ManifestConfig {
        guid: match m.get("guid") {
            None | Some(Value::Null) => GuidMode::Signon,
            Some(Value::String(s)) if s == "signon" => GuidMode::Signon,
            Some(Value::String(s)) if s == "file" => GuidMode::File,
            Some(Value::String(s)) => GuidMode::Fixed(s.clone()),
            Some(other) => GuidMode::Fixed(other.to_string()),
        },
        content_id: m
            .get("content_id")
            .filter(|v| !v.is_null())
            .and_then(int0)
            .map(|v| v as u64),
        content_type: m.get("content_type").map_or(d.content_type.clone(), |v| {
            v.as_str().map_or_else(|| v.to_string(), str::to_string)
        }),
        status: int_or(m, "status", i64::from(d.status)) as u16,
        error_status: int_or(m, "error_status", i64::from(d.error_status)) as u16,
    };
    (cfg, manifest_file(m))
}

/// A lobby reply spec as the Python reads it (lobby_x360.py `_on_frame`: mode, msg_type, transaction_id, error, num_results,
/// total, results_hex, payload_hex). A string is `{"mode": <string>}`.
pub fn reply_spec(v: &Value) -> ReplySpec {
    let obj = match v {
        Value::String(s) => {
            let mut m = Map::new();
            m.insert("mode".into(), Value::from(s.clone()));
            m
        }
        Value::Object(o) => o.clone(),
        _ => Map::new(),
    };
    let hx = |k: &str| {
        obj.get(k)
            .and_then(Value::as_str)
            .and_then(unhex)
            .unwrap_or_default()
    };
    let mode = match obj
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("empty_success")
    {
        "silence" => ReplyMode::Silence,
        "raw" => ReplyMode::Raw(hx("payload_hex")),
        "error" => ReplyMode::Error(obj.get("error").and_then(int).unwrap_or(0) as u32),
        "results" => ReplyMode::Results {
            num_results: obj.get("num_results").and_then(int).unwrap_or(0) as u32,
            total: obj.get("total").and_then(int).map(|t| t as u32),
            results: hx("results_hex"),
        },
        _ => ReplyMode::EmptySuccess,
    };
    ReplySpec {
        mode,
        msg_type: obj
            .get("msg_type")
            .and_then(int)
            .map_or(MSG_TASK_REPLY, |t| t as u8),
        transaction_id: obj.get("transaction_id").and_then(int).map(|t| t as u64),
    }
}

/// The `demonware-lobby` rule for the 360 link (lobby_x360.py: lobby.py DEFAULTS, then DEFAULTS_X360, then the settings).
pub fn lobby_x360_config(m: &Map<String, Value>) -> X360Config {
    let d = X360Config::default();
    let replies = match m.get("replies") {
        Some(Value::Array(a)) => a
            .iter()
            .map(|e| match e {
                // a non-dict entry is skipped by _reply_for but keeps its index in `replies[i]`: an entry that never matches
                Value::Object(o) => ReplyEntry {
                    service: o.get("service").and_then(int).map(|s| s as u64),
                    task: o.get("task").and_then(int).map(|t| t as u64),
                    spec: reply_spec(e),
                },
                _ => ReplyEntry {
                    service: Some(u64::MAX),
                    task: Some(u64::MAX),
                    spec: ReplySpec::new(ReplyMode::Silence),
                },
            })
            .collect(),
        _ => Vec::new(),
    };
    let default_reply = match m.get("default_reply") {
        Some(v) if truthy(v) => reply_spec(v),
        _ => d.default_reply.clone(),
    };
    let fd = FindConfig::default();
    X360Config {
        connection_id: int_or(m, "connection_id", 1) as u64,
        send_connection_id: match m.get("send_connection_id").and_then(Value::as_str) {
            None if !m.contains_key("send_connection_id") => SendConnectionId::Header,
            Some("header") => SendConnectionId::Header,
            Some("hello") => SendConnectionId::Hello,
            _ => SendConnectionId::Never,
        },
        keepalive_reply: flag(m, "keepalive_reply", true),
        default_reply,
        replies,
        session_id_reply: flag(m, "session_id_reply", true),
        session_id: hex_setting(m, "session_id_hex"),
        find: FindConfig {
            others: m.get("find_sessions").and_then(Value::as_str) == Some("others"),
            layout: match m.get("find_result_layout").and_then(Value::as_str) {
                Some("info_blob") => FindLayout::InfoBlob,
                _ => FindLayout::F531,
            },
            max_age: float_or(m, "find_sessions_max_age", fd.max_age),
            forget_dead: flag(m, "find_forget_dead", true),
            live_owner: flag(m, "find_live_owner", false),
            tiebreak: flag(m, "find_tiebreak", false),
            match_activity: m.get("find_match").and_then(Value::as_str) == Some("activity"),
            wait: float_or(m, "find_wait", 0.0),
            wait_window: float_or(m, "find_wait_window", fd.wait_window),
        },
        max_log_bytes: int_or(m, "max_log_bytes", d.max_log_bytes as i64).max(0) as usize,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn ints_as_python() {
        assert_eq!(int0(&json!("0xD00000BB")), Some(0xD000_00BB));
        assert_eq!(int0(&json!("12")), Some(12));
        assert_eq!(int0(&json!(5)), Some(5));
        assert_eq!(int(&json!(5.9)), Some(5));
        assert_eq!(int(&json!("x")), None);
        assert_eq!(
            handler_file("/rpcs3/XeniaDestiny/server/handlers/auth_x360.py:handle"),
            "auth_x360.py"
        );
        assert_eq!(handler_file("handlers/signon.py"), "signon.py");
    }

    #[test]
    fn defaults_match_the_handlers() {
        let (s, f) = signon_config(&Map::new(), true);
        assert_eq!(s, SignonConfig::default());
        assert!(f.is_none());
        assert_eq!(
            auth_config(&Map::new(), true).dpi.as_deref(),
            Some("xdr-local")
        );
        assert_eq!(auth_config(&Map::new(), false), AuthConfig::ps3());
        // the 360 world's rule (rules_patch_x360.json) = AuthConfig::x360()
        let a = auth_config(
            &map(
                json!({"code": 700, "server_ticket_size": 128, "client_ticket_size": 128, "iv_seed": "echo",
                                        "auth_task": 43}),
            ),
            true,
        );
        assert_eq!(a, AuthConfig::x360());
        assert_eq!(manifest_config(&Map::new()).0, ManifestConfig::default());
        assert_eq!(lobby_x360_config(&Map::new()), X360Config::default());
    }

    #[test]
    fn prod_lobby_settings() {
        let c = lobby_x360_config(&map(
            json!({"find_sessions": "others", "find_match": "activity", "find_wait": 15,
            "find_tiebreak": true, "find_live_owner": false, "session_ids": "global",
            "replies": [7, {"service": 138, "task": 2, "mode": "error", "error": 3}], "default_reply": "silence"}),
        ));
        assert!(c.find.others && c.find.match_activity && c.find.tiebreak && !c.find.live_owner);
        assert_eq!(c.find.wait, 15.0);
        assert_eq!(c.replies.len(), 2);
        assert_eq!(c.replies[1].service, Some(138));
        assert_eq!(c.replies[1].spec.mode, ReplyMode::Error(3));
        assert_eq!(c.default_reply.mode, ReplyMode::Silence);
        let n = lobby_x360_config(&map(json!({"send_connection_id": "no"})));
        assert_eq!(n.send_connection_id, SendConnectionId::Never);
    }

    #[test]
    fn signon_and_manifest_values() {
        let (s, f) = signon_config(
            &map(
                json!({"manifest_url": "auto", "manifest_guid": "g", "timeouts_ms": [], "config_id": 7,
                         "manifest_file": "/x.pb", "xdr_mm_slots": [[1, 2, 3]]}),
            ),
            false,
        );
        assert_eq!(s.manifest_guid.as_deref(), Some("g"));
        assert!(s.manifest_url.is_none() && s.timeouts_ms.is_none() && s.mm_slots.is_none());
        assert_eq!((s.config_id, f.as_deref()), (7, Some("/x.pb")));
        let (m, _) = manifest_config(&map(json!({"guid": "file", "content_id": "0xD00000BB"})));
        assert_eq!((m.guid, m.content_id), (GuidMode::File, Some(0xD000_00BB)));
    }
}
