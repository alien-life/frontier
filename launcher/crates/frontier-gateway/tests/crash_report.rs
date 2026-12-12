//! CR: crash-report connections against the gateway in-process (frontier-proto/src/report.rs, src/crash.rs). The game server is
//! down in these tests on purpose: a report needs no world.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ed25519_dalek::SigningKey;
use frontier_gateway::crash::CrashCfg;
use frontier_gateway::{identity, start, Running, ServeConfig};
use frontier_proto::frames::{read_control, write_control, Control};
use frontier_proto::manifest::{Manifest, SCHEMA};
use frontier_proto::pin::{self, PinnedCert};
use frontier_proto::report::{code, ReportInfo};
use frontier_proto::ticket::{self, Claims};
use frontier_proto::PROTO;
use quinn::crypto::rustls::QuicClientConfig;
use quinn::{ClientConfig, Endpoint};
use sha2::Digest as _;
use tokio::time::timeout;

const STEP: Duration = Duration::from_secs(10);

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

struct Fx {
    key: SigningKey,
    gw: Running,
    reports: PathBuf,
    base: PathBuf,
}

impl Fx {
    async fn new(tag: &str, crash: Option<fn(PathBuf) -> CrashCfg>) -> Fx {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let base = std::env::temp_dir().join(format!("fg-crash-{}-{tag}-{nanos}", std::process::id()));
        let (state, mdir, reports) = (base.join("state"), base.join("manifest"), base.join("reports"));
        std::fs::create_dir_all(mdir.join("files")).unwrap();
        let m = Manifest { schema: SCHEMA.into(), server_name: "test".into(), ..Default::default() };
        std::fs::write(mdir.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        let key = identity::load_or_create_dev_key(&state).unwrap();
        // nothing listens upstream: the world is "asleep"
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead = l.local_addr().unwrap().port();
        drop(l);
        let gw = start(ServeConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            state_dir: state,
            manifest_dir: mdir,
            site_key: key.verifying_key().to_bytes(),
            upstream: std::net::Ipv4Addr::LOCALHOST,
            funnel_port: dead,
            notice_port: dead,
            broker: None,
            crash: crash.map(|f| f(reports.clone())),
        })
        .await
        .unwrap();
        Fx { key, gw, reports, base }
    }

    fn ticket(&self, aid: u64) -> String {
        let c = Claims {
            v: 1,
            aid,
            xuid: format!("0009F1{aid:010X}"),
            tag: format!("Player{aid}"),
            vip: "10.99.0.3".into(),
            iat: now(),
            exp: now() + 600,
            jti: format!("t{aid}"),
        };
        ticket::sign(&c, &self.key)
    }

    async fn dial(&self) -> (Endpoint, quinn::Connection) {
        let pin = PinnedCert::from_hex(self.gw.fingerprint()).unwrap();
        let cc = ClientConfig::new(Arc::new(QuicClientConfig::try_from(pin::client_config(pin)).unwrap()));
        let mut ep = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
        ep.set_default_client_config(cc);
        let conn = timeout(STEP, ep.connect(self.gw.addr(), "frontier-gateway").unwrap()).await.unwrap().unwrap();
        (ep, conn)
    }

