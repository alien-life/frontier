//! The InstanceActor: one activity instance = frontier-instance's [`Instance`] + its features + the ah adapter, as one actor placed
//! OFF the I/O runtime (ARCHITECTURE 3 / 9.2; NOTES_W4 W4-4). Its links' 0x08 payloads arrive in its mailbox in each link's order
//! (decoded here with the instance's own scenario dumps); every `Output::Send` is encoded and pushed to that member's link at once,
//! in output order. There is no outbox and no per-link tick: the ack of a transfer record goes to every member in the same
//! `handle` call that read the record (STALL2-11 .. 13: the border holds were acks waiting behind ticks).
//!
//! Timers: ONE runtime timer per instance at `instance.next_wake()`, re-armed after every handle (frontier-actor `WakeSlot`, ORCH
//! 01:03Z). A link whose queue is full is closed by the shell and leaves the instance as "closed".

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use frontier_actor::{Actor, Ctx, EventBus, Exit, WakeSlot};
use frontier_ah::envelope;
use frontier_instance::{
    Command, Input, Instance, JoinRequest, LinkId, LogValue, Millis, Output, WorldEvent,
};
use frontier_shell::wire::OutMessage;
use serde_json::Value as J;
use tokio::time::Instant;

use crate::adapter::{AdapterCtx, Encoder, Line, LinkAdapter};
use crate::content::Content;
use crate::link::HostLink;
use crate::service::Registry;
use crate::settings::time_of_day_json;
use crate::sink::LineSink;

pub enum InstMsg {
    /// a join the router placed here (the B2 check and the instance choice are done)
    Join {
        link: Arc<dyn HostLink>,
        body: Vec<u8>,
        req: JoinRequest,
        session: u64,
        /// the activity index of this link's own 0x06 (None: joined by host id, the instance's activity applies)
        activity_index: Option<i32>,
    },
    /// one 0x08 payload of a member's link
    Client {
        link: LinkId,
        id: u32,
        payload: Vec<u8>,
    },
    Closed {
        link: LinkId,
    },
    Superseded {
        link: LinkId,
    },
    Command(Command),
    /// a client message the server makes for a member's link (drop_rejoin's reservation = the host console's spent kind 12)
    Synthetic {
        link: LinkId,
        msg: frontier_instance::ClientMsg,
        why: &'static str,
    },
    /// the router gave up on this instance before anybody joined (its 0x06 link closed)
    Stop,
    Wake,
    /// ServerRE CX1 B1: a ghost watch's confirm time (crate::ghost)
    GhostConfirm {
        link: LinkId,
    },
}

struct Member {
    link: Arc<dyn HostLink>,
    ad: LinkAdapter,
}

/// What an InstanceActor is made of (the service builds it at the first 0x06 / join of an instance).
pub struct InstanceSpec {
    pub id: u64,
    pub instance: Instance,
    pub ctx: AdapterCtx,
    /// the dumps are read in `started` (off the I/O runtime): the sensors-file pattern
    pub dumps_pattern: Vec<String>,
    pub content: Arc<Content>,
    /// the features' factory and what it is told; called in `started` (it reads content files: never on a link's actor)
    pub features: Option<(
        crate::service::FeatureFactory,
        crate::service::FeatureLaunch,
    )>,
    /// m4_earth_x360's end_orbit notes (an end_orbit beat refuses the members' relaunch of the row for a while)
    pub gate: Option<crate::launch_gate::SharedGate>,
    /// netops_x360: report who holds which bubble to the registry after every change
    pub track_holders: bool,
    /// the peer_watch feed (frontier-social through frontier-server)
    pub peer_feed: Option<Arc<dyn crate::peer::PeerFeed>>,
}

