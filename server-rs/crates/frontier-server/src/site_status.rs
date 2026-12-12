//! SS1: the game server's status reporter, a port of XeniaDestiny/server/handlers/site_status_x360.py (PLAN_STATUS S1; the contract is
//! XeniaDestiny/website/PLAN_STATUS.md "Contract v1", the site's verifier website/src/lib/serverStatus.ts). Every `every_s` seconds ONE
//! background task builds a snapshot (who is online and where; the clocks the server runs with), signs it and POSTs it to the site:
//!
//! ```text
//! POST <url>   Content-Type: application/json   body <= 16 KB
//! X-Frontier-Status: t=<unix int>,v1=<hex HMAC-SHA256(key, "<t>." + body)>      key = the key file's text, stripped
//! ```
//!
//! On when the composition lists the handler and names the setting (server/layers/site_status.txt; prod: tools/aws/xdr_aws.sh):
//!
//! ```text
//! bap-gateway.xdr_handlers+=["site_status_x360.py"]
//! bap-gateway.xdr_site_status={"url": "...", "key_file": "...", "every_s": 20, "world": "..."}
//! ```
//!
//! The Python's DEFAULTS: {"url": None, "key_file": None, "every_s": 20, "online_s": 40, "timeout_s": 5, "world": "default", "on": True}.
//! `"on": false` or no setting = off: no task. Without a url or a readable key file it logs once (`why`) and posts nothing; the key file
//! is re-read at every post (a rotated key is picked up). The settings are re-read from the live settings at every post (the Python's
//! re-install); a setting first added by a rules reload after the start needs a restart (the task is spawned at the start only).
//!
//! Players (what differs from the Python, NOTES_SS1 SS1-2): the Python recorded a character as online when its gateway (WorldServer)
//! engine's `tick_interval` ran within `online_s` (40 s) and placed it by the scenario of its freshest activity-host link that ticked
//! within `online_s`. The Rust server has no per-link tick (ARCHITECTURE 1.2), so the same facts are read from the owners of the live
//! state, with no hook on a link or an instance:
//!   - online = the XUIDs with a signed-in BAP link in the shell's Directory (the source sandbox_control's `online` reads), each counted
//!     by a character: the character of its activity-host membership, else its account's current character (the newest selected_t,
//!     frontier_world::session::current_character). A XUID with no account or no character is not counted (the Python: a gateway
//!     connection with no character). A closed link leaves the Directory at once (the Python dropped it after online_s).
//!   - place = the scenario of the instance the character is a live member of (frontier-host Registry::member_scenarios: live members,
//!     stopped links left out, the instance's scenario name = ah_scenario, how = "unknown" -> other), several = the newest link (the
//!     Python's freshest host link); none = orbit. PLACE_ROWS maps the name.
//!
//! `online_s` is read and logged for the line's shape but unused.
//!
//! Clocks (the Python's rules and sources): cave = xdr_cosmo_cave when xdr_cosmo.features has "cave" (PF8: always open with the stream);
//! night = xdr_cosmo.day_cycle when features has "day_cycle" (frontier_features::daycycle's curve) inside ghost_light_sets.json's
//! night_window; weekly_reset = Tuesday 17:00 UTC (frontier_features::cosmo::weekly_reset); ironbanner = xdr_p8.ironbanner over
//! fr5_crucible_x360's IB_DEFAULTS (forced = force or force_file exists; active = forced or week mod every == phase).
//!
//! HTTP: `curl` (on the prod box, Ubuntu 24.04) in a blocking-pool thread, body on stdin, no proxy (the Python's opener had none),
//! `-m timeout_s`; the reporter's own task waits for it, nothing else does. Log lines (server.jsonl, event "handler", conn "status",
//! note "site_status"): `installed` once, `posted` at the 1st and every 30th success with `players`, `error` + `fails` at most once a
//! minute, `why` once per cause (no url / no key).

use std::collections::BTreeSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use frontier_features::daycycle::DayCycle;
use frontier_features::json as js;
use frontier_features::{cosmo, crucible};
use serde_json::{json, Map, Value as J};

