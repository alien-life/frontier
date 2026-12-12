//! destiny_re/server/sre_server/control.py: live control of a running world through files (X7; the orchestrator's decision 2026-10-28:
//! the user's staging dev tools `XeniaDestiny/tools/world_sandbox.py --world staging status | give | level | time | transfer ...`, xe2e
//! and `xctl sandbox` / sandbox_ctl.py write here).
//!
//!   <sandbox_control_dir>/commands.jsonl   appended by the tools: {"serial", "t", "cmd", "args", "player"} per line
//!   <sandbox_control_dir>/results.jsonl    appended by the server: {"serial", "cmd", "ok", "t", "result" | "error"} (json.dumps' form:
//!                                          world_sandbox.py greps `"serial": "<s>"`)
//!   <sandbox_control_dir>/status.json      written after every command and when the status changed (at most every 2 s)
//!
//! The Python took the file at the next timer event of whichever connection looked first; here one task looks every
//! `sandbox_poll_interval` s (0.5) - the same cadence, and nothing else runs on it. What it does with a command:
//! * NOW commands (`loot`, `status`, `catalog`) are answered at once (`_now`, `catalog_answer`);
//! * HOST commands (spawn, clear, respawn, time, transfer, devices, objects, sequence, praetorian) and the server's own HOST_INTERNAL
//!   `chain_end` wait in the host queue until an instance takes them: the instance holding the member the command's player names (its
//!   character id / name, account id or XUID), else the first live instance; sent as frontier-features' Command::Feature "sandbox_ctl"
//!   [runner character id, cmd, args...] (X5-12) / "chain_end" [seconds, activity, character id] and answered when sent (the instance
//!   writes its own `sandbox_result` line with the outcome);
//! * CHARACTER commands (give, xp, level, abilities, kit, ammo, chain, inventory, equip, unequip, wxp, bounty) wait in the character
//!   queue and are OFFERED to the WorldServer on the bus, every look until taken: world event "sandbox_character" {offer, serial, cmd,
//!   args, player, t}; the PlayerActor of the character it names (or any, without a player) answers "sandbox_taken" {offer} at once
//!   and "sandbox_result" {offer, ok, result | error} when done (frontier-world, X6);
//! * a command no instance / character takes within `sandbox_command_timeout` s (30) gets the Python's error (`_expire`).
//!
//! Events in (any service): "control_report" {key, info} / "control_forget" {key} (STATUS rows beside the server's own),
//! "sandbox_loot" {entry} (RECENT_LOOT), "sandbox_queue_host" / "sandbox_queue_character" {command} (queue_host / queue_character).
//! Event out: "sandbox_loot_overrides" {ws_loot_squads, ws_loot_kinds} after a `loot` command (control.loot_overrides: the WorldServer
//! lays them over its loot settings).
//! STATUS rows the server computes itself (so `status` works before any service reports): a "host_link" row per member of each live
//! instance (activity_index, bubble, character_id, member_index, instance key) and a "gateway" row per signed-in XUID with a character.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use frontier_actor::EventBus;
use frontier_instance::{OpaqueValue, Record, WorldEvent};
use frontier_shell::log::Logger;
use frontier_social::control::{ensure_dir, CommandReader, Taken};
use serde_json::{json, Map, Value as J};

pub const CMD_FILE: &str = "commands.jsonl";
pub const RES_FILE: &str = "results.jsonl";
pub const STATUS_FILE: &str = "status.json";
pub const HOST_COMMANDS: [&str; 9] = [
    "spawn",
    "clear",
    "respawn",
    "time",
    "transfer",
    "devices",
    "objects",
    "sequence",
    "praetorian",
];
pub const CHARACTER_COMMANDS: [&str; 12] = [
    "give",
    "xp",
    "level",
    "abilities",
    "kit",
    "ammo",
    "chain",
    "inventory",
    "equip",
    "unequip",
    "wxp",
    "bounty",
];
pub const HOST_INTERNAL: [&str; 1] = ["chain_end"];
pub const NOW_COMMANDS: [&str; 3] = ["loot", "status", "catalog"];
const USAGE_LOOT: &str = "loot <squad B/T/I | kind> <table>";
const USAGE_CATALOG: &str =
    "catalog <index[,index...]> | catalog kits | catalog custom | catalog loot  (R248: answered without a logged-in character)";

fn known() -> Vec<&'static str> {
    HOST_COMMANDS
        .iter()
        .chain(CHARACTER_COMMANDS.iter())
        .chain(NOW_COMMANDS.iter())
        .copied()
        .collect()
}

fn now_s() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn round_to(x: f64, n: i32) -> f64 {
    let p = 10f64.powi(n);
    (x * p).round() / p
}

/// The settings of control.py (`SETTINGS`, `DEFAULTS`).
#[derive(Debug, Clone)]
pub struct ControlCfg {
    pub dir: PathBuf,
    pub poll_s: f64,
    pub timeout_s: f64,
}