pub struct InstanceActor {
    peer_feed: Option<Arc<dyn crate::peer::PeerFeed>>,
    /// the last `Other` observation fed (ms): at most one a second
    peer_other_at: Option<Millis>,
    track_holders: bool,
    holders: Vec<(u8, LinkId)>,
    /// the members' snapshot bubbles last reported to the registry (admin / chat: inst_bubble)
    bubbles: Vec<(LinkId, u8)>,
    gate: Option<crate::launch_gate::SharedGate>,
    id: u64,
    instance: Instance,
    ctx: AdapterCtx,
    dumps_pattern: Vec<String>,
    content: Arc<Content>,
    features: Option<(
        crate::service::FeatureFactory,
        crate::service::FeatureLaunch,
    )>,
    enc: Encoder,
    members: BTreeMap<LinkId, Member>,
    base: Option<Instant>,
    wake: WakeSlot,
    sink: Arc<dyn LineSink>,
    bus: Option<EventBus<WorldEvent>>,
    registry: Arc<Registry>,
    /// the reservation count last reported to the registry
    reserved: usize,
    conn: String,
    /// per-message cost (perf tests): handle calls and total time
    pub handled: u64,
    /// ServerRE CX1 (S1): the blackbox / instance notice (None: not installed), the member set last reported, leaves since
    diag: Option<crate::diag::DiagHandle>,
    diag_members: Vec<(u8, LinkId)>,
    diag_gen: Option<u32>,
    diag_left: Vec<(i64, u8, frontier_instance::LeaveReason)>,
}

impl InstanceActor {
    pub(crate) fn new(
        spec: InstanceSpec,
        sink: Arc<dyn LineSink>,
        bus: Option<EventBus<WorldEvent>>,
        registry: Arc<Registry>,
    ) -> InstanceActor {
        // ServerRE CX1 (S1): this instance's log lines also go to the blackbox's event ring
        let diag = registry.diag.get().cloned();
        let sink = match &diag {
            Some(d) => d.tap(spec.id, sink),
            None => sink,
        };
        InstanceActor {
            peer_feed: spec.peer_feed,
            peer_other_at: None,
            track_holders: spec.track_holders,
            holders: Vec::new(),
            bubbles: Vec::new(),
            gate: spec.gate,
            id: spec.id,
            conn: format!("host:{:x}", spec.ctx.host_id),
            instance: spec.instance,
            ctx: spec.ctx,
            dumps_pattern: spec.dumps_pattern,
            content: spec.content,
            features: spec.features,
            enc: Encoder::default(),
            members: BTreeMap::new(),
            base: None,
            wake: WakeSlot::new(),
            sink,
            bus,
            registry,
            reserved: 0,
            handled: 0,
            diag,
            diag_members: Vec::new(),
            diag_gen: None,
            diag_left: Vec::new(),
        }
    }

    fn now(&mut self, ctx: &Ctx<Self>) -> Millis {
        let n = ctx.now();
        let base = *self.base.get_or_insert(n);
        n.saturating_duration_since(base).as_millis() as Millis
    }

    fn conn_of(&self, link: Option<LinkId>) -> String {
        link.and_then(|l| self.members.get(&l))
            .map(|m| m.link.conn().to_string())
            .unwrap_or_else(|| self.conn.clone())
    }

    /// Feeds one input and carries out every output. `cause` = the link whose message it was (log attribution, V2 board 02:16Z).
    /// instance_fireteam_x360 `_install_ghost_rescue` (crate::ghost): the rescue chain (its Lifetime 8 private: BEACON_FT-9) + the line.
    fn ghost_rescue(
        &mut self,
        ctx: &mut Ctx<Self>,
        releaser: LinkId,
        machine: frontier_instance::MachineId,
    ) {
        let target = self
            .instance
            .view()
            .members()
            .iter()
            .find(|m| m.identity.machine == machine)
            .map(|m| m.link);
        let Some((ghost, r)) =
            self.registry
                .ghost_check(self.id, releaser, target, crate::service::now_s())
        else {
            return;
        };
        // ServerRE CX1 B1: a watch was opened: its confirm on this actor's own timer
        if let Some(s) = r.watch_s {
            ctx.schedule_after(
                std::time::Duration::from_secs_f64(s.max(0.0)),
                InstMsg::GhostConfirm { link: ghost },
            );
        }
        self.ghost_apply(ghost, r);
    }