    /// One report exchange: the gateway's answer to the hello, and (when it said go) its answer after `body`.
    async fn send(&self, ticket: &str, body: &[u8], announced: Option<String>) -> (Control, Option<Control>) {
        let (_ep, conn) = self.dial().await;
        let (mut s, mut r) = conn.open_bi().await.unwrap();
        let sha = announced.unwrap_or_else(|| sha2::Sha256::digest(body).iter().map(|b| format!("{b:02x}")).collect());
        let info = ReportInfo { kind: "signal".into(), reason: "signal 11 (SIGSEGV)".into(), session: "20261020T230000Z".into(), note: "x".repeat(5000), ..Default::default() };
        write_control(&mut s, &Control::ReportHello { proto: PROTO, launcher_version: "0.1.0-test".into(), ticket: ticket.into(), info, size: body.len() as u64, sha256: sha })
            .await
            .unwrap();
        let first = timeout(STEP, read_control(&mut r)).await.unwrap().unwrap().unwrap();
        if !matches!(first, Control::ReportGo { .. }) {
            return (first, None);
        }
        s.write_all(body).await.unwrap();
        let _ = s.finish();
        let second = timeout(STEP, read_control(&mut r)).await.unwrap().unwrap().unwrap();
        (first, Some(second))
    }
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn bundle(n: usize) -> Vec<u8> {
    let mut b = frontier_proto::report::ZSTD_MAGIC.to_vec();
    b.extend(std::iter::repeat_n(7u8, n));
    b
}

fn code_of(c: &Control) -> &str {
    match c {
        Control::Error { code, .. } => code,
        _ => "",
    }
}

#[tokio::test]
async fn report_is_stored_with_the_ticket_identity() {
    let fx = Fx::new("stored", Some(CrashCfg::new)).await;
    let body = bundle(5000);
    let (go, done) = fx.send(&fx.ticket(5), &body, None).await;
    assert_eq!(go, Control::ReportGo { max_bytes: 4 << 20 });
    let Some(Control::ReportStored { id }) = done else { panic!("{done:?}") };
    assert!(frontier_gateway::crash::valid_id(&id) && id.contains("-a5-"), "{id}");
    assert_eq!(std::fs::read(fx.reports.join(format!("{id}.zst"))).unwrap(), body);
    let meta: serde_json::Value = serde_json::from_slice(&std::fs::read(fx.reports.join(format!("{id}.json"))).unwrap()).unwrap();
    // the identity is the ticket's; the launcher's fields are cut to their limits
    assert_eq!(meta["xuid"], "0009F10000000005");
    assert_eq!(meta["tag"], "Player5");
    assert_eq!(meta["aid"], 5);
    assert_eq!(meta["info"]["kind"], "signal");
    assert_eq!(meta["info"]["note"].as_str().unwrap().len(), frontier_proto::report::MAX_NOTE);
    let lines = frontier_gateway::crash::list_lines(&fx.reports);
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("Player5") && lines[0].contains("SIGSEGV"), "{}", lines[0]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(fx.reports.join(format!("{id}.zst"))).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn refusals_off_ticket_size_rate_and_damage() {
    // not configured: refused, nothing written
    let off = Fx::new("off", None).await;
    let (r, _) = off.send(&off.ticket(1), &bundle(10), None).await;
    assert_eq!(code_of(&r), code::OFF);
    assert!(!off.reports.exists());

    let fx = Fx::new("caps", Some(|d| CrashCfg { max_report: 1000, per_day: 2, ..CrashCfg::new(d) })).await;
    // a ticket the site did not sign
    let (r, _) = fx.send("ft1.bogus.sig", &bundle(10), None).await;
    assert_eq!(code_of(&r), "bad_ticket");
    // larger than the cap
    let (r, _) = fx.send(&fx.ticket(2), &bundle(2000), None).await;
    assert_eq!(code_of(&r), code::SIZE);
    // not a zstd frame / not the announced bytes
    let (_, r) = fx.send(&fx.ticket(2), b"plain text, not zstd", None).await;
    assert_eq!(code_of(&r.unwrap()), code::BAD);
    let (_, r) = fx.send(&fx.ticket(2), &bundle(10), Some("00".repeat(32))).await;
    assert_eq!(code_of(&r.unwrap()), code::BAD);
    // two a day per account
    for _ in 0..2 {
        let (_, r) = fx.send(&fx.ticket(2), &bundle(10), None).await;
        assert!(matches!(r, Some(Control::ReportStored { .. })), "{r:?}");
    }
    let (r, _) = fx.send(&fx.ticket(2), &bundle(10), None).await;
    assert_eq!(code_of(&r), code::RATE);
    // another account still may
    let (_, r) = fx.send(&fx.ticket(3), &bundle(10), None).await;
    assert!(matches!(r, Some(Control::ReportStored { .. })), "{r:?}");
    assert_eq!(frontier_gateway::crash::list(&fx.reports).len(), 3);
}

#[tokio::test]
async fn game_hello_is_unchanged_and_unknown_frames_get_proto() {
    let fx = Fx::new("hello", Some(CrashCfg::new)).await;
    // a game sign-in still goes the old way (here: the world is down)
    let (_ep, conn) = fx.dial().await;
    let (mut s, mut r) = conn.open_bi().await.unwrap();
    write_control(&mut s, &Control::Hello { proto: PROTO, launcher_version: "old".into(), ticket: fx.ticket(4) }).await.unwrap();
    let c = timeout(STEP, read_control(&mut r)).await.unwrap().unwrap().unwrap();
    assert_eq!(code_of(&c), "world_asleep");
    // a first frame this gateway does not know: "proto" (= what a gateway older than CR answers a ReportHello)
    let (_ep2, conn2) = fx.dial().await;
    let (mut s2, mut r2) = conn2.open_bi().await.unwrap();
    let raw = br#"{"t":"report_hello_v9"}"#;
    let mut wire = (raw.len() as u32).to_be_bytes().to_vec();
    wire.extend_from_slice(raw);
    s2.write_all(&wire).await.unwrap();
    let c = timeout(STEP, read_control(&mut r2)).await.unwrap().unwrap().unwrap();
    assert_eq!(code_of(&c), "proto");
}
