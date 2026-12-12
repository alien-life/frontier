//! CR: crash reports (research/playtest/pt_20261020/NOTES_CR.md). The session watches Xenia (`Watch`, fed from session.rs), the
//! end of a session is classified (`classify`: a crash, or a normal close), a crash becomes a capped, scrubbed, zstd-compressed
//! bundle in `<data>/crash/` (`record`), and the window asks the player before anything leaves the machine
//! (ui/crash_dialog.rs; the upload is crash_send.rs). A launcher panic leaves a marker that the next start turns into a report.
//!
//! What ends Xenia abnormally (XeniaSource, branch xeniadestiny*):
//! - a guest crash (an exception in translated game code): Emulator::ExceptionCallback logs "==== CRASH DUMP ====" (+ our "XDR:
//!   fault ..." line), shows "The guest has crashed" and pauses; the process lives on until the player closes it (exit 0);
//! - xe::FatalError: an "x>" log line, a message box, exit(EXIT_FAILURE) = 1;
//! - a host crash: Linux = a signal (SIGSEGV / SIGABRT / SIGBUS / SIGILL / SIGFPE; an unhandled SIGSEGV can also spin in Xenia's
//!   handler, which looks like a frozen picture); Windows = the NTSTATUS exception code as the exit code (0xC0000005 ...), abort() = 3;
//! - the OOM killer / a force quit: SIGKILL not sent by the launcher (Windows: TerminateProcess, usually exit code 1).
//!   A normal close is exit 0 (std::quick_exit(EXIT_SUCCESS) in xenia_main.cc); SIGTERM / SIGINT / SIGHUP are a request to quit.
//!
//! ServerRE CX1 (WP L, research/playtest/pt_20261030/PLAN_CX1.md I1/I4/I6, NOTES_CX1_L.md): report v2 (`frontier-crash/2`).
//! - Xenia's death note (`XDR-DEATH {json}`, I1) wins the classification: kind and reason come from it (crash_card.rs). The v1
//!   kinds keep their names; the note's kinds are added (`fault` = v1's `guest_crash`, `fatal` = v1's `fatal`).
//! - A game crash folder written during the session (crash_game.rs) is a crash of its own (`game_halt`) when nothing else names one.
//! - New parts first: card.json, death.json, the game's crash files and a small screenshot (the player can leave it out), then
//!   build.json; `xenia.filtered.log` (logfilter.rs, I6) replaces `xenia.log` and covers the whole session on disk.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use frontier_proto::report::{ReportInfo, MAX_BUNDLE, SCHEMA};
use serde::{Deserialize, Serialize};

use crate::crash_card::{self, Seen};
use crate::crash_game::{self, GameCrash};
use crate::logfilter;

/// Lines of the start of Xenia's output kept for the report (the Vulkan device, driver, VRAM and storage lines are in it).
const HEAD_LINES: usize = 250;
/// Seconds without a frame after which a game the player stopped counts as frozen.
pub const FROZEN_SECS: u64 = 20;
/// Pending reports kept (the oldest beyond this are deleted), how long, and how many failed sends before one is dropped.
pub const MAX_PENDING: usize = 5;
pub const PENDING_DAYS: i64 = 14;
pub const MAX_ATTEMPTS: u32 = 3;
/// A crash loop: when this many reports were made in the last LOOP_SECS, a new crash only counts up the newest one.
const LOOP_REPORTS: usize = 2;
const LOOP_SECS: i64 = 1800;
/// Uncompressed budgets of the bundle's parts (the two log budgets are halved until the compressed bundle fits MAX_BUNDLE).
/// CX1 (NOTES_CX1_L L-6): v1 sent a 6 MB tail of the raw xenia.log (about 5 minutes); v2 sends the I6-filtered log of the whole
/// session on disk (xenia.1.log + xenia.log) with the last 2,000 lines raw, and the other parts' budgets cover a long session.
const XENIA_FILTERED: u64 = 8 << 20;
const XDR_TAIL: u64 = 4 << 20;
/// fps.tsv: one line a second (99 min = 46 KB)
const FPS_TAIL: u64 = 256 << 10;
/// edge.tsv (STALL-1): the edge's link counters every 5 s (99 min = 69 KB)
const EDGE_TAIL: u64 = 384 << 10;
/// The part name of the screenshot (the dialog's "include a screenshot" drops it).
pub const SCREENSHOT_PART: &str = "game_screenshot.png";
/// The marker a launcher panic leaves for the next start.
pub const PANIC_FILE: &str = "launcher_panic.txt";

// ---- what the session watches -------------------------------------------------------------------------------------------

/// How the process ended, as the OS said.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ExitInfo {
    /// The exit code (Windows: the NTSTATUS of an exception, as i32).
    pub code: Option<i32>,
    /// Unix: the signal that ended it.
    pub signal: Option<i32>,
}

impl ExitInfo {
    pub fn of(st: &std::process::ExitStatus) -> ExitInfo {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt as _;
            ExitInfo { code: st.code(), signal: st.signal() }
        }
        #[cfg(not(unix))]
        {
            ExitInfo { code: st.code(), signal: None }
        }
    }
}

/// Fed by session.rs: every output line, the frame clock, the exit, the player's Stop.
#[derive(Default)]
pub struct Watch {
    /// The player pressed Stop (or the launcher ended the game) while it was running.
    pub user_stop: AtomicBool,
    crash_dump: AtomicBool,
    fatal: Mutex<Option<String>>,
    fault: Mutex<Option<String>>,
    secs: AtomicU64,
    last_frame_sec: AtomicU64,
    frames_seen: AtomicBool,
    head: Mutex<Vec<String>>,
    exit: Mutex<Option<ExitInfo>>,
    /// CX1: the death note and the card's facts from Xenia's lines (crash_card::Seen).
    seen: Mutex<Seen>,
}

impl Watch {
    /// One line of Xenia's output (before any thinning).
    pub fn line(&self, s: &str) {
        {
            let mut h = self.head.lock().unwrap();
            if h.len() < HEAD_LINES {
                h.push(s.trim_end().chars().take(400).collect());
            }
        }
        let once = |slot: &Mutex<Option<String>>| {
            let mut g = slot.lock().unwrap();
            if g.is_none() {
                *g = Some(s.trim().chars().take(300).collect());
            }
        };
        if s.contains("==== CRASH DUMP ====") {
            self.crash_dump.store(true, Ordering::SeqCst);
        } else if s.starts_with("x>") {
            once(&self.fatal);
        } else if s.contains("XDR: fault ") || s.contains("XDR: exception code") {
            once(&self.fault);
        }
        if s.contains("XDR") {
            self.seen.lock().unwrap().line(s, Some(self.secs.load(Ordering::Relaxed)));
        }
    }

    /// CX1: what the reader kept for the card (the death note, the last instance notice / where / vram line), with the end second.
    pub fn seen(&self) -> Seen {
        let mut s = self.seen.lock().unwrap().clone();
        s.end_sec = self.secs.load(Ordering::Relaxed);
        s
    }

    /// Once a second: the session second and the frames of the last second.
    pub fn tick(&self, sec: u64, fps: u32) {
        self.secs.store(sec, Ordering::Relaxed);
        if fps > 0 {
            self.last_frame_sec.store(sec, Ordering::Relaxed);
            self.frames_seen.store(true, Ordering::Relaxed);
        }
    }

    pub fn exited(&self, st: &std::process::ExitStatus) {
        *self.exit.lock().unwrap() = Some(ExitInfo::of(st));
    }

    pub fn facts(&self) -> Facts {
        let secs = self.secs.load(Ordering::Relaxed);
        let seen = self.frames_seen.load(Ordering::Relaxed);
        Facts {
            exit: self.exit.lock().unwrap().clone(),
            crash_dump: self.crash_dump.load(Ordering::SeqCst),
            fatal: self.fatal.lock().unwrap().clone(),
            fault: self.fault.lock().unwrap().clone(),
            user_stop: self.user_stop.load(Ordering::SeqCst),
            frozen_secs: if seen { secs.saturating_sub(self.last_frame_sec.load(Ordering::Relaxed)) } else { 0 },
            death: self.seen.lock().unwrap().death.as_ref().map(|d| d.1.clone()),
            game_halt: None,
        }
    }

    pub fn head(&self) -> Vec<String> {
        self.head.lock().unwrap().clone()
    }
}

