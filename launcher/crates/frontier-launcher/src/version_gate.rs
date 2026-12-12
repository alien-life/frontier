//! VG: the launcher's side of the version gate (research/playtest/pt_20261020/NOTES_VG.md).
//!
//! At start the launcher asks its gateway (`VersionCheck`, no ticket, the compiled gateway and pin: per environment, no website
//! involved) whether this version may play. Out of date = the "Update required" screen (ui/update.rs) with a button to the download
//! page, and PLAY is blocked. A Hello the gateway refuses with `launcher_outdated` (the gate raised while the launcher was open)
//! leads to the same screen. A gateway from before the gate, no network, or no answer = no verdict: PLAY stays as it was (the
//! gateway's Hello check still applies).

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use frontier_proto::frames::{self, Control, LAUNCHER_OUTDATED};

/// The release this launcher is published as. Bump it with every release (alpha_deploy.conf ALPHA_VERSION names the same string;
/// the deploy check in NOTES_VG refuses a gate whose minimum the published binaries do not carry). `FRONTIER_RELEASE_VERSION` at
/// build time overrides it (config::VERSION), e.g. for a staging build. Never "0.1.0": that is every pre-gate launcher's version.
pub const RELEASE: &str = "0.1.0-alpha.8";

const STEP: Duration = Duration::from_secs(8);

/// What the "Update required" screen shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Outdated {
    /// The oldest launcher the world takes (None when only a refused Hello told us).
    pub min: Option<String>,
    /// The download page (http(s) only).
    pub url: String,
    /// The gateway's text.
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Current,
    Outdated(Outdated),
    /// No verdict (no gate on that gateway, no network, ...): PLAY is not blocked.
    Unknown(String),
}

/// An http(s) URL on one line, or the website's download page.
pub fn download_url(url: Option<&str>) -> String {
    match url.map(str::trim) {
        Some(u) if (u.starts_with("https://") || u.starts_with("http://")) && u.len() <= 240 && !u.chars().any(|c| c.is_whitespace() || c.is_control()) => u.to_string(),
        _ => format!("{}/download", crate::config::SITE.trim_end_matches('/')),
    }
}

/// The gateway's answer to a VersionCheck (or why there is none) as a verdict.
pub fn classify(reply: Result<Control, String>) -> Verdict {
    match reply {
        Ok(Control::VersionStatus { ok: true, .. }) => Verdict::Current,
        Ok(Control::VersionStatus { ok: false, min, url, message }) => Verdict::Outdated(Outdated {
            min,
            url: download_url(url.as_deref()),
            message: if message.trim().is_empty() { "This launcher is out of date.".into() } else { message },
        }),
        Ok(Control::Error { code, message }) if code == LAUNCHER_OUTDATED => Verdict::Outdated(Outdated { min: None, url: download_url(None), message }),
        // a gateway from before the gate refuses an unknown first frame this way
        Ok(Control::Error { code, .. }) if code == "proto" => Verdict::Unknown("the gateway has no version gate".into()),
        Ok(other) => Verdict::Unknown(format!("unexpected answer: {other:?}")),
        Err(e) => Verdict::Unknown(e),
    }
}

/// Asks `gateway` (pinned to `pin_hex`). Blocking: call it off the UI thread.
pub fn check(gateway: &str, pin_hex: &str) -> Verdict {
    let Some(pin) = frontier_proto::pin::PinnedCert::from_hex(pin_hex) else { return Verdict::Unknown("no gateway key in this build".into()) };
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => return Verdict::Unknown(format!("runtime: {e}")),
    };
    classify(rt.block_on(ask(gateway, pin)))
}

async fn ask(gateway: &str, pin: Arc<frontier_proto::pin::PinnedCert>) -> Result<Control, String> {
    let addr: SocketAddr = tokio::time::timeout(STEP, tokio::net::lookup_host(gateway)).await.ok().and_then(Result::ok)
        .and_then(|mut a| a.find(|x| x.is_ipv4())).ok_or_else(|| format!("cannot resolve {gateway}"))?;
    let tls = quinn::crypto::rustls::QuicClientConfig::try_from(frontier_proto::pin::client_config(pin)).map_err(|e| e.to_string())?;
    let mut endpoint = quinn::Endpoint::client((Ipv4Addr::UNSPECIFIED, 0).into()).map_err(|e| e.to_string())?;
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(tls)));
    let r = async {
        let conn = tokio::time::timeout(STEP, endpoint.connect(addr, "frontier-gateway").map_err(|e| e.to_string())?).await
            .map_err(|_| "no answer".to_string())?.map_err(|e| e.to_string())?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(|e| e.to_string())?;
        frames::write_control(&mut send, &Control::VersionCheck { launcher_version: crate::config::VERSION.into() }).await.map_err(|e| e.to_string())?;
        let reply = tokio::time::timeout(STEP, frames::read_control(&mut recv)).await.map_err(|_| "no answer".to_string())?;
        conn.close(0u32.into(), b"version check");
        reply.map_err(|e| e.to_string())?.ok_or_else(|| "the gateway closed without an answer".to_string())
    }
    .await;
    let _ = tokio::time::timeout(Duration::from_secs(1), endpoint.wait_idle()).await;
    r
}

