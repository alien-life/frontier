//! The beacons on the live host (X1d): [`BeaconLayer`] (one per process: the core, the fireteam module, the notice hub, the
//! registry) and [`BeaconFeature`] (one per instance, added by the host's factory while instance_beacon_x360.py is composed).
//!
//! The Python ran `tick` from every host link's `on_tick`; here a member is ticked at its join, bubble changes, transfer states, and
//! every `TICK_MS` (the markers' re-send, the arrival / stranded watches, the poll's start). The hub's `where` answers and
//! `prompt_done` events arrive on the hub's threads and come back into the instance as `Command::Feature` "beacon_reply" /
//! "beacon_prompt_done" / "fleet_where" (the Python called back into the engine directly). Instance-to-instance facts (the fireteam,
//! every live link) come from the host's registry; levels from the WorldServer's "member_level" commands; fired beats from the
//! script's BEAT events.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use frontier_features::bus::{BeatFired, WalkIn, BEAT, WALK_IN};
use frontier_features::darkness::{FellOut, ReviveOnly, FELL_OUT, REVIVE_ONLY};
use frontier_instance::{
    Command, ContentEvent, Feature, InstanceApi, InstanceEvent, LinkId, LogNote, Notice,
    OrderTargets, TransferSpec, WorldEvent,
};
use frontier_shell::fireteams::{FireteamSource, NoFireteams};
use frontier_shell::notice_hub::NoticeHub;
use serde_json::{json, Map, Value as J};

use super::arrival::{self, ArrCfg, ArrEnv, PStep};
use super::enter1::{self, E1Job, Enter1, Enter1Cfg, Enter1Env};
use super::fleet::{FJob, FLink, Fleet, FleetCfg, FleetEnv};
use super::spots::{self, Spots};
use super::{BeaconCfg, BeaconEnv, Beacons, FleetRes, IxPlan, Job, LinkView, Order, Read, Req};
use crate::raid::{loopback, LaunchBook, Pending};
use crate::service::Registry;
use crate::share::{handler_listed, FtCfg, Party, Rules};
use crate::sink::LineSink;

pub const TICK_KEY: u64 = 1;
pub const TICK_MS: u64 = 250;
const JOB_BASE: u64 = 1 << 20;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

/// What a hub answer belongs to.
/// (host id, purpose, the answer once in)
type Pend = (u64, Waiting, Option<J>);

#[derive(Clone, Debug)]
enum Waiting {
    Beacon {
        link: u64,
        req: Req,
    },
    Fleet {
        leader: i64,
        account: i64,
    },
    /// Y7: a placement's `where` / `teleport` (arrival.rs)
    Place {
        step: PStep,
    },
}

/// The process-wide part.
pub struct BeaconLayer {
    pub core: Mutex<Beacons>,
    pub fleet: Option<Mutex<Fleet>>,
    /// instance_fireteam's BEACON_FT-9 / ENTER-1 state (with the fleet)
    pub enter1: Option<Mutex<Enter1>>,
    pub hub: OnceLock<NoticeHub>,
    pub registry: Arc<Registry>,
    fireteams: Mutex<Arc<dyn FireteamSource>>,
    ft: FtCfg,
    pub area: Option<Arc<crate::area::AreaLayer>>,
    pub raid_book: LaunchBook,
    levels: Mutex<HashMap<i64, i64>>,
    waiting: Mutex<HashMap<u64, Pend>>,
    next_token: Mutex<u64>,
    pub wall: Option<(Map<String, J>, Mutex<frontier_features::wall::Marks>)>,
    /// WALL-B: the launching link -> its Wall decision's boss flag (read by the instance it creates)
    pub wall_boss: Mutex<HashMap<frontier_instance::LinkId, bool>>,
    sink: Arc<dyn LineSink>,
    /// PF2-5 `own_copy`: xdr_beacon_own_copy on -> (ah_shared_instance "fireteam", PM-1's stranger rows under "activity")
    own_copy: Option<(bool, Option<BTreeSet<i32>>)>,
    /// STAB1-L: the last instance serial handed out (`LinkView::instance`; one per BeaconFeature = one per instance)
    instances: AtomicU64,
    /// STAB1-L: the process clock's zero (`BeaconEnv::mono`), set at its first read
    mono_base: OnceLock<tokio::time::Instant>,
}

fn resolve(p: &str, base: &Path) -> std::path::PathBuf {
    crate::activity_settings::resolve(p, base)
}

