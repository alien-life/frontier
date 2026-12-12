//! `frontier --selftest` (feature "dev" or "staging"): the launcher's parts without the window, for checks over SSH. Env (prefix
//! FRONTIER_DEV_ in dev builds, FRONTIER_STAGING_ in staging builds): <p>DISC (an image to check), <p>PROBE=1 (the pinned handshake
//! with an unsigned ticket: expects bad_ticket), <p>REFRESH (a refresh token: a ticket, then the gateway's welcome); staging only:
//! <p>TICKET (a game ticket to present as is: the gateway's welcome without a site round trip), <p>SKIP_SITE=1 (no site status
//! call). Prints one line per step and writes the same to <data>/logs/selftest.txt. Exit 0 when every step that was asked for passed.

use std::io::Write as _;

#[cfg(feature = "dev")]
macro_rules! knob {
    ($n:literal) => {
        concat!("FRONTIER_DEV_", $n)
    };
}
#[cfg(feature = "staging")]
macro_rules! knob {
    ($n:literal) => {
        concat!("FRONTIER_STAGING_", $n)
    };
}

fn welcome_line(e: &crate::edge::Edge, ms: u128) -> String {
    let m = &e.welcome.manifest;
    format!("welcome in {ms} ms: {} {} vip {}, {} patch files, {} env keys, rtt {} ms, ports {:?}",
        e.welcome.gamertag, e.welcome.xuid, e.welcome.vip, m.patch_files.len(), m.env.len(), e.rtt_ms(), e.ports)
}

pub fn run() -> i32 {
    let paths = crate::paths::Paths::new();
    let _ = std::fs::create_dir_all(paths.logs());
    let mut log = std::fs::File::create(paths.logs().join("selftest.txt")).ok();
    let mut fails = 0;
    let mut say = |ok: bool, step: &str, detail: String| {
        let line = format!("{} {step}: {detail}", if ok { "PASS" } else { "FAIL" });
        println!("{line}");
        if let Some(f) = log.as_mut() {
            let _ = writeln!(f, "{line}");
        }
        if !ok {
            fails += 1;
        }
    };
    let gateway = crate::config::gateway();
    say(true, "build", format!("{} {} site {} gateway {} (compiled {}) key {} data {}", crate::config::WINDOW_TITLE, crate::config::VERSION,
        crate::config::SITE, gateway, crate::config::GATEWAY, if crate::config::GATEWAY_KEY.is_empty() { "none" } else { &crate::config::GATEWAY_KEY[..16] }, paths.root.display()));
    match crate::payload::xenia(&paths) {
        Ok(p) => say(true, "emulator", format!("{} ({} bytes)", p.display(), std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0))),
        Err(e) => say(false, "emulator", e),
    }
    if let Some(d) = std::env::var_os(knob!("DISC")) {
        let prog = std::sync::atomic::AtomicU32::new(0);
        let t = std::time::Instant::now();
        match crate::disc::verify(std::path::Path::new(&d), &crate::disc::BUILD_41375, &prog) {
            Ok(v) => say(true, "disc", format!("{} {} {:.1} GB in {} ms", v.layout, v.xex_sha1, v.image_size as f64 / 1e9, t.elapsed().as_millis())),
            Err(p) => say(false, "disc", p.message().into()),
        }
    }
    if std::env::var_os(knob!("SKIP_SITE")).is_none() {
        match crate::account::status() {
            Ok(v) => say(true, "site", v.to_string()),
            Err(e) => say(false, "site", e.message),
        }
    }
    // reachability + pin without an account: a syntactically valid but unsigned ticket; the gateway answers bad_ticket only after
    // the pinned QUIC handshake succeeded (a wrong pin or no route fails before that)
    if std::env::var_os(knob!("PROBE")).is_some() {
        let t0 = std::time::Instant::now();
        match crate::edge::Edge::connect(&gateway, crate::config::GATEWAY_KEY, "ft1.cHJvYmU.cHJvYmU") {
            Ok(e) => {
                say(false, "probe", "the gateway accepted an unsigned ticket".into());
                e.close("selftest");
            }
            Err(err) => say(err.code == "bad_ticket", "probe", format!("{} in {} ms: {} {}", gateway, t0.elapsed().as_millis(), err.code, err.message)),
        }
        // VG: the version gate's verdict on this build (no verdict = a gateway without the gate, or none reachable)
        match crate::version_gate::check(&gateway, crate::config::GATEWAY_KEY) {
            crate::version_gate::Verdict::Current => say(true, "version", format!("{} admitted by the gate", crate::config::VERSION)),
            crate::version_gate::Verdict::Outdated(o) => say(false, "version", format!("{} refused: needs {} ({})", crate::config::VERSION, o.min.as_deref().unwrap_or("?"), o.message)),
            crate::version_gate::Verdict::Unknown(why) => say(true, "version", format!("{}: no verdict ({why})", crate::config::VERSION)),
        }
    }
    if let Ok(r) = std::env::var(knob!("REFRESH")) {
        match crate::account::ticket(&r) {
            Ok((a, t)) => {
                say(true, "ticket", format!("{} {} {} ({} chars)", a.gamertag, a.xuid, a.vip, t.len()));
                let t0 = std::time::Instant::now();
                match crate::edge::Edge::connect(&gateway, crate::config::GATEWAY_KEY, &t) {
                    Ok(e) => {
                        say(true, "gateway", welcome_line(&e, t0.elapsed().as_millis()));
                        e.close("selftest");
                    }
                    Err(err) => say(err.code == "world_asleep", "gateway", format!("{}: {}", err.code, err.message)),
                }
            }
            Err(e) => say(false, "ticket", e.message),
        }
    }
    #[cfg(feature = "staging")]
    if let Ok(t) = std::env::var(knob!("TICKET")) {
        let t0 = std::time::Instant::now();
        match crate::edge::Edge::connect(&gateway, crate::config::GATEWAY_KEY, t.trim()) {
            Ok(e) => {
                say(true, "gateway", welcome_line(&e, t0.elapsed().as_millis()));
                e.close("selftest");
            }
            Err(err) => say(err.code == "world_asleep", "gateway", format!("{}: {}", err.code, err.message)),
        }
    }
    // CR: <p>CRASH_SEND=1 sends a synthetic crash report (kind "test") with the REFRESH / TICKET above (crash.rs)
    if std::env::var_os(knob!("CRASH_SEND")).is_some() {
        let (ok, detail) = crate::crash::selftest_send(&gateway, std::env::var(knob!("REFRESH")).ok(), std::env::var(knob!("TICKET")).ok());
        say(ok, "crash report", detail);
    }
    i32::from(fails > 0)
}
