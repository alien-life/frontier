//! The HTTP service: the rule table's HTTP rules over W1's sign-on, Demonware auth and content-manifest functions
//! (server.py `_http_loop` -> rules.py `decide` -> handlers/{signon,auth,manifest}.py and their `_x360` overlays).
//!
//! Per request, the enabled rules are walked in order (rules.rs); the first match decides:
//! - a handler rule whose handler file is one of signon(_x360).py, manifest.py, auth(_x360).py: W1's function with that
//!   rule's settings (read per request from the newest settings, as the Python reads `req.settings`). A handler that fails
//!   (auth on a body it cannot answer) writes `handler_error` and the walk goes on, as rules.py `_call_handler` returning
//!   None; any other handler file is not ported: `handler_error` too, and the walk goes on.
//! - an action rule: silence / close; a respond rule: its canned answer (server.py `_http_response`).
//! - no rule: `defaults.http` (404, text/plain, empty).
//!
//! Process state (the Python's module STATE / registry): ONE sign-on ticket per process ([`SignonTicket::random`]: the keys
//! and token every sign-on reply hands out, so a console's hello always finds them), the shared [`SignonRef`] the BAP links
//! read, the newest sign-on's manifest GUID (registry "manifest"/"current"), the per-handler request counters, the overlay's
//! 50-line cap of `signon_mm_slots`, and the manifest files (re-read when their mtime / size changes, content_manifest.py).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use frontier_connect::http::auth::auth_reply;
use frontier_connect::http::manifest::{manifest_reply, ManifestFile, ManifestRequest};
use frontier_connect::http::signon::{signon, Origin, SignonContext, SignonTicket};
use frontier_connect::http::{HttpRequest, HttpResponse};
use frontier_connect::settings;
use serde_json::Value;
use tokio::sync::watch;

use super::paths::Paths;
use crate::config::Settings;
use crate::fields;
use crate::log::Logger;
use crate::rules::{CompiledRule, CompiledRules, MatchRequest};
use crate::services::{BoxFuture, HttpAction, HttpCtx, HttpReply, HttpService};
use crate::wire::{OsEntropy, SignonRef};

/// signon_x360.py LOG_CAP: `signon_mm_slots` lines per process.
const MM_SLOTS_LOG_CAP: u64 = 50;

type ManifestEntry = (Option<(SystemTime, u64)>, Result<Arc<ManifestFile>, String>);

#[derive(Default)]
struct State {
    signon_n: u64,
    auth_n: u64,
    manifest_n: u64,
    mm_slots_logged: u64,
    /// registry "manifest"/"current": (GUID, URL) of the newest sign-on reply
    manifest_current: Option<(String, String)>,
    manifests: HashMap<PathBuf, ManifestEntry>,
    rule_errors_logged: usize,
}

pub struct ConnectHttp {
    settings: watch::Receiver<Arc<Settings>>,
    rules: CompiledRules,
    signon: SignonRef,
    ticket: SignonTicket,
    log: Logger,
    state: Mutex<State>,
}

/// What one handler did with a request.
enum Handled {
    Reply(HttpReply),
    /// rules.py: the handler raised or returned None; the walk goes on
    Declined,
}

