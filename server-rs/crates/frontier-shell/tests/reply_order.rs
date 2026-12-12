//! CENT-1 (research/release/NOTES_CENT1.md) over TCP, with the services at their real places: BAP control answers 0x17
//! inside the link actor's `route`, a game actor on its own thread answers 0x0A later (the WorldServer's player actor).
//! A client that sends both in one packet must still get 0x0B before 0x18: it takes a response only for its oldest open
//! request and closes with error 0x12 otherwise ("centipede" on prod, 2026-12-03).

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use frontier_actor::{spawn, Addr, MailboxOpts, Placement};
use frontier_connect::bap::signin::ClientEvent;
use frontier_shell::accounts::{AccountLookup, AccountOwner};
use frontier_shell::connect::BapControl;
use frontier_shell::link::LinkHandle;
use frontier_shell::services::Router;
use frontier_shell::wire::{BapMessage, EnvelopeKeys, Frame, SignInClient};
use frontier_shell::{Server, TypeRouter};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const X1: &str = "0009F10000000046";
const WS_REQ: u16 = 0x0A;
const ACCT_REQ: u16 = 0x17;

struct Book;
impl AccountLookup for Book {
    fn account_id(&self, _platform_id: &[u8]) -> Option<i64> {
        Some(0x0100_5204_280B_A1DB)
    }
    fn owner(&self, _account_id: i64) -> Option<AccountOwner> {
        None
    }
}

/// 0x0A to the game actor (None: dropped, no answer call at all), everything else to BAP control.
struct Split {
    ctl: TypeRouter,
    game: Option<Addr<SlowGame>>,
}
impl Router for Split {
    fn link_opened(&self, link: &LinkHandle) {
        self.ctl.link_opened(link);
    }
    fn route(&self, link: &LinkHandle, msg: BapMessage) {
        if msg.msg() == WS_REQ {
            if let Some(g) = &self.game {
                let _ = g.try_send((link.clone(), msg));
            }
            return;
        }
        self.ctl.route(link, msg)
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

async fn next(s: &mut TcpStream, c: &mut SignInClient) -> (u16, u32) {
    match c.on_frame(&read_raw(s).await).unwrap() {
        ClientEvent::Message { header, .. } => (header.msg, header.id),
        other => panic!("{other:?}"),
    }
}

/// A server whose 0x0A answers come `game_delay` after the request (None: never), and a signed-in client.
async fn signed_in(
    tag: &str,
    game_delay: Option<Duration>,
    rule_sets: &[&str],
) -> (std::path::PathBuf, Server, TcpStream, SignInClient) {
    let dir = run_dir(tag);
    let keys = EnvelopeKeys {
        aes_key: [0x31; 16],
        hmac_key: [0x32; 16],
    };
    let server = start(
        &dir,
        json!({"identity_from": ["127.0.0.1"]}),
        rule_sets,
        |core| {
            let ctl = Arc::new(BapControl::new(
                core.settings_rx.clone(),
                Arc::new(Book),
                core.log.clone(),
            ));
            let game = game_delay.map(|delay| {
                spawn(
                    SlowGame { delay },
                    MailboxOpts::new("game", 64).placed(Placement::OwnThread),
                )
                .0
            });
            let mut s = services_with(
                core,
                Arc::new(Split {
                    ctl: TypeRouter::new(ctl),
                    game,
                }),
            );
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
    (dir, server, s, c)
}

fn note_names(dir: &std::path::Path) -> Vec<String> {
    let lines = log_lines(dir);
    events(&lines, "handler")
        .iter()
        .filter_map(|l| l["note"].as_str().map(str::to_string))
        .collect()
}

/// The translation request of the prod log: one 8-byte XUID (the player already online).
fn acct_request() -> Vec<u8> {
    [
        &[0x00, 0x01, 0x01, 0xFF][..],
        &[0x00, 0x09, 0xF1, 0, 0, 0, 0, 0x44],
    ]
    .concat()
}

/// fetch_family and acct_id_trans in one packet (prod conn t05979): 0x0B first, then 0x18.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_packet_with_two_requests_is_answered_in_request_order() {
    let (dir, server, mut s, mut c) =
        signed_in("cent1-order", Some(Duration::from_millis(150)), &[]).await;
    let (ws_id, ws) = c.send(WS_REQ, &[0x00, 0xCE, 0x03]).unwrap();
    let (acct_id, acct) = c.send(ACCT_REQ, &acct_request()).unwrap();
    s.write_all(&[ws, acct].concat()).await.unwrap();

    assert_eq!(
        next(&mut s, &mut c).await,
        (0x0B, ws_id),
        "the reply to the older request first"
    );
    assert_eq!(next(&mut s, &mut c).await, (0x18, acct_id));

    // alone on the link, 0x17 is answered at once (nothing to wait for)
    let (id, f) = c.send(ACCT_REQ, &acct_request()).unwrap();
    let t = Instant::now();
    s.write_all(&f).await.unwrap();
    assert_eq!(next(&mut s, &mut c).await, (0x18, id));
    assert!(
        t.elapsed() < Duration::from_millis(120),
        "{:?}",
        t.elapsed()
    );

    drop(s);
    server.shutdown().await;
    let notes = note_names(&dir);
    for n in ["bap_reply_parked", "bap_reply_unparked", "bap_acct_ids"] {
        assert!(notes.iter().any(|x| x == n), "{n}: {notes:?}");
    }
    assert!(!notes.iter().any(|n| n == "bap_reply_order_timeout"));
}

/// A request that gets no answer call at all holds the later reply only for `reply_order_wait_s`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_without_any_answer_call_delays_later_replies_only_for_the_wait() {
    let (dir, server, mut s, mut c) = signed_in(
        "cent1-timeout",
        None,
        &["bap-gateway.reply_order_wait_s=0.3"],
    )
    .await;
    let (_, ws) = c.send(WS_REQ, &[0x00, 0xCE, 0x03]).unwrap();
    let (acct_id, acct) = c.send(ACCT_REQ, &acct_request()).unwrap();
    let t = Instant::now();
    s.write_all(&[ws, acct].concat()).await.unwrap();
    assert_eq!(next(&mut s, &mut c).await, (0x18, acct_id));
    let waited = t.elapsed();
    assert!(
        waited >= Duration::from_millis(280) && waited < Duration::from_millis(1500),
        "{waited:?}"
    );
    drop(s);
    server.shutdown().await;
    let notes = note_names(&dir);
    for n in ["bap_reply_parked", "bap_reply_order_timeout"] {
        assert!(notes.iter().any(|x| x == n), "{n}: {notes:?}");
    }
}
