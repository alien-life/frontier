//! ServerRE CX1 (WP L, research/playtest/pt_20261030/PLAN_CX1.md I1 + I4): the death note Xenia prints, and the card of a crash
//! report v2 (`card.json`, at most 4 KB): what triage reads first.
//!
//! - The death note (I1): `XDR-DEATH {"v":1,"kind":...}` on Xenia's stdout (and the same text as one XELOGE line), before the
//!   guest stops. The session reader keeps the last one (`Seen::line`).
//! - The card (I4): kind / code / msg, where (pc, lr, the chain's function starts), context (the last `instance` notice and `where`
//!   answer), build (Xenia's Build line, the launcher, the manifest's patch names + sha256 and knobs), host (OS, CPU and its
//!   flags, GPU, driver, VRAM at the last "vram swap" line, RAM), guards, session (minutes, fps). Every fact that is not known is
//!   left out; v1-style inputs (no death note, an older Xenia) still get a card from the exit status and the logs.

use serde_json::{json, Map, Value};

/// The death note's marker on Xenia's output.
pub const DEATH_MARK: &str = "XDR-DEATH ";
/// The longest death note kept (I1 caps it at 16 KB).
pub const DEATH_MAX: usize = 20 << 10;
/// The card's size cap (I4).
pub const CARD_MAX: usize = 4096;
/// The build facts the session writes beside its logs (the manifest's patch names + sha256 and knobs).
pub const BUILD_FILE: &str = "build.json";

// ---- the death note -------------------------------------------------------------------------------------------------------

/// The JSON text of a death-note line ("XDR-DEATH {...}", also inside a log line "!> F8000004 XDR-DEATH {...}").
pub fn death_text(line: &str) -> Option<&str> {
    let i = line.find(DEATH_MARK)?;
    let t = line[i + DEATH_MARK.len()..].trim();
    (t.starts_with('{') && t.len() <= DEATH_MAX).then_some(t)
}

/// A death note as JSON (an object with a string `kind`), or None when the text is not one.
pub fn parse_death(text: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(text).ok()?;
    v.get("kind")?.as_str()?;
    v.is_object().then_some(v)
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str).filter(|x| !x.is_empty())
}

