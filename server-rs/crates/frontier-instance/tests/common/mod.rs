//! The two-member scene of destiny_re/server/tests/test_bubble_authority.py (`SharedInstanceScene`) on the domain types: A
//! (machine 5c..a1, account 21) and F (5c..f2, account 23) join one shared instance of cosmo_patrols_1 (start bubble 56 =
//! bubble 7) and send what the 1.00 client sends when it walks (kind-21 transfer records, kind 32, kind 17).
#![allow(dead_code)]

use std::collections::BTreeMap;

use frontier_instance::*;

pub const MA: [u8; 8] = [0x5c, 0, 0, 0, 0, 0, 0, 0xa1];
pub const MF: [u8; 8] = [0x5c, 0, 0, 0, 0, 0, 0, 0xf2];
pub const MG: [u8; 8] = [0x5c, 0, 0, 0, 0, 0, 0, 0xc3];

pub fn link(who: &str) -> LinkId {
    match who {
        "A" => LinkId(1),
        "F" => LinkId(2),
        "G" => LinkId(3),
        "F2" => LinkId(4),
        _ => LinkId(99),
    }
}

/// The scene's settings (test_bubble_authority.py SharedInstanceScene: reservations on, claims on, no idle tick, no snapshot
/// wait, no spawn delay) over a base config.
pub fn scene_config(base: InstanceConfig) -> InstanceConfig {
    InstanceConfig {
        reservations: true,
        claim_abandoned: true,
        claim_abdicated: true,
        idle_interval_ms: 0,
        snapshot_wait_ms: 0,
        ..base
    }
}

pub struct Scene {
    pub inst: Instance,
    pub now: Millis,
    /// every output, in order, with the time it came out
    pub out: Vec<(Millis, Output)>,
    seq: BTreeMap<&'static str, u8>,
}

impl Scene {
    pub fn new(cfg: InstanceConfig) -> Scene {
        Scene::bare(cfg).joined()
    }

    /// The instance alone (nobody joined).
    pub fn bare(cfg: InstanceConfig) -> Scene {
        let info = InstanceInfo {
            host_id: 0x0300_0000_0000_1234,
            scenario: ScenarioInfo::named("cosmo_patrols_1", 64, 56),
            wall_offset_ms: 1_700_000_000_000,
        };
        let mut inst = Instance::new(scene_config(cfg), info, 1000);
        inst.add_feature(Box::new(Hooks));
        Scene {
            inst,
            now: 1000,
            out: Vec::new(),
            seq: BTreeMap::new(),
        }
    }

    pub fn joined(mut self) -> Scene {
        self.join("A", MA, 21, 22);
        self.join("F", MF, 23, 24);
        self
    }

    pub fn with_feature(mut self, f: Box<dyn Feature>) -> Scene {
        self.inst.add_feature(f);
        self
    }

    pub fn input(&mut self, input: Input) -> Vec<Output> {
        self.now += 1;
        let out = self.inst.handle(self.now, input);
        self.out.extend(out.iter().cloned().map(|o| (self.now, o)));
        out
    }

    pub fn join(
        &mut self,
        who: &str,
        machine: [u8; 8],
        account: i64,
        character: i64,
    ) -> Vec<Output> {
        let identity = JoinIdentity {
            tail: 3,
            ..JoinIdentity::new(machine, account, character)
        };
        self.input(Input::Join(JoinRequest {
            link: link(who),
            identity,
            session: 0x0300_0000_0000_1234,
        }))
    }

    pub fn send(&mut self, who: &str, msg: ClientMsg) -> Vec<Output> {
        self.input(Input::Client {
            link: link(who),
            msg,
        })
    }

    pub fn close(&mut self, who: &str) -> Vec<Output> {
        self.input(Input::Closed { link: link(who) })
    }

    /// Time passes: every timer due on the way fires (as the actor would wake the instance at each `next_wake`).
    pub fn advance(&mut self, ms: Millis) {
        let target = self.now + ms;
        while let Some(t) = self.inst.next_wake() {
            if t > target {
                break;
            }
            self.now = t.max(self.now);
            let out = self.inst.handle(self.now, Input::Wake);
            self.out.extend(out.into_iter().map(|o| (self.now, o)));
        }
        self.now = target;
    }

    pub fn k21(
        &mut self,
        who: &str,
        destination: i32,
        source: Option<i32>,
        seq: u8,
        sub: i32,
    ) -> Vec<Output> {
        self.send(
            who,
            ClientMsg::Record(TransferBlock::record(destination, source, seq, sub)),
        )
    }

    pub fn k17(&mut self, who: &str, bubble: i32) -> Vec<Output> {
        self.send(who, ClientMsg::Refresh { bubble })
    }

    pub fn k32(&mut self, who: &str, bubble: u8) -> Vec<Output> {
        self.send(
            who,
            ClientMsg::Abdicate {
                bubble,
                mask: EntityMask::from_indices(40..60),
            },
        )
    }

