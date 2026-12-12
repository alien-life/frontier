//! Performance: per-message cost through adapter + instance (decode on the instance, Instance::handle, every output encoded and
//! enveloped) for kinds 21 / 6 / 36, and a 32-console single-instance burst. Release, ignored by default:
//! `CAP=6G server-rs/tools/capped.sh cargo test -p frontier-host --release --test perf -- --ignored --nocapture`
//! Kind 6 bodies come from server-rs/corpus/ah/client.jsonl.gz (real, git-ignored) with the corpus slot table (slots.json.gz).

mod common;

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::sync::Arc;
use std::time::Instant;

use common::*;
use frontier_ah::bodies::SlotRef;
use frontier_ah::envelope::{build_client_notification, build_host_notification};
use frontier_codec::Handle;
use frontier_host::adapter::{AdapterCtx, Encoder, LinkAdapter};
use frontier_host::content::ScenarioDumps;
use frontier_instance::{
    Input, Instance, InstanceConfig, InstanceInfo, JoinIdentity, JoinRequest, LinkId, Output,
    ScenarioInfo,
};

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .filter_map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok())
        .collect()
}

fn corpus_dumps() -> ScenarioDumps {
    let mut d = ScenarioDumps::default();
    let p = crate_dir().join("../../corpus/ah/slots.json.gz");
    if let Ok(f) = std::fs::File::open(p) {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(f), &mut text).unwrap();
        let j: serde_json::Value = serde_json::from_str(&text).unwrap();
        let h = |x: &serde_json::Value| {
            x.as_str()
                .map(|s| Handle(u32::from_str_radix(s, 16).unwrap()))
        };
        for (k, v) in j.as_object().unwrap() {
            let p: Vec<&str> = k.split('/').collect();
            let slot = SlotRef::new(
                u32::from_str_radix(p[0], 16).unwrap(),
                p[1].parse().unwrap(),
                p[2].parse().unwrap(),
            );
            d.defs.insert(slot, (h(&v[0]), h(&v[1])));
        }
    }
    d
}

fn kind6_bodies(n: usize) -> Vec<Vec<u8>> {
    let p = crate_dir().join("../../corpus/ah/client.jsonl.gz");
    let Ok(f) = std::fs::File::open(p) else {
        return Vec::new();
    };
    BufReader::new(flate2::read::GzDecoder::new(f))
        .lines()
        .map_while(Result::ok)
        .filter(|l| l.starts_with("{\"k\":6,"))
        .take(n)
        .filter_map(|l| {
            serde_json::from_str::<serde_json::Value>(&l).ok()?["b"]
                .as_str()
                .map(unhex)
        })
        .collect()
}

struct Rig {
    inst: Instance,
    ctx: AdapterCtx,
    enc: Encoder,
    links: HashMap<LinkId, LinkAdapter>,
    now: u64,
    sent: u64,
}

impl Rig {
    fn new(members: usize) -> Rig {
        let mut info = ScenarioInfo::named("cosmo_patrols_1", 22, 56);
        info.activity_index = 40;
        let mut cfg = InstanceConfig::prod();
        cfg.snapshots = false;
        let inst = Instance::new(
            cfg,
            InstanceInfo {
                host_id: 0x0300_0000_0000_0001,
                scenario: info.clone(),
                wall_offset_ms: 0,
            },
            0,
        );
        let ctx = AdapterCtx {
            schema: schema(),
            dumps: Arc::new(corpus_dumps()),
            scenario: info,
            host_id: 0x0300_0000_0000_0001,
            host_name: b"bench".to_vec(),
            max_log_value: 4096,
            log_hex: false,
            scenario_how: None,
            shared: true,
            settings: Vec::new(),
        };
        let mut r = Rig {
            inst,
            ctx,
            enc: Encoder::default(),
            links: HashMap::new(),
            now: 0,
            sent: 0,
        };
        for i in 0..members {
            let mut c = Console::new(i as u64 + 1, i as u8, 1000 + i as i64, None);
            let join = c.join(0x0300_0000_0000_0001);
            let body = frontier_ah::envelope::parse_client_notification(join.payload())
                .unwrap()
                .body
                .to_vec();
            let link = LinkId(i as u64 + 1);
            r.links.insert(
                link,
                LinkAdapter {
                    join_body: body,
                    session: 1,
                    ..LinkAdapter::default()
                },
            );
            let id = JoinIdentity::from_image(&c.identity());
            r.run(Input::Join(JoinRequest {
                link,
                identity: id,
                session: 0x0300_0000_0000_0001,
            }));
        }
        r
    }