/// A field as text: strings as they are, numbers in decimal.
fn txt(v: &Value, k: &str) -> Option<String> {
    match v.get(k)? {
        Value::String(x) if !x.is_empty() => Some(x.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn cut(x: &str, n: usize) -> String {
    x.chars().map(|c| if c.is_control() { ' ' } else { c }).take(n).collect()
}

/// A host_signal note for a request to quit (SIGHUP / SIGINT / SIGTERM): not a crash.
pub fn death_is_quit(v: &Value) -> bool {
    if s(v, "kind") != Some("host_signal") {
        return false;
    }
    let code = txt(v, "code").unwrap_or_default().to_ascii_uppercase();
    let msg = s(v, "msg").unwrap_or("").to_ascii_uppercase();
    ["1", "2", "15", "0X1", "0X2", "0XF", "0X0000000F", "SIGHUP", "SIGINT", "SIGTERM"].contains(&code.as_str())
        || ["SIGHUP", "SIGINT", "SIGTERM"].iter().any(|q| msg.contains(q))
}

/// The one-line reason of a death note: "vhalt 0xA04D5357: <msg> (pc 0x82BF3E10 in 0x82BF3E00, lr 0x..., thread <name>)".
pub fn death_reason(v: &Value) -> String {
    let kind = s(v, "kind").unwrap_or("death");
    let mut r = String::from(match kind {
        "bugcheck" => "the game stopped on a bug check (KeBugCheck)",
        "vhalt" => "the game halted (RELEASE_VHALT)",
        "raise" => "the game raised an exception",
        "cpp_exception" => "a C++ exception in the game",
        "fault" => "the game crashed inside the emulator",
        "break" => "the game hit a break",
        "debug_listener" => "the game called its debug listener",
        "fatal" => "Xenia stopped on a fatal error",
        "device_lost" => "the graphics device was lost",
        "host_signal" => "the emulator crashed (host signal)",
        _ => "the game stopped",
    });
    if let Some(c) = txt(v, "code") {
        r.push_str(&format!(" {c}"));
    }
    if let Some(m) = s(v, "msg") {
        r.push_str(&format!(": {}", cut(m, 160)));
    }
    let mut at = Vec::new();
    if let Some(pc) = s(v, "pc") {
        at.push(match s(v, "pc_fn") {
            Some(f) if f != pc => format!("pc {pc} in {f}"),
            _ => format!("pc {pc}"),
        });
    }
    if let Some(lr) = s(v, "lr") {
        at.push(format!("lr {lr}"));
    }
    if let Some(n) = v.get("thread").and_then(|t| s(t, "name")) {
        at.push(format!("thread {n}"));
    }
    if !at.is_empty() {
        r.push_str(&format!(" ({})", at.join(", ")));
    }
    r
}

// ---- what the session saw -------------------------------------------------------------------------------------------------

/// The facts the session reader keeps from Xenia's lines (with the session second they came at), and the same facts scanned from
/// a log file afterwards (no second: None).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    /// The FIRST death note's JSON text, and when. Xenia writes up to 8 notes per process (NOTES_CX1_X); the first is the cause
    /// (a KeBugCheck's note is followed by a `break` note from the CRT's next trap).
    pub death: Option<(Option<u64>, String)>,
    /// I2: the last `XDR: instance {json}`.
    pub instance: Option<(Option<u64>, String)>,
    /// The last answered `XDR: notice where ... ok=true ...` (the text after "where ").
    pub where_: Option<(Option<u64>, String)>,
    /// The last "XDR: vram swap ..." line.
    pub vram: Option<String>,
    /// I1's startup line "XDR: host cpu ...".
    pub host_cpu: Option<String>,
    /// The session second at the end (the last frame-clock tick).
    pub end_sec: u64,
}

impl Seen {
    /// One line of Xenia's output at session second `sec` (None: read from a file afterwards).
    pub fn line(&mut self, l: &str, sec: Option<u64>) {
        if let Some(t) = death_text(l) {
            // ServerRE CX1: the first note wins (the cause); later ones are its consequences
            if self.death.is_none() && parse_death(t).is_some() {
                self.death = Some((sec, t.to_string()));
            }
            return;
        }
        let Some(i) = l.find("XDR: ") else { return };
        let r = &l[i + 5..];
        if let Some(j) = r.strip_prefix("instance ") {
            if j.trim_start().starts_with('{') {
                self.instance = Some((sec, j.trim().chars().take(2048).collect()));
            }
        } else if let Some(w) = r.strip_prefix("notice where ") {
            if w.contains("ok=true") {
                self.where_ = Some((sec, w.trim().chars().take(400).collect()));
            }
        } else if r.starts_with("vram swap ") {
            self.vram = Some(r.trim().chars().take(600).collect());
        } else if r.starts_with("host cpu ") {
            self.host_cpu = Some(r.trim().chars().take(600).collect());
        }
    }

    /// The same facts from a log's text (xdr.log; the death note from xenia.log's raw tail), without seconds.
    pub fn scan(text: &str) -> Seen {
        let mut s = Seen::default();
        for l in text.lines() {
            s.line(l, None);
        }
        s
    }

    /// `other`'s facts where this one has none.
    pub fn fill_from(&mut self, other: Seen) {
        if self.death.is_none() {
            self.death = other.death;
        }
        if self.instance.is_none() {
            self.instance = other.instance;
        }
        if self.where_.is_none() {
            self.where_ = other.where_;
        }
        if self.vram.is_none() {
            self.vram = other.vram;
        }
        if self.host_cpu.is_none() {
            self.host_cpu = other.host_cpu;
        }
    }
}

/// `k=v` tokens of a line ("pos=(-2.84,268.61,-874.68) bubble=3 ok=true"), or the object when the text is JSON.
pub fn kv(d: &str) -> Map<String, Value> {
    if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(d) {
        return m;
    }
    let mut m = Map::new();
    for t in d.split_whitespace() {
        if let Some((k, v)) = t.split_once('=') {
            if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                let v = v.trim_end_matches(',');
                let val = v.parse::<i64>().map(Value::from).unwrap_or_else(|_| Value::String(v.to_string()));
                m.insert(k.to_string(), val);
            }
        }
    }
    m
}

/// I1's startup line: "host cpu '<brand>' flags a,b,c x64_mask 0x1F ram_mb 32018" -> (brand, flags, x64_mask, ram_mb).
pub fn parse_host_cpu(l: &str) -> (Option<String>, Vec<String>, Option<String>, Option<u64>) {
    let r = l.split("host cpu ").nth(1).unwrap_or("");
    let brand = r.strip_prefix('\'').and_then(|x| x.split('\'').next()).map(|b| b.trim().to_string()).filter(|b| !b.is_empty());
    let after = |key: &str| r.split(key).nth(1).and_then(|x| x.split_whitespace().next()).map(str::to_string);
    let flags = after(" flags ").map(|f| f.split(',').filter(|x| !x.is_empty()).map(str::to_string).collect()).unwrap_or_default();
    (brand, flags, after(" x64_mask "), after(" ram_mb ").and_then(|x| x.parse().ok()))
}

/// "vram swap 171000: heap 0 local 6888 / 11226 MB ..." -> (used, budget) of heap 0.
pub fn parse_vram(l: &str) -> Option<(u64, u64)> {
    let r = l.split("heap 0 local ").nth(1)?;
    let mut it = r.split_whitespace();
    let used = it.next()?.parse().ok()?;
    (it.next()? == "/").then_some(())?;
    Some((used, it.next()?.parse().ok()?))
}

/// From Xenia's first lines: the Build line, and the driver ("NVIDIA 617.14", else the Vulkan device line's driver version).
pub fn head_facts(head: &[String]) -> (Option<String>, Option<String>) {
    let after = |key: &str| head.iter().find_map(|l| l.split(key).nth(1).map(|x| x.trim().to_string())).filter(|x| !x.is_empty());
    let build = after("Build: ");
    let driver = match (after("* driverName: "), after("* driverInfo: ")) {
        (Some(n), Some(i)) => Some(format!("{n} {i}")),
        (Some(n), None) => Some(n),
        _ => head.iter().find(|l| l.contains("Vulkan device '")).and_then(|l| l.split("driver version ").nth(1)).map(|v| format!("driver version {}", v.trim())),
    };
    (build, driver)
}

// ---- this machine ---------------------------------------------------------------------------------------------------------

/// The CPU features Xenia's x64 backend cares about (I1's list), as this CPU reports them.
pub fn cpu_flags() -> Vec<&'static str> {
    #[allow(unused_mut)]
    let mut v: Vec<&'static str> = Vec::new();
    #[cfg(target_arch = "x86_64")]
    {
        macro_rules! f {
            ($($name:tt => $tag:expr),*) => {
                $(if std::arch::is_x86_feature_detected!($name) { v.push($tag); })*
            };
        }
        f!("sse4.1" => "sse4_1", "avx" => "avx", "avx2" => "avx2", "fma" => "fma", "bmi1" => "bmi1", "bmi2" => "bmi2", "lzcnt" => "lzcnt",
           "avx512f" => "avx512f", "avx512vl" => "avx512vl", "avx512bw" => "avx512bw", "avx512dq" => "avx512dq");
    }
    v
}

