//! SS1: site_status.rs (the port of XeniaDestiny/server/handlers/site_status_x360.py) against the vectors of
//! XeniaDestiny/server/tests/test_site_status_x360.py and the site's contract (website/PLAN_STATUS.md "Contract v1",
//! website/src/lib/serverStatus.ts verify / parseSnapshot). The clocks come from the real layer lines (cosmodrome.txt, crucible.txt);
//! the posts go to a local listener on 127.0.0.1 and to a dead port, through curl. No other network.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use frontier_features::daycycle::DayCycle;
use frontier_server::site_status::*;
use serde_json::{json, Map, Value as J};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn xd() -> PathBuf {
    // crates/frontier-server -> server-rs -> XeniaDestiny
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// the settings a layer file sets: `bap-gateway.<key>=<JSON>` lines (the `+=` merges are not needed here; the test's layer_settings)
fn layer(name: &str) -> Map<String, J> {
    let text = std::fs::read_to_string(xd().join("server/layers").join(name)).unwrap();
    let mut out = Map::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("bap-gateway.") else {
            continue;
        };
        let Some((key, value)) = rest.split_once('=') else {
            continue;
        };
        if key.ends_with('+') || !value.trim_start().starts_with(['{', '[']) {
            continue;
        }
        out.insert(key.to_string(), serde_json::from_str(value).unwrap());
    }
    out
}

fn real_clock_settings() -> Map<String, J> {
    let mut s = layer("cosmodrome.txt");
    s.extend(layer("crucible.txt"));
    s
}

fn sets() -> J {
    serde_json::from_slice(&std::fs::read(xd().join("server/ghost_light_sets.json")).unwrap())
        .unwrap()
}

fn no_file(_: &str) -> bool {
    false
}

// ---- players --------------------------------------------------------------------------------------------------------------------

fn on(xuid: &str, account: i64, character: Option<i64>) -> Online {
    Online {
        xuid: xuid.into(),
        account_id: Some(account),
        character_id: character,
    }
}

fn host(
    link: u64,
    account: i64,
    character: Option<i64>,
    how: Option<&str>,
    scenario: &str,
) -> Hosted {
    Hosted {
        link,
        xuid: Some(format!("0009F100000000{account:02X}")),
        account_id: Some(account),
        character_id: character,
        place: place_of_link(how, scenario),
    }
}

#[test]
fn players_and_places() {
    // the Python test's seven characters (101..107): 101 Cosmodrome, 102 two host links (the Tower, then the newer act_cosmo_m0
    // link: the freshest wins), 103 the Vault, 104 the Crucible, 105 orbit, 106 an unknown scenario, 107 orbit; a host link with
    // no character yet counts for nobody
    let online: Vec<Online> = (1..=7)
        .map(|i| on(&format!("0009F100000000{i:02X}"), i, Some(100 + i)))
        .collect();
    let hosted = vec![
        host(10, 1, Some(101), Some("directory"), "act_cosmo_m2_dome_c"),
        host(11, 2, Some(102), Some("directory"), "city_tower_default1"),
        host(12, 3, Some(103), Some("directory"), "venus_raid_1"),
        host(13, 4, Some(104), Some("rule"), "pvp_factory"),
        host(14, 6, Some(106), Some("directory"), "some_unknown_scenario"),
        host(15, 7, None, Some("directory"), "pvp_factory"),
        host(16, 2, Some(102), Some("directory"), "act_cosmo_m0_highway"),
    ];
    let p = count_players(&online, &hosted);
    assert_eq!(p.total, 7);
    assert_eq!(p.places.iter().sum::<usize>(), p.total);
    let want = [
        ("orbit", 2),
        ("tower", 0),
        ("cosmodrome", 2),
        ("venus", 1),
        ("crucible", 1),
        ("other", 1),
    ];
    for (place, n) in want {
        assert_eq!(p.get(place), n, "{place}: {p:?}");
    }
    assert_eq!(
        p.to_json(),
        json!({"total": 7, "places": {"orbit": 2, "tower": 0, "cosmodrome": 2, "venus": 1, "crucible": 1, "other": 1}})
    );

    // a player who leaves (its link closed: out of the Directory) drops out; the places still sum
    let p = count_players(&online[1..], &hosted);
    assert_eq!((p.total, p.get("cosmodrome")), (6, 1));
    assert_eq!(p.places.iter().sum::<usize>(), p.total);

    // no account / no character: not counted; the same character on two XUIDs once; a member found by its XUID alone
    let odd = vec![
        Online {
            xuid: "0009F10000000099".into(),
            account_id: None,
            character_id: None,
        },
        on("0009F10000000020", 20, None),
        on("0009F10000000021", 21, Some(500)),
        on("0009F10000000022", 22, Some(500)),
        Online {
            xuid: "0009f10000000030".into(),
            account_id: None,
            character_id: None,
        },
    ];
    let hosted = vec![Hosted {
        link: 3,
        xuid: Some("0009F10000000030".into()),
        account_id: None,
        character_id: Some(700),
        place: place_of_link(Some("unknown"), "venus_raid_1"),
    }];
    let p = count_players(&odd, &hosted);
    assert_eq!(
        (p.total, p.get("orbit"), p.get("other")),
        (2, 1, 1),
        "{p:?}"
    );
}

