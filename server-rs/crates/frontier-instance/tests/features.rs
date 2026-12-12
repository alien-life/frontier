//! Real handlers' behaviour as test features, using nothing but the Feature API (InstanceEvent + InstanceApi + contribute):
//!   * Placements - the sandbox's R133 take-back on leaving, DC2-7's take-back of a gone member's bubble, BT2-R1 / R2 re-placement
//!     (activityhost `_note_in_bubble` / `_leave_tick` / `_gone_take_back` / `_snapshot`'s left_cleared / `_beat_entries`). It runs the
//!     placement scenarios of test_bubble_protocol.py (SharedReplace 3, ReplaceGeneration 3) and test_gone_owner.py
//!     (LastInBubbleGone 5).
//!   * DayClock - cosmo_roam_x360's day cycle (PT1 A3 / REL2 smooth sky): ONE feature timer per instance at the next quantised step
//!     instead of every link's tick comparing (`_time_of_day` wrapper + `_time_of_day_change`).
//!   * FireteamLeave - the leave hooks (fireteam_x360 `_on_leave` / `LEAVE_LISTENERS`, instance_fireteam's regroup on the
//!     matchmaking host's leave): MemberLeft -> a world event.
//!   * KillTally + BossGuard - incidents -> a raised `unit_death` event -> a second feature that counts and publishes `boss_kill`
//!     (the `_claim_death` / `_script_event` chains between handlers, without wrapping).

mod common;
use common::*;
use frontier_instance::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

const SQUAD_AUTH: u32 = 0x8080_1234;

// ======================================================================================================================
// Placements
// ======================================================================================================================

#[derive(Clone, Copy, Debug)]
struct PlaceCfg {
    /// sandbox "on_leave": "clear" (R133)
    on_leave_clear: bool,
    /// BT2-R1 ah_shared_replace: the "place afresh" mark is the instance's
    shared_replace: bool,
    /// BT2-R2 ah_replace_new_generation
    replace_new_generation: bool,
    beat_delay_ms: Millis,
}

impl PlaceCfg {
    fn legacy() -> PlaceCfg {
        PlaceCfg {
            on_leave_clear: true,
            shared_replace: false,
            replace_new_generation: false,
            beat_delay_ms: 500,
        }
    }
    fn bt2() -> PlaceCfg {
        PlaceCfg {
            shared_replace: true,
            replace_new_generation: true,
            ..PlaceCfg::legacy()
        }
    }
}

#[derive(Clone, Debug)]
struct Placement {
    bubble: u8,
    generation: i64,
    cleared: bool,
}

#[derive(Default, Debug)]
struct PlaceState {
    placed: BTreeMap<SlotKey, Placement>,
    beats_fired: BTreeSet<String>,
    replace_beats: BTreeSet<String>,
    left_cleared_instance: BTreeSet<u8>,
    left_cleared_link: BTreeMap<LinkId, BTreeSet<u8>>,
    /// (beat, generation) of every firing
    fired: Vec<(String, i64)>,
    take_backs: Vec<u8>,
    skipped: u32,
}

struct Placements {
    cfg: PlaceCfg,
    st: Arc<Mutex<PlaceState>>,
}

fn key_of(bubble: u8) -> SlotKey {
    SlotKey {
        bundle: 0x5A5A_0000 | bubble as u32,
        kind: 1,
        index: 1,
    }
}

fn squad_row(key: SlotKey, generation: i64, count: i64) -> SensorRow {
    SensorRow {
        slot: key,
        auth: SQUAD_AUTH,
        body: RowBody::Value(Record::st([
            (0x44, Record::int(generation)),
            (0, Record::int(count)),
        ])),
        reset: false,
        sense: true,
    }
}

impl Placements {
    fn beat(view: &InstanceView<'_>, bubble: u8) -> String {
        format!("sandbox:{}:{}", view.scenario().name, bubble)
    }

