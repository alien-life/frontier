//! Configuration: today's keys, files and precedence, so the composed layer files and the deploy scripts keep working
//! (ARCHITECTURE.md section 6). Two inputs, as in the Python:
//!
//! 1. The server config (`destiny_re/server/sre_server/__main__.py` DEFAULT_CONFIG and `load_config`): the defaults, then a
//!    `--config` JSON file (its `tls` and `bap` objects merged one level deep), then the environment (`SRE_STUB_ADDR`,
//!    `SRE_STUB_TCP_PORT`, `SRE_STUB_UDP_PORT`, `SRE_IDENTITY_FROM`, `SRE_IDENTITY_REQUIRED=1`, `SRE_STREAM_DUMPS=0`,
//!    `SRE_RULE_SET`, `SRE_CHOWN`, `DRE_UID` / `DRE_GID`), then the command line (the same flags).
//! 2. The rule table (`sre_server/rules.py`): a JSON file `{"defaults": {..}, "rules": [{"name", "match", "handler",
//!    "settings", "enabled"}, ..]}`. Handlers read their rule's `settings` object (`req.settings`); every BAP setting lives
//!    under the rule `bap-gateway`. Either a prebuilt table (`--rules`, what `XeniaDestiny/server/run.sh` produces with
//!    `make_rules.py` and what prod runs with `XDR_RULES_PREBUILT=1`), or composed here exactly as make_rules.py does
//!    (`--rules-base rules.json --rules-patch rules_patch_x360.json --settings settings_x360.txt`). Then the `--rule-set` /
//!    `SRE_RULE_SET` overrides are laid over each named rule's settings (`RuleTable.reload_if_changed`).
//!
//! The result is one immutable [`Settings`]; a module reads its rule's settings through [`RuleSettings`] (typed getters
//! with the Python's defaults, or `deserialize` into the module's own `#[serde(default)]` struct).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0}")]
    Usage(String),
    #[error("cannot read {path}: {error}")]
    Read { path: String, error: String },
    #[error("{0}")]
    Compose(String),
    #[error("bad server config: {0}")]
    Typed(String),
}

/// `__main__.py` DEFAULT_CONFIG, the same keys, plus the Rust server's own (marked): one JSON file configures both servers.
pub fn default_config() -> Value {
    json!({
        "addr": "127.0.0.1",
        "tcp_port": 18080,
        "udp_port": 18080,
        "direct_tcp": [],
        "direct_udp": [53],
        "dns_ports": [53],
        "dns_answer": null,
        "rules": "rules.json",
        "ca_dir": "state/ca",
        "sniff_timeout": 2.0,
        "handshake_timeout": 15.0,
        "idle_timeout": 300.0,
        "lobby_idle_timeout": 21600.0,
        "lobby_quiet_log": 120.0,
        "lobby_ports": [3074],
        "bap_tick_defer": 0.5,
        "bap_stats_interval": 30.0,
        "max_log_bytes": 65536,
        "stream_dumps": true,
        "identity_from": [],
        "identity_required": false,
        "max_connections": 512,
        "max_connections_per_key": 24,
        "nofile": 65536,
        "rule_overrides": {},
        "bap": {"ports": [7500], "sniff": true},
        "tls": {
            "ciphers": "ALL:COMPLEMENTOFALL:@SECLEVEL=0", "max_version": null, "md": "sha256", "key_bits": 2048,
            "not_before": "20140101000000Z", "not_after": "20371231235959Z",
            "ca_subject": "/C=US/O=ServerRE Local/CN=ServerRE Local Root CA", "leaf_subject": "/CN={host}",
            "subjects": {}, "send_chain": false, "default_name": "localhost"
        },
        // ---- the Rust server's own keys (frontier-server; the Python ignores them) ----
        "log_hex": false,              // payload hex in log lines (blob "hex"); off: size only (public worlds)
        "log_queue": 65536,            // log lines waiting for the writer; more are dropped and counted (log_dropped)
        "bap_frame_log": true,         // one bap_frame line per frame each way (session_timeline.py, entry_waits.py read them)
        "link_mailbox": 1024,          // decoded client messages waiting for a link's actor; full = the link is closed
        "link_out_queue": 2048,        // frames waiting for a link's writer; full = the link is closed
        "notice_out_queue": 256,       // lines waiting for a notice connection's writer; full = that connection is dropped
        "shutdown_grace_s": 2.0,       // how long open connections get to finish on SIGTERM
        "rules_reload_s": 0.5          // rules file mtime / size check (rules.py RuleTable.watch); 0 = never
    })
}

