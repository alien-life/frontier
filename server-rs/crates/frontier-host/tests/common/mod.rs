//! Fake consoles for the in-process simulation: a [`HostLink`] that records what the host sends, and frontier-ah encoders for
//! what a console sends (0x06, kind 3 / 17 / 21 / 36 / 14 / 6).
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use frontier_ah::client::encode_client_value;
use frontier_ah::envelope::{build_client_notification, parse_host_notification};
use frontier_ah::host::decode_h2c;
use frontier_ah::kinds::def;
use frontier_codec::{Handle, Image, Presence, Schema, Value};
use frontier_connect::bap::{Inbound, InnerHeader};
use frontier_host::{Collect, HostDeps, HostLink, HostService};
use frontier_instance::LinkId;
use frontier_shell::wire::{BapMessage, OutMessage};
use serde_json::{json, Map, Value as J};

pub fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

pub fn schema() -> &'static Schema {
    Schema::embedded().unwrap()
}

/// A console's link: everything the host sent, in order.
pub struct FakeLink {
    pub id: LinkId,
    pub conn: String,
    pub xuid: Option<Arc<str>>,
    pub got: Mutex<Vec<OutMessage>>,
    pub closed: Mutex<Option<String>>,
    /// refuse pushes after this many (a full queue)
    pub cap: Option<usize>,
}

impl HostLink for FakeLink {
    fn id(&self) -> LinkId {
        self.id
    }
    fn conn(&self) -> &str {
        &self.conn
    }
    fn xuid(&self) -> Option<Arc<str>> {
        self.xuid.clone()
    }
    fn respond(&self, _req: &BapMessage, outs: Vec<OutMessage>) -> Result<(), frontier_host::Gone> {
        self.got.lock().unwrap().extend(outs);
        Ok(())
    }
    fn push(&self, out: OutMessage) -> Result<(), frontier_host::Gone> {
        let mut g = self.got.lock().unwrap();
        if self.cap.is_some_and(|c| g.len() >= c) || self.closed.lock().unwrap().is_some() {
            *self.closed.lock().unwrap() = Some("queue full".into());
            return Err(frontier_host::Gone);
        }
        g.push(out);
        Ok(())
    }
    fn close(&self, why: &str) {
        *self.closed.lock().unwrap() = Some(why.into());
    }
}

/// One host message as the console reads it.
#[derive(Debug, Clone)]
pub struct Got {
    pub msg: u16,
    pub kind: u32,
    pub body: Vec<u8>,
}

pub struct Console {
    pub link: Arc<FakeLink>,
    pub machine: [u8; 8],
    pub account: i64,
    pub character: i64,
    next_id: u32,
    seen: usize,
}

impl Console {
    pub fn new(id: u64, machine: u8, account: i64, xuid: Option<&str>) -> Console {
        Console {
            link: Arc::new(FakeLink {
                id: LinkId(id),
                conn: format!("t{id:05}"),
                xuid: xuid.map(Arc::from),
                got: Mutex::new(Vec::new()),
                closed: Mutex::new(None),
                cap: None,
            }),
            machine: [0x5C, 0, 0, 0, 0, 0, 0, machine],
            account,
            character: account * 10 + 1,
            next_id: 1,
            seen: 0,
        }
    }

    pub fn dyn_link(&self) -> Arc<dyn HostLink> {
        self.link.clone()
    }

    fn bap(&mut self, msg: u16, payload: Vec<u8>) -> BapMessage {
        let id = self.next_id;
        self.next_id += 1;
        BapMessage {
            inbound: Inbound {
                header: InnerHeader {
                    msg,
                    id,
                    status: None,
                    extra: if msg == 8 { Some(0) } else { None },
                },
                payload,
                frame_type: 0x20,
                n: id as u64,
            },
            arrived: tokio::time::Instant::now(),
        }
    }

    pub fn identity(&self) -> [u8; 0x28] {
        let mut b = [0u8; 0x28];
        b[..8].copy_from_slice(&self.machine);
        b[0x10..0x18].copy_from_slice(&self.account.to_be_bytes());
        b[0x18..0x20].copy_from_slice(&self.character.to_be_bytes());
        b
    }

    /// BAP 0x06 for an activity index (tag 3, no options, the 0x750-byte request stream).
    pub fn manager_request(&mut self, activity: i16) -> BapMessage {
        self.manager_request_as(activity, false)
    }

    /// BAP 0x06 that also lists this console as its one member (the live console's: member_count +0x410, identity +0x418), so
    /// the host knows the launching character (`launch_view`)
    pub fn manager_request_as(&mut self, activity: i16, member: bool) -> BapMessage {
        let s = schema();
        let mut img = vec![0u8; 0x750];
        img[0xA..0xC].copy_from_slice(&activity.to_be_bytes());
        if member {
            img[0x410..0x414].copy_from_slice(&1u32.to_be_bytes());
            let id = self.identity();
            img[0x418..0x418 + 0x28].copy_from_slice(&id);
        }
        img[0x738..0x740].copy_from_slice(&self.machine);
        let stream = s
            .encode_image_bytes(
                Handle(def::MANAGER_REQUEST),
                &Image {
                    bytes: img,
                    presence: Presence::all(),
                },
            )
            .unwrap();
        let mut p = vec![0u8; 0xC1F];
        p[0] = 3;
        let block = &mut p[1..1 + 0xA1C];
        block[0x202..0x204].copy_from_slice(&(stream.len() as u16).to_be_bytes());
        block[0x204..0x204 + stream.len()].copy_from_slice(&stream);
        self.bap(6, p)
    }