    /// ServerRE CX1 B1: the watch's end: what this instance's view shows of the watched link decides (crate::ghost::confirm).
    fn ghost_confirm(&mut self, link: LinkId) {
        let outcome = match self.instance.view().member(link) {
            None => crate::ghost::Outcome::Gone,
            Some(m) => match m.acked_generation {
                Some(g) => crate::ghost::Outcome::Acked(g),
                None => crate::ghost::Outcome::NoAck,
            },
        };
        if let Some(r) =
            self.registry
                .ghost_confirm(self.id, link, outcome, crate::service::now_s())
        {
            self.ghost_apply(link, r);
        }
    }

    /// The rescue's chain (published, noted for its chain_end) and the line.
    fn ghost_apply(&mut self, ghost: LinkId, r: crate::ghost::Rescue) {
        if let Some((cid, row, chain_s, serial)) = &r.chain {
            self.registry.note_chain(*cid, *row, serial);
            if let Some(bus) = &self.bus {
                bus.publish(WorldEvent::Content(
                    frontier_instance::ContentEvent::Chain {
                        character_id: *cid,
                        activity: *row,
                        seconds: *chain_s as f32,
                        noend: false,
                        beat: serial.clone(),
                    },
                ));
            }
        }
        if let Some(J::Object(f)) = r.line {
            let mut l = Line::new("fireteam_instance");
            for (k, v) in f {
                l = l.f(crate::raid::intern(&k), v);
            }
            let conn = self.conn_of(Some(ghost));
            self.sink.line(&conn, l);
        }
    }

