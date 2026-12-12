//! The account allow list end to end (src/allow_list.rs): the gateway in-process on 127.0.0.1 with a stand-in game server, quinn
//! clients pinned to its certificate, and `<manifest>/allow.json` written, changed and removed while it runs. Same harness as
//! tests/version_gate.rs.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use frontier_gateway::{allow_list, identity, start, ServeConfig};
use frontier_proto::frames::{read_control, write_control, Control};
use frontier_proto::manifest::{Manifest, SCHEMA};
use frontier_proto::pin::{self, PinnedCert};
use frontier_proto::ticket::{self, Claims};
use frontier_proto::PROTO;
use quinn::crypto::rustls::QuicClientConfig;
use quinn::{ClientConfig, Endpoint};
use tokio::net::TcpListener;
use tokio::time::timeout;

const STEP: Duration = Duration::from_secs(10);

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

#[tokio::test]
async fn only_listed_accounts_get_in() {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let base = std::env::temp_dir().join(format!("fg-allow-{}-{nanos}", std::process::id()));
    let (state, mdir) = (base.join("state"), base.join("manifest"));
    std::fs::create_dir_all(mdir.join("files")).unwrap();
    let m = Manifest { schema: SCHEMA.into(), server_name: "allow".into(), ..Default::default() };
    std::fs::write(mdir.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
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

    let ticket = |aid: u64| {
        let c = Claims {
            v: 1,
            aid,
            xuid: format!("0009F1{aid:010X}"),
            tag: format!("al{aid}"),
            vip: format!("10.99.0.{}", aid + 1),
            iat: now(),
            exp: now() + 600,
            jti: format!("al{aid}"),
        };
        ticket::sign(&c, &key)
    };
    let hello = |t: String| {
        let (addr, fp) = (gw.addr(), gw.fingerprint().to_string());
        async move {
            let tls = pin::client_config(PinnedCert::from_hex(&fp).unwrap());
            let mut endpoint = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
            endpoint.set_default_client_config(ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls).unwrap())));
            let conn = timeout(STEP, endpoint.connect(addr, "frontier-gateway").unwrap()).await.unwrap().unwrap();
            let (mut s, mut r) = conn.open_bi().await.unwrap();
            write_control(&mut s, &Control::Hello { proto: PROTO, launcher_version: "0.1.0-alpha.5".into(), ticket: t }).await.unwrap();
            let reply = timeout(STEP, read_control(&mut r)).await.expect("an answer in time").unwrap().expect("a frame");
            conn.close(0u32.into(), b"test");
            reply
        }
    };
    let set = |json: Option<&str>, age: u64| {
        let p = mdir.join(allow_list::FILE);
        match json {
            None => {
                let _ = std::fs::remove_file(&p);
            }
            Some(j) => {
                std::fs::write(&p, j).unwrap();
                std::fs::File::options().write(true).open(&p).unwrap().set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
            }
        }
    };
    let closed = |c: &Control| matches!(c, Control::Error { code, .. } if code == allow_list::CODE);

    assert!(matches!(hello(ticket(5)).await, Control::Welcome(_)), "no allow.json: open");
    set(Some(r#"{"xuids":["0009F10000000001","0009F10000000002"]}"#), 30);
    assert!(matches!(hello(ticket(1)).await, Control::Welcome(_)));
    assert!(matches!(hello(ticket(2)).await, Control::Welcome(_)));
    let r = hello(ticket(5)).await;
    assert!(matches!(&r, Control::Error { code, message } if code == allow_list::CODE && message == allow_list::DEFAULT_MESSAGE), "{r:?}");
    // a bad ticket is still a bad ticket (the list is checked after the signature)
    assert!(matches!(hello("not a ticket".into()).await, Control::Error { code, .. } if code == "bad_ticket"));
    set(Some("{broken"), 20);
    assert!(matches!(hello(ticket(1)).await, Control::Welcome(_)), "a broken file keeps the last good list");
    assert!(closed(&hello(ticket(5)).await));
    set(None, 0);
    assert!(matches!(hello(ticket(5)).await, Control::Welcome(_)), "the file removed: open again");

    gw.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}
