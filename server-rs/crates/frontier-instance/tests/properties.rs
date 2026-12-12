//! Property tests over seeded random walks (a small xorshift; no dependency): up to four consoles join, walk between bubbles
//! (proximity records, entries with abdicates, refreshes, arrivals), answer claims, ask for indices, get transfer orders,
//! fall silent, leave and close, while time passes. Checked on every walk, for the legacy, bt2 and prod configs:
//!   P1 nothing is ever sent to a link that is not a member (after it left, closed, was reaped or superseded);
//!   P2 a transfer record that names a destination is acknowledged in the SAME handle call: every member gets a membership
//!      whose rows give the sender's transfer sequence for that destination;
//!   P3 acks and generations never go backwards: per receiver, membership generations strictly increase; per (handle,
//!      member index) the acknowledged sequence never decreases while that member stays (sequences only rise in the walk);
//!   P4 one handle call never depends on wall time: the same inputs with every `now` shifted by a constant give the same
//!      outputs, and a second run gives the same outputs (determinism).

mod common;
use common::*;
use frontier_instance::*;
use std::collections::{BTreeMap, BTreeSet};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const WHO: [&str; 4] = ["A", "F", "G", "F2"];
const MACH: [[u8; 8]; 4] = [MA, MF, MG, [0x5c, 0, 0, 0, 0, 0, 0, 0xd4]];
const BUBBLES: [u8; 4] = [6, 7, 13, 20];

/// One walk: the list of (now delta, input) it fed, so it can be replayed.
fn walk(seed: u64, steps: usize) -> Vec<(Millis, Input)> {
    let mut r = Rng(seed | 1);
    let mut inputs = Vec::new();
    let mut seq: BTreeMap<usize, u8> = BTreeMap::new();
    let mut at: BTreeMap<usize, u8> = BTreeMap::new();
    for _ in 0..steps {
        let w = r.below(4) as usize;
        let l = link(WHO[w]);
        let dt = 1 + r.below(400);
        let client = |msg| Input::Client { link: l, msg };
        match r.below(20) {
            0 | 1 => {
                let identity = JoinIdentity::new(MACH[w], 21 + w as i64 * 2, 22 + w as i64);
                inputs.push((
                    dt,
                    Input::Join(JoinRequest {
                        link: l,
                        identity,
                        session: 0,
                    }),
                ));
                seq.entry(w).or_insert(1); // (a repeated join of a live member is ignored by the instance: its sequence goes on)
            }
            2..=7 => {
                // an entry: sub-stage 4, maybe the abdicate, the refresh, the arrival
                let b = BUBBLES[r.below(4) as usize];
                let s = seq.entry(w).or_insert(1);
                *s = s.saturating_add(1).max(2);
                let prev = at.get(&w).copied();
                inputs.push((
                    dt,
                    client(ClientMsg::Record(TransferBlock::record(
                        (b as i32) << 3,
                        prev.map(|p| (p as i32) << 3),
                        *s,
                        4,
                    ))),
                ));
                if let Some(p) = prev {
                    if r.below(2) == 0 {
                        inputs.push((
                            1,
                            client(ClientMsg::Abdicate {
                                bubble: p,
                                mask: EntityMask::from_indices(
                                    (w as u16 * 4096)..(w as u16 * 4096 + 20),
                                ),
                            }),
                        ));
                    }
                }
                inputs.push((
                    1 + r.below(30),
                    client(ClientMsg::Refresh { bubble: b as i32 }),
                ));
                inputs.push((
                    1,
                    client(ClientMsg::Record(TransferBlock::record(
                        -1,
                        Some((b as i32) << 3),
                        *s,
                        0,
                    ))),
                ));
                at.insert(w, b);
            }
            8 | 9 => {
                // a proximity record (sub-stage 2/3)
                let b = BUBBLES[r.below(4) as usize];
                let s = *seq.get(&w).unwrap_or(&1);
                inputs.push((
                    dt,
                    client(ClientMsg::Record(TransferBlock::record(
                        (b as i32) << 3,
                        None,
                        s.saturating_add(1),
                        2 + r.below(2) as i32,
                    ))),
                ));
            }
            10 => inputs.push((
                dt,
                client(ClientMsg::RequestPurge {
                    owner: 3,
                    mask: EntityMask::from_indices(40..60),
                }),
            )),
            11 => inputs.push((
                dt,
                client(ClientMsg::AllocateIndices {
                    count: 1 + r.below(300) as i32,
                }),
            )),
            12 => inputs.push((
                dt,
                client(ClientMsg::FreeIndices {
                    mask: EntityMask::from_indices(0..(r.below(100) as u16)),
                }),
            )),
            13 => inputs.push((dt, client(ClientMsg::Keepalive))),
            14 => {
                let b = BUBBLES[r.below(4) as usize];
                let spec = TransferSpec {
                    bubble: b,
                    zone: if r.below(2) == 0 {
                        Some(0xD406_94CE)
                    } else {
                        None
                    },
                    targets: if r.below(2) == 0 {
                        OrderTargets::All
                    } else {
                        OrderTargets::Links(vec![l])
                    },
                    targeted: r.below(2) == 0,
                    delay_ms: r.below(3000),
                    settle_ms: None,
                };
                inputs.push((dt, Input::Command(Command::Transfer(spec))));
            }
            15 => inputs.push((dt, Input::Closed { link: l })),
            16 => inputs.push((dt, client(ClientMsg::Leave))),
            17 => inputs.push((1000 + r.below(30_000), Input::Wake)),
            18 => inputs.push((
                dt,
                client(ClientMsg::MembershipAck {
                    generation: r.below(50) as u32,
                }),
            )),
            _ => inputs.push((
                dt,
                Input::Command(Command::TimeOfDay(Some(r.below(100) as f32 / 100.0))),
            )),
        }
    }
    inputs
}