pub const NOTE: &str = "site_status";
pub const CONN: &str = "status";
pub const HANDLER: &str = "site_status_x360.py";
/// the site refuses a body over 16 KB (contract v1)
pub const MAX_BODY: usize = 16 * 1024;
pub const PLACES: [&str; 6] = ["orbit", "tower", "cosmodrome", "venus", "crucible", "other"];
/// site_status_x360 PLACE_ROWS: the scenario names by prefix (the base name: the part before "@" / "#")
pub const PLACE_ROWS: [(&str, &str); 7] = [
    ("city_tower", "tower"),
    ("venus_patrols", "venus"),
    ("venus_raid", "venus"),
    ("pvp_", "crucible"),
    ("act_cosmo_", "cosmodrome"),
    ("cosmo_patrols_", "cosmodrome"),
    ("cosmo_portal_", "cosmodrome"),
];
pub const WEEK_S: i64 = 7 * 86_400;
/// ghost_light_sets.json night_window when the file has none
pub const NIGHT_WINDOW_DEFAULT: [f64; 2] = [0.88, 0.08];
/// the night window's file under the content root (destiny_re/): XeniaDestiny/server/ghost_light_sets.json (ghost.rs's default)
pub const SETS_FILE: &str = "../XeniaDestiny/server/ghost_light_sets.json";
const HINT: &str = "server-rs/crates/frontier-server/src/site_status.rs (SS1, the port of XeniaDestiny/server/handlers/site_status_x360.py; PLAN_STATUS.md): the signed status push to the site";

/// `_config`: the merged xdr_site_status (None = off).
#[derive(Debug, Clone, PartialEq)]
pub struct StatusCfg {
    pub url: Option<String>,
    pub key_file: Option<String>,
    pub every_s: f64,
    pub online_s: f64,
    pub timeout_s: f64,
    pub world: String,
}

impl StatusCfg {
    /// The handler is composed (xdr_handlers) and xdr_site_status is an object without `"on": false`.
    pub fn from_settings(bap: &Map<String, J>) -> Option<StatusCfg> {
        if !frontier_host::share::handler_listed(bap, HANDLER) {
            return None;
        }
        let raw = bap.get("xdr_site_status")?.as_object()?;
        if raw.get("on") == Some(&J::Bool(false)) {
            return None;
        }
        let text = |k: &str| match raw.get(k) {
            None | Some(J::Null) => None,
            Some(J::String(s)) => Some(s.clone()),
            Some(v) => Some(v.to_string()),
        };
        let num = |k: &str, d: f64| raw.get(k).and_then(js::float).unwrap_or(d);
        Some(StatusCfg {
            url: text("url"),
            key_file: text("key_file"),
            every_s: num("every_s", 20.0),
            online_s: num("online_s", 40.0),
            timeout_s: num("timeout_s", 5.0),
            world: text("world").unwrap_or_else(|| "default".into()),
        })
    }
}

// ---- places and players ---------------------------------------------------------------------------------------------------------

/// `place_of`: the place of a scenario name, `other` for anything else.
pub fn place_of(name: Option<&str>) -> &'static str {
    let Some(name) = name.filter(|n| !n.is_empty()) else {
        return "other";
    };
    let base = name
        .split('@')
        .next()
        .unwrap_or("")
        .split('#')
        .next()
        .unwrap_or("");
    PLACE_ROWS
        .iter()
        .find(|(prefix, _)| base.starts_with(prefix))
        .map_or("other", |(_, place)| place)
}

/// `_place_of_link`: a launch whose scenario is unknown counts as other; otherwise the scenario's name decides.
pub fn place_of_link(how: Option<&str>, scenario: &str) -> &'static str {
    if how == Some("unknown") {
        return "other";
    }
    place_of(Some(scenario))
}

/// A player with a signed-in link (the Directory) and what its account says.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Online {
    pub xuid: String,
    pub account_id: Option<i64>,
    /// the account's current character (None: no account, no character)
    pub character_id: Option<i64>,
}

/// A live activity-host member with the place of its instance's scenario.
#[derive(Debug, Clone, PartialEq)]
pub struct Hosted {
    /// the member's link id (newer links have higher ids)
    pub link: u64,
    pub xuid: Option<String>,
    pub account_id: Option<i64>,
    pub character_id: Option<i64>,
    pub place: &'static str,
}

/// players {total, places}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Players {
    pub total: usize,
    pub places: [usize; 6],
}

