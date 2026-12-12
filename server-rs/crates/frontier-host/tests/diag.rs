//! ServerRE CX1 (S1): the blackbox (I7) and the `instance` notice (I2) on the real service: two consoles in a shared instance,
//! one's activity-host link closes / one reports a client error -> one `blackbox` line after the delay, with the instance, its
//! events, the drop and the last transfer; every membership change -> each member's `instance` notice.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use frontier_host::diag::{DiagCfg, DiagHandle, NoticeSend, ROLE_BAP, ROLE_LOBBY};
use frontier_host::{Collect, HostService};
use serde_json::{json, Value as J};

fn xuid(acc: i64) -> String {
    format!("0009F100{:08X}", acc)
}

type Sent = Arc<Mutex<Vec<(String, J)>>>;

fn setup() -> (Arc<HostService>, DiagHandle, Arc<Collect>, Sent) {
    let sink = Arc::new(Collect::default());
    let settings = fixture_settings(
        json!({"ah_shared_instance": true, "ah_bubble_protocol": "bt2",
        "ah_entity_index_scheme": "pool", "ah_member_index_reuse": "above", "ah_reservations": true}),
    );
    let svc = service(settings, sink.clone());
    let sent: Sent = Arc::default();
    let s2 = sent.clone();
    let notice: NoticeSend = Arc::new(move |x: &str, m: &J| {
        s2.lock().unwrap().push((x.to_string(), m.clone()));
        1
    });
    let cfg = DiagCfg {
        delay: Duration::from_millis(300),
        ..DiagCfg::default()
    };
    let d = DiagHandle::install(cfg, &svc.registry, sink.clone(), Some(notice));
    (svc, d, sink, sent)
}

async fn two_members(svc: &HostService) -> (Console, Console, u64) {
    let mut a = Console::new(1, 1, 501, Some(&xuid(501)));
    let mut b = Console::new(2, 2, 502, Some(&xuid(502)));
    let m = a.manager_request(40);
    svc.on_message(a.dyn_link(), &m);
    let h = u64::from_be_bytes(a.take()[0].body[1..9].try_into().unwrap());
    let j = a.join(h);
    svc.on_message(a.dyn_link(), &j);
    until("A joined", || a.received() >= 5).await;
    let m = b.manager_request(40);
    svc.on_message(b.dyn_link(), &m);
    b.take();
    let j = b.join(h);
    svc.on_message(b.dyn_link(), &j);
    until("B joined", || b.received() >= 5).await;
    (a, b, h)
}

