//! The notice hub over the real notice port (notice_x360.py `Hub` behaviour): a player's Xenia (SRX1 + hello) gets a pushed
//! message, a show / cancel, a request whose reply goes to the callback (a reply from another player's connection is
//! refused, a missing one times out with None), client events go to the subscribers, the NT policy holds a brief behind a
//! live banner and drops status notices, and the admin channel stays shut unless `admin: true`.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use frontier_shell::notice_hub::{EventFn, NoticeHub};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const P1: &str = "0009F10000000002";
const P2: &str = "0009F10000000003";

struct Client {
    rd: BufReader<tokio::net::tcp::OwnedReadHalf>,
    wr: tokio::net::tcp::OwnedWriteHalf,
}

impl Client {
    async fn open(port: u16, xuid: &str) -> Client {
        let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (rd, mut wr) = s.into_split();
        wr.write_all(format!("SRX1 XUID {xuid}\n{{\"hello\": {{\"player\": \"{xuid}\", \"caps\": [\"markers\"]}}}}\n").as_bytes())
            .await
            .unwrap();
        Client {
            rd: BufReader::new(rd),
            wr,
        }
    }
    async fn line(&mut self) -> Option<Value> {
        let mut l = String::new();
        // generous: under a loaded machine (parallel cargo builds) a line can take well over a second; a missing line still fails
        match tokio::time::timeout(Duration::from_secs(10), self.rd.read_line(&mut l)).await {
            Ok(Ok(n)) if n > 0 => serde_json::from_str(&l).ok(),
            _ => None,
        }
    }
    async fn send(&mut self, v: Value) {
        self.wr
            .write_all(format!("{v}\n").as_bytes())
            .await
            .unwrap();
    }
}

/// Polls `f` until true, at most 10 s (load-tolerant in place of a fixed sleep; the assertions after it stay exact).
async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..1000 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

