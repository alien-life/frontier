//! One play session: the gateway's manifest + the player's settings -> Xenia's arguments and environment (release mode), the
//! session's patch files in a temp directory, the Xenia process, its log (filtered, size-capped) and its frame rate.

use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::edge::Edge;
use crate::settings::{ScaleCap, Settings, Upscale};

/// What the Play screen reads while the game runs.
#[derive(Default)]
pub struct Live {
    pub fps: AtomicU32,
    pub frames: AtomicU64,
    pub seconds_with_frames: AtomicU64,
    pub exited: AtomicBool,
    pub exit_code: Mutex<Option<i32>>,
    pub release_mode_seen: AtomicBool,
    /// Vulkan found only a software device (llvmpipe / WARP): the GPU driver is missing or not reachable.
    pub software_gpu: AtomicBool,
    /// The Vulkan device Xenia uses.
    pub gpu: Mutex<Option<String>>,
    /// Xenia's "XDR: draw resolution scale" line: (requested, used, VRAM MB, MB the requested scale needs; the last two 0 when not
    /// clamped).
    pub scale: Mutex<Option<ScaleCap>>,
    pub first_error: Mutex<Option<String>>,
    pub tail: Mutex<std::collections::VecDeque<String>>,
    /// CR: what a crash report needs (crash.rs): Xenia's crash / fatal lines, the frame clock, the exit, the player's Stop.
    pub crash: crate::crash::Watch,
    /// ServerRE CX1: Xenia's output readers still running (the crash case waits for them: the death note is a last line).
    pub readers: AtomicU32,
}

pub struct Session {
    pub id: String,
    pub started: Instant,
    pub log_dir: PathBuf,
    pub live: Arc<Live>,
    /// ServerRE CX1: Xenia's storage directory (its working directory; the game's crash folder is under cache1/).
    pub storage: PathBuf,
    child: Arc<Mutex<Child>>,
    session_dir: PathBuf,
    edge: Option<Edge>,
}

/// Xenia's arguments for the settings (render presets as in XeniaDestiny/tools/render_opts.sh).
pub fn render_args(s: &Settings) -> Vec<String> {
    let mut a = Vec::new();
    let scale = s.resolution.scale();
    if scale > 1 {
        match s.upscale {
            Upscale::Native => {
                a.push(format!("--draw_resolution_scale_x={scale}"));
                a.push(format!("--draw_resolution_scale_y={scale}"));
            }
            Upscale::Fsr => a.push("--postprocess_scaling_and_sharpening=fsr".into()),
        }
    }
    if s.fullscreen {
        a.push("--fullscreen=true".into());
    }
    if !s.vsync {
        a.push("--vsync=false".into());
    }
    if s.gpu >= 0 {
        a.push(format!("--vulkan_device={}", s.gpu));
    }
    if s.smooth_shaders {
        // a fresh install's first visits (FINDINGS X598, NOTES_L1): a frame waits at most 4 ms for pipelines still compiling and
        // spends at most 2 ms translating new shaders; the rest is done on the creation threads while those draws skip a frame or two
        a.push("--vulkan_pipeline_wait_ms=4".into());
        a.push("--vulkan_async_shaders=true".into());
        a.push("--vulkan_async_shader_budget_ms=2".into());
    }
    a
}

/// Xenia's shader-pipeline flags from the manifest (PLAN_SHADERS section 2). The hint file is written into `dir` and passed only
/// when "Smooth first loads" is on; the hook spec is passed whenever the manifest has one. Neither is a patch file.
pub fn shader_args(m: &frontier_proto::manifest::Manifest, smooth: bool, dir: &Path) -> Result<Vec<String>, String> {
    let mut a = Vec::new();
    if smooth {
        if let Some(name) = m.hints_for_this_platform() {
            let data = m.file(name).map_err(|e| e.to_string())?;
            let path = dir.join(name);
            std::fs::write(&path, data).map_err(|e| format!("{}: {e}", path.display()))?;
            a.push(format!("--vulkan_pipeline_hints={}", path.display()));
        }
    }
    if let Some(spec) = m.shader_hook.as_deref().filter(|s| !s.is_empty()) {
        a.push(format!("--xdr_shader_hook={spec}"));
    }
    Ok(a)
}