impl BeaconLayer {
    /// `install`: None unless instance_beacon_x360.py is composed with an `xdr_instance_beacon` object (and the spots load).
    #[allow(clippy::too_many_arguments)]
    pub fn from_settings(
        s: &Map<String, J>,
        base: &Path,
        registry: Arc<Registry>,
        area: Option<Arc<crate::area::AreaLayer>>,
        raid: Option<&crate::raid::RaidLayer>,
        sink: Arc<dyn LineSink>,
    ) -> Option<BeaconLayer> {
        let raw = s.get("xdr_instance_beacon")?.as_object()?;
        if !handler_listed(s, "instance_beacon_x360.py") {
            return None;
        }
        let cfg = BeaconCfg::from_raw(raw);
        let file = raw
            .get("beacons_file")
            .and_then(J::as_str)
            .map(|p| resolve(p, base))
            .filter(|p| p.exists())
            .unwrap_or_else(|| resolve("/rpcs3/XeniaDestiny/server/instances/beacons.json", base));
        let log = |l: crate::adapter::Line| sink.line("hub", l);
        let mut spots_ = match spots::load_beacons(&file) {
            Ok(s) => s,
            Err(e) => {
                log(crate::adapter::Line::new("instance_beacon_spots")
                    .f("reload", "refused")
                    .f("file", file.display().to_string())
                    .f("error", e));
                Spots {
                    radius_m: 3.0,
                    ..Spots::default()
                }
            }
        };
        let extra: Vec<std::path::PathBuf> = raw
            .get("extra_beacons_files")
            .and_then(J::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(J::as_str)
                    .map(|p| resolve(p, base))
                    .collect()
            })
            .unwrap_or_default();
        for (f, e) in spots::merge_extra(&mut spots_, &extra) {
            log(crate::adapter::Line::new("instance_beacon_spots")
                .f("extra", "refused")
                .f("file", f)
                .f("error", e));
        }
        if let Some(w) = raw
            .get("world_beacons_file")
            .and_then(J::as_str)
            .filter(|w| !w.is_empty())
        {
            match spots::load_world_beacons(&resolve(w, base)) {
                Ok(w) => spots_.warp = w,
                Err(e) => log(crate::adapter::Line::new("instance_beacon_world_spots")
                    .f("reload", "refused")
                    .f("file", w)
                    .f("error", e)),
            }
        }
        // the instance layer's plan (instance_x360: areas.json + extra_areas, inside sets, min levels, own sections)
        let mut plan = IxPlan {
            patrol: super::PATROL.into(),
            ..IxPlan::default()
        };
        let ix = s.get("xdr_instance").and_then(J::as_object);
        if let Some(c) = ix {
            if let Some(p) = c.get("patrol").and_then(J::as_str) {
                plan.patrol = p.into();
            }
            plan.own_sections = c
                .get("own_sections")
                .and_then(J::as_array)
                .map(|a| a.iter().filter_map(J::as_str).map(str::to_string).collect())
                .unwrap_or_default();
        }
        let mut gateways: BTreeMap<String, Option<i64>> = BTreeMap::new();
        if let Some(a) = &area {
            for (scen, ar) in &a.cfg.areas {
                plan.by_scenario
                    .insert(scen.clone(), (ar.id.clone(), ar.land));
                gateways.insert(ar.id.clone(), ar.gateway);
                if let Some(l) = ar.min_level {
                    plan.min_level.insert(ar.id.clone(), l);
                }
                if let Some(ins) = a.cfg.inside.get(&ar.id) {
                    plan.inside
                        .insert(ar.id.clone(), ins.iter().copied().collect());
                }
            }
        }
        let launches: Option<Arc<dyn super::LaunchSpecs>> =
            raid.map(|r| r.spec.clone() as Arc<dyn super::LaunchSpecs>);
        let ft_raw = handler_listed(s, "instance_fireteam_x360.py")
            .then(|| s.get("xdr_fireteam_instance").and_then(J::as_object))
            .flatten();
        let fleet = ft_raw.map(|f| Mutex::new(Fleet::new(FleetCfg::from_raw(f), gateways.clone())));
        let enter1 = ft_raw.map(|f| Mutex::new(Enter1::new(Enter1Cfg::from_raw(f))));
        let wall = frontier_features::wall::config_of(s)
            .map(|c| (c, Mutex::new(frontier_features::wall::Marks::default())));
        let measured: Vec<String> = spots_
            .entry
            .iter()
            .filter(|(_, e)| e.pos.is_some())
            .map(|(k, _)| k.clone())
            .collect();
        log(crate::adapter::Line::new("instance_beacon_spots")
            .f("measured", json!(measured))
            .f("world", json!(spots_.warp.keys().collect::<Vec<_>>())));
        let mut core = Beacons::new(cfg, spots_, plan, launches);
        // Y7: instance_x360's arrival half (composed with instance_x360: `xdr_instance`)
        core.arr.cfg = ArrCfg::from_settings(s, file.clone()).map(Arc::new);
        Some(BeaconLayer {
            core: Mutex::new(core),
            fleet,
            enter1,
            hub: OnceLock::new(),
            registry,
            fireteams: Mutex::new(Arc::new(NoFireteams)),
            ft: FtCfg::from_settings(s),
            area,
            raid_book: raid.map(|r| r.book.clone()).unwrap_or_default(),
            levels: Mutex::new(HashMap::new()),
            waiting: Mutex::new(HashMap::new()),
            next_token: Mutex::new(0),
            wall,
            wall_boss: Mutex::new(HashMap::new()),
            sink,
            own_copy: own_copy(s, base),
            instances: AtomicU64::new(0),
            mono_base: OnceLock::new(),
        })
    }

    /// STAB1-L: seconds on the process's one monotonic clock (the runtime's: the actors' clocks are read from it, and a test's paused
    /// clock is the same for every instance), zero at the first read
    pub fn mono(&self) -> f64 {
        let now = tokio::time::Instant::now();
        let base = *self.mono_base.get_or_init(|| now);
        now.saturating_duration_since(base).as_secs_f64()
    }

    pub fn set_fireteams(&self, f: Arc<dyn FireteamSource>) {
        *lock(&self.fireteams) = f;
    }

    /// The notice hub (set at mount) + the `prompt_done` subscription (`_hub().subscribe("prompt_done", _on_prompt_done)`).
    pub fn set_hub(self: &Arc<Self>, hub: NoticeHub) {
        if self.hub.set(hub.clone()).is_err() {
            return;
        }
        let me = Arc::downgrade(self);
        hub.subscribe(
            "prompt_done",
            "instance_beacon_x360.prompt_done",
            Some(Arc::new(move |player: &str, msg: &J| {
                let Some(me) = me.upgrade() else { return };
                let id = msg.get("id").map_or_else(String::new, |v| {
                    v.as_str().map_or_else(|| v.to_string(), str::to_string)
                });
                let key = player.trim().to_uppercase();
                let owner = lock(&me.core).owner_of(&key);
                let host = owner.and_then(|l| me.registry.host_of_link(LinkId(l)));
                let sent = host.is_some_and(|h| {
                    me.registry.command(
                        h,
                        Command::Feature {
                            name: "beacon_prompt_done".into(),
                            args: vec![key.clone(), id.clone()],
                        },
                    )
                });
                if !sent {
                    me.sink.line(
                        "hub",
                        crate::adapter::Line::new("instance_beacon_prompt_done")
                            .f("why", "no_link")
                            .f("id", id)
                            .f("player", key),
                    );
                }
            })),
        );
    }

    fn level_of(&self, character: i64) -> Option<i64> {
        lock(&self.levels).get(&character).copied()
    }

    fn parties(&self) -> Vec<Party> {
        let mut out: Vec<Party> = Vec::new();
        for f in self.registry.all_facts() {
            for m in f.members {
                if let Some(a) = m.account_id {
                    if !out.iter().any(|p| p.account_id == a) {
                        out.push(Party {
                            account_id: a,
                            character_id: m.character_id,
                            machine: m.machine,
                        });
                    }
                }
            }
        }
        out
    }

    pub(crate) fn leader_of(&self, account: i64) -> i64 {
        let src = lock(&self.fireteams).clone();
        let r = Rules {
            src: src.as_ref(),
            cfg: &self.ft,
            now: crate::service::now_s(),
        };
        r.leader_of(account, &self.parties())
    }

    /// `_fireteam_accounts(leader)` over the connected consoles (INFERRED equal for the members a beacon can take: a member that is not
    /// connected is skipped either way): the leader first, then every live account whose leader is it.
    /// `_how(aid)`: "session" / "family7" / "self"
    fn how(&self, account: i64) -> &'static str {
        let src = lock(&self.fireteams).clone();
        let r = Rules {
            src: src.as_ref(),
            cfg: &self.ft,
            now: crate::service::now_s(),
        };
        let live = self.parties();
        if r.session_leader(account, &live).is_some() {
            "session"
        } else if r.family7_leader(account, &live).is_some() {
            "family7"
        } else {
            "self"
        }
    }

    pub(crate) fn fireteam_accounts(&self, leader: i64) -> Vec<i64> {
        let src = lock(&self.fireteams).clone();
        let r = Rules {
            src: src.as_ref(),
            cfg: &self.ft,
            now: crate::service::now_s(),
        };
        let live = self.parties();
        let mut out = vec![leader];
        for p in &live {
            if p.account_id != leader && r.leader_of(p.account_id, &live) == leader {
                out.push(p.account_id);
            }
        }
        out
    }

    fn token(&self, host: u64, w: Waiting) -> u64 {
        let mut n = lock(&self.next_token);
        *n += 1;
        lock(&self.waiting).insert(*n, (host, w, None));
        *n
    }

    /// a hub request whose answer comes back into `host`'s instance as Command "beacon_reply" [token]
    fn request(self: &Arc<Self>, host: u64, player: &str, w: Waiting, timeout_s: f64) -> bool {
        self.request_kind(host, player, "where", None, w, timeout_s)
    }

    /// `request` with any kind (Y7: the placement's `teleport`)
    fn request_kind(
        self: &Arc<Self>,
        host: u64,
        player: &str,
        kind: &str,
        payload: Option<Map<String, J>>,
        w: Waiting,
        timeout_s: f64,
    ) -> bool {
        let Some(hub) = self.hub.get() else {
            return false;
        };
        let tok = self.token(host, w);
        let me = Arc::downgrade(self);
        let n = hub.request(
            player,
            kind,
            payload,
            Some(Box::new(move |msg: Option<J>| {
                let Some(me) = me.upgrade() else { return };
                if let Some(e) = lock(&me.waiting).get_mut(&tok) {
                    e.2 = msg;
                }
                if !me.registry.command(
                    host,
                    Command::Feature {
                        name: "beacon_reply".into(),
                        args: vec![tok.to_string()],
                    },
                ) {
                    lock(&me.waiting).remove(&tok);
                }
            })),
            std::time::Duration::from_secs_f64(timeout_s.max(0.05)),
        );
        if n == 0 {
            lock(&self.waiting).remove(&tok);
        }
        n != 0
    }

    pub fn feature(self: &Arc<Self>, scenario: &str, variant: Option<String>) -> BeaconFeature {
        BeaconFeature {
            instance: self.instances.fetch_add(1, Ordering::Relaxed) + 1,
            layer: self.clone(),
            scenario: scenario.to_string(),
            variant,
            jobs: BTreeMap::new(),
            next: JOB_BASE,
            fired: BTreeSet::new(),
            held_logs: Vec::new(),
            walk_in: HashMap::new(),
            revive_only: BTreeSet::new(),
        }
    }
}