/// What a session's end looked like.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub exit: Option<ExitInfo>,
    pub crash_dump: bool,
    pub fatal: Option<String>,
    pub fault: Option<String>,
    pub user_stop: bool,
    /// Seconds between the last drawn frame and the end (0 when no frame was ever drawn).
    pub frozen_secs: u64,
    /// CX1: Xenia's last death note (I1), its JSON text.
    pub death: Option<String>,
    /// CX1: the game wrote a crash folder during the session: its halt ("RELEASE_VHALT: Injecting ...", or the folder name).
    pub game_halt: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    GuestCrash,
    Fatal,
    Signal,
    Exception,
    ExitCode,
    Killed,
    Frozen,
    LauncherPanic,
    /// The staging / dev selftest's synthetic report.
    #[allow(dead_code)]
    Test,
    // CX1: the death note's kinds (I1; `fault` is GuestCrash and `fatal` is Fatal, their v1 names), and the game's own halt
    Bugcheck,
    Vhalt,
    Raise,
    CppException,
    Break,
    DebugListener,
    DeviceLost,
    HostSignal,
    /// A death note of a kind this launcher does not know.
    Death,
    /// No death note and no Xenia crash line, but the game wrote a crash folder during the session.
    GameHalt,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::GuestCrash => "guest_crash",
            Kind::Fatal => "fatal",
            Kind::Signal => "signal",
            Kind::Exception => "exception",
            Kind::ExitCode => "exit_code",
            Kind::Killed => "killed",
            Kind::Frozen => "frozen",
            Kind::LauncherPanic => "launcher_panic",
            Kind::Test => "test",
            Kind::Bugcheck => "bugcheck",
            Kind::Vhalt => "vhalt",
            Kind::Raise => "raise",
            Kind::CppException => "cpp_exception",
            Kind::Break => "break",
            Kind::DebugListener => "debug_listener",
            Kind::DeviceLost => "device_lost",
            Kind::HostSignal => "host_signal",
            Kind::Death => "death",
            Kind::GameHalt => "game_halt",
        }
    }

    /// CX1: a death note's kind (I1) -> the report's kind. v1 names are kept for the same events.
    pub fn of_death(k: &str) -> Kind {
        match k {
            "fault" => Kind::GuestCrash,
            "fatal" => Kind::Fatal,
            "bugcheck" => Kind::Bugcheck,
            "vhalt" => Kind::Vhalt,
            "raise" => Kind::Raise,
            "cpp_exception" => Kind::CppException,
            "break" => Kind::Break,
            "debug_listener" => Kind::DebugListener,
            "device_lost" => Kind::DeviceLost,
            "host_signal" => Kind::HostSignal,
            _ => Kind::Death,
        }
    }
}

fn signal_name(n: i32) -> &'static str {
    match n {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        7 => "SIGBUS",
        8 => "SIGFPE",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        15 => "SIGTERM",
        31 => "SIGSYS",
        _ => "signal",
    }
}

/// The names of the Windows exception codes a crashed program exits with.
fn ntstatus_name(c: u32) -> Option<&'static str> {
    Some(match c {
        0xC000_0005 => "access violation",
        0xC000_001D => "illegal instruction",
        0xC000_0094 => "integer division by zero",
        0xC000_00FD => "stack overflow",
        0xC000_0409 => "fail fast / stack buffer overrun",
        0xC000_0374 => "heap corruption",
        0xC000_0602 => "unknown software exception",
        0xC000_0142 => "DLL initialization failed",
        0xC000_0135 => "a DLL was not found",
        0xC000_0017 => "out of memory",
        0xC000_013A => "ended by Ctrl+C",
        0x8000_0003 => "breakpoint",
        0xE06D_7363 => "unhandled C++ exception",
        _ => return None,
    })
}

/// A session's end -> a crash (kind + one-line reason), or None for a normal close.
pub fn classify(f: &Facts) -> Option<(Kind, String)> {
    // CX1: Xenia's death note first (I1): it names the kind, the code and the place; a quit signal is not a crash
    if let Some(d) = f.death.as_deref().and_then(crash_card::parse_death).filter(|d| !crash_card::death_is_quit(d)) {
        return Some((Kind::of_death(d["kind"].as_str().unwrap_or("")), crash_card::death_reason(&d)));
    }
    // Xenia's own words first: they survive the player closing the paused window, or pressing Stop
    if f.crash_dump {
        let why = f.fault.clone().map(|l| format!(": {l}")).unwrap_or_default();
        return Some((Kind::GuestCrash, format!("the game crashed inside the emulator (Xenia's crash dump){why}")));
    }
    if let Some(l) = &f.fatal {
        return Some((Kind::Fatal, format!("Xenia stopped on a fatal error: {l}")));
    }
    // CX1: the game's own fatal-error path wrote its crash folder (a halt the emulator survived, or one that ended it below)
    if let Some(h) = &f.game_halt {
        return Some((Kind::GameHalt, format!("the game stopped on a fatal error: {h}")));
    }
    let frozen = || (f.frozen_secs >= FROZEN_SECS).then(|| (Kind::Frozen, format!("stopped by the player after {} s without a new frame", f.frozen_secs)));
    if f.user_stop {
        return frozen();
    }
    let e = f.exit.clone().unwrap_or_default();
    if let Some(s) = e.signal {
        return match s {
            // asked to quit (the desktop session ending, Ctrl+C in a terminal)
            1 | 2 | 15 => None,
            9 => Some((Kind::Killed, "ended by SIGKILL from outside the launcher (out of memory, or a force quit)".into())),
            _ => Some((Kind::Signal, format!("signal {s} ({})", signal_name(s)))),
        };
    }
    match e.code {
        None | Some(0) => None,
        Some(c) => {
            let u = c as u32;
            if let Some(name) = ntstatus_name(u).filter(|_| cfg!(windows) || u >= 0x8000_0000) {
                if u == 0xC000_013A {
                    return None;
                }
                Some((Kind::Exception, format!("exception 0x{u:08X} ({name})")))
            } else if u >= 0xC000_0000 {
                Some((Kind::Exception, format!("exception 0x{u:08X}")))
            } else if c == 3 && cfg!(windows) {
                Some((Kind::ExitCode, "exit code 3 (abort)".into()))
            } else if c == 1 && cfg!(windows) {
                Some((Kind::ExitCode, "exit code 1 (ended from outside, e.g. Task Manager, or an error without a log line)".into()))
            } else {
                Some((Kind::ExitCode, format!("exit code {c}")))
            }
        }
    }
}

// ---- privacy ------------------------------------------------------------------------------------------------------------

/// Replaces the home directory, the OS user name and the computer name in everything a report carries.
#[derive(Clone, Debug, Default)]
pub struct Scrubber {
    homes: Vec<String>,
    words: Vec<(String, &'static str)>,
}

/// `s` with every ASCII-case-insensitive `needle` replaced by `rep` in one pass; `bounded`: only where the match is not part of a
/// longer word (no letter, digit or '_' on either side). ASCII lowercasing keeps every byte offset, so offsets found in the lowered
/// copy are offsets into `s`.
fn replace_ci(s: &str, needle: &str, rep: &str, bounded: bool) -> String {
    let low = s.to_ascii_lowercase();
    let nl = needle.to_ascii_lowercase();
    let Some(step) = nl.chars().next().map(char::len_utf8) else { return s.to_string() };
    let word = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    let (mut out, mut last, mut from) = (String::with_capacity(s.len()), 0, 0);
    while let Some(i) = low[from..].find(&nl).map(|i| i + from) {
        let end = i + nl.len();
        if !bounded || !(word(i.checked_sub(1).and_then(|j| low.as_bytes().get(j))) || word(low.as_bytes().get(end))) {
            out.push_str(&s[last..i]);
            out.push_str(rep);
            last = end;
            from = end;
        } else {
            from = i + step;
        }
    }
    out.push_str(&s[last..]);
    out
}

impl Scrubber {
    pub fn new(home: Option<&str>, user: Option<&str>, host: Option<&str>) -> Scrubber {
        let mut homes = Vec::new();
        if let Some(h) = home.map(|h| h.trim_end_matches(['/', '\\'])).filter(|h| h.len() >= 3) {
            for v in [h.to_string(), h.replace('\\', "/"), h.replace('/', "\\"), h.replace('\\', "\\\\")] {
                if !homes.contains(&v) {
                    homes.push(v);
                }
            }
            homes.sort_by_key(|h| std::cmp::Reverse(h.len()));
        }
        let mut words = Vec::new();
        if let Some(u) = user.filter(|u| u.chars().count() >= 2) {
            words.push((u.to_string(), "<user>"));
        }
        if let Some(h) = host.filter(|h| h.chars().count() >= 2) {
            words.push((h.to_string(), "<host>"));
        }
        words.sort_by_key(|w| std::cmp::Reverse(w.0.len()));
        Scrubber { homes, words }
    }