    fn run(&mut self, input: Input) {
        self.now += 1;
        for o in self.inst.handle(self.now, input) {
            if let Output::Send { to, msg } = o {
                if let Some(l) = self.links.get_mut(&to) {
                    if let Ok(e) = self.enc.encode(&self.ctx, l, &msg) {
                        l.push_id += 1;
                        let p = build_host_notification(1, e.kind, &e.body).unwrap();
                        let line = Encoder::send_line(&self.ctx, l, &e, p.len(), false);
                        std::hint::black_box((p, line));
                        self.sent += 1;
                    }
                }
            }
        }
    }

    /// one 0x08 payload of a member, as the actor handles it
    fn client(&mut self, link: LinkId, payload: &[u8]) {
        let l = self.links.get_mut(&link).unwrap();
        let (msg, line) = l.decode(&self.ctx, 1, payload);
        std::hint::black_box(line);
        if let Some(msg) = msg {
            self.run(Input::Client { link, msg });
        }
    }
}

fn per_msg(name: &str, n: usize, t: std::time::Duration, sent: u64) {
    eprintln!(
        "{name:<44} {:>9.1} us/message  ({n} messages, {sent} host messages out)",
        t.as_secs_f64() * 1e6 / n as f64
    );
}

#[test]
#[ignore]
fn per_message_cost_and_a_32_console_burst() {
    // kind 36 (acks) on a 2-member instance
    let mut r = Rig::new(2);
    let mut c = Console::new(1, 0, 1000, None);
    let acks: Vec<Vec<u8>> = (1..=2000)
        .map(|g| c.ack(g).inbound.payload.clone())
        .collect();
    let t = Instant::now();
    for a in &acks {
        r.client(LinkId(1), a);
    }
    per_msg(
        "kind 36 membership_acknowledgement",
        acks.len(),
        t.elapsed(),
        r.sent,
    );

    // kind 6 (real bodies, the corpus slot table)
    let k6 = kind6_bodies(5000);
    if !k6.is_empty() {
        let mut r = Rig::new(2);
        let pl: Vec<Vec<u8>> = k6
            .iter()
            .map(|b| build_client_notification(6, Some(0), b))
            .collect();
        let t = Instant::now();
        for p in &pl {
            r.client(LinkId(1), p);
        }
        per_msg(
            "kind 6 sensor_sense_update (real bodies)",
            pl.len(),
            t.elapsed(),
            r.sent,
        );
    }

    // kind 21 naming a destination: the ack membership to every member, encoded per member
    for members in [2usize, 8, 19] {
        let mut r = Rig::new(members);
        let mut c = Console::new(1, 0, 1000, None);
        let recs: Vec<Vec<u8>> = (0..400)
            .map(|i| {
                c.transfer(
                    if i % 2 == 0 { 56 } else { 104 },
                    -1,
                    (i % 250 + 1) as u8,
                    2,
                )
                .inbound
                .payload
                .clone()
            })
            .collect();
        r.sent = 0;
        let t = Instant::now();
        for p in &recs {
            r.client(LinkId(1), p);
        }
        per_msg(
            &format!("kind 21 transfer record, {members} members"),
            recs.len(),
            t.elapsed(),
            r.sent,
        );
    }

    // a burst: every console of a full instance (19 = the client's membership scan, MAX_ENTRIES) sends one transfer record at once
    // (as after an order) -> 19 x 19 memberships. 32 consoles cannot share one instance (the router opens the next one)
    let mut r = Rig::new(19);
    let mut burst = Vec::new();
    for i in 0..19u64 {
        let mut c = Console::new(i + 1, i as u8, 1000 + i as i64, None);
        burst.push((
            LinkId(i + 1),
            c.transfer(56, -1, 1, 4).inbound.payload.clone(),
        ));
    }
    r.sent = 0;
    let t = Instant::now();
    for (l, p) in &burst {
        r.client(*l, p);
    }
    let e = t.elapsed();
    eprintln!(
        "19-console burst: 19 transfer records -> {} host messages in {:.2} ms ({:.1} us per record; the last console's ack \
         is out {:.2} ms after the first record arrived)",
        r.sent,
        e.as_secs_f64() * 1e3,
        e.as_secs_f64() * 1e6 / 19.0,
        e.as_secs_f64() * 1e3
    );
}