#[derive(Clone, Debug)]
enum AnyJob {
    B(Job),
    F(FJob),
    /// ENTER-1 `_launch_check`
    E(E1Job),
    /// BEACON_FT-9 `_private_send`'s timer: (link, the mark's parent, outsiders)
    P(u64, String, Vec<Option<i64>>),
    /// Y7: a placement's later step (arrival.rs)
    A(PStep),
}

pub struct BeaconFeature {
    /// STAB1-L: this instance's serial (`LinkView::instance`): its trigger re-arm and objective marks are its own
    instance: u64,
    layer: Arc<BeaconLayer>,
    scenario: String,
    variant: Option<String>,
    jobs: BTreeMap<u64, AnyJob>,
    next: u64,
    fired: BTreeSet<String>,
    /// ENTER-1 snapshot_held lines decided in `lifetime_state` (no api there), logged at the next event
    held_logs: Vec<(u64, Option<i64>)>,
    /// Y6: the walk-in fact last raised per member (bus WALK_IN; raised again only when it changes)
    walk_in: HashMap<u64, WalkIn>,
    /// Y9 RAID-DZ `xdr_revive_only`: the members darkness marked (bus REVIVE_ONLY), read by `stranded_tick` / `_death_seen`
    revive_only: BTreeSet<u64>,
}

/// STAB1-L: the instance ended (its actor dropped the feature): its trigger re-arm and objective marks go with it (the Python kept
/// them on the instance object). Never called inside `with_env` (the feature is not dropped while it runs).
impl Drop for BeaconFeature {
    fn drop(&mut self) {
        lock(&self.layer.core).instance_gone(self.instance);
    }
}

struct Env<'a, 'b> {
    /// STAB1-L: the instance's serial
    instance: u64,
    api: &'a mut InstanceApi<'b>,
    layer: &'a Arc<BeaconLayer>,
    scenario: &'a str,
    variant: Option<&'a str>,
    jobs: &'a mut BTreeMap<u64, AnyJob>,
    next: &'a mut u64,
    fired: &'a BTreeSet<String>,
    placed: Vec<u64>,
    revive_only: &'a BTreeSet<u64>,
}

impl Env<'_, '_> {
    fn schedule(&mut self, delay_s: f64, j: AnyJob) {
        *self.next += 1;
        let k = *self.next;
        self.jobs.insert(k, j);
        self.api
            .schedule_in(k, (delay_s.max(0.0) * 1000.0).round() as u64);
    }

    fn account_of(&self, link: u64) -> Option<i64> {
        self.api
            .view()
            .member(LinkId(link))
            .map(|m| m.identity.account_id)
    }

    fn flink(&self, link: u64) -> Option<FLink> {
        let v = self.api.view();
        let m = v.member(LinkId(link))?;
        Some(FLink {
            link,
            account: Some(m.identity.account_id),
            character: Some(m.identity.character_id),
            row: Some(i64::from(m.activity_index))
                .filter(|r| *r >= 0)
                .or(Some(i64::from(v.scenario().activity_index))),
            bubble: m.in_bubble.or(m.entered_bubble).map(i64::from),
            transferring: m.order.is_some(),
            dead: false,
            variant: self.variant.map(str::to_string),
        })
    }
}