    fn left_cleared<'s>(&self, st: &'s mut PlaceState, link: LinkId) -> &'s mut BTreeSet<u8> {
        if self.cfg.shared_replace {
            &mut st.left_cleared_instance
        } else {
            st.left_cleared_link.entry(link).or_default()
        }
    }

    /// `_clear_keys`: the clear form (generation + 1, counts 0) for every placed squad of the bubble, to every member
    fn clear(&self, st: &mut PlaceState, bubble: u8, api: &mut InstanceApi<'_>) {
        let mut rows = Vec::new();
        for (k, p) in st
            .placed
            .iter_mut()
            .filter(|(_, p)| p.bubble == bubble && !p.cleared)
        {
            p.generation += 1;
            p.cleared = true;
            rows.push(squad_row(*k, p.generation, 0));
        }
        if !rows.is_empty() {
            api.broadcast_rows(rows);
        }
    }

    fn fire(&self, st: &mut PlaceState, bubble: u8, api: &mut InstanceApi<'_>) {
        let beat = Placements::beat(&api.view(), bubble);
        let bump = st.replace_beats.remove(&beat);
        let mut rows = Vec::new();
        for (k, p) in st.placed.iter_mut().filter(|(_, p)| p.bubble == bubble) {
            // BT2-R2: a firing after a take-back goes out one past the last known generation, else the compiled one (1)
            p.generation = if bump { p.generation + 1 } else { 1 };
            rows.push(squad_row(*k, p.generation, 2));
            st.fired.push((beat.clone(), p.generation));
        }
        st.beats_fired.insert(beat);
        api.broadcast_rows(rows);
    }
}

impl Feature for Placements {
    fn name(&self) -> &'static str {
        "placements"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        let st_arc = self.st.clone();
        let mut st = st_arc.lock().unwrap();
        match ev {
            InstanceEvent::Command { name, args } if name == "place" => {
                let b: u8 = args[0].parse().unwrap();
                st.placed.insert(
                    key_of(b),
                    Placement {
                        bubble: b,
                        generation: 1,
                        cleared: false,
                    },
                );
                let beat = Placements::beat(&api.view(), b);
                st.beats_fired.insert(beat);
            }
            InstanceEvent::Command { name, args } if name == "refire" => {
                let b: u8 = args[0].parse().unwrap();
                self.fire(&mut st, b, api);
            }
            // R133 `_note_in_bubble` + `_leave_tick`: the placed bubbles the client is not in are left; taken back unless another
            // member is there (the last member to leave takes them back)
            InstanceEvent::InBubble { link, bubble, .. } if self.cfg.on_leave_clear => {
                let leaving: BTreeSet<u8> = st
                    .placed
                    .values()
                    .filter(|p| p.bubble != *bubble && !p.cleared)
                    .map(|p| p.bubble)
                    .collect();
                for b in leaving {
                    if api.view().members_in(b).iter().any(|l| l != link) {
                        continue;
                    }
                    self.clear(&mut st, b, api);
                    self.left_cleared(&mut st, *link).insert(b);
                }
            }
            // `_snapshot`: a bubble taken back is placed afresh at the next entry (its sandbox beat re-armed)
            InstanceEvent::BubbleEntered { link, bubble, .. } => {
                let lc = self.left_cleared(&mut st, *link);
                if lc.remove(bubble) {
                    let beat = Placements::beat(&api.view(), *bubble);
                    st.beats_fired.remove(&beat);
                    if self.cfg.replace_new_generation {
                        st.replace_beats.insert(beat);
                    }
                    for p in st.placed.values_mut().filter(|p| p.bubble == *bubble) {
                        p.cleared = false;
                    }
                }
                let beat = Placements::beat(&api.view(), *bubble);
                if st.placed.values().any(|p| p.bubble == *bubble)
                    && !st.beats_fired.contains(&beat)
                {
                    api.schedule_in(*bubble as u64, self.cfg.beat_delay_ms); // ah_beat_delay
                }
            }
            InstanceEvent::Timer { key } => {
                self.fire(&mut st, *key as u8, api);
            }
            // DC2-7 `_gone_take_back`: the gone member was the last one in a bubble
            InstanceEvent::MemberLeft {
                reason, emptied, ..
            } if api.view().config().gone_owner && reason.gone().is_some() => {
                if !(self.cfg.shared_replace && self.cfg.replace_new_generation) {
                    st.skipped += 1;
                    api.log(LogNote::new("ah_gone_take_back").b("skipped", true));
                    return;
                }
                for b in emptied {
                    if !self.cfg.on_leave_clear
                        || !st.placed.values().any(|p| p.bubble == *b && !p.cleared)
                    {
                        continue;
                    }
                    self.clear(&mut st, *b, api);
                    st.left_cleared_instance.insert(*b);
                    st.take_backs.push(*b);
                    api.log(LogNote::new("ah_gone_take_back").i("bubble", *b as i64));
                }
            }
            _ => {}
        }
    }
}