/// The player's own extra flags: `--name=value` items only; the ones the launcher owns are refused.
pub fn extra_args(s: &str) -> Result<Vec<String>, String> {
    const OWNED: [&str; 9] = ["--storage_root", "--content_root", "--cache_root", "--log_file", "--log_to_stdout", "--gpu", "--apu", "--mount_cache", "--discord"];
    let mut out = Vec::new();
    for t in s.split_whitespace() {
        if !t.starts_with("--") || t.len() < 3 {
            return Err(format!("{t:?}: extra flags look like --name=value"));
        }
        let name = t.split('=').next().unwrap_or(t);
        if OWNED.contains(&name) {
            return Err(format!("{name} is set by the launcher"));
        }
        out.push(t.to_string());
    }
    Ok(out)
}

fn utc_stamp() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    // civil date from days (Howard Hinnant's algorithm)
    let (days, rem) = ((t / 86400) as i64, t % 86400);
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

#[cfg(windows)]
fn prefer_fast_gpu(exe: &Path) {
    // Windows' per-app GPU preference "high performance" (hybrid laptops; tools/winlan/win_play.ps1)
    #[allow(clippy::needless_borrows_for_generic_args)]
    let _ = Command::new("reg")
        .args(["add", r"HKCU\Software\Microsoft\DirectX\UserGpuPreferences", "/v", &exe.display().to_string(), "/t", "REG_SZ", "/d", "GpuPreference=2;", "/f"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags_no_window()
        .status();
}

#[cfg(windows)]
trait NoWindow {
    fn creation_flags_no_window(&mut self) -> &mut Self;
}
#[cfg(windows)]
impl NoWindow for Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt as _;
        self.creation_flags(0x0800_0000) // CREATE_NO_WINDOW
    }
}

