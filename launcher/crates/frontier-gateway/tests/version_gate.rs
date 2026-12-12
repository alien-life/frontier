//! VG: the launcher version gate end to end (research/playtest/pt_20261020/NOTES_VG.md): the gateway in-process on 127.0.0.1 with
//! a stand-in game server (a TCP listener on the funnel port), quinn clients pinned to its certificate, and `<manifest>/gate.json`
//! written, changed and removed while it runs.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ed25519_dalek::SigningKey;
use frontier_gateway::{identity, start, Running, ServeConfig};
use frontier_proto::frames::{read_control, write_control, Control, LAUNCHER_OUTDATED};
use frontier_proto::manifest::{Manifest, SCHEMA};
use frontier_proto::pin::{self, PinnedCert};
use frontier_proto::ticket::{self, Claims};
use frontier_proto::PROTO;
use quinn::crypto::rustls::QuicClientConfig;
use quinn::{ClientConfig, Endpoint};
use tokio::net::TcpListener;
use tokio::time::timeout;

const STEP: Duration = Duration::from_secs(10);
const URL: &str = "https://frontier.nexus/download";
const OUTDATED: &str = "This launcher is out of date. Download the new one at https://frontier.nexus/download";

struct Gw {
    key: SigningKey,
    gw: Running,
    mdir: PathBuf,
    base: PathBuf,
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

async fn gateway(tag: &str) -> Gw {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let base = std::env::temp_dir().join(format!("fg-vg-{}-{tag}-{nanos}", std::process::id()));
    let (state, mdir) = (base.join("state"), base.join("manifest"));
    std::fs::create_dir_all(mdir.join("files")).unwrap();
    let m = Manifest { schema: SCHEMA.into(), server_name: "vg".into(), ..Default::default() };
    std::fs::write(mdir.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
    // the game server is "up" when its funnel port takes a TCP connection
    let funnel = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let funnel_port = funnel.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((s, _)) = funnel.accept().await {
            drop(s);
        }
    });
    let key = identity::load_or_create_dev_key(&state).unwrap();
    let gw = start(ServeConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        state_dir: state,
        manifest_dir: mdir.clone(),
        site_key: key.verifying_key().to_bytes(),
        upstream: std::net::Ipv4Addr::LOCALHOST,
        funnel_port,
        notice_port: 1,
        broker: None,
        crash: None,
    })
    .await
    .unwrap();
    Gw { key, gw, mdir, base }
}

impl Gw {
    fn ticket(&self, aid: u64) -> String {
        let n = aid + 1;
        let c = Claims {
            v: 1,
            aid,
            xuid: format!("0009F1{aid:010X}"),
            tag: format!("vg{aid}"),
            vip: format!("10.99.{}.{}", (n / 254) % 256, n % 254 + 1),
            iat: now(),
            exp: now() + 600,
            jti: format!("vg{aid}"),
        };
        ticket::sign(&c, &self.key)
    }

    /// Writes gate.json (`None` removes it) with an mtime of its own, so the gateway's cache sees every change.
    fn set_gate(&self, json: Option<&str>) {
        set_gate(&self.mdir, json);
    }

    /// The first frame the gateway answers `first` with, on a fresh pinned connection.
    async fn ask(&self, first: Control) -> Control {
        ask(self.gw.addr(), self.gw.fingerprint(), first).await
    }

    async fn hello(&self, launcher_version: &str, ticket: &str) -> Control {
        self.ask(Control::Hello { proto: PROTO, launcher_version: launcher_version.into(), ticket: ticket.into() }).await
    }

    async fn check(&self, launcher_version: &str) -> Control {
        self.ask(Control::VersionCheck { launcher_version: launcher_version.into() }).await
    }

    async fn done(self) {
        self.gw.shutdown().await;
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn set_gate(mdir: &Path, json: Option<&str>) {
    static AGE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1000);
    let p = mdir.join(frontier_gateway::version_gate::FILE);
    match json {
        None => {
            let _ = std::fs::remove_file(&p);
        }
        Some(j) => {
            std::fs::write(&p, j).unwrap();
            let age = AGE.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
        }
    }
}

async fn ask(addr: SocketAddr, fp: &str, first: Control) -> Control {
    let tls = pin::client_config(PinnedCert::from_hex(fp).unwrap());
    let mut endpoint = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    endpoint.set_default_client_config(ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls).unwrap())));
    let conn = timeout(STEP, endpoint.connect(addr, "frontier-gateway").unwrap()).await.unwrap().unwrap();
    let (mut s, mut r) = conn.open_bi().await.unwrap();
    write_control(&mut s, &first).await.unwrap();
    let reply = timeout(STEP, read_control(&mut r)).await.expect("an answer in time").unwrap().expect("a frame");
    conn.close(0u32.into(), b"test");
    reply
}