/// The typed server config (every key of [`default_config`]).
#[derive(Debug, Clone, Deserialize)]
pub struct ServerConfig {
    pub addr: String,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub direct_tcp: Vec<u16>,
    pub direct_udp: Vec<u16>,
    pub dns_ports: Vec<u16>,
    pub dns_answer: Option<String>,
    pub rules: String,
    pub ca_dir: String,
    pub sniff_timeout: f64,
    pub handshake_timeout: f64,
    pub idle_timeout: f64,
    pub lobby_idle_timeout: f64,
    pub lobby_quiet_log: f64,
    pub lobby_ports: Vec<u16>,
    pub bap_tick_defer: f64,
    pub bap_stats_interval: f64,
    pub max_log_bytes: i64,
    pub stream_dumps: bool,
    pub identity_from: Vec<String>,
    pub identity_required: bool,
    pub max_connections: usize,
    pub max_connections_per_key: usize,
    pub nofile: u64,
    pub rule_overrides: Map<String, Value>,
    pub bap: BapConfig,
    pub tls: Value,
    pub log_hex: bool,
    pub log_queue: usize,
    pub bap_frame_log: bool,
    pub link_mailbox: usize,
    pub link_out_queue: usize,
    pub notice_out_queue: usize,
    pub shutdown_grace_s: f64,
    pub rules_reload_s: f64,
    #[serde(default)]
    pub run_dir: Option<PathBuf>,
    #[serde(default)]
    pub chown: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BapConfig {
    pub ports: Vec<u16>,
    pub sniff: bool,
}

/// One rule of the table (rules.py `Rule`): what frontier-server keeps of it.
#[derive(Debug, Clone)]
pub struct Rule {
    pub name: String,
    pub enabled: bool,
    pub handler: Option<String>,
    pub settings: Map<String, Value>,
    pub raw: Value,
}

/// The rule table after composition and overrides.
#[derive(Debug, Clone, Default)]
pub struct RuleSet {
    pub path: Option<PathBuf>,
    pub defaults: Map<String, Value>,
    pub rules: Vec<Rule>,
    /// rule_overrides that named a rule the table has (rules_loaded `setting_overrides`), and those that did not
    pub overrides_applied: Map<String, Value>,
    pub overrides_unmatched: Vec<String>,
}

impl RuleSet {
    /// rules.py `RuleTable.reload_if_changed` on a parsed document, with the overrides laid over.
    pub fn from_doc(
        doc: &Value,
        path: Option<PathBuf>,
        overrides: &Map<String, Value>,
    ) -> Result<RuleSet, ConfigError> {
        let list = match doc.get("rules") {
            None => Vec::new(),
            Some(Value::Array(a)) => a.clone(),
            Some(_) => return Err(ConfigError::Compose("\"rules\" is not a list".into())),
        };
        let mut rules = Vec::with_capacity(list.len());
        let mut applied = Map::new();
        for (i, raw) in list.into_iter().enumerate() {
            let name = raw
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("rule[{i}]"));
            let mut settings = raw
                .get("settings")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if let Some(Value::Object(over)) = overrides.get(&name) {
                for (k, v) in over {
                    settings.insert(k.clone(), v.clone());
                }
                applied.insert(name.clone(), Value::Object(over.clone()));
            }
            rules.push(Rule {
                enabled: truthy(raw.get("enabled").unwrap_or(&Value::Bool(true))),
                handler: raw
                    .get("handler")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                name,
                settings,
                raw,
            });
        }
        let mut unmatched: Vec<String> = overrides
            .keys()
            .filter(|k| !applied.contains_key(*k))
            .cloned()
            .collect();
        unmatched.sort();
        Ok(RuleSet {
            path,
            defaults: doc
                .get("defaults")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            rules,
            overrides_applied: applied,
            overrides_unmatched: unmatched,
        })
    }

    pub fn rule(&self, name: &str) -> Option<&Rule> {
        self.rules.iter().find(|r| r.name == name)
    }
}