    /// This machine's home, user and computer name.
    pub fn current() -> Scrubber {
        let home = directories::BaseDirs::new()
            .map(|d| d.home_dir().display().to_string())
            .or_else(|| std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).ok());
        let user = ["USER", "USERNAME", "LOGNAME"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty())).or_else(|| {
            home.as_deref().and_then(|h| h.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().map(str::to_string))
        });
        let host = ["COMPUTERNAME", "HOSTNAME"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty())).or_else(|| {
            std::fs::read_to_string("/proc/sys/kernel/hostname").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
        });
        Scrubber::new(home.as_deref(), user.as_deref(), host.as_deref())
    }

    pub fn scrub(&self, s: &str) -> String {
        let mut out = s.to_string();
        for h in &self.homes {
            out = replace_ci(&out, h, "~", false);
        }
        for (w, rep) in &self.words {
            out = replace_ci(&out, w, rep, true);
        }
        out
    }
}

// ---- the machine ----------------------------------------------------------------------------------------------------------

#[cfg(windows)]
fn windows_version() -> Option<String> {
    use std::os::windows::process::CommandExt as _;
    let out = std::process::Command::new("cmd").args(["/C", "ver"]).creation_flags(0x0800_0000).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// "Ubuntu 22.04.4 LTS, kernel 6.8.0-138-generic" / "Microsoft Windows [Version 10.0.22631.4317]".
pub fn os_line() -> String {
    #[cfg(windows)]
    {
        windows_version().unwrap_or_else(|| "Windows".into())
    }
    #[cfg(not(windows))]
    {
        let pretty = std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|t| t.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string())))
            .unwrap_or_else(|| std::env::consts::OS.to_string());
        let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").map(|s| s.trim().to_string()).unwrap_or_default();
        if kernel.is_empty() {
            pretty
        } else {
            format!("{pretty}, kernel {kernel}")
        }
    }
}

fn system_json() -> serde_json::Value {
    let cpu = if cfg!(windows) {
        std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_default()
    } else {
        std::fs::read_to_string("/proc/cpuinfo")
            .ok()
            .and_then(|t| t.lines().find_map(|l| l.strip_prefix("model name").and_then(|r| r.split(':').nth(1)).map(|v| v.trim().to_string())))
            .unwrap_or_default()
    };
    // CX1: RAM on Windows too (GlobalMemoryStatusEx; v1 sent null there), and the CPU flags Xenia's backend uses
    serde_json::json!({
        "os": os_line(),
        "arch": std::env::consts::ARCH,
        "cpu": cpu,
        "cpu_flags": crash_card::cpu_flags(),
        "threads": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
        "ram_mb": crash_card::ram_mb(),
    })
}

pub fn channel() -> &'static str {
    if cfg!(feature = "staging") {
        "staging"
    } else if cfg!(feature = "dev") {
        "dev"
    } else {
        "prod"
    }
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// "YYYYMMDDTHHMMSSZ" (the shape of the session ids).
pub fn stamp(t: i64) -> String {
    let (days, rem) = (t.div_euclid(86400), t.rem_euclid(86400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z", rem / 3600, rem / 60 % 60, rem % 60)
}

// ---- the case and its bundle --------------------------------------------------------------------------------------------

/// Everything a report is built from, taken when the session ends (before its files are closed).
#[derive(Clone, Debug)]
pub struct Case {
    pub kind: Kind,
    pub reason: String,
    pub session: String,
    pub ended: String,
    pub duration_s: u64,
    pub log_dir: Option<PathBuf>,
    pub head: Vec<String>,
    pub gpu: String,
    pub exit: Option<ExitInfo>,
    pub settings: serde_json::Value,
    /// Extra text parts (name, text): the launcher panic.
    pub extra: Vec<(String, String)>,
    /// CX1: what report v2 adds.
    pub v2: CaseV2,
}

/// CX1: the facts of a case that report v2 needs beyond v1's.
#[derive(Clone, Debug, Default)]
pub struct CaseV2 {
    /// When the session started (unix seconds): the game crash folder must be newer.
    pub started_unix: i64,
    /// The launcher's storage directory (Xenia's working directory; the game's cache1: is under it).
    pub storage: Option<PathBuf>,
    /// The session reader's facts (None: scan the logs).
    pub seen: Option<Seen>,
    /// Frames per second over the seconds that had frames.
    pub fps_mean: Option<f64>,
}

/// The render and game settings of the session (no disc path, no gamertag).
pub fn settings_json(s: &crate::settings::Settings) -> serde_json::Value {
    serde_json::json!({
        "resolution": s.resolution.label(),
        "draw_scale": s.resolution.scale(),
        "upscale": format!("{:?}", s.upscale),
        "fullscreen": s.fullscreen,
        "vsync": s.vsync,
        "fov": s.fov,
        "audio": s.audio,
        "gpu_index": s.gpu,
        "smooth_shaders": s.smooth_shaders,
        "extra_args": s.extra_args,
        "scale_cap": s.scale_cap,
    })
}

/// The session's end as a case, or None for a normal close. Called by the window when the game has ended, before `finish`.
pub fn case_of(s: &crate::session::Session, settings: &crate::settings::Settings) -> Option<Case> {
    let w = &s.live.crash;
    // CX1: the output readers finish first (the death note is among Xenia's last lines); at most half a second
    let t0 = std::time::Instant::now();
    while s.live.readers.load(Ordering::SeqCst) > 0 && t0.elapsed() < std::time::Duration::from_millis(500) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let mut facts = w.facts();
    let started_unix = now_unix() - s.started.elapsed().as_secs() as i64;
    facts.game_halt = game_halt(&s.storage, started_unix);
    let (kind, reason) = classify(&facts)?;
    let mut gpu = s.live.gpu.lock().unwrap().clone().unwrap_or_default();
    if let Some(c) = settings.scale_cap.as_ref() {
        gpu.push_str(&format!(" ({} MB video memory)", c.vram_mb));
    }
    Some(Case {
        kind,
        reason,
        session: s.id.clone(),
        ended: stamp(now_unix()),
        duration_s: s.started.elapsed().as_secs(),
        log_dir: Some(s.log_dir.clone()),
        head: w.head(),
        gpu,
        exit: facts.exit,
        settings: settings_json(settings),
        extra: Vec::new(),
        v2: CaseV2 {
            started_unix,
            storage: Some(s.storage.clone()),
            seen: Some(w.seen()),
            fps_mean: {
                let with = s.live.seconds_with_frames.load(Ordering::Relaxed);
                (with > 0).then(|| s.live.frames.load(Ordering::Relaxed) as f64 / with as f64)
            },
        },
    })
}

/// CX1: the game's crash folder written since `since` (unix seconds) under `storage`, as its halt line
/// ("RELEASE_VHALT: Injecting an update ..."; the folder's name when crash_info.txt says nothing).
pub fn game_halt(storage: &Path, since: i64) -> Option<String> {
    let d = crash_game::newest_folder(&crash_game::crash_root(storage), since)?;
    let info = std::fs::read_to_string(d.join("crash_info.txt")).unwrap_or_default();
    Some(match crash_game::halt_of(&info) {
        Some((h, i)) if !i.is_empty() => format!("{h}: {}", i.chars().take(200).collect::<String>()),
        Some((h, _)) => h,
        None => d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
    })
}

/// A report waiting on this computer: `<data>/crash/<id>.json` beside `<id>.zst`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Pending {
    pub id: String,
    pub info: ReportInfo,
    pub created: i64,
    pub attempts: u32,
    pub last_error: String,
    /// More crashes of the same kind folded into this one (a crash loop).
    pub repeats: u32,
    /// (part, bytes) of what the bundle holds, for the dialog.
    pub parts: Vec<(String, u64)>,
    /// The last lines of the game's log, as they are sent.
    pub preview: Vec<String>,
    /// The compressed bundle's size.
    pub bytes: u64,
    /// CX1: the bundle holds the game's screenshot (SCREENSHOT_PART); the dialog offers to leave it out.
    pub screenshot: bool,
}

/// The last `max` bytes of a file, from a line start; (text, file size).
fn tail(path: &Path, max: u64) -> Option<(String, u64)> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(max);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    f.take(max).read_to_end(&mut buf).ok()?;
    let from = if start > 0 { buf.iter().position(|&b| b == b'\n').map_or(0, |i| i + 1) } else { 0 };
    Some((String::from_utf8_lossy(&buf[from..]).into_owned(), len))
}

/// CX1: what a v2 bundle takes from the case once, whatever the log budget: the card, the death note, the game's crash folder,
/// the build facts, the filtered log.
struct Pre {
    card: String,
    death: Option<String>,
    build: Option<String>,
    game: Option<GameCrash>,
    filtered: Option<logfilter::Filtered>,
}

