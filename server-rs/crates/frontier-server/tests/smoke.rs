//! The integration gate (V1): the real binary on 127.0.0.1 with a temp run dir and the 360 world's composed rules
//! (XeniaDestiny/server/run.sh's composition: destiny_re rules.json + rules_patch_x360.json + settings_x360.txt), driven by a
//! scripted console:
//!
//! 1. the `ready` file appears (listening), with the funnel and notice ports;
//! 2. the gateway's SRX1 line + HTTP sign-on (the reply's ticket = the keys and token for the BAP hello);
//! 3. the Demonware lobby on port 1020 (funnel preamble): header -> the connection-id frame;
//! 4. Demonware auth (HTTP) and the content manifest;
//! 5. BAP sign-in with W1's SignInClient (hello 0x19 -> 0x1A; 0x79, 0x12E), then BAP control: client_config 0x12 -> 0x13,
//!    the 360's acct_id_trans 0x17 -> 0x18 = "signed in";
//! 6. a notice client (SRX1 + hello) is registered by the hub;
//! 7. SIGTERM: exit 0, `stop` logged, the ready file removed.
//!
//! `console_logs_in_to_orbit`: the same binary with V4's WorldServer wired: the Python reference scenario "tcp_flow"
//! (frontier-world tests/data/py_vectors.json.gz: 503 login -> account -> roster -> character -> orbit) over BAP; every
//! answer and push equal to the Python's, the account in the state file after SIGTERM.
//!
//! Extend here when the activity host lands (V2: hello kind 2 on a second link, 0x06 launch, join_result).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use frontier_connect::bap::link::auto_account_id;
use frontier_connect::bap::signin::ClientEvent;
use frontier_connect::bap::{BapDecoder, Decoded, EnvelopeKeys, Frame, SignInClient};
use frontier_connect::{hex, pb};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const ROOT: &str = "/home/cats/Documents/Development/Destiny";
const XUID: &str = "0009F10000000002";