async fn wait_for(hub: &NoticeHub, player: &str) {
    for _ in 0..1000 {
        if hub.connections(player) > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{player} never registered");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hub_push_request_events_policy() {
    let dir = run_dir("notice");
    let mut hub_slot = None;
    let server = start(
        &dir,
        json!({}),
        &[
            r#"bap-gateway.xdr_notice={"host": "127.0.0.1", "port": 0, "identity_from": ["127.0.0.1"]}"#,
            r#"bap-gateway.xdr_notice_policy={"on": true}"#,
        ],
        |core| {
            let hub = NoticeHub::new(core.notice.clone(), core.settings_rx.clone(), core.log.clone());
            hub_slot = Some(hub.clone());
            let mut s = frontier_shell::Services::stubs(&core.log);
            s.notice = Arc::new(hub);
            s
        },
    )
    .await;
    let hub = hub_slot.unwrap();
    let port = server.notice.unwrap().port();
    let mut c1 = Client::open(port, P1).await;
    let mut c2 = Client::open(port, P2).await;
    wait_for(&hub, P1).await;
    wait_for(&hub, P2).await;
    // the hello's caps can land a moment after the connection counts
    until("both hellos read", || {
        !hub.caps(P1).is_empty() && !hub.caps(P2).is_empty()
    })
    .await;
    assert_eq!(hub.caps(P1), vec!["markers".to_string()]);

    // a push: only the player's own connection
    assert_eq!(hub.send(P1, &json!({"type": "markers", "list": []})), 1);
    assert_eq!(hub.send(P1, &json!({"no": "type"})), 0);
    assert_eq!(c1.line().await.unwrap()["type"], "markers");

    // the policy: a world banner, then an action brief waits for it, a status notice is not sent
    assert_eq!(
        hub.show(
            P1,
            "armed",
            "ENTERING THE WALL",
            "",
            Some(1.0),
            0.0,
            "default",
            None
        ),
        1
    );
    let b = c1.line().await.unwrap();
    assert_eq!(
        (b["type"].as_str(), b["countdown_s"].as_f64()),
        (Some("show"), Some(1.0))
    );
    assert_eq!(
        hub.show(
            P1,
            "fireteam_x",
            "ONLY THE LEADER",
            "Long reason. More text",
            None,
            9.0,
            "default",
            None
        ),
        0
    );
    assert_eq!(
        hub.show(
            P1,
            "prog_gear_ready",
            "UPGRADE READY",
            "x",
            None,
            5.0,
            "default",
            None
        ),
        0
    );
    let brief = c1
        .line()
        .await
        .expect("the deferred brief after the banner's 2 s");
    assert_eq!(
        (
            brief["id"].as_str(),
            brief["style"].as_str(),
            brief["ttl_s"].as_f64()
        ),
        (Some("fireteam_x"), Some("brief"), Some(3.0))
    );
    assert_eq!(brief["sub"], "Long reason. More text"); // fits brief_sub_chars (56): kept whole
    assert_eq!(hub.cancel(P1, Some("armed")), 1);
    assert_eq!(
        c1.line().await.unwrap(),
        json!({"type": "cancel", "id": "armed"})
    );

    // a request: P2's connection cannot answer P1's; P1's answer reaches the callback
    let got: Arc<Mutex<Vec<Option<Value>>>> = Arc::default();
    let g = got.clone();
    let req = hub.request(
        P1,
        "where",
        None,
        Some(Box::new(move |r| g.lock().unwrap().push(r))),
        Duration::from_secs(5),
    );
    assert!(req > 0);
    let sent = c1.line().await.unwrap();
    assert_eq!(
        (sent["type"].as_str(), sent["req"].as_u64()),
        (Some("where"), Some(req))
    );
    // P2's (foreign) reply first, and only once it was refused P1's: two connections' lines have no order between them under
    // load (P1's first would remove the request and P2's would count as late, not foreign)
    c2.send(json!({"reply": "where", "req": req, "x": 0})).await;
    until("P2's reply refused as foreign", || {
        hub.counts()
            .reply_foreign
            .load(std::sync::atomic::Ordering::Relaxed)
            >= 1
    })
    .await;
    assert!(
        got.lock().unwrap().is_empty(),
        "a foreign reply never reaches the callback"
    );
    c1.send(json!({"reply": "where", "req": req, "x": 1})).await;
    until("P1's reply at the callback", || {
        !got.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(got.lock().unwrap().len(), 1);
    assert_eq!(got.lock().unwrap()[0].as_ref().unwrap()["x"], 1);
    assert_eq!(
        hub.counts()
            .reply_foreign
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    // no answer: None after the timeout
    let g = got.clone();
    hub.request(
        P2,
        "where",
        None,
        Some(Box::new(move |r| g.lock().unwrap().push(r))),
        Duration::from_millis(100),
    );
    let _ = c2.line().await;
    until("the timed-out request's callback", || {
        got.lock().unwrap().len() >= 2
    })
    .await;
    assert_eq!(got.lock().unwrap().len(), 2);
    assert!(got.lock().unwrap()[1].is_none());
    assert_eq!(
        hub.request(
            "0009F100000000FF",
            "where",
            None,
            None,
            Duration::from_secs(1)
        ),
        0,
        "not connected"
    );

    // client events -> subscribers
    let ev: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let e = ev.clone();
    let f: EventFn =
        Arc::new(move |p: &str, m: &Value| e.lock().unwrap().push((p.to_string(), m.clone())));
    hub.subscribe("prompt_done", "test", Some(f));
    c2.send(json!({"event": "prompt_done", "id": "tok"})).await;
    until("the event at the subscriber", || {
        !ev.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(
        ev.lock().unwrap().clone(),
        vec![(P2.to_string(), json!({"event": "prompt_done", "id": "tok"}))]
    );

    // the admin channel is off without admin: true
    let mut a = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    a.write_all(b"{\"admin\": \"show\", \"player\": \"0009F10000000002\", \"title\": \"X\"}\n")
        .await
        .unwrap();
    let mut r = BufReader::new(a);
    let mut l = String::new();
    tokio::time::timeout(Duration::from_secs(10), r.read_line(&mut l))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&l).unwrap(),
        json!({"reply": "show", "refused": true})
    );

    server.shutdown().await;
    let lines = log_lines(&dir);
    let notices: Vec<&Value> = events(&lines, "handler")
        .into_iter()
        .filter(|l| l["note"] == "notice")
        .collect();
    assert!(notices
        .iter()
        .any(|l| l["what"] == "policy" && l["deferred"] == true));
    assert!(notices
        .iter()
        .any(|l| l["what"] == "policy" && l["form"] == "none"));
    assert!(notices.iter().all(|l| l["conn"] == "hub"));
}