fn placements(cfg: InstanceConfig, pc: PlaceCfg) -> (Scene, Arc<Mutex<PlaceState>>) {
    let st = Arc::new(Mutex::new(PlaceState::default()));
    let mut s = Scene::bare(cfg);
    s.inst.add_feature(Box::new(Placements {
        cfg: pc,
        st: st.clone(),
    }));
    (s.joined(), st)
}

const BEAT6: &str = "sandbox:cosmo_patrols_1:6";
const BEAT7: &str = "sandbox:cosmo_patrols_1:7";

// ---- test_bubble_protocol.py SharedReplace (staging 2026-10-20 Mothyards) ----

fn shared_replace(pc: PlaceCfg) -> (Scene, Arc<Mutex<PlaceState>>) {
    let (mut s, st) = placements(InstanceConfig::default(), pc);
    s.enter1("A", 7);
    s.enter("A", 6, Some(7), 3, Some(7));
    s.command("place", &["6"]);
    s.enter("A", 13, Some(6), 4, Some(6));
    assert!(
        st.lock().unwrap().placed[&key_of(6)].cleared,
        "A's leave took the Mothyards' placements back"
    );
    s.enter1("F", 7);
    s.enter("F", 6, Some(7), 3, Some(7));
    (s, st)
}

#[test]
fn legacy_the_new_holder_gets_no_population() {
    let (_s, st) = shared_replace(PlaceCfg::legacy());
    let st = st.lock().unwrap();
    assert!(
        st.placed[&key_of(6)].cleared,
        "legacy: still taken back for F (the staging bug)"
    );
    assert!(
        st.beats_fired.contains(BEAT6),
        "legacy: the bubble's sandbox beat counts as fired"
    );
}

#[test]
fn shared_replace_places_afresh_for_any_member() {
    let (mut s, st) = shared_replace(PlaceCfg {
        shared_replace: true,
        ..PlaceCfg::legacy()
    });
    {
        let st = st.lock().unwrap();
        assert!(
            !st.placed[&key_of(6)].cleared,
            "F's entry places the bubble afresh"
        );
        assert!(
            !st.beats_fired.contains(BEAT6),
            "the sandbox beat of 6 fires again"
        );
        assert!(!st.left_cleared_instance.contains(&6));
    }
    s.advance(600);
    assert!(
        st.lock().unwrap().beats_fired.contains(BEAT6),
        "and fires after the beat delay"
    );
}

#[test]
fn bt2_turns_shared_replace_on() {
    assert!(PlaceCfg::bt2().shared_replace);
}

// ---- test_bubble_protocol.py ReplaceGeneration (bt2m2) ----

fn replace_generation(pc: PlaceCfg) -> (Scene, Arc<Mutex<PlaceState>>) {
    let (mut s, st) = placements(InstanceConfig::default(), pc);
    s.enter1("A", 7);
    s.enter("A", 6, Some(7), 3, Some(7));
    s.command("place", &["6"]);
    s.enter("A", 13, Some(6), 4, Some(6));
    assert_eq!(
        st.lock().unwrap().placed[&key_of(6)].generation,
        2,
        "the clear's generation"
    );
    s.enter("A", 6, Some(13), 5, Some(13)); // the same member comes back (bt2m2's B)
    s.advance(600); // the beat delay
    (s, st)
}

#[test]
fn legacy_the_refire_carries_the_stale_generation() {
    let (_s, st) = replace_generation(PlaceCfg::legacy());
    assert_eq!(
        st.lock().unwrap().fired.last().unwrap(),
        &(BEAT6.to_string(), 1),
        "legacy: generation 1 < the clear's 2"
    );
}

#[test]
fn the_refire_goes_out_past_the_clear() {
    let (mut s, st) = replace_generation(PlaceCfg::bt2());
    assert_eq!(st.lock().unwrap().fired.last().unwrap().1, 3);
    assert_eq!(st.lock().unwrap().placed[&key_of(6)].generation, 3);
    // the rows reached the console: a squad row with generation 3
    let rows: Vec<RowsUpdate> = s
        .sent("A", 0)
        .iter()
        .filter_map(|m| {
            if let HostMsg::Rows(r) = m {
                Some((**r).clone())
            } else {
                None
            }
        })
        .collect();
    assert!(rows.iter().any(|r| r.rows.iter().any(
        |x| x.body == RowBody::Value(Record::st([(0x44, Record::int(3)), (0, Record::int(2))]))
    )));
    s.command("refire", &["6"]);
    assert_eq!(
        st.lock().unwrap().fired.last().unwrap().1,
        1,
        "only the firing after the re-entry is bumped"
    );
}