// ---- the clocks -----------------------------------------------------------------------------------------------------------------

#[test]
fn clocks_from_the_real_layers() {
    let s = real_clock_settings();
    assert!(
        s.contains_key("xdr_cosmo") && s.contains_key("xdr_cosmo_cave") && s.contains_key("xdr_p8")
    );
    let c = clocks_from_settings(&s, Some(&sets())).unwrap();
    assert_eq!(
        c.cave,
        json!({"period_s": 3600, "window_s": 600, "phase_s": 0})
    );
    assert_eq!(
        c.night,
        json!({"period_s": 2400.0, "from_phase": 0.0, "to_phase": 0.2})
    );

    // Friday 2026-10-16 16:00:00 UTC
    let p = Players::default();
    let body = snapshot(1792166400.0, 1792160000.0, "test", &p, &c, &no_file);
    let clocks = &body["clocks"];
    assert_eq!(
        clocks["weekly_reset"],
        json!({"last": 1791910800i64, "period_s": 604800})
    );
    assert_eq!(
        clocks["ironbanner"],
        json!({"epoch": 1791306000i64, "every": 4, "phase": 2, "forced": false, "active": false})
    );
    let wk2 = snapshot(
        1791306000.0 + 2.0 * 604800.0 + 5.0,
        0.0,
        "test",
        &p,
        &c,
        &no_file,
    );
    assert_eq!(
        wk2["clocks"]["ironbanner"]["active"],
        json!(true),
        "week 2 = phase 2 of every 4"
    );

    // features without cave / day_cycle; the PF8 stream; no ironbanner
    let without = |f: &str| {
        let mut t = s.clone();
        let feats: Vec<J> = s["xdr_cosmo"]["features"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| *x != f)
            .cloned()
            .collect();
        t["xdr_cosmo"]["features"] = J::from(feats);
        t
    };
    assert_eq!(
        clocks_from_settings(&without("cave"), None).unwrap().cave,
        J::Null
    );
    assert_eq!(
        clocks_from_settings(&without("day_cycle"), None)
            .unwrap()
            .night,
        J::Null
    );
    assert_eq!(s["xdr_cosmo_cave_stream"]["enabled"], json!(false));
    let mut stream = s.clone();
    stream["xdr_cosmo_cave_stream"]["enabled"] = json!(true);
    assert_eq!(
        clocks_from_settings(&stream, None).unwrap().cave,
        json!({"period_s": 1800, "window_s": 1800, "phase_s": 0, "stream": true})
    );
    let mut noib = s.clone();
    noib.insert("xdr_p8".into(), json!({"events": true}));
    assert_eq!(clocks_from_settings(&noib, None).unwrap().ironbanner, None);
    let off = clocks_from_settings(&noib, None).unwrap();
    assert_eq!(
        snapshot(1792166400.0, 0.0, "t", &p, &off, &no_file)["clocks"]["ironbanner"],
        J::Null
    );
    // a bad curve is an error (the Python's ValueError: the reporter then runs without the clocks)
    let mut bad = s.clone();
    bad["xdr_cosmo"]["day_cycle"]["curve"] = json!([[0.0, 0.0], [1.0, 0.5]]);
    assert!(clocks_from_settings(&bad, None).is_err());
}