static STATE: Mutex<Option<Outdated>> = Mutex::new(None);

/// Some while this launcher is known to be out of date (PLAY blocked, the update screen shown).
pub fn outdated() -> Option<Outdated> {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set(v: Option<Outdated>) {
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = v;
}

/// Asks the gateway in the background; the answer arrives with a repaint. A newer verdict replaces the screen's (a gate lowered
/// again lets PLAY back in).
pub fn spawn_check(ctx: &egui::Context) {
    if crate::config::local_mode() {
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let v = check(&crate::config::gateway(), crate::config::GATEWAY_KEY);
        eprintln!("frontier: version check ({}): {v:?}", crate::config::VERSION);
        match v {
            Verdict::Outdated(o) => set(Some(o)),
            Verdict::Current => set(None),
            Verdict::Unknown(_) => {}
        }
        ctx.request_repaint();
    });
}

/// From PLAY: the gateway refused the Hello. `launcher_outdated` switches to the update screen.
pub fn note_refusal(code: &str, message: &str) {
    if code == LAUNCHER_OUTDATED {
        let prev = outdated();
        set(Some(Outdated {
            min: prev.as_ref().and_then(|o| o.min.clone()),
            url: prev.map(|o| o.url).unwrap_or_else(|| download_url(None)),
            message: message.to_string(),
        }));
    }
}

/// Opens `url` in the browser (http(s) only).
pub fn open_url(url: &str) {
    if download_url(Some(url)) != url {
        return;
    }
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(url).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontier_proto::version::{Version, LEGACY};

    #[test]
    fn this_launcher_reports_a_release_version() {
        // the gate tells this launcher from the pre-gate ones only by its version
        assert_ne!(crate::config::VERSION, LEGACY);
        assert!(Version::parse(crate::config::VERSION).is_some(), "{} parses", crate::config::VERSION);
        assert!(Version::parse(RELEASE).unwrap() > Version::parse("0.1.0-alpha.4").unwrap(), "newer than the last pre-gate release");
    }

    #[test]
    fn verdicts() {
        assert_eq!(classify(Ok(Control::VersionStatus { ok: true, min: Some("0.1.0-alpha.5".into()), url: None, message: String::new() })), Verdict::Current);
        let o = classify(Ok(Control::VersionStatus { ok: false, min: Some("0.1.0-alpha.6".into()), url: Some("https://frontier.nexus/download".into()), message: "Update.".into() }));
        assert_eq!(o, Verdict::Outdated(Outdated { min: Some("0.1.0-alpha.6".into()), url: "https://frontier.nexus/download".into(), message: "Update.".into() }));
        // a URL that is not http(s) falls back to the site's download page
        let Verdict::Outdated(o) = classify(Ok(Control::VersionStatus { ok: false, min: None, url: Some("file:///etc/passwd".into()), message: String::new() })) else { panic!() };
        assert_eq!(o.url, format!("{}/download", crate::config::SITE));
        assert_eq!(o.message, "This launcher is out of date.");
        assert!(matches!(classify(Ok(Control::Error { code: LAUNCHER_OUTDATED.into(), message: "m".into() })), Verdict::Outdated(_)));
        // an old gateway (no gate), no network: no verdict, PLAY not blocked
        assert!(matches!(classify(Ok(Control::Error { code: "proto".into(), message: "expected a hello frame".into() })), Verdict::Unknown(_)));
        assert!(matches!(classify(Err("no answer".into())), Verdict::Unknown(_)));
        assert!(matches!(classify(Ok(Control::Pong { n: 1 })), Verdict::Unknown(_)));
    }

    #[test]
    fn urls() {
        assert_eq!(download_url(Some(" https://frontier.nexus/download ")), "https://frontier.nexus/download");
        for bad in ["javascript:alert(1)", "https://a b", "https://x\ny", "ftp://x", ""] {
            assert_eq!(download_url(Some(bad)), format!("{}/download", crate::config::SITE), "{bad:?}");
        }
    }

    #[test]
    fn refusal_state() {
        // the only test that touches STATE
        set(None);
        note_refusal("bad_ticket", "x");
        assert!(outdated().is_none());
        note_refusal(LAUNCHER_OUTDATED, "This launcher is out of date.");
        let o = outdated().unwrap();
        assert_eq!((o.min, o.url.ends_with("/download"), o.message.as_str()), (None, true, "This launcher is out of date."));
        set(None);
    }
}