impl Session {
    /// Starts Xenia for `disc` through `edge`. The edge is owned by the session from here on.
    pub fn start(paths: &crate::paths::Paths, settings: &Settings, disc: &Path, edge: Edge) -> Result<Session, String> {
        let xenia = crate::payload::xenia(paths)?;
        let w = &edge.welcome;
        let m = &w.manifest;
        let id = utc_stamp();
        let session_dir = paths.session_dir(&id);
        std::fs::create_dir_all(&session_dir).map_err(|e| format!("session directory: {e}"))?;
        // the patch files of this session (server data, deleted at the end)
        let mut files = Vec::new();
        // ServerRE CX1: (name, sha256) of every patch file handed to Xenia, for the crash report's card (build.json)
        let mut hashes: Vec<(String, String)> = Vec::new();
        let mut put = |name: &str, data: Vec<u8>, files: &mut Vec<PathBuf>| -> Result<(), String> {
            let path = session_dir.join(name);
            hashes.push((name.to_string(), frontier_proto::manifest::hex_sha256(&data)));
            std::fs::write(&path, data).map_err(|e| format!("{}: {e}", path.display()))?;
            files.push(path);
            Ok(())
        };
        let fov = m.fov_file(settings.fov).map(str::to_string);
        for p in &m.patch_files {
            let data = m.file(&p.name).map_err(|e| e.to_string())?;
            put(&p.name, data, &mut files)?;
            if p.name == "hitch_watchdog.json" {
                if let Some(f) = &fov {
                    put(f, m.file(f).map_err(|e| e.to_string())?, &mut files)?;
                }
            }
        }
        if let Some(f) = &fov {
            if !files.contains(&session_dir.join(f)) {
                put(f, m.file(f).map_err(|e| e.to_string())?, &mut files)?;
            }
        }
        // the fireteam invite file (M2): Xenia takes the 0x54-byte XINVITE_INFO from here once
        let invite_path = session_dir.join(crate::invite::FILE_NAME);
        *edge.stats.invite_path.lock().unwrap() = Some(invite_path.clone());
        let storage = paths.storage();
        std::fs::create_dir_all(storage.join("content")).map_err(|e| format!("storage: {e}"))?;
        std::fs::create_dir_all(storage.join("cache")).map_err(|e| format!("storage: {e}"))?;
        let log_dir = paths.logs().join(&id);
        std::fs::create_dir_all(&log_dir).map_err(|e| format!("logs: {e}"))?;
        // STALL-1: the edge's link counters beside fps.tsv (edge.tsv, unix seconds; research/playtest/pt_20261026/NOTES_STALL.md)
        *edge.stats.edge_log.lock().unwrap() = Some(log_dir.join("edge.tsv"));

        let mut args: Vec<String> = m.xenia_args.clone();
        args.retain(|a| !a.starts_with("--hid") && !a.starts_with("--apu"));
        args.push("--apu=sdl".into());
        args.push("--hid=any".into());
        args.push(format!("--storage_root={}", storage.display()));
        args.push(format!("--content_root={}", storage.join("content").display()));
        args.push(format!("--cache_root={}", storage.join("cache").display()));
        args.push(format!("--log_file={}", if cfg!(windows) { "NUL" } else { "/dev/null" }));
        args.push("--log_to_stdout=true".into());
        args.extend(render_args(settings));
        args.extend(shader_args(m, settings.smooth_shaders, &session_dir)?);
        args.extend(extra_args(&settings.extra_args)?);
        args.push(disc.display().to_string());

        let p = &edge.ports;
        let mut cmd = Command::new(&xenia);
        cmd.args(&args).current_dir(&storage).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("XDR_") {
                cmd.env_remove(k);
            }
        }
        for (k, v) in &m.env {
            if k.starts_with("XDR_") {
                cmd.env(k, v);
            }
        }
        let patch_list = files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(",");
        cmd.env("XDR_RELEASE", "1")
            .env("XDR_SRE_STUB", "1")
            .env("XDR_STUB_ADDR", "127.0.0.1")
            .env("XDR_STUB_TCP_PORT", p.funnel_tcp.to_string())
            .env("XDR_STUB_UDP_PORT", p.funnel_udp.to_string())
            .env("XDR_UDP_PORT_BASE", p.udp_base.to_string())
            .env("XDR_NOTICE", format!("127.0.0.1:{}", p.notice))
            .env("XDR_GAMERTAG", &w.gamertag)
            .env("XDR_XUID", &w.xuid)
            .env("XDR_XNADDR_IP", &w.vip)
            .env("XDR_PEER_CIDRS", &w.peer_cidr)
            .env("XDR_INVITE_FILE", &invite_path)
            .env("DISABLE_LAYER_AMD_SWITCHABLE_GRAPHICS_1", "1");
        if !files.is_empty() {
            cmd.env("XDR_PATCH_FILES", &patch_list);
        }
        #[cfg(any(feature = "dev", feature = "staging"))]
        if let Some(list) = crate::config::knob("XENIA_ENV") {
            // development and staging test runs only: the scripted pad and the diagnostics of the dev tooling (staging: no patch ctl)
            #[cfg(feature = "dev")]
            const ALLOWED: &[&str] = &["XDR_FAKE_PAD", "XDR_PAD_LIVE", "XDR_PAD_SCRIPT", "XDR_NETLOG", "XDR_DUMP_DIR"];
            #[cfg(feature = "staging")]
            const ALLOWED: &[&str] = &["XDR_FAKE_PAD", "XDR_PAD_LIVE", "XDR_PAD_SCRIPT", "XDR_NETLOG"];
            for kv in list.split(',') {
                if let Some((k, v)) = kv.split_once('=') {
                    if ALLOWED.contains(&k) {
                        cmd.env(k, v);
                    }
                }
            }
        }
        if !settings.audio {
            cmd.env("SDL_AUDIODRIVER", "dummy");
        }
        #[cfg(windows)]
        {
            prefer_fast_gpu(&xenia);
            cmd.creation_flags_no_window();
        }
        // what was started, for support (no pokes in it: the environment's values stay out of the file)
        let mut desc = format!("xenia {}\nargs {:?}\nports {:?}\npatch files {}\n", xenia.display(), args, p, files.len());
        desc.push_str(&format!("gamertag {} xuid {} vip {}\n", w.gamertag, w.xuid, w.vip));
        let _ = std::fs::write(log_dir.join("session.txt"), desc);
        // ServerRE CX1: the patch names + sha256 and the manifest's knobs (pokes as a count and a digest only), for a crash card
        if let Ok(b) = serde_json::to_vec_pretty(&crate::crash_card::build_facts(m, &hashes)) {
            let _ = std::fs::write(log_dir.join(crate::crash_card::BUILD_FILE), b);
        }