fn instance(cfg: &InstanceConfig, start: Millis) -> Instance {
    let info = InstanceInfo {
        host_id: 7,
        scenario: ScenarioInfo::named("cosmo_patrols_1", 64, 56),
        wall_offset_ms: 0,
    };
    let mut i = Instance::new(scene_config(cfg.clone()), info, start);
    i.add_feature(Box::new(Hooks));
    i
}

/// Run a walk; wakes are delivered at every `next_wake` on the way (as the actor does). -> outputs per call
fn run(
    cfg: &InstanceConfig,
    inputs: &[(Millis, Input)],
    start: Millis,
) -> (Vec<(Input, Vec<Output>)>, Instance) {
    let mut inst = instance(cfg, start);
    let mut now = start;
    let mut calls = Vec::new();
    for (dt, input) in inputs {
        let target = now + dt;
        let mut wakes = 0;
        while let Some(t) = inst.next_wake() {
            if t > target {
                break;
            }
            wakes += 1;
            assert!(
                wakes < 10_000,
                "wake livelock at {t} (now {now}): {:?}",
                inst.core().debug_timers()
            );
            now = t.max(now);
            let out = inst.handle(now, Input::Wake);
            calls.push((Input::Wake, out));
        }
        now = target;
        let out = inst.handle(now, input.clone());
        calls.push((input.clone(), out));
    }
    (calls, inst)
}

fn configs() -> Vec<(&'static str, InstanceConfig)> {
    vec![
        ("legacy", InstanceConfig::default()),
        (
            "bt2",
            InstanceConfig {
                claim_abandoned: true,
                ..InstanceConfig::bt2()
            },
        ),
        (
            "prod",
            InstanceConfig {
                idle_interval_ms: 3000,
                ..InstanceConfig::prod()
            },
        ),
        (
            "prod_direct",
            InstanceConfig {
                leaver_purge_mode: LeaverPurgeMode::Direct,
                sim_mask: ScenarioScoped::On,
                ..InstanceConfig::prod()
            },
        ),
    ]
}

const SEEDS: u64 = 24;
const STEPS: usize = 200;

#[test]
fn p1_nothing_is_sent_to_a_link_that_is_not_a_member() {
    for (name, cfg) in configs() {
        for seed in 1..=SEEDS {
            let inputs = walk(seed * 7919, STEPS);
            let mut inst = instance(&cfg, 1000);
            let mut now = 1000;
            let mut checked = 0;
            for (dt, input) in &inputs {
                let target = now + dt;
                let mut wakes = 0;
                while let Some(t) = inst.next_wake() {
                    if t > target {
                        break;
                    }
                    wakes += 1;
                    assert!(
                        wakes < 10_000,
                        "{name} seed {seed}: wake livelock at {t}: {:?}",
                        inst.core().debug_timers()
                    );
                    now = t.max(now);
                    checked += check_call(name, seed, &mut inst, now, Input::Wake);
                }
                now = target;
                checked += check_call(name, seed, &mut inst, now, input.clone());
            }
            assert!(
                checked > 100,
                "{name} seed {seed}: only {checked} sends checked"
            );
        }
    }
}

/// One call; every Send must go to a member at that point of the output stream: the members as the call starts, minus a
/// member once its MemberLeft came out, plus the joiner once placed. -> sends checked
fn check_call(name: &str, seed: u64, inst: &mut Instance, t: Millis, inp: Input) -> usize {
    let mut live: BTreeMap<u8, LinkId> = inst
        .view()
        .members()
        .iter()
        .map(|m| (m.index, m.link))
        .collect();
    let joiner = if let Input::Join(j) = &inp {
        Some(j.link)
    } else {
        None
    };
    let out = inst.handle(t, inp);
    let mut members: BTreeSet<LinkId> = live.values().copied().collect();
    let mut checked = 0;
    for o in &out {
        match o {
            Output::Send { to, msg } => {
                assert!(
                    members.contains(to) || Some(*to) == joiner,
                    "{name} seed {seed}: {msg:?} to non-member {to:?}"
                );
                checked += 1;
            }
            Output::Event(WorldEvent::MemberLeft { member_index, .. }) => {
                // (a superseded old member of the joiner's account leaves before the joiner is placed)
                if let Some(l) = live.remove(member_index) {
                    members.remove(&l);
                }
            }
            Output::Event(WorldEvent::MemberJoined { member_index, .. }) => {
                if let Some(j) = joiner {
                    live.insert(*member_index, j);
                    members.insert(j);
                }
            }
            _ => {}
        }
    }
    let after: BTreeSet<LinkId> = inst.view().members().iter().map(|m| m.link).collect();
    let mut allowed = members.clone();
    allowed.extend(joiner);
    assert!(
        after.is_subset(&allowed),
        "{name} seed {seed}: members {after:?} not in {allowed:?}"
    );
    checked
}