impl Players {
    pub fn get(&self, place: &str) -> usize {
        PLACES
            .iter()
            .position(|p| *p == place)
            .map_or(0, |i| self.places[i])
    }
    pub fn to_json(&self) -> J {
        let places: Map<String, J> = PLACES
            .iter()
            .zip(self.places)
            .map(|(p, n)| ((*p).to_string(), J::from(n)))
            .collect();
        json!({"total": self.total, "places": places})
    }
}

/// `snapshot`'s players: each online player once per character (the character of its newest live host link with a character, else
/// its account's current one; none = not counted), placed by that host link's scenario, else orbit. `places` sums to `total`.
pub fn count_players(online: &[Online], hosted: &[Hosted]) -> Players {
    let mut seen = BTreeSet::new();
    let mut out = Players::default();
    for o in online {
        let best = hosted
            .iter()
            .filter(|h| h.character_id.is_some())
            .filter(|h| {
                (o.account_id.is_some() && h.account_id == o.account_id)
                    || h.xuid
                        .as_deref()
                        .is_some_and(|x| x.eq_ignore_ascii_case(&o.xuid))
            })
            .max_by_key(|h| h.link);
        let Some(cid) = best.and_then(|h| h.character_id).or(o.character_id) else {
            continue;
        };
        if !seen.insert(cid) {
            continue;
        }
        let place = best.map_or("orbit", |h| h.place);
        out.total += 1;
        let i = PLACES
            .iter()
            .position(|p| *p == place)
            .unwrap_or(PLACES.len() - 1);
        out.places[i] += 1;
    }
    out
}

// ---- the clocks -----------------------------------------------------------------------------------------------------------------

/// `weekly_reset`: the unix time of the last Tuesday 17:00 UTC at or before `now` (tower_x360.weekly_reset)
pub fn weekly_reset(now: f64) -> i64 {
    cosmo::weekly_reset(now.floor() as i64)
}

/// `ironbanner_block`: the contract's `ironbanner` for `ib` (merged over IB_DEFAULTS); `exists` answers for the force file.
pub fn ironbanner_block(ib: &Map<String, J>, now: f64, exists: &dyn Fn(&str) -> bool) -> J {
    let get = |k: &str| ib.get(k).filter(|v| !v.is_null());
    let ff = get("force_file")
        .and_then(J::as_str)
        .filter(|s| !s.is_empty());
    let forced = js::truthy(get("force")) || ff.is_some_and(exists);
    let every = get("every").and_then(js::int).unwrap_or(4);
    let phase = get("phase").and_then(js::int).unwrap_or(0);
    let epoch = get("epoch")
        .and_then(J::as_str)
        .unwrap_or("2026-10-06T17:00:00Z");
    let active =
        forced || (every > 0 && crucible::week_number(now, epoch).rem_euclid(every) == phase);
    json!({"epoch": crucible::parse_utc(epoch).unwrap_or(0.0) as i64, "every": every, "phase": phase,
           "forced": forced, "active": active})
}

/// `_phase_of`: the phase at which the unwrapped time of day first reaches v (curve sorted, time of day non-decreasing)
fn phase_of(curve: &[(f64, f64)], v: f64) -> f64 {
    if v <= curve[0].1 {
        return curve[0].0;
    }
    for w in curve.windows(2) {
        let ((p0, t0), (p1, t1)) = (w[0], w[1]);
        if t0 <= v && v <= t1 {
            return if t1 == t0 {
                p0
            } else {
                p0 + (v - t0) * (p1 - p0) / (t1 - t0)
            };
        }
    }
    curve[curve.len() - 1].0
}