        let mut child = cmd.spawn().map_err(|e| format!("cannot start the emulator: {e}"))?;
        let live = Arc::new(Live::default());
        let out = child.stdout.take();
        let err = child.stderr.take();
        let log_path = log_dir.join("xenia.log");
        let log = Arc::new(Mutex::new(LogSink {
            file: std::fs::File::create(&log_path).map_err(|e| format!("{}: {e}", log_path.display()))?,
            path: log_path.clone(),
            written: 0,
            xdr: std::fs::File::create(log_dir.join("xdr.log")).ok(),
            xdr_written: 0,
        }));
        if let Some(o) = out {
            spawn_reader(o, live.clone(), log.clone());
        }
        if let Some(e) = err {
            spawn_reader(e, live.clone(), log.clone());
        }
        let child = Arc::new(Mutex::new(child));
        // the frame-rate clock and the exit watch
        {
            let live = live.clone();
            let child = child.clone();
            let fps_path = log_dir.join("fps.tsv");
            std::thread::spawn(move || {
                let mut last = 0u64;
                let mut sec = 0u64;
                let mut tsv = std::fs::File::create(&fps_path).ok();
                if let Some(f) = tsv.as_mut() {
                    let _ = writeln!(f, "t_s\tguest_fps");
                }
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    sec += 1;
                    let now = live.frames.load(Ordering::Relaxed);
                    let fps = (now - last) as u32;
                    last = now;
                    live.fps.store(fps, Ordering::Relaxed);
                    if let Some(f) = tsv.as_mut() {
                        let _ = writeln!(f, "{sec}\t{fps}");
                    }
                    if fps > 0 {
                        live.seconds_with_frames.fetch_add(1, Ordering::Relaxed);
                    }
                    live.crash.tick(sec, fps);
                    if let Ok(Some(st)) = child.lock().unwrap().try_wait() {
                        live.crash.exited(&st);
                        *live.exit_code.lock().unwrap() = st.code();
                        live.exited.store(true, Ordering::SeqCst);
                        return;
                    }
                }
            });
        }
        Ok(Session { id, started: Instant::now(), log_dir, live, storage, child, session_dir, edge: Some(edge) })
    }

    pub fn edge(&self) -> Option<&Edge> {
        self.edge.as_ref()
    }

    pub fn running(&self) -> bool {
        !self.live.exited.load(Ordering::SeqCst)
    }

    pub fn stop(&self) {
        // CR: a Stop while the game runs is the player's (or the launcher's) own end, not a crash
        if self.running() {
            self.live.crash.user_stop.store(true, Ordering::SeqCst);
        }
        let _ = self.child.lock().unwrap().kill();
    }

    /// Ends the session: Xenia stopped, the edge closed, the patch files deleted. Returns a one-line summary.
    pub fn finish(mut self) -> String {
        self.stop();
        let _ = self.child.lock().unwrap().wait();
        if let Some(e) = self.edge.take() {
            e.close("session ended");
        }
        let _ = std::fs::remove_dir_all(&self.session_dir);
        let secs = self.started.elapsed().as_secs();
        let frames = self.live.frames.load(Ordering::Relaxed);
        let with = self.live.seconds_with_frames.load(Ordering::Relaxed).max(1);
        let s = format!("Played {} min {} s, {:.1} frames per second on average.", secs / 60, secs % 60, frames as f64 / with as f64);
        let _ = std::fs::write(self.log_dir.join("summary.txt"), &s);
        s
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.lock().unwrap().kill();
        let _ = std::fs::remove_dir_all(&self.session_dir);
    }
}