fn blackboxes(sink: &Collect) -> Vec<(String, J)> {
    sink.notes("blackbox")
        .into_iter()
        .map(|(c, l)| {
            let o: serde_json::Map<String, J> = l
                .fields
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect();
            (c, J::Object(o))
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_member_gets_a_blackbox_and_the_others_an_instance_notice() {
    let (svc, d, sink, sent) = setup();
    let (_a, mut b, h) = two_members(&svc).await;
    // B's last transfer before its drop
    let t = b.transfer(56 << 3, 48 << 3, 2, 4);
    svc.on_message(b.dyn_link(), &t);
    // the instance notices of the two joins (A twice: alone, then with B; the second may wait out A's second)
    until("both instance notices", || {
        let s = sent.lock().unwrap();
        s.iter().any(|(x, m)| *x == xuid(501) && m["members"] == 2)
            && s.iter().any(|(x, m)| *x == xuid(502) && m["members"] == 2)
    })
    .await;
    {
        let s = sent.lock().unwrap();
        let (_, m) = s.iter().find(|(x, _)| *x == xuid(502)).unwrap();
        assert_eq!(m["type"], "instance");
        assert_eq!(m["host_id"], format!("0x{h:016X}"));
        assert_eq!(m["row"], 40);
        assert_eq!(m["member_index"], 1);
        assert_eq!(m["mm_host"], "5c00000000000001");
        assert!(m["generation"].as_u64().unwrap() >= 1);
    }
    // B's console drops: its activity-host link closes, then its gateway link
    svc.on_closed(b.link.id);
    until("B's leave", || {
        sink.notes("ah_instance")
            .iter()
            .any(|(_, l)| l.get("change") == Some(&json!("left")))
    })
    .await;
    d.link_closed(Some(&xuid(502)), "t00002", "ah", "peer closed");
    d.link_closed(Some(&xuid(502)), "t00090", ROLE_BAP, "peer closed");
    until("the blackbox", || !blackboxes(&sink).is_empty()).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let bb = blackboxes(&sink);
    assert_eq!(bb.len(), 1, "one line for the drop: {bb:?}");
    let (conn, l) = &bb[0];
    assert_eq!(conn, "t00002");
    assert_eq!(l["why"], "closed");
    assert_eq!(l["xuid"], xuid(502));
    assert_eq!(l["account_id"], 502);
    assert_eq!(l["character_id"], 5021);
    assert_eq!(l["link"], "t00002");
    assert_eq!(l["instance"]["host_id"], format!("0x{h:016X}"));
    assert_eq!(l["instance"]["key"], json!(["activity", 40]));
    assert_eq!(l["instance"]["members"].as_array().unwrap().len(), 2);
    let ev = l["events"].as_array().unwrap();
    let whats: Vec<&str> = ev.iter().map(|e| e["what"].as_str().unwrap()).collect();
    // the core's leaver purge for B's slots comes with the leave
    assert_eq!(whats, ["join", "join", "purge", "leave"], "{l}");
    assert_eq!(ev[2]["member_index"], 1);
    assert_eq!(ev[3]["reason"], "Closed");
    assert_eq!(ev[3]["account_id"], 502);
    assert_eq!(ev[3]["dt_s"], 0.0);
    let roles: Vec<&str> = l["link_closes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["ah", "bap"]);
    assert_eq!(l["last_transfer"]["dest"], 56 << 3);
    assert_eq!(l["last_transfer"]["sub"], 4);
    assert!(l.to_string().len() < 8192);
    // A, still there, is told the instance has one member now
    until("A's notice after the leave", || {
        sent.lock()
            .unwrap()
            .iter()
            .any(|(x, m)| *x == xuid(501) && m["members"] == 1 && m["member_index"] == 0)
    })
    .await;
    assert_eq!(d.dropped(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_error_gets_a_blackbox_with_the_report() {
    let (svc, d, sink, _sent) = setup();
    let (_a, _b, _h) = two_members(&svc).await;
    d.notice_line(
        &xuid(501),
        &json!({"reply": "where", "req": 3, "ok": true, "x": 10.0, "y": 20.0, "z": 30.0}),
    );
    d.notice_line(&xuid(501), &json!({"reply": "teleport", "ok": true}));
    d.client_error(&xuid(501), "t00077", Some(31), Some(111), Some(229));
    until("the blackbox", || !blackboxes(&sink).is_empty()).await;
    let (conn, l) = blackboxes(&sink).remove(0);
    assert_eq!(conn, "t00077");
    assert_eq!(l["why"], "client_error");
    assert_eq!(l["last_client_error"]["state"], 31);
    assert_eq!(l["last_client_error"]["reason"], 111);
    assert_eq!(l["last_where"]["z"], 30.0);
    assert_eq!(l["instance"]["members"].as_array().unwrap().len(), 2);
    assert_eq!(l["drops_nearby"], json!([]));
}

/// A gateway / lobby close of a console that is in no instance (it left by kind 14) makes no line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_leave_request_then_closes_makes_no_blackbox() {
    let (svc, d, sink, _sent) = setup();
    let (_a, mut b, _h) = two_members(&svc).await;
    let l = b.leave();
    svc.on_message(b.dyn_link(), &l);
    until("B left", || {
        sink.notes("ah_instance")
            .iter()
            .any(|(_, l)| l.get("change") == Some(&json!("left")))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    d.link_closed(Some(&xuid(502)), "t00030", ROLE_LOBBY, "peer closed");
    d.link_closed(Some(&xuid(502)), "t00031", ROLE_BAP, "peer closed");
    svc.on_closed(b.link.id);
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(blackboxes(&sink).is_empty(), "{:?}", blackboxes(&sink));
}