impl BeaconEnv for Env<'_, '_> {
    fn now(&self) -> f64 {
        self.api.now() as f64 / 1000.0
    }
    fn wall(&self) -> f64 {
        self.api.view().wall_ms() as f64 / 1000.0
    }
    fn mono(&self) -> f64 {
        self.layer.mono()
    }
    fn view(&self, link: u64) -> Option<LinkView> {
        let v = self.api.view();
        let m = v.member(LinkId(link))?;
        let player = self.layer.registry.xuid_of(LinkId(link));
        let caps = match (self.layer.hub.get(), &player) {
            (Some(h), Some(p)) => h.caps(p),
            _ => Vec::new(),
        };
        let account = m.identity.account_id;
        let leader_acc = self.layer.leader_of(account);
        let members: Vec<u64> = v.members().iter().map(|x| x.link.0).collect();
        // instance_fireteam_x360 leader_present: a live member of this instance, or (Y14) a launch under way into it
        let leader_present = self.layer.fleet.as_ref().map(|_| {
            v.members()
                .iter()
                .any(|x| x.identity.account_id == leader_acc)
                || (leader_acc != account
                    && self
                        .layer
                        .registry
                        .pending_accounts_of_host(v.host_id())
                        .contains(&leader_acc))
        });
        Some(LinkView {
            link,
            host_id: v.host_id(),
            player,
            account: Some(account),
            character: Some(m.identity.character_id),
            scenario: self.scenario.to_string(),
            here: m.in_bubble.or(m.entered_bubble).map(i64::from),
            transferring: m.order.is_some(),
            // the Python's `join` + `spawn_sent` + `snapshot_bubble`: the last snapshot's bubble in either mode (Y4: the shared
            // instance's entered bubble is never set in a solo instance - the lanes - so a solo link never started its poll)
            ready: m.spawned && m.snapshot_bubble.or(m.entered_bubble).is_some(),
            alive: true,
            solo: false,
            caps,
            level: self.layer.level_of(m.identity.character_id),
            fleet: self.layer.fleet.is_some(),
            leader: leader_acc == account,
            leader_present,
            launch_taken: None,
            per_member_orders: true,
            revive_only: self.revive_only.contains(&link),
            members,
            fired: self.fired.iter().cloned().collect(),
            instance: self.instance,
        })
    }
    fn launch_taken(&self, link: u64) -> Option<bool> {
        Some(Enter1Env::launch_taken(self, link))
    }
    fn send(&mut self, link: u64, msg: J) -> usize {
        match (
            self.layer.hub.get(),
            self.layer.registry.xuid_of(LinkId(link)),
        ) {
            (Some(h), Some(p)) => h.send(&p, &msg),
            _ => 0,
        }
    }
    fn notice(&mut self, link: u64, nid: &str, title: &str, sub: &str, ttl: f64) -> usize {
        let Some(a) = self.account_of(link) else {
            return 0;
        };
        self.api.publish(WorldEvent::notice(Notice {
            account_id: a,
            nid: nid.into(),
            title: title.into(),
            sub: sub.into(),
            countdown_s: None,
            ttl_s: ttl,
            cls: None,
            cancel: false,
        }));
        1
    }
    fn where_req(&mut self, link: u64, player: &str, req: Req, timeout_s: f64) -> bool {
        let host = self.api.view().host_id();
        self.layer
            .request(host, player, Waiting::Beacon { link, req }, timeout_s)
    }
    fn later(&mut self, delay_s: f64, job: Job) {
        self.schedule(delay_s, AnyJob::B(job));
    }
    fn fleet_enter(&mut self, link: u64, area: &str) -> FleetRes {
        let layer = self.layer;
        let (Some(f), Some(fl)) = (layer.fleet.as_ref(), self.flink(link)) else {
            return FleetRes {
                ok: false,
                why: Some("layer_absent".into()),
                ..FleetRes::default()
            };
        };
        let mut g = lock(f);
        g.enter(self, &fl, area)
    }
    fn fleet_leave(&mut self, link: u64, as_leader: bool) -> FleetRes {
        let layer = self.layer;
        let (Some(f), Some(fl)) = (layer.fleet.as_ref(), self.flink(link)) else {
            return FleetRes {
                ok: false,
                why: Some("layer_absent".into()),
                ..FleetRes::default()
            };
        };
        let mut g = lock(f);
        g.leave(self, &fl, as_leader)
    }
    fn fireteam_accounts(&self, link: u64) -> Option<Vec<i64>> {
        self.layer.fleet.as_ref()?;
        let a = self.account_of(link)?;
        let live: BTreeSet<i64> = self.layer.parties().iter().map(|p| p.account_id).collect();
        Some(
            self.layer
                .fireteam_accounts(self.layer.leader_of(a))
                .into_iter()
                .filter(|x| live.contains(x))
                .collect(),
        )
    }
    fn entry_row(&self, area: &str) -> Option<i64> {
        self.layer
            .fleet
            .as_ref()
            .and_then(|f| lock(f).cfg.entry_rows.get(area).copied())
    }
    fn order_transfer(&mut self, link: u64, order: Order) -> Option<Vec<J>> {
        let b = u8::try_from(order.bubble).ok().filter(|b| *b < 64)?;
        let targets = OrderTargets::Links(order.targets.iter().map(|l| LinkId(*l)).collect());
        let _ = link;
        let given = self.api.order_transfer(TransferSpec {
            bubble: b,
            zone: order.zone,
            targets,
            targeted: true,
            delay_ms: 0,
            settle_ms: Some(2000),
        });
        let v = self.api.view();
        Some(
            given
                .iter()
                .filter_map(|l| v.member(*l))
                .map(|m| json!(m.index))
                .collect(),
        )
    }
    fn chain(&mut self, character: i64, row: i64, chain_s: f64, serial: &str, _from_beat: &str) {
        self.api.publish(WorldEvent::Content(ContentEvent::Chain {
            character_id: character,
            activity: row,
            seconds: chain_s as f32,
            noend: false,
            beat: serial.into(),
        }));
    }
    fn host_cmd(&mut self, runner_character: i64, cmd: &str, args: &[String], _serial: &str) {
        let mut a = vec![runner_character.to_string(), cmd.to_string()];
        a.extend(args.iter().cloned());
        self.api.publish(loopback(Command::Feature {
            name: "sandbox_ctl".into(),
            args: a,
        }));
    }
    fn script_beat(&mut self, _link: u64, name: &str) {
        // WALL-B: `engine._script_event(cfg, "beat", name=...)` = the script's Ev::Beat (frontier-features "script_event")
        self.api.publish(loopback(Command::Feature {
            name: "script_event".into(),
            args: vec!["beat".into(), name.into()],
        }));
    }
    fn return_solo(&mut self, _link: u64, _area: &str) -> Result<(), String> {
        Err("a solo link (ah_shared_instance off) is not served by the Rust host".into())
    }
    fn record_gateway(&mut self, _player: &str, _gw: i64, _pos: [f64; 3]) {
        // the exact return's entry point: TP-1's return zones stand in for it (crate::area); nothing reads it here
    }
    fn place_player(&mut self, link: u64, target: [f64; 3], why: &str, bubble: i64) {
        // instance_x360.place_player in TP-1's "once" mode never writes farther than place_max_m 10 m; every shipped world beacon's
        // place lies 137 m from its zone's spawn (moon_beacons.json, TP-1): the placement is a skip (NOTES_X1 X1-28)
        let mut n = LogNote::new("instance_place");
        n = n
            .s("place", "skip")
            .s("why", why.to_string())
            .i("bubble", bubble)
            .s("target", format!("{target:?}"));
        self.api.log(n);
        self.placed.push(link);
    }
    fn enter_hooks(&mut self, area: &str, members: &[(i64, Option<i64>)]) {
        let Some((cfg, marks)) = self.layer.wall.as_ref() else {
            return;
        };
        let ms: Vec<(i64, Option<String>)> = members
            .iter()
            .map(|(c, a)| {
                (
                    *c,
                    a.and_then(|a| self.api.view().member_by_account(a))
                        .and_then(|m| self.layer.registry.xuid_of(m.link)),
                )
            })
            .collect();
        let (_, _, note) = lock(marks).mark(cfg, area, &ms, BeaconEnv::wall(self));
        self.api.log(note);
    }
    fn chained(&mut self, account: i64) {
        self.api.publish(loopback(Command::Feature {
            name: "regroup_chained".into(),
            args: vec![account.to_string()],
        }));
    }
    fn put_launch(&mut self, character: i64, p: Pending) {
        self.layer.raid_book.put(character, p);
    }
    fn xuid(&self, link: u64) -> Option<String> {
        self.layer.registry.xuid_of(LinkId(link))
    }
    fn fell_out(&mut self, link: u64, why: &str) -> bool {
        // COF1-2: to the darkness feature of this instance (bus FELL_OUT; it is the one that set revive_only)
        self.api.raise_any(
            FELL_OUT,
            Arc::new(FellOut {
                link: LinkId(link),
                why: why.to_string(),
            }),
        );
        true
    }
    fn log(&mut self, note: &str, fields: J) {
        let name = crate::raid::intern(&format!("instance_beacon_{note}"));
        self.api.log(note_of(name, &fields));
    }
}