/// The session log: rotated at 32 MB (xenia.log -> xenia.1.log), so the newest lines are always on disk; plus xdr.log, every
/// "XDR:" line of the session (the shader, hitch and network counters a bug report needs), never rotated, capped at 16 MB.
struct LogSink {
    file: std::fs::File,
    path: PathBuf,
    written: u64,
    xdr: Option<std::fs::File>,
    xdr_written: u64,
}

impl LogSink {
    fn write_xdr(&mut self, line: &[u8]) {
        const CAP: u64 = 16 << 20;
        if self.xdr_written >= CAP {
            return;
        }
        if let Some(f) = self.xdr.as_mut() {
            let _ = f.write_all(line);
            let _ = f.write_all(b"\n");
            self.xdr_written += line.len() as u64 + 1;
        }
    }

    fn write_line(&mut self, line: &[u8]) {
        const ROTATE: u64 = 32 << 20;
        if self.written >= ROTATE {
            let old = self.path.with_extension("1.log");
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::rename(&self.path, &old);
            if let Ok(f) = std::fs::File::create(&self.path) {
                self.file = f;
            }
            self.written = 0;
        }
        let _ = self.file.write_all(line);
        let _ = self.file.write_all(b"\n");
        self.written += line.len() as u64 + 1;
    }
}

/// The chatty line kinds kept 1 in 1000 in the rotating log: 0 = XMA lines, 1 = the audio decoder's "Processing context" line (one
/// per XMA context run: 3,000-6,500 lines a second in a busy Cosmodrome patrol, which filled the 32 MB log every two minutes on the
/// LAN PC, 2026-10-20), 2 = texture loads.
fn chatty(s: &str) -> Option<usize> {
    if s.contains("XMA") {
        Some(0)
    } else if s.starts_with("A>") && s.contains("Processing context") {
        Some(1)
    } else if s.starts_with("G>") && (s.contains("Loaded tiled") || s.contains("Loaded linear")) {
        Some(2)
    } else {
        None
    }
}

