//! Truncated, mutated and random input never panics (ARCHITECTURE.md section 4): every decoder and state machine of the crate
//! is fed garbage, whole streams cut at every byte, and real frames with bytes flipped. A deterministic xorshift generator so
//! a failure reproduces.

use frontier_connect::bap::crypto::{envelope_open, EnvelopeKeys, GcmSession, Side};
use frontier_connect::bap::link::{
    acct_reply, auto_account_id, client_error_report, config_reply, describe, AcctLookup,
};
use frontier_connect::bap::signin::{
    parse_hello, LinkOutput, OutMessage, ReplySource, SignInClient, SignInConfig, SignInServer,
    SignonRegistry,
};
use frontier_connect::bap::{parse_inner, BapDecoder, Decoded, Frame};
use frontier_connect::http::auth::{auth_reply, AuthConfig};
use frontier_connect::http::manifest::{parse as manifest_parse, render};
use frontier_connect::http::signon::{add_slots, parse_slots};
use frontier_connect::http::HttpConn;
use frontier_connect::lobby::directory::{FindFilters, MatchDirectory};
use frontier_connect::lobby::ps3::{parse_client_auth, unseal, LobbyPs3Link, Ps3Config};
use frontier_connect::lobby::tasks::{parse_task, parse_typed};
use frontier_connect::lobby::x360::{LobbyX360Link, X360Config};
use frontier_connect::sniff::{sniff, SniffConfig};
use frontier_connect::srx1::{parse_preamble, parse_srx1};
use frontier_connect::{pb, FixedEntropy};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn bytes(&mut self, max: usize) -> Vec<u8> {
        let n = self.below(max + 1);
        (0..n).map(|_| self.next() as u8).collect()
    }
    fn mutate(&mut self, seed: &[u8]) -> Vec<u8> {
        let mut b = seed.to_vec();
        for _ in 0..1 + self.below(4) {
            match self.below(4) {
                0 if !b.is_empty() => {
                    let i = self.below(b.len());
                    b[i] = self.next() as u8;
                }
                1 if !b.is_empty() => {
                    let i = self.below(b.len());
                    b.truncate(i);
                }
                2 => {
                    let i = self.below(b.len() + 1);
                    b.insert(i, self.next() as u8);
                }
                _ => {
                    let i = self.below(b.len() + 1);
                    let extra = self.bytes(8);
                    b.splice(i..i, extra);
                }
            }
        }
        b
    }
}

const KEYS: EnvelopeKeys = EnvelopeKeys {
    aes_key: [3; 16],
    hmac_key: [5; 16],
};

/// A real sign-in stream: the client's frames for a whole session.
fn client_stream() -> Vec<u8> {
    let mut c = SignInClient::new(KEYS, vec![9; 32], 1);
    let mut out = c.hello();
    let mut reg = SignonRegistry::new();
    reg.put(vec![9; 32], KEYS);
    let mut s = SignInServer::new(SignInConfig::default());
    let mut d = BapDecoder::new();
    let mut e = FixedEntropy::new(1);
    let mut cd = BapDecoder::new();
    for o in d.push_frames(&out.clone()) {
        let Decoded::Frame(f) = o else { panic!() };
        for x in s.on_frame(&f, &reg, &mut e, 0.0) {
            if let LinkOutput::Send(b) = x {
                for y in cd.push_frames(&b) {
                    let Decoded::Frame(f) = y else { panic!() };
                    c.on_frame(&f).unwrap();
                }
            }
        }
    }
    for (m, p) in [
        (0x79u16, vec![]),
        (0x12E, vec![0; 40]),
        (0xFA, vec![]),
        (0x0A, vec![5, 0xDD, 0]),
        (0x17, vec![0, 1, 1, 0xFF, 0, 9, 0, 0, 0, 0xD3, 0x57, 0x71]),
    ] {
        out.extend(c.send(m, &p).unwrap().1);
    }
    out
}

#[test]
fn line_parsers_and_sniff() {
    let mut r = Rng(0x9E3779B97F4A7C15);
    let cfg = SniffConfig::default();
    for i in 0..20_000 {
        let d = if i % 2 == 0 {
            r.mutate(b"SRX1 XUID 0009F10000000002\nSRE1 TCP 1.2.3.4 80 - 0\n")
        } else {
            r.bytes(80)
        };
        let _ = parse_srx1(&d);
        let _ = parse_preamble(&d);
        let _ = sniff(&d, r.next() as u16, &cfg, i % 3 == 0);
    }
}

#[test]
fn bap_stream_truncated_and_mutated() {
    let stream = client_stream();
    let mut reg = SignonRegistry::new();
    reg.put(vec![9; 32], KEYS);
    let mut r = Rng(42);
    // every prefix, then a stream with mutations, fed in random chunks
    for cut in 0..=stream.len() {
        run_server(&stream[..cut], &reg, &mut r);
    }
    for _ in 0..3000 {
        let s = r.mutate(&stream);
        run_server(&s, &reg, &mut r);
    }
    for _ in 0..3000 {
        let s = r.bytes(300);
        run_server(&s, &reg, &mut r);
    }
}

