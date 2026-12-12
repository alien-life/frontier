//! Compile-time constants: the one server address of the build (PLAN_LAUNCHER section 2: "hardcode the server path in the
//! build"). Release builds take them from the build environment (`FRONTIER_SITE`, `FRONTIER_GATEWAY`, `FRONTIER_GATEWAY_KEY`);
//! nothing at run time can point the launcher anywhere else.
//!
//! Channels (cargo features): none = the production launcher; `dev` = development builds (the local dev world);
//! `staging` = the staging launcher (research/release/NOTES_STAGING.md): the production site for sign-in and tickets, the staging
//! gateway and its pin, its own data directory, credential-store entry and window id, a visible STAGING label, and ONE run-time
//! knob the production build does not have: `FRONTIER_STAGING_GATEWAY=host:port` points it at another gateway (an agent's lane);
//! the pin stays the compiled one, so only a gateway holding the staging identity can answer.

#[cfg(all(feature = "dev", feature = "staging"))]
compile_error!("the `dev` and `staging` features must not be combined: build one channel at a time");

const fn or(v: Option<&'static str>, d: &'static str) -> &'static str {
    match v {
        Some(s) => s,
        None => d,
    }
}

/// The local control / account API URL. Defaults to the local Docker Compose control service (`http://127.0.0.1:8360`).
#[cfg(not(feature = "dev"))]
pub const SITE: &str = or(option_env!("FRONTIER_SITE"), "http://127.0.0.1:8360");
#[cfg(feature = "dev")]
pub const SITE: &str = or(option_env!("FRONTIER_SITE"), "http://127.0.0.1:8360");
/// The gateway, host:port (UDP, QUIC). Staging has no default: its build must name the staging gateway.
#[cfg(not(any(feature = "dev", feature = "staging")))]
pub const GATEWAY: &str = or(option_env!("FRONTIER_GATEWAY"), "127.0.0.1:18443");
#[cfg(feature = "dev")]
pub const GATEWAY: &str = or(option_env!("FRONTIER_GATEWAY"), "127.0.0.1:18443");
#[cfg(feature = "staging")]
pub const GATEWAY: &str = or(option_env!("FRONTIER_GATEWAY"), "");
/// SHA-256 of the gateway's certificate DER (`frontier-gateway keyinfo`). Empty = this build cannot play.
pub const GATEWAY_KEY: &str = or(option_env!("FRONTIER_GATEWAY_KEY"), "");
/// What the window and the files are called.
pub const PRODUCT: &str = "THE FRONTIER";
/// The version the gateway's gate compares (VG): the release (version_gate::RELEASE), or FRONTIER_RELEASE_VERSION at build time.
pub const VERSION: &str = or(option_env!("FRONTIER_RELEASE_VERSION"), crate::version_gate::RELEASE);
/// True in the staging launcher (the window title, the badge, the files' names).
pub const STAGING: bool = cfg!(feature = "staging");
/// The window's title.
#[cfg(feature = "staging")]
pub const WINDOW_TITLE: &str = "THE FRONTIER - STAGING";
#[cfg(not(feature = "staging"))]
pub const WINDOW_TITLE: &str = PRODUCT;
/// The window's application id (Wayland app_id / X11 class): the desktop never groups a staging window with the production one.
#[cfg(feature = "staging")]
pub const APP_ID: &str = "the-frontier-staging";
#[cfg(not(feature = "staging"))]
pub const APP_ID: &str = "the-frontier-local";

/// True when built without a hardcoded gateway cert pin (self-hosted / singleplayer Docker mode).
pub fn local_mode() -> bool {
    GATEWAY_KEY.is_empty()
}

/// Control/API base URL. In local/self-hosted mode `FRONTIER_SITE` can override it at run time.
pub fn site() -> String {
    if local_mode() {
        if let Ok(s) = std::env::var("FRONTIER_SITE") {
            let trimmed = s.trim();
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                return trimmed.trim_end_matches('/').to_string();
            }
        }
    }
    SITE.trim_end_matches('/').to_string()
}