/// Everything the server was configured with. Immutable; a reload builds a new one.
#[derive(Debug, Clone)]
pub struct Settings {
    pub server: ServerConfig,
    /// The merged server config as JSON (for keys a module reads that the typed struct does not name).
    pub server_raw: Value,
    pub rules: RuleSet,
}

impl Settings {
    /// The settings of rule `name` (empty when the rule is absent).
    pub fn rule(&self, name: &str) -> RuleSettings<'_> {
        RuleSettings(self.rules.rule(name).map(|r| &r.settings))
    }
    /// `bap-gateway`: where every BAP / WorldServer / activity-host / XeniaDestiny handler setting lives.
    pub fn bap(&self) -> RuleSettings<'_> {
        self.rule("bap-gateway")
    }
    /// Re-reads the rule table file (the server config stays): rules.py's live reload.
    pub fn reload_rules(&self) -> Result<Settings, ConfigError> {
        let Some(path) = self.rules.path.clone() else {
            return Ok(self.clone());
        };
        let doc = read_json(&path)?;
        let rules = RuleSet::from_doc(&doc, Some(path), &self.server.rule_overrides)?;
        Ok(Settings {
            server: self.server.clone(),
            server_raw: self.server_raw.clone(),
            rules,
        })
    }
}

/// Python truthiness of a JSON value (how the handlers test a setting: `if cfg.get("x")`).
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

/// One rule's settings with typed getters. A missing key gives the caller's default (the Python's `DEFAULTS` dicts).
#[derive(Debug, Clone, Copy)]
pub struct RuleSettings<'a>(pub Option<&'a Map<String, Value>>);

impl<'a> RuleSettings<'a> {
    pub fn map(&self) -> Option<&'a Map<String, Value>> {
        self.0
    }
    pub fn get(&self, key: &str) -> Option<&'a Value> {
        self.0.and_then(|m| m.get(key))
    }
    pub fn f64(&self, key: &str, default: f64) -> f64 {
        match self.get(key) {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
            Some(Value::Bool(b)) => f64::from(u8::from(*b)),
            Some(Value::String(s)) => s.trim().parse().unwrap_or(default),
            _ => default,
        }
    }
    pub fn i64(&self, key: &str, default: i64) -> i64 {
        match self.get(key) {
            Some(Value::Number(n)) => n
                .as_i64()
                .or_else(|| n.as_f64().map(|f| f as i64))
                .unwrap_or(default),
            Some(Value::Bool(b)) => i64::from(*b),
            Some(Value::String(s)) => s.trim().parse().unwrap_or(default),
            _ => default,
        }
    }
    /// Python truthiness; a missing key is `default`.
    pub fn flag(&self, key: &str, default: bool) -> bool {
        self.get(key).map_or(default, truthy)
    }
    pub fn str(&self, key: &str) -> Option<&'a str> {
        self.get(key).and_then(Value::as_str)
    }
    /// One key as `T` (None when absent or of another shape).
    pub fn typed<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.get(key)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
    }
    /// The whole settings object as a module's struct (`#[serde(default)]` on it carries the Python's defaults).
    pub fn deserialize<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_value(Value::Object(self.0.cloned().unwrap_or_default()))
    }
}

/// The parsed command line (sre_server's flags plus the Rust server's composition flags).
#[derive(Debug, Default, Clone)]
pub struct Cli {
    pub run_dir: Option<String>,
    pub config: Option<String>,
    pub rules: Option<String>,
    pub rules_base: Option<String>,
    pub rules_patch: Option<String>,
    pub settings_files: Vec<String>,
    pub addr: Option<String>,
    pub tcp_port: Option<u16>,
    pub udp_port: Option<u16>,
    pub direct_tcp: Option<String>,
    pub direct_udp: Option<String>,
    pub dns_answer: Option<String>,
    pub ca_dir: Option<String>,
    pub rule_set: Vec<String>,
    pub chown: Option<String>,
    pub identity_from: Option<String>,
    pub identity_required: bool,
    pub no_stream_dumps: bool,
    pub max_connections: Option<usize>,
    pub max_connections_per_key: Option<usize>,
    pub dump_loot: bool,
}