#[cfg(windows)]
fn windows_ram_mb() -> Option<u64> {
    // MEMORYSTATUSEX (sysinfoapi.h), kernel32's GlobalMemoryStatusEx: std only, no new crate
    #[repr(C)]
    struct MemoryStatusEx {
        length: u32,
        memory_load: u32,
        total_phys: u64,
        avail_phys: u64,
        total_page_file: u64,
        avail_page_file: u64,
        total_virtual: u64,
        avail_virtual: u64,
        avail_extended_virtual: u64,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }
    let mut m = MemoryStatusEx {
        length: std::mem::size_of::<MemoryStatusEx>() as u32,
        memory_load: 0,
        total_phys: 0,
        avail_phys: 0,
        total_page_file: 0,
        avail_page_file: 0,
        total_virtual: 0,
        avail_virtual: 0,
        avail_extended_virtual: 0,
    };
    // SAFETY: m is a properly sized, initialised MEMORYSTATUSEX with dwLength set, as the API requires
    let ok = unsafe { GlobalMemoryStatusEx(&mut m) };
    (ok != 0 && m.total_phys > 0).then_some(m.total_phys >> 20)
}

/// The machine's RAM in MB (Linux: /proc/meminfo; Windows: GlobalMemoryStatusEx).
pub fn ram_mb() -> Option<u64> {
    #[cfg(windows)]
    {
        windows_ram_mb()
    }
    #[cfg(not(windows))]
    {
        std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|t| t.lines().find_map(|l| l.strip_prefix("MemTotal:").and_then(|r| r.split_whitespace().next()).and_then(|v| v.parse::<u64>().ok())))
            .map(|kb| kb / 1024)
    }
}

// ---- the session's build facts --------------------------------------------------------------------------------------------

/// What the session ran: the manifest's commit, the patch files handed to Xenia (name + sha256 of the bytes written), and the
/// manifest's XDR_* knobs. XDR_POKE's words are not written (only their count and a digest): they are server data.
pub fn build_facts(m: &frontier_proto::manifest::Manifest, files: &[(String, String)]) -> Value {
    let mut knobs = Map::new();
    for (k, v) in &m.env {
        if !k.starts_with("XDR_") {
            continue;
        }
        let val = if k == "XDR_POKE" {
            format!("{} words, sha256 {}", v.split(',').filter(|x| !x.is_empty()).count(), &frontier_proto::manifest::hex_sha256(v.as_bytes())[..16])
        } else {
            cut(v, 64)
        };
        knobs.insert(k.clone(), Value::String(val));
    }
    let args: Vec<&String> = m.xenia_args.iter().filter(|a| a.starts_with("--xdr_") && a.len() <= 80).collect();
    json!({
        "v": 1,
        "manifest_commit": m.source_commit,
        "manifest_built": m.built_utc,
        "patches": files.iter().map(|(n, h)| json!({"name": n, "sha256": h})).collect::<Vec<_>>(),
        "knobs": knobs,
        "xdr_args": args,
    })
}