    fn run(&mut self, ctx: &mut Ctx<Self>, input: Input, cause: Option<LinkId>) {
        let mut queue = vec![(input, cause)];
        while let Some((input, cause)) = queue.pop() {
            let now = self.now(ctx);
            let outs = self.instance.handle(now, input);
            self.handled += 1;
            let mut gone: Vec<LinkId> = Vec::new();
            let mut left = false;
            let mut left_reasons: Vec<(i64, frontier_instance::LeaveReason)> = Vec::new();
            let mut empty = false;
            for o in outs {
                match o {
                    Output::Send { to, msg } => {
                        let Some(m) = self.members.get_mut(&to) else {
                            continue;
                        };
                        if m.ad.member_index.is_none() {
                            m.ad.member_index = self.instance.view().member(to).map(|v| v.index);
                        }
                        match self.enc.encode(&self.ctx, &m.ad, &msg) {
                            Err(ns) => {
                                let line = Line::new("ah_send")
                                    .f("step", ns.step)
                                    .f("sent", false)
                                    .f("reason", ns.reason);
                                self.sink.line(m.link.conn(), line);
                            }
                            Ok(e) => {
                                m.ad.push_id = m.ad.push_id.wrapping_add(1);
                                let payload = match envelope::build_host_notification(
                                    m.ad.session,
                                    e.kind,
                                    &e.body,
                                ) {
                                    Ok(p) => p,
                                    Err(err) => {
                                        let line = Line::new("ah_send")
                                            .f("step", e.step)
                                            .f("sent", false)
                                            .f("reason", err.to_string());
                                        self.sink.line(m.link.conn(), line);
                                        continue;
                                    }
                                };
                                let line =
                                    Encoder::send_line(&self.ctx, &m.ad, &e, payload.len(), false);
                                self.sink.line(m.link.conn(), line);
                                let out = OutMessage {
                                    msg: 9,
                                    id: m.ad.push_id,
                                    status: None,
                                    payload,
                                };
                                if m.link.push(out).is_err() && !gone.contains(&to) {
                                    gone.push(to);
                                }
                            }
                        }
                    }
                    Output::Detach { link, .. } => {
                        if let Some(m) = self.members.remove(&link) {
                            self.registry.member_gone(self.id, link, true);
                            self.sink.line(
                                m.link.conn(),
                                Line::new("ah_instance")
                                    .f("change", "detached")
                                    .f("host_id", crate::adapter::host_hex(self.ctx.host_id)),
                            );
                        }
                    }
                    Output::Event(ev) => {
                        self.diag_world_event(&ev);
                        // a feature's command for its own instance (the raid layer's darkness seam / host commands)
                        if let Some(c) = crate::raid::loopback_command(&ev) {
                            queue.push((Input::Command(c), None));
                            continue;
                        }
                        // darkness_x360's raid restart ask: the raid layer of this instance takes it (it is also published)
                        if let WorldEvent::Custom { topic, data } = &ev {
                            if topic == "raid_wipe" {
                                if let Some(f) = frontier_features::cosmo::custom_fields(data) {
                                    queue.push((
                                        Input::Command(Command::Feature {
                                            name: "raid_wipe".into(),
                                            args: vec![f.to_string()],
                                        }),
                                        None,
                                    ));
                                }
                            }
                        }
                        // m4_earth_x360 LAIR-3 `end_note`: an end_orbit beat (the strike's Lifetime 8)
                        if let (
                            Some(g),
                            WorldEvent::Content(frontier_instance::ContentEvent::BeatFired {
                                beat,
                                extra: Some(x),
                                ..
                            }),
                        ) = (&self.gate, &ev)
                        {
                            let end = serde_json::from_str::<J>(x)
                                .ok()
                                .is_some_and(|v| v.get("end_orbit") == Some(&J::Bool(true)));
                            if end && g.end_window_s.is_some() {
                                let members: Vec<(i64, Option<i32>)> = self
                                    .instance
                                    .view()
                                    .members()
                                    .iter()
                                    .map(|m| (m.identity.character_id, Some(m.activity_index)))
                                    .collect();
                                let made = g.end_note(&members, beat, crate::service::now_s());
                                if !made.is_empty() {
                                    self.sink.line(
                                        &self.conn,
                                        Line::new("m4_end_orbit")
                                            .f("what", "noted")
                                            .f("beat", beat.clone())
                                            .f("members", J::Array(made))
                                            .f("window_s", g.end_window_s.unwrap_or(25.0)),
                                    );
                                }
                            }
                        }
                        if let WorldEvent::MemberLeft {
                            reason, account_id, ..
                        } = &ev
                        {
                            left = true;
                            left_reasons.push((*account_id, *reason));
                        }
                        // BEACON_FT-9 / ENTER-1: the chain's serial, for the chain_end the WorldServer sends back (HostService::command)
                        if let WorldEvent::Content(frontier_instance::ContentEvent::Chain {
                            character_id,
                            activity,
                            beat,
                            ..
                        }) = &ev
                        {
                            self.registry.note_chain(*character_id, *activity, beat);
                        }
                        if let Some(bus) = &self.bus {
                            bus.publish(ev);
                        }
                    }
                    Output::Log(note) => {
                        let mut line = Line::new(note.note);
                        for (k, v) in note.fields {
                            line.fields.push((
                                k,
                                match v {
                                    LogValue::I(i) => J::from(i),
                                    LogValue::S(s) => J::from(s),
                                    LogValue::B(b) => J::from(b),
                                    LogValue::L(l) => J::from(l),
                                    LogValue::J(j) => {
                                        serde_json::from_str(&j).unwrap_or(J::String(j))
                                    }
                                },
                            ));
                        }
                        if matches!(
                            note.note,
                            "ah_instance" | "ah_join" | "ah_supersede" | "ah_reservation"
                        ) {
                            line.fields.push((
                                "host_id",
                                J::from(crate::adapter::host_hex(self.ctx.host_id)),
                            ));
                        }
                        // ServerRE-log (Y8): the Python's ah_instance member line carries `instance` (Instance.describe():
                        // key, host_id, generation, members); run_beacon_ft.py matches `instance.key == ["activity", row]`
                        if note.note == "ah_instance"
                            && line
                                .fields
                                .iter()
                                .any(|(k, v)| *k == "change" && v == "member")
                        {
                            line.fields.push(("instance", self.describe_instance()));
                        }
                        let conn = self.conn_of(note.link.or(cause));
                        self.sink.line(&conn, line);
                    }
                    Output::Empty => empty = true,
                }
            }
            if left {
                let remaining: Vec<(u8, LinkId)> = self
                    .instance
                    .view()
                    .members()
                    .iter()
                    .map(|m| (m.index, m.link))
                    .collect();
                let live: BTreeSet<LinkId> = remaining.iter().map(|x| x.1).collect();
                let gone_links: Vec<LinkId> = self
                    .members
                    .keys()
                    .copied()
                    .filter(|l| !live.contains(l))
                    .collect();
                self.registry
                    .left(self.id, &gone_links, &left_reasons, &remaining);
                let live: BTreeSet<LinkId> = self
                    .instance
                    .view()
                    .members()
                    .iter()
                    .map(|m| m.link)
                    .collect();
                let leavers: Vec<LinkId> = self
                    .members
                    .keys()
                    .copied()
                    .filter(|l| !live.contains(l))
                    .collect();
                for l in leavers {
                    self.members.remove(&l);
                    self.registry.member_gone(self.id, l, false);
                }
            }
            // after the leavers are known to the router: an empty instance ends unless a launch / join is on its way
            if empty && self.registry.instance_empty(self.id) {
                ctx.stop();
            }
            for l in gone {
                // the shell closed the link (its queue was full): it leaves as a closed link would
                queue.push((Input::Closed { link: l }, Some(l)));
            }
        }
        self.diag_after_run();
        if self.track_holders {
            let view = self.instance.view();
            let members = view.members();
            let now: Vec<(u8, LinkId)> = view
                .authority()
                .iter()
                .filter_map(|(b, r)| {
                    let m = r.machine?;
                    members
                        .iter()
                        .find(|x| x.identity.machine == m)
                        .map(|x| (*b, x.link))
                })
                .collect();
            if now != self.holders {
                self.holders = now.clone();
                self.registry.set_holders(self.id, now);
            }
        }
        let reserved = self.instance.core().reserved_count();
        if reserved != self.reserved {
            self.reserved = reserved;
            let list = self
                .instance
                .view()
                .reserved()
                .into_iter()
                .map(|(i, id)| (i, id.machine.0, id.character_id))
                .collect();
            self.registry.set_reserved(self.id, list);
        }
        {
            let now: Vec<(LinkId, u8)> = self
                .instance
                .view()
                .members()
                .iter()
                .filter_map(|m| m.entered_bubble.map(|b| (m.link, b)))
                .collect();
            if now != self.bubbles {
                self.bubbles = now.clone();
                self.registry.set_bubbles(self.id, now);
            }
        }
        let at = self
            .instance
            .next_wake()
            .and_then(|ms| self.base.map(|b| b + std::time::Duration::from_millis(ms)));
        self.wake.rearm(ctx, at, || InstMsg::Wake);
    }
}