pub const USAGE: &str = "frontier-server --run-dir DIR [--rules FILE | --rules-base FILE [--rules-patch FILE] [--settings FILE]...]
  [--config JSON] [--addr A] [--tcp-port N] [--udp-port N] [--direct-tcp P,..] [--direct-udp P,..] [--dns-answer A] [--ca-dir D]
  [--rule-set RULE.KEY=JSON]... [--chown UID:GID] [--identity-from A,..] [--identity-required] [--no-stream-dumps]
  [--max-connections N] [--max-connections-per-key N]";

impl Cli {
    /// argparse's forms: `--flag value` and `--flag=value`.
    pub fn parse(args: &[String]) -> Result<Cli, ConfigError> {
        let mut cli = Cli::default();
        let mut it = args.iter().peekable();
        while let Some(arg) = it.next() {
            let (flag, inline) = match arg.split_once('=') {
                Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
                _ => (arg.clone(), None),
            };
            let mut value = |name: &str| -> Result<String, ConfigError> {
                if let Some(v) = inline.clone() {
                    return Ok(v);
                }
                it.next()
                    .cloned()
                    .ok_or_else(|| ConfigError::Usage(format!("{name} needs a value\n{USAGE}")))
            };
            let num = |name: &str, v: String| -> Result<u64, ConfigError> {
                v.trim()
                    .parse()
                    .map_err(|_| ConfigError::Usage(format!("{name}: not a number: {v}")))
            };
            match flag.as_str() {
                "--run-dir" => cli.run_dir = Some(value(&flag)?),
                "--config" => cli.config = Some(value(&flag)?),
                "--rules" => cli.rules = Some(value(&flag)?),
                "--rules-base" => cli.rules_base = Some(value(&flag)?),
                "--rules-patch" => cli.rules_patch = Some(value(&flag)?),
                "--settings" => cli.settings_files.push(value(&flag)?),
                "--addr" => cli.addr = Some(value(&flag)?),
                "--tcp-port" => cli.tcp_port = Some(port(num(&flag, value(&flag)?)?)?),
                "--udp-port" => cli.udp_port = Some(port(num(&flag, value(&flag)?)?)?),
                "--direct-tcp" => cli.direct_tcp = Some(value(&flag)?),
                "--direct-udp" => cli.direct_udp = Some(value(&flag)?),
                "--dns-answer" => cli.dns_answer = Some(value(&flag)?),
                "--ca-dir" => cli.ca_dir = Some(value(&flag)?),
                "--rule-set" => cli.rule_set.push(value(&flag)?),
                "--chown" => cli.chown = Some(value(&flag)?),
                "--identity-from" => cli.identity_from = Some(value(&flag)?),
                "--identity-required" => cli.identity_required = true,
                "--no-stream-dumps" => cli.no_stream_dumps = true,
                "--max-connections" => {
                    cli.max_connections = Some(num(&flag, value(&flag)?)? as usize)
                }
                "--max-connections-per-key" => {
                    cli.max_connections_per_key = Some(num(&flag, value(&flag)?)? as usize)
                }
                "--dump-loot" => cli.dump_loot = true,
                "-h" | "--help" => return Err(ConfigError::Usage(USAGE.into())),
                other => {
                    return Err(ConfigError::Usage(format!(
                        "unknown argument {other}\n{USAGE}"
                    )))
                }
            }
        }
        Ok(cli)
    }
}

fn port(n: u64) -> Result<u16, ConfigError> {
    u16::try_from(n).map_err(|_| ConfigError::Usage(format!("port out of range: {n}")))
}

/// `_ports`: "80, 443" -> [80, 443]; "" -> [].
fn ports(text: &str) -> Result<Vec<u16>, ConfigError> {
    text.replace(' ', "")
        .split(',')
        .filter(|p| !p.is_empty())
        .map(|p| {
            p.parse::<u16>()
                .map_err(|_| ConfigError::Usage(format!("bad port list {text:?}")))
        })
        .collect()
}

fn addr_list(text: &str) -> Vec<Value> {
    text.split(',')
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(|a| Value::String(a.into()))
        .collect()
}

/// A setting value as the Python reads it: JSON, else the stripped raw text (`--rule-set`, make_rules.py).
pub fn setting_value(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.trim().to_string()))
}

