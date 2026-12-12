//! CR: one crash report to the gateway (frontier-proto/src/report.rs): a pinned QUIC connection of its own, `ReportHello` with a
//! fresh game ticket, the bundle, the gateway's `ReportStored`. Blocking; call it off the UI thread.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use frontier_proto::frames::{self, Control};
use frontier_proto::report::{code, ReportInfo};
use sha2::Digest as _;

/// What became of a send, and what to do with the report.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Stored on the server under this id: delete it here.
    Stored(String),
    /// The server does not take reports (a gateway older than CR, or reports switched off): keep it, offer it again later.
    Unsupported(String),
    /// Not now (no network, busy, today's cap, the sign-in): keep it.
    Later(String),
    /// The server will never take this one (too large, damaged): delete it.
    Refused(String),
}

fn later(e: impl std::fmt::Display) -> Outcome {
    Outcome::Later(e.to_string())
}

/// The gateway's refusal -> what to do with the report.
pub fn outcome_of_refusal(c: &str, message: &str) -> Outcome {
    match c {
        // a gateway built before CR cannot parse ReportHello and says "expected a hello frame"
        "proto" | code::OFF => Outcome::Unsupported("The server does not take crash reports yet.".into()),
        code::SIZE | code::BAD => Outcome::Refused(message.to_string()),
        _ => Outcome::Later(message.to_string()),
    }
}

pub fn send(gateway: &str, pin_hex: &str, ticket: &str, info: &ReportInfo, bundle: &[u8]) -> Outcome {
    let Some(pin) = frontier_proto::pin::PinnedCert::from_hex(pin_hex) else {
        return Outcome::Unsupported("This launcher was built without the server's key.".into());
    };
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(r) => r,
        Err(e) => return later(format!("cannot start the network thread: {e}")),
    };
    rt.block_on(async {
        match tokio::time::timeout(Duration::from_secs(150), exchange(gateway, pin, ticket, info, bundle)).await {
            Ok(o) => o,
            Err(_) => later("The server did not answer in time."),
        }
    })
}

