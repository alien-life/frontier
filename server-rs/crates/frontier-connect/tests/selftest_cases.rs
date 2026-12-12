//! destiny_re/server/selftest.py checks of this crate's protocols that the transcript and handler replays (vectors.rs,
//! python_ref.rs) do not already cover, ported scenario by scenario.

use frontier_connect::bap::{build_message, encode_frame, BapDecoder, Decoded};
use frontier_connect::http::auth::{auth_reply, AuthConfig};
use frontier_connect::http::{route, HttpConn, HttpEvent, Service};
use frontier_connect::lobby::directory::MatchDirectory;
use frontier_connect::lobby::ps3::{LobbyPs3Link, Ps3Config, Ps3Output, StopAfter};
use frontier_connect::lobby::{accepts, lobby_idle_action, IdleAction, LOBBY_IDLE_TIMEOUT};
use frontier_connect::{unhex, FixedEntropy};

/// selftest `demonware_auth_failcode`: the code setting surfaces as the reply's code.
#[test]
fn demonware_auth_failcode() {
    let cfg = AuthConfig {
        code: 11,
        magic: Some(0x1122_3344),
        ..AuthConfig::ps3()
    };
    let out = auth_reply(
        br#"{"extra_data":"{}","title_id":"5378","auth_task":"18","iv_seed":"7"}"#,
        "x",
        &cfg,
        1,
    )
    .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.response.body).unwrap();
    assert_eq!((out.response.status, v["code"].as_i64()), (200, Some(11)));
}

/// selftest `demonware_lobby_stop_after_header_ack`: the hello is answered, client_auth decoded, nothing more sent.
#[test]
fn lobby_stop_after_header_ack() {
    let v: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(format!(
            "{}/tests/fixtures/lobby_vectors.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap(),
    )
    .unwrap();
    let h = |k: &str| unhex(v[k].as_str().unwrap()).unwrap();
    let cfg = Ps3Config {
        stop_after: Some(StopAfter::HeaderAck),
        ..Ps3Config::default()
    };
    let mut l = LobbyPs3Link::new("c", None);
    let mut dir = MatchDirectory::new();
    let mut e = FixedEntropy::new(0);
    let out = l.feed(&h("hello"), &cfg, &mut dir, &mut e, 0.0);
    assert!(out
        .iter()
        .any(|o| matches!(o, Ps3Output::Send(b) if b.len() == 26)));
    let out = l.feed(&h("client_auth"), &cfg, &mut dir, &mut e, 0.0);
    assert!(!out.iter().any(|o| matches!(o, Ps3Output::Send(_))));
    assert!(out
        .iter()
        .any(|o| matches!(o, Ps3Output::Note(n) if n.name == "dw_lobby_observe_only")));
    // records are still decoded (observe), never answered; keep-alives are not answered either
    let out = l.feed(&[0, 0, 0, 0], &cfg, &mut dir, &mut e, 0.0);
    assert!(!out.iter().any(|o| matches!(o, Ps3Output::Send(_))));
}

/// selftest `demonware_lobby_declines_non_hello` + `demonware_lobby_idle_connection_kept`.
#[test]
fn lobby_declines_non_hello_and_idle_rule() {
    assert!(!accepts(b"GET / HTTP/1.1"));
    assert!(!accepts(b"\x01\x02\x03\x04"));
    assert!(accepts(b"\xc8\x00\x00\x00"));
    assert_eq!(
        lobby_idle_action(11.0, 0, LOBBY_IDLE_TIMEOUT),
        IdleAction::Keep
    );
    assert_eq!(
        lobby_idle_action(LOBBY_IDLE_TIMEOUT + 1.0, 1, LOBBY_IDLE_TIMEOUT),
        IdleAction::Keep
    );
    assert_eq!(
        lobby_idle_action(LOBBY_IDLE_TIMEOUT + 1.0, 0, LOBBY_IDLE_TIMEOUT),
        IdleAction::Close
    );
}

/// selftest `http_post_keepalive_chunked`: a binary chunked body byte-exact, then a keep-alive request on the same link.
#[test]
fn http_post_keepalive_chunked() {
    let body: Vec<u8> = (0..=255u8).collect();
    let mut req = b"POST /auth/ HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
    req.extend(format!("{:x}\r\n", body.len()).bytes());
    req.extend(&body);
    req.extend(b"\r\n0\r\n\r\nGET /SignOn HTTP/1.1\r\nHost: x\r\n\r\n");
    let mut c = HttpConn::new();
    let ev = c.feed(&req);
    let reqs: Vec<_> = ev
        .into_iter()
        .filter_map(|e| {
            if let HttpEvent::Request(r) = e {
                Some(r)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].body, body);
    assert_eq!(
        (route(&reqs[0]), route(&reqs[1])),
        (Service::DemonwareAuth, Service::SignOn)
    );
    assert!(!reqs[0].client_close());
}

/// selftest `bap_framing_and_rules`: frames split across segments and coalesced in one are reassembled; an encrypted frame
/// keeps its tag and body apart.
#[test]
fn bap_framing_split_and_coalesced() {
    let a = build_message(30, 1, &(0..128).collect::<Vec<u8>>(), None, 2);
    let mut d = BapDecoder::new();
    assert!(d.push_frames(&a[..5]).is_empty());
    let got = d.push_frames(
        &[
            &a[5..],
            &build_message(25, 2, b"token", None, 2)[..],
            &build_message(18, 3, b"\xaa\xbb", None, 2),
        ]
        .concat(),
    );
    assert_eq!(got.len(), 3);
    let enc = encode_frame(
        1,
        &[&(0..16).collect::<Vec<u8>>()[..], b"\xde\xad\xbe\xef"].concat(),
    );
    let Decoded::Frame(f) = d.push_frames(&enc).remove(0) else {
        panic!()
    };
    assert_eq!(
        (f.frame_type, &f.payload[16..]),
        (1, &b"\xde\xad\xbe\xef"[..])
    );
}