// ---- the card -------------------------------------------------------------------------------------------------------------

/// Everything the card is made of (crash.rs gathers it).
pub struct CardIn<'a> {
    /// The report's kind (info.kind) and the v1 reason.
    pub kind: &'a str,
    pub reason: &'a str,
    pub exit: Option<&'a crate::crash::ExitInfo>,
    pub death: Option<&'a Value>,
    pub seen: &'a Seen,
    pub head: &'a [String],
    pub build: Option<&'a Value>,
    pub game: Option<&'a crate::crash_game::GameCrash>,
    pub system: &'a Value,
    pub gpu: &'a str,
    pub duration_s: u64,
    pub fps_mean: Option<f64>,
    pub ended: &'a str,
}

fn put(m: &mut Map<String, Value>, k: &str, v: Option<Value>) {
    if let Some(v) = v.filter(|v| !v.is_null() && v.as_str() != Some("") && v.as_array().is_none_or(|a| !a.is_empty()) && v.as_object().is_none_or(|o| !o.is_empty())) {
        m.insert(k.to_string(), v);
    }
}

/// The last timeline entry of the death note named `e`: (its time, its fields).
fn timeline_last(death: Option<&Value>, e: &str) -> Option<(Option<f64>, Map<String, Value>)> {
    let tl = death?.get("timeline")?.as_array()?;
    let ent = tl.iter().rev().find(|x| s(x, "e") == Some(e))?;
    let d = match ent.get("d") {
        Some(Value::String(d)) => kv(d),
        Some(Value::Object(o)) => o.clone(),
        _ => Map::new(),
    };
    Some((ent.get("t").and_then(Value::as_f64), d))
}

fn context(c: &CardIn) -> Map<String, Value> {
    let mut m = Map::new();
    let end = c.seen.death.as_ref().and_then(|d| d.0).unwrap_or(c.seen.end_sec);
    let tl_end = c.death.and_then(|d| d.get("timeline")?.as_array()?.last()?.get("t")?.as_f64());
    // the instance notice: the session's own line first (I2's whole object), else the death note's timeline
    let inst = c.seen.instance.as_ref().map(|(sec, j)| (sec.map(|x| end.saturating_sub(x) as f64), kv(j))).or_else(|| {
        timeline_last(c.death, "instance").map(|(t, d)| (t.zip(tl_end).map(|(t, e)| ((e - t) * 10.0).round() / 10.0), d))
    });
    if let Some((since, d)) = inst {
        for k in ["scenario", "row", "host_id", "member_index", "members", "mm_host", "generation"] {
            put(&mut m, k, d.get(k).cloned());
        }
        put(&mut m, "since_instance_s", since.map(Value::from));
    }
    let wh = c.seen.where_.as_ref().map(|(sec, w)| (sec.map(|x| end.saturating_sub(x) as f64), kv(w))).or_else(|| {
        timeline_last(c.death, "where").map(|(t, d)| (t.zip(tl_end).map(|(t, e)| ((e - t) * 10.0).round() / 10.0), d))
    });
    if let Some((since, d)) = wh {
        put(&mut m, "bubble", d.get("bubble").cloned());
        put(&mut m, "pos", d.get("pos").cloned());
        put(&mut m, "since_where_s", since.map(Value::from));
    }
    m
}

