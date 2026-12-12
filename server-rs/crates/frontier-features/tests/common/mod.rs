//! A scene for the content features: an Instance with `for_instance`'s features, synthetic slots / settings / content, and
//! the client's messages (as frontier-instance's tests send them). Everything synthetic: no player data.
#![allow(dead_code)]

use std::sync::Arc;

use frontier_features::{for_instance, ContentStore, FeatureCtx, SlotList};
use frontier_instance::*;
use serde_json::{json, Value};

pub const HOST: u64 = 0x0300_0000_0000_1234;

pub fn machine(n: u8) -> [u8; 8] {
    [0x5c, 0, 0, 0, 0, 0, 0, n]
}

pub fn dump(slots: Value) -> SlotList {
    SlotList::from_dump(&json!({ "slots": slots })).expect("dump")
}

pub fn key(text: &str) -> SlotKey {
    frontier_features::slots::slot_key(&json!(text)).expect("slot")
}

pub struct Scene {
    pub inst: Instance,
    pub now: Millis,
    pub out: Vec<(Millis, Output)>,
    seq: std::collections::BTreeMap<u64, u8>,
}

pub struct Setup {
    pub cfg: InstanceConfig,
    pub scenario: String,
    pub settings: Value,
    pub slots: SlotList,
    pub store: ContentStore,
    pub start_bubble: i32,
    /// InstanceInfo.wall_offset_ms (unix ms = now + this)
    pub wall_offset_ms: i64,
}

impl Setup {
    pub fn new(scenario: &str, settings: Value, slots: SlotList) -> Setup {
        Setup {
            cfg: InstanceConfig {
                idle_interval_ms: 0,
                snapshot_wait_ms: 0,
                ..InstanceConfig::default()
            },
            scenario: scenario.into(),
            settings,
            slots,
            store: ContentStore::new(),
            start_bubble: 7 << 3,
            wall_offset_ms: 1_700_000_000_000,
        }
    }

    pub fn solo(mut self) -> Setup {
        self.cfg.mode = Mode::Solo;
        self
    }

    pub fn build(self) -> Scene {
        let info = InstanceInfo {
            host_id: HOST,
            scenario: ScenarioInfo::named(&self.scenario, 64, self.start_bubble),
            wall_offset_ms: self.wall_offset_ms,
        };
        let mut inst = Instance::new(self.cfg, info, 1000);
        let ctx = FeatureCtx {
            scenario: self.scenario,
            activity_index: 125,
            host_id: HOST,
            seed: 7,
            settings: Arc::new(self.settings.as_object().cloned().unwrap_or_default()),
            slots: Arc::new(self.slots),
            content: Arc::new(self.store),
        };
        for f in for_instance(&ctx) {
            inst.add_feature(f);
        }
        Scene {
            inst,
            now: 1000,
            out: Vec::new(),
            seq: Default::default(),
        }
    }
}

impl Scene {
    pub fn input(&mut self, input: Input) -> Vec<Output> {
        self.now += 1;
        let out = self.inst.handle(self.now, input);
        self.out.extend(out.iter().cloned().map(|o| (self.now, o)));
        out
    }

    /// link n joins with machine 5c..n, account 20+n, character 100+n
    pub fn join(&mut self, n: u64) {
        let identity = JoinIdentity::new(machine(n as u8), 20 + n as i64, 100 + n as i64);
        self.input(Input::Join(JoinRequest {
            link: LinkId(n),
            identity,
            session: HOST,
        }));
    }

    pub fn join_as(&mut self, n: u64, machine: [u8; 8], account: i64, character: i64) {
        let identity = JoinIdentity {
            tail: 3,
            ..JoinIdentity::new(machine, account, character)
        };
        self.input(Input::Join(JoinRequest {
            link: LinkId(n),
            identity,
            session: HOST,
        }));
    }

    pub fn send(&mut self, n: u64, msg: ClientMsg) {
        self.input(Input::Client {
            link: LinkId(n),
            msg,
        });
    }

    /// The client's bubble entry: sub-stage 4 record, the refresh naming it, the swapped record.
    pub fn enter(&mut self, n: u64, bubble: u8) {
        let s = self.seq.entry(n).or_insert(1);
        *s += 1;
        let seq = *s;
        let b = (bubble as i32) << 3;
        self.send(n, ClientMsg::Record(TransferBlock::record(b, None, seq, 4)));
        self.send(
            n,
            ClientMsg::Refresh {
                bubble: bubble as i32,
            },
        );
        self.send(
            n,
            ClientMsg::Record(TransferBlock::record(-1, Some(b), seq, 0)),
        );
    }