fn prepare(case: &Case) -> Pre {
    let d = case.log_dir.as_deref();
    let filtered = d.map(|d| logfilter::filter_files(&[&d.join("xenia.1.log"), &d.join("xenia.log")])).filter(|f| f.lines_read > 0);
    // the reader's facts; what it did not see (a launcher panic's adopted session) from the logs
    let mut seen = case.v2.seen.clone().unwrap_or_default();
    if let Some(d) = d {
        if let Some((t, _)) = tail(&d.join("xdr.log"), XDR_TAIL) {
            seen.fill_from(Seen::scan(&t));
        }
    }
    if seen.death.is_none() {
        if let Some(f) = &filtered {
            for l in &f.raw {
                if let Some(t) = crash_card::death_text(l).filter(|t| crash_card::parse_death(t).is_some()) {
                    // ServerRE CX1: the first note is the cause
                    seen.death = Some((None, t.to_string()));
                    break;
                }
            }
        }
    }
    let death = seen.death.as_ref().map(|x| x.1.clone());
    let death_v = death.as_deref().and_then(crash_card::parse_death);
    let build_v: Option<serde_json::Value> = d.and_then(|d| std::fs::read(d.join(crash_card::BUILD_FILE)).ok()).and_then(|b| serde_json::from_slice(&b).ok());
    let game = case
        .v2
        .storage
        .as_deref()
        .and_then(|st| crash_game::newest_folder(&crash_game::crash_root(st), case.v2.started_unix))
        .map(|f| crash_game::read_folder(&f));
    let head: Vec<String> = if case.head.is_empty() {
        d.and_then(|d| std::fs::read_to_string(d.join("xenia.head.log")).ok()).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default()
    } else {
        case.head.clone()
    };
    let fps_mean = case.v2.fps_mean.or_else(|| {
        let (t, _) = tail(&d?.join("fps.tsv"), FPS_TAIL)?;
        let v: Vec<f64> = t.lines().skip(1).filter_map(|l| l.split('\t').nth(1)?.parse::<f64>().ok()).filter(|&f| f > 0.0).collect();
        (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
    });
    let mut system = system_json();
    system["gpu"] = serde_json::Value::String(case.gpu.clone());
    let card = crash_card::card(&crash_card::CardIn {
        kind: case.kind.as_str(),
        reason: &case.reason,
        exit: case.exit.as_ref(),
        death: death_v.as_ref(),
        seen: &seen,
        head: &head,
        build: build_v.as_ref(),
        game: game.as_ref(),
        system: &system,
        gpu: &case.gpu,
        duration_s: case.duration_s,
        fps_mean,
        ended: &case.ended,
    });
    Pre {
        card: serde_json::to_string_pretty(&card).unwrap_or_default(),
        death: death_v.map(|v| serde_json::to_string_pretty(&v).unwrap_or_default()),
        build: build_v.map(|v| serde_json::to_string_pretty(&v).unwrap_or_default()),
        game,
        filtered,
    }
}

/// The bundle (zstd of one JSON document) and its pending record. `scale` scales the two log budgets (1.0 = full); `shot`: the
/// screenshot goes in.
fn bundle(case: &Case, pre: &Pre, sc: &Scrubber, scale: f64, shot: bool) -> (Vec<u8>, Pending) {
    use base64::Engine as _;
    let mut parts: Vec<serde_json::Value> = Vec::new();
    let mut listed: Vec<(String, u64)> = Vec::new();
    macro_rules! add {
        ($name:expr, $text:expr, $on_disk:expr) => {{
            let (name, on_disk): (&str, u64) = ($name, $on_disk);
            let t = sc.scrub(&$text);
            listed.push((name.to_string(), t.len() as u64));
            parts.push(serde_json::json!({"name": name, "on_disk": on_disk, "sent": t.len(), "truncated": (t.len() as u64) < on_disk, "text": t}));
        }};
    }
    // CX1: the new parts first (I4)
    let l = pre.card.len() as u64;
    add!("card.json", pre.card.clone(), l);
    if let Some(t) = &pre.death {
        let l = t.len() as u64;
        add!("death.json", t.clone(), l);
    }
    let mut has_shot = false;
    if let Some(g) = &pre.game {
        for (n, t, l) in &g.texts {
            add!(n, t.clone(), *l);
        }
        if let Some(png) = g.screenshot.as_ref().filter(|_| shot) {
            // binary: base64 in `text`, never scrubbed (a name could match inside the encoding); `encoding` says so
            let b64 = base64::engine::general_purpose::STANDARD.encode(png);
            listed.push((SCREENSHOT_PART.to_string(), png.len() as u64));
            parts.push(serde_json::json!({"name": SCREENSHOT_PART, "on_disk": png.len(), "sent": png.len(), "truncated": false,
                "encoding": "base64", "content_type": "image/png", "text": b64}));
            has_shot = true;
        }
    }
    for (n, t) in &case.extra {
        let l = t.len() as u64;
        add!(n, t.clone(), l);
    }
    if !case.head.is_empty() {
        let t = case.head.join("\n");
        let l = t.len() as u64;
        add!("xenia.head.log", t, l);
    }
    if let Some(t) = &pre.build {
        let l = t.len() as u64;
        add!(crash_card::BUILD_FILE, t.clone(), l);
    }
    let mut preview = Vec::new();
    if let Some(d) = &case.log_dir {
        for small in ["session.txt", "summary.txt"] {
            if let Some((t, l)) = tail(&d.join(small), 64 << 10) {
                add!(small, t, l);
            }
        }
        // CX1 (I6): the filtered log of the whole session on disk in place of the raw xenia.log tail
        if let Some(f) = &pre.filtered {
            let (t, left_out) = f.render((XENIA_FILTERED as f64 * scale) as usize);
            preview = f.raw.iter().rev().take(40).map(|l| sc.scrub(l).chars().take(240).collect()).collect::<Vec<String>>();
            preview.reverse();
            // `truncated` here: filtered lines were left out for the budget (the noise is always dropped: `filtered`)
            let t = sc.scrub(&t);
            listed.push(("xenia.filtered.log".to_string(), t.len() as u64));
            parts.push(serde_json::json!({"name": "xenia.filtered.log", "on_disk": f.bytes_read, "sent": t.len(), "truncated": left_out > 0,
                "filtered": true, "text": t}));
        }
        if let Some((t, l)) = tail(&d.join("xdr.log"), (XDR_TAIL as f64 * scale) as u64) {
            add!("xdr.log", t, l);
        }
        if let Some((t, l)) = tail(&d.join("fps.tsv"), FPS_TAIL) {
            add!("fps.tsv", t, l);
        }
        if let Some((t, l)) = tail(&d.join("edge.tsv"), EDGE_TAIL) {
            add!("edge.tsv", t, l);
        }
    }
    let info = ReportInfo {
        kind: case.kind.as_str().into(),
        reason: sc.scrub(&case.reason),
        session: case.session.clone(),
        ended: case.ended.clone(),
        launcher: format!("{} {}", crate::config::VERSION, channel()),
        xenia: crate::payload::version().into(),
        os: os_line(),
        gpu: sc.scrub(&case.gpu),
        note: String::new(),
    }
    .clamped();
    let mut system = system_json();
    system["gpu"] = serde_json::Value::String(info.gpu.clone());
    let doc = serde_json::json!({
        "schema": SCHEMA,
        "info": info,
        "duration_s": case.duration_s,
        "exit": case.exit,
        "settings": case.settings,
        "system": system,
        "parts": parts,
    });
    let raw = serde_json::to_vec(&doc).unwrap_or_default();
    let z = zstd::encode_all(&raw[..], 9).unwrap_or_default();
    let id = format!("{}-{}", if case.session.is_empty() { &case.ended } else { &case.session }, case.kind.as_str());
    let p = Pending { id, info, created: now_unix(), parts: listed, preview, bytes: z.len() as u64, screenshot: has_shot, ..Default::default() };
    (z, p)
}

/// The bundle under MAX_BUNDLE: the log budgets are halved until it fits (and, should even that fail, the screenshot is left out).
pub fn build(case: &Case, sc: &Scrubber) -> (Vec<u8>, Pending) {
    let pre = prepare(case);
    let mut shot = true;
    let mut scale = 1.0;
    loop {
        let (z, p) = bundle(case, &pre, sc, scale, shot);
        if z.len() as u64 <= MAX_BUNDLE {
            return (z, p);
        }
        if scale < 0.01 {
            if shot && p.screenshot {
                shot = false;
                scale = 1.0;
                continue;
            }
            return (z, p);
        }
        scale /= 2.0;
    }
}

/// CX1: the bundle without the screenshot part (the player unticked "include a screenshot"): decoded, the part removed, encoded
/// again. None when the bundle cannot be read.
pub fn without_screenshot(bundle: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut raw = Vec::new();
    zstd::stream::read::Decoder::new(bundle).ok()?.take(256 << 20).read_to_end(&mut raw).ok()?;
    let mut doc: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    let parts = doc.get_mut("parts")?.as_array_mut()?;
    parts.retain(|p| p["name"].as_str() != Some(SCREENSHOT_PART));
    doc["screenshot_declined"] = serde_json::Value::Bool(true);
    zstd::encode_all(&serde_json::to_vec(&doc).ok()?[..], 9).ok()
}

// ---- the pending store ----------------------------------------------------------------------------------------------------

pub fn dir(paths: &crate::paths::Paths) -> PathBuf {
    paths.root.join("crash")
}

fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn save(dir: &Path, p: &Pending, bundle: &[u8]) -> std::io::Result<()> {
    if !safe_id(&p.id) {
        return Err(std::io::Error::other("bad report id"));
    }
    std::fs::create_dir_all(dir)?;
    crate::paths::write_atomic(&dir.join(format!("{}.zst", p.id)), bundle, true)?;
    save_meta(dir, p)
}

fn save_meta(dir: &Path, p: &Pending) -> std::io::Result<()> {
    let b = serde_json::to_vec_pretty(p).map_err(std::io::Error::other)?;
    crate::paths::write_atomic(&dir.join(format!("{}.json", p.id)), &b, true)
}

pub fn remove(dir: &Path, id: &str) {
    if safe_id(id) {
        let _ = std::fs::remove_file(dir.join(format!("{id}.zst")));
        let _ = std::fs::remove_file(dir.join(format!("{id}.json")));
    }
}

pub fn read_bundle(dir: &Path, id: &str) -> Option<Vec<u8>> {
    safe_id(id).then(|| std::fs::read(dir.join(format!("{id}.zst"))).ok()).flatten()
}

/// The pending reports, newest first; expired ones, ones sent too often and the oldest beyond MAX_PENDING are deleted.
pub fn load(dir: &Path, now: i64) -> Vec<Pending> {
    let mut v: Vec<Pending> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".json") else { continue };
            match std::fs::read(e.path()).ok().and_then(|b| serde_json::from_slice::<Pending>(&b).ok()) {
                Some(p) if p.id == id && dir.join(format!("{id}.zst")).exists() => v.push(p),
                _ => remove(dir, id),
            }
        }
    }
    // bundles without their record (an interrupted save)
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_suffix(".zst") {
                if !v.iter().any(|p| p.id == id) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
    v.sort_by(|a, b| b.created.cmp(&a.created).then(b.id.cmp(&a.id)));
    let mut keep = Vec::new();
    for p in v {
        if keep.len() >= MAX_PENDING || now - p.created > PENDING_DAYS * 86_400 || p.attempts >= MAX_ATTEMPTS {
            remove(dir, &p.id);
        } else {
            keep.push(p);
        }
    }
    keep
}