fn strerror(e: &std::io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

impl ConnectHttp {
    pub fn new(
        settings: watch::Receiver<Arc<Settings>>,
        signon: SignonRef,
        log: Logger,
    ) -> ConnectHttp {
        ConnectHttp {
            settings,
            rules: CompiledRules::default(),
            signon,
            ticket: SignonTicket::random(&mut OsEntropy),
            log,
            state: Mutex::new(State::default()),
        }
    }

    /// The ticket every sign-on reply of this process carries (tests and the replay harness read its keys).
    pub fn ticket(&self) -> &SignonTicket {
        &self.ticket
    }

    /// With a fixed ticket (tests: the python_ref fixtures' random fields).
    pub fn with_ticket(mut self, ticket: SignonTicket) -> ConnectHttp {
        self.ticket = ticket;
        self
    }

    /// content_manifest.py `load`: the file (cached by mtime and size) or the load error. `path` is absolute.
    fn manifest(st: &mut State, path: &Path) -> Result<Arc<ManifestFile>, String> {
        let sig = std::fs::metadata(path)
            .map(|m| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len()));
        let sig = match sig {
            Ok(s) => s,
            Err(e) => {
                st.manifests.remove(path);
                return Err(format!("cannot read the manifest file: {}", strerror(&e)));
            }
        };
        if let Some((Some(s), r)) = st.manifests.get(path) {
            if *s == sig {
                return r.clone();
            }
        }
        let r = match std::fs::read(path) {
            Ok(body) => ManifestFile::from_bytes(&path.display().to_string(), body).map(Arc::new),
            Err(e) => Err(format!("cannot read the manifest file: {}", strerror(&e))),
        };
        st.manifests
            .insert(path.to_path_buf(), (Some(sig), r.clone()));
        r
    }

    fn handler_error(&self, ctx: &HttpCtx, rule: &CompiledRule, error: String) {
        self.log.write(
            "handler_error",
            fields![
                ("rule", rule.rule.name.as_str()),
                ("handler", rule.rule.handler.clone().unwrap_or_default()),
                ("error", error),
                ("conn", &*ctx.conn)
            ],
        );
    }

    fn run_handler(
        &self,
        file: &str,
        rule: &CompiledRule,
        ctx: &HttpCtx,
        req: &HttpRequest,
        paths: &Paths,
        now: i64,
    ) -> Handled {
        let set = &rule.rule.settings;
        let Ok(mut st) = self.state.lock() else {
            return Handled::Declined;
        };
        let mut reply = match file {
            "signon.py" | "signon_x360.py" => {
                let (cfg, mfile) = settings::signon_config(set, file == "signon_x360.py");
                let path = paths.manifest(mfile.as_deref());
                let loaded = Self::manifest(&mut st, &path);
                let pstr = path.display().to_string();
                st.signon_n += 1;
                let ctx2 = SignonContext {
                    now_unix: now,
                    n: st.signon_n,
                    log_mm_slots: st.mm_slots_logged < MM_SLOTS_LOG_CAP,
                };
                let origin = Origin {
                    conn_host: &ctx.conn_host,
                    ip: &ctx.orig_ip,
                    port: ctx.orig_port,
                    tls: ctx.tls,
                };
                let out = signon(
                    req,
                    &origin,
                    &self.ticket,
                    &cfg,
                    match &loaded {
                        Ok(f) => Ok(f),
                        Err(e) => Err((pstr.as_str(), e.as_str())),
                    },
                    ctx2,
                );
                if out.notes.iter().any(|n| n.name == "signon_mm_slots") {
                    st.mm_slots_logged += 1;
                }
                if let Some((token, keys)) = out.credentials {
                    if let Ok(mut reg) = self.signon.write() {
                        reg.put(token, keys);
                    }
                }
                if let Some(cur) = out.manifest_current {
                    st.manifest_current = Some(cur);
                }
                let mut r = HttpReply::new(out.response);
                r.notes = out.notes;
                r
            }
            "auth.py" | "auth_x360.py" => {
                let cfg = settings::auth_config(set, file == "auth_x360.py");
                st.auth_n += 1;
                let host = if req.host().is_empty() {
                    ctx.host.as_str()
                } else {
                    req.host()
                };
                match auth_reply(&req.body, host, &cfg, st.auth_n) {
                    Ok(out) => {
                        let mut r = HttpReply::new(out.response);
                        r.notes = out.notes;
                        r
                    }
                    Err(e) => {
                        drop(st);
                        self.handler_error(ctx, rule, e);
                        return Handled::Declined;
                    }
                }
            }
            "manifest.py" => {
                let (cfg, mfile) = settings::manifest_config(set);
                let path = paths.manifest(mfile.as_deref());
                let loaded = Self::manifest(&mut st, &path);
                let pstr = path.display().to_string();
                st.manifest_n += 1;
                let mreq = ManifestRequest {
                    host: &ctx.host,
                    path: &req.path,
                    query: &req.query,
                    user_agent: req.header("user-agent"),
                    transaction_id: req.header("x-transactionid"),
                };
                let guid = st.manifest_current.as_ref().map(|(g, _)| g.clone());
                let (resp, notes) = manifest_reply(
                    &mreq,
                    match &loaded {
                        Ok(f) => Ok(f),
                        Err(e) => Err((pstr.as_str(), e.as_str())),
                    },
                    guid.as_deref(),
                    &cfg,
                    st.manifest_n,
                );
                let mut r = HttpReply::new(resp);
                r.notes = notes;
                r
            }
            other => {
                drop(st);
                self.handler_error(
                    ctx,
                    rule,
                    format!(
                        "handler {other} is not ported to frontier-server (rules.py would run it)"
                    ),
                );
                return Handled::Declined;
            }
        };
        reply.rule = Some(rule.rule.name.clone());
        Handled::Reply(reply)
    }

    /// registry.put("manifest", "current", ...) by hand (the replay harness and tests: a sign-on of another process).
    pub fn remember_manifest(&self, guid: &str, url: &str) {
        if let Ok(mut st) = self.state.lock() {
            st.manifest_current = Some((guid.to_string(), url.to_string()));
        }
    }

    /// rules.py `decide` for one HTTP request, now.
    pub fn decide(&self, ctx: &HttpCtx, req: &HttpRequest) -> HttpReply {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        self.decide_at(ctx, req, now)
    }

    /// [`Self::decide`] at a given clock (Unix seconds: the sign-on ticket's expiry is now + 1 day).
    pub fn decide_at(&self, ctx: &HttpCtx, req: &HttpRequest, now_unix: i64) -> HttpReply {
        let s = self.settings.borrow().clone();
        let table = self.rules.get(&s);
        if let Ok(mut st) = self.state.lock() {
            let errs = table.errors();
            if st.rule_errors_logged != errs.len() {
                st.rule_errors_logged = errs.len();
                for (rule, error) in errs {
                    self.log
                        .write("rule_error", fields![("rule", rule), ("error", error)]);
                }
            }
        }
        let paths = Paths::new(&s);
        let mr = MatchRequest {
            event: "data",
            transport: "tcp",
            proto: "http",
            tls: ctx.tls,
            host: &ctx.host,
            ip: &ctx.orig_ip,
            port: ctx.orig_port,
            method: &req.method,
            path: &req.path,
            target: &req.target,
            query: &req.query,
            headers: &req.headers,
            payload: &req.body,
        };
        for rule in table.matching(&mr) {
            if let Some(file) = rule.handler_file() {
                match self.run_handler(file, rule, ctx, req, &paths, now_unix) {
                    Handled::Reply(r) => return r,
                    Handled::Declined => continue,
                }
            }
            match rule.action() {
                Some("silence") => return HttpReply::action(HttpAction::Silence, &rule.rule.name),
                Some("close") => return HttpReply::action(HttpAction::Close, &rule.rule.name),
                _ => {}
            }
            let mut r = match rule.respond() {
                Some(spec) => canned(spec, &paths),
                None => HttpReply::action(HttpAction::Silence, &rule.rule.name),
            };
            r.rule = Some(rule.rule.name.clone());
            return r;
        }
        match table.default_for("http") {
            Value::String(a) if a == "close" => HttpReply::action(HttpAction::Close, ""),
            Value::String(_) => HttpReply::action(HttpAction::Silence, ""),
            spec => canned(&spec, &paths),
        }
        .without_rule()
    }
}