#[test]
fn weekly_reset_tuesday_1700() {
    // site_status_x360.weekly_reset at these instants (python3, the handler's own function)
    for (now, want) in [
        (1792166400.0, 1791910800),
        (1791910740.0, 1791306000),
        (1791910800.0, 1791910800),
        (1791910800.5, 1791910800),
        (1792515605.0, 1792515600),
        (1700000000.0, 1699981200),
    ] {
        assert_eq!(weekly_reset(now), want, "{now}");
    }
}

#[test]
fn ironbanner_vectors() {
    let ib = |v: J| v.as_object().cloned().unwrap();
    // (now, the layer's {every 4, phase 2} active, IB_DEFAULTS {every 4, phase 0} active): ironbanner_block in python3
    for (now, layer_active, default_active) in [
        (1792166400.0, false, false),
        (1791910740.0, false, true),
        (1791910800.0, false, false),
        (1792515605.0, true, false),
        (1700000000.0, false, false),
    ] {
        let a = ironbanner_block(
            &ib(json!({"every": 4, "phase": 2, "playlists": [46, 47]})),
            now,
            &no_file,
        );
        assert_eq!(
            a,
            json!({"epoch": 1791306000i64, "every": 4, "phase": 2, "forced": false, "active": layer_active})
        );
        let d = ironbanner_block(&Map::new(), now, &no_file);
        assert_eq!(
            d,
            json!({"epoch": 1791306000i64, "every": 4, "phase": 0, "forced": false, "active": default_active})
        );
    }
    // forced: force, or the force file exists
    let f = ironbanner_block(
        &ib(json!({"force": true, "phase": 2})),
        1792166400.0,
        &no_file,
    );
    assert_eq!(
        (f["forced"].clone(), f["active"].clone()),
        (json!(true), json!(true))
    );
    let named = ib(json!({"force_file": "/x/ib_force", "phase": 2}));
    assert_eq!(
        ironbanner_block(&named, 1792166400.0, &no_file)["forced"],
        json!(false)
    );
    let there = |p: &str| p == "/x/ib_force";
    let g = ironbanner_block(&named, 1792166400.0, &there);
    assert_eq!(
        (g["forced"].clone(), g["active"].clone()),
        (json!(true), json!(true))
    );
    // every 0: only a forced week is active
    assert_eq!(
        ironbanner_block(&ib(json!({"every": 0})), 1791910740.0, &no_file)["active"],
        json!(false)
    );
}