/// `night_block`: the phase interval where the time of day (mod 1) is inside the night window; from_phase > to_phase = it wraps the
/// cycle's start. The curve comes validated from frontier_features::daycycle (0 -> 1, rising by exactly 1).
pub fn night_block(dc: &DayCycle, window: [f64; 2]) -> Result<J, String> {
    let curve = &dc.curve;
    let (w0, mut w1) = (window[0], window[1]);
    if w1 < w0 {
        w1 += 1.0; // the window wraps midnight
    }
    let t0 = curve[0].1;
    let mut pieces: Vec<(f64, f64)> = Vec::new();
    for k in [-1.0, 0.0, 1.0] {
        let (lo, hi) = ((w0 + k).max(t0), (w1 + k).min(t0 + 1.0));
        if hi - lo > 1e-9 {
            pieces.push((phase_of(curve, lo), phase_of(curve, hi)));
        }
    }
    if pieces.is_empty() {
        return Err("the night window is not inside the day curve".into());
    }
    pieces.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let last = pieces[pieces.len() - 1];
    let (frm, to) = if pieces.len() == 2 && pieces[0].0 <= 1e-9 && last.1 >= 1.0 - 1e-9 {
        (last.0, pieces[0].1) // the night is already on at phase 0: it runs from the late piece across the start
    } else {
        (pieces[0].0, last.1)
    };
    Ok(
        json!({"period_s": dc.period_s, "from_phase": crucible::py_round(frm, 6), "to_phase": crucible::py_round(to, 6)}),
    )
}

/// The static part of the clocks (`clocks_from_settings`): cave, night, the Iron Banner settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Clocks {
    pub cave: J,
    pub night: J,
    pub ironbanner: Option<Map<String, J>>,
}

impl Default for Clocks {
    fn default() -> Clocks {
        Clocks {
            cave: J::Null,
            night: J::Null,
            ironbanner: None,
        }
    }
}

/// `clocks_from_settings` over the bap settings and the parsed ghost_light_sets.json (None = missing / unreadable: the default window).
pub fn clocks_from_settings(bap: &Map<String, J>, sets: Option<&J>) -> Result<Clocks, String> {
    let mut out = Clocks::default();
    let xc = bap.get("xdr_cosmo").and_then(J::as_object);
    let feats: BTreeSet<&str> = xc
        .and_then(|c| c.get("features"))
        .and_then(J::as_array)
        .into_iter()
        .flatten()
        .filter_map(J::as_str)
        .collect();
    if let Some(cave) = bap
        .get("xdr_cosmo_cave")
        .and_then(J::as_object)
        .filter(|_| feats.contains("cave"))
    {
        let or = |k: &str, d: i64| cave.get(k).cloned().unwrap_or(J::from(d));
        out.cave = json!({"period_s": or("period_s", 3600), "window_s": or("window_s", 600), "phase_s": or("phase_s", 0)});
        if let Some(stream) = bap.get("xdr_cosmo_cave_stream").and_then(J::as_object) {
            if js::truthy(stream.get("enabled")) {
                // PF8: the constant stream never closes: an always-open clock (window = period) plus a flag
                let p = stream
                    .get("period_s")
                    .filter(|v| js::truthy(Some(v)))
                    .and_then(js::float)
                    .unwrap_or(1800.0);
                let period = (p.trunc() as i64).max(60);
                out.cave =
                    json!({"period_s": period, "window_s": period, "phase_s": 0, "stream": true});
            }
        }
    }
    let window = sets
        .and_then(|d| d.get("night_window"))
        .and_then(J::as_array)
        .filter(|w| w.len() == 2)
        .and_then(|w| Some([js::float(&w[0])?, js::float(&w[1])?]))
        .unwrap_or(NIGHT_WINDOW_DEFAULT);
    if feats.contains("day_cycle") {
        // "cosmo_patrols_1" = a Cosmodrome scenario: the cycle of xdr_cosmo.day_cycle itself (no per-scenario override)
        if let Some(dc) = DayCycle::from_settings(bap, "cosmo_patrols_1")? {
            out.night = night_block(&dc, window)?;
        }
    }
    if let Some(ib) = bap
        .get("xdr_p8")
        .and_then(J::as_object)
        .and_then(|p| p.get("ironbanner"))
    {
        if !ib.is_null() && *ib != J::Bool(false) {
            out.ironbanner = Some(ib.as_object().cloned().unwrap_or_default());
        }
    }
    Ok(out)
}

/// `snapshot`: the contract body (v1) at `now`.
pub fn snapshot(
    now: f64,
    started_at: f64,
    world: &str,
    players: &Players,
    clocks: &Clocks,
    exists: &dyn Fn(&str) -> bool,
) -> J {
    let ib = clocks
        .ironbanner
        .as_ref()
        .map_or(J::Null, |ib| ironbanner_block(ib, now, exists));
    json!({
        "v": 1,
        "server_time": crucible::py_round(now, 3),
        "started_at": started_at,
        "world": world,
        "players": players.to_json(),
        "clocks": {
            "cave": clocks.cave,
            "night": clocks.night,
            "weekly_reset": {"last": weekly_reset(now), "period_s": WEEK_S},
            "ironbanner": ib,
        },
    })
}