#[test]
fn bt2_turns_replace_new_generation_on() {
    assert!(PlaceCfg::bt2().replace_new_generation);
}

// ---- test_gone_owner.py LastInBubbleGone (placements): F holds 7 alone, F is gone; A later walks into 7 ----

fn staging() -> InstanceConfig {
    InstanceConfig {
        epoch_lockstep: ScenarioScoped::On,
        index_scheme: IndexScheme::Pool {
            join_grant: 500,
            quarantine_ms: 300_000,
        },
        member_index_reuse: MemberIndexReuse::Above,
        ..InstanceConfig::bt2()
    }
}

fn prod() -> InstanceConfig {
    InstanceConfig {
        shared_claims: SharedClaims::Handoff,
        heir_guard: true,
        ..InstanceConfig::default()
    }
}

fn last_in_bubble_gone(cfg: InstanceConfig, pc: PlaceCfg) -> (Scene, Arc<Mutex<PlaceState>>) {
    let (mut s, st) = placements(cfg, pc);
    s.enter1("A", 7);
    s.enter1("F", 7);
    s.enter("A", 6, Some(7), 3, Some(7));
    s.command("place", &["7"]);
    s.close("F");
    s.enter("A", 7, Some(6), 5, Some(6));
    (s, st)
}

#[test]
fn off_the_placements_stand_and_nothing_is_placed_again() {
    for (cfg, pc) in [(prod(), PlaceCfg::legacy()), (staging(), PlaceCfg::bt2())] {
        let (_s, st) = last_in_bubble_gone(cfg, pc);
        let st = st.lock().unwrap();
        assert!(
            !st.placed[&key_of(7)].cleared,
            "the gone member's placements were never taken back"
        );
        assert!(
            st.beats_fired.contains(BEAT7),
            "the bubble's sandbox beat still counts as fired: no re-placement"
        );
    }
}

#[test]
fn on_the_gone_members_bubble_is_taken_back_and_placed_afresh_at_the_next_entry() {
    let (mut s, st) = last_in_bubble_gone(
        InstanceConfig {
            gone_owner: true,
            ..staging()
        },
        PlaceCfg::bt2(),
    );
    {
        let st = st.lock().unwrap();
        assert_eq!(st.take_backs, vec![7]);
        assert!(
            !st.beats_fired.contains(BEAT7),
            "A's entry re-arms the bubble's sandbox beat"
        );
        assert!(
            st.replace_beats.contains(BEAT7),
            "its squads go out past the clear's generation"
        );
        assert!(!st.placed[&key_of(7)].cleared);
        assert!(!st.left_cleared_instance.contains(&7));
    }
    s.advance(600);
    assert_eq!(
        st.lock().unwrap().fired.last().unwrap(),
        &(BEAT7.to_string(), 3),
        "placed afresh one past the clear (2)"
    );
}

#[test]
fn on_the_clear_goes_out_on_the_member_still_there() {
    let (mut s, st) = placements(
        InstanceConfig {
            gone_owner: true,
            ..staging()
        },
        PlaceCfg::bt2(),
    );
    s.enter1("A", 7);
    s.enter1("F", 7);
    s.enter("A", 6, Some(7), 3, Some(7));
    s.command("place", &["7"]);
    let mark = s.mark();
    s.close("F");
    let st = st.lock().unwrap();
    assert!(st.placed[&key_of(7)].cleared);
    assert_eq!(
        st.placed[&key_of(7)].generation,
        2,
        "the clear form: generation + 1, counts 0"
    );
    assert!(st.left_cleared_instance.contains(&7));
    let clear = RowBody::Value(Record::st([(0x44, Record::int(2)), (0, Record::int(0))]));
    assert!(
        s.sent("A", mark)
            .iter()
            .any(|m| matches!(m, HostMsg::Rows(r) if r.rows.iter().any(|x| x.body == clear))),
        "the clear row goes out on A's link"
    );
}

#[test]
fn on_a_bubble_another_member_is_in_is_left_alone() {
    let (mut s, st) = placements(
        InstanceConfig {
            gone_owner: true,
            ..staging()
        },
        PlaceCfg::bt2(),
    );
    s.enter1("A", 7);
    s.enter1("F", 7);
    s.command("place", &["7"]);
    s.close("A");
    let st = st.lock().unwrap();
    assert!(
        !st.placed[&key_of(7)].cleared,
        "F is in 7: it is F's bubble now (the heir), nothing taken back"
    );
    assert!(st.take_backs.is_empty());
}

