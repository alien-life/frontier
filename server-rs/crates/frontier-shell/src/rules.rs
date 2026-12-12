//! The rule table's matching (sre_server/rules.py `Rule.matches` / `RuleTable.decide`): which rule takes a request.
//!
//! The connect services (HTTP, raw streams) walk the enabled rules in order; the first rule whose `match` holds decides:
//! a `handler` rule calls that handler (a handler that declines - the Python's `None` - lets the walk go on), an `action`
//! rule is "silence" / "close", a `respond` rule is a canned answer. No rule: the table's `defaults` for the protocol.
//!
//! The rules are compiled once per [`Settings`] (a reload builds a new table), see [`CompiledRules::get`].

use std::sync::{Arc, Mutex};

use regex::bytes::{Regex as BytesRegex, RegexBuilder as BytesRegexBuilder};
use regex::Regex;
use serde_json::{Map, Value};

use crate::config::{truthy, Rule, Settings};

/// What a rule looks at (rules.py `Request`). Unused fields keep their defaults.
#[derive(Debug, Clone, Default)]
pub struct MatchRequest<'a> {
    /// "data" (or "connect" for a silent client)
    pub event: &'a str,
    pub transport: &'a str,
    /// "http" | "raw" | "bap"
    pub proto: &'a str,
    pub tls: bool,
    pub host: &'a str,
    pub ip: &'a str,
    pub port: u16,
    pub method: &'a str,
    pub path: &'a str,
    pub target: &'a str,
    pub query: &'a str,
    /// lower-case names
    pub headers: &'a [(String, String)],
    /// the HTTP / BAP body, or a raw stream's bytes
    pub payload: &'a [u8],
}

/// rules.py `_glob`: fnmatch on the lower-cased value and pattern.
fn glob_ci(pattern: &str, value: &str) -> bool {
    fnmatch(&pattern.to_lowercase(), &value.to_lowercase())
}