pub fn read_json(path: &Path) -> Result<Value, ConfigError> {
    let text = std::fs::read_to_string(path).map_err(|e| ConfigError::Read {
        path: path.display().to_string(),
        error: e.to_string(),
    })?;
    serde_json::from_str(&text).map_err(|e| ConfigError::Read {
        path: path.display().to_string(),
        error: e.to_string(),
    })
}

/// `load_config` + the rule table: the full Settings for a command line and an environment.
pub fn load(args: &[String], env: &HashMap<String, String>) -> Result<Settings, ConfigError> {
    let cli = Cli::parse(args)?;
    if cli.dump_loot {
        return Err(ConfigError::Usage(
            "--dump-loot is not ported (run the Python server's --dump-loot)".into(),
        ));
    }
    let mut cfg = default_config();
    let obj = cfg
        .as_object_mut()
        .ok_or_else(|| ConfigError::Typed("defaults".into()))?;
    if let Some(path) = &cli.config {
        let mut user = read_json(Path::new(path))?;
        let user = user
            .as_object_mut()
            .ok_or_else(|| ConfigError::Typed(format!("{path}: not a JSON object")))?;
        for nested in ["tls", "bap"] {
            if let Some(Value::Object(add)) = user.remove(nested) {
                if let Some(Value::Object(cur)) = obj.get_mut(nested) {
                    cur.extend(add);
                }
            }
        }
        obj.extend(user.clone());
    }
    let set = |obj: &mut Map<String, Value>, k: &str, v: Value| {
        obj.insert(k.to_string(), v);
    };
    let nonempty = |k: &str| env.get(k).filter(|v| !v.is_empty());
    if let Some(a) = nonempty("SRE_STUB_ADDR") {
        set(obj, "addr", json!(a));
    }
    if let Some(p) = nonempty("SRE_STUB_TCP_PORT") {
        let p = port(
            p.trim()
                .parse()
                .map_err(|_| ConfigError::Usage(format!("SRE_STUB_TCP_PORT={p}")))?,
        )?;
        set(obj, "tcp_port", json!(p));
        set(obj, "udp_port", json!(p));
    }
    if let Some(p) = nonempty("SRE_STUB_UDP_PORT") {
        let p = port(
            p.trim()
                .parse()
                .map_err(|_| ConfigError::Usage(format!("SRE_STUB_UDP_PORT={p}")))?,
        )?;
        set(obj, "udp_port", json!(p));
    }
    if let Some(a) = &cli.addr {
        set(obj, "addr", json!(a));
    }
    if let Some(p) = cli.tcp_port {
        set(obj, "tcp_port", json!(p));
        if cli.udp_port.is_none() && nonempty("SRE_STUB_UDP_PORT").is_none() {
            set(obj, "udp_port", json!(p));
        }
    }
    if let Some(p) = cli.udp_port {
        set(obj, "udp_port", json!(p));
    }
    if let Some(t) = &cli.direct_tcp {
        set(obj, "direct_tcp", json!(ports(t)?));
    }
    if let Some(t) = &cli.direct_udp {
        set(obj, "direct_udp", json!(ports(t)?));
    }
    if let Some(a) = &cli.dns_answer {
        set(obj, "dns_answer", json!(a));
    }
    if let Some(r) = &cli.rules {
        set(obj, "rules", json!(r));
    }
    if let Some(d) = &cli.ca_dir {
        set(obj, "ca_dir", json!(d));
    }
    if let Some(v) = env.get("SRE_IDENTITY_FROM") {
        set(obj, "identity_from", Value::Array(addr_list(v)));
    }
    if let Some(v) = &cli.identity_from {
        set(obj, "identity_from", Value::Array(addr_list(v)));
    }
    if cli.identity_required || env.get("SRE_IDENTITY_REQUIRED").map(String::as_str) == Some("1") {
        set(obj, "identity_required", json!(true));
    }
    if env.get("SRE_STREAM_DUMPS").map(String::as_str) == Some("0") || cli.no_stream_dumps {
        set(obj, "stream_dumps", json!(false));
    }
    if let Some(n) = cli.max_connections {
        set(obj, "max_connections", json!(n));
    }
    if let Some(n) = cli.max_connections_per_key {
        set(obj, "max_connections_per_key", json!(n));
    }
    let identity_required = obj.get("identity_required").is_some_and(truthy);
    let has_gateway = obj.get("identity_from").is_some_and(truthy);
    if identity_required && !has_gateway {
        return Err(ConfigError::Usage(
            "--identity-required needs --identity-from (the gateway's address)".into(),
        ));
    }
    // --rule-set RULE.KEY=JSON: the LAST dot splits rule and key (rpartition), as in __main__.py
    let env_sets = env.get("SRE_RULE_SET").cloned().unwrap_or_default();
    let items = env_sets
        .split(';')
        .filter(|x| !x.trim().is_empty())
        .map(str::to_string)
        .chain(cli.rule_set.iter().cloned());
    let mut overrides = obj
        .get("rule_overrides")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for item in items {
        let (target, raw) = item.split_once('=').ok_or_else(|| {
            ConfigError::Usage(format!("--rule-set wants RULE.KEY=JSON, got {item:?}"))
        })?;
        let (rule, key) = target
            .trim()
            .rsplit_once('.')
            .filter(|(r, k)| !r.is_empty() && !k.is_empty())
            .ok_or_else(|| {
                ConfigError::Usage(format!("--rule-set wants RULE.KEY=JSON, got {item:?}"))
            })?;
        let entry = overrides
            .entry(rule.to_string())
            .or_insert_with(|| json!({}));
        if let Value::Object(m) = entry {
            m.insert(key.to_string(), setting_value(raw));
        }
    }
    set(obj, "rule_overrides", Value::Object(overrides));
    if cli.run_dir.is_none() {
        return Err(ConfigError::Usage(format!(
            "--run-dir is required\n{USAGE}"
        )));
    }
    let run_dir = cli.run_dir.as_deref().map(absolute);
    set(obj, "run_dir", json!(run_dir));
    let mut chown = cli.chown.clone().or_else(|| env.get("SRE_CHOWN").cloned());
    if chown.is_none() {
        if let Some(uid) = env.get("DRE_UID").filter(|u| !u.is_empty()) {
            chown = Some(format!("{uid}:{}", env.get("DRE_GID").unwrap_or(uid)));
        }
    }
    set(obj, "chown", json!(chown));

    let server: ServerConfig =
        serde_json::from_value(cfg.clone()).map_err(|e| ConfigError::Typed(e.to_string()))?;
    let rules = load_rules(&cli, &server)?;
    Ok(Settings {
        server,
        server_raw: cfg,
        rules,
    })
}