// ---- signing and posting --------------------------------------------------------------------------------------------------------

/// hex HMAC-SHA256(key, "<t>." + body)
pub fn signature(key: &str, t: i64, body: &[u8]) -> String {
    let prefix = format!("{t}.");
    let mac =
        frontier_connect::bap::crypto::hmac_sha256(key.as_bytes(), &[prefix.as_bytes(), body]);
    mac.iter().map(|b| format!("{b:02x}")).collect()
}

/// The X-Frontier-Status header's value: `t=<t>,v1=<hex>`
pub fn header(key: &str, t: i64, body: &[u8]) -> String {
    format!("t={t},v1={}", signature(key, t, body))
}

/// `_read_key`: the key file's text, stripped; None when there is no readable, non-empty key.
pub fn read_key(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let t = text.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// `_resolve`: a /rpcs3/XeniaDestiny/... path (the container's name for the checkout) maps beside destiny_re when /rpcs3/XeniaDestiny
/// is not there; any other path is used as it is.
pub fn resolve(bap: &Map<String, J>, p: &str) -> PathBuf {
    if p.starts_with("/rpcs3/XeniaDestiny/") && !Path::new("/rpcs3/XeniaDestiny").is_dir() {
        return crate::rpcs3_path(bap, p);
    }
    PathBuf::from(p)
}

/// One POST with curl: Ok(HTTP code) on a 2xx, Err(why) otherwise (curl missing, a refused connection, a timeout, a non-2xx code).
/// Runs on the blocking pool; the caller (the reporter's own task) waits for it.
pub async fn post_curl(
    url: &str,
    header_value: &str,
    body: Vec<u8>,
    timeout_s: f64,
) -> Result<u16, String> {
    let (url, hv) = (url.to_string(), header_value.to_string());
    let timeout = format!("{:.3}", timeout_s.clamp(0.5, 120.0));
    let run = move || -> Result<u16, String> {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = Command::new("curl")
            .args([
                "-sS",
                "-o",
                "/dev/null",
                "-w",
                "%{http_code}",
                "-m",
                &timeout,
                "--noproxy",
                "*",
                "-X",
                "POST",
            ])
            .args(["-H", "Content-Type: application/json", "-H"])
            .arg(format!("X-Frontier-Status: {hv}"))
            .args(["--data-binary", "@-", "--url", &url])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("curl: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            // a write error (curl gone early) shows in its exit status below
            let _ = stdin.write_all(&body);
        }
        let out = child.wait_with_output().map_err(|e| format!("curl: {e}"))?;
        let code: u16 = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .unwrap_or(0);
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!(
                "curl exit {}: {err}",
                out.status.code().unwrap_or(-1)
            ));
        }
        if (200..300).contains(&code) {
            Ok(code)
        } else {
            Err(format!("HTTP {code}"))
        }
    };
    tokio::task::spawn_blocking(run)
        .await
        .map_err(|e| format!("curl task: {e}"))?
}

// ---- the reporter ---------------------------------------------------------------------------------------------------------------

pub type PresenceFn = Box<dyn Fn() -> Pin<Box<dyn Future<Output = Players> + Send>> + Send + Sync>;
pub type SettingsFn = Box<dyn FnMut() -> Arc<Map<String, J>> + Send>;
pub type LogFn = Box<dyn Fn(frontier_shell::log::Fields) + Send + Sync>;

fn unix_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// The reporter's state (the Python's `_state()`): one owner, the reporter task.
pub struct Reporter {
    settings: SettingsFn,
    presence: PresenceFn,
    log: LogFn,
    pub started_at: f64,
    pub posted: u64,
    pub fails: u64,
    noted: BTreeSet<&'static str>,
    last_fail_log: Option<f64>,
    last_err_log: Option<f64>,
    /// the clocks of the settings they were read from (re-read when the settings change: a re-install)
    clocks: Option<(Arc<Map<String, J>>, Clocks)>,
}