fn is_welcome(c: &Control) -> bool {
    matches!(c, Control::Welcome(_))
}

fn outdated(c: &Control) -> bool {
    matches!(c, Control::Error { code, message } if code == LAUNCHER_OUTDATED && message == OUTDATED)
}

#[tokio::test]
async fn no_gate_lets_every_launcher_in() {
    let g = gateway("unset").await;
    // the launchers in players' hands report 0.1.0; a dev build may report anything
    for v in ["0.1.0", "0.1.0-alpha.5", "", "test"] {
        let r = g.hello(v, &g.ticket(1)).await;
        assert!(is_welcome(&r), "{v:?}: {r:?}");
    }
    assert_eq!(g.check("0.1.0").await, Control::VersionStatus { ok: true, min: None, url: None, message: String::new() });
    // a gate file without a minimum is no gate either
    g.set_gate(Some(r#"{"min_launcher": null, "update_url": "https://frontier.nexus/download"}"#));
    assert!(is_welcome(&g.hello("0.1.0", &g.ticket(1)).await));
    g.done().await;
}

#[tokio::test]
async fn gate_refuses_old_and_missing_versions_and_admits_new_ones() {
    let g = gateway("set").await;
    g.set_gate(Some(r#"{"min_launcher":"0.1.0-alpha.5","update_url":"https://frontier.nexus/download"}"#));
    // old (every pre-gate launcher: 0.1.0), an older pre-release, missing, junk: refused with the text, valid ticket or not
    for v in ["0.1.0", "0.1.0-alpha.4", "", "test"] {
        let r = g.hello(v, &g.ticket(2)).await;
        assert!(outdated(&r), "{v:?}: {r:?}");
    }
    assert!(outdated(&g.hello("0.1.0", "ft1.cHJvYmU.cHJvYmU").await), "the gate answers before the ticket is checked");
    // new: through the gate, then the ticket decides as before
    for v in ["0.1.0-alpha.5", "0.1.0-alpha.6", "0.1.0-alpha.10", "0.1.1"] {
        let r = g.hello(v, &g.ticket(3)).await;
        assert!(is_welcome(&r), "{v:?}: {r:?}");
    }
    assert!(matches!(g.hello("0.1.0-alpha.5", "ft1.cHJvYmU.cHJvYmU").await, Control::Error { ref code, .. } if code == "bad_ticket"));
    // the start-up check
    assert_eq!(g.check("0.1.0-alpha.4").await, Control::VersionStatus {
        ok: false,
        min: Some("0.1.0-alpha.5".into()),
        url: Some(URL.into()),
        message: OUTDATED.into(),
    });
    assert_eq!(g.check("0.1.0-alpha.5").await, Control::VersionStatus {
        ok: true,
        min: Some("0.1.0-alpha.5".into()),
        url: Some(URL.into()),
        message: String::new(),
    });
    g.done().await;
}

#[tokio::test]
async fn gate_changes_apply_without_a_restart() {
    let g = gateway("live").await;
    assert!(is_welcome(&g.hello("0.1.0-alpha.5", &g.ticket(4)).await));
    g.set_gate(Some(r#"{"min_launcher":"0.1.0-alpha.6","message":"Update to {min}: {url}","update_url":"https://frontier.nexus/download"}"#));
    let r = g.hello("0.1.0-alpha.5", &g.ticket(4)).await;
    assert_eq!(r, Control::Error { code: LAUNCHER_OUTDATED.into(), message: "Update to 0.1.0-alpha.6: https://frontier.nexus/download".into() });
    // a broken file keeps the gate in force
    g.set_gate(Some("{\"min_launcher\": 6"));
    assert!(matches!(g.hello("0.1.0-alpha.5", &g.ticket(4)).await, Control::Error { ref code, .. } if code == LAUNCHER_OUTDATED));
    // removed: no gate again
    g.set_gate(None);
    assert!(is_welcome(&g.hello("0.1.0", &g.ticket(4)).await));
    g.done().await;
}
