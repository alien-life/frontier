//! The shell over real TCP on 127.0.0.1: SRX1 + BAP in order through the link actor, the writer answering, identity
//! refusal, connection caps, the queue-full close, HTTP, the notice port, stats and shutdown lines.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const X1: &str = "0009F10000000002";
const X2: &str = "0009F10000000003";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn frames_reach_the_link_actor_in_order_and_the_writer_answers() {
    let dir = run_dir("order");
    let router = Arc::new(EchoRouter {
        record: true,
        ..Default::default()
    });
    let r2 = router.clone();
    let server = start(
        &dir,
        json!({"identity_from": ["127.0.0.1"], "identity_required": true}),
        &[],
        |c| services_with(c, r2),
    )
    .await;
    let mut s = connect(server.funnel, Some(X1)).await;
    // in several writes, one of them splitting a frame
    let all: Vec<u8> = (0..50u32)
        .flat_map(|i| frame(10, i, &i.to_be_bytes()))
        .collect();
    s.write_all(&all[..100]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    s.write_all(&all[100..]).await.unwrap();
    for i in 0..50u32 {
        let (msg, id, rest) = read_frame(&mut s).await.unwrap();
        assert_eq!((msg, id), (11, i));
        assert_eq!(rest, [&[0, 200][..], &i.to_be_bytes()[..]].concat()); // status 200 + echoed body
    }
    let seen = router.seen.lock().unwrap().clone();
    assert_eq!(
        seen.iter().map(|x| x.2).collect::<Vec<_>>(),
        (0..50).collect::<Vec<_>>()
    );
    assert!(seen.iter().all(|x| x.0 == "t00001" && x.1 == 10));
    drop(s);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        router.closed.lock().unwrap().clone(),
        [("t00001".to_string(), "peer closed".to_string())]
    );
    server.shutdown().await;
    let lines = log_lines(&dir);
    let open = events(&lines, "tcp_open");
    assert_eq!(open[0]["identity"], X1);
    assert_eq!(open[0]["listener"], "funnel");
    let close = events(&lines, "tcp_close");
    assert_eq!(close[0]["reason"], "peer closed");
    assert_eq!(close[0]["rx"], all.len()); // the SRX1 line is not counted (server.py reads it before BufSock)
    assert_eq!(
        events(&lines, "bap_frame")
            .iter()
            .filter(|l| l["dir"] == "c2s")
            .count(),
        50
    );
    assert_eq!(
        events(&lines, "bap_frame")
            .iter()
            .filter(|l| l["dir"] == "s2c")
            .count(),
        50
    );
    let st = events(&lines, "bap_link_stats");
    assert_eq!(st.len(), 1);
    assert_eq!(st[0]["frames"], 50);
    assert_eq!(st[0]["out_frames"], 50);
    assert!(st[0]["wait_max_s"].as_f64().unwrap() < 1.0);
    assert!(!dir.join("server/ready").exists());
    assert_eq!(events(&lines, "stop")[0]["clean"], true);
    // the seq of the file is gapless
    for (i, l) in lines.iter().enumerate() {
        assert_eq!(l["seq"], i);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn identity_refusals() {
    let dir = run_dir("ident");
    let server = start(
        &dir,
        json!({"identity_from": ["127.0.0.1"], "identity_required": true}),
        &[],
        stubs,
    )
    .await;
    // no line at all (a BAP frame first), a malformed line, a silent stream
    let mut a = connect(server.funnel, None).await;
    a.write_all(&frame(10, 1, b"x")).await.unwrap();
    let mut b = connect(server.funnel, None).await;
    b.write_all(b"SRX1 XUID nothex\n").await.unwrap();
    let mut c = connect(server.funnel, None).await;
    for s in [&mut a, &mut b, &mut c] {
        assert!(closed_by_server(s, Duration::from_secs(2)).await);
    }
    server.shutdown().await;
    let lines = log_lines(&dir);
    let why: Vec<String> = events(&lines, "refused")
        .iter()
        .map(|l| l["why"].as_str().unwrap_or("").to_string())
        .collect();
    assert!(
        why.contains(&"a malformed identity line".to_string()),
        "{why:?}"
    );
    assert_eq!(
        why.iter()
            .filter(|w| w.starts_with("no identity line"))
            .count(),
        2,
        "{why:?}"
    );
    assert!(events(&lines, "tcp_open").is_empty());
    assert!(events(&lines, "tcp_close").is_empty()); // a refused stream is counted, not opened

    // a stream that is not from the gateway at all
    let dir = run_dir("ident2");
    let server = start(
        &dir,
        json!({"identity_from": ["10.9.9.9"], "identity_required": true}),
        &[],
        stubs,
    )
    .await;
    let mut d = connect(server.funnel, Some(X1)).await;
    assert!(closed_by_server(&mut d, Duration::from_secs(2)).await);
    server.shutdown().await;
    let lines = log_lines(&dir);
    assert_eq!(
        events(&lines, "refused")[0]["why"],
        "not from the gateway (identity_required)"
    );
}

fn stubs(c: &frontier_shell::Core) -> frontier_shell::Services {
    frontier_shell::Services::stubs(&c.log)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connection_caps_per_player_and_total() {
    let dir = run_dir("caps");
    let router = Arc::new(EchoRouter::default());
    let r2 = router.clone();
    let server = start(
        &dir,
        json!({"identity_from": ["127.0.0.1"], "max_connections_per_key": 2, "max_connections": 4}),
        &[],
        |c| services_with(c, r2),
    )
    .await;
    let mut keep = Vec::new();
    for _ in 0..2 {
        let mut s = connect(server.funnel, Some(X1)).await;
        s.write_all(&frame(250, 1, b"")).await.unwrap();
        read_frame(&mut s).await.unwrap(); // up and answering
        keep.push(s);
    }
    let mut third = connect(server.funnel, Some(X1)).await;
    third.write_all(&frame(250, 1, b"")).await.unwrap();
    assert!(closed_by_server(&mut third, Duration::from_secs(2)).await);
    // another player still gets in, up to the total of 4
    for _ in 0..2 {
        let mut s = connect(server.funnel, Some(X2)).await;
        s.write_all(&frame(250, 1, b"")).await.unwrap();
        read_frame(&mut s).await.unwrap();
        keep.push(s);
    }
    let mut fifth = connect(server.funnel, Some(X2)).await;
    assert!(closed_by_server(&mut fifth, Duration::from_secs(2)).await);
    assert_eq!(server.limiter.refusals("max_connections_per_key"), 1);
    assert_eq!(server.limiter.refusals("max_connections"), 1);
    // a slot comes back when its connection ends
    drop(keep.pop());
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut again = connect(server.funnel, Some(X2)).await;
    again.write_all(&frame(250, 2, b"")).await.unwrap();
    assert_eq!(read_frame(&mut again).await.unwrap().1, 2);
    server.shutdown().await;
    let lines = log_lines(&dir);
    let kinds: Vec<_> = events(&lines, "refused")
        .iter()
        .map(|l| l["kind"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(kinds, ["max_connections_per_key", "max_connections"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_link_mailbox_closes_that_link_only() {
    let dir = run_dir("full");
    let router = Arc::new(EchoRouter::default());
    router
        .slow_xuid
        .lock()
        .unwrap()
        .insert(X1.to_string(), Duration::from_millis(50));
    let r2 = router.clone();
    let server = start(
        &dir,
        json!({"identity_from": ["127.0.0.1"], "link_mailbox": 4}),
        &[],
        |c| services_with(c, r2),
    )
    .await;
    let mut slow = connect(server.funnel, Some(X1)).await;
    let mut fine = connect(server.funnel, Some(X2)).await;
    let burst: Vec<u8> = (0..200u32).flat_map(|i| frame(10, i, b"")).collect();
    slow.write_all(&burst).await.unwrap();
    assert!(closed_by_server(&mut slow, Duration::from_secs(5)).await);
    fine.write_all(&frame(10, 7, b"")).await.unwrap();
    assert_eq!(read_frame(&mut fine).await.unwrap().1, 7);
    server.shutdown().await;
    let lines = log_lines(&dir);
    let full = events(&lines, "bap_link_full");
    assert_eq!(full.len(), 1);
    assert_eq!(full[0]["conn"], "t00001");
    let close: Vec<_> = events(&lines, "tcp_close")
        .into_iter()
        .filter(|l| l["conn"] == "t00001")
        .collect();
    assert_eq!(close[0]["reason"], "link mailbox full");
    // the link died before its actor handled a message: the router never saw it open, so it hears no close either
    let closed = router.closed.lock().unwrap().clone();
    assert!(
        closed.iter().all(|(c, _)| c != "t00001")
            || closed.contains(&("t00001".to_string(), "link mailbox full".to_string())),
        "{closed:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_requests_go_to_the_http_service() {
    let dir = run_dir("http");
    let server = start(&dir, json!({}), &[], stubs).await;
    let mut s = connect(server.funnel, None).await;
    s.write_all(b"POST /signon?x=1 HTTP/1.1\r\nHost: gw.example:80\r\nContent-Length: 3\r\n\r\nabcGET /b HTTP/1.1\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut rd = BufReader::new(s);
    let mut status = Vec::new();
    loop {
        let mut line = String::new();
        if rd.read_line(&mut line).await.unwrap() == 0 {
            break;
        }
        if line.starts_with("HTTP/1.1") {
            status.push(line.trim().to_string());
        }
    }
    assert_eq!(status, ["HTTP/1.1 404 Not Found", "HTTP/1.1 404 Not Found"]);
    server.shutdown().await;
    let lines = log_lines(&dir);
    let req = events(&lines, "http_request");
    assert_eq!(req.len(), 2);
    assert_eq!(req[0]["method"], "POST");
    assert_eq!(req[0]["host"], "gw.example");
    assert_eq!(req[0]["body"], json!({"size": 3}));
    assert_eq!(
        events(&lines, "tcp_close")[0]["reason"],
        "closed after response"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notice_port_binds_players_and_routes_lines() {
    let dir = run_dir("notice");
    let server = start(&dir, json!({}), &[r#"bap-gateway.xdr_notice={"host": "127.0.0.1", "port": 0, "identity_from": ["127.0.0.1"]}"#],
                       stubs).await;
    let addr = server.notice.expect("notice listener");
    // a gateway-bound connection, a plain hello, and a hello naming someone else on a bound connection
    let mut a = tokio::net::TcpStream::connect(addr).await.unwrap();
    a.write_all(
        format!(
            "SRX1 XUID {X1}\n{{\"hello\": {{\"player\": \"{X1}\", \"caps\": [\"markers\"]}}}}\n"
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut b = tokio::net::TcpStream::connect(addr).await.unwrap();
    b.write_all(format!("SRX1 XUID {X2}\n{{\"hello\": {{\"player\": \"{X1}\"}}}}\n").as_bytes())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let conns = server.core.notice.clone();
    assert_eq!(conns.players(), [X1, X2]);
    assert_eq!(conns.connections(X1), 1);
    assert_eq!(conns.caps(X1), ["markers"]);
    assert_eq!(
        conns
            .counts
            .hello_foreign
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    assert_eq!(conns.send(X1, &json!({"type": "show", "id": "armed"})), 1);
    let mut line = String::new();
    BufReader::new(&mut a).read_line(&mut line).await.unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line).unwrap()["id"],
        "armed"
    );
    drop(a);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(conns.connections(X1), 0);
    server.shutdown().await;
    let lines = log_lines(&dir);
    let notes: Vec<_> = events(&lines, "handler")
        .into_iter()
        .filter(|l| l["note"] == "notice")
        .collect();
    assert!(notes
        .iter()
        .any(|l| l["what"] == "hello" && l["player"] == X1 && l["conn"] == "hub"));
    assert!(notes
        .iter()
        .any(|l| l["refused"] == true && l["bound"] == X2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_closes_open_links_through_their_path() {
    let dir = run_dir("shutdown");
    let router = Arc::new(EchoRouter::default());
    let r2 = router.clone();
    let server = start(&dir, json!({"identity_from": ["127.0.0.1"]}), &[], |c| {
        services_with(c, r2)
    })
    .await;
    assert!(dir.join("server/ready").exists());
    let mut s = connect(server.funnel, Some(X1)).await;
    s.write_all(&frame(10, 1, b"")).await.unwrap();
    read_frame(&mut s).await.unwrap();
    let dirq = server.core.directory.clone();
    let n = dirq
        .query(|d| (d.links.len(), d.links_of(X1).len()))
        .await
        .unwrap();
    assert_eq!(n, (1, 1));
    server.shutdown().await;
    assert!(closed_by_server(&mut s, Duration::from_secs(1)).await);
    assert_eq!(router.closed.lock().unwrap().len(), 1);
    let lines = log_lines(&dir);
    assert_eq!(events(&lines, "tcp_close")[0]["reason"], "closed");
    let names: Vec<_> = lines
        .iter()
        .map(|l| l["event"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names.first().map(String::as_str), Some("start"));
    assert_eq!(names.last().map(String::as_str), Some("stop"));
    assert!(names.contains(&"ready".to_string()) && names.contains(&"rules_loaded".to_string()));
}