struct Proc(Child);
impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run_dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("frontier-smoke-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn start(dir: &Path) -> (Proc, Value) {
    let cfg = dir.join("config.json");
    std::fs::write(
        &cfg,
        serde_json::to_vec(&json!({"tcp_port": 0, "identity_from": ["127.0.0.1"], "rules_reload_s": 0, "sniff_timeout": 0.5,
                                   "path_map": {"/rpcs3/": format!("{ROOT}/")}}))
        .unwrap(),
    )
    .unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_frontier-server"))
        .args(["--run-dir", &dir.display().to_string(), "--config", &cfg.display().to_string()])
        .args(["--rules-base", &format!("{ROOT}/destiny_re/server/rules.json")])
        .args(["--rules-patch", &format!("{ROOT}/XeniaDestiny/server/rules_patch_x360.json")])
        .args(["--settings", &format!("{ROOT}/XeniaDestiny/server/settings_x360.txt")])
        .args(["--rule-set", r#"bap-gateway.xdr_notice={"host": "127.0.0.1", "port": 0, "identity_from": ["127.0.0.1"]}"#])
        // settings_x360.txt has ws_persist=true: the accounts go to a file of this run, never the checkout's state
        .args(["--rule-set", &format!("bap-gateway.ws_state_file={}", serde_json::to_string(&dir.join("accounts.json")).unwrap())])
        .env("FRONTIER_CONTENT_ROOT", format!("{ROOT}/destiny_re"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the frontier-server binary");
    let mut p = Proc(child);
    let ready = dir.join("server/ready");
    let t0 = Instant::now();
    while !ready.exists() {
        if let Ok(Some(st)) = p.0.try_wait() {
            let mut err = String::new();
            let _ = p.0.stderr.take().map(|mut e| e.read_to_string(&mut err));
            panic!("the server exited ({st}) before ready: {err}");
        }
        assert!(
            t0.elapsed() < Duration::from_secs(30),
            "no ready file after 30 s"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let r: Value = serde_json::from_slice(&std::fs::read(&ready).unwrap()).unwrap();
    (p, r)
}

async fn conn(port: u16, preamble: Option<(&str, u16)>) -> TcpStream {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.set_nodelay(true).unwrap();
    let mut head = format!("SRX1 XUID {XUID}\n");
    if let Some((ip, p)) = preamble {
        head.push_str(&format!("SRE1 TCP {ip} {p} - 1\n"));
    }
    s.write_all(head.as_bytes()).await.unwrap();
    s
}

async fn http(port: u16, raw: &[u8]) -> (u16, Vec<u8>) {
    let mut s = conn(port, Some(("198.18.0.1", 443))).await;
    s.write_all(raw).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut out)).await;
    let text = String::from_utf8_lossy(&out);
    let status = text
        .split(' ')
        .nth(1)
        .and_then(|x| x.parse().ok())
        .unwrap_or(0);
    let at = out
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(out.len(), |i| i + 4);
    (status, out[at..].to_vec())
}

fn ticket(body: &[u8]) -> (EnvelopeKeys, Vec<u8>) {
    let top = pb::fields(body).unwrap();
    let tk = top.iter().find(|f| f.number == 2).unwrap();
    let pb::FieldValue::Bytes(tk) = &tk.value else {
        panic!("field 2")
    };
    let tf = pb::fields(tk).unwrap();
    let b = |n: u64| match &tf.iter().find(|f| f.number == n).unwrap().value {
        pb::FieldValue::Bytes(b) => b.clone(),
        _ => panic!("field 2.{n}"),
    };
    (
        EnvelopeKeys {
            aes_key: b(2).try_into().unwrap(),
            hmac_key: b(3).try_into().unwrap(),
        },
        b(4),
    )
}

struct Bap {
    s: TcpStream,
    dec: BapDecoder,
    c: SignInClient,
}

impl Bap {
    async fn frame(&mut self) -> Frame {
        let mut buf = [0u8; 4096];
        loop {
            if let Some(d) = self.dec.next_frame() {
                match d {
                    Decoded::Frame(f) => return f,
                    Decoded::Desync { .. } => panic!("desync"),
                }
            }
            let n = tokio::time::timeout(Duration::from_secs(5), self.s.read(&mut buf))
                .await
                .expect("a server frame")
                .unwrap();
            assert!(n > 0, "server closed the link");
            self.dec.push(&buf[..n]);
        }
    }
    /// Sends a request and returns the answer's (msg, id, status, payload).
    async fn ask(&mut self, msg: u16, payload: &[u8]) -> (u16, u32, Option<u16>, Vec<u8>) {
        let (id, f) = self.c.send(msg, payload).unwrap();
        self.s.write_all(&f).await.unwrap();
        let fr = self.frame().await;
        match self.c.on_frame(&fr).unwrap() {
            ClientEvent::Message {
                header, payload, ..
            } => {
                assert_eq!(header.id, id, "the answer to request {id}");
                (header.msg, header.id, header.status, payload)
            }
            other => panic!("{other:?}"),
        }
    }
}

fn log_lines(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("server/server.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn console_reaches_signed_in() {
    let dir = run_dir();
    let (proc_, ready) = start(&dir);
    let port = ready["tcp_port"].as_u64().unwrap() as u16;
    let notice_port = ready["notice_port"]
        .as_u64()
        .expect("the notice listener (xdr_notice)") as u16;

    // 2. sign-on
    let (st, body) = http(port, b"POST /SignOn?platform=xenon&build=41375.14.07.03.1501.live HTTP/1.1\r\nHost: www6.signon.gravityshavings.net\r\nContent-Type: application/x-protobuf\r\nContent-Length: 2\r\nConnection: close\r\n\r\n\x08\x01").await;
    assert_eq!(st, 200, "sign-on");
    let (keys, token) = ticket(&body);

    // 3. the lobby (lsp port 1020)
    let mut lobby = conn(port, Some(("198.19.0.3", 1020))).await;
    lobby
        .write_all(b"\xc8\x00\x00\x00\x00\x00\x01\x00")
        .await
        .unwrap();
    let mut cid = [0u8; 15];
    tokio::time::timeout(Duration::from_secs(5), lobby.read_exact(&mut cid))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        hex(&cid),
        "0b00000000040a0100000000000000",
        "the lobby's connection-id frame"
    );

    // 4. Demonware auth and the content manifest
    let auth = br#"{"title_id":"1096157341","auth_task":"43","iv_seed":"12345","extra_data":"{}"}"#;
    let req = format!("POST /auth/ HTTP/1.1\r\nHost: xb.demonware.net\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", auth.len());
    let (st, body) = http(port, &[req.as_bytes(), auth].concat()).await;
    assert_eq!(st, 200, "Demonware auth");
    let j: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        (j["auth_task"].as_i64(), j["iv_seed"].as_i64()),
        (Some(43), Some(12345))
    );
    let (st, body) = http(port, b"GET /content_manifest/manifest_en.pb HTTP/1.1\r\nHost: www6.signon.gravityshavings.net\r\n\r\n").await;
    assert_eq!(st, 200, "content manifest");
    assert!(frontier_connect::http::manifest::parse(&body)
        .unwrap()
        .guid
        .is_some());

    // 5. BAP sign-in + link-level control
    let mut bap = Bap {
        s: conn(port, Some(("198.19.0.1", 7500))).await,
        dec: BapDecoder::new(),
        c: SignInClient::new(keys, token, 1),
    };
    let hello = bap.c.hello();
    bap.s.write_all(&hello).await.unwrap();
    let f = bap.frame().await;
    assert!(
        matches!(bap.c.on_frame(&f).unwrap(), ClientEvent::SignedIn { .. }),
        "the hello reply opens"
    );
    for (m, p) in [(0x79u16, vec![]), (0x12E, vec![0u8; 40])] {
        let (msg, _, status, _) = bap.ask(m, &p).await;
        assert_eq!((msg, status), (m + 1, Some(200)), "sign-in request 0x{m:X}");
    }
    let (msg, _, status, payload) = bap.ask(0x12, &7u64.to_be_bytes()).await;
    assert_eq!((msg, status), (0x13, Some(200)));
    assert_eq!(
        payload,
        [pb::varint_field(1, 7), pb::varint_field(2, 1)].concat(),
        "client_config 0x13"
    );
    let mut acct = vec![0x00, 0x01, 0x01, 0xFF];
    let xuid = frontier_connect::unhex(XUID).unwrap();
    acct.extend_from_slice(&xuid);
    let (msg, _, status, payload) = bap.ask(0x17, &acct).await;
    assert_eq!((msg, status), (0x18, Some(200)));
    let mut pid = xuid.clone();
    pid.resize(36, 0);
    assert_eq!(
        payload,
        [acct.clone(), auto_account_id(&pid).to_be_bytes().to_vec()].concat(),
        "acct ids 0x18"
    );

    // 6. the notice hub
    let mut n = TcpStream::connect(("127.0.0.1", notice_port))
        .await
        .unwrap();
    n.write_all(format!("SRX1 XUID {XUID}\n{{\"hello\": {{\"player\": \"{XUID}\", \"caps\": [\"markers\"], \"v\": 2}}}}\n").as_bytes())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    // 7. stop
    let pid_ = proc_.0.id().to_string();
    assert!(Command::new("kill")
        .args(["-TERM", &pid_])
        .status()
        .unwrap()
        .success());
    let mut proc_ = proc_;
    let t0 = Instant::now();
    let code = loop {
        if let Some(st) = proc_.0.try_wait().unwrap() {
            break st;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(20),
            "no exit after SIGTERM"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(code.success(), "exit {code}");
    assert!(
        !dir.join("server/ready").exists(),
        "the ready file is removed at stop"
    );
    drop((lobby, n));

    let lines = log_lines(&dir);
    let ev = |e: &str| lines.iter().filter(|l| l["event"] == e).count();
    let note = |n: &str| {
        lines
            .iter()
            .filter(|l| l["event"] == "handler" && l["note"] == n)
            .count()
    };
    assert_eq!(ev("start"), 1);
    assert_eq!(ev("stop"), 1);
    assert!(ev("signal") == 1);
    for n in [
        "signon_reply",
        "dw_lobby_x360_connection_id",
        "dw_auth_reply_x360",
        "manifest_served",
        "bap_hello_reply",
        "bap_client_config",
        "bap_acct_ids",
    ] {
        assert_eq!(note(n), 1, "{n}");
    }
    assert!(
        lines
            .iter()
            .any(|l| l["note"] == "notice" && l["what"] == "hello" && l["player"] == XUID),
        "notice hello"
    );
    let opened = lines
        .iter()
        .find(|l| l["event"] == "tcp_open" && l["orig_port"] == 7500)
        .unwrap();
    assert_eq!(opened["identity"], XUID);
    assert_eq!(ev("unmatched"), 0, "every frame is the bap-gateway rule's");
    let _ = std::fs::remove_dir_all(&dir);
}

fn ws_scenario(name: &str) -> Value {
    let path = format!(
        "{}/../frontier-world/tests/data/py_vectors.json.gz",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut text = String::new();
    flate2::read::GzDecoder::new(std::fs::File::open(path).expect("frontier-world's py_vectors"))
        .read_to_string(&mut text)
        .unwrap();
    let all: Vec<Value> = serde_json::from_str(&text).unwrap();
    all.into_iter()
        .find(|v| v["name"] == name)
        .expect("scenario")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn console_logs_in_to_orbit() {
    let v = ws_scenario("tcp_flow");
    let dir = std::env::temp_dir().join(format!("frontier-smoke-ws-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let state_file = dir.join("accounts.json");
    let mut ws = v["scenario"]["cfg"].as_object().cloned().unwrap();
    ws.insert("ws_persist".into(), json!(true));
    ws.insert(
        "ws_state_file".into(),
        json!(state_file.display().to_string()),
    );
    ws.insert(
        "ws_content_root".into(),
        json!(format!("{ROOT}/destiny_re")),
    );
    // fixed envelope keys on the rule (bap.py envelope_*_key_hex): no sign-on needed for this flow
    ws.insert("envelope_aes_key_hex".into(), json!("11".repeat(16)));
    ws.insert("envelope_hmac_key_hex".into(), json!("22".repeat(16)));
    // X7: control.py's directory as rules.json sets it; the expiry within the test's patience (rules.json: 30 s)
    ws.insert("sandbox_control_dir".into(), json!("{run}/server/control"));
    ws.insert("sandbox_command_timeout".into(), json!(3.0));
    let rules = dir.join("rules.json");
    std::fs::write(&rules, serde_json::to_vec(&json!({"rules": [
        {"name": "bap-gateway", "match": {"proto": "bap"}, "handler": "/rpcs3/XeniaDestiny/server/handlers/bap_x360.py:handle", "settings": ws}]}))
        .unwrap())
    .unwrap();
    let cfg = dir.join("config.json");
    std::fs::write(&cfg, br#"{"tcp_port": 0, "identity_from": ["127.0.0.1"], "identity_required": true, "rules_reload_s": 0, "sniff_timeout": 0.5}"#)
        .unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_frontier-server"))
        .args([
            "--run-dir",
            &dir.display().to_string(),
            "--config",
            &cfg.display().to_string(),
            "--rules",
            &rules.display().to_string(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let p = Proc(child);
    let ready = dir.join("server/ready");
    let t0 = Instant::now();
    while !ready.exists() {
        assert!(t0.elapsed() < Duration::from_secs(30), "no ready file");
        std::thread::sleep(Duration::from_millis(20));
    }
    let r: Value = serde_json::from_slice(&std::fs::read(&ready).unwrap()).unwrap();
    let port = r["tcp_port"].as_u64().unwrap() as u16;

    let xuid = v["scenario"]["steps"][0]["identity"]
        .as_str()
        .unwrap()
        .to_string();
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(format!("SRX1 XUID {xuid}\n").as_bytes())
        .await
        .unwrap();
    let keys = EnvelopeKeys {
        aes_key: [0x11; 16],
        hmac_key: [0x22; 16],
    };
    let mut bap = Bap {
        s,
        dec: BapDecoder::new(),
        c: SignInClient::new(keys, b"any".to_vec(), 1),
    };
    let hello = bap.c.hello();
    bap.s.write_all(&hello).await.unwrap();
    let f = bap.frame().await;
    assert!(matches!(
        bap.c.on_frame(&f).unwrap(),
        ClientEvent::SignedIn { .. }
    ));
    for m in [0x79u16, 0x12E] {
        let (msg, _, st, _) = bap
            .ask(m, &vec![0u8; if m == 0x12E { 40 } else { 0 }])
            .await;
        assert_eq!((msg, st), (m + 1, Some(200)));
    }
    let steps = v["scenario"]["steps"].as_array().unwrap().clone();
    let results = v["result"]["steps"].as_array().unwrap().clone();
    let mut compared = 0;
    for (step, want) in steps.iter().zip(&results) {
        let msg = match step["op"].as_str().unwrap() {
            "req" => 0x0A,
            "sub" => 0x0C,
            _ => 0x0E,
        };
        let (id, frame) = bap
            .c
            .send(
                msg,
                &frontier_connect::unhex(step["hex"].as_str().unwrap()).unwrap(),
            )
            .unwrap();
        bap.s.write_all(&frame).await.unwrap();
        for o in want["outs"].as_array().unwrap() {
            let fr = bap.frame().await;
            let ClientEvent::Message {
                header, payload, ..
            } = bap.c.on_frame(&fr).unwrap()
            else {
                panic!("a message")
            };
            assert_eq!(u64::from(header.msg), o[0].as_u64().unwrap(), "step {step}");
            assert_eq!(header.status.map(u64::from), o[2].as_u64(), "step {step}");
            assert_eq!(hex(&payload), o[3].as_str().unwrap(), "step {step}");
            if header.msg != 0x7B {
                assert_eq!(header.id, id);
            }
            compared += 1;
        }
    }
    assert!(compared >= 12, "{compared} answers / pushes compared");

    // the activity host (V2): a second link (hello kind 2), the launch 0x06 -> 0x07 with a host id, then the join_request (0x08
    // kind 3) naming this player's account and character -> the join burst on 0x09: join_result, entity_slots, membership,
    // activity_state, world_globals (activityhost STEPS)
    let account = &v["result"]["state"]["accounts"][0];
    let (account_id, character_id) = (
        account["account_id"].as_i64().unwrap(),
        account["characters"][0]["id"].as_i64().unwrap(),
    );
    let mut h = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    h.write_all(format!("SRX1 XUID {xuid}\n").as_bytes())
        .await
        .unwrap();
    let mut host = Bap {
        s: h,
        dec: BapDecoder::new(),
        c: SignInClient::new(keys, b"any".to_vec(), 2),
    };
    let hello = host.c.hello();
    host.s.write_all(&hello).await.unwrap();
    let f = host.frame().await;
    assert!(matches!(
        host.c.on_frame(&f).unwrap(),
        ClientEvent::SignedIn { .. }
    ));
    let schema = frontier_codec::Schema::embedded().unwrap();
    let machine = [0x5Cu8, 0, 0, 0, 0, 0, 0, 0x42];
    let mut img = vec![0u8; 0x750];
    img[0xA..0xC].copy_from_slice(&40i16.to_be_bytes());
    img[0x738..0x740].copy_from_slice(&machine);
    let stream = schema
        .encode_image_bytes(
            frontier_codec::Handle(frontier_ah::kinds::def::MANAGER_REQUEST),
            &frontier_codec::Image {
                bytes: img,
                presence: frontier_codec::Presence::all(),
            },
        )
        .unwrap();
    let mut mgr = vec![0u8; 0xC1F];
    mgr[0] = 3;
    mgr[1 + 0x202..1 + 0x204].copy_from_slice(&(stream.len() as u16).to_be_bytes());
    mgr[1 + 0x204..1 + 0x204 + stream.len()].copy_from_slice(&stream);
    let (msg, _, st, reply) = host.ask(0x06, &mgr).await;
    assert_eq!((msg, st, reply.len()), (0x07, Some(200), 137));
    let host_id = u64::from_be_bytes(reply[1..9].try_into().unwrap());
    assert_ne!(host_id, 0);
    let size = schema
        .get(frontier_codec::Handle(
            frontier_ah::kinds::def::JOIN_REQUEST,
        ))
        .unwrap()
        .size as usize;
    let mut join = vec![0u8; size];
    join[8..16].copy_from_slice(&host_id.to_be_bytes());
    join[0x10..0x18].copy_from_slice(&machine);
    join[0x20..0x28].copy_from_slice(&account_id.to_be_bytes());
    join[0x28..0x30].copy_from_slice(&character_id.to_be_bytes());
    let body = schema
        .encode_image_bytes(
            frontier_codec::Handle(frontier_ah::kinds::def::JOIN_REQUEST),
            &frontier_codec::Image {
                bytes: join,
                presence: frontier_codec::Presence::all(),
            },
        )
        .unwrap();
    // 0x08's inner header carries a u64 after the id (zero from the client's senders)
    let mut note = vec![0u8; 8];
    note.extend(frontier_ah::envelope::build_client_notification(
        3,
        Some(0),
        &body,
    ));
    let (_, frame) = host.c.send(0x08, &note).unwrap();
    host.s.write_all(&frame).await.unwrap();
    let mut kinds = Vec::new();
    while kinds.len() < 5 {
        let fr = host.frame().await;
        let ClientEvent::Message {
            header, payload, ..
        } = host.c.on_frame(&fr).unwrap()
        else {
            panic!("a message")
        };
        assert_eq!(header.msg, 0x09);
        let n = frontier_ah::envelope::parse_host_notification(&payload).unwrap();
        assert_eq!(n.session, host_id);
        kinds.push(n.kind);
    }
    assert_eq!(kinds, [4, 0, 11, 1, 2], "the join burst");

    // X7: control.py's control directory through the user's own tool, XeniaDestiny/tools/world_sandbox.py --run <this run>, while the
    // console is in the instance: status (the instance's member row and the signed-in character), a HOST command taken by the instance
    // this character is in, a CHARACTER command (no WorldServer handler yet: control.py's expiry answer), catalog and loot (NOW).
    let (run, cid) = (dir.display().to_string(), character_id.to_string());
    let sandbox = move |args: Vec<String>| {
        let out = Command::new("python3")
            .arg(format!("{ROOT}/XeniaDestiny/tools/world_sandbox.py"))
            .args([
                "--run",
                &run,
                "--raw-player",
                "--player",
                &cid,
                "--wait",
                "10",
            ])
            .args(args)
            .output()
            .expect("python3");
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| {
            json!({"stdout": String::from_utf8_lossy(&out.stdout), "stderr": String::from_utf8_lossy(&out.stderr)})
        });
        (out.status.code(), doc)
    };
    let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let (code, st) = tokio::task::spawn_blocking({
        let s = sandbox.clone();
        let a = a(&["status"]);
        move || s(a)
    })
    .await
    .unwrap();
    assert_eq!(code, Some(0), "{st}");
    let links = st["result"]["host_links"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        links.iter().any(|l| l["character_id"] == character_id),
        "{st}"
    );
    assert!(
        st["result"]["players"]
            .as_array()
            .is_some_and(|p| p.iter().any(|r| r["character_id"] == character_id)),
        "{st}"
    );
    let (code, t) = tokio::task::spawn_blocking({
        let s = sandbox.clone();
        let a = a(&["time", "0.25"]);
        move || s(a)
    })
    .await
    .unwrap();
    assert_eq!(code, Some(0), "the instance takes the host command: {t}");
    assert_eq!(t["result"]["sent_to"]["character_id"], character_id, "{t}");
    let (code, l) = tokio::task::spawn_blocking({
        let s = sandbox.clone();
        let a = a(&["loot", "7ae7a451/1/4", "squad_kill"]);
        move || s(a)
    })
    .await
    .unwrap();
    assert_eq!(
        (code, l["result"]["squad"].clone()),
        (Some(0), json!("7AE7A451/1/4")),
        "{l}"
    );
    let (code, c) = tokio::task::spawn_blocking({
        let s = sandbox.clone();
        let a = a(&["catalog", "1986"]);
        move || s(a)
    })
    .await
    .unwrap();
    assert_eq!(code, Some(0), "{c}");
    assert_eq!(c["result"]["items"][0]["index"], 1986, "{c}");
    let (code, e) = tokio::task::spawn_blocking({
        let s = sandbox.clone();
        let a = a(&["level", "5"]);
        move || s(a)
    })
    .await
    .unwrap();
    // X6b: the WorldServer takes character commands (frontier_world::control_cmd): the console's character is now level 5
    assert_eq!(code, Some(0), "{e}");
    assert_eq!(e["result"]["level"], 5, "{e}");
    let lines = log_lines(&dir);
    assert!(lines
        .iter()
        .any(|l| l["note"] == "sandbox_result" && l["cmd"] == "time" && l["ok"] == true));
    drop(host);
    drop(bap);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(Command::new("kill")
        .args(["-TERM", &p.0.id().to_string()])
        .status()
        .unwrap()
        .success());
    let mut p = p;
    let t0 = Instant::now();
    while p.0.try_wait().unwrap().is_none() {
        assert!(
            t0.elapsed() < Duration::from_secs(20),
            "no exit after SIGTERM"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let doc: Value =
        serde_json::from_slice(&std::fs::read(&state_file).expect("the accounts file")).unwrap();
    let want = &v["result"]["state"]["accounts"][0];
    assert_eq!(doc["accounts"][0]["account_id"], want["account_id"]);
    assert_eq!(
        doc["accounts"][0]["characters"][0]["id"],
        want["characters"][0]["id"]
    );
    eprintln!("login to orbit through the binary: {compared} WorldServer answers / pushes equal to the Python");
    let _ = std::fs::remove_dir_all(&dir);
}

/// ET-1 (XeniaDestiny research/playtest/pt_20261029/NOTES_ET1.md; prod 2026-10-29 21:09:47Z): the console's `error.lost_fireteam`
/// (client_error reason 67 in a BAP 0xAB) after a family-7 claim. The binary with a WorldServer-only rule set (no drop_rejoin: the
/// 0xAB link tap is mounted anyway): login to orbit ("tcp_flow"), a family-7 subscribe on another account's root (the claim clock),
/// the 0xAB -> `fireteam_instance what=lost_fireteam` naming that leader and the claim's age.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_fireteam_report_marks_the_claim() {
    let v = ws_scenario("tcp_flow");
    let dir = std::env::temp_dir().join(format!("frontier-smoke-et1-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut ws = v["scenario"]["cfg"].as_object().cloned().unwrap();
    ws.insert("ws_persist".into(), json!(true));
    ws.insert(
        "ws_state_file".into(),
        json!(dir.join("accounts.json").display().to_string()),
    );
    ws.insert(
        "ws_content_root".into(),
        json!(format!("{ROOT}/destiny_re")),
    );
    ws.insert("envelope_aes_key_hex".into(), json!("11".repeat(16)));
    ws.insert("envelope_hmac_key_hex".into(), json!("22".repeat(16)));
    let rules = dir.join("rules.json");
    std::fs::write(&rules, serde_json::to_vec(&json!({"rules": [
        {"name": "bap-gateway", "match": {"proto": "bap"}, "handler": "/rpcs3/XeniaDestiny/server/handlers/bap_x360.py:handle", "settings": ws}]}))
        .unwrap())
    .unwrap();
    let cfg = dir.join("config.json");
    std::fs::write(&cfg, br#"{"tcp_port": 0, "identity_from": ["127.0.0.1"], "identity_required": true, "rules_reload_s": 0, "sniff_timeout": 0.5}"#)
        .unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_frontier-server"))
        .args([
            "--run-dir",
            &dir.display().to_string(),
            "--config",
            &cfg.display().to_string(),
            "--rules",
            &rules.display().to_string(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let p = Proc(child);
    let ready = dir.join("server/ready");
    let t0 = Instant::now();
    while !ready.exists() {
        assert!(t0.elapsed() < Duration::from_secs(30), "no ready file");
        std::thread::sleep(Duration::from_millis(20));
    }
    let r: Value = serde_json::from_slice(&std::fs::read(&ready).unwrap()).unwrap();
    let port = r["tcp_port"].as_u64().unwrap() as u16;
    let xuid = v["scenario"]["steps"][0]["identity"]
        .as_str()
        .unwrap()
        .to_string();
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(format!("SRX1 XUID {xuid}\n").as_bytes())
        .await
        .unwrap();
    let keys = EnvelopeKeys {
        aes_key: [0x11; 16],
        hmac_key: [0x22; 16],
    };
    let mut bap = Bap {
        s,
        dec: BapDecoder::new(),
        c: SignInClient::new(keys, b"any".to_vec(), 1),
    };
    let hello = bap.c.hello();
    bap.s.write_all(&hello).await.unwrap();
    let f = bap.frame().await;
    assert!(matches!(
        bap.c.on_frame(&f).unwrap(),
        ClientEvent::SignedIn { .. }
    ));
    for m in [0x79u16, 0x12E] {
        bap.ask(m, &vec![0u8; if m == 0x12E { 40 } else { 0 }])
            .await;
    }
    let steps = v["scenario"]["steps"].as_array().unwrap().clone();
    let results = v["result"]["steps"].as_array().unwrap().clone();
    for (step, want) in steps.iter().zip(&results) {
        let msg = match step["op"].as_str().unwrap() {
            "req" => 0x0A,
            "sub" => 0x0C,
            _ => 0x0E,
        };
        let (_, frame) = bap
            .c
            .send(
                msg,
                &frontier_connect::unhex(step["hex"].as_str().unwrap()).unwrap(),
            )
            .unwrap();
        bap.s.write_all(&frame).await.unwrap();
        for _ in want["outs"].as_array().unwrap() {
            let fr = bap.frame().await;
            bap.c.on_frame(&fr).unwrap();
        }
    }
    let account_id = v["result"]["state"]["accounts"][0]["account_id"]
        .as_u64()
        .unwrap();
    // Join Fireteam on another account's root (no fireteam guard composed: the claim is kept)
    let leader: u64 = 0x0100_0000_0000_0042;
    let mut sub = vec![7u8];
    sub.extend(leader.to_be_bytes());
    let (msg, _, st, _) = bap.ask(0x0C, &sub).await;
    assert_eq!((msg, st), (0x0D, Some(200)), "the family-7 subscribe");
    tokio::time::sleep(Duration::from_millis(300)).await;
    // the client's 0xAB datamine record {1: 6, 2: {26: state 35, 27: reason 67}} (21:09:47.454's report)
    let report = [0x08, 0x06, 0x12, 0x06, 0xD0, 0x01, 0x23, 0xD8, 0x01, 0x43];
    assert_eq!(
        frontier_connect::bap::link::client_error_report(&report).and_then(|r| r.reason),
        Some(67)
    );
    let (_, frame) = bap.c.send(0xAB, &report).unwrap();
    bap.s.write_all(&frame).await.unwrap();
    let t0 = Instant::now();
    let line = loop {
        if let Some(l) = log_lines(&dir)
            .into_iter()
            .find(|l| l["note"] == "fireteam_instance" && l["what"] == "lost_fireteam")
        {
            break l;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "no lost_fireteam line; client_error lines: {:?}",
            log_lines(&dir)
                .into_iter()
                .filter(|l| l["note"] == "client_error")
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(line["account_id"], json!(account_id), "{line}");
    assert_eq!(line["leader"], json!(leader), "{line}");
    let age = line["claim_age_s"].as_f64().expect("the claim's age");
    assert!((0.0..10.0).contains(&age), "{line}");
    assert!(log_lines(&dir)
        .iter()
        .any(|l| l["note"] == "client_error" && l["reason"] == 67));
    // ServerRE CX1 (S1, I7): the same report makes one `blackbox` line 5 s later (on by default; in orbit: no instance)
    let t0 = Instant::now();
    let bb = loop {
        if let Some(l) = log_lines(&dir)
            .into_iter()
            .find(|l| l["note"] == "blackbox")
        {
            break l;
        }
        assert!(t0.elapsed() < Duration::from_secs(12), "no blackbox line");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(bb["event"], "handler", "{bb}");
    assert_eq!(bb["why"], "client_error", "{bb}");
    assert_eq!(bb["xuid"], json!(xuid.to_uppercase()), "{bb}");
    assert_eq!(bb["last_client_error"]["reason"], 67, "{bb}");
    assert_eq!(bb["last_client_error"]["state"], 35, "{bb}");
    assert_eq!(bb["instance"], Value::Null, "{bb}");
    assert!(
        t0.elapsed() >= Duration::from_secs(3),
        "the line waits ~5 s after the trigger"
    );
    drop(bap);
    drop(p);
    let _ = std::fs::remove_dir_all(&dir);
}