fn absolute(p: &str) -> PathBuf {
    let p = PathBuf::from(p);
    if p.is_absolute() {
        p
    } else {
        std::env::current_dir().map(|d| d.join(&p)).unwrap_or(p)
    }
}

fn load_rules(cli: &Cli, server: &ServerConfig) -> Result<RuleSet, ConfigError> {
    if let Some(base) = &cli.rules_base {
        let base_doc = read_json(Path::new(base))?;
        let patch_doc = match &cli.rules_patch {
            Some(p) => read_json(Path::new(p))?,
            None => json!({}),
        };
        let mut texts = Vec::new();
        for path in &cli.settings_files {
            let text = std::fs::read_to_string(path).map_err(|e| ConfigError::Read {
                path: path.clone(),
                error: e.to_string(),
            })?;
            texts.push((path.clone(), text));
        }
        let doc = compose(base_doc, &patch_doc, &texts)?;
        return RuleSet::from_doc(&doc, None, &server.rule_overrides);
    }
    let path = PathBuf::from(&server.rules);
    let doc = read_json(&path)?;
    RuleSet::from_doc(&doc, Some(path), &server.rule_overrides)
}

/// `RULE.KEY+=JSON` (make_rules.py `merge_value`): dict into dict (shallow), list onto list (no duplicates).
fn merge_value(cur: &Value, add: Value, at: &str) -> Result<Value, ConfigError> {
    match (cur, add) {
        (Value::Object(c), Value::Object(a)) => {
            let mut out = c.clone();
            out.extend(a);
            Ok(Value::Object(out))
        }
        (Value::Array(c), Value::Array(a)) => {
            let mut out = c.clone();
            for v in a {
                if !c.contains(&v) {
                    out.push(v);
                }
            }
            Ok(Value::Array(out))
        }
        (c, a) => Err(ConfigError::Compose(format!(
            "{at} cannot merge {} into {}",
            kind(&a),
            kind(c)
        ))),
    }
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// XeniaDestiny/server/make_rules.py: the base rules, the patch (`rules` changes by name, `insert_first`, `add`), then each
/// settings text's `RULE.KEY=JSON` / `RULE.KEY+=JSON` lines in order (the FIRST dot splits rule and key).
pub fn compose(
    mut base: Value,
    patch: &Value,
    settings: &[(String, String)],
) -> Result<Value, ConfigError> {
    let base_obj = base
        .as_object_mut()
        .ok_or_else(|| ConfigError::Compose("base rules: not an object".into()))?;
    let mut rules: Vec<Value> = base_obj
        .get("rules")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut patched = Vec::new();
    if let Some(changes) = patch.get("rules").and_then(Value::as_object) {
        for (name, ch) in changes {
            if name.starts_with('_') {
                continue;
            }
            let r = rules
                .iter_mut()
                .find(|r| r.get("name").and_then(Value::as_str) == Some(name.as_str()))
                .and_then(Value::as_object_mut)
                .ok_or_else(|| {
                    ConfigError::Compose(format!("make_rules: base has no rule named {name:?}"))
                })?;
            for key in ["match", "settings"] {
                if let Some(Value::Object(add)) = ch.get(key) {
                    let cur = r.entry(key).or_insert_with(|| json!({}));
                    if let Value::Object(cur) = cur {
                        cur.extend(add.clone());
                    }
                }
            }
            for key in ["enabled", "handler"] {
                if let Some(v) = ch.get(key) {
                    r.insert(key.into(), v.clone());
                }
            }
            patched.push(Value::String(name.clone()));
        }
    }
    let list = |k: &str| {
        patch
            .get(k)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let mut all = list("insert_first");
    all.append(&mut rules);
    all.extend(list("add"));
    let mut n_set = 0usize;
    for (file, text) in settings {
        for (ln, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, val) = line.split_once('=').unwrap_or((line, ""));
            let mut key = key.trim();
            let merge = key.ends_with('+');
            if merge {
                key = key[..key.len() - 1].trim_end();
            }
            let (rule, skey) = key.split_once('.').unwrap_or((key, ""));
            let at = format!("{file}:{}: {rule}.{skey}", ln + 1);
            let r = all
                .iter_mut()
                .find(|r| r.get("name").and_then(Value::as_str) == Some(rule))
                .and_then(Value::as_object_mut)
                .filter(|_| !skey.is_empty())
                .ok_or_else(|| {
                    ConfigError::Compose(format!(
                        "make_rules: {file}:{}: no rule {rule:?} (or no key)",
                        ln + 1
                    ))
                })?;
            let mut value = setting_value(val);
            let settings = r.entry("settings").or_insert_with(|| json!({}));
            let Value::Object(settings) = settings else {
                return Err(ConfigError::Compose(format!(
                    "{at}: settings is not an object"
                )));
            };
            if merge {
                if let Some(cur) = settings.get(skey).filter(|c| !c.is_null()) {
                    value = merge_value(cur, value, &format!("{at}+="))?;
                }
            }
            settings.insert(skey.to_string(), value);
            n_set += 1;
        }
    }
    base_obj.insert("rules".into(), Value::Array(all));
    base_obj.insert(
        "_xenia_overlay".into(),
        json!({"base": "(frontier-server compose)", "patched_rules": patched, "settings_lines": n_set}),
    );
    Ok(base)
}

/// Shared, swappable settings: readers take the current `Arc` (cheap), a reload replaces it whole.
pub type SettingsRef = Arc<Settings>;

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }
    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    fn rules_file(dir: &Path) -> PathBuf {
        let p = dir.join("rules.json");
        std::fs::write(
            &p,
            r#"{"rules": [{"name": "bap-gateway", "handler": "handlers/bap.py:handle", "settings": {"a": 1}},
                          {"name": "signon", "settings": {}}, {"enabled": false}]}"#,
        )
        .unwrap();
        p
    }

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "frontier-config-test-{name}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn precedence_defaults_config_env_cli() {
        let d = tmpdir("prec");
        let rules = rules_file(&d);
        let cfgf = d.join("c.json");
        std::fs::write(
            &cfgf,
            r#"{"tcp_port": 1000, "bap": {"sniff": false}, "max_connections": 9}"#,
        )
        .unwrap();
        let s = load(
            &args(&[
                "--run-dir",
                "/tmp/x",
                "--rules",
                rules.to_str().unwrap(),
                "--config",
                cfgf.to_str().unwrap(),
                "--max-connections=7",
                "--rule-set",
                "bap-gateway.b=\"x\"",
                "--rule-set",
                "bap-gateway.c=word here",
            ]),
            &env(&[
                ("SRE_STUB_TCP_PORT", "2000"),
                ("SRE_IDENTITY_FROM", "10.0.0.1, 10.0.0.2"),
                ("SRE_RULE_SET", "signon.k=3;"),
                ("DRE_UID", "1000"),
            ]),
        )
        .unwrap();
        let c = &s.server;
        assert_eq!((c.tcp_port, c.udp_port), (2000, 2000)); // env over --config
        assert_eq!(c.max_connections, 7); // cli over --config
        assert_eq!(c.max_connections_per_key, 24); // default
        assert!(!c.bap.sniff);
        assert_eq!(c.bap.ports, [7500]); // nested merge keeps the other keys
        assert_eq!(c.identity_from, ["10.0.0.1", "10.0.0.2"]);
        assert_eq!(c.chown.as_deref(), Some("1000:1000"));
        assert_eq!(s.bap().i64("a", 0), 1);
        assert_eq!(s.bap().str("b"), Some("x"));
        assert_eq!(s.bap().str("c"), Some("word here")); // not JSON: the stripped text
        assert_eq!(s.rule("signon").i64("k", 0), 3);
        assert_eq!(s.rules.rules[2].name, "rule[2]");
        assert!(!s.rules.rules[2].enabled);
        assert_eq!(s.rule("nope").f64("x", 2.5), 2.5);
    }

    #[test]
    fn identity_required_needs_a_gateway() {
        let d = tmpdir("idreq");
        let rules = rules_file(&d);
        let e = load(
            &args(&[
                "--run-dir",
                "/tmp/x",
                "--rules",
                rules.to_str().unwrap(),
                "--identity-required",
            ]),
            &env(&[]),
        );
        assert!(matches!(e, Err(ConfigError::Usage(_))));
    }

    #[test]
    fn compose_like_make_rules() {
        let base = json!({"rules": [{"name": "bap-gateway", "settings": {"t": {"a": 1}, "l": [1]}}, {"name": "signon"}]});
        let patch = json!({"rules": {"signon": {"enabled": false, "settings": {"x": 1}}, "_c": {}},
                           "insert_first": [{"name": "first"}], "add": [{"name": "last"}]});
        let text = "# c\n\nbap-gateway.t+={\"b\": 2}\nbap-gateway.l+=[1, 2]\nbap-gateway.n+=5\nfirst.k=raw text # x\nbap-gateway.t.deep=1\n";
        let out = compose(base, &patch, &[("s.txt".into(), text.into())]).unwrap();
        let rs = RuleSet::from_doc(&out, None, &Map::new()).unwrap();
        let names: Vec<_> = rs.rules.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["first", "bap-gateway", "signon", "last"]);
        let b = &rs.rule("bap-gateway").unwrap().settings;
        assert_eq!(b["t"], json!({"a": 1, "b": 2}));
        assert_eq!(b["l"], json!([1, 2]));
        assert_eq!(b["n"], json!(5));
        assert_eq!(b["t.deep"], json!(1)); // first dot splits: key "t.deep"
        assert_eq!(
            rs.rule("first").unwrap().settings["k"],
            json!("raw text # x")
        );
        assert!(!rs.rule("signon").unwrap().enabled);
        let bad = compose(json!({"rules": []}), &json!({"rules": {"zz": {}}}), &[]);
        assert!(bad.is_err());
        let bad_merge = compose(
            json!({"rules": [{"name": "r", "settings": {"k": [1]}}]}),
            &json!({}),
            &[("f".into(), "r.k+={}".into())],
        );
        assert!(bad_merge.is_err());
    }
}