impl Reporter {
    /// `install`: None when off; else the reporter, and its `installed` line.
    pub fn install(mut settings: SettingsFn, presence: PresenceFn, log: LogFn) -> Option<Reporter> {
        let bap = settings();
        let cfg = StatusCfg::from_settings(&bap)?;
        let fields = frontier_shell::fields![
            ("installed", true),
            ("url", cfg.url.clone()),
            ("every_s", cfg.every_s),
            ("online_s", cfg.online_s),
            ("world", cfg.world.clone()),
            ("poster", "curl"),
            ("hint", HINT)
        ];
        log(fields);
        Some(Reporter {
            settings,
            presence,
            log,
            started_at: crucible::py_round(unix_now(), 3),
            posted: 0,
            fails: 0,
            noted: BTreeSet::new(),
            last_fail_log: None,
            last_err_log: None,
            clocks: None,
        })
    }

    fn note_once(&mut self, why: &'static str) {
        if self.noted.insert(why) {
            (self.log)(frontier_shell::fields![("why", why)]);
        }
    }

    fn error(&mut self, msg: String) {
        let now = unix_now();
        if self.last_err_log.is_none_or(|t| now - t >= 60.0) {
            self.last_err_log = Some(now);
            (self.log)(frontier_shell::fields![("error", msg)]);
        }
    }

    fn failure(&mut self, msg: String) {
        self.fails += 1;
        let now = unix_now();
        if self.last_fail_log.is_none_or(|t| now - t >= 60.0) {
            self.last_fail_log = Some(now);
            (self.log)(frontier_shell::fields![
                ("error", msg),
                ("fails", self.fails)
            ]);
        }
    }

    fn success(&mut self, total: usize) {
        self.noted.clear();
        self.posted += 1;
        if self.posted == 1 || self.posted % 30 == 0 {
            (self.log)(frontier_shell::fields![
                ("posted", self.posted),
                ("players", total)
            ]);
        }
    }

    fn clocks_for(&mut self, bap: &Arc<Map<String, J>>) -> Clocks {
        if let Some((b, c)) = &self.clocks {
            if Arc::ptr_eq(b, bap) {
                return c.clone();
            }
        }
        let path = frontier_host::content_root(bap).join(SETS_FILE);
        let sets = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<J>(&b).ok());
        let clocks = match clocks_from_settings(bap, sets.as_ref()) {
            Ok(c) => c,
            Err(e) => {
                // the Python: the server runs without the clocks until the next install
                self.error(format!("clocks: {e}"));
                Clocks::default()
            }
        };
        self.clocks = Some((bap.clone(), clocks.clone()));
        clocks
    }

    /// The seconds to wait before the next post (`_loop`): the current every_s, at least 0.05.
    pub fn every(&mut self) -> Duration {
        let bap = (self.settings)();
        let s = StatusCfg::from_settings(&bap).map_or(20.0, |c| c.every_s);
        Duration::from_secs_f64(if s.is_finite() { s.max(0.05) } else { 20.0 })
    }

    /// `post_once`: one signed POST of the snapshot. Some(true) on a 2xx, Some(false) on a failure or a missing url / key, None when
    /// off. Never panics on input.
    pub async fn post_once(&mut self) -> Option<bool> {
        let bap = (self.settings)();
        let cfg = StatusCfg::from_settings(&bap)?;
        let clocks = self.clocks_for(&bap);
        let Some(url) = cfg.url.clone().filter(|u| !u.is_empty()) else {
            self.note_once("no url: nothing is posted");
            return Some(false);
        };
        let key = cfg
            .key_file
            .as_deref()
            .filter(|k| !k.is_empty())
            .and_then(|k| read_key(&resolve(&bap, k)));
        let Some(key) = key else {
            self.note_once("no readable key file: nothing is posted");
            return Some(false);
        };
        let players = (self.presence)().await;
        let now = unix_now();
        let exists = |p: &str| resolve(&bap, p).exists();
        let body = snapshot(now, self.started_at, &cfg.world, &players, &clocks, &exists);
        let data = match serde_json::to_vec(&body) {
            Ok(d) => d,
            Err(e) => {
                self.failure(format!("body: {e}"));
                return Some(false);
            }
        };
        if data.len() > MAX_BODY {
            self.failure(format!("body of {} bytes is over 16 KB", data.len()));
            return Some(false);
        }
        let hv = header(&key, now.floor() as i64, &data);
        match post_curl(&url, &hv, data, cfg.timeout_s).await {
            Ok(_) => {
                self.success(players.total);
                Some(true)
            }
            Err(msg) => {
                self.failure(msg);
                Some(false)
            }
        }
    }

    /// `_loop`: wait every_s, post, forever (on the caller's runtime; the curl itself on the blocking pool).
    pub fn spawn(mut self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            loop {
                let every = self.every();
                tokio::time::sleep(every).await;
                let _ = self.post_once().await;
            }
        })
    }
}