impl ControlCfg {
    /// `directory` / `poll_interval`: None without sandbox_control_dir (or "{run}" without a run directory).
    pub fn from_settings(
        bap: &Map<String, J>,
        run_dir: Option<&std::path::Path>,
    ) -> Option<ControlCfg> {
        let dir = frontier_social::control::control_dir(Some(bap), run_dir)?;
        let f = |k: &str, d: f64| {
            bap.get(k)
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                })
                .filter(|x| *x != 0.0)
                .unwrap_or(d)
        };
        Some(ControlCfg {
            dir,
            poll_s: f("sandbox_poll_interval", 0.5).max(0.1),
            timeout_s: f("sandbox_command_timeout", 30.0),
        })
    }
}

/// One command (`parse`'s dict).
#[derive(Debug, Clone, PartialEq)]
pub struct Cmd {
    pub serial: J,
    pub cmd: String,
    pub args: Vec<String>,
    pub t: J,
    pub player: Option<String>,
    pub received: f64,
    /// the server's own commands carry more (chain_end: "activity")
    pub extra: Map<String, J>,
    /// the offer id of a queued character command (the WorldServer answers with it)
    pub offer: u64,
}

fn py_str(v: &J) -> String {
    match v {
        J::String(s) => s.clone(),
        J::Bool(true) => "True".into(),
        J::Bool(false) => "False".into(),
        J::Null => "None".into(),
        other => other.to_string(),
    }
}

/// `parse`: one line of commands.jsonl -> the command, or the error text.
pub fn parse(doc: &J, now: f64) -> Result<Cmd, String> {
    let cmd = doc.get("cmd").and_then(J::as_str).unwrap_or("");
    if !doc.is_object() || !known().contains(&cmd) {
        // f"{doc.get('cmd') if isinstance(doc, dict) else doc!r}": the repr of the cmd, or of the whole line when it is no object
        let shown = match (doc.is_object(), doc.get("cmd")) {
            (false, _) => py_dumps(doc),
            (true, None | Some(J::Null)) => "None".to_string(),
            (true, Some(J::String(s))) => format!("'{s}'"),
            (true, Some(v)) => py_dumps(v),
        };
        return Err(format!(
            "unknown command {shown} (known: {})",
            known().join(", ")
        ));
    }
    let args = match doc.get("args") {
        None | Some(J::Null) => Vec::new(),
        Some(J::Array(a)) => a.iter().map(py_str).collect(),
        // `doc.get("args") or []`: every falsy value is no args
        Some(J::Bool(false)) => Vec::new(),
        Some(J::String(s)) if s.is_empty() => Vec::new(),
        Some(J::Number(n)) if n.as_f64() == Some(0.0) => Vec::new(),
        Some(J::Object(o)) if o.is_empty() => Vec::new(),
        Some(_) => return Err("args must be a list".into()),
    };
    let player = match doc.get("player") {
        None | Some(J::Null) => None,
        Some(J::String(s)) if s.is_empty() => None,
        Some(v) => Some(py_str(v)),
    };
    Ok(Cmd {
        serial: doc.get("serial").cloned().unwrap_or(J::Null),
        cmd: cmd.to_string(),
        args,
        t: doc.get("t").cloned().unwrap_or(J::Null),
        player,
        received: now,
        extra: Map::new(),
        offer: 0,
    })
}

/// `json.dumps(v)` (Python's default separators ", " / ": ", ensure_ascii) with the top-level keys in the given order.
pub fn py_dumps(v: &J) -> String {
    let mut out = String::new();
    dump(v, &mut out);
    out
}

fn dump(v: &J, out: &mut String) {
    match v {
        J::Object(m) => {
            out.push('{');
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                dump_str(k, out);
                out.push_str(": ");
                dump(x, out);
            }
            out.push('}');
        }
        J::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                dump(x, out);
            }
            out.push(']');
        }
        J::String(s) => dump_str(s, out),
        other => out.push_str(&other.to_string()),
    }
}