fn run_server(stream: &[u8], reg: &SignonRegistry, r: &mut Rng) {
    let mut s = SignInServer::new(SignInConfig::default());
    let mut d = BapDecoder::new();
    let mut e = FixedEntropy::new(7);
    let mut pos = 0;
    while pos < stream.len() {
        let n = 1 + r.below(64);
        let chunk = &stream[pos..(pos + n).min(stream.len())];
        pos += chunk.len();
        for o in d.push_frames(chunk) {
            let Decoded::Frame(f) = o else { return };
            for x in s.on_frame(&f, reg, &mut e, 0.0) {
                if let LinkOutput::Message(m) = x {
                    let _ = describe(m.header.msg, &m.payload);
                    let built = acct_reply(&m.payload, |p| AcctLookup {
                        account_id: auto_account_id(p),
                        source: "x",
                    })
                    .or_else(|| config_reply(&m.payload, 1, Some(&[1, 2])));
                    let outs: Vec<OutMessage> = built
                        .map(|(b, _)| OutMessage::ok(&m.header, b))
                        .into_iter()
                        .collect();
                    let _ = s.respond(&m, &outs, ReplySource::Builtin, 1.0);
                }
            }
        }
    }
}

#[test]
fn bap_pieces() {
    let mut r = Rng(7);
    let mut g = GcmSession::new(Side::Server, [1; 16], [2; 12]);
    let mut client = SignInClient::new(KEYS, vec![1], 2);
    for _ in 0..20_000 {
        let d = r.bytes(120);
        let _ = parse_inner(&d);
        let _ = parse_hello(&d);
        let _ = envelope_open(&KEYS, &d);
        let _ = g.open(&d);
        let _ = client.on_frame(&Frame {
            frame_type: (r.next() % 4) as u8,
            payload: d.clone(),
        });
        let _ = client_error_report(&d);
        let _ = describe((r.next() % 0x140) as u16, &d);
        let _ = pb::try_decode(&d);
        let _ = pb::top_level(&d);
    }
}

#[test]
fn http_conn_and_services() {
    let mut r = Rng(99);
    let seeds: [&[u8]; 3] = [
        b"POST /SignOn?platform=xenon HTTP/1.1\r\nHost: a\r\nContent-Length: 3\r\n\r\nabcGET /x HTTP/1.1\r\n\r\n",
        b"POST /auth/ HTTP/1.1\r\nTransfer-Encoding: chunked\r\nExpect: 100-continue\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
        b"GET /content_manifest/m.pb HTTP/1.0\r\nConnection: keep-alive\r\n\r\n",
    ];
    for i in 0..10_000 {
        let s = if i % 4 == 0 {
            r.bytes(200)
        } else {
            r.mutate(seeds[i % 3])
        };
        let mut c = HttpConn::new();
        let mut pos = 0;
        while pos < s.len() {
            let n = 1 + r.below(40);
            let _ = c.feed(&s[pos..(pos + n).min(s.len())]);
            pos += n;
        }
        let _ = auth_reply(&s, "h", &AuthConfig::default(), 1);
        let _ = manifest_parse(&s);
        let _ = render(&s, Some("G"), Some(5));
        let _ = add_slots(&s, &[(1, 2, 3)]);
    }
    for v in [
        serde_json::json!([[1, 2], "x", {"row": "a"}, [-1], [1e300, 2], null, [[1]]]),
        serde_json::json!({"a": 1}),
        serde_json::json!(5),
    ] {
        let _ = parse_slots(&v);
    }
}

#[test]
fn lobby_streams() {
    let mut r = Rng(1234);
    let header = [200u8, 0, 0, 0, 0, 0, 1, 0];
    let task = [6u8, 0, 0, 0, 0, 0x8A, 3, 5, 8, 16, 0, 0, 0];
    let create = {
        let mut b = vec![
            0u8, 0x8A, 3, 1, 0x13, 8, 4, 0, 0, 0, 1, 2, 3, 4, 0x13, 8, 6, 0, 0, 0, 0x13, 8, 1, 0,
            0, 0, 7, 8, 40, 0, 0, 0,
        ];
        let mut f = (b.len() as u32).to_le_bytes().to_vec();
        f.append(&mut b);
        f
    };
    let seed = [&header[..], &create, &task, &[0, 0, 0, 0]].concat();
    let x = X360Config {
        find: frontier_connect::lobby::FindConfig {
            others: true,
            wait: 1.0,
            tiebreak: true,
            match_activity: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut dir = MatchDirectory::new();
    for i in 0..5000 {
        let s = if i % 3 == 0 {
            r.bytes(120)
        } else {
            r.mutate(&seed)
        };
        let mut l = LobbyX360Link::new(format!("c{}", i % 7), None, Some(format!("O{}", i % 3)));
        let mut now = i as f64;
        let mut pos = 0;
        while pos < s.len() {
            let n = 1 + r.below(30);
            let mut out = l.feed(
                &s[pos..(pos + n).min(s.len())],
                &x,
                &mut dir,
                &FindFilters::default(),
                now,
            );
            while out.contains(&frontier_connect::lobby::x360::LobbyOutput::FindWait) {
                now += 0.25;
                out = l.retry_find(&x, &mut dir, &FindFilters::default(), now);
            }
            pos += n;
        }
        if i % 5 == 0 {
            let _ = l.close(&x, &mut dir);
        }
        let _ = parse_task(&s);
        let _ = parse_typed(&s, 64);
    }
    // PS3: hello + random frames, every frame kind
    let hello = frontier_connect::unhex("c8000000c8000000d2000000d2000000ffff00004950575e656c737a")
        .unwrap();
    for i in 0..5000 {
        let mut l = LobbyPs3Link::new("p", None);
        let mut e = FixedEntropy::new(3);
        let s = [
            &hello[..],
            &r.mutate(&[&[0x95, 0, 0, 0, 0xAB, 0x82][..], &[0u8; 0x91]].concat()),
        ]
        .concat();
        let s = if i % 2 == 0 { s } else { r.mutate(&s) };
        let _ = l.feed(&s, &Ps3Config::default(), &mut dir, &mut e, 0.0);
        let _ = parse_client_auth(&s);
        let _ = unseal(&[0; 16], &[0; 20], &s);
    }
}