/// The server's players (see the module doc): the Directory's signed-in XUIDs, the WorldServer's accounts, the activity host's live
/// members with their instances' scenarios.
pub async fn server_players(
    directory: frontier_shell::directory::Directory,
    world: Arc<frontier_world::World>,
    host: Option<Arc<frontier_host::HostService>>,
) -> Players {
    use frontier_world::AccountsRead;
    let xuids: Vec<String> = directory
        .query(|s| s.players.keys().map(|k| k.to_string()).collect())
        .await
        .unwrap_or_default();
    let online: Vec<Online> = xuids
        .into_iter()
        .map(|x| {
            let acc =
                frontier_host::service::xuid_platform_id(&x, 36).and_then(|p| world.book.peek(&p));
            Online {
                account_id: acc.as_ref().map(|a| a.account_id as i64),
                character_id: acc
                    .as_ref()
                    .and_then(|a| frontier_world::session::current_character(a))
                    .and_then(|c| c.get("id"))
                    .and_then(J::as_i64),
                xuid: x,
            }
        })
        .collect();
    let hosted: Vec<Hosted> = host
        .map(|h| h.registry.member_scenarios())
        .unwrap_or_default()
        .into_iter()
        .map(|(m, how, name)| Hosted {
            link: m.link.0,
            xuid: m.xuid,
            account_id: m.account_id,
            character_id: m.character_id,
            place: place_of_link(how, &name),
        })
        .collect();
    count_players(&online, &hosted)
}

/// frontier-server's wiring: the reporter over this server's live settings, Directory, accounts and activity host; spawned on the
/// current runtime. None (nothing spawned, no line) when the composition does not turn it on.
pub fn install(
    ctx: &frontier_shell::ServiceCtx,
    world: Arc<frontier_world::World>,
    host: Option<Arc<frontier_host::HostService>>,
) -> Option<tokio::task::JoinHandle<()>> {
    let rx = ctx.settings_rx.clone();
    type Cached = (Arc<frontier_shell::config::Settings>, Arc<Map<String, J>>);
    let mut last: Option<Cached> = None;
    let settings: SettingsFn = Box::new(move || {
        let cur = rx.borrow().clone();
        if let Some((s, m)) = &last {
            if Arc::ptr_eq(s, &cur) {
                return m.clone();
            }
        }
        let m = Arc::new(cur.bap().map().cloned().unwrap_or_default());
        last = Some((cur, m.clone()));
        m
    });
    let dir = ctx.directory.clone();
    let presence: PresenceFn = Box::new(move || {
        let (d, w, h) = (dir.clone(), world.clone(), host.clone());
        Box::pin(server_players(d, w, h))
    });
    let logger = ctx.log.clone();
    let log: LogFn = Box::new(move |f| logger.note(CONN, NOTE, f));
    Reporter::install(settings, presence, log).map(Reporter::spawn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_names() {
        let got: Vec<&str> = [
            Some("city_tower_default1"),
            Some("venus_raid_1"),
            Some("venus_patrols_1"),
            Some("pvp_factory"),
            Some("cosmo_portal_1"),
            Some("act_cosmo_m2_dome_c@cosmo"),
            Some("cosmo_patrols_1#cosmo"),
            Some("something_else"),
            None,
        ]
        .into_iter()
        .map(place_of)
        .collect();
        assert_eq!(
            got,
            [
                "tower",
                "venus",
                "venus",
                "crucible",
                "cosmodrome",
                "cosmodrome",
                "cosmodrome",
                "other",
                "other"
            ]
        );
        assert_eq!(place_of_link(Some("rule"), "venus_raid_1"), "venus");
        assert_eq!(place_of_link(None, "venus_raid_1"), "venus");
        assert_eq!(place_of_link(Some("unknown"), "venus_raid_1"), "other");
    }
}