fn note_of(name: &'static str, fields: &J) -> LogNote {
    let mut n = LogNote::new(name);
    if let Some(o) = fields.as_object() {
        for (k, v) in o {
            let k = crate::raid::intern(k);
            n = match v {
                J::Bool(b) => n.b(k, *b),
                J::Number(x) if x.is_i64() => n.i(k, x.as_i64().unwrap_or(0)),
                J::String(s) => n.s(k, s.clone()),
                J::Null => n,
                // Y1: lists / objects / reals as JSON (the Python's line; "caps":"[]" was a string)
                other => n.j(k, other.to_string()),
            };
        }
    }
    n
}

impl ArrEnv for Env<'_, '_> {
    /// ServerRE CX1 B3 `_client_xfer`: the member record's kind-21 transfer block
    fn client_xfer(&self, link: u64) -> super::arrival::Xk {
        let v = self.api.view();
        let m = v.member(LinkId(link))?;
        let b = frontier_instance::TransferBlock::of(&m.record)?;
        Some([
            b.sequence.map(i64::from),
            b.sub_stage.map(i64::from),
            b.destination.map(i64::from),
            b.source.map(i64::from),
        ])
    }
    fn area_of(&self, scenario: &str) -> Option<crate::area::Area> {
        self.layer.area.as_ref()?.cfg.area_of(scenario).cloned()
    }
    fn take_return(&mut self, character: i64) -> Option<crate::area::Ret> {
        self.layer.area.as_ref()?.take_return(character)
    }
    fn connected(&self, player: &str) -> bool {
        self.layer
            .hub
            .get()
            .is_some_and(|h| h.connections(player) > 0)
    }
    fn place_req(
        &mut self,
        player: &str,
        kind: &str,
        payload: Option<Map<String, J>>,
        step: PStep,
        timeout_s: f64,
    ) -> bool {
        let host = self.api.view().host_id();
        self.layer.request_kind(
            host,
            player,
            kind,
            payload,
            Waiting::Place { step },
            timeout_s,
        )
    }
    fn place_later(&mut self, delay_s: f64, step: PStep) {
        self.schedule(delay_s, AnyJob::A(step));
    }
    fn order_bubble(
        &mut self,
        link: u64,
        bubble: i64,
        zone: Option<u32>,
        why: &str,
    ) -> Option<bool> {
        BeaconEnv::order_transfer(
            self,
            link,
            Order {
                bubble,
                // FIX-LA: the arrival's spawn zone (beacons.json `arrive_zone`), None = the map's default spawn
                zone,
                members: None,
                targets: vec![link],
                why: json!({ "instance": why }),
            },
        )
        .map(|g| !g.is_empty())
    }
    fn ilog(&mut self, fields: J) {
        self.api.log(note_of("instance", &fields));
    }
}

impl FleetEnv for Env<'_, '_> {
    fn now(&self) -> f64 {
        self.api.now() as f64 / 1000.0
    }
    fn live(&self) -> Vec<FLink> {
        let mut out: Vec<FLink> = Vec::new();
        let here = self.api.view().host_id();
        for f in self.layer.registry.all_facts() {
            for m in f.members {
                if f.host_id == here {
                    if let Some(x) = self.flink(m.link.0) {
                        out.push(x);
                        continue;
                    }
                }
                let variant = match &f.key {
                    crate::service::InstKey::Activity { variant, .. } => variant.clone(),
                    _ => None,
                };
                out.push(FLink {
                    link: m.link.0,
                    account: m.account_id,
                    character: m.character_id,
                    row: f.activity_index.map(i64::from),
                    bubble: m.bubble.map(i64::from),
                    transferring: false,
                    dead: false,
                    variant,
                });
            }
        }
        out
    }
    fn leader_of(&self, account: i64) -> i64 {
        self.layer.leader_of(account)
    }
    fn fireteam_accounts(&self, leader: i64) -> Vec<i64> {
        self.layer.fireteam_accounts(leader)
    }
    fn instance_accounts(&self, row: i64, variant: Option<&str>) -> Option<Vec<Option<i64>>> {
        let f = self.layer.registry.all_facts().into_iter().find(|f| {
            matches!(&f.key, crate::service::InstKey::Activity { index, variant: v, n: 0, .. } if i64::from(*index) == row && v.as_deref() == variant)
        })?;
        let mut v: Vec<Option<i64>> = f.members.iter().map(|m| m.account_id).collect();
        v.extend(std::iter::repeat_n(None, f.pending));
        Some(v)
    }
    fn own_copy(&self, row: i64) -> Option<String> {
        let o = self.layer.own_copy.as_ref()?;
        match o {
            (true, _) => Some("fireteam sharing".into()),
            (false, rows) => rows
                .as_ref()
                .filter(|r| !r.contains(&(row as i32)))
                .map(|_| "stranger split (ah_stranger_share_rows)".into()),
        }
    }
    fn where_req(&mut self, link: &FLink, leader: i64, account: i64, timeout_s: f64) -> bool {
        let Some(p) = self.layer.registry.xuid_of(LinkId(link.link)) else {
            return false;
        };
        let host = self.api.view().host_id();
        self.layer
            .request(host, &p, Waiting::Fleet { leader, account }, timeout_s)
    }
    fn later(&mut self, delay_s: f64, job: FJob) {
        self.schedule(delay_s, AnyJob::F(job));
    }
    fn chain(&mut self, character: i64, row: i64, chain_s: f64, serial: &str, from_beat: &str) {
        BeaconEnv::chain(self, character, row, chain_s, serial, from_beat);
    }
    fn chained(&mut self, account: i64) {
        BeaconEnv::chained(self, account);
    }
    fn how(&self, account: i64) -> J {
        J::from(self.layer.how(account))
    }
    fn player(&self, link: u64) -> Option<String> {
        self.layer.registry.xuid_of(LinkId(link))
    }
    fn return_one(
        &mut self,
        link: &FLink,
        area: &str,
        gateway: Option<i64>,
        entry: Option<[f64; 3]>,
        kind: &str,
    ) {
        let Some(cid) = link.character else { return };
        let start = self
            .layer
            .area
            .as_ref()
            .and_then(|a| a.cfg.return_zones.get(area).map(|(b, z)| (*b, Some(*z))))
            .or_else(|| gateway.map(|g| (g, None)));
        let serial = format!("pt3c:{kind}:{}", self.api.now());
        if let Some(a) = &self.layer.area {
            a.book.put(
                cid,
                Pending {
                    row: crate::area::PATROL_ROW,
                    start,
                    // Y7: the exact return point (`_return_one`: armed == entry, so `_exit_point` is the entry itself)
                    place: entry,
                    quiet: Vec::new(),
                    t: self.api.view().wall_ms() as f64 / 1000.0,
                    why: kind.into(),
                    phase: Some(area.into()),
                    serial: serial.clone(),
                },
            );
        }
        BeaconEnv::chain(
            self,
            cid,
            crate::area::PATROL_ROW,
            crate::area::CHAIN_BACK_S as f64,
            &serial,
            &format!("pt3c_{kind}"),
        );
        let f = json!({"return": "chain", "kind": kind, "area": area, "serial": serial, "activity": crate::area::PATROL_ROW, "character_id": cid,
                       "start_bubble": start.map(|s| s.0),
                       "hint": "PT3-C: this link's character only (a chain moves one link); the patrol launch then goes back to the gateway"});
        self.api.log(note_of("instance", &f));
    }
    fn notice(&mut self, link: u64, nid: &str, title: &str, sub: &str, ttl: f64) {
        BeaconEnv::notice(self, link, nid, title, sub, ttl);
    }
    fn log(&mut self, what: &str, fields: J) {
        let mut f = json!({"what": what});
        if let (Some(o), Some(e)) = (f.as_object_mut(), fields.as_object()) {
            o.extend(e.clone());
        }
        self.api.log(note_of("fireteam_instance", &f));
    }
}