/// server.py `_http_response` + rules.py `payload_bytes` / `apply_delay` for a canned response spec (a list: its first).
pub fn canned(spec: &Value, paths: &Paths) -> HttpReply {
    let spec = match spec {
        Value::Array(a) => a.first().cloned().unwrap_or(Value::Null),
        other => other.clone(),
    };
    let Value::Object(o) = &spec else {
        return HttpReply::new(HttpResponse::not_found());
    };
    let mut reply = if let Some(raw) = o.get("raw_hex").and_then(Value::as_str) {
        let mut r = HttpReply::new(HttpResponse::not_found());
        r.action = HttpAction::Raw(frontier_connect::unhex(raw).unwrap_or_default());
        r
    } else {
        let status = o
            .get("status")
            .and_then(settings::int)
            .unwrap_or(200)
            .clamp(0, 999) as u16;
        let mut headers: Vec<(String, String)> = o
            .get("headers")
            .and_then(Value::as_object)
            .map(|h| {
                h.iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            v.as_str().map_or_else(|| v.to_string(), str::to_string),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        if o.contains_key("json")
            && !headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        {
            headers.push(("Content-Type".into(), "application/json".into()));
        }
        HttpReply::new(HttpResponse {
            status,
            reason: o
                .get("reason")
                .and_then(Value::as_str)
                .filter(|r| !r.is_empty())
                .map(str::to_string),
            headers,
            body: payload_bytes(o, paths),
            close: o.get("close").is_some_and(crate::config::truthy),
            no_content_length: o
                .get("no_content_length")
                .is_some_and(crate::config::truthy),
        })
    };
    reply.delay = o
        .get("delay_ms")
        .and_then(Value::as_f64)
        .filter(|d| *d > 0.0)
        .map(|d| Duration::from_secs_f64(d.min(60_000.0) / 1000.0));
    reply
}

/// rules.py `payload_bytes`.
pub fn payload_bytes(o: &serde_json::Map<String, Value>, paths: &Paths) -> Vec<u8> {
    use base64::Engine as _;
    let s = |k: &str| o.get(k).and_then(Value::as_str);
    if let Some(h) = s("hex").or_else(|| s("body_hex")) {
        return frontier_connect::unhex(h).unwrap_or_default();
    }
    if let Some(b) = s("base64").or_else(|| s("body_base64")) {
        return base64::engine::general_purpose::STANDARD
            .decode(b)
            .unwrap_or_default();
    }
    if let Some(f) = s("file").or_else(|| s("body_file")) {
        return std::fs::read(paths.resolve(f)).unwrap_or_default();
    }
    if let Some(j) = o.get("json") {
        return serde_json::to_vec(j).unwrap_or_default();
    }
    for k in ["text", "body"] {
        if let Some(v) = o.get(k) {
            return v
                .as_str()
                .map_or_else(|| v.to_string(), str::to_string)
                .into_bytes();
        }
    }
    Vec::new()
}

impl HttpService for ConnectHttp {
    fn handle(&self, ctx: HttpCtx, req: HttpRequest) -> BoxFuture<HttpReply> {
        let reply = self.decide(&ctx, &req);
        Box::pin(async move {
            if let Some(d) = reply.delay {
                tokio::time::sleep(d).await;
            }
            reply
        })
    }
}