/// A failed send: counted, and the reason kept for the next offer.
pub fn mark_attempt(dir: &Path, id: &str, why: &str) {
    if let Some(mut p) = load(dir, now_unix()).into_iter().find(|p| p.id == id) {
        p.attempts += 1;
        p.last_error = why.chars().take(300).collect();
        let _ = save_meta(dir, &p);
    }
}

/// A case becomes a pending report (or, in a crash loop, counts up the newest one). Returns the pending list's new head.
pub fn record(dir: &Path, case: &Case, sc: &Scrubber) -> Option<Pending> {
    let now = now_unix();
    let recent = load(dir, now);
    if recent.iter().filter(|p| now - p.created < LOOP_SECS).count() >= LOOP_REPORTS {
        let mut p = recent[0].clone();
        p.repeats += 1;
        let _ = save_meta(dir, &p);
        return Some(p);
    }
    let (z, mut p) = build(case, sc);
    if recent.iter().any(|q| q.id == p.id) {
        p.id = format!("{}-{}", p.id, now % 100_000);
    }
    save(dir, &p, &z).ok()?;
    Some(p)
}

// ---- the launcher itself ----------------------------------------------------------------------------------------------------

/// A panic of the launcher writes `<data>/crash/launcher_panic.txt` (message, place, backtrace) before the process ends; the next
/// start offers it (`adopt_panic`). The previous hook (the standard message on stderr) still runs.
pub fn install_panic_hook(root: PathBuf) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let bt = std::backtrace::Backtrace::force_capture().to_string();
        let thread = std::thread::current().name().unwrap_or("?").to_string();
        let mut text = format!("launcher {} {}\nutc {}\nthread {thread}\n{info}\n\nbacktrace:\n{bt}", crate::config::VERSION, channel(), stamp(now_unix()));
        text.truncate(64 << 10);
        let d = root.join("crash");
        let _ = std::fs::create_dir_all(&d);
        let _ = std::fs::write(d.join(PANIC_FILE), text);
        prev(info);
    }));
}

/// The previous run's panic marker -> a pending report (with the newest session's logs when that session ran within the hour).
pub fn adopt_panic(paths: &crate::paths::Paths, sc: &Scrubber) -> Option<Pending> {
    let d = dir(paths);
    let marker = d.join(PANIC_FILE);
    let text = std::fs::read_to_string(&marker).ok()?;
    let _ = std::fs::remove_file(&marker);
    let first = text.lines().find(|l| l.starts_with("panicked at")).or_else(|| text.lines().nth(3)).unwrap_or("panic").to_string();
    let newest = std::fs::read_dir(paths.logs()).ok().and_then(|rd| {
        rd.flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .max_by_key(|x| x.0)
            .filter(|(t, _)| t.elapsed().map(|e| e.as_secs() < 3600).unwrap_or(false))
            .map(|x| x.1)
    });
    let case = Case {
        kind: Kind::LauncherPanic,
        reason: first.chars().take(280).collect(),
        session: String::new(),
        ended: stamp(now_unix()),
        duration_s: 0,
        log_dir: newest,
        head: Vec::new(),
        gpu: String::new(),
        exit: None,
        settings: serde_json::Value::Null,
        extra: vec![("launcher_panic.txt".into(), text)],
        v2: CaseV2::default(),
    };
    record(&d, &case, sc)
}