/// The gateway this run talks to. Production and dev builds: the compiled constant, nothing else (no environment is read).
/// Staging builds: `FRONTIER_STAGING_GATEWAY=host:port` when it is set and well-formed, else the compiled constant.
pub fn gateway() -> String {
    #[cfg(feature = "staging")]
    if let Some(g) = std::env::var("FRONTIER_STAGING_GATEWAY").ok().filter(|g| valid_gateway(g)) {
        return g;
    }
    GATEWAY.to_string()
}

/// `host:port` with a non-empty host of DNS / IPv4 characters and a port 1-65535.
#[cfg(any(feature = "staging", test))]
fn valid_gateway(g: &str) -> bool {
    let Some((host, port)) = g.rsplit_once(':') else { return false };
    !host.is_empty()
        && host.len() <= 253
        && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && port.parse::<u16>().is_ok_and(|p| p > 0)
}

/// Test knobs of the non-production channels (`FRONTIER_DEV_<name>` in dev builds, `FRONTIER_STAGING_<name>` in staging builds):
/// AUTOPLAY=1 presses PLAY once ready, TIMEOUT=<s> closes after a bound, XENIA_ENV=K=V,... passes a scripted pad to Xenia. The
/// production launcher has none of them.
#[cfg(feature = "dev")]
pub fn knob(name: &str) -> Option<String> {
    std::env::var(format!("FRONTIER_DEV_{name}")).ok()
}
#[cfg(feature = "staging")]
pub fn knob(name: &str) -> Option<String> {
    std::env::var(format!("FRONTIER_STAGING_{name}")).ok()
}

/// The disc the server speaks: Xbox 360 title 415608F8, boot executable build 41375.
pub const TITLE_ID: u32 = 0x4156_08F8;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_shapes() {
        assert!(valid_gateway("203.0.113.7:18443"));
        assert!(valid_gateway("staging.example:18443"));
        assert!(!valid_gateway("203.0.113.7"));
        assert!(!valid_gateway(":18443"));
        assert!(!valid_gateway("host:0"));
        assert!(!valid_gateway("host:70000"));
        assert!(!valid_gateway("ho st:18443"));
        assert!(!valid_gateway("[::1]:18443"));
    }

    /// The production (and dev) launcher: nothing at run time moves the gateway, the staging knob included.
    #[cfg(not(feature = "staging"))]
    #[test]
    fn no_runtime_gateway_override_without_staging() {
        // the only test in this crate that touches this variable
        unsafe { std::env::set_var("FRONTIER_STAGING_GATEWAY", "203.0.113.7:18443") };
        assert_eq!(gateway(), GATEWAY);
        unsafe { std::env::remove_var("FRONTIER_STAGING_GATEWAY") };
        assert!(!STAGING);
        assert_eq!(WINDOW_TITLE, PRODUCT);
        assert_eq!(APP_ID, "the-frontier-local");
    }

    /// The staging launcher: the knob moves the gateway (well-formed values only); the pin is the compiled one either way.
    #[cfg(feature = "staging")]
    #[test]
    fn staging_runtime_gateway_override() {
        unsafe { std::env::set_var("FRONTIER_STAGING_GATEWAY", "203.0.113.7:18443") };
        assert_eq!(gateway(), "203.0.113.7:18443");
        unsafe { std::env::set_var("FRONTIER_STAGING_GATEWAY", "not a gateway") };
        assert_eq!(gateway(), GATEWAY);
        unsafe { std::env::remove_var("FRONTIER_STAGING_GATEWAY") };
        assert_eq!(gateway(), GATEWAY);
        assert!(STAGING);
        assert_eq!(WINDOW_TITLE, "THE FRONTIER - STAGING");
        assert_eq!(APP_ID, "the-frontier-staging");
    }
}