impl Enter1Env for Env<'_, '_> {
    fn mono(&self) -> f64 {
        self.api.now() as f64 / 1000.0
    }
    fn wall(&self) -> f64 {
        self.api.view().wall_ms() as f64 / 1000.0
    }
    fn later(&mut self, delay_s: f64, job: E1Job) {
        self.schedule(delay_s, AnyJob::E(job));
    }
    fn launch_taken(&self, link: u64) -> bool {
        let v = self.api.view();
        let Some(m) = v.member(LinkId(link)) else {
            return true; // the link left this instance (the console took a launch) or closed
        };
        self.layer
            .registry
            .character_elsewhere(m.identity.character_id, LinkId(link))
    }
    fn transfer_busy(&self, link: u64) -> bool {
        let v = self.api.view();
        let Some(m) = v.member(LinkId(link)) else {
            return false;
        };
        let proximity = frontier_instance::TransferBlock::of(&m.record).is_some_and(|b| {
            b.destination.is_some_and(|d| d >= 0)
                && b.sub_stage.is_some_and(|s| (1..=3).contains(&s))
        });
        m.order.is_some() || m.in_flight || proximity
    }
    fn ids(&self, link: u64) -> (Option<i64>, Option<i64>) {
        self.api
            .view()
            .member(LinkId(link))
            .map_or((None, None), |m| {
                (Some(m.identity.character_id), Some(m.identity.account_id))
            })
    }
    fn reset_chained(&mut self, link: u64) -> Option<J> {
        // the record is the WorldServer's: it resets the mark itself before a "pt5d:enter:" / "beacon:" / "enter1:retry:" chain; a
        // launch_lost asks it with a world event (frontier-world, REQUEST on the board); what it was is not known here
        if let Some(c) = self
            .api
            .view()
            .member(LinkId(link))
            .map(|m| m.identity.character_id)
        {
            self.api.publish(frontier_features::cosmo::custom_event(
                "reset_chained",
                json!({"character_id": c, "why": "ENTER-1 launch_lost"}),
            ));
        }
        None
    }
    fn next_seq(&mut self) -> u64 {
        self.layer.fleet.as_ref().map_or(0, |f| lock(f).next_seq())
    }
    fn chain(&mut self, character: i64, row: i64, chain_s: f64, serial: &str, from_beat: &str) {
        BeaconEnv::chain(self, character, row, chain_s, serial, from_beat);
    }
    fn chained(&mut self, account: i64) {
        BeaconEnv::chained(self, account);
    }
    fn log(&mut self, what: &str, fields: J) {
        FleetEnv::log(self, what, fields);
    }
}

