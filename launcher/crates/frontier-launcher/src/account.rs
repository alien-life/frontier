//! The website's launcher API (website/src/app/api/launcher/*): registration with an invite code and TOTP, sign-in, game
//! tickets. The refresh token ("remember this device") lives in the OS credential store (Windows Credential Manager, Secret
//! Service on Linux), or in an owner-only file when there is no store.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Account {
    pub gamertag: String,
    pub xuid: String,
    pub vip: String,
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

fn net_error(e: impl std::fmt::Display) -> ApiError {
    ApiError { code: "network".into(), message: format!("Could not reach {} ({e}). The local server is not answering: check that Docker is running, then close and reopen the launcher.", config::site()) }
}

fn agent() -> ureq::Agent {
    let cfg = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent(format!("the-frontier-launcher/{}{}", config::VERSION, if config::STAGING { "-staging" } else { "" }))
        .build();
    ureq::Agent::new_with_config(cfg)
}

fn call_raw(full_path: &str, body: Option<Value>) -> ApiResult<Value> {
    let url = format!("{}/{}", config::site(), full_path.trim_start_matches('/'));
    let a = agent();
    let resp = match body {
        Some(b) => a.post(&url).send_json(b),
        None => a.get(&url).call(),
    };
    let mut resp = resp.map_err(net_error)?;
    let status = resp.status().as_u16();
    let v: Value = resp.body_mut().read_json().map_err(|e| ApiError {
        code: "bad_reply".into(),
        message: format!("The server answered {status} with something unexpected ({e})."),
    })?;
    if v.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(v);
    }
    Err(ApiError {
        code: v.get("code").and_then(Value::as_str).unwrap_or("error").to_string(),
        message: v.get("message").and_then(Value::as_str).unwrap_or("The server refused that.").to_string(),
    })
}

fn call(path: &str, body: Option<Value>) -> ApiResult<Value> {
    call_raw(&format!("api/launcher/{path}"), body)
}

fn field<T: for<'de> Deserialize<'de>>(v: &Value, k: &str) -> ApiResult<T> {
    serde_json::from_value(v.get(k).cloned().unwrap_or(Value::Null))
        .map_err(|_| ApiError { code: "bad_reply".into(), message: format!("The server's reply has no {k}.") })
}

fn device() -> String {
    let host = std::env::var(if cfg!(windows) { "COMPUTERNAME" } else { "HOSTNAME" }).unwrap_or_default();
    let os = if cfg!(windows) { "Windows" } else { "Linux" };
    let mut d = format!("{os} {host}").trim().to_string();
    d.truncate(80);
    d
}

pub struct Enrollment {
    pub enroll: String,
    pub totp_uri: String,
    pub secret: String,
}

pub struct SignedIn {
    pub account: Account,
    pub refresh: String,
    pub ticket: String,
    pub recovery_codes: Vec<String>,
}

pub fn status() -> ApiResult<Value> {
    call("status", None)
}

pub fn register(invite: &str, gamertag: &str, password: &str) -> ApiResult<Enrollment> {
    let v = call("register", Some(json!({"invite": invite.trim(), "gamertag": gamertag.trim(), "password": password})))?;
    Ok(Enrollment { enroll: field(&v, "enroll")?, totp_uri: field(&v, "totp_uri")?, secret: field(&v, "secret")? })
}

pub fn confirm(enroll: &str, code: &str) -> ApiResult<SignedIn> {
    let v = call("register/confirm", Some(json!({"enroll": enroll, "code": code.trim(), "device": device()})))?;
    Ok(SignedIn { account: field(&v, "account")?, refresh: field(&v, "refresh")?, ticket: field(&v, "ticket")?, recovery_codes: field(&v, "recovery_codes")? })
}

/// `code` is a 6-digit TOTP code or a recovery code (XXXX-XXXX).
pub fn login(gamertag: &str, password: &str, code: &str) -> ApiResult<SignedIn> {
    let code = code.trim();
    let mut body = json!({"gamertag": gamertag.trim(), "password": password, "device": device()});
    if code.contains('-') || code.len() > 6 {
        body["recovery_code"] = json!(code);
    } else if !code.is_empty() {
        body["code"] = json!(code);
    }
    let v = call("login", Some(body))?;
    Ok(SignedIn { account: field(&v, "account")?, refresh: field(&v, "refresh")?, ticket: field(&v, "ticket")?, recovery_codes: Vec::new() })
}

/// A fresh game ticket from a remembered device.
pub fn ticket(refresh: &str) -> ApiResult<(Account, String)> {
    let v = call("ticket", Some(json!({"refresh": refresh})))?;
    Ok((field(&v, "account")?, field(&v, "ticket")?))
}