// ServerRE CX1 (S1): what the diagnostics (crate::diag) see of this instance
impl InstanceActor {
    /// A world event of this instance: a leave is kept for the next membership report, a chain is an instance event.
    fn diag_world_event(&mut self, ev: &WorldEvent) {
        let Some(d) = &self.diag else { return };
        if let WorldEvent::MemberLeft {
            account_id,
            member_index,
            reason,
            ..
        } = ev
        {
            self.diag_left.push((*account_id, *member_index, *reason));
        } else if let Some(c) = crate::diag::chain_event(ev) {
            d.event(self.id, c);
        }
    }

    /// After every handled input: a changed member set (join, leave, host change) is reported with the instance's state.
    fn diag_after_run(&mut self) {
        let Some(d) = &self.diag else { return };
        // a join or a host change goes out as a membership (generation + 1); a leave comes as MemberLeft
        let gen = self.instance.view().generation();
        if self.diag_gen == Some(gen) && self.diag_left.is_empty() {
            return;
        }
        self.diag_gen = Some(gen);
        let now: Vec<(u8, LinkId)> = self
            .instance
            .view()
            .members()
            .iter()
            .map(|m| (m.index, m.link))
            .collect();
        if now == self.diag_members && self.diag_left.is_empty() {
            return;
        }
        self.diag_members = now;
        let left = std::mem::take(&mut self.diag_left);
        let members = &self.members;
        let conn_of = |l: LinkId| members.get(&l).map(|m| m.link.conn().to_string());
        d.membership(crate::diag::snapshot(
            self.id,
            self.ctx.host_id,
            &self.instance,
            &conn_of,
            &self.registry,
            left,
        ));
    }

    /// A kind 21 with a transfer block: the member's merged block (destination, source, sub-stage, sequence).
    fn diag_transfer(&self, link: LinkId) {
        let Some(d) = &self.diag else { return };
        if let Some(b) = self
            .instance
            .view()
            .member(link)
            .and_then(|m| frontier_instance::TransferBlock::of(&m.record))
        {
            d.transfer(link, b);
        }
    }
}