#[test]
fn without_the_bt2_replace_settings_it_is_skipped() {
    let (_s, st) = last_in_bubble_gone(
        InstanceConfig {
            gone_owner: true,
            ..prod()
        },
        PlaceCfg::legacy(),
    );
    let st = st.lock().unwrap();
    assert_eq!(st.skipped, 1);
    assert!(!st.placed[&key_of(7)].cleared);
}

// ======================================================================================================================
// DayClock (cosmo_roam_x360 day cycle; REL2 smooth sky step 0.0005 over 2400 s = a step every 1.2 s)
// ======================================================================================================================

struct DayClock {
    period_ms: i64,
    /// steps per day (1 / step)
    steps: i64,
    fired: Arc<Mutex<u32>>,
}

impl DayClock {
    fn step_ms(&self) -> i64 {
        self.period_ms / self.steps
    }

    /// `day_value`: the time of day at a wall time, quantised to the step (linear curve), in [0, 1)
    fn value(&self, wall: i64) -> f32 {
        let s = self.step_ms();
        let n = ((wall.rem_euclid(self.period_ms) + s / 2) / s) % self.steps;
        n as f32 / self.steps as f32
    }

    /// the wall time at which the quantised value next changes
    fn next_change(&self, wall: i64) -> i64 {
        let s = self.step_ms();
        ((wall + s / 2) / s + 1) * s - s / 2
    }

    fn tick(&self, api: &mut InstanceApi<'_>) {
        let wall = api.view().wall_ms();
        api.set_time_of_day(Some(self.value(wall)));
        let at = self.next_change(wall) - api.view().wall_ms() + api.now() as i64;
        api.schedule_at(1, at.max(api.now() as i64 + 1) as Millis);
        *self.fired.lock().unwrap() += 1;
    }
}

impl Feature for DayClock {
    fn name(&self) -> &'static str {
        "day_clock"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::MemberJoined { .. } if !api.is_scheduled(1) => self.tick(api),
            InstanceEvent::Timer { key: 1 } => self.tick(api),
            InstanceEvent::Spawned { .. } => {
                api.set_time_of_day(Some(self.value(api.view().wall_ms())))
            }
            _ => {}
        }
    }
}