/// Python's `fnmatch.fnmatchcase`: `*`, `?`, `[seq]`, `[!seq]` (ranges `a-z`), everything else literal.
pub fn fnmatch(pattern: &str, value: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let v: Vec<char> = value.chars().collect();
    // iterative matcher with backtracking on the last '*'
    let (mut pi, mut vi) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while vi < v.len() {
        if pi < p.len() {
            match p[pi] {
                '*' => {
                    star = Some((pi, vi));
                    pi += 1;
                    continue;
                }
                '?' => {
                    pi += 1;
                    vi += 1;
                    continue;
                }
                '[' => {
                    if let Some((matched, next)) = class_match(&p, pi, v[vi]) {
                        if matched {
                            pi = next;
                            vi += 1;
                            continue;
                        }
                    } else if p[pi] == v[vi] {
                        // an unclosed '[' is a literal (fnmatch.translate)
                        pi += 1;
                        vi += 1;
                        continue;
                    }
                }
                c if c == v[vi] => {
                    pi += 1;
                    vi += 1;
                    continue;
                }
                _ => {}
            }
        }
        match star {
            Some((sp, sv)) => {
                pi = sp + 1;
                vi = sv + 1;
                star = Some((sp, sv + 1));
            }
            None => return false,
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// A `[...]` class at `p[start]`: (does `c` match, index after the class), or None when the class is not closed.
fn class_match(p: &[char], start: usize, c: char) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let negate = i < p.len() && p[i] == '!';
    if negate {
        i += 1;
    }
    let first = i;
    let mut matched = false;
    while i < p.len() && (p[i] != ']' || i == first) {
        if i + 2 < p.len() && p[i + 1] == '-' && p[i + 2] != ']' {
            if p[i] <= c && c <= p[i + 2] {
                matched = true;
            }
            i += 3;
        } else {
            if p[i] == c {
                matched = true;
            }
            i += 1;
        }
    }
    if i >= p.len() {
        return None;
    }
    Some((matched != negate, i + 1))
}

fn as_list(v: &Value) -> Vec<&Value> {
    match v {
        Value::Array(a) => a.iter().collect(),
        other => vec![other],
    }
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn ints(v: &Value) -> Vec<i64> {
    as_list(v)
        .into_iter()
        .filter_map(|x| match x {
            Value::Number(n) => n.as_i64(),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        })
        .collect()
}

fn latin1(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| if (c as u32) < 256 { c as u8 } else { b'?' })
        .collect()
}

/// One rule, compiled.
#[derive(Debug)]
pub struct CompiledRule {
    pub index: usize,
    pub rule: Rule,
    m: Map<String, Value>,
    path_re: Option<Regex>,
    data_re: Option<BytesRegex>,
    prefix: Option<Vec<u8>>,
    contains: Option<Vec<u8>>,
    /// why this rule can never match (a pattern this server cannot compile), logged once as `rule_error`
    pub error: Option<String>,
}

const MATCH_KEYS: [&str; 21] = [
    "event",
    "transport",
    "proto",
    "tls",
    "host",
    "ip",
    "port",
    "method",
    "path",
    "path_regex",
    "query",
    "header",
    "prefix",
    "prefix_hex",
    "contains",
    "contains_hex",
    "regex",
    "qname",
    "qtype",
    "bap_msg",
    "bap_frame_type",
];

impl CompiledRule {
    pub fn new(index: usize, rule: &Rule) -> CompiledRule {
        let m = rule
            .raw
            .get("match")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut error = None;
        let unknown: Vec<&String> = m
            .keys()
            .filter(|k| !MATCH_KEYS.contains(&k.as_str()))
            .collect();
        if !unknown.is_empty() {
            error = Some(format!("{}: unknown match keys {unknown:?}", rule.name));
        }
        let path_re = m
            .get("path_regex")
            .and_then(|p| match Regex::new(&py_regex(&text(p))) {
                Ok(r) => Some(r),
                Err(e) => {
                    error = Some(format!("path_regex: {e}"));
                    None
                }
            });
        let data_re = m.get("regex").and_then(|p| {
            // re.compile(pattern.encode("latin-1"), re.S): bytes, dot matches newline, no Unicode classes
            match BytesRegexBuilder::new(&py_regex(&text(p)))
                .unicode(false)
                .dot_matches_new_line(true)
                .build()
            {
                Ok(r) => Some(r),
                Err(e) => {
                    error = Some(format!("regex: {e}"));
                    None
                }
            }
        });
        let bytes_of = |hex_key: &str, key: &str| -> Option<Vec<u8>> {
            if let Some(h) = m.get(hex_key) {
                return frontier_connect::unhex(&text(h));
            }
            m.get(key).map(|v| latin1(&text(v)))
        };
        let prefix = bytes_of("prefix_hex", "prefix");
        let contains = bytes_of("contains_hex", "contains");
        CompiledRule {
            index,
            rule: rule.clone(),
            m,
            path_re,
            data_re,
            prefix,
            contains,
            error,
        }
    }

    /// rules.py `Rule.matches` for the events the shell sends ("data", "connect"; BAP routing is not table-driven here).
    pub fn matches(&self, r: &MatchRequest<'_>) -> bool {
        if self.error.is_some() {
            return false;
        }
        let m = &self.m;
        let event = m.get("event").and_then(Value::as_str).unwrap_or("data");
        if event != r.event {
            return false;
        }
        let eq = |k: &str, have: &str| m.get(k).is_none_or(|v| text(v) == have);
        if !eq("transport", r.transport) || !eq("proto", r.proto) {
            return false;
        }
        if m.get("tls").is_some_and(|v| truthy(v) != r.tls) {
            return false;
        }
        let any_glob = |k: &str, have: &str| {
            m.get(k)
                .is_none_or(|v| as_list(v).into_iter().any(|p| glob_ci(&text(p), have)))
        };
        if !any_glob("host", r.host) || !any_glob("ip", r.ip) {
            return false;
        }
        if m.get("port")
            .is_some_and(|v| !ints(v).contains(&i64::from(r.port)))
        {
            return false;
        }
        if let Some(v) = m.get("method") {
            let want = r.method.to_uppercase();
            if !as_list(v)
                .into_iter()
                .any(|x| text(x).to_uppercase() == want)
            {
                return false;
            }
        }
        if let Some(v) = m.get("path") {
            if !as_list(v).into_iter().any(|p| fnmatch(&text(p), r.path)) {
                return false;
            }
        }
        if let Some(re) = &self.path_re {
            let t = if r.target.is_empty() {
                r.path
            } else {
                r.target
            };
            if !re.is_match(t) {
                return false;
            }
        }
        if m.get("query").is_some_and(|q| !glob_ci(&text(q), r.query)) {
            return false;
        }
        if let Some(Value::Object(h)) = m.get("header") {
            for (name, pattern) in h {
                let lname = name.to_lowercase();
                let have = r
                    .headers
                    .iter()
                    .find(|(k, _)| *k == lname)
                    .map_or("", |(_, v)| v.as_str());
                if !glob_ci(&text(pattern), have) {
                    return false;
                }
            }
        }
        // DNS and BAP keys never match the streams the services ask about (no qname / no BAP frame)
        if m.contains_key("qname") || m.contains_key("qtype") {
            return false;
        }
        if m.contains_key("bap_msg") || m.contains_key("bap_frame_type") {
            return false;
        }
        if self
            .prefix
            .as_ref()
            .is_some_and(|p| !r.payload.starts_with(p))
        {
            return false;
        }
        if let Some(c) = &self.contains {
            if !c.is_empty() && !r.payload.windows(c.len()).any(|w| w == c.as_slice()) {
                return false;
            }
        }
        if self
            .data_re
            .as_ref()
            .is_some_and(|re| !re.is_match(r.payload))
        {
            return false;
        }
        true
    }

    /// The rule's handler file name (`auth_x360.py`), if it is a handler rule.
    pub fn handler_file(&self) -> Option<&str> {
        self.rule
            .handler
            .as_deref()
            .map(frontier_connect::settings::handler_file)
    }
    /// "silence" | "close" when the rule is an action rule.
    pub fn action(&self) -> Option<&str> {
        self.rule.raw.get("action").and_then(Value::as_str)
    }
    pub fn respond(&self) -> Option<&Value> {
        self.rule.raw.get("respond").filter(|v| !v.is_null())
    }
}

/// The compiled table of one [`Settings`].
#[derive(Debug)]
pub struct RuleTable {
    pub rules: Vec<CompiledRule>,
    pub defaults: Map<String, Value>,
}

impl RuleTable {
    pub fn compile(s: &Settings) -> RuleTable {
        RuleTable {
            rules: s
                .rules
                .rules
                .iter()
                .enumerate()
                .map(|(i, r)| CompiledRule::new(i, r))
                .collect(),
            defaults: s.rules.defaults.clone(),
        }
    }
    /// The enabled rules that match, in table order (the caller walks them: a declining handler passes to the next).
    pub fn matching<'a>(
        &'a self,
        r: &'a MatchRequest<'_>,
    ) -> impl Iterator<Item = &'a CompiledRule> + 'a {
        self.rules
            .iter()
            .filter(move |c| c.rule.enabled && c.matches(r))
    }
    /// rules.py `decide`'s default for a protocol key ("http", "tcp", "connect", ...): the table's `defaults` over
    /// rules.py DEFAULTS. HTTP's is `{"respond": {...}}` unwrapped.
    pub fn default_for(&self, key: &str) -> Value {
        let builtin = match key {
            "http" => {
                serde_json::json!({"status": 404, "headers": {"Content-Type": "text/plain"}, "body": ""})
            }
            _ => Value::from("silence"),
        };
        match self.defaults.get(key) {
            Some(Value::Object(o)) if o.contains_key("respond") => o["respond"].clone(),
            Some(v) => v.clone(),
            None => builtin,
        }
    }
    /// The rules that cannot match (bad patterns, unknown keys), for a `rule_error` line at load.
    pub fn errors(&self) -> Vec<(String, String)> {
        self.rules
            .iter()
            .filter_map(|c| c.error.clone().map(|e| (c.rule.name.clone(), e)))
            .collect()
    }
}

/// A [`RuleTable`] kept for the newest settings: recompiled when the `Arc<Settings>` changes (a rules reload).
#[derive(Default)]
pub struct CompiledRules {
    cur: Mutex<Option<(usize, Arc<RuleTable>)>>,
}

impl CompiledRules {
    pub fn get(&self, s: &Arc<Settings>) -> Arc<RuleTable> {
        let key = Arc::as_ptr(s) as usize;
        let Ok(mut cur) = self.cur.lock() else {
            return Arc::new(RuleTable::compile(s));
        };
        if let Some((k, t)) = cur.as_ref() {
            if *k == key {
                return t.clone();
            }
        }
        let t = Arc::new(RuleTable::compile(s));
        *cur = Some((key, t.clone()));
        t
    }
}

/// Python `re` syntax the Rust regex crate spells differently: `\Z` (end of text) is Rust's `\z` (the demonware-discovery rule
/// `^(\x1e..|\x14...)\Z` was a rule_error before: V3-7). An escaped backslash (`\\Z`) stays as it is.
pub fn py_regex(p: &str) -> String {
    let mut out = String::with_capacity(p.len());
    let mut it = p.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('Z') => out.push_str("\\z"),
            Some(n) => {
                out.push('\\');
                out.push(n);
            }
            None => out.push('\\'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_end_anchor() {
        assert_eq!(py_regex(r"^(\x1e..|\x14...)\Z"), r"^(\x1e..|\x14...)\z");
        assert_eq!(py_regex(r"a\\Z"), r"a\\Z");
        let re = BytesRegexBuilder::new(&py_regex(r"^(\x1e..|\x14...)\Z"))
            .unicode(false)
            .dot_matches_new_line(true)
            .build()
            .unwrap();
        assert!(re.is_match(b"\x1e\n\x01"));
        assert!(!re.is_match(b"\x1e\n\x01\x02"));
    }
    use serde_json::json;

    #[test]
    fn fnmatch_as_python() {
        assert!(fnmatch(
            "/content_manifest/*",
            "/content_manifest/manifest_en.pb"
        ));
        assert!(!fnmatch("/content_manifest/*", "/content_manifest"));
        assert!(fnmatch("*stun*", "nat.stun.example"));
        assert!(fnmatch("a?c", "abc") && !fnmatch("a?c", "ac"));
        assert!(fnmatch("[a-c]x", "bx") && !fnmatch("[!a-c]x", "bx"));
        assert!(fnmatch("*", "") && fnmatch("**a", "a"));
        assert!(fnmatch("[x", "[x"));
        assert!(glob_ci("*.EXAMPLE.invalid", "www.example.INVALID"));
    }

    fn rule(name: &str, raw: Value) -> Rule {
        Rule {
            name: name.into(),
            enabled: true,
            handler: raw
                .get("handler")
                .and_then(Value::as_str)
                .map(str::to_string),
            settings: Map::new(),
            raw,
        }
    }

    #[test]
    fn rules_json_matches() {
        let signon = CompiledRule::new(
            0,
            &rule(
                "signon",
                json!({"match": {"proto": "http", "path_regex": "(?i)/SignOn"}, "handler": "handlers/signon.py:handle"}),
            ),
        );
        let manifest = CompiledRule::new(
            1,
            &rule(
                "content-manifest",
                json!({"match": {"proto": "http", "method": "GET", "path": "/content_manifest/*"}}),
            ),
        );
        let lobby = CompiledRule::new(
            2,
            &rule(
                "demonware-lobby",
                json!({"match": {"transport": "tcp", "proto": "raw", "port": [1020, 1021, 3074]}}),
            ),
        );
        let raw = CompiledRule::new(
            3,
            &rule(
                "x",
                json!({"match": {"transport": "tcp", "proto": "raw", "port": 7777, "prefix_hex": "0001"}}),
            ),
        );
        let req = MatchRequest {
            event: "data",
            transport: "tcp",
            proto: "http",
            method: "POST",
            path: "/SignOn",
            target: "/signon?platform=xenon",
            ..Default::default()
        };
        assert!(signon.matches(&req) && !manifest.matches(&req));
        let get = MatchRequest {
            method: "get",
            path: "/content_manifest/manifest_en.pb",
            target: "/content_manifest/manifest_en.pb?x=1",
            ..req.clone()
        };
        assert!(manifest.matches(&get) && !signon.matches(&get));
        let l = MatchRequest {
            event: "data",
            transport: "tcp",
            proto: "raw",
            port: 1021,
            payload: b"\xc8\0\0\0",
            ..Default::default()
        };
        assert!(lobby.matches(&l) && !raw.matches(&l));
        let r = MatchRequest {
            port: 7777,
            payload: b"\x00\x01zz",
            ..l.clone()
        };
        assert!(raw.matches(&r) && !lobby.matches(&r));
        let bad = CompiledRule::new(4, &rule("bad", json!({"match": {"nope": 1}})));
        assert!(bad.error.is_some() && !bad.matches(&req));
    }
}