impl BeaconFeature {
    /// BEACON_FT-9 + ENTER-1 for a chain_end of this module's chains (HostService::command renamed it "fireteam_chain_end"
    /// [seconds, activity, character, parent]): [`Enter1::chain_end`] over this instance's members, then the private Lifetime 8
    /// (a timer of this feature) or the shared beat (the script's "chain_end", looped back into this instance).
    fn fireteam_chain_end(&mut self, args: &[String], api: &mut InstanceApi<'_>) {
        let layer = self.layer.clone();
        let Some(e1) = layer.enter1.as_ref() else {
            return;
        };
        let seconds = args.first().cloned();
        let activity = args.get(1).and_then(|a| a.trim().parse::<i64>().ok());
        let cid = args.get(2).and_then(|a| a.trim().parse::<i64>().ok());
        let parent = args.get(3).cloned().unwrap_or_default();
        let shared = |api: &mut InstanceApi<'_>| {
            api.publish(loopback(Command::Feature {
                name: "chain_end".into(),
                args: args.iter().take(3).cloned().collect(),
            }));
        };
        let members = api.view().members();
        let Some(me) = cid.and_then(|c| members.iter().find(|m| m.identity.character_id == c))
        else {
            shared(api);
            return;
        };
        let link = me.link.0;
        // `_outsiders`: live members of the instance outside the link's fireteam (leader_of -> _fireteam_accounts)
        let group: BTreeSet<i64> = layer
            .fireteam_accounts(layer.leader_of(me.identity.account_id))
            .into_iter()
            .collect();
        let outsiders: Vec<Option<i64>> = members
            .iter()
            .filter(|m| m.link != me.link && !group.contains(&m.identity.account_id))
            .map(|m| Some(m.identity.account_id))
            .collect();
        let route = self.with_env(api, |_core, env| {
            lock(e1).chain_end(
                env,
                link,
                seconds.as_deref(),
                activity,
                &parent,
                true,
                outsiders,
            )
        });
        self.sync_hold(api, link);
        match route {
            enter1::EndRoute::Dropped => {}
            enter1::EndRoute::Shared => shared(api),
            enter1::EndRoute::Private { delay, outsiders } => {
                self.with_env(api, |_core, env| {
                    env.schedule(delay, AnyJob::P(link, parent.clone(), outsiders));
                });
            }
        }
    }

    /// `_private_send`'s fire: the Lifetime 8 on this link's own update (not relayed, not kept as a fired beat).
    fn private_send(
        &mut self,
        api: &mut InstanceApi<'_>,
        link: u64,
        parent: String,
        outsiders: Vec<Option<i64>>,
    ) {
        let present = api.view().member(LinkId(link)).is_some();
        if present {
            let life = api.lifetime(LinkId(link), 8);
            api.send_rows(LinkId(link), Some(life), Vec::new());
        }
        let layer = self.layer.clone();
        if let Some(e1) = layer.enter1.as_ref() {
            self.with_env(api, |_core, env| {
                lock(e1).private_fired(env, link, present, &parent, &outsiders)
            });
        }
    }

    /// The link's Lifetime hold -> the instance core's time-of-day guard (instance ms).
    fn sync_hold(&mut self, api: &mut InstanceApi<'_>, link: u64) {
        let Some(e1) = self.layer.enter1.as_ref() else {
            return;
        };
        let w = lock(e1).hold_window(link);
        let ms = |s: f64| (s.max(0.0) * 1000.0).round() as u64;
        api.hold_time_of_day(LinkId(link), w.map(|(a, b)| (ms(a), ms(b))));
    }

    fn enter1_tick(&mut self, api: &mut InstanceApi<'_>) {
        let layer = self.layer.clone();
        let Some(e1) = layer.enter1.as_ref() else {
            return;
        };
        let held = std::mem::take(&mut self.held_logs);
        let links: Vec<u64> = api.view().members().iter().map(|m| m.link.0).collect();
        self.with_env(api, |_core, env| {
            let mut e = lock(e1);
            for (l, b) in held {
                e.snapshot_held(env, l, b);
            }
            for l in links {
                e.tod_suppressed(env, l);
            }
        });
    }

    fn with_env<R>(
        &mut self,
        api: &mut InstanceApi<'_>,
        f: impl FnOnce(&mut Beacons, &mut Env<'_, '_>) -> R,
    ) -> R {
        let layer = self.layer.clone();
        let mut env = Env {
            instance: self.instance,
            api,
            layer: &layer,
            scenario: &self.scenario,
            variant: self.variant.as_deref(),
            jobs: &mut self.jobs,
            next: &mut self.next,
            fired: &self.fired,
            placed: Vec::new(),
            revive_only: &self.revive_only,
        };
        let out = {
            let mut core = lock(&layer.core);
            let r = f(&mut core, &mut env);
            for l in std::mem::take(&mut env.placed) {
                core.placed(&mut env, l, false, "None (skip)");
            }
            r
        };
        out
    }

    fn tick_all(&mut self, api: &mut InstanceApi<'_>) {
        let links: Vec<u64> = api.view().members().iter().map(|m| m.link.0).collect();
        self.with_env(api, |core, env| {
            for l in &links {
                arrival::tick(core, env, *l);
                core.tick(env, *l);
            }
        });
        for l in links {
            self.sync_walk_in(api, l);
        }
    }

    /// Y6 instance_x360 PT5-E2: the Python's beacon layer set `walk_in_retired` for the instance layer, which asked it per link at
    /// every portal match / due beat (the caps cached 1 s). Here the member's fact goes to the script (bus WALK_IN) at its join, its
    /// bubble / transfer changes and every TICK_MS, whenever it changed (the hub's caps arrive with the hello; a spots reload).
    fn sync_walk_in(&mut self, api: &mut InstanceApi<'_>, link: u64) {
        let fact = self.with_env(api, |core, env| {
            env.view(link).map(|v| {
                let (retired, gateways) = core.walk_in(&v);
                WalkIn {
                    link: LinkId(link),
                    retired,
                    gateways,
                    exit_only: core.exit_only_scenarios(&v),
                    own_sections: core.plan.own_sections.clone(),
                }
            })
        });
        let Some(fact) = fact else {
            return;
        };
        if self.walk_in.get(&link) == Some(&fact) {
            return;
        }
        self.walk_in.insert(link, fact.clone());
        api.raise_any(WALK_IN, Arc::new(fact));
    }
}

impl Feature for BeaconFeature {
    fn name(&self) -> &'static str {
        "instance_beacon"
    }

    /// ENTER-1 `_snapshot` under the hold: a held link's snapshot carries Lifetime state 8.
    fn lifetime_state(
        &mut self,
        req: &frontier_instance::RowRequest,
        view: &frontier_instance::InstanceView<'_>,
        state: u8,
    ) -> u8 {
        let frontier_instance::RowRequest::Snapshot { link, bubble, .. } = req else {
            return state;
        };
        let Some(e1) = self.layer.enter1.as_ref() else {
            return state;
        };
        if lock(e1)
            .hold_until(link.0, view.now() as f64 / 1000.0)
            .is_some()
        {
            self.held_logs.push((link.0, bubble.map(i64::from)));
            return 8;
        }
        state
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::MemberJoined { link, .. }
            | InstanceEvent::InBubble { link, .. }
            | InstanceEvent::BubbleEntered { link, .. }
            | InstanceEvent::Spawned { link, .. }
            | InstanceEvent::OrderState { link, .. } => {
                let l = link.0;
                self.with_env(api, |core, env| {
                    arrival::tick(core, env, l);
                    core.tick(env, l);
                });
                self.sync_walk_in(api, l);
                if !api.is_scheduled(TICK_KEY) {
                    api.schedule_in(TICK_KEY, TICK_MS);
                }
            }
            InstanceEvent::MemberLeft { link, .. } => {
                let l = link.0;
                self.with_env(api, |core, env| {
                    core.arr.link_gone(l);
                    core.link_gone(env, l)
                });
                self.walk_in.remove(&l);
                self.revive_only.remove(&l);
            }
            InstanceEvent::Timer { key } if *key == TICK_KEY => {
                self.enter1_tick(api);
                self.tick_all(api);
                if !api.view().members().is_empty() {
                    api.schedule_in(TICK_KEY, TICK_MS);
                }
            }
            InstanceEvent::Timer { key } => {
                let Some(job) = self.jobs.remove(key) else {
                    return;
                };
                match job {
                    AnyJob::B(j) => self.with_env(api, |core, env| core.run(env, j)),
                    AnyJob::F(j) => {
                        let layer = self.layer.clone();
                        if let Some(f) = layer.fleet.as_ref() {
                            self.with_env(api, |_core, env| lock(f).run(env, j));
                        }
                    }
                    AnyJob::E(j) => {
                        let layer = self.layer.clone();
                        let E1Job::Check { link, .. } = j;
                        if let Some(e1) = layer.enter1.as_ref() {
                            self.with_env(api, |_core, env| lock(e1).run(env, j));
                        }
                        self.sync_hold(api, link);
                    }
                    AnyJob::P(link, parent, out) => self.private_send(api, link, parent, out),
                    AnyJob::A(step) => {
                        self.with_env(api, |core, env| arrival::run(core, env, step))
                    }
                }
            }
            InstanceEvent::Incident { link, incident } => {
                let ints: Vec<i64> = incident
                    .records
                    .iter()
                    .flatten()
                    .map(|v| i64::from(*v))
                    .collect();
                let names = incident.names.clone();
                let l = link.0;
                self.with_env(api, |core, env| {
                    // the host's incidents carry no names (adapter.rs): the built-in word table's (loot.incident_names), per record
                    static WORDS: OnceLock<frontier_features::incident::Words> = OnceLock::new();
                    let first = names.iter().any(|n| n == "player_first_spawn")
                        || incident.records.iter().any(|r| {
                            WORDS
                                .get_or_init(Default::default)
                                .names(r)
                                .iter()
                                .any(|n| n == "player_first_spawn")
                        });
                    if first {
                        // PT6-A1: the body spawned in this link (the return's placement waits for it)
                        let now = BeaconEnv::now(env);
                        core.arr.spawned(l, now);
                    }
                    core.death_seen(env, l, &names, &ints)
                });
            }
            InstanceEvent::Custom { .. } => {
                if let Some((BEAT, b)) = ev.payload::<BeatFired>() {
                    self.fired.insert(b.name.clone());
                } else if let Some((REVIVE_ONLY, r)) = ev.payload::<ReviveOnly>() {
                    self.revive_only.insert(r.link.0);
                }
            }
            InstanceEvent::Command { name, args } => self.command(name, args, api),
            _ => {}
        }
    }
}