impl InstanceActor {
    /// `Instance.describe()` for the ah_instance member line: {key, host_id, generation, members [{index, machine,
    /// character_id, bubble}]} (the Python's reserved / authority / udp are not given).
    fn describe_instance(&self) -> J {
        let key = self.registry.key_json(self.id);
        let view = self.instance.view();
        let members: Vec<J> = view
            .members()
            .iter()
            .map(|m| {
                serde_json::json!({"index": m.index, "machine": format!("{:?}", m.identity.machine),
                                   "character_id": m.identity.character_id, "bubble": m.snapshot_bubble})
            })
            .collect();
        serde_json::json!({"key": key, "host_id": crate::adapter::host_hex(self.ctx.host_id),
                           "generation": view.generation(), "members": members})
    }

    /// peer_watch_x360 `observe` after the instance handled the message: this member, what it reported, every live member.
    fn feed_peer(
        &mut self,
        ctx: &Ctx<Self>,
        feed: &dyn crate::peer::PeerFeed,
        link: LinkId,
        obs: crate::peer::PeerObs,
    ) {
        if obs == crate::peer::PeerObs::Other {
            let now = self.now_ro(ctx);
            if self
                .peer_other_at
                .is_some_and(|t| now.saturating_sub(t) < 1000)
            {
                return;
            }
            self.peer_other_at = Some(now);
        }
        let view = self.instance.view();
        let info = |m: &frontier_instance::MemberView| crate::peer::PeerMemberInfo {
            index: Some(i64::from(m.index)),
            player: self.registry.xuid_of(m.link),
            machine: Some(
                m.identity
                    .machine
                    .0
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            ),
            bubble: m.entered_bubble.or(m.in_bubble).map(i64::from),
        };
        let members: Vec<crate::peer::PeerMemberInfo> = view.members().iter().map(info).collect();
        let Some(me) = view.member(link).map(|m| info(&m)) else {
            return;
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64());
        feed.observe(self.ctx.host_id, &me, &obs, &members, now);
    }

    fn now_ro(&self, ctx: &Ctx<Self>) -> Millis {
        match self.base {
            Some(b) => ctx.now().saturating_duration_since(b).as_millis() as Millis,
            None => 0,
        }
    }
}

impl Actor for InstanceActor {
    type Msg = InstMsg;

    fn started(&mut self, ctx: &mut Ctx<Self>) {
        let _ = self.now(ctx);
        if !self.dumps_pattern.is_empty() {
            let d = self.content.dumps(&self.dumps_pattern);
            for problem in d.problems.iter().take(5) {
                self.sink.line(
                    &self.conn,
                    Line::new("ah_sensors_error").f("error", problem.clone()),
                );
            }
            // the bubbles that have a dump: a refresh naming another gets no snapshot, before any authority change (V5)
            if d.single.is_none() {
                let bubbles: Vec<u8> = d
                    .by_bubble
                    .keys()
                    .filter_map(|b| u8::try_from(*b).ok())
                    .collect();
                self.instance.set_dumped_bubbles(Some(bubbles));
            }
            self.ctx.dumps = d;
        }
        if let Some((factory, launch)) = self.features.take() {
            let built = factory(&launch, &self.content, &self.ctx.dumps);
            if built.time_of_day.is_some() || built.arm_triggers.is_some() {
                // LAIR-4: what the sandbox file sets for this section (activityhost._cfg's sandbox.ah_overrides), before any member
                self.sink.line(
                    &self.conn,
                    Line::new("ah_sandbox_overrides")
                        .f("scenario", launch.scenario.clone())
                        .opt("ah_arm_triggers", built.arm_triggers.clone())
                        .opt(
                            "ah_time_of_day",
                            built.time_of_day.as_ref().map(time_of_day_json),
                        ),
                );
            }
            if let Some(t) = built.time_of_day {
                self.instance.set_time_of_day_setting(t);
            }
            for f in built.features {
                self.instance.add_feature(f);
            }
        }
    }