#[derive(Debug, Clone)]
pub struct ConnectInfo {
    pub gateway: String,
    pub gateway_key: String,
    pub manifest_ready: bool,
}

/// Self-hosted local mode: discovers gateway address, cert pin, and manifest status from the local control service.
pub fn connect_info() -> ApiResult<ConnectInfo> {
    let v = call("connect", None)?;
    Ok(ConnectInfo {
        gateway: field(&v, "gateway")?,
        gateway_key: field(&v, "gateway_key")?,
        manifest_ready: v.get("manifest_ready").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// Self-hosted local mode: mints a passwordless local game ticket for `gamertag`.
pub fn local_ticket(gamertag: &str) -> ApiResult<(Account, String)> {
    let tag = if gamertag.trim().is_empty() { "Guardian" } else { gamertag.trim() };
    let v = call("ticket", Some(json!({"gamertag": tag})))?;
    Ok((field(&v, "account")?, field(&v, "ticket")?))
}

/// Self-hosted local mode: reads only the 320-byte `.pkg` headers from the local `.iso` and sends them to the
/// local control service to build `manifest_en_x360.pb` automatically.
pub fn upload_manifest_headers(disc_path: &std::path::Path) -> ApiResult<()> {
    use base64::Engine as _;
    let mut fs = crate::disc::DiscFs::open(disc_path).map_err(|p| ApiError {
        code: "disc".into(),
        message: p.message().into(),
    })?;
    let headers = fs.package_headers().map_err(|p| ApiError {
        code: "disc".into(),
        message: p.message().into(),
    })?;
    let packages: Vec<Value> = headers
        .into_iter()
        .map(|(name, size, hdr)| {
            json!({
                "name": name,
                "size": size,
                "header_b64": base64::engine::general_purpose::STANDARD.encode(hdr),
            })
        })
        .collect();
    let _ = call_raw("api/manifest-from-headers", Some(json!({"packages": packages, "lang": "en"})))?;
    Ok(())
}

pub fn logout(refresh: &str) {
    let _ = call("logout", Some(json!({"refresh": refresh})));
}

// ---- the remembered device ------------------------------------------------------------------------------------------

/// Development and staging builds keep their own entries, so their sign-in / sign-out never touches the production launcher's on
/// the same PC.
#[cfg(feature = "dev")]
pub const KEYRING_SERVICE: &str = "the-frontier-launcher-dev";
#[cfg(feature = "staging")]
pub const KEYRING_SERVICE: &str = "the-frontier-launcher-staging";
#[cfg(not(any(feature = "dev", feature = "staging")))]
pub const KEYRING_SERVICE: &str = "the-frontier-local-launcher";
const KEYRING_USER: &str = "refresh-token";

#[derive(Serialize, Deserialize, Default)]
struct AccountFile {
    account: Option<Account>,
    /// Only when the OS credential store is not available.
    refresh: Option<String>,
}

pub struct Remembered {
    pub account: Account,
    pub refresh: String,
}

pub fn remember(paths: &crate::paths::Paths, account: &Account, refresh: &str) {
    if config::local_mode() {
        return;
    }
    let in_store = !paths.lane && keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).and_then(|e| e.set_password(refresh)).is_ok();
    let f = AccountFile { account: Some(account.clone()), refresh: (!in_store).then(|| refresh.to_string()) };
    if let Ok(b) = serde_json::to_vec_pretty(&f) {
        let _ = crate::paths::write_atomic(&paths.account_file(), &b, true);
    }
}

pub fn remembered(paths: &crate::paths::Paths) -> Option<Remembered> {
    if config::local_mode() {
        return None;
    }
    let f: AccountFile = serde_json::from_slice(&std::fs::read(paths.account_file()).ok()?).ok()?;
    let account = f.account?;
    let refresh = f
        .refresh
        .or_else(|| (!paths.lane).then(|| keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).and_then(|e| e.get_password()).ok()).flatten())?;
    Some(Remembered { account, refresh })
}

pub fn forget(paths: &crate::paths::Paths) {
    if config::local_mode() {
        return;
    }
    if let Some(r) = remembered(paths) {
        logout(&r.refresh);
    }
    if !paths.lane {
        if let Ok(e) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER) {
            let _ = e.delete_credential();
        }
    }
    let _ = std::fs::remove_file(paths.account_file());
}

#[cfg(test)]
mod tests {
    #[test]
    fn keyring_entry_per_channel() {
        let want = if cfg!(feature = "staging") {
            "the-frontier-launcher-staging"
        } else if cfg!(feature = "dev") {
            "the-frontier-launcher-dev"
        } else {
            "the-frontier-local-launcher"
        };
        assert_eq!(super::KEYRING_SERVICE, want);
    }
}