impl BeaconFeature {
    fn command(&mut self, name: &str, args: &[String], api: &mut InstanceApi<'_>) {
        match name {
            "fireteam_chain_end" => self.fireteam_chain_end(args, api),
            "member_level" => {
                if let (Some(c), Some(l)) = (
                    args.first().and_then(|a| a.parse().ok()),
                    args.get(1).and_then(|a| a.parse().ok()),
                ) {
                    lock(&self.layer.levels).insert(c, l);
                }
            }
            "beacon_prompt_done" => {
                let (Some(p), Some(id)) = (args.first().cloned(), args.get(1).cloned()) else {
                    return;
                };
                self.with_env(api, |core, env| core.prompt_done(env, &p, &id));
            }
            "beacon_reply" => {
                let Some(tok) = args.first().and_then(|a| a.parse::<u64>().ok()) else {
                    return;
                };
                let Some((_, w, msg)) = lock(&self.layer.waiting).remove(&tok) else {
                    return;
                };
                match w {
                    Waiting::Beacon { link, req } => {
                        let rd = Read::from_json(msg.as_ref());
                        self.with_env(api, |core, env| core.on_reply(env, link, req, rd));
                    }
                    Waiting::Place { step } => {
                        self.with_env(api, |core, env| arrival::on_reply(core, env, step, msg));
                    }
                    Waiting::Fleet { leader, account } => {
                        let rd = Read::from_json(msg.as_ref());
                        let (pt, why) = match rd {
                            Some(r) if r.ok => (r.pos, None),
                            Some(r) => (
                                None,
                                Some(r.why.unwrap_or_else(|| "no answer (timeout)".into())),
                            ),
                            None => (None, Some("no answer (timeout)".into())),
                        };
                        let layer = self.layer.clone();
                        if let Some(f) = layer.fleet.as_ref() {
                            self.with_env(api, |_core, env| {
                                lock(f).captured(env, leader, account, pt, why)
                            });
                        }
                    }
                }
            }
            // PT8-B: instance_x360 `_auto_leave_due` (AreaFeature's countdown, wall_x360's "auto_leave" world event routed here as a
            // command by frontier-server) -> instance_beacon `auto_leave` for that member
            "auto_leave" => {
                let Some(aid) = args.first().and_then(|a| a.parse::<i64>().ok()) else {
                    return;
                };
                let area = args.get(2).or(args.get(1)).cloned().unwrap_or_default();
                let area = if args.len() >= 3 {
                    area
                } else {
                    args.get(1).cloned().unwrap_or_default()
                };
                let Some(m) = api.view().member_by_account(aid) else {
                    api.log(
                        LogNote::new("instance_beacon_auto_leave")
                            .b("ok", false)
                            .s("why", "link_gone")
                            .s("area", area),
                    );
                    return;
                };
                let l = m.link.0;
                self.with_env(api, |core, env| {
                    core.auto_leave(env, l, &area);
                });
            }
            _ => {}
        }
    }
}

/// The host's arrival hook (`_launch_cfg`'s watch): the launch book's entry of `character` before the raid layer consumes it.
pub fn launch_arrived(
    layer: &BeaconLayer,
    character: i64,
    p: &Pending,
    start_bubble: i64,
    now: f64,
) {
    struct Clock(f64);
    impl BeaconEnv for Clock {
        fn now(&self) -> f64 {
            self.0
        }
        fn wall(&self) -> f64 {
            self.0
        }
        fn view(&self, _: u64) -> Option<LinkView> {
            None
        }
        fn send(&mut self, _: u64, _: J) -> usize {
            0
        }
        fn notice(&mut self, _: u64, _: &str, _: &str, _: &str, _: f64) -> usize {
            0
        }
        fn where_req(&mut self, _: u64, _: &str, _: Req, _: f64) -> bool {
            false
        }
        fn later(&mut self, _: f64, _: Job) {}
        fn fleet_enter(&mut self, _: u64, _: &str) -> FleetRes {
            FleetRes::default()
        }
        fn fleet_leave(&mut self, _: u64, _: bool) -> FleetRes {
            FleetRes::default()
        }
        fn fireteam_accounts(&self, _: u64) -> Option<Vec<i64>> {
            None
        }
        fn entry_row(&self, _: &str) -> Option<i64> {
            None
        }
        fn order_transfer(&mut self, _: u64, _: Order) -> Option<Vec<J>> {
            None
        }
        fn chain(&mut self, _: i64, _: i64, _: f64, _: &str, _: &str) {}
        fn host_cmd(&mut self, _: i64, _: &str, _: &[String], _: &str) {}
        fn script_beat(&mut self, _: u64, _: &str) {}
        fn return_solo(&mut self, _: u64, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn record_gateway(&mut self, _: &str, _: i64, _: [f64; 3]) {}
        fn place_player(&mut self, _: u64, _: [f64; 3], _: &str, _: i64) {}
        fn enter_hooks(&mut self, _: &str, _: &[(i64, Option<i64>)]) {}
        fn chained(&mut self, _: i64) {}
        fn put_launch(&mut self, _: i64, _: Pending) {}
        fn xuid(&self, _: u64) -> Option<String> {
            None
        }
        fn log(&mut self, _: &str, _: J) {}
    }
    lock(&layer.core).launch_arrived(&Clock(now), character, p, start_bubble);
}

/// PF2-5 `own_copy`'s settings (None = off, or a sharing mode that does not split strangers).
fn own_copy(s: &Map<String, J>, base: &Path) -> Option<(bool, Option<BTreeSet<i32>>)> {
    if !truthy(s.get("xdr_beacon_own_copy")) {
        return None;
    }
    match s.get("ah_shared_instance") {
        Some(J::String(m)) if m == "fireteam" => Some((true, None)),
        Some(J::String(m)) if m == "activity" => {
            Some((false, crate::share::stranger_rows(s, base)))
        }
        Some(J::Bool(true)) => Some((false, crate::share::stranger_rows(s, base))),
        _ => None,
    }
}

fn truthy(v: Option<&J>) -> bool {
    match v {
        None | Some(J::Null) => false,
        Some(J::Bool(b)) => *b,
        Some(J::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
        Some(J::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}