    pub fn notification(&mut self, kind: u32, body: &[u8]) -> BapMessage {
        self.bap(8, build_client_notification(kind, Some(0), body))
    }

    pub fn join(&mut self, session: u64) -> BapMessage {
        let s = schema();
        let size = s.get(Handle(def::JOIN_REQUEST)).unwrap().size as usize;
        let mut img = vec![0u8; size];
        img[0..4].copy_from_slice(&0x1234_5678u32.to_be_bytes());
        img[8..16].copy_from_slice(&session.to_be_bytes());
        img[0x10..0x38].copy_from_slice(&self.identity());
        let body = s
            .encode_image_bytes(
                Handle(def::JOIN_REQUEST),
                &Image {
                    bytes: img,
                    presence: Presence::all(),
                },
            )
            .unwrap();
        self.notification(3, &body)
    }

    /// kind 21 naming a transfer: destination handle, sequence, sub-stage (the +0xB8 block)
    pub fn transfer(
        &mut self,
        destination: i32,
        source: i32,
        sequence: u8,
        sub_stage: i32,
    ) -> BapMessage {
        let v = Value::st([(
            0xB8,
            Value::st([
                (0, Value::st([(0, Value::int(source))])),
                (0xA0, Value::st([(0, Value::int(destination))])),
                (0x140, Value::int(sequence)),
                (0x142, Value::int(sub_stage)),
            ]),
        )]);
        let body = encode_client_value(schema(), 21, &v).unwrap();
        self.notification(21, &body)
    }

    pub fn refresh(&mut self, bubble: i32) -> BapMessage {
        let v = Value::st([(4, Value::int(bubble))]);
        let body = encode_client_value(schema(), 17, &v).unwrap();
        self.notification(17, &body)
    }

    pub fn ack(&mut self, generation: u32) -> BapMessage {
        let body =
            encode_client_value(schema(), 36, &Value::st([(0, Value::int(generation))])).unwrap();
        self.notification(36, &body)
    }

    pub fn leave(&mut self) -> BapMessage {
        let mut img = vec![0u8; 0x10];
        img[8..16].copy_from_slice(&self.machine);
        let body = schema()
            .encode_image_bytes(
                Handle(0x8080_0E84),
                &Image {
                    bytes: img,
                    presence: Presence::all(),
                },
            )
            .unwrap();
        self.notification(14, &body)
    }

    /// Everything received since the last call, decoded to (bap msg, kind, body).
    pub fn take(&mut self) -> Vec<Got> {
        let g = self.link.got.lock().unwrap();
        let out = g[self.seen..]
            .iter()
            .map(|o| {
                if o.msg == 9 {
                    let n = parse_host_notification(&o.payload).unwrap();
                    Got {
                        msg: 9,
                        kind: n.kind,
                        body: n.body.to_vec(),
                    }
                } else {
                    Got {
                        msg: o.msg,
                        kind: u32::MAX,
                        body: o.payload.clone(),
                    }
                }
            })
            .collect();
        self.seen = g.len();
        out
    }

    /// messages received and not taken yet
    pub fn received(&self) -> usize {
        self.link.got.lock().unwrap().len() - self.seen
    }
}

/// The value of a membership body (kind 11).
pub fn membership(body: &[u8]) -> Value {
    let s = schema();
    let img = decode_h2c(s, 11, body).unwrap().unwrap();
    s.image_to_value(Handle(def::MEMBERSHIP), &img).unwrap()
}

pub fn generation(v: &Value) -> u32 {
    v.get(0).and_then(Value::as_int).unwrap() as u32
}

/// The ack rows of a membership value: [(handle, [(member, sequence)])] up to the first unused row.
pub fn ack_rows(v: &Value) -> Vec<(i32, Vec<(u8, u8)>)> {
    let mut out = Vec::new();
    let Some(t) = v.get(0x2E48).and_then(|b| b.get(0)) else {
        return out;
    };
    for i in 0..40u32 {
        let Some(r) = t.get(i * 0xD8) else { break };
        let h = r.get(0).and_then(Value::as_int).unwrap_or(-1) as i32;
        if h < 0 {
            break;
        }
        let acks = r
            .get(0x28)
            .and_then(|x| x.get(0x10))
            .and_then(Value::as_struct)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| Some((*k as u8, v.as_int()? as u8)))
                    .filter(|x| x.1 != 0)
                    .collect()
            })
            .unwrap_or_default();
        out.push((h, acks));
    }
    out
}

pub fn fixture_settings(extra: J) -> Map<String, J> {
    let mut m = json!({
        "ah_scenarios_dir": crate_dir().join("tests/fixtures/scen").display().to_string(),
        "ah_host_name": "frontier_test_host",
    })
    .as_object()
    .unwrap()
    .clone();
    if let J::Object(e) = extra {
        m.extend(e);
    }
    m
}

pub fn service(settings: Map<String, J>, sink: Arc<Collect>) -> Arc<HostService> {
    Arc::new(
        HostService::new(HostDeps {
            settings,
            base: crate_dir(),
            sink,
            bus: None,
            accounts: None,
            share: None,
            // V5's content features on every instance (with the fixture's settings they have no script / sandbox to run)
            features: Some(frontier_host::features::content_features()),
            placement: frontier_actor::Placement::Current,
            instance_mailbox: 4096,
            log_hex: false,
        })
        .unwrap(),
    )
}

/// Waits (real time, bounded) until `f` holds.
pub async fn until(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..400 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("timed out waiting for {what}");
}