/// The card (I4) as JSON, at most CARD_MAX bytes.
pub fn card(c: &CardIn) -> Value {
    let d = c.death;
    let mut top = Map::new();
    top.insert("v".into(), json!(1));
    top.insert("kind".into(), json!(d.and_then(|d| s(d, "kind")).unwrap_or(c.kind)));
    // code: the death note's; else the exit status (an NTSTATUS in hex, a signal number, an exit code)
    let code = d.and_then(|d| txt(d, "code")).or_else(|| {
        let e = c.exit?;
        e.signal.map(|s| format!("signal {s}")).or_else(|| e.code.filter(|&x| x != 0).map(|x| if (x as u32) >= 0x8000_0000 { format!("0x{:08X}", x as u32) } else { format!("exit {x}") }))
    });
    put(&mut top, "code", code.map(Value::from));
    let game_msg = c.game.and_then(|g| g.halt.as_ref()).map(|(h, i)| if i.is_empty() { h.clone() } else { format!("{h}: {i}") });
    let msg = d.and_then(|d| s(d, "msg").map(str::to_string)).or(game_msg).unwrap_or_else(|| c.reason.to_string());
    put(&mut top, "msg", Some(json!(cut(&msg, 200))));
    if let Some(d) = d {
        let mut w = Map::new();
        for k in ["pc", "pc_fn", "lr", "lr_fn"] {
            put(&mut w, k, d.get(k).cloned());
        }
        let chain: Vec<Value> = d.get("chain").and_then(Value::as_array).map(|a| a.iter().filter_map(|f| f.get("fn").or(f.get("ra")).cloned()).take(8).collect()).unwrap_or_default();
        put(&mut w, "chain_fn", Some(Value::Array(chain)));
        put(&mut w, "thread", d.get("thread").cloned());
        put(&mut top, "where", Some(Value::Object(w)));
    }
    put(&mut top, "context", Some(Value::Object(context(c))));

    let (xbuild, driver) = head_facts(c.head);
    let mut b = Map::new();
    put(&mut b, "xenia_build", xbuild.map(Value::from));
    put(&mut b, "xenia", Some(json!(crate::payload::version())));
    put(&mut b, "launcher", Some(json!(crate::config::VERSION)));
    put(&mut b, "channel", Some(json!(crate::crash::channel())));
    if let Some(bf) = c.build {
        put(&mut b, "manifest_commit", bf.get("manifest_commit").cloned());
        put(&mut b, "patches", bf.get("patches").cloned());
        put(&mut b, "knobs", bf.get("knobs").cloned());
        put(&mut b, "xdr_args", bf.get("xdr_args").cloned());
    }
    put(&mut top, "build", Some(Value::Object(b)));

    let mut h = Map::new();
    let sys = c.system;
    put(&mut h, "os", sys.get("os").cloned());
    put(&mut h, "cpu", sys.get("cpu").cloned());
    put(&mut h, "cpu_flags", Some(json!(cpu_flags())));
    let dh = d.and_then(|d| d.get("host"));
    let (xbrand, xflags, xmask, xram) = c.seen.host_cpu.as_deref().map(parse_host_cpu).unwrap_or_default();
    let _ = xbrand;
    put(&mut h, "xenia_cpu_flags", dh.and_then(|x| x.get("flags").cloned()).or_else(|| (!xflags.is_empty()).then(|| json!(xflags))));
    put(&mut h, "x64_mask", dh.and_then(|x| x.get("x64_mask").cloned()).or(xmask.map(Value::from)));
    put(&mut h, "gpu", Some(json!(c.gpu)));
    put(&mut h, "driver", driver.map(Value::from));
    if let Some((used, budget)) = c.seen.vram.as_deref().and_then(parse_vram) {
        h.insert("vram_used_mb".into(), json!(used));
        h.insert("vram_budget_mb".into(), json!(budget));
    }
    put(&mut h, "ram_mb", sys.get("ram_mb").cloned().filter(|v| !v.is_null()).or(xram.map(Value::from)).or_else(|| dh.and_then(|x| x.get("ram_mb").cloned())));
    put(&mut h, "threads", sys.get("threads").cloned());
    put(&mut top, "host", Some(Value::Object(h)));
    put(&mut top, "guards", d.and_then(|d| d.get("guards").cloned()));
    if let Some(g) = c.game {
        let mut gm = Map::new();
        put(&mut gm, "folder", Some(json!(g.folder)));
        if let Some((halt, info)) = &g.halt {
            put(&mut gm, "halt", Some(json!(cut(halt, 60))));
            put(&mut gm, "halt_info", Some(json!(cut(info, 200))));
        }
        put(&mut gm, "screenshot", Some(json!(if g.screenshot.is_some() { "png" } else { g.screenshot_note.as_str() })));
        put(&mut top, "game", Some(Value::Object(gm)));
    }
    let mut se = Map::new();
    se.insert("minutes".into(), json!((c.duration_s as f64 / 6.0).round() / 10.0));
    put(&mut se, "fps_mean", c.fps_mean.map(|f| json!((f * 10.0).round() / 10.0)));
    put(&mut se, "ended", Some(json!(c.ended)));
    top.insert("session".into(), Value::Object(se));
    let mut v = Value::Object(top);
    fit(&mut v);
    v
}