    pub fn sense(&mut self, n: u64, rows: Vec<(SlotKey, Record)>) {
        let update = SenseUpdate {
            rows: rows
                .into_iter()
                .map(|(slot, value)| SenseRow { slot, value })
                .collect(),
        };
        self.send(n, ClientMsg::Sense(Arc::new(update)));
    }

    pub fn incident(&mut self, n: u64, inc: Incident) {
        self.send(n, ClientMsg::Incident(Arc::new(inc)));
    }

    pub fn command(&mut self, name: &str, args: &[&str]) {
        self.input(Input::Command(Command::Feature {
            name: name.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
        }));
    }

    pub fn close(&mut self, n: u64) {
        self.input(Input::Closed { link: LinkId(n) });
    }

    /// Time passes; every timer due on the way fires (as the actor wakes the instance at next_wake). Bounded.
    pub fn advance(&mut self, ms: Millis) {
        let target = self.now + ms;
        for _ in 0..100_000 {
            let Some(t) = self.inst.next_wake() else {
                break;
            };
            if t > target {
                break;
            }
            self.now = t.max(self.now);
            let out = self.inst.handle(self.now, Input::Wake);
            self.out.extend(out.into_iter().map(|o| (self.now, o)));
        }
        self.now = target;
    }

    pub fn mark(&self) -> usize {
        self.out.len()
    }

    /// (time, message) sent to link n since `mark`
    pub fn sent(&self, n: u64, mark: usize) -> Vec<(Millis, HostMsg)> {
        self.out[mark..]
            .iter()
            .filter_map(|(t, o)| match o {
                Output::Send { to, msg } if *to == LinkId(n) => Some((*t, msg.clone())),
                _ => None,
            })
            .collect()
    }

    /// the feature Rows updates to link n since `mark`: (time, rows)
    pub fn feature_rows(&self, n: u64, mark: usize) -> Vec<(Millis, Vec<SensorRow>)> {
        self.sent(n, mark)
            .into_iter()
            .filter_map(|(t, m)| match m {
                HostMsg::Rows(r) if r.why == RowsWhy::Feature => Some((t, r.rows.clone())),
                _ => None,
            })
            .collect()
    }

    pub fn snapshots(&self, n: u64, mark: usize) -> Vec<Snapshot> {
        self.sent(n, mark)
            .into_iter()
            .filter_map(|(_, m)| match m {
                HostMsg::Snapshot(s) => Some(*s),
                _ => None,
            })
            .collect()
    }

    pub fn logs(&self, note: &str) -> Vec<LogNote> {
        self.out
            .iter()
            .filter_map(|(_, o)| match o {
                Output::Log(n) if n.note == note => Some(n.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn content(&self) -> Vec<ContentEvent> {
        self.out
            .iter()
            .filter_map(|(_, o)| match o {
                Output::Event(WorldEvent::Content(c)) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    /// every beat that fired (with or without rows)
    pub fn fired(&self) -> Vec<String> {
        self.logs("ah_beat")
            .iter()
            .filter(|n| n.get("rows").is_some())
            .filter_map(|n| match n.get("beat") {
                Some(LogValue::S(s)) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }

    /// the beats that fired and sent rows
    pub fn beats(&self) -> Vec<String> {
        self.logs("ah_beat")
            .iter()
            .filter(|n| n.get("sent") == Some(&LogValue::B(true)))
            .filter_map(|n| match n.get("beat") {
                Some(LogValue::S(s)) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }
}

pub fn val(r: &SensorRow) -> &Record {
    match &r.body {
        RowBody::Value(v) => v,
        RowBody::Reset => panic!("reset row"),
    }
}

pub fn squad_sense(generation: i64, alive: i64) -> Record {
    Record::st([(0, Record::int(generation)), (0xC, Record::int(alive))])
}

/// a kill incident [270, 649, ...] (unit_death) with an optional attacker's character
pub fn kill(attacker: Option<i64>) -> Incident {
    Incident {
        records: vec![vec![270, 649, 855, 899, 1142, 1364]],
        names: vec![],
        slots: vec![],
        killer: Some(Party {
            player: attacker,
            type_hash: attacker.map_or(Some(0xF0B8_19F4), |_| None),
        }),
        victim: Some(Party {
            player: None,
            type_hash: Some(0xF0B8_19F4),
        }),
        data: (0u8..20).collect(),
    }
}
