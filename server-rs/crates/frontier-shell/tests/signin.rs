//! The BAP sign-in over TCP with W1's frontier-connect on both ends: W1's `SignInClient` plays the console against the shell
//! (reader -> LinkActor with W1's `SignInServer` -> writer). Hello 0x19 -> 0x1A (envelope with the GCM key), the sign-in
//! requests 0x79 / 0x12E answered encrypted, then a WorldServer request (0x0A) routed to the router and its answer
//! (0x0B) sealed back. A client holding other envelope keys cannot open the hello reply.

mod common;

use std::sync::Arc;

use common::*;
use frontier_connect::bap::signin::ClientEvent;
use frontier_shell::wire::{EnvelopeKeys, Frame, SignInClient};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const X1: &str = "0009F10000000002";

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

async fn message(s: &mut TcpStream, c: &mut SignInClient) -> (u8, u16, u32, Option<u16>, Vec<u8>) {
    match c.on_frame(&read_raw(s).await).unwrap() {
        ClientEvent::Message {
            frame_type,
            header,
            payload,
        } => (frame_type, header.msg, header.id, header.status, payload),
        other => panic!("expected a message, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sign_in_handshake_then_a_routed_request_over_tcp() {
    let dir = run_dir("signin");
    let keys = EnvelopeKeys {
        aes_key: [0x11; 16],
        hmac_key: [0x22; 16],
    };
    let router = Arc::new(EchoRouter {
        record: true,
        ..Default::default()
    });
    let r2 = router.clone();
    let mut signon = None;
    let server = start(
        &dir,
        json!({"identity_from": ["127.0.0.1"], "identity_required": true}),
        &[],
        |c| {
            let s = services_with(c, r2);
            signon = Some(s.signon.clone());
            s
        },
    )
    .await;
    signon
        .unwrap()
        .write()
        .unwrap()
        .put(b"token-1".to_vec(), keys);

    let mut s = connect(server.funnel, Some(X1)).await;
    let mut client = SignInClient::new(keys, b"token-1".to_vec(), 1);
    s.write_all(&client.hello()).await.unwrap();
    match client.on_frame(&read_raw(&mut s).await).unwrap() {
        ClientEvent::SignedIn { .. } => {}
        other => panic!("expected the hello reply, got {other:?}"),
    }
    let (id79, f79) = client.send(0x79, &[]).unwrap();
    let (id12e, f12e) = client.send(0x12E, &[0u8; 40]).unwrap();
    s.write_all(&[f79, f12e].concat()).await.unwrap();
    assert_eq!(
        message(&mut s, &mut client).await,
        (1, 0x7A, id79, Some(200), vec![])
    );
    assert_eq!(
        message(&mut s, &mut client).await,
        (1, 0x12F, id12e, Some(200), vec![])
    );
    // a WorldServer request goes to the router; its answer comes back sealed
    let (id_ws, f_ws) = client.send(0x0A, b"\x01\xf7hello").unwrap();
    s.write_all(&f_ws).await.unwrap();
    assert_eq!(
        message(&mut s, &mut client).await,
        (1, 0x0B, id_ws, Some(200), b"\x01\xf7hello".to_vec())
    );
    let seen = router.seen.lock().unwrap().clone();
    assert_eq!(
        seen,
        [("t00001".to_string(), 0x0A, id_ws, b"\x01\xf7hello".to_vec())]
    );
    assert_eq!(router.opened.lock().unwrap().clone(), ["t00001"]);

    // a client with other envelope keys cannot open the hello reply (the server answers with the newest sign-on's keys)
    let mut bad = connect(server.funnel, Some(X1)).await;
    let mut wrong = SignInClient::new(
        EnvelopeKeys {
            aes_key: [9; 16],
            hmac_key: [9; 16],
        },
        b"other".to_vec(),
        1,
    );
    bad.write_all(&wrong.hello()).await.unwrap();
    assert!(wrong.on_frame(&read_raw(&mut bad).await).is_err());
    drop(bad);
    drop(s);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    server.shutdown().await;

    let lines = log_lines(&dir);
    let notes: Vec<_> = events(&lines, "handler")
        .into_iter()
        .filter(|l| l["conn"] == "t00001")
        .collect();
    let names: Vec<&str> = notes.iter().filter_map(|l| l["note"].as_str()).collect();
    assert!(names.contains(&"bap_message"), "{names:?}");
    assert!(notes
        .iter()
        .any(|l| l["note"] == "bap_message" && l["msg"] == 0x0A && l["encrypted"] == true));
    // log_hex is off by default: payload blobs keep their size only
    assert!(
        !lines.iter().any(|l| l.to_string().contains("\"hex\"")),
        "hex in the log with log_hex off"
    );
}