#[test]
fn day_clock_is_one_instance_timer_and_every_spawned_console_follows_it() {
    let fired = Arc::new(Mutex::new(0));
    let mut s = Scene::bare(InstanceConfig {
        spawn_delay_ms: Some(200),
        ..InstanceConfig::default()
    });
    s.inst.add_feature(Box::new(DayClock {
        period_ms: 2_400_000,
        steps: 2000,
        fired: fired.clone(),
    }));
    let mut s = s.joined();
    s.enter1("A", 7);
    s.enter1("F", 13);
    s.advance(300); // both spawned
    let mark = s.mark();
    let before = *fired.lock().unwrap();
    for _ in 0..120 {
        s.advance(100);
        // never more than one day-clock timer in the instance, whatever the member count
        let timers = s.inst.core().debug_timers();
        assert_eq!(
            timers
                .iter()
                .filter(|(id, _)| matches!(id, TimerId::Feature(..)))
                .count(),
            1
        );
    }
    let ticks = *fired.lock().unwrap() - before;
    assert!(
        (9..=11).contains(&ticks),
        "12 s at a 1.2 s step: {ticks} timer firings for the whole instance"
    );
    for who in ["A", "F"] {
        let tod: Vec<f32> = s
            .sent(who, mark)
            .iter()
            .filter_map(|m| match m {
                HostMsg::Rows(r) if r.why == RowsWhy::TimeOfDay => {
                    r.lifetime.and_then(|l| l.time_of_day)
                }
                _ => None,
            })
            .collect();
        assert!(
            (9..=11).contains(&tod.len()),
            "{who}: one Lifetime delta per step: {tod:?}"
        );
        assert!(
            tod.windows(2).all(|w| w[0] != w[1]),
            "{who}: only when the value moved"
        );
        let lt = s
            .sent(who, mark)
            .iter()
            .rev()
            .find_map(|m| {
                if let HostMsg::Rows(r) = m {
                    r.lifetime
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(lt.state, 3, "{who}: the spawn state");
    }
}

// ======================================================================================================================
// FireteamLeave (LEAVE_LISTENERS / _mm_regroup)
// ======================================================================================================================

struct FireteamLeave;

impl Feature for FireteamLeave {
    fn name(&self) -> &'static str {
        "fireteam_leave"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        if let InstanceEvent::MemberLeft {
            identity,
            reason,
            was_mm_host,
            remaining,
            ..
        } = ev
        {
            api.publish(WorldEvent::Custom {
                topic: "fireteam_left".into(),
                data: Record::st([
                    (0, Record::int(identity.account_id)),
                    (1, Record::int(reason.gone().is_some() as i64)),
                ]),
            });
            if *was_mm_host && *remaining >= 2 {
                api.publish(WorldEvent::Custom {
                    topic: "mm_regroup".into(),
                    data: Record::int(identity.account_id),
                });
            }
        }
    }
}

fn customs(s: &Scene, topic: &str) -> Vec<Record> {
    s.out
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(WorldEvent::Custom { topic: t, data }) if t == topic => {
                Some(data.clone())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn leave_listener_sees_every_leave_with_its_kind_and_the_regroup_case() {
    let mut s = Scene::bare(InstanceConfig::default())
        .with_feature(Box::new(FireteamLeave))
        .joined();
    s.join("G", MG, 25, 26);
    s.enter1("A", 7);
    s.close("A"); // member 0 = the matchmaking host, two remain: regroup
    s.send("F", ClientMsg::Leave); // kind 14: not "gone"
    let left = customs(&s, "fireteam_left");
    assert_eq!(left.len(), 2);
    assert_eq!(left[0].int_at(&[0]), Some(21));
    assert_eq!(left[0].int_at(&[1]), Some(1), "closed = gone");
    assert_eq!(left[1].int_at(&[1]), Some(0), "kind 14 = not gone");
    assert_eq!(customs(&s, "mm_regroup"), vec![Record::int(21)]);
}

// ======================================================================================================================
// KillTally -> BossGuard: two features talking through a raised event (no wrapper chain)
// ======================================================================================================================

struct KillTally;

impl Feature for KillTally {
    fn name(&self) -> &'static str {
        "kill_tally"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        if let InstanceEvent::Incident { link, incident } = ev {
            if incident.names.iter().any(|n| n == "unit_death") {
                let who = api
                    .view()
                    .member(*link)
                    .map(|m| m.identity.account_id)
                    .unwrap_or(0);
                api.raise(
                    "unit_death",
                    Record::st([
                        (0, Record::int(who)),
                        (
                            1,
                            Record::int(
                                incident
                                    .victim
                                    .as_ref()
                                    .and_then(|v| v.type_hash)
                                    .unwrap_or(0) as i64,
                            ),
                        ),
                    ]),
                );
            }
        }
    }
}

/// the boss dies when its unit dies; a kill guard (PT8): a second "death" within the guard window is ignored
struct BossGuard {
    boss: u32,
    guard_ms: Millis,
    last: Option<Millis>,
}

impl Feature for BossGuard {
    fn name(&self) -> &'static str {
        "boss_guard"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        if let InstanceEvent::Custom { topic, from, data } = ev {
            assert_eq!(*from, "kill_tally");
            if topic == "unit_death" && data.int_at(&[1]) == Some(self.boss as i64) {
                let now = api.now();
                if self.last.is_some_and(|t| now < t + self.guard_ms) {
                    api.log(LogNote::new("boss_guard").s("ignored", "within the guard"));
                    return;
                }
                self.last = Some(now);
                api.publish(WorldEvent::Custom {
                    topic: "boss_kill".into(),
                    data: Record::int(data.int_at(&[0]).unwrap_or(0)),
                });
            }
        }
    }
}

#[test]
fn raised_events_chain_features_in_order() {
    let mut s = Scene::bare(InstanceConfig::default())
        .with_feature(Box::new(KillTally))
        .with_feature(Box::new(BossGuard {
            boss: 0xB055,
            guard_ms: 5000,
            last: None,
        }))
        .joined();
    let kill = |victim: u32| {
        ClientMsg::Incident(Arc::new(Incident {
            records: vec![vec![649]],
            names: vec!["unit_death".into()],
            victim: Some(Party {
                player: None,
                type_hash: Some(victim),
            }),
            ..Incident::default()
        }))
    };
    s.send("F", kill(0x1234)); // fodder
    s.send("F", kill(0xB055)); // the boss
    s.send("A", kill(0xB055)); // the same death reported again 1 ms later: guarded
    s.advance(6000);
    s.send("A", kill(0xB055));
    assert_eq!(
        customs(&s, "boss_kill"),
        vec![Record::int(23), Record::int(21)]
    );
    assert_eq!(s.logs("boss_guard").len(), 1);
}