fn dump_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7E => {
                let mut b = [0u16; 2];
                for u in c.encode_utf16(&mut b) {
                    out.push_str(&format!("\\u{:04x}", u));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A results.jsonl line: serial, cmd, ok, t, then result | error (the Python's entry order).
pub fn result_line(serial: &J, cmd: &J, ok: bool, t: f64, body: (&str, J)) -> String {
    let mut s = String::from("{");
    s.push_str("\"serial\": ");
    dump(serial, &mut s);
    s.push_str(", \"cmd\": ");
    dump(cmd, &mut s);
    s.push_str(if ok {
        ", \"ok\": true"
    } else {
        ", \"ok\": false"
    });
    s.push_str(", \"t\": ");
    dump(&json!(round_to(t, 3)), &mut s);
    s.push_str(", ");
    dump_str(body.0, &mut s);
    s.push_str(": ");
    dump(&body.1, &mut s);
    s.push('}');
    s
}

/// What the control needs of the rest of the server (the activity host's instances, the signed-in characters, the catalog).
pub trait ControlWorld: Send + Sync {
    /// Sends a host command to the instance it is for. -> Some(result) when an instance took it, None = no instance (it waits)
    fn host(&self, c: &Cmd) -> Option<J>;
    /// The server's own STATUS rows: (key, info with "kind" host_link | gateway).
    fn rows(&self) -> Vec<(String, Map<String, J>)>;
    /// `catalog_answer`
    fn catalog(&self, args: &[String]) -> Result<J, String>;
}

#[derive(Default)]
struct State {
    host: VecDeque<Cmd>,
    character: VecDeque<Cmd>,
    /// rows reported by services (control.report)
    reported: BTreeMap<String, Map<String, J>>,
    /// every row as last seen (key -> (info without "updated", updated))
    rows: BTreeMap<String, (Map<String, J>, f64)>,
    loot_squads: Map<String, J>,
    loot_kinds: Map<String, J>,
    recent_loot: VecDeque<J>,
    recent_commands: VecDeque<J>,
    respawn: Option<bool>,
    dirty: bool,
    written: f64,
    next_offer: u64,
}

pub struct Control {
    pub cfg: ControlCfg,
    reader: CommandReader,
    st: Mutex<State>,
    world: Arc<dyn ControlWorld>,
    bus: Option<EventBus<WorldEvent>>,
    log: Logger,
    /// the loot settings the overrides start from (ws_loot_squads / ws_loot_kinds)
    loot_base: (Map<String, J>, Map<String, J>),
}

fn custom(topic: &str, v: J) -> WorldEvent {
    WorldEvent::Custom {
        topic: topic.into(),
        data: Record::Other(OpaqueValue(Arc::new(v))),
    }
}

impl Control {
    pub fn new(
        cfg: ControlCfg,
        bap: &Map<String, J>,
        world: Arc<dyn ControlWorld>,
        bus: Option<EventBus<WorldEvent>>,
        log: Logger,
    ) -> Arc<Control> {
        let m = |k: &str| {
            bap.get(k)
                .and_then(J::as_object)
                .cloned()
                .unwrap_or_default()
        };
        // made at once (0777): world_sandbox.py / sandbox_ctl.py refuse a run without it (the Python made it at its first write)
        if let Err(e) = ensure_dir(&cfg.dir) {
            log.write(
                "handler",
                frontier_shell::fields![
                    ("note", "sandbox_control"),
                    ("directory", cfg.dir.to_string_lossy().to_string()),
                    ("error", e.to_string())
                ],
            );
        }
        Arc::new(Control {
            reader: CommandReader::with_file(cfg.dir.clone(), CMD_FILE).lenient(),
            cfg,
            st: Mutex::new(State::default()),
            world,
            bus,
            log,
            loot_base: (m("ws_loot_squads"), m("ws_loot_kinds")),
        })
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn line(&self, note: &str, fields: Vec<(&str, J)>) {
        let mut f: Vec<(std::borrow::Cow<'static, str>, J)> = vec![("note".into(), json!(note))];
        f.extend(fields.into_iter().map(|(k, v)| (k.to_string().into(), v)));
        self.log.write("handler", f);
    }

    /// The look every poll_s (control.poll on the connections' timers), on `rt`; ends with the control.
    pub fn spawn(self: &Arc<Self>, rt: &tokio::runtime::Handle) {
        let me = Arc::downgrade(self);
        let every = Duration::from_secs_f64(self.cfg.poll_s);
        rt.spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                let Some(m) = me.upgrade() else {
                    return;
                };
                m.poll(now_s());
            }
        });
    }

    /// One look: new lines, the queues offered, expiry, status.json when it changed.
    pub fn poll(&self, now: f64) {
        for t in self.reader.take() {
            match t {
                Taken::Skipped(n) => self.line(
                    "sandbox_control",
                    vec![
                        ("directory", json!(self.cfg.dir.to_string_lossy())),
                        ("skipped_bytes", json!(n)),
                        (
                            "hint",
                            json!("commands.jsonl already held lines when the server first looked: they belong to an earlier run"),
                        ),
                    ],
                ),
                Taken::Bad(e) => {
                    self.line(
                        "sandbox_command",
                        vec![("error", json!(format!("ValueError: {e}")))],
                    );
                    self.finish(&J::Null, &J::Null, false, None, Some(e), now);
                }
                Taken::Command(doc) | Taken::Other(doc) => self.take_line(&doc, now),
            }
        }
        self.offer(now);
        self.expire(now);
        self.write_status(now, 2.0);
    }

    fn take_line(&self, doc: &J, now: f64) {
        let c = match parse(doc, now) {
            Ok(c) => c,
            Err(e) => {
                let line = doc.to_string();
                self.line(
                    "sandbox_command",
                    vec![
                        ("line", json!(line.chars().take(400).collect::<String>())),
                        ("error", json!(format!("ValueError: {e}"))),
                    ],
                );
                let serial = doc.get("serial").cloned().unwrap_or(J::Null);
                self.finish(&serial, &J::Null, false, None, Some(e), now);
                return;
            }
        };
        self.line(
            "sandbox_command",
            vec![
                ("serial", c.serial.clone()),
                ("cmd", json!(c.cmd)),
                ("args", json!(c.args)),
                ("player", json!(c.player)),
            ],
        );
        self.recent(&c);
        if NOW_COMMANDS.contains(&c.cmd.as_str()) {
            self.now_command(&c, now);
        } else if HOST_COMMANDS.contains(&c.cmd.as_str()) {
            self.st().host.push_back(c);
        } else {
            self.queue_character_cmd(c);
        }
    }

    fn recent(&self, c: &Cmd) {
        let mut st = self.st();
        st.recent_commands
            .push_back(json!({"serial": c.serial, "cmd": c.cmd, "args": c.args}));
        while st.recent_commands.len() > 20 {
            st.recent_commands.pop_front();
        }
    }

    fn queue_character_cmd(&self, mut c: Cmd) {
        let mut st = self.st();
        st.next_offer += 1;
        c.offer = st.next_offer;
        st.character.push_back(c);
    }

    /// `queue_host`: a host-link part made by the server itself (HOST_INTERNAL chain_end), answered under its own serial.
    pub fn queue_host(&self, doc: &J, now: f64) {
        let Some(c) = self.internal(doc, now) else {
            return;
        };
        self.recent(&c);
        self.st().host.push_back(c);
    }

    /// `queue_character`: a character command made by the server itself (a beat's chain), also taken without a control directory.
    pub fn queue_character(&self, doc: &J, now: f64) {
        let Some(c) = self.internal(doc, now) else {
            return;
        };
        self.recent(&c);
        self.queue_character_cmd(c);
    }

    fn internal(&self, doc: &J, now: f64) -> Option<Cmd> {
        let cmd = doc.get("cmd").and_then(J::as_str)?.to_string();
        let mut extra = doc.as_object().cloned().unwrap_or_default();
        for k in ["serial", "cmd", "args", "player", "t"] {
            extra.remove(k);
        }
        Some(Cmd {
            serial: doc.get("serial").cloned().unwrap_or(J::Null),
            cmd,
            args: doc
                .get("args")
                .and_then(J::as_array)
                .map(|a| a.iter().map(py_str).collect())
                .unwrap_or_default(),
            t: doc.get("t").cloned().unwrap_or(J::Null),
            player: doc
                .get("player")
                .filter(|p| !p.is_null())
                .map(py_str)
                .filter(|p| !p.is_empty()),
            received: now,
            extra,
            offer: 0,
        })
    }

    /// The host queue to the instances, the character queue offered to the WorldServer.
    fn offer(&self, now: f64) {
        let host: Vec<Cmd> = self.st().host.iter().cloned().collect();
        for c in host {
            if let Some(result) = self.world.host(&c) {
                let taken = {
                    let mut st = self.st();
                    let n = st.host.len();
                    st.host.retain(|x| x != &c);
                    if n != st.host.len() && c.cmd == "respawn" {
                        st.respawn = c.args.first().map(|a| a == "on");
                    }
                    n != st.host.len()
                };
                if taken {
                    self.finish(&c.serial, &json!(c.cmd), true, Some(result), None, now);
                }
            }
        }
        let Some(bus) = &self.bus else {
            return;
        };
        let chars: Vec<Cmd> = self.st().character.iter().cloned().collect();
        for c in chars {
            let mut v = json!({"offer": c.offer, "serial": c.serial, "cmd": c.cmd, "args": c.args, "player": c.player, "t": c.t});
            if let Some(o) = v.as_object_mut() {
                o.extend(c.extra.clone());
            }
            bus.publish(custom("sandbox_character", v));
        }
    }

    /// The WorldServer's answers: "sandbox_taken" {offer} (out of the queue: not offered again, not expired) and "sandbox_result"
    /// {offer | serial, ok, result | error}.
    pub fn on_event(&self, topic: &str, f: &J, now: f64) {
        match topic {
            "sandbox_taken" => {
                if let Some(o) = f.get("offer").and_then(J::as_u64) {
                    self.st().character.retain(|c| c.offer != o);
                }
            }
            "sandbox_result" => {
                if let Some(o) = f.get("offer").and_then(J::as_u64) {
                    self.st().character.retain(|c| c.offer != o);
                }
                let ok = f.get("ok") == Some(&J::Bool(true));
                self.finish(
                    &f.get("serial").cloned().unwrap_or(J::Null),
                    &f.get("cmd").cloned().unwrap_or(J::Null),
                    ok,
                    ok.then(|| f.get("result").cloned().unwrap_or(J::Null)),
                    (!ok).then(|| {
                        f.get("error")
                            .map(py_str)
                            .unwrap_or_else(|| "failed".into())
                    }),
                    now,
                );
            }
            "control_report" => {
                if let (Some(k), Some(info)) = (
                    f.get("key").and_then(J::as_str),
                    f.get("info").and_then(J::as_object),
                ) {
                    self.st().reported.insert(k.to_string(), info.clone());
                }
            }
            "control_forget" => {
                if let Some(k) = f.get("key").and_then(J::as_str) {
                    self.st().reported.remove(k);
                }
            }
            "sandbox_loot" => {
                let mut e = f.as_object().cloned().unwrap_or_default();
                e.insert("t".into(), json!(round_to(now, 1)));
                let mut st = self.st();
                st.recent_loot.push_back(J::Object(e));
                while st.recent_loot.len() > 10 {
                    st.recent_loot.pop_front();
                }
            }
            "sandbox_queue_host" => self.queue_host(f, now),
            "sandbox_queue_character" => self.queue_character(f, now),
            _ => {}
        }
    }

    /// `_expire`
    fn expire(&self, now: f64) {
        let limit = self.cfg.timeout_s;
        let mut gone: Vec<(Cmd, &str)> = Vec::new();
        {
            let mut st = self.st();
            while st.host.front().is_some_and(|c| now - c.received > limit) {
                if let Some(c) = st.host.pop_front() {
                    gone.push((c, "host link"));
                }
            }
            while st
                .character
                .front()
                .is_some_and(|c| now - c.received > limit)
            {
                if let Some(c) = st.character.pop_front() {
                    gone.push((c, "character"));
                }
            }
        }
        for (c, what) in gone {
            self.finish(
                &c.serial,
                &json!(c.cmd),
                false,
                None,
                Some(format!(
                    "no {what} connection took the command within {} s (is the game in an activity / logged in?)",
                    py_g(limit)
                )),
                now,
            );
        }
    }

    /// `_now`: loot, catalog, status.
    fn now_command(&self, c: &Cmd, now: f64) {
        let cmd = json!(c.cmd);
        match c.cmd.as_str() {
            "loot" => {
                if c.args.len() != 2 {
                    return self.finish(
                        &c.serial,
                        &cmd,
                        false,
                        None,
                        Some(format!("usage: {USAGE_LOOT}")),
                        now,
                    );
                }
                let (what, table) = (&c.args[0], &c.args[1]);
                let result = if what.matches('/').count() == 2 {
                    let Some(key) = frontier_server_slot(what) else {
                        return self.finish(
                            &c.serial,
                            &cmd,
                            false,
                            None,
                            Some(format!(
                                "'{what}' is not a slot (<bundle hex>/<type>/<index>)"
                            )),
                            now,
                        );
                    };
                    self.st()
                        .loot_squads
                        .insert(key.clone(), json!({"kill": table}));
                    json!({"squad": key, "kill_table": table, "note": "rolled at this squad's next kill (the table must exist)"})
                } else {
                    self.st()
                        .loot_kinds
                        .insert(what.clone(), json!({"kill": table}));
                    json!({"kind": what, "kill_table": table, "note": "rolled at the next kill of a squad of this kind"})
                };
                if let Some(bus) = &self.bus {
                    bus.publish(custom(
                        "sandbox_loot_overrides",
                        J::Object(self.loot_overrides()),
                    ));
                }
                self.finish(&c.serial, &cmd, true, Some(result), None, now);
            }
            "catalog" => match self.world.catalog(&c.args) {
                Ok(r) => self.finish(&c.serial, &cmd, true, Some(r), None, now),
                Err(e) => self.finish(
                    &c.serial,
                    &cmd,
                    false,
                    None,
                    Some(format!("{e} - usage: {USAGE_CATALOG}")),
                    now,
                ),
            },
            _ => {
                let s = self.status(now);
                self.finish(&c.serial, &cmd, true, Some(s), None, now);
            }
        }
    }

    /// `loot_overrides`: the run-time loot assignments as ws_loot_squads / ws_loot_kinds additions.
    pub fn loot_overrides(&self) -> Map<String, J> {
        let st = self.st();
        let mut out = Map::new();
        if !st.loot_squads.is_empty() {
            let mut m = self.loot_base.0.clone();
            m.extend(st.loot_squads.clone());
            out.insert("ws_loot_squads".into(), J::Object(m));
        }
        if !st.loot_kinds.is_empty() {
            let mut m = self.loot_base.1.clone();
            m.extend(st.loot_kinds.clone());
            out.insert("ws_loot_kinds".into(), J::Object(m));
        }
        out
    }

    /// The respawn switch (`STATE["respawn"]`): None = the sandbox file's.
    pub fn respawn(&self) -> Option<bool> {
        self.st().respawn
    }

    /// Refreshes the rows (the server's own + the reported ones); a change marks the status dirty (control.report).
    fn refresh_rows(&self, now: f64) {
        let mut rows = self.world.rows();
        let reported: Vec<(String, Map<String, J>)> = self
            .st()
            .reported
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        rows.retain(|(k, _)| !reported.iter().any(|(r, _)| r == k));
        rows.extend(reported);
        let mut st = self.st();
        let keys: Vec<String> = rows.iter().map(|(k, _)| k.clone()).collect();
        let before = st.rows.len();
        st.rows.retain(|k, _| keys.contains(k));
        if st.rows.len() != before {
            st.dirty = true;
        }
        for (k, info) in rows {
            match st.rows.get_mut(&k) {
                Some((old, t)) if *old == info => {
                    *t = round_to(now, 1);
                }
                _ => {
                    st.rows.insert(k, (info, round_to(now, 1)));
                    st.dirty = true;
                }
            }
        }
    }

    /// `status`
    pub fn status(&self, now: f64) -> J {
        self.refresh_rows(now);
        let st = self.st();
        let rows = |kind: &str| -> Vec<J> {
            st.rows
                .iter()
                .filter(|(_, (v, t))| {
                    v.get("kind").and_then(J::as_str) == Some(kind) && now - t < 120.0
                })
                .map(|(k, (v, t))| {
                    let mut m = v.clone();
                    m.insert("updated".into(), json!(t));
                    m.insert("key".into(), json!(k));
                    J::Object(m)
                })
                .collect()
        };
        let mut lo = Map::new();
        if !st.loot_squads.is_empty() {
            lo.insert("squads".into(), J::Object(st.loot_squads.clone()));
        }
        if !st.loot_kinds.is_empty() {
            lo.insert("kinds".into(), J::Object(st.loot_kinds.clone()));
        }
        let mut q = Map::new();
        if !st.host.is_empty() {
            q.insert("host".into(), json!(st.host.len()));
        }
        if !st.character.is_empty() {
            q.insert("character".into(), json!(st.character.len()));
        }
        let lc: Vec<J> = st
            .recent_commands
            .iter()
            .skip(st.recent_commands.len().saturating_sub(10))
            .cloned()
            .collect();
        json!({"t": round_to(now, 1), "host_links": rows("host_link"), "players": rows("gateway"), "respawn": st.respawn,
               "loot_overrides": if lo.is_empty() { J::Null } else { J::Object(lo) },
               "last_loot": st.recent_loot.iter().cloned().collect::<Vec<_>>(), "last_commands": lc,
               "queued": if q.is_empty() { J::Null } else { J::Object(q) }})
    }

    fn put_status(&self, now: f64) {
        let s = self.status(now);
        let dir = &self.cfg.dir;
        let r = ensure_dir(dir).and_then(|_| {
            frontier_social::control::write_replace(
                dir,
                STATUS_FILE,
                &frontier_shell::store::to_json_indent1(&s),
            )
        });
        if let Err(e) = r {
            self.line(
                "sandbox_control",
                vec![
                    ("directory", json!(dir.to_string_lossy())),
                    ("error", json!(e.to_string())),
                ],
            );
        }
    }

    /// `write_status`: when something changed, at most every `every` s.
    pub fn write_status(&self, now: f64, every: f64) {
        self.refresh_rows(now);
        {
            let mut st = self.st();
            if !st.dirty || now - st.written < every {
                return;
            }
            st.dirty = false;
            st.written = now;
        }
        self.put_status(now);
    }

    /// `finish`: results.jsonl, status.json, the log.
    pub fn finish(
        &self,
        serial: &J,
        cmd: &J,
        ok: bool,
        result: Option<J>,
        error: Option<String>,
        now: f64,
    ) {
        self.line(
            "sandbox_result",
            vec![
                ("serial", serial.clone()),
                ("cmd", cmd.clone()),
                ("ok", json!(ok)),
                ("result", result.clone().unwrap_or(J::Null)),
                ("error", json!(error)),
            ],
        );
        let body = if ok {
            ("result", result.unwrap_or(J::Null))
        } else {
            ("error", json!(error))
        };
        let dir = &self.cfg.dir;
        let r = ensure_dir(dir).and_then(|_| {
            use std::io::Write;
            let mut f = frontier_social::control::open_append(&dir.join(RES_FILE))?;
            let mut l = result_line(serial, cmd, ok, now, body);
            l.push('\n');
            f.write_all(l.as_bytes())
        });
        if let Err(e) = r {
            self.line(
                "sandbox_control",
                vec![
                    ("directory", json!(dir.to_string_lossy())),
                    ("error", json!(e.to_string())),
                    (
                        "hint",
                        json!("the result could not be written; the server log has it"),
                    ),
                ],
            );
        }
        self.put_status(now);
    }
}

/// Python's `%g` for the timeout in the expiry text.
fn py_g(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        format!("{}", x as i64)
    } else {
        format!("{x}")
    }
}

/// sandbox.slot_key + key_text: "b/t/i" (hex bundle) -> "BBBBBBBB/t/i", None when malformed.
fn frontier_server_slot(text: &str) -> Option<String> {
    let p: Vec<&str> = text.split('/').collect();
    if p.len() != 3 {
        return None;
    }
    let b = u64::from_str_radix(p[0].trim(), 16).ok()?;
    let t: i64 = p[1].trim().parse().ok()?;
    let i: i64 = p[2].trim().parse().ok()?;
    Some(format!("{:08X}/{t}/{i}", b & 0xFFFF_FFFF))
}

/// Subscribes the control to its world events.
pub fn route(bus: &EventBus<WorldEvent>, c: Arc<Control>) -> frontier_actor::Subscription {
    const TOPICS: [&str; 7] = [
        "sandbox_taken",
        "sandbox_result",
        "control_report",
        "control_forget",
        "sandbox_loot",
        "sandbox_queue_host",
        "sandbox_queue_character",
    ];
    let r = frontier_actor::Recipient::from_sink("sandbox_control", move |ev: WorldEvent| {
        if let WorldEvent::Custom {
            topic,
            data: Record::Other(o),
        } = &ev
        {
            if let Some(f) = o.0.downcast_ref::<J>() {
                c.on_event(topic, f, now_s());
            }
        }
    });
    bus.subscribe_filtered(
        r,
        |ev| matches!(ev, WorldEvent::Custom { topic, .. } if TOPICS.contains(&topic.as_str())),
    )
}

// ---- the server's ControlWorld ---------------------------------------------------------------------------------------------------------

/// Over the activity host's registry, the WorldServer's book, the signed-in links and the Rules.
pub struct ServerWorld {
    pub host: Option<Arc<frontier_host::HostService>>,
    pub world: Arc<frontier_world::World>,
    pub rules: Arc<crate::rules_cache::RulesCache>,
    /// signed-in XUIDs (the directory's players; refreshed by the poll task)
    pub online: Arc<Mutex<Vec<String>>>,
    pub loot_settings: Box<dyn Fn() -> Map<String, J> + Send + Sync>,
}

/// The names a command's player can match for this character (worldserver `_is_command_for_me`: name, id decimal / hex, account).
fn matches_player(
    want: &str,
    character: Option<&Map<String, J>>,
    account_id: Option<i64>,
    xuid: Option<&str>,
) -> bool {
    let w = want.to_lowercase();
    let mut names: Vec<String> = Vec::new();
    if let Some(c) = character {
        if let Some(n) = c.get("name").and_then(J::as_str) {
            names.push(n.to_string());
        }
        if let Some(id) = c.get("id").and_then(J::as_i64) {
            names.push(id.to_string());
            names.push(format!("{:016x}", id as u64));
            names.push(format!("0x{:016x}", id as u64));
        }
    }
    if let Some(a) = account_id {
        names.push(a.to_string());
    }
    if let Some(x) = xuid {
        names.push(x.to_string());
    }
    names.iter().any(|n| !n.is_empty() && n.to_lowercase() == w)
}

impl ServerWorld {
    fn character(&self, account: Option<i64>, character: Option<i64>) -> Option<Map<String, J>> {
        use frontier_world::AccountsRead;
        let a = self.world.book.by_id(account? as u64)?;
        a.character(character? as u64).cloned()
    }
}

impl ControlWorld for ServerWorld {
    fn host(&self, c: &Cmd) -> Option<J> {
        let h = self.host.as_ref()?;
        let mut insts = h.registry.all_facts();
        insts.retain(|f| !f.members.is_empty());
        insts.sort_by(|a, b| a.created.total_cmp(&b.created));
        let (inst, member) = match &c.player {
            Some(p) => insts.iter().find_map(|f| {
                f.members
                    .iter()
                    .find(|m| {
                        let ch = self.character(m.account_id, m.character_id);
                        let by_id =
                            ch.is_none() && m.character_id.is_some_and(|id| id.to_string() == *p);
                        by_id || matches_player(p, ch.as_ref(), m.account_id, m.xuid.as_deref())
                    })
                    .map(|m| (f, m))
            })?,
            None => {
                let f = insts.first()?;
                (f, f.members.first()?)
            }
        };
        let runner = member.character_id.unwrap_or(0);
        let (name, args) = if c.cmd == "chain_end" {
            let activity = c.extra.get("activity").map(py_str).unwrap_or_default();
            (
                "chain_end".to_string(),
                vec![
                    c.args.first().cloned().unwrap_or_else(|| "2".into()),
                    activity,
                    runner.to_string(),
                ],
            )
        } else {
            let mut a = vec![runner.to_string(), c.cmd.clone()];
            a.extend(c.args.iter().cloned());
            ("sandbox_ctl".to_string(), a)
        };
        if !h.command(
            inst.host_id,
            frontier_instance::Command::Feature { name, args },
        ) {
            return None;
        }
        Some(
            json!({"sent_to": {"host_id": format!("0x{:016X}", inst.host_id), "instance": inst.key.to_json(),
                                "member_index": member.member_index, "character_id": member.character_id},
                    "note": "taken by the instance; its outcome is the instance's sandbox_result line in the server log"}),
        )
    }

    fn rows(&self) -> Vec<(String, Map<String, J>)> {
        let mut out = Vec::new();
        if let Some(h) = &self.host {
            for f in h.registry.all_facts() {
                for m in &f.members {
                    let mut r = Map::new();
                    r.insert("kind".into(), json!("host_link"));
                    r.insert("activity_index".into(), json!(f.activity_index));
                    r.insert("bubble".into(), json!(m.bubble));
                    r.insert("character_id".into(), json!(m.character_id));
                    r.insert("member_index".into(), json!(m.member_index));
                    r.insert("instance".into(), f.key.to_json());
                    r.insert("player".into(), json!(m.xuid));
                    out.push((format!("host:{:016x}:{}", f.host_id, m.link.0), r));
                }
            }
        }
        let online = self.online.lock().map(|g| g.clone()).unwrap_or_default();
        for a in self.world.book.accounts().iter() {
            let x = a.xuid();
            if !online.iter().any(|o| o.eq_ignore_ascii_case(&x)) {
                continue;
            }
            let Some(c) = a.characters.iter().max_by(|p, q| {
                let t = |c: &Map<String, J>, k: &str| c.get(k).and_then(J::as_f64).unwrap_or(0.0);
                (t(p, "selected_t"), t(p, "profile_t"))
                    .partial_cmp(&(t(q, "selected_t"), t(q, "profile_t")))
                    .unwrap_or(std::cmp::Ordering::Equal)
            }) else {
                continue;
            };
            let mut r = Map::new();
            r.insert("kind".into(), json!("gateway"));
            r.insert(
                "character_id".into(),
                c.get("id").cloned().unwrap_or(J::Null),
            );
            r.insert("class".into(), c.get("class").cloned().unwrap_or(J::Null));
            r.insert("name".into(), c.get("name").cloned().unwrap_or(J::Null));
            r.insert("player".into(), json!(x));
            r.insert("account_id".into(), json!(a.account_id));
            r.insert(
                "level".into(),
                json!(frontier_world::items::character_level(c)),
            );
            out.push((format!("gateway:{x}"), r));
        }
        out
    }

    fn catalog(&self, args: &[String]) -> Result<J, String> {
        let what = args
            .first()
            .map(|a| a.to_lowercase())
            .unwrap_or_else(|| "kits".into());
        let rules = self
            .rules
            .get()
            .ok_or("the item rules do not build on this world")?;
        match what.as_str() {
            "kits" | "custom" => Err(format!(
                "`catalog {what}` is not on the Rust server yet (frontier-world has no kits / custom item names)"
            )),
            "loot" => {
                let s = (self.loot_settings)();
                Ok(json!({"tables": rules.loot.tables.keys().collect::<Vec<_>>(),
                          "enabled": !rules.loot.tables.is_empty(),
                          "problems": if rules.loot.problems.is_empty() { J::Null } else { json!(rules.loot.problems) },
                          "file": s.get("ws_loot_file")}))
            }
            _ => {
                let mut rows = Vec::new();
                for t in args[0].split(',') {
                    let index: i64 = t.trim().parse().map_err(|_| {
                        format!("invalid literal for int() with base 10: '{}'", t)
                    })?;
                    let info = rules.catalog.item(index).cloned().unwrap_or(json!({}));
                    let g = |k: &str| info.get(k).cloned().filter(|v| !v.is_null());
                    let give = if info.get("instanced") == Some(&J::Bool(false)) {
                        if g("bucket").is_some() {
                            "ok".to_string()
                        } else {
                            format!("the bucket of stack item {index} is not known")
                        }
                    } else if g("bucket").is_none() && g("equip_slot").is_none() {
                        format!("the bucket of item {index} is not known (not in game/arsenal.json, the built-in table or ws_item_catalog_file)")
                    } else {
                        "ok".to_string()
                    };
                    let mut r = Map::new();
                    r.insert("index".into(), json!(index));
                    for k in ["name", "bucket", "equip_slot", "instanced", "pattern", "pattern_source", "tier", "dlc_suspect"] {
                        if let Some(v) = g(k) {
                            r.insert(k.into(), v);
                        }
                    }
                    r.insert("give".into(), json!(give));
                    rows.push(J::Object(r));
                }
                Ok(json!({"items": rows}))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dumps_and_lines_as_the_pythons() {
        assert_eq!(
            py_dumps(&json!({"a": [1, "é"], "b": null})),
            "{\"a\": [1, \"\\u00e9\"], \"b\": null}"
        );
        assert_eq!(
            result_line(
                &json!("s1"),
                &json!("status"),
                false,
                12.34567,
                ("error", json!("x"))
            ),
            r#"{"serial": "s1", "cmd": "status", "ok": false, "t": 12.346, "error": "x"}"#
        );
        assert_eq!(
            frontier_server_slot("7ae7a451/1/4").as_deref(),
            Some("7AE7A451/1/4")
        );
        assert_eq!(frontier_server_slot("zz/1/4"), None);
        assert_eq!(py_g(30.0), "30");
        assert_eq!(py_g(0.5), "0.5");
    }
}