async fn exchange(gateway: &str, pin: Arc<frontier_proto::pin::PinnedCert>, ticket: &str, info: &ReportInfo, bundle: &[u8]) -> Outcome {
    let Some(addr): Option<SocketAddr> = tokio::net::lookup_host(gateway).await.ok().and_then(|mut a| a.find(|x| x.is_ipv4())) else {
        return later(format!("Cannot find the server ({gateway})."));
    };
    let tls = match quinn::crypto::rustls::QuicClientConfig::try_from(frontier_proto::pin::client_config(pin)) {
        Ok(t) => t,
        Err(e) => return later(format!("TLS setup: {e}")),
    };
    let mut client = quinn::ClientConfig::new(Arc::new(tls));
    let mut transport = quinn::TransportConfig::default();
    transport.keep_alive_interval(Some(Duration::from_secs(5)));
    transport.max_idle_timeout(Some(Duration::from_secs(30).try_into().unwrap()));
    client.transport_config(Arc::new(transport));
    let mut endpoint = match quinn::Endpoint::client((Ipv4Addr::UNSPECIFIED, 0).into()) {
        Ok(e) => e,
        Err(e) => return later(format!("cannot open a UDP socket: {e}")),
    };
    endpoint.set_default_client_config(client);
    let out = async {
        let connecting = endpoint.connect(addr, "frontier-gateway").map_err(later)?;
        let conn = match tokio::time::timeout(Duration::from_secs(12), connecting).await {
            Err(_) => return Err(later(format!("The server at {gateway} does not answer."))),
            Ok(Err(e)) => return Err(later(format!("Could not connect to the server: {e}"))),
            Ok(Ok(c)) => c,
        };
        let (mut send, mut recv) = conn.open_bi().await.map_err(later)?;
        let sha: String = sha2::Sha256::digest(bundle).iter().map(|b| format!("{b:02x}")).collect();
        let hello = Control::ReportHello {
            proto: frontier_proto::PROTO,
            launcher_version: crate::config::VERSION.into(),
            ticket: ticket.into(),
            info: info.clone().clamped(),
            size: bundle.len() as u64,
            sha256: sha,
        };
        frames::write_control(&mut send, &hello).await.map_err(later)?;
        let reply = |r: std::io::Result<Option<Control>>| -> Result<Control, Outcome> {
            match r {
                Ok(Some(Control::Error { code, message })) => Err(outcome_of_refusal(&code, &message)),
                Ok(Some(c)) => Ok(c),
                Ok(None) => Err(later("The server closed the connection.")),
                Err(e) => Err(later(e)),
            }
        };
        match tokio::time::timeout(Duration::from_secs(15), frames::read_control(&mut recv)).await {
            Err(_) => return Err(later("The server did not answer.")),
            Ok(r) => match reply(r)? {
                Control::ReportGo { max_bytes } if bundle.len() as u64 <= max_bytes => {}
                Control::ReportGo { max_bytes } => return Err(Outcome::Refused(format!("The report is larger than the server takes ({max_bytes} bytes)."))),
                other => return Err(later(format!("unexpected reply from the server: {other:?}"))),
            },
        }
        send.write_all(bundle).await.map_err(later)?;
        let _ = send.finish();
        let got = match tokio::time::timeout(Duration::from_secs(120), frames::read_control(&mut recv)).await {
            Err(_) => return Err(later("The server did not confirm the report.")),
            Ok(r) => reply(r)?,
        };
        conn.close(0u32.into(), b"report sent");
        match got {
            Control::ReportStored { id } => Ok(id),
            other => Err(later(format!("unexpected reply from the server: {other:?}"))),
        }
    }
    .await;
    let _ = tokio::time::timeout(Duration::from_secs(2), endpoint.wait_idle()).await;
    match out {
        Ok(id) => Outcome::Stored(id),
        Err(o) => o,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontier_gateway::crash::CrashCfg;
    use frontier_gateway::{identity, ServeConfig};
    use frontier_proto::ticket::{self, Claims};

    /// The gateway in-process on its own runtime (the upload blocks the test thread on another).
    struct Gw {
        rt: tokio::runtime::Runtime,
        running: Option<frontier_gateway::Running>,
        key: ed25519_dalek::SigningKey,
        reports: std::path::PathBuf,
        base: std::path::PathBuf,
    }

    impl Gw {
        fn new(tag: &str, crash: bool) -> Gw {
            let base = std::env::temp_dir().join(format!("frontier_crash_send_{tag}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            let (state, mdir, reports) = (base.join("state"), base.join("manifest"), base.join("reports"));
            std::fs::create_dir_all(mdir.join("files")).unwrap();
            let m = frontier_proto::manifest::Manifest { schema: frontier_proto::manifest::SCHEMA.into(), ..Default::default() };
            std::fs::write(mdir.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
            let key = identity::load_or_create_dev_key(&state).unwrap();
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
            let cfg = ServeConfig {
                listen: "127.0.0.1:0".parse().unwrap(),
                state_dir: state,
                manifest_dir: mdir,
                site_key: key.verifying_key().to_bytes(),
                upstream: Ipv4Addr::LOCALHOST,
                funnel_port: 9,
                notice_port: 9,
                broker: None,
                crash: crash.then(|| CrashCfg::new(reports.clone())),
            };
            let running = rt.block_on(frontier_gateway::start(cfg)).unwrap();
            Gw { rt, running: Some(running), key, reports, base }
        }
        fn addr(&self) -> String {
            self.running.as_ref().unwrap().addr().to_string()
        }
        fn pin(&self) -> String {
            self.running.as_ref().unwrap().fingerprint().to_string()
        }
        fn ticket(&self, aid: u64) -> String {
            let now = crate::crash::now_unix();
            let c = Claims { v: 1, aid, xuid: format!("0009F1{aid:010X}"), tag: "Tester".into(), vip: "10.99.0.3".into(), iat: now, exp: now + 600, jti: "j".into() };
            ticket::sign(&c, &self.key)
        }
    }

    impl Drop for Gw {
        fn drop(&mut self) {
            if let Some(r) = self.running.take() {
                self.rt.block_on(r.shutdown());
            }
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    fn sample() -> (ReportInfo, Vec<u8>) {
        let info = ReportInfo { kind: "signal".into(), reason: "signal 11 (SIGSEGV)".into(), session: "20261021T000000Z".into(), note: "in the Tower".into(), ..Default::default() };
        (info, zstd::encode_all(&b"{\"schema\":\"frontier-crash/1\"}"[..], 3).unwrap())
    }

    #[test]
    fn a_report_reaches_the_store() {
        let gw = Gw::new("stored", true);
        let (info, z) = sample();
        let Outcome::Stored(id) = send(&gw.addr(), &gw.pin(), &gw.ticket(9), &info, &z) else { panic!("not stored") };
        assert_eq!(std::fs::read(gw.reports.join(format!("{id}.zst"))).unwrap(), z);
        let meta: serde_json::Value = serde_json::from_slice(&std::fs::read(gw.reports.join(format!("{id}.json"))).unwrap()).unwrap();
        assert_eq!(meta["xuid"], "0009F10000000009");
        assert_eq!(meta["info"]["note"], "in the Tower");
        assert_eq!(meta["launcher_version"], crate::config::VERSION);
    }

    #[test]
    fn refusals_keep_or_drop_the_report() {
        // reports switched off on this gateway: kept for later
        let gw = Gw::new("off", false);
        let (info, z) = sample();
        assert!(matches!(send(&gw.addr(), &gw.pin(), &gw.ticket(1), &info, &z), Outcome::Unsupported(_)));
        // a ticket the site did not sign: kept (the next send takes a fresh one)
        let gw = Gw::new("ticket", true);
        assert!(matches!(send(&gw.addr(), &gw.pin(), "ft1.bad.sig", &info, &z), Outcome::Later(_)));
        // not a zstd frame: the server never takes it
        assert!(matches!(send(&gw.addr(), &gw.pin(), &gw.ticket(1), &info, b"plain"), Outcome::Refused(_)));
        // a gateway that is not the pinned one
        let other = "ab".repeat(32);
        assert!(matches!(send(&gw.addr(), &other, &gw.ticket(1), &info, &z), Outcome::Later(_)));
        // what a gateway built before CR answers (its "expected a hello frame")
        assert!(matches!(outcome_of_refusal("proto", "expected a hello frame"), Outcome::Unsupported(_)));
        assert!(matches!(outcome_of_refusal(code::RATE, "x"), Outcome::Later(_)));
    }
}