/// Xenia's scale line (vulkan_command_processor.cc, XeniaDestiny SP2): "XDR: draw resolution scale 2x2 (requested 3x3), video memory
/// 8031 MB, 3x3 needs about 10090 MB"; older builds end after the bracket. Only square scales (the launcher passes x = y).
pub fn parse_scale_line(s: &str) -> Option<ScaleCap> {
    let rest = s.split("XDR: draw resolution scale ").nth(1)?;
    let num = |t: &str| t.split('x').next().and_then(|v| v.trim().parse::<u32>().ok());
    let used = num(rest.split_whitespace().next()?)?;
    let requested = num(rest.split("(requested ").nth(1)?)?;
    let mb = |key: &str| {
        rest.split(key).nth(1).and_then(|r| r.split_whitespace().next()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
    };
    Some(ScaleCap { requested, used, vram_mb: mb("video memory "), need_mb: mb("needs about "), gpu: String::new() })
}

/// Reads Xenia's output: counts frames (XE_SWAP lines), keeps a tail for the UI, writes the rest to the rotating log (the chatty
/// lines thinned to 1 in 1000, see `chatty`) and the XDR lines also to xdr.log.
fn spawn_reader<R: std::io::Read + Send + 'static>(r: R, live: Arc<Live>, log: Arc<Mutex<LogSink>>) {
    live.readers.fetch_add(1, Ordering::SeqCst);
    std::thread::spawn(move || {
        // ServerRE CX1: counted down at the end of the stream, however the loop ends
        struct Done(Arc<Live>);
        impl Drop for Done {
            fn drop(&mut self) {
                self.0.readers.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let _done = Done(live.clone());
        let mut thinned = [0u64; 3];
        let rd = std::io::BufReader::new(r);
        for line in rd.split(b'\n') {
            let Ok(line) = line else { break };
            let s = String::from_utf8_lossy(&line);
            if s.contains("XE_SWAP") {
                live.frames.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            live.crash.line(&s);
            // the device Xenia picked ("Vulkan device '<name>': API ..."); the loader's own lists name llvmpipe even when a GPU is used
            if let Some(name) = s.split("Vulkan device '").nth(1).and_then(|r| r.split('\'').next()) {
                let n = name.to_ascii_lowercase();
                if n.contains("llvmpipe") || n.contains("swiftshader") || n.contains("basic render") || n.contains("lavapipe") {
                    live.software_gpu.store(true, Ordering::Relaxed);
                }
                *live.gpu.lock().unwrap() = Some(name.to_string());
            }
            if let Some(mut c) = parse_scale_line(&s) {
                c.gpu = live.gpu.lock().unwrap().clone().unwrap_or_default();
                *live.scale.lock().unwrap() = Some(c);
            }
            if s.contains("XDR: release mode") {
                live.release_mode_seen.store(true, Ordering::Relaxed);
            }
            // ServerRE CX1: the death note (I1, "XDR-DEATH {...}") goes to xdr.log too
            if s.contains("XDR:") || s.contains(crate::crash_card::DEATH_MARK) {
                log.lock().unwrap().write_xdr(&line);
            }
            if let Some(k) = chatty(&s) {
                thinned[k] += 1;
                if thinned[k] % 1000 != 1 {
                    continue;
                }
            }
            if (s.starts_with("!>") || s.contains("Fatal") || s.contains("failed to initialize") || s.contains("No Vulkan"))
                && live.first_error.lock().unwrap().is_none()
            {
                *live.first_error.lock().unwrap() = Some(s.trim().chars().take(300).collect());
            }
            {
                let mut t = live.tail.lock().unwrap();
                t.push_back(s.trim_end().chars().take(240).collect());
                while t.len() > 200 {
                    t.pop_front();
                }
            }
            log.lock().unwrap().write_line(&line);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Resolution;

    #[test]
    fn render_presets_match_render_opts() {
        let mut s = Settings { smooth_shaders: false, ..Settings::default() };
        assert!(render_args(&s).is_empty());
        s.resolution = Resolution::P1080;
        assert_eq!(render_args(&s), ["--draw_resolution_scale_x=2", "--draw_resolution_scale_y=2"]);
        s.resolution = Resolution::P2160;
        s.fullscreen = true;
        assert_eq!(render_args(&s), ["--draw_resolution_scale_x=3", "--draw_resolution_scale_y=3", "--fullscreen=true"]);
        s.upscale = Upscale::Fsr;
        s.fullscreen = false;
        s.vsync = false;
        s.gpu = 1;
        assert_eq!(render_args(&s), ["--postprocess_scaling_and_sharpening=fsr", "--vsync=false", "--vulkan_device=1"]);
    }

    #[test]
    fn shader_flags_from_manifest() {
        use frontier_proto::manifest::{hex_sha256, Manifest, PatchFile, SCHEMA};
        let dir = std::env::temp_dir().join(format!("frontier_shader_args_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut m = Manifest { schema: SCHEMA.into(), ..Default::default() };
        // nothing in the manifest: nothing passed
        assert!(shader_args(&m, true, &dir).unwrap().is_empty());
        m.aux_files = vec![PatchFile { name: "pipeline_hints.xpso".into(), sha256: hex_sha256(b"XEPS"), role: "pipeline_hints".into() }];
        m.pipeline_hints = Some("pipeline_hints.xpso".into());
        m.shader_hook = Some("0x1:vs".into());
        m.inline("pipeline_hints.xpso", b"XEPS");
        // smooth off: no hints, no file; the hook still goes
        assert_eq!(shader_args(&m, false, &dir).unwrap(), ["--xdr_shader_hook=0x1:vs"]);
        assert!(!dir.join("pipeline_hints.xpso").exists());
        // smooth on: the file is written and passed
        let a = shader_args(&m, true, &dir).unwrap();
        assert_eq!(a, [format!("--vulkan_pipeline_hints={}", dir.join("pipeline_hints.xpso").display()), "--xdr_shader_hook=0x1:vs".to_string()]);
        assert_eq!(std::fs::read(dir.join("pipeline_hints.xpso")).unwrap(), b"XEPS");
        // a corrupt file is an error, not a silent skip
        m.inline("pipeline_hints.xpso", b"XEPX");
        assert!(shader_args(&m, true, &dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scale_lines() {
        // as Xenia prints them: the clamped line (SP2) and the plain one
        let c = parse_scale_line("i> F8000004 XDR: draw resolution scale 2x2 (requested 3x3), video memory 8031 MB, 3x3 needs about 10090 MB").unwrap();
        assert_eq!((c.requested, c.used, c.vram_mb, c.need_mb), (3, 2, 8031, 10090));
        assert!(c.note().contains("draws at 2x, not 3x") && c.note().contains("8 GB") && c.note().contains("about 10 GB"), "{}", c.note());
        let c = parse_scale_line("i> F8000004 XDR: draw resolution scale 3x3 (requested 3x3), video memory 12272 MB, 3x3 needs about 10090 MB").unwrap();
        assert_eq!((c.requested, c.used, c.vram_mb, c.need_mb), (3, 3, 12272, 10090));
        let c = parse_scale_line("i> F8000004 XDR: draw resolution scale 3x3 (requested 3x3)").unwrap();
        assert_eq!((c.requested, c.used, c.vram_mb, c.need_mb), (3, 3, 0, 0));
        // Xenia's warning line beside it is not a scale line
        assert!(parse_scale_line("w> F8000004 XDR: draw resolution scale 3x3 needs about 10090 MB of video memory, the GPU has 8031 MB: reducing to 2x2 (xdr_draw_scale_vram_clamp)").is_none());
        assert!(parse_scale_line("w> F8000004 The requested draw resolution scale is not supported").is_none());
    }

    #[test]
    fn extra_flags() {
        assert_eq!(extra_args(" --a=1  --b ").unwrap(), ["--a=1", "--b"]);
        assert!(extra_args("--log_file=x").is_err());
        assert!(extra_args("rm").is_err());
    }

    #[test]
    fn stamp_shape() {
        let s = utc_stamp();
        assert_eq!(s.len(), 16);
        assert!(s.starts_with("20") && s.ends_with('Z'));
    }

    #[test]
    fn chatty_lines() {
        // lines as the LAN PC's staging session 20261020T001414Z logged them
        assert_eq!(chatty("A> F800000C Processing context 30 (offset 147110, buffer 0, ptr 0x2114e5800)"), Some(1));
        assert_eq!(chatty("G> F8000004 Loaded tiled 512x512 texture"), Some(2));
        assert_eq!(chatty("w> F800000C XMA context 3: bad packet"), Some(0));
        for kept in [
            "i> F80000F8 VdSwap(BFB5DCCC, 705AF950, FFCA3008, 705AF9A0, BEEF0001)",
            "G> F8000004 Created tiled 512x512x1 2D k_DXT4_5 texture with 10 packed mip levels",
            "i> F8000004 XDR: hitch 50 ms before swap 53239",
            "i> 00003618 Processing context menu",
        ] {
            assert_eq!(chatty(kept), None, "{kept}");
        }
    }
}