/// Shrinks the card under CARD_MAX: shorter patch digests, then fewer knobs and chain frames, then the patch list.
fn fit(v: &mut Value) {
    let size = |v: &Value| serde_json::to_vec(v).map(|b| b.len()).unwrap_or(usize::MAX);
    let steps: [&dyn Fn(&mut Value); 6] = [
        &|v| {
            if let Some(p) = v.pointer_mut("/build/patches").and_then(Value::as_array_mut) {
                for x in p {
                    if let Some(h) = x.get_mut("sha256") {
                        *h = json!(h.as_str().unwrap_or("").chars().take(16).collect::<String>());
                    }
                }
            }
        },
        &|v| {
            if let Some(k) = v.pointer_mut("/build/xdr_args") {
                *k = json!([]);
            }
        },
        &|v| {
            if let Some(k) = v.pointer_mut("/build/knobs").and_then(Value::as_object_mut) {
                for x in k.values_mut() {
                    *x = json!(x.as_str().unwrap_or("").chars().take(16).collect::<String>());
                }
            }
        },
        &|v| {
            if let Some(c) = v.pointer_mut("/where/chain_fn").and_then(Value::as_array_mut) {
                c.truncate(4);
            }
            if let Some(g) = v.get_mut("guards") {
                *g = json!("see death.json");
            }
        },
        &|v| {
            if let Some(p) = v.pointer_mut("/build/patches").and_then(Value::as_array_mut) {
                for x in p {
                    if let Some(o) = x.as_object_mut() {
                        o.remove("sha256");
                    }
                }
            }
        },
        &|v| {
            if let Some(b) = v.get_mut("build").and_then(Value::as_object_mut) {
                b.remove("patches");
                b.remove("knobs");
            }
        },
    ];
    for st in steps {
        if size(v) <= CARD_MAX {
            return;
        }
        st(v);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A hand-written death note in I1's shape (PLAN_CX1 I1): a vhalt as TVH1 would print it.
    pub const DEATH_SAMPLE: &str = r#"XDR-DEATH {"v":1,"kind":"vhalt","code":"0xA04D5357","params":["0x00000001","0x7004A2B0"],"thread":{"id":"0x00000F14","handle":"0xF80000E8","name":"Main XThread"},"pc":"0x82CD7EB4","pc_fn":"0x82CD7E98","lr":"0x82BF3E10","lr_fn":"0x82BF3D80","ctr":"0x82CD7E98","cr":"0x28000044","xer":"0x00000000","gpr":["0x0","0x7004A1C0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x0","0x4A2B1000"],"chain":[{"ra":"0x82BF3E10","fn":"0x82BF3D80"},{"ra":"0x82B98EA0","fn":"0x82B98C00"},{"ra":"0x8204FFC4","fn":"0x8204FF00"}],"stack":"00000000","mem":{"r31":"58474231"},"msg":"Injecting an update into gameworld with a blank update mask.","guards":{"magic":"0x58474231","halt_calls":3,"halt_continued":2,"mode":2},"timeline":[{"t":4700.1,"e":"instance","d":"host_id=0x0300000012 row=1 scenario=city_tower_default1 member_index=1 members=2"},{"t":4790.0,"e":"where","d":"pos=(-2.32,37.33,-6.68) bubble=0"},{"t":4830.5,"e":"vram","d":"6888/11226"}],"stubs":[{"name":"MmIsAddressValid","count":2}],"host":{"cpu":"AMD Ryzen 7 3700X 8-Core Processor","flags":"sse4_1,avx,avx2,fma,bmi1,bmi2,lzcnt","x64_mask":"0x1F","ram_mb":32018}}"#;

    #[test]
    fn death_line_parses() {
        let t = death_text(DEATH_SAMPLE).unwrap();
        let v = parse_death(t).unwrap();
        assert_eq!(v["kind"], "vhalt");
        // the XELOGE copy of the same note parses the same
        let logged = format!("!> F80000E8 {DEATH_SAMPLE}");
        assert_eq!(parse_death(death_text(&logged).unwrap()).unwrap(), v);
        let r = death_reason(&v);
        assert_eq!(r, "the game halted (RELEASE_VHALT) 0xA04D5357: Injecting an update into gameworld with a blank update mask. (pc 0x82CD7EB4 in 0x82CD7E98, lr 0x82BF3E10, thread Main XThread)");
        // not death notes: no JSON, a broken object, no kind, a mention in text
        assert!(death_text("i> XDR: notice where req=1").is_none());
        assert!(parse_death(death_text("XDR-DEATH {\"v\":1,").unwrap()).is_none());
        assert!(parse_death(death_text("XDR-DEATH {\"v\":1}").unwrap()).is_none());
        assert!(death_text("XDR-DEATH notes are printed on stdout").is_none());
        // the first one is kept (the cause; NOTES_CX1_X: later notes are its consequences)
        let mut seen = Seen::default();
        seen.line(DEATH_SAMPLE, Some(10));
        seen.line(r#"XDR-DEATH {"v":1,"kind":"device_lost","vk":{"call":"vkQueueSubmit"}}"#, Some(12));
        assert_eq!(seen.death.as_ref().map(|d| d.0), Some(Some(10)));
        // a quit signal is not a crash
        assert!(death_is_quit(&json!({"kind":"host_signal","code":"15"})));
        assert!(death_is_quit(&json!({"kind":"host_signal","msg":"SIGTERM from the desktop"})));
        assert!(!death_is_quit(&json!({"kind":"host_signal","code":"11"})));
        assert!(!death_is_quit(&v));
    }

    #[test]
    fn first_death_note_is_the_cause() {
        // NOTES_CX1_X: a KeBugCheck's note is followed by a `break` note (the CRT's next trap), and each note also comes as a
        // prefixed XELOGE copy: the first one seen names the crash
        let mut s = Seen::default();
        s.line(r#"XDR-DEATH {"v":1,"kind":"bugcheck","code":"0x00000000","msg":"R6025 - pure virtual function call "}"#, Some(50));
        s.line(r#"!> F8000164 XDR-DEATH {"v":1,"kind":"bugcheck","code":"0x00000000","msg":"R6025 - pure virtual function call "}"#, Some(50));
        s.line(r#"XDR-DEATH {"v":1,"kind":"break","msg":"DbgBreakPoint"}"#, Some(51));
        let d = parse_death(&s.death.as_ref().unwrap().1).unwrap();
        assert_eq!((d["kind"].as_str(), s.death.as_ref().unwrap().0), (Some("bugcheck"), Some(50)));
    }

    #[test]
    fn seen_lines_and_parsers() {
        let mut s = Seen::default();
        s.line(r#"i> 000070C4 XDR: instance {"type":"instance","host_id":"0x030000001200","row":176,"scenario":"phogoth","member_index":0,"members":3,"mm_host":"0009F1","generation":7}"#, Some(100));
        s.line("i> 000070C4 XDR: notice where req=119888 ok=false why=no local player (failures in a row: 2)", Some(120));
        s.line("i> 000070C4 XDR: notice where req=137785 ok=true pos=(-679.47,791.18,-1122.67) datum=0x43C26140 check=agree n=1288", Some(130));
        s.line("i> F8000004 XDR: vram swap 171000: heap 0 local 6888 / 11226 MB (size 11994), heap 1 193 / 103874 MB (size 65401); render targets 124", Some(140));
        s.line("i> 00001000 XDR: host cpu 'AMD Ryzen 7 3700X 8-Core Processor' flags sse4_1,avx,avx2,fma,bmi1,bmi2,lzcnt x64_mask 0x1F ram_mb 32018", Some(1));
        assert_eq!(s.instance.as_ref().unwrap().0, Some(100));
        assert_eq!(s.where_.as_ref().unwrap().0, Some(130));
        // a file scan has no seconds
        assert_eq!(Seen::scan("i> XDR: notice where req=1 ok=true pos=(1,2,3)").where_.unwrap().0, None);
        assert_eq!(parse_vram(s.vram.as_deref().unwrap()), Some((6888, 11226)));
        let (b, f, m, r) = parse_host_cpu(s.host_cpu.as_deref().unwrap());
        assert_eq!((b.as_deref(), f.len(), m.as_deref(), r), (Some("AMD Ryzen 7 3700X 8-Core Processor"), 7, Some("0x1F"), Some(32018)));
        let w = kv(&s.where_.as_ref().unwrap().1);
        assert_eq!(w["pos"], "(-679.47,791.18,-1122.67)");
        assert_eq!(w["n"], 1288);
        let head: Vec<String> = [
            "i> 000027BC Build: xeniadestiny-stg-kbm@20a585011 on Oct 28 2026",
            "i> 000073F4 Vulkan device 'NVIDIA GeForce RTX 4070 Ti': API 1.4.351 (1.3 used), vendor 0x10DE, device 0x2782, driver version 0x9A438000",
            "i> 000073F4 * driverName: NVIDIA",
            "i> 000073F4 * driverInfo: 617.14",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(head_facts(&head), (Some("xeniadestiny-stg-kbm@20a585011 on Oct 28 2026".into()), Some("NVIDIA 617.14".into())));
        assert_eq!(head_facts(&head[..2]).1.as_deref(), Some("driver version 0x9A438000"));
        // the flags of this machine are named as I1 names them
        let fl = cpu_flags();
        assert!(fl.iter().all(|f| ["sse4_1", "avx", "avx2", "fma", "bmi1", "bmi2", "lzcnt", "avx512f", "avx512vl", "avx512bw", "avx512dq"].contains(f)));
        #[cfg(target_arch = "x86_64")]
        assert!(fl.contains(&"sse4_1"), "{fl:?}");
        assert!(ram_mb().unwrap_or(0) > 0);
    }

    fn sys() -> Value {
        json!({"os": "Ubuntu 22.04.5 LTS", "cpu": "AMD Ryzen 7 3700X 8-Core Processor", "threads": 16, "ram_mb": 32018})
    }

    #[test]
    fn card_from_a_death_note() {
        let v = parse_death(death_text(DEATH_SAMPLE).unwrap()).unwrap();
        let seen = Seen { end_sec: 4900, ..Default::default() };
        let mut m = frontier_proto::manifest::Manifest::default();
        m.env.insert("XDR_POKE".into(), "833DB860:1:1:0,83000000:4:7:0".into());
        m.env.insert("XDR_CRASH4_GUARD".into(), "on".into());
        m.xenia_args = vec!["--gpu=vulkan".into(), "--xdr_kbm=true".into()];
        let files: Vec<(String, String)> = (0..20).map(|i| (format!("patch_number_{i:02}.json"), "ab".repeat(32))).collect();
        let bf = build_facts(&m, &files);
        assert_eq!(bf["knobs"]["XDR_POKE"].as_str().unwrap().split(',').next().unwrap().split(" words").next().unwrap(), "2");
        assert!(!bf.to_string().contains("833DB860"), "pokes stay out");
        assert_eq!(bf["xdr_args"], json!(["--xdr_kbm=true"]));
        let head = vec!["i> 1 Build: xeniadestiny-stg-cx1@abc on Oct 30 2026".to_string()];
        let c = card(&CardIn {
            kind: "vhalt",
            reason: "",
            exit: None,
            death: Some(&v),
            seen: &seen,
            head: &head,
            build: Some(&bf),
            game: None,
            system: &sys(),
            gpu: "AMD Radeon RX 6700 XT",
            duration_s: 4950,
            fps_mean: Some(29.74),
            ended: "20261030T014040Z",
        });
        let text = serde_json::to_string(&c).unwrap();
        assert!(text.len() <= CARD_MAX, "{}", text.len());
        assert_eq!(c["kind"], "vhalt");
        assert_eq!(c["code"], "0xA04D5357");
        assert_eq!(c["where"]["chain_fn"], json!(["0x82BF3D80", "0x82B98C00", "0x8204FF00"]));
        assert_eq!(c["where"]["thread"]["name"], "Main XThread");
        // context from the timeline: since = the last event's time - the entry's
        assert_eq!(c["context"]["scenario"], "city_tower_default1");
        assert_eq!(c["context"]["member_index"], 1);
        assert_eq!(c["context"]["since_instance_s"], 130.4);
        assert_eq!(c["context"]["bubble"], 0);
        assert_eq!(c["build"]["xenia_build"], "xeniadestiny-stg-cx1@abc on Oct 30 2026");
        assert_eq!(c["build"]["patches"].as_array().unwrap().len(), 20);
        assert_eq!(c["host"]["x64_mask"], "0x1F");
        assert_eq!(c["guards"]["halt_calls"], 3);
        assert_eq!(c["session"]["minutes"], 82.5);
        assert_eq!(c["session"]["fps_mean"], 29.7);
    }

    #[test]
    fn card_stays_under_its_cap() {
        let mut v: Value = parse_death(death_text(DEATH_SAMPLE).unwrap()).unwrap();
        v["msg"] = json!("m".repeat(600));
        v["guards"] = json!({"blob": "x".repeat(3000)});
        let mut m = frontier_proto::manifest::Manifest::default();
        for i in 0..40 {
            m.env.insert(format!("XDR_KNOB_{i}"), "v".repeat(60));
        }
        let files: Vec<(String, String)> = (0..60).map(|i| (format!("a_long_patch_file_name_{i:02}.json"), "cd".repeat(32))).collect();
        let bf = build_facts(&m, &files);
        let seen = Seen::default();
        let c = card(&CardIn {
            kind: "vhalt",
            reason: "",
            exit: None,
            death: Some(&v),
            seen: &seen,
            head: &[],
            build: Some(&bf),
            game: None,
            system: &sys(),
            gpu: "",
            duration_s: 60,
            fps_mean: None,
            ended: "",
        });
        let n = serde_json::to_vec(&c).unwrap().len();
        assert!(n <= CARD_MAX, "{n}");
        assert_eq!(c["msg"].as_str().unwrap().len(), 200);
    }
}