#[test]
fn night_window_vectors() {
    // [day_cycle, window, site_status_x360.night_block(day_cycle, window)] from python3 (the handler's own function)
    let cases = [
        (
            json!({"curve": [[0.0, 0.88], [0.2, 1.08], [0.3, 1.18], [0.9, 1.78], [1.0, 1.88]], "period_s": 2400.0}),
            [0.88, 0.08],
            (2400.0, 0.0, 0.2),
        ),
        (json!({}), [0.88, 0.08], (2400.0, 0.88, 0.08)),
        (json!({}), [0.2, 0.4], (2400.0, 0.2, 0.4)),
        (
            json!({"curve": [[0.0, 0.5], [1.0, 1.5]], "period_s": 600}),
            [0.88, 0.08],
            (600.0, 0.38, 0.58),
        ),
        (
            json!({"curve": [[0.0, 0.0], [0.5, 0.2], [1.0, 1.0]], "period_s": 1200}),
            [0.88, 0.08],
            (1200.0, 0.925, 0.2),
        ),
        (
            json!({"curve": [[0.0, 0.1], [0.5, 0.6], [1.0, 1.1]]}),
            [0.88, 0.08],
            (2400.0, 0.78, 0.98),
        ),
        (
            json!({"curve": [[0.0, 0.3], [0.25, 0.3], [1.0, 1.3]]}),
            [0.25, 0.5],
            (2400.0, 0.9625, 0.4),
        ),
    ];
    for (dc, window, (period, from, to)) in cases {
        let settings = json!({"xdr_cosmo": {"features": ["day_cycle"], "day_cycle": dc}});
        let cycle = DayCycle::from_settings(settings.as_object().unwrap(), "cosmo_patrols_1")
            .unwrap()
            .unwrap();
        let got = night_block(&cycle, window).unwrap();
        assert_eq!(
            got,
            json!({"period_s": period, "from_phase": from, "to_phase": to}),
            "{dc} {window:?}"
        );
    }
    // the window from ghost_light_sets.json when it names one, else the default; the cycle off = null
    let dc = json!({"curve": [[0.0, 0.0], [1.0, 1.0]]});
    let s = json!({"xdr_cosmo": {"features": ["day_cycle"], "day_cycle": dc}});
    let s = s.as_object().unwrap();
    let narrow = json!({"night_window": [0.2, 0.4]});
    assert_eq!(
        clocks_from_settings(s, Some(&narrow)).unwrap().night["from_phase"],
        json!(0.2)
    );
    assert_eq!(
        clocks_from_settings(s, Some(&json!({}))).unwrap().night["from_phase"],
        json!(0.88)
    );
    let disabled =
        json!({"xdr_cosmo": {"features": ["day_cycle"], "day_cycle": {"enabled": false}}});
    assert_eq!(
        clocks_from_settings(disabled.as_object().unwrap(), None)
            .unwrap()
            .night,
        J::Null
    );
}

// ---- the body and the signature -------------------------------------------------------------------------------------------------