#[test]
fn p2_a_transfer_record_naming_a_destination_is_acked_in_the_same_call() {
    for (name, cfg) in configs() {
        for seed in 1..=SEEDS {
            let inputs = walk(seed * 31, STEPS);
            let mut inst = instance(&cfg, 1000);
            let mut now = 1000;
            let mut checked = 0;
            for (dt, input) in &inputs {
                let target = now + dt;
                while let Some(t) = inst.next_wake() {
                    if t > target {
                        break;
                    }
                    now = t.max(now);
                    inst.handle(now, Input::Wake);
                }
                now = target;
                let member = match input {
                    Input::Client {
                        link,
                        msg: ClientMsg::Record(_),
                    } => inst.view().member(*link),
                    _ => None,
                };
                let out = inst.handle(now, input.clone());
                let (
                    Some(m),
                    Input::Client {
                        msg: ClientMsg::Record(rec),
                        ..
                    },
                ) = (member, input)
                else {
                    continue;
                };
                let Some(b) = TransferBlock::of(rec) else {
                    continue;
                };
                let Some(dest) = b.destination.filter(|d| *d >= 0) else {
                    continue;
                };
                let seq = b.sequence.unwrap_or(1);
                let receivers: Vec<LinkId> = inst.view().members().iter().map(|x| x.link).collect();
                assert!(receivers.contains(&m.link));
                for r in receivers {
                    let acked = out.iter().any(|o| match o {
                        Output::Send {
                            to,
                            msg: HostMsg::Membership(body),
                        } if *to == r => body
                            .rows
                            .iter()
                            .any(|row| row.handle == dest && row.acks.contains(&(m.index, seq))),
                        _ => false,
                    });
                    assert!(acked, "{name} seed {seed}: the record of member {} for {dest} (seq {seq}) not acked to {r:?} in the same call", m.index);
                }
                checked += 1;
            }
            assert!(checked > 0, "{name} seed {seed}: the walk acked nothing");
        }
    }
}

#[test]
fn p3_generations_and_acks_never_go_backwards() {
    for (name, cfg) in configs() {
        for seed in 1..=SEEDS {
            let inputs = walk(seed * 7, STEPS);
            let (calls, _) = run(&cfg, &inputs, 1000);
            let mut last_gen: BTreeMap<LinkId, u32> = BTreeMap::new();
            let mut last_ack: BTreeMap<(i32, u8), u8> = BTreeMap::new();
            for (input, out) in &calls {
                if let Input::Join(_) = input {
                    last_ack.clear(); // (a joiner may take a reused member index: its sequence restarts at 1)
                }
                for o in out {
                    if let Output::Event(WorldEvent::MemberLeft { .. }) = o {
                        last_ack.clear();
                    }
                    let Output::Send {
                        to,
                        msg: HostMsg::Membership(b),
                    } = o
                    else {
                        continue;
                    };
                    if let Some(g) = last_gen.get(to) {
                        assert!(
                            b.generation > *g,
                            "{name} seed {seed}: generation {} after {g} to {to:?}",
                            b.generation
                        );
                    }
                    last_gen.insert(*to, b.generation);
                    for row in &b.rows {
                        for (idx, s) in &row.acks {
                            let key = (row.handle, *idx);
                            if let Some(prev) = last_ack.get(&key) {
                                assert!(s >= prev, "{name} seed {seed}: ack of member {idx} for {} went {prev} -> {s}", row.handle);
                            }
                            last_ack.insert(key, *s);
                        }
                    }
                }
            }
            // a link that rejoined gets generations of the same counter: still increasing (checked above across joins)
        }
    }
}

#[test]
fn p4_no_wall_time_and_deterministic() {
    for (name, cfg) in configs() {
        for seed in 1..=SEEDS / 2 {
            let inputs = walk(seed * 977, STEPS);
            let (a, ia) = run(&cfg, &inputs, 1000);
            let (b, _) = run(&cfg, &inputs, 1000);
            let (c, ic) = run(&cfg, &inputs, 5_000_000_000);
            let outs = |x: &Vec<(Input, Vec<Output>)>| {
                x.iter().map(|(_, o)| o.clone()).collect::<Vec<_>>()
            };
            assert_eq!(outs(&a), outs(&b), "{name} seed {seed}: not deterministic");
            assert_eq!(
                outs(&a),
                outs(&c),
                "{name} seed {seed}: depends on the absolute time"
            );
            assert_eq!(ia.view().generation(), ic.view().generation());
        }
    }
}
