//! BAP control over TCP (handlers/bap.py `_builtin`): 0x10 -> 0x11 (activityhost.resolve_reply's layout with ah_address /
//! ah_port), 0x0C -> 0x0D stand-in, 0x17 with an account the AccountLookup knows; `LinkHandle::set_xuid` re-files the
//! link in the Directory under the account's XUID.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use frontier_connect::bap::signin::ClientEvent;
use frontier_shell::accounts::{AccountLookup, AccountOwner};
use frontier_shell::connect::BapControl;
use frontier_shell::link::LinkHandle;
use frontier_shell::services::Router;
use frontier_shell::wire::{BapMessage, EnvelopeKeys, Frame, SignInClient};
use frontier_shell::TypeRouter;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const X1: &str = "0009F10000000002";

struct Book;
impl AccountLookup for Book {
    fn account_id(&self, platform_id: &[u8]) -> Option<i64> {
        (platform_id[..8] == [0x00, 0x09, 0xF1, 0, 0, 0, 0, 0x03]).then_some(0x0100_0000_0000_0042)
    }
    fn owner(&self, _account_id: i64) -> Option<AccountOwner> {
        None
    }
}

struct Keep {
    inner: TypeRouter,
    links: Mutex<Vec<LinkHandle>>,
}
impl Router for Keep {
    fn link_opened(&self, link: &LinkHandle) {
        self.links.lock().unwrap().push(link.clone());
        self.inner.link_opened(link);
    }
    fn route(&self, link: &LinkHandle, msg: BapMessage) {
        self.inner.route(link, msg)
    }
}

async fn read_raw(s: &mut TcpStream) -> Frame {
    let mut h = [0u8; 6];
    s.read_exact(&mut h).await.unwrap();
    let len = u32::from_be_bytes([h[2], h[3], h[4], h[5]]) as usize;
    let mut payload = vec![0u8; len];
    s.read_exact(&mut payload).await.unwrap();
    Frame {
        frame_type: h[1],
        payload,
    }
}

async fn ask(
    s: &mut TcpStream,
    c: &mut SignInClient,
    msg: u16,
    p: &[u8],
) -> (u16, Option<u16>, Vec<u8>) {
    let (_, f) = c.send(msg, p).unwrap();
    s.write_all(&f).await.unwrap();
    match c.on_frame(&read_raw(s).await).unwrap() {
        ClientEvent::Message {
            header, payload, ..
        } => (header.msg, header.status, payload),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_messages_and_set_xuid() {
    let dir = run_dir("bapctl");
    let keys = EnvelopeKeys {
        aes_key: [0x31; 16],
        hmac_key: [0x32; 16],
    };
    let keep = Arc::new(Mutex::new(None::<Arc<Keep>>));
    let k2 = keep.clone();
    let server = start(
        &dir,
        json!({"identity_from": ["127.0.0.1"]}),
        &[
            r#"bap-gateway.ah_address="10.1.2.3""#,
            "bap-gateway.ah_port=7601",
        ],
        |core| {
            let ctl = Arc::new(BapControl::new(
                core.settings_rx.clone(),
                Arc::new(Book),
                core.log.clone(),
            ));
            let r = Arc::new(Keep {
                inner: TypeRouter::new(ctl),
                links: Mutex::default(),
            });
            *k2.lock().unwrap() = Some(r.clone());
            let mut s = services_with(core, r);
            s.signon = core.signon();
            s
        },
    )
    .await;
    server
        .core
        .signon()
        .write()
        .unwrap()
        .put(b"tok".to_vec(), keys);
    let mut s = connect(server.funnel, Some(X1)).await;
    let mut c = SignInClient::new(keys, b"tok".to_vec(), 1);
    s.write_all(&c.hello()).await.unwrap();
    assert!(matches!(
        c.on_frame(&read_raw(&mut s).await).unwrap(),
        ClientEvent::SignedIn { .. }
    ));

    let (m, st, p) = ask(
        &mut s,
        &mut c,
        0x10,
        &0x1122_3344_5566_7788u64.to_be_bytes(),
    )
    .await;
    assert_eq!((m, st), (0x11, Some(200)));
    assert_eq!(
        p,
        [
            &0x1122_3344_5566_7788u64.to_be_bytes()[..],
            &[10, 1, 2, 3, 0, 0],
            &7601u16.to_be_bytes()
        ]
        .concat()
    );

    let (m, st, p) = ask(&mut s, &mut c, 0x0C, &[4, 0, 0, 0, 0, 0, 0, 0, 9]).await;
    assert_eq!((m, st, p.len()), (0x0D, Some(200), 0));

    let req = [
        &[0x00, 0x01, 0x01, 0xFF][..],
        &[0x00, 0x09, 0xF1, 0, 0, 0, 0, 0x03],
    ]
    .concat();
    let (m, _, p) = ask(&mut s, &mut c, 0x17, &req).await;
    assert_eq!(m, 0x18);
    assert_eq!(
        p[req.len()..],
        0x0100_0000_0000_0042u64.to_be_bytes(),
        "the account of this process (AccountLookup)"
    );

    // set_xuid: the directory files the link under the new player
    let link = keep.lock().unwrap().as_ref().unwrap().links.lock().unwrap()[0].clone();
    assert_eq!(link.set_xuid(Arc::from("0009F10000000003")), None);
    let players = server.core.directory.query(|d| {
        let mut p: Vec<String> = d.players.keys().map(|k| k.to_string()).collect();
        p.sort();
        p
    });
    assert_eq!(players.await.unwrap(), vec!["0009F10000000003".to_string()]);
    assert_eq!(link.xuid().as_deref(), Some("0009F10000000003"));
    drop(s);
    server.shutdown().await;
    let lines = log_lines(&dir);
    let notes: Vec<&str> = events(&lines, "handler")
        .iter()
        .filter_map(|l| l["note"].as_str())
        .collect();
    for n in ["ah_resolve", "ws_subscribe", "ws_reply", "bap_acct_ids"] {
        assert!(notes.contains(&n), "{n}");
    }
    assert!(events(&lines, "unmatched").is_empty());
}