/// `--selftest` with <p>CRASH_SEND=1: a synthetic report (kind "test") through the real upload path. (ok, detail).
#[cfg(any(feature = "dev", feature = "staging"))]
pub fn selftest_send(gateway: &str, refresh: Option<String>, ticket: Option<String>) -> (bool, String) {
    let ticket = match (ticket, refresh) {
        (Some(t), _) => t.trim().to_string(),
        (None, Some(r)) => match crate::account::ticket(&r) {
            Ok((_, t)) => t,
            Err(e) => return (false, format!("ticket: {}", e.message)),
        },
        (None, None) => return (false, "needs REFRESH or TICKET".into()),
    };
    let case = Case {
        kind: Kind::Test,
        reason: "selftest: a synthetic report, not a crash".into(),
        session: String::new(),
        ended: stamp(now_unix()),
        duration_s: 0,
        log_dir: None,
        head: vec!["selftest".into()],
        gpu: String::new(),
        exit: None,
        settings: serde_json::Value::Null,
        extra: vec![("selftest.txt".into(), format!("frontier selftest {}", stamp(now_unix())))],
        v2: CaseV2::default(),
    };
    let (z, p) = build(&case, &Scrubber::current());
    let t0 = std::time::Instant::now();
    let r = crate::crash_send::send(gateway, crate::config::GATEWAY_KEY, &ticket, &p.info, &z);
    let ok = matches!(r, crate::crash_send::Outcome::Stored(_));
    (ok, format!("{r:?} in {} ms ({} bytes)", t0.elapsed().as_millis(), z.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts { exit: Some(ExitInfo { code: Some(0), signal: None }), ..Default::default() }
    }

    #[test]
    fn normal_ends_are_not_crashes() {
        // closing the window (exit 0), a quit request, the player's Stop while frames still came
        assert_eq!(classify(&facts()), None);
        for s in [1, 2, 15] {
            assert_eq!(classify(&Facts { exit: Some(ExitInfo { code: None, signal: Some(s) }), ..Default::default() }), None, "signal {s}");
        }
        let stop = Facts { exit: Some(ExitInfo { code: None, signal: Some(9) }), user_stop: true, frozen_secs: 1, ..Default::default() };
        assert_eq!(classify(&stop), None);
        // Windows' TerminateProcess of the Stop button (code 1)
        assert_eq!(classify(&Facts { exit: Some(ExitInfo { code: Some(1), signal: None }), user_stop: true, ..Default::default() }), None);
        // Ctrl+C on Windows
        assert_eq!(classify(&Facts { exit: Some(ExitInfo { code: Some(0xC000_013Au32 as i32), signal: None }), ..Default::default() }), None);
    }

    #[test]
    fn crashes_are_named() {
        let sig = |s| classify(&Facts { exit: Some(ExitInfo { code: None, signal: Some(s) }), ..Default::default() }).unwrap();
        assert_eq!(sig(11), (Kind::Signal, "signal 11 (SIGSEGV)".into()));
        assert_eq!(sig(6).1, "signal 6 (SIGABRT)");
        assert_eq!(sig(9).0, Kind::Killed);
        let code = |c: u32| classify(&Facts { exit: Some(ExitInfo { code: Some(c as i32), signal: None }), ..Default::default() }).unwrap();
        assert_eq!(code(0xC000_0005), (Kind::Exception, "exception 0xC0000005 (access violation)".into()));
        assert_eq!(code(0xC000_FFFF), (Kind::Exception, "exception 0xC000FFFF".into()));
        assert_eq!(code(2).0, Kind::ExitCode);
        // the player stopped a picture that had not changed for a while
        let frozen = Facts { exit: Some(ExitInfo { code: None, signal: Some(9) }), user_stop: true, frozen_secs: 45, ..Default::default() };
        assert_eq!(classify(&frozen).unwrap().0, Kind::Frozen);
        // Xenia's crash dump wins over a clean exit and over Stop; the fault line is the reason's tail
        let dump = Facts { crash_dump: true, user_stop: true, fault: Some("!> F80000E8 XDR: fault host 0x0 op read".into()), ..facts() };
        let (k, r) = classify(&dump).unwrap();
        assert_eq!(k, Kind::GuestCrash);
        assert!(r.contains("XDR: fault host"), "{r}");
        let fatal = Facts { fatal: Some("x> 00001 Failed to launch target: C0000001".into()), exit: Some(ExitInfo { code: Some(1), signal: None }), ..Default::default() };
        assert_eq!(classify(&fatal).unwrap().0, Kind::Fatal);
    }

    #[cfg(unix)]
    #[test]
    fn real_processes_end_as_classified() {
        let run = |script: &str| {
            let st = std::process::Command::new("sh").args(["-c", script]).status().unwrap();
            classify(&Facts { exit: Some(ExitInfo::of(&st)), ..Default::default() })
        };
        assert_eq!(run("exit 0"), None);
        assert_eq!(run("kill -TERM $$"), None);
        assert_eq!(run("kill -SEGV $$").unwrap().1, "signal 11 (SIGSEGV)");
        assert_eq!(run("kill -ABRT $$").unwrap().0, Kind::Signal);
        assert_eq!(run("kill -KILL $$").unwrap().0, Kind::Killed);
        assert_eq!(run("exit 1").unwrap(), (Kind::ExitCode, "exit code 1".into()));
    }

    #[test]
    fn watch_reads_xenia_lines() {
        let w = Watch::default();
        w.line("i> 00082F34 Vulkan device 'AMD Radeon RX 6700 XT (RADV NAVI22)': API 1.3.255");
        w.line("!> F80000E8 ==== CRASH DUMP ====");
        w.line("!> F80000E8 XDR: fault host 0x0000000100001234 op write host pc 0x00007F0000001000");
        w.line("!> F80000E8 XDR: fault host 0x9 op read host pc 0x1");
        w.line("x> 00001234 Failed to launch target: C0000001");
        w.tick(10, 30);
        w.tick(40, 0);
        w.user_stop.store(true, Ordering::SeqCst);
        let f = w.facts();
        assert!(f.crash_dump && f.user_stop);
        assert_eq!(f.frozen_secs, 30);
        assert!(f.fault.unwrap().contains("0x0000000100001234"));
        assert!(f.fatal.unwrap().starts_with("x> 00001234"));
        assert_eq!(w.head().len(), 5);
        // no frame ever drawn: not "frozen"
        let w2 = Watch::default();
        w2.tick(100, 0);
        assert_eq!(w2.facts().frozen_secs, 0);
    }

    #[test]
    fn scrubbing() {
        let sc = Scrubber::new(Some("/home/alice"), Some("alice"), Some("hostbox"));
        assert_eq!(sc.scrub("i> Storage root: /home/alice/.local/share/the-frontier-staging/storage"), "i> Storage root: ~/.local/share/the-frontier-staging/storage");
        assert_eq!(sc.scrub("user alice on hostbox, malice /tmp/alice/x"), "user <user> on <host>, malice /tmp/<user>/x");
        let w = Scrubber::new(Some(r"C:\Users\Player One"), Some("Player One"), Some("DESKTOP-AB12"));
        // the session file's {:?} args double the backslashes; Windows paths differ in case
        assert_eq!(w.scrub(r#"args ["--storage_root=C:\\Users\\Player One\\AppData\\Local\\TheFrontier\\storage"]"#), r#"args ["--storage_root=~\\AppData\\Local\\TheFrontier\\storage"]"#);
        assert_eq!(w.scrub(r"c:\users\player one\x and C:/Users/Player One/y on desktop-ab12"), r"~\x and ~/y on <host>");
        // short or missing names change nothing
        assert_eq!(Scrubber::new(None, Some("a"), None).scrub("a b a"), "a b a");
        // non-ASCII text around a match stays intact
        assert_eq!(sc.scrub("é/home/alice/ü"), "é~/ü");
    }

    fn sample_case(dir: &Path) -> Case {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("session.txt"), "xenia /home/user/bin/xenia\nargs [\"/home/user/Games/d.iso\"]\n").unwrap();
        let mut big = String::new();
        for i in 0..200_000 {
            big.push_str(&format!("i> F8000004 line {i} at /home/user/x {}\n", i * 7919 % 100_003));
        }
        std::fs::write(dir.join("xenia.log"), &big).unwrap();
        std::fs::write(dir.join("xenia.1.log"), "older\n").unwrap();
        std::fs::write(dir.join("xdr.log"), "i> XDR: hitch 50 ms\n").unwrap();
        std::fs::write(dir.join("fps.tsv"), "t_s\tguest_fps\n1\t30\n").unwrap();
        std::fs::write(dir.join("edge.tsv"), "unix_s\tpeer_up\n1793042793\t95\n").unwrap();
        Case {
            kind: Kind::Signal,
            reason: "signal 11 (SIGSEGV)".into(),
            session: "20261020T231058Z".into(),
            ended: "20261020T234500Z".into(),
            duration_s: 2040,
            log_dir: Some(dir.to_path_buf()),
            head: vec!["i> Storage root: /home/user/.local/share/x".into()],
            gpu: "AMD Radeon RX 6700 XT".into(),
            exit: Some(ExitInfo { code: None, signal: Some(11) }),
            settings: settings_json(&crate::settings::Settings::default()),
            extra: Vec::new(),
            v2: CaseV2::default(),
        }
    }

    #[test]
    fn bundle_is_capped_scrubbed_and_readable() {
        let base = std::env::temp_dir().join(format!("frontier_crash_bundle_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let case = sample_case(&base.join("log"));
        let sc = Scrubber::new(Some("/home/user"), Some("user"), None);
        let (z, p) = build(&case, &sc);
        assert!(z.len() as u64 <= MAX_BUNDLE);
        assert_eq!(z[..4], frontier_proto::report::ZSTD_MAGIC);
        let doc: serde_json::Value = serde_json::from_slice(&zstd::decode_all(&z[..]).unwrap()).unwrap();
        assert_eq!(doc["schema"], SCHEMA);
        assert_eq!(doc["info"]["kind"], "signal");
        assert_eq!(doc["exit"]["signal"], 11);
        let all = doc.to_string();
        assert!(!all.contains("/home/user"), "home path left in the bundle");
        let names: Vec<&str> = doc["parts"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
        // CX1: v2's card first; the filtered log (xenia.1.log + xenia.log) in place of the xenia.log tail
        assert_eq!(names, ["card.json", "xenia.head.log", "session.txt", "xenia.filtered.log", "xdr.log", "fps.tsv", "edge.tsv"]);
        let card: serde_json::Value = serde_json::from_str(doc["parts"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!((card["kind"].as_str(), card["code"].as_str()), (Some("signal"), Some("signal 11")));
        // the 9 MB log was cut to the budget, the newest lines kept, the header first
        let log = doc["parts"][3]["text"].as_str().unwrap();
        assert!(log.len() as u64 <= XENIA_FILTERED && log.starts_with("# xenia.filtered.log") && log.trim_end().ends_with(&format!("{}", 199_999 * 7919 % 100_003)));
        assert!(log.contains("from xenia.1.log + xenia.log"));
        assert_eq!((doc["parts"][3]["truncated"].as_bool(), doc["parts"][3]["filtered"].as_bool()), (Some(true), Some(true)));
        assert_eq!(p.preview.len(), 40);
        assert_eq!(p.info.session, "20261020T231058Z");
        // a bundle that does not fit is shrunk: random (incompressible) log text
        let mut x = 0x1234_5678u64;
        let noisy: String = (0..9_000_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (b'!' + (x % 90) as u8) as char
            })
            .collect::<String>()
            .as_bytes()
            .chunks(100)
            .map(|c| String::from_utf8_lossy(c).into_owned() + "\n")
            .collect();
        std::fs::write(base.join("log/xenia.log"), noisy).unwrap();
        let (z, _) = build(&case, &sc);
        assert!(z.len() as u64 <= MAX_BUNDLE, "{}", z.len());
        let _ = std::fs::remove_dir_all(&base);
    }

    // ---- CX1: report v2 -----------------------------------------------------------------------------------------------------

    /// "20261030T013453Z" -> unix seconds.
    fn session_unix(id: &str) -> i64 {
        crash_game::folder_time(&format!("crash_folder_{}_{}", &id[..8], &id[9..15])).unwrap()
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().flatten() {
            if e.path().is_dir() {
                copy_dir(&e.path(), &to.join(e.file_name()));
            } else {
                std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
            }
        }
    }

    /// A prod report's excerpt (testdata/crash_v2/<id>, gamertags replaced) as a session that just ended: the logs in a log
    /// directory, the game's crash folder (if the report had one) under a storage directory, Xenia's lines through a Watch, the
    /// exit from info.json. `extra_lines` are appended to Xenia's output (and xdr.log), as Xenia would print them last.
    fn fixture_case(id: &str, base: &Path, extra_lines: &[&str]) -> Case {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/crash_v2").join(id);
        let log = base.join("logs").join(id);
        copy_dir(&src, &log);
        let storage = base.join("storage");
        std::fs::create_dir_all(&storage).unwrap();
        if log.join("game_crash_folder").is_dir() {
            copy_dir(&log.join("game_crash_folder"), &crash_game::crash_root(&storage));
            std::fs::remove_dir_all(log.join("game_crash_folder")).unwrap();
        }
        let info: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(log.join("info.json")).unwrap()).unwrap();
        std::fs::remove_file(log.join("info.json")).unwrap();
        let session = info["info"]["session"].as_str().unwrap().to_string();
        let w = Watch::default();
        let head: Vec<String> = std::fs::read_to_string(log.join("xenia.head.log")).unwrap().lines().map(str::to_string).collect();
        for l in &head {
            w.line(l);
        }
        // xdr.log's lines are Xenia's output too (the excerpt's xenia.log has only a slice of them)
        for f in ["xdr.log", "xenia.log"] {
            for l in std::fs::read_to_string(log.join(f)).unwrap().lines() {
                w.line(l);
            }
        }
        w.tick(info["duration_s"].as_u64().unwrap(), 30);
        if !extra_lines.is_empty() {
            use std::io::Write as _;
            let mut x = std::fs::OpenOptions::new().append(true).open(log.join("xenia.log")).unwrap();
            let mut d = std::fs::OpenOptions::new().append(true).open(log.join("xdr.log")).unwrap();
            for l in extra_lines {
                w.line(l);
                writeln!(x, "{l}").unwrap();
                writeln!(d, "{l}").unwrap();
            }
        }
        let exit: ExitInfo = serde_json::from_value(info["exit"].clone()).unwrap();
        let mut facts = w.facts();
        facts.exit = Some(exit.clone());
        let started = session_unix(&session);
        facts.game_halt = game_halt(&storage, started);
        let (kind, reason) = classify(&facts).expect("a crash");
        Case {
            kind,
            reason,
            session,
            ended: info["info"]["ended"].as_str().unwrap().into(),
            duration_s: info["duration_s"].as_u64().unwrap(),
            log_dir: Some(log),
            head: w.head(),
            gpu: info["info"]["gpu"].as_str().unwrap().into(),
            exit: Some(exit),
            settings: info["settings"].clone(),
            extra: Vec::new(),
            v2: CaseV2 { started_unix: started, storage: Some(storage), seen: Some(w.seen()), fps_mean: None },
        }
    }

    fn decode(z: &[u8]) -> serde_json::Value {
        serde_json::from_slice(&zstd::decode_all(z).unwrap()).unwrap()
    }

    fn part<'a>(doc: &'a serde_json::Value, name: &str) -> Option<&'a str> {
        doc["parts"].as_array().unwrap().iter().find(|p| p["name"] == name).and_then(|p| p["text"].as_str())
    }

    #[test]
    fn v2_bundles_of_three_prod_reports() {
        let base = std::env::temp_dir().join(format!("frontier_crash_v2_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let sc = Scrubber::default();
        // 1. Linux, exit code 1 in v1; the game had written its crash folder (TVH1's RELEASE_VHALT): now game_halt, with the
        //    game's files and a screenshot (the real one is black: a synthetic picture stands in)
        let b1 = base.join("1");
        let mut c1 = fixture_case("20261030T014050Z-a1-365c24db", &b1, &[]);
        let shot_dir = crash_game::crash_root(c1.v2.storage.as_ref().unwrap()).join("crash_folder_20261030_014024");
        std::fs::write(shot_dir.join("bug_screenshot.bmp"), crash_game::tests::synthetic_bmp(1280, 720, 32, true)).unwrap();
        assert_eq!(c1.kind, Kind::GameHalt);
        assert!(c1.reason.contains("RELEASE_VHALT: Injecting an update into gameworld with a blank update mask."), "{}", c1.reason);
        c1.v2.fps_mean = Some(29.7);
        let (z, p) = build(&c1, &sc);
        let doc = decode(&z);
        assert_eq!(doc["schema"], "frontier-crash/2");
        assert_eq!(doc["info"]["kind"], "game_halt");
        let names: Vec<&str> = doc["parts"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
        assert_eq!(
            &names[..5],
            ["card.json", "game_crash_info.txt", "game_packages.txt", "game_report_in_progress.txt", SCREENSHOT_PART],
            "{names:?}"
        );
        assert!(names.contains(&"xenia.filtered.log") && !names.contains(&"xenia.log") && !names.contains(&"death.json"));
        assert!(p.screenshot && p.parts.iter().any(|x| x.0 == SCREENSHOT_PART));
        let card: serde_json::Value = serde_json::from_str(part(&doc, "card.json").unwrap()).unwrap();
        assert!(part(&doc, "card.json").unwrap().len() <= crash_card::CARD_MAX);
        assert_eq!(card["kind"], "game_halt");
        assert_eq!(card["code"], "exit 1");
        assert_eq!(card["msg"], "RELEASE_VHALT: Injecting an update into gameworld with a blank update mask.");
        assert_eq!(card["game"]["folder"], "crash_folder_20261030_014024");
        assert_eq!(card["game"]["screenshot"], "png");
        // alpha.8's Linux Xenia prints no "Build:" line (NOTES_CX1_L L-3): the field is left out
        assert!(card["build"].get("xenia_build").is_none() && card["build"]["xenia"].is_string(), "{card}");
        assert_eq!(card["host"]["gpu"], "AMD Radeon RX 6700 XT (RADV NAVI22)");
        assert!(card["host"]["driver"].as_str().is_some_and(|d| !d.is_empty()), "{card}");
        assert_eq!(card["session"]["fps_mean"], 29.7);
        assert_eq!(part(&doc, "game_packages.txt").unwrap().lines().next(), Some("packages\\360_ui_core_000a_0.pkg"));
        assert!(part(&doc, "game_crash_info.txt").unwrap().contains("pn-Guardian1"));
        // the screenshot: base64 of a 640x360 PNG; unticked, it is gone from the bundle that is sent
        use base64::Engine as _;
        let shot = doc["parts"].as_array().unwrap().iter().find(|p| p["name"] == SCREENSHOT_PART).unwrap();
        assert_eq!((shot["encoding"].as_str(), shot["content_type"].as_str()), (Some("base64"), Some("image/png")));
        let png = base64::engine::general_purpose::STANDARD.decode(shot["text"].as_str().unwrap()).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 640);
        let z2 = without_screenshot(&z).unwrap();
        let doc2 = decode(&z2);
        assert!(part(&doc2, SCREENSHOT_PART).is_none() && part(&doc2, "card.json").is_some());
        assert_eq!(doc2["screenshot_declined"], true);
        assert!(z2.len() < z.len());

        // 2. Windows, exception 0x80000003 (breakpoint): a v1-style session, no death note, no game folder; still a card
        let c2 = fixture_case("20261030T033732Z-a2-28a0def7", &base.join("2"), &[]);
        assert_eq!(c2.kind, Kind::Exception);
        let (z, p) = build(&c2, &sc);
        let doc = decode(&z);
        assert_eq!(doc["info"]["kind"], "exception");
        assert!(!p.screenshot && part(&doc, "game_crash_info.txt").is_none());
        let card: serde_json::Value = serde_json::from_str(part(&doc, "card.json").unwrap()).unwrap();
        assert_eq!((card["kind"].as_str(), card["code"].as_str()), (Some("exception"), Some("0x80000003")));
        assert_eq!(card["host"]["driver"], "NVIDIA 617.14");
        assert_eq!(card["build"]["xenia_build"], "xeniadestiny-stg-kbm@20a585011 on Oct 28 2026");
        assert_eq!((card["host"]["vram_used_mb"].as_u64(), card["host"]["vram_budget_mb"].as_u64()), (Some(6888), Some(11226)));
        assert!(card["context"]["pos"].as_str().is_some_and(|p| p.starts_with('(')), "{card}");
        assert!(card["context"]["since_where_s"].is_number(), "{card}");
        let fl = part(&doc, "xenia.filtered.log").unwrap();
        assert!(fl.starts_with("# xenia.filtered.log") && fl.contains("# ---- raw tail"), "{}", &fl[..300]);

        // 3. Windows guest crash (Xenia's crash dump): v1's guest_crash, unchanged
        let c3 = fixture_case("20261030T013649Z-a3-b1210be3", &base.join("3"), &[]);
        assert_eq!(c3.kind, Kind::GuestCrash);
        let (z, _) = build(&c3, &sc);
        let doc = decode(&z);
        assert_eq!(doc["info"]["kind"], "guest_crash");
        let card: serde_json::Value = serde_json::from_str(part(&doc, "card.json").unwrap()).unwrap();
        assert_eq!(card["kind"], "guest_crash");
        assert!(card["msg"].as_str().unwrap().contains("XDR: fault host"), "{card}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_death_note_names_the_crash() {
        let base = std::env::temp_dir().join(format!("frontier_crash_death_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let inst = r#"i> 000070C4 XDR: instance {"type":"instance","host_id":"0x030000001200","row":4,"scenario":"city_tower_default1","member_index":1,"members":3,"mm_host":"0009F1","generation":9}"#;
        let c = fixture_case("20261030T033732Z-a2-28a0def7", &base, &[inst, crash_card::tests::DEATH_SAMPLE]);
        // the note wins over the exit status (0x80000003) and keeps the I1 kind
        assert_eq!(c.kind, Kind::Vhalt);
        assert!(c.reason.starts_with("the game halted (RELEASE_VHALT) 0xA04D5357: Injecting"), "{}", c.reason);
        let (z, _) = build(&c, &Scrubber::default());
        let doc = decode(&z);
        assert_eq!(doc["info"]["kind"], "vhalt");
        let names: Vec<&str> = doc["parts"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
        assert_eq!(&names[..2], ["card.json", "death.json"]);
        let death: serde_json::Value = serde_json::from_str(part(&doc, "death.json").unwrap()).unwrap();
        assert_eq!(death["chain"][1]["fn"], "0x82B98C00");
        let card: serde_json::Value = serde_json::from_str(part(&doc, "card.json").unwrap()).unwrap();
        assert_eq!(card["kind"], "vhalt");
        assert_eq!(card["where"]["pc_fn"], "0x82CD7E98");
        assert_eq!(card["guards"]["halt_continued"], 2);
        // the session's own instance line (I2) wins over the timeline's, with the reader's seconds
        assert_eq!(card["context"]["row"], 4);
        assert_eq!(card["context"]["members"], 3);
        assert_eq!(card["context"]["since_instance_s"], 0.0);
        // a `fault` note is v1's guest_crash; a quit signal's note is no crash
        let f = Facts { death: Some(r#"{"v":1,"kind":"fault","fault":{"host":"0x0","op":"read"}}"#.into()), ..facts() };
        assert_eq!(classify(&f).unwrap().0, Kind::GuestCrash);
        let q = Facts { death: Some(r#"{"v":1,"kind":"host_signal","code":"15"}"#.into()), ..facts() };
        assert_eq!(classify(&q), None);
        let u = Facts { death: Some(r#"{"v":1,"kind":"something_new"}"#.into()), ..facts() };
        assert_eq!(classify(&u).unwrap().0.as_str(), "death");
        // a launcher panic adopting the session finds the note in xdr.log
        let mut adopted = c.clone();
        adopted.v2.seen = None;
        let (z, _) = build(&adopted, &Scrubber::default());
        assert!(part(&decode(&z), "death.json").is_some());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Before/after on a whole prod report (NOTES_CX1_L L-6): CX1L_FIXTURE=<unpacked report dir> cargo test -- --ignored v2_size
    #[test]
    #[ignore]
    fn v2_size_on_a_full_report() {
        let Some(dir) = std::env::var_os("CX1L_FIXTURE") else { return };
        let dir = PathBuf::from(dir);
        let id = dir.file_name().unwrap().to_string_lossy().into_owned();
        let base = std::env::temp_dir().join(format!("frontier_crash_v2size_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/crash_v2").join(&id);
        assert!(src.is_dir(), "an excerpt of {id} is needed for its info.json");
        let c = fixture_case(&id, &base, &[]);
        // the whole report's logs in place of the excerpt's
        for f in ["xenia.log", "xdr.log", "fps.tsv", "edge.tsv", "xenia.head.log", "session.txt"] {
            std::fs::copy(dir.join(f), c.log_dir.as_ref().unwrap().join(f)).unwrap();
        }
        // CX1L_INFLATE=n: xenia.1.log and xenia.log each hold the report's log n times (a long session's full rotation, 2 x 32 MB)
        if let Some(n) = std::env::var("CX1L_INFLATE").ok().and_then(|v| v.parse::<usize>().ok()) {
            let one = std::fs::read(dir.join("xenia.log")).unwrap();
            for f in ["xenia.1.log", "xenia.log"] {
                std::fs::write(c.log_dir.as_ref().unwrap().join(f), one.repeat(n)).unwrap();
            }
        }
        let t0 = std::time::Instant::now();
        let (z, p) = build(&c, &Scrubber::current());
        let doc = decode(&z);
        eprintln!("v2 bundle of {id}: {} bytes compressed, built in {} ms", z.len(), t0.elapsed().as_millis());
        for x in doc["parts"].as_array().unwrap() {
            eprintln!("  {:<28} sent {:>9}  on disk {:>9}  truncated {}", x["name"].as_str().unwrap(), x["sent"], x["on_disk"], x["truncated"]);
        }
        let fl = part(&doc, "xenia.filtered.log").unwrap();
        eprintln!("{}", fl.lines().take(3).collect::<Vec<_>>().join("\n"));
        eprintln!("card: {}", part(&doc, "card.json").unwrap());
        assert!(p.bytes <= MAX_BUNDLE);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn pending_store_caps_and_loop() {
        let base = std::env::temp_dir().join(format!("frontier_crash_store_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let store = base.join("crash");
        let case = sample_case(&base.join("log"));
        let sc = Scrubber::default();
        let p1 = record(&store, &case, &sc).unwrap();
        assert_eq!(p1.id, "20261020T231058Z-signal");
        assert!(read_bundle(&store, &p1.id).is_some());
        // a second crash of the same session id gets its own id
        let p2 = record(&store, &case, &sc).unwrap();
        assert_ne!(p2.id, p1.id);
        // a third within half an hour: a crash loop, counted on the newest
        let p3 = record(&store, &case, &sc).unwrap();
        assert_eq!(p3.repeats, 1);
        assert_eq!(load(&store, now_unix()).len(), 2);
        // failed sends: dropped after MAX_ATTEMPTS
        for _ in 0..MAX_ATTEMPTS {
            mark_attempt(&store, &p1.id, "the server does not take reports");
        }
        let left = load(&store, now_unix());
        assert_eq!(left.len(), 1);
        assert!(read_bundle(&store, &p1.id).is_none());
        // expiry
        assert!(load(&store, now_unix() + PENDING_DAYS * 86_400 + 10).is_empty());
        // a stray or damaged file is cleaned, a hostile id is never a path
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join("junk.json"), b"{").unwrap();
        assert!(load(&store, now_unix()).is_empty());
        assert!(!store.join("junk.json").exists());
        assert!(read_bundle(&store, "../x").is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn panic_marker_is_adopted_once() {
        let base = std::env::temp_dir().join(format!("frontier_crash_panic_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = crate::paths::Paths { root: base.clone(), lane: false };
        std::fs::create_dir_all(dir(&paths)).unwrap();
        std::fs::write(dir(&paths).join(PANIC_FILE), "launcher 0.1.0 dev\nutc x\nthread main\npanicked at src/ui/app.rs:1:1:\nboom\n").unwrap();
        let p = adopt_panic(&paths, &Scrubber::default()).unwrap();
        assert_eq!(p.info.kind, "launcher_panic");
        assert!(p.info.reason.starts_with("panicked at src/ui/app.rs"), "{}", p.info.reason);
        assert!(adopt_panic(&paths, &Scrubber::default()).is_none());
        assert_eq!(load(&dir(&paths), now_unix()).len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Writes a sample pending report into $CR_SAMPLE_DATA/crash (for the dialog's screenshot): cargo test -- --ignored sample.
    #[test]
    #[ignore]
    fn sample_pending_for_screenshots() {
        let Some(root) = std::env::var_os("CR_SAMPLE_DATA") else { return };
        let root = PathBuf::from(root);
        let case = sample_case(&root.join("logs/20261020T231058Z"));
        record(&root.join("crash"), &case, &Scrubber::current()).unwrap();
        let _ = std::fs::remove_dir_all(root.join("logs"));
    }
}