    pub fn k26(&mut self, who: &str, indices: impl IntoIterator<Item = u16>) -> Vec<Output> {
        self.send(
            who,
            ClientMsg::RequestPurge {
                owner: 3,
                mask: EntityMask::from_indices(indices),
            },
        )
    }

    /// The client's bubble entry (test_bubble_authority.py `enter`): sub-stage 4, the abdicate of the bubble it leaves, the
    /// refresh naming the new one, the swapped record.
    pub fn enter(
        &mut self,
        who: &str,
        bubble: u8,
        prev: Option<u8>,
        seq: u8,
        abdicate: Option<u8>,
    ) -> Vec<Output> {
        let b = (bubble as i32) << 3;
        let mut out = self.k21(who, b, prev.map(|p| (p as i32) << 3), seq, 4);
        if let Some(a) = abdicate {
            out.extend(self.k32(who, a));
        }
        out.extend(self.k17(who, bubble as i32));
        out.extend(self.k21(who, -1, Some(b), seq, 0));
        out
    }

    pub fn enter1(&mut self, who: &str, bubble: u8) -> Vec<Output> {
        self.enter(who, bubble, None, 2, None)
    }

    /// Every message sent to `who` since output position `mark`.
    pub fn sent(&self, who: &str, mark: usize) -> Vec<HostMsg> {
        let l = link(who);
        self.out[mark..]
            .iter()
            .filter_map(|(_, o)| match o {
                Output::Send { to, msg } if *to == l => Some(msg.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn mark(&self) -> usize {
        self.out.len()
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

    /// {bubble: (holder, sequence)} of the instance's authority table
    pub fn rows(&self) -> BTreeMap<u8, (Option<[u8; 8]>, u16)> {
        self.inst
            .view()
            .authority()
            .into_iter()
            .map(|(b, r)| (b, (r.machine.map(|m| m.0), r.sequence)))
            .collect()
    }

    pub fn epoch(&self, who: &str) -> u8 {
        self.inst
            .view()
            .member(link(who))
            .map(|m| m.entity_epoch)
            .unwrap_or(0)
    }

    pub fn order(&self, who: &str) -> Option<Order> {
        self.inst.view().member(link(who)).and_then(|m| m.order)
    }

    pub fn is_member(&self, who: &str) -> bool {
        self.inst.view().member(link(who)).is_some()
    }
}

// ---- reading what was sent ----

pub fn snapshots(msgs: &[HostMsg]) -> Vec<Snapshot> {
    msgs.iter()
        .filter_map(|m| {
            if let HostMsg::Snapshot(s) = m {
                Some((**s).clone())
            } else {
                None
            }
        })
        .collect()
}

pub fn authority_updates(msgs: &[HostMsg]) -> Vec<AuthorityUpdate> {
    msgs.iter()
        .filter_map(|m| {
            if let HostMsg::Authority(a) = m {
                Some((**a).clone())
            } else {
                None
            }
        })
        .collect()
}

pub fn memberships(msgs: &[HostMsg]) -> Vec<Membership> {
    msgs.iter()
        .filter_map(|m| {
            if let HostMsg::Membership(b) = m {
                Some((**b).clone())
            } else {
                None
            }
        })
        .collect()
}

/// (why, sequence, count) of every purge
pub fn purges(msgs: &[HostMsg]) -> Vec<(PurgeWhy, u8, u32)> {
    msgs.iter()
        .filter_map(|m| {
            if let HostMsg::Purge {
                why,
                sequence,
                mask,
                ..
            } = m
            {
                Some((*why, *sequence, mask.count()))
            } else {
                None
            }
        })
        .collect()
}

/// (why, epoch, count) of every claim
pub fn claims(msgs: &[HostMsg]) -> Vec<(ClaimWhy, u8, u32, String)> {
    msgs.iter()
        .filter_map(|m| {
            if let HostMsg::Claim {
                why, epoch, mask, ..
            } = m
            {
                Some((*why, *epoch, mask.count(), mask.ranges()))
            } else {
                None
            }
        })
        .collect()
}

/// The Python's step name of a message (the `ah_send` step the tests compare).
pub fn step(m: &HostMsg) -> &'static str {
    match m {
        HostMsg::JoinResult { .. } => "join_result",
        HostMsg::EntitySlots {
            why: SlotsWhy::Join,
            ..
        } => "entity_slots",
        HostMsg::EntitySlots { .. } => "entity_indices",
        HostMsg::Membership(_) => "membership",
        HostMsg::ActivityState => "activity_state",
        HostMsg::WorldGlobals { .. } => "world_globals",
        HostMsg::Snapshot(_) => "snapshot",
        HostMsg::Authority(a) => match a.why {
            AuthorityWhy::AbdicateRelease => "abdicate_release",
            AuthorityWhy::AbdicateRegrant => "abdicate_regrant",
            AuthorityWhy::RegrantAfterEntry => "regrant_after_entry",
            _ => "authority_update",
        },
        HostMsg::Rows(r) => match r.why {
            RowsWhy::Spawn => "spawn",
            RowsWhy::TimeOfDay => "time_of_day",
            RowsWhy::SpawnZone => "lifetime:spawn_zone",
            RowsWhy::Feature => "rows",
        },
        HostMsg::Idle { .. } => "tick",
        HostMsg::Claim {
            why: ClaimWhy::Abandoned,
            ..
        } => "claim_abandoned",
        HostMsg::Claim { .. } => "claim_leaver",
        HostMsg::Purge { why, .. } => match why {
            PurgeWhy::Requested => "purge_abandoned",
            PurgeWhy::Handoff => "purge_handoff",
            PurgeWhy::Leaver { .. } => "purge_leaver",
            PurgeWhy::Lockstep => "purge_lockstep",
        },
        HostMsg::AdvanceEpoch { .. } => "advance_epoch",
    }
}

pub fn steps(msgs: &[HostMsg]) -> Vec<&'static str> {
    msgs.iter().map(step).collect()
}

/// The order state of every membership (no order = 0: the client clears +0x5010), test_bubble_protocol.py `order_states`.
pub fn order_states(msgs: &[HostMsg]) -> Vec<u8> {
    memberships(msgs)
        .iter()
        .map(|m| m.order.map(|o| o.state).unwrap_or(0))
        .collect()
}

/// A console's entity epoch as the client keeps it: every purge (24) or advance (42) must carry S + 1, else it halts
/// (test_bubble_protocol.py `_EpochConsole`, test_epoch_lockstep.py `Console`). With `answer_claims`, a claim is forwarded as
/// the 26 of mask 40-59 (what every run so far did).
pub struct Console {
    pub who: &'static str,
    pub s: u8,
    pub halts: Vec<(&'static str, u8, u8)>,
    seen: usize,
    pub answer_claims: bool,
}

impl Console {
    pub fn new(who: &'static str) -> Console {
        Console {
            who,
            s: 1,
            halts: vec![],
            seen: 0,
            answer_claims: false,
        }
    }

    pub fn answering(who: &'static str) -> Console {
        Console {
            answer_claims: true,
            ..Console::new(who)
        }
    }

    pub fn take(&mut self, scene: &mut Scene) {
        loop {
            let msgs = scene.sent(self.who, self.seen);
            self.seen = scene.mark();
            let mut claims = 0;
            for m in &msgs {
                match m {
                    HostMsg::JoinResult { epoch, .. } => self.s = *epoch,
                    HostMsg::Purge { sequence, .. } | HostMsg::AdvanceEpoch { sequence } => {
                        if *sequence != self.s.wrapping_add(1) {
                            self.halts.push((step(m), *sequence, self.s));
                        } else {
                            self.s = *sequence;
                        }
                    }
                    HostMsg::Claim {
                        why: ClaimWhy::Abandoned,
                        ..
                    } => claims += 1,
                    _ => {}
                }
            }
            if !self.answer_claims || claims == 0 {
                break;
            }
            for _ in 0..claims {
                scene.k26(self.who, 40..60);
            }
        }
    }
}

/// A test feature driven by `Command::Feature`: "hold <link>" / "unhold <link>" (the leaver_hold_x360 hook as API state),
/// "push" (a handler's membership push: fireteam_x360 / pvp_seed_x360).
pub struct Hooks;

impl Feature for Hooks {
    fn name(&self) -> &'static str {
        "test_hooks"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        if let InstanceEvent::Command { name, args } = ev {
            let l = args.first().and_then(|a| a.parse().ok()).map(LinkId);
            match (name.as_str(), l) {
                ("hold", Some(l)) => api.set_purge_hold(l, Some("test hold".into())),
                ("unhold", Some(l)) => api.set_purge_hold(l, None),
                ("push", _) => api.push_membership(),
                _ => {}
            }
        }
    }
}

impl Scene {
    pub fn command(&mut self, name: &str, args: &[&str]) -> Vec<Output> {
        self.input(Input::Command(Command::Feature {
            name: name.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
        }))
    }

    pub fn hold(&mut self, who: &str, on: bool) {
        let l = link(who).0.to_string();
        self.command(if on { "hold" } else { "unhold" }, &[&l]);
    }

    /// `sandbox_ctl transfer` on `who`'s link (the pf3 drivers' order): started there, the others per the scope
    pub fn start_order(&mut self, who: &str, bubble: u8) -> Vec<Output> {
        self.input(Input::Command(Command::Transfer(TransferSpec {
            bubble,
            zone: None,
            targets: OrderTargets::Links(vec![link(who)]),
            targeted: false,
            delay_ms: 0,
            settle_ms: None,
        })))
    }

    /// the console's report after its entry: the transfer record swapped (source = the new bubble, no destination)
    pub fn arrive(&mut self, who: &str, handle: i32) -> Vec<Output> {
        self.k21(who, -1, Some(handle), 3, 5)
    }
}