    fn handle(&mut self, msg: InstMsg, ctx: &mut Ctx<Self>) {
        match msg {
            InstMsg::Join {
                link,
                body,
                req,
                session,
                activity_index,
            } => {
                if let Some(a) = activity_index {
                    // the member's own launch (WorldEvent::MemberJoined.activity_index: the activity record, mission end)
                    self.instance.set_join_activity(req.link, a);
                }
                let id = req.link;
                let mut ad = LinkAdapter {
                    join_body: body,
                    session,
                    ..LinkAdapter::default()
                };
                // the member index the instance gives it is learnt from its membership entry below
                if let Some(old) = self.members.remove(&id) {
                    ad.record = old.ad.record;
                    ad.kinds = old.ad.kinds;
                    ad.push_id = old.ad.push_id;
                }
                self.members.insert(id, Member { link, ad });
                self.run(ctx, Input::Join(req), Some(id));
                if let Some(v) = self.instance.view().member(id) {
                    if let Some(m) = self.members.get_mut(&id) {
                        m.ad.member_index = Some(v.index);
                    }
                    self.registry.set_member_index(id, v.index);
                }
            }
            InstMsg::Client { link, id, payload } => {
                let Some(m) = self.members.get_mut(&link) else {
                    return;
                };
                let (msg, line) = m.ad.decode(&self.ctx, id, &payload);
                let obs = m.ad.peer.take();
                self.sink.line(m.link.conn(), line);
                if let Some(msg) = msg {
                    // ST-8 ghost_rescue: a kind 13 for a machine with no reservation (looked at before the instance handles it)
                    let release = match &msg {
                        frontier_instance::ClientMsg::ReleasePeer { machine }
                            if self.registry.ghost.get().is_some() =>
                        {
                            let reserved = self
                                .instance
                                .view()
                                .reserved()
                                .iter()
                                .any(|(_, r)| r.machine == *machine);
                            (!reserved).then_some(*machine)
                        }
                        _ => None,
                    };
                    let transfer = self.diag.is_some() && crate::diag::is_transfer(&msg);
                    self.run(ctx, Input::Client { link, msg }, Some(link));
                    if transfer {
                        self.diag_transfer(link);
                    }
                    if let Some(machine) = release {
                        self.ghost_rescue(ctx, link, machine);
                    }
                }
                if let (Some(feed), Some(obs)) = (self.peer_feed.clone(), obs) {
                    self.feed_peer(ctx, &*feed, link, obs);
                }
            }
            InstMsg::Closed { link } => {
                if self.members.contains_key(&link) {
                    self.run(ctx, Input::Closed { link }, Some(link));
                    self.members.remove(&link);
                }
            }
            InstMsg::Superseded { link } => {
                if self.members.contains_key(&link) {
                    self.run(ctx, Input::Superseded { link }, Some(link));
                    self.members.remove(&link);
                }
            }
            InstMsg::Command(c) => self.run(ctx, Input::Command(c), None),
            InstMsg::Synthetic { link, msg, why } => {
                let Some(m) = self.members.get(&link) else {
                    return;
                };
                self.sink
                    .line(m.link.conn(), Line::new("ah_client").f("synthetic", why));
                self.run(ctx, Input::Client { link, msg }, Some(link));
            }
            InstMsg::Stop => ctx.stop(),
            InstMsg::Wake => {
                self.wake.fired();
                self.run(ctx, Input::Wake, None);
            }
            InstMsg::GhostConfirm { link } => self.ghost_confirm(link),
        }
    }

    fn stopped(&mut self, why: &Exit) {
        if let Some(d) = &self.diag {
            d.ended(self.id);
        }
        self.registry.instance_stopped(self.id);
        if let Some(f) = &self.peer_feed {
            f.forget(self.ctx.host_id);
        }
        let reason = match why {
            Exit::Stopped => "empty".to_string(),
            other => format!("{other:?}"),
        };
        if !matches!(why, Exit::Stopped) {
            // a panic ends this instance only (ARCHITECTURE 1.6): its members get the host-loss path (their links close)
            for m in self.members.values() {
                m.link.close("activity instance ended");
            }
        }
        self.sink.line(
            &self.conn,
            Line::new("ah_instance")
                .f("change", "ended")
                .f("host_id", crate::adapter::host_hex(self.ctx.host_id))
                .f("reason", reason),
        );
    }
}