#[test]
fn signature_matches_python() {
    // python3: hmac.new(("ab"*32).encode(), b"1792166400." + b'{"v":1}', hashlib.sha256).hexdigest()
    let key = "ab".repeat(32);
    let want = "c41d8ec6c9ba5cec5bfd34c3b8fe8d833b8b8056f2291b83977af9ebcb61895e";
    assert_eq!(signature(&key, 1792166400, br#"{"v":1}"#), want);
    assert_eq!(
        header(&key, 1792166400, br#"{"v":1}"#),
        format!("t=1792166400,v1={want}")
    );
    assert_ne!(signature(&"cd".repeat(32), 1792166400, br#"{"v":1}"#), want);
}

/// the site's parseSnapshot rules that a body must pass (serverStatus.ts)
fn contract_ok(doc: &J) {
    let keys: Vec<&str> = doc
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        [
            "clocks",
            "players",
            "server_time",
            "started_at",
            "v",
            "world"
        ]
    );
    assert_eq!(doc["v"], json!(1));
    let st = doc["server_time"].as_f64().unwrap();
    assert!((1.7e9..=4e9).contains(&st));
    assert!(
        doc["started_at"].is_null() || (1.7e9..=4e9).contains(&doc["started_at"].as_f64().unwrap())
    );
    let total = doc["players"]["total"].as_u64().unwrap();
    let places = doc["players"]["places"].as_object().unwrap();
    let mut names: Vec<&str> = places.keys().map(String::as_str).collect();
    names.sort();
    let mut want: Vec<&str> = PLACES.to_vec();
    want.sort();
    assert_eq!(names, want);
    assert_eq!(
        places.values().map(|v| v.as_u64().unwrap()).sum::<u64>(),
        total
    );
    let c = doc["clocks"].as_object().unwrap();
    let mut ck: Vec<&str> = c.keys().map(String::as_str).collect();
    ck.sort();
    assert_eq!(ck, ["cave", "ironbanner", "night", "weekly_reset"]);
    if let Some(cave) = c["cave"].as_object() {
        assert!(cave["window_s"].as_f64().unwrap() <= cave["period_s"].as_f64().unwrap());
    }
    if let Some(n) = c["night"].as_object() {
        for k in ["from_phase", "to_phase"] {
            assert!((0.0..=1.0).contains(&n[k].as_f64().unwrap()));
        }
    }
    let ib = &c["ironbanner"];
    if !ib.is_null() {
        assert!(ib["every"].is_i64() && ib["phase"].is_i64() && ib["forced"].is_boolean());
    }
}

#[test]
fn snapshot_shape() {
    let c = clocks_from_settings(&real_clock_settings(), Some(&sets())).unwrap();
    let p = count_players(&[on("0009F10000000001", 1, Some(101))], &[]);
    let body = snapshot(1792166400.123, 1792160000.0, "aws", &p, &c, &no_file);
    contract_ok(&body);
    assert_eq!(body["server_time"], json!(1792166400.123));
    assert_eq!(body["world"], json!("aws"));
    let bytes = serde_json::to_vec(&body).unwrap();
    assert!(bytes.len() < MAX_BODY, "{}", bytes.len());
    let text = String::from_utf8(bytes).unwrap();
    assert!(
        !text.contains("account") && !text.contains("character") && !text.contains("0009F1"),
        "{text}"
    );
}

#[test]
fn settings_on_and_off() {
    let mk = |v: J| v.as_object().cloned().unwrap();
    let listed = json!(["site_status_x360.py"]);
    assert_eq!(StatusCfg::from_settings(&Map::new()), None);
    assert_eq!(
        StatusCfg::from_settings(&mk(
            json!({"xdr_handlers": listed, "xdr_site_status": {"on": false, "url": "x"}})
        )),
        None
    );
    // the setting without the handler composed: off (the Python handler runs only when xdr_handlers lists it)
    assert_eq!(
        StatusCfg::from_settings(&mk(json!({"xdr_site_status": {"url": "x"}}))),
        None
    );
    // prod's composition (research/release/alpha_deploy/20261029T055520Z/settings_aws.txt line 1561)
    let prod = mk(json!({"xdr_handlers": ["a.py", "site_status_x360.py"],
        "xdr_site_status": {"url": "https://frontier.nexus/api/server/status", "key_file": "/var/lib/xdr/site_status.key", "every_s": 20, "world": "aws"}}));
    assert_eq!(
        StatusCfg::from_settings(&prod),
        Some(StatusCfg {
            url: Some("https://frontier.nexus/api/server/status".into()),
            key_file: Some("/var/lib/xdr/site_status.key".into()),
            every_s: 20.0,
            online_s: 40.0,
            timeout_s: 5.0,
            world: "aws".into(),
        })
    );
    // the layer file's own lines
    let own = layer("site_status.txt");
    assert_eq!(own["xdr_site_status"]["every_s"], json!(20));
    let text = std::fs::read_to_string(xd().join("server/layers/site_status.txt")).unwrap();
    assert!(text.contains(r#"bap-gateway.xdr_handlers+=["site_status_x360.py"]"#));
}

// ---- end to end: the reporter, curl, a local listener ---------------------------------------------------------------------------

struct Received {
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// A one-request-at-a-time HTTP listener on 127.0.0.1: answers 204 and keeps what it got.
async fn receiver() -> (u16, Arc<Mutex<Vec<Received>>>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let got: Arc<Mutex<Vec<Received>>> = Arc::default();
    let g = got.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else {
                return;
            };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let head_end = loop {
                let n = s.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break None;
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(i);
                }
            };
            let Some(i) = head_end else { continue };
            let head = String::from_utf8_lossy(&buf[..i]).to_string();
            let mut lines = head.split("\r\n");
            let path = lines
                .next()
                .unwrap_or("")
                .split(' ')
                .nth(1)
                .unwrap_or("")
                .to_string();
            let headers: Vec<(String, String)> = lines
                .filter_map(|l| l.split_once(':'))
                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
                .collect();
            let len: usize = headers
                .iter()
                .find(|(k, _)| k == "content-length")
                .and_then(|(_, v)| v.parse().ok())
                .unwrap_or(0);
            let mut body = buf[i + 4..].to_vec();
            while body.len() < len {
                let n = s.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&chunk[..n]);
            }
            let _ = s
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .await;
            let _ = s.shutdown().await;
            g.lock().unwrap().push(Received {
                path,
                headers,
                body,
            });
        }
    });
    (port, got)
}

/// the site's verify(): t and v1 from the header (parts trimmed), t within 120 s, hex HMAC-SHA256(key, "<t>." + body) equal
fn site_verify(header: &str, body: &[u8], key: &str) -> bool {
    let parts: std::collections::HashMap<&str, &str> = header
        .split(',')
        .filter_map(|p| p.trim().split_once('='))
        .collect();
    let Some(t) = parts.get("t").and_then(|t| t.parse::<i64>().ok()) else {
        return false;
    };
    let sig = parts.get("v1").copied().unwrap_or("");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    sig.len() == 64
        && sig
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && (now - t).abs() <= 120
        && signature(key, t, body) == sig
}

fn tmpdir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("frontier-ss1-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

type Logged = Arc<Mutex<Vec<Map<String, J>>>>;

fn reporter(
    settings: Arc<Mutex<Arc<Map<String, J>>>>,
    players: Players,
) -> (Option<Reporter>, Logged) {
    let logged: Logged = Arc::default();
    let l = logged.clone();
    let log: LogFn = Box::new(move |f| {
        l.lock()
            .unwrap()
            .push(f.into_iter().map(|(k, v)| (k.into_owned(), v)).collect());
    });
    let s = settings.clone();
    let sf: SettingsFn = Box::new(move || s.lock().unwrap().clone());
    let pf: PresenceFn = Box::new(move || {
        let p = players.clone();
        Box::pin(async move { p })
    });
    (Reporter::install(sf, pf, log), logged)
}

fn status_settings(url: &str, key_file: &str, world: &str) -> Arc<Map<String, J>> {
    let mut s = real_clock_settings();
    s.insert("xdr_handlers".into(), json!(["site_status_x360.py"]));
    s.insert(
        "xdr_site_status".into(),
        json!({"url": url, "key_file": key_file, "every_s": 3600, "online_s": 40, "timeout_s": 5, "world": world}),
    );
    Arc::new(s)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reporter_end_to_end() {
    let (port, got) = receiver().await;
    let url = format!("http://127.0.0.1:{port}/api/server/status");
    let dir = tmpdir("e2e");
    let key_path = dir.join("site_status.key");
    let (key1, key2) = ("ab".repeat(32), "cd".repeat(32));
    std::fs::write(&key_path, format!("{key1}\n")).unwrap();
    let kp = key_path.display().to_string();
    let settings = Arc::new(Mutex::new(status_settings(&url, &kp, "test")));
    let players = count_players(
        &[
            on("0009F10000000001", 1, Some(101)),
            on("0009F10000000002", 2, Some(102)),
        ],
        &[host(
            9,
            2,
            Some(102),
            Some("directory"),
            "city_tower_default1",
        )],
    );

    // off: no setting -> no reporter, no line
    let off = Arc::new(Mutex::new(Arc::new(real_clock_settings())));
    let (none, nolog) = reporter(off, players.clone());
    assert!(none.is_none() && nolog.lock().unwrap().is_empty());

    let (rep, logged) = reporter(settings.clone(), players.clone());
    let mut rep = rep.expect("installed");
    {
        let l = logged.lock().unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0]["installed"], json!(true));
        assert_eq!(l[0]["url"], json!(url));
        assert_eq!(l[0]["world"], json!("test"));
        assert_eq!(l[0]["every_s"], json!(3600.0));
    }
    assert_eq!(rep.every(), std::time::Duration::from_secs(3600));

    // a signed post the site accepts
    assert_eq!(rep.post_once().await, Some(true));
    {
        let r = got.lock().unwrap();
        assert_eq!(r.len(), 1);
        let rec = &r[0];
        assert_eq!(rec.path, "/api/server/status");
        let h = |k: &str| {
            rec.headers
                .iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        assert_eq!(h("content-type"), "application/json");
        let hdr = h("x-frontier-status");
        assert!(hdr.starts_with("t=") && hdr.contains(",v1="), "{hdr}");
        assert!(site_verify(&hdr, &rec.body, &key1), "{hdr}");
        assert!(!site_verify(&hdr, &rec.body, &key2));
        // the signature is over the RAW body bytes: a re-serialised body would not verify byte-for-byte
        let doc: J = serde_json::from_slice(&rec.body).unwrap();
        contract_ok(&doc);
        assert_eq!(doc["world"], json!("test"));
        assert_eq!(
            doc["players"],
            json!({"total": 2, "places": {"orbit": 1, "tower": 1, "cosmodrome": 0, "venus": 0, "crucible": 0, "other": 0}})
        );
        assert_eq!(
            doc["clocks"]["cave"],
            json!({"period_s": 3600, "window_s": 600, "phase_s": 0})
        );
        assert_eq!(doc["started_at"].as_f64(), Some(rep.started_at));
        assert!(rec.body.len() < MAX_BODY);
    }
    assert_eq!(logged.lock().unwrap().last().unwrap()["posted"], json!(1));
    assert_eq!(logged.lock().unwrap().last().unwrap()["players"], json!(2));

    // no key file: nothing posted, no panic, one line
    std::fs::remove_file(&key_path).unwrap();
    got.lock().unwrap().clear();
    assert_eq!(rep.post_once().await, Some(false));
    assert_eq!(rep.post_once().await, Some(false));
    assert!(got.lock().unwrap().is_empty());
    let whys: Vec<J> = logged
        .lock()
        .unwrap()
        .iter()
        .filter_map(|l| l.get("why").cloned())
        .collect();
    assert_eq!(whys, vec![json!("no readable key file: nothing is posted")]);

    // a rotated key is read at the next post
    std::fs::write(&key_path, &key2).unwrap();
    assert_eq!(rep.post_once().await, Some(true));
    {
        let r = got.lock().unwrap();
        assert_eq!(r.len(), 1);
        let hdr = r[0]
            .headers
            .iter()
            .find(|(n, _)| n == "x-frontier-status")
            .map(|(_, v)| v.clone())
            .unwrap();
        assert!(site_verify(&hdr, &r[0].body, &key2));
    }

    // a body over 16 KB is refused before any post
    *settings.lock().unwrap() = status_settings(&url, &kp, &"w".repeat(17 * 1024));
    got.lock().unwrap().clear();
    assert_eq!(rep.post_once().await, Some(false));
    assert!(got.lock().unwrap().is_empty());
    let err = logged.lock().unwrap().last().unwrap().clone();
    assert!(
        err["error"].as_str().unwrap().contains("over 16 KB"),
        "{err:?}"
    );
    assert_eq!(err["fails"], json!(1));

    // a dead port: Some(false) at once (connection refused), nothing raised; the failure line is throttled (one a minute)
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    *settings.lock().unwrap() = status_settings(
        &format!("http://127.0.0.1:{dead}/api/server/status"),
        &kp,
        "test",
    );
    let n_before = logged.lock().unwrap().len();
    let t0 = std::time::Instant::now();
    assert_eq!(rep.post_once().await, Some(false));
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(3),
        "{:?}",
        t0.elapsed()
    );
    assert_eq!(rep.fails, 2);
    assert_eq!(
        logged.lock().unwrap().len(),
        n_before,
        "a second failure within a minute is not logged"
    );

    // the setting turned off by a reload: nothing is posted
    *settings.lock().unwrap() = Arc::new(real_clock_settings());
    assert_eq!(rep.post_once().await, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dead_port_logs_curl_error() {
    let dir = tmpdir("dead");
    let key_path = dir.join("k");
    std::fs::write(&key_path, "ab".repeat(32)).unwrap();
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let s = status_settings(
        &format!("http://127.0.0.1:{dead}/x"),
        &key_path.display().to_string(),
        "test",
    );
    let (rep, logged) = reporter(Arc::new(Mutex::new(s)), Players::default());
    let mut rep = rep.unwrap();
    assert_eq!(rep.post_once().await, Some(false));
    let last = logged.lock().unwrap().last().unwrap().clone();
    assert!(
        last["error"].as_str().unwrap().starts_with("curl exit 7"),
        "{last:?}"
    );
    assert_eq!(last["fails"], json!(1));
    // no url: one line, nothing posted
    let s = status_settings("", &key_path.display().to_string(), "test");
    let (rep, logged) = reporter(Arc::new(Mutex::new(s)), Players::default());
    let mut rep = rep.unwrap();
    assert_eq!(rep.post_once().await, Some(false));
    assert_eq!(
        logged.lock().unwrap().last().unwrap()["why"],
        json!("no url: nothing is posted")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The wiring: assemble() over a real composition (settings_x360.txt + the site_status setting) starts the reporter, which posts a
/// signed snapshot of this (empty) server to the local listener; server.jsonl holds the `installed` and `posted` lines.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn assembled_server_posts() {
    const ROOT: &str = "/home/cats/Documents/Development/Destiny";
    use frontier_shell::{config, Core, Server};
    if !std::path::Path::new(&format!("{ROOT}/XeniaDestiny/server/settings_x360.txt")).exists() {
        eprintln!("skipped: no checkout at {ROOT}");
        return;
    }
    let (port, got) = receiver().await;
    let dir = tmpdir("assembled");
    let key = "ef".repeat(32);
    let key_path = dir.join("site_status.key");
    std::fs::write(&key_path, &key).unwrap();
    let cfg = dir.join("config.json");
    std::fs::write(
        &cfg,
        json!({"tcp_port": 0, "rules_reload_s": 0, "path_map": {"/rpcs3/": format!("{ROOT}/")}})
            .to_string(),
    )
    .unwrap();
    let status = json!({"url": format!("http://127.0.0.1:{port}/api/server/status"), "key_file": key_path.display().to_string(),
                        "every_s": 0.2, "world": "lane"});
    let args: Vec<String> = vec![
        "--run-dir".into(),
        dir.display().to_string(),
        "--config".into(),
        cfg.display().to_string(),
        "--rules-base".into(),
        format!("{ROOT}/destiny_re/server/rules.json"),
        "--rules-patch".into(),
        format!("{ROOT}/XeniaDestiny/server/rules_patch_x360.json"),
        "--settings".into(),
        format!("{ROOT}/XeniaDestiny/server/settings_x360.txt"),
        "--rule-set".into(),
        r#"bap-gateway.xdr_handlers=["site_status_x360.py"]"#.into(),
        "--rule-set".into(),
        format!("bap-gateway.xdr_site_status={status}"),
        "--rule-set".into(),
        format!(r#"bap-gateway.ws_content_root="{ROOT}/destiny_re""#),
    ];
    let core = Core::open(config::load(&args, &std::collections::HashMap::new()).unwrap()).unwrap();
    let a = frontier_server::assemble(&core, frontier_server::Options::default());
    let server = Server::start(core, a.services.clone()).await.unwrap();
    let log_path = server.log().path().to_path_buf();
    let t0 = std::time::Instant::now();
    while got.lock().unwrap().is_empty() && t0.elapsed() < std::time::Duration::from_secs(10) {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let (hdr, body) = {
        let r = got.lock().unwrap();
        assert!(!r.is_empty(), "no post within 10 s");
        let hdr = r[0]
            .headers
            .iter()
            .find(|(n, _)| n == "x-frontier-status")
            .map(|(_, v)| v.clone())
            .unwrap();
        (hdr, r[0].body.clone())
    };
    server.shutdown_with(a.flush_state()).await;
    assert!(site_verify(&hdr, &body, &key), "{hdr}");
    let doc: J = serde_json::from_slice(&body).unwrap();
    contract_ok(&doc);
    assert_eq!(doc["world"], json!("lane"));
    assert_eq!(doc["players"]["total"], json!(0));
    let log = std::fs::read_to_string(&log_path).unwrap();
    let lines: Vec<J> = log
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|l: &J| l["note"] == "site_status")
        .collect();
    assert!(
        lines.iter().any(|l| l["installed"] == json!(true)
            && l["conn"] == "status"
            && l["event"] == "handler"),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l["posted"] == json!(1) && l["players"] == json!(0)),
        "{lines:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
