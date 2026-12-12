//! The ActivityHostService: BAP 0x06 (manager request -> 0x07 with the host id) and 0x08 (activity messages) on activity-host
//! links. It does what activityhost.Engine did around the instance (on_manager_request, _on_join, _attach, _instance_for_launch,
//! _supersede_rejoin, on_close): instance selection by key with a pluggable share policy (the Python's SHARE_FILTER), the join's
//! account check (SECURITY_AUDIT B2), the cross-instance supersede (`Superseded{old link}` before the rejoin's `Join`), and the
//! routing of every later 0x08 to the link's InstanceActor. Game logic never runs here (this is called on the link's actor).
//!
//! The routing state is one small map behind a mutex (held for map lookups only, never across logic or I/O): links, instances by
//! key / host id, accounts that are members. The instances own all game state.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use frontier_actor::{spawn, Addr, EventBus, MailboxOpts, Placement, SendError};
use frontier_ah::client::{self as ahc};
use frontier_ah::{envelope, kinds};
use frontier_codec::Schema;
use frontier_instance::{
    Feature, InstanceConfig, InstanceInfo, JoinIdentity, JoinRequest, LinkId, ScenarioInfo,
    TimeOfDay, WorldEvent,
};
use frontier_shell::fireteams::{FireteamSource, NoFireteams};
use frontier_shell::wire::{BapMessage, OutMessage};
use frontier_shell::{LinkHandle, Service};
use serde_json::{Map, Value as J};
use sha1::{Digest, Sha1};

use crate::actor::{InstMsg, InstanceActor, InstanceSpec};
use crate::adapter::{hex, host_hex, AdapterCtx, Line};
use crate::content::{int_of, Choice, Content, How, ScenarioDumps};
use crate::link::{HostLink, ShellLink};
use crate::settings::{compose, instance_config, shared_mode, truthy};
use crate::share::{derived_host_id, handler_listed, stranger_rows, FtCfg, Party, Rules};
use crate::sink::LineSink;

/// The BAP message types this service takes (bap.py: 0x06 c->ah mgr req, 0x08 c->ah not). 0x10 (resolve) is V1's control service.
pub const BAP_TYPES: [u16; 2] = [0x06, 0x08];
const MGR_REQ: u16 = 0x06;
/// frontier_instance::MAX_ENTRIES: member entries the client's membership scans read
const MAX_MEMBERS: usize = frontier_instance::MAX_ENTRIES as usize;
const C2H: u16 = 0x08;

pub use frontier_shell::accounts::{AccountLookup, AccountOwner};

/// wire.xuid_platform_id: the XUID's 8 bytes padded with zeros to `size`.
pub fn xuid_platform_id(xuid: &str, size: usize) -> Option<Vec<u8>> {
    let x = xuid.trim();
    if x.len() != 16 {
        return None;
    }
    let mut out: Vec<u8> = (0..8)
        .map(|i| u8::from_str_radix(&x[2 * i..2 * i + 2], 16))
        .collect::<Result<_, _>>()
        .ok()?;
    out.resize(size.max(8), 0);
    Some(out)
}

/// What a share policy sees of a launching console (the Python handed SHARE_FILTER the Engine).
#[derive(Debug, Clone)]
pub struct Launch {
    pub link: LinkId,
    pub xuid: Option<Arc<str>>,
    pub machine: [u8; 8],
    pub activity_index: Option<i32>,
    /// the 0x06's member identities (the console's fireteam as its session sees it)
    pub members: Vec<[u8; 0x28]>,
    /// WALL-B: the launch's variant area (handlers/wall_x360.py `decide` -> engine.xdr_area_variant): its own instance keys
    pub variant: Option<String>,
    /// pvp_rotation_x360 (X6b): the map this launch serves on a rotated Crucible row (part of its instance key)
    pub pvp_map: Option<String>,
}

/// What it sees of a live instance.
#[derive(Debug, Clone)]
pub struct InstanceSummary {
    pub host_id: u64,
    pub key: InstKey,
    pub members: Vec<MemberSummary>,
}

#[derive(Debug, Clone)]
pub struct MemberSummary {
    pub link: LinkId,
    pub xuid: Option<Arc<str>>,
    pub account_id: Option<i64>,
}

/// SHARE_FILTER (ah_shared_instance "fireteam"): may this launching console join that live instance? Wave 3's fireteam rules
/// (instance_x360.py / instance_fireteam_x360.py) implement it; without one every console shares (mode "activity").
pub trait SharePolicy: Send + Sync + 'static {
    fn may_join(&self, launch: &Launch, instance: &InstanceSummary) -> bool;
}

/// The features of a new instance (V5's `frontier_features::for_instance`, adapted by frontier-server's main).
pub type FeatureFactory =
    Arc<dyn Fn(&FeatureLaunch, &Content, &ScenarioDumps) -> InstanceFeatures + Send + Sync>;

/// What a feature factory gives a new instance: its features and what the sandbox file sets for the launch's section
/// (`sandbox.ah_overrides`, which activityhost._cfg laid over the launch's settings; LAIR-4).
#[derive(Default)]
pub struct InstanceFeatures {
    pub features: Vec<Box<dyn Feature>>,
    /// the section's time of day: the instance's `ah_time_of_day` from now on (set before the first member)
    pub time_of_day: Option<TimeOfDay>,
    /// the section's trigger arming (`ah_arm_triggers`): the features apply it; here for the instance's log line
    pub arm_triggers: Option<J>,
}

/// What a feature factory is told (V5's FeatureLaunch, board 02:17Z; frontier-features will take it from here).
#[derive(Debug, Clone)]
pub struct FeatureLaunch {
    /// the sandbox section key: the scenario name, "<name>@<activity index>" for an activity variant, or the variant's "sandbox"
    pub scenario: String,
    pub activity_index: i32,
    pub host_id: u64,
    pub seed: u64,
    pub settings: Arc<Map<String, J>>,
    /// the `ah_sensors_file` candidates (one pattern, or the list; [] = none)
    pub dumps_pattern: Vec<String>,
    pub scenario_dir: Option<PathBuf>,
}

/// Instance keys (activityhost._instance_for_launch, instance_fireteam_x360 PM-1): ("activity", index[, variant][, n]) or
/// ("scenario", name[, n]); n 0 = the base key, 1..63 = the next free keys of a split; or a solo link's own.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum InstKey {
    Activity {
        index: i32,
        variant: Option<String>,
        /// pvp_rotation_x360 (X6b): the map a rotated Crucible row's launch drew. Rust fixes an instance's map when it is made (the
        /// Python served the map per link), so a relaunch that draws another map gets another instance. Not in `to_json`.
        map: Option<String>,
        n: u8,
    },
    Scenario {
        name: String,
        n: u8,
    },
    Solo(LinkId),
}

impl InstKey {
    pub fn activity(index: i32) -> InstKey {
        InstKey::Activity {
            index,
            variant: None,
            map: None,
            n: 0,
        }
    }

    /// the same base key with slot n
    pub fn with_n(&self, n: u8) -> InstKey {
        match self {
            InstKey::Activity {
                index,
                variant,
                map,
                ..
            } => InstKey::Activity {
                index: *index,
                variant: variant.clone(),
                map: map.clone(),
                n,
            },
            InstKey::Scenario { name, .. } => InstKey::Scenario {
                name: name.clone(),
                n,
            },
            InstKey::Solo(l) => InstKey::Solo(*l),
        }
    }

    /// the Python's key as its log lines show it (`list(inst.key)`)
    pub fn to_json(&self) -> J {
        let mut v: Vec<J> = Vec::new();
        let n = match self {
            InstKey::Activity {
                index, variant, n, ..
            } => {
                v.push(J::from("activity"));
                v.push(J::from(*index));
                if let Some(x) = variant {
                    v.push(J::from(x.as_str()));
                }
                *n
            }
            InstKey::Scenario { name, n } => {
                v.push(J::from("scenario"));
                v.push(J::from(name.as_str()));
                *n
            }
            InstKey::Solo(l) => {
                v.push(J::from("solo"));
                v.push(J::from(l.0));
                0
            }
        };
        if n > 0 {
            v.push(J::from(n));
        }
        J::Array(v)
    }

    /// Python's `repr()` of the key tuple (BEACON_FT-12 hashes it)
    pub fn py_repr(&self) -> String {
        let parts: Vec<String> = match self.to_json() {
            J::Array(a) => a
                .iter()
                .map(|x| match x {
                    J::String(t) => format!("'{t}'"),
                    other => other.to_string(),
                })
                .collect(),
            _ => Vec::new(),
        };
        if parts.len() == 1 {
            format!("({},)", parts[0])
        } else {
            format!("({})", parts.join(", "))
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Manager {
    activity_index: Option<i32>,
    machine: [u8; 8],
    members: Vec<[u8; 0x28]>,
}

struct LinkState {
    link: Arc<dyn HostLink>,
    manager: Option<Manager>,
    host_id: Option<u64>,
    pending: Option<u64>,
    instance: Option<u64>,
    stopped: Option<String>,
    account: Option<i64>,
    /// the join's character id and machine (a member as the fireteam rules see it)
    character: Option<i64>,
    machine: Option<[u8; 8]>,
    /// the join's 0x28-byte identity
    identity: Option<[u8; 0x28]>,
    /// PM-1 LAUNCHES: the split's view of this launching console and when it was placed (unix s)
    launch: Option<(Party, f64)>,
    /// the member index the instance gave this link (reported by the instance actor after the join)
    member_index: Option<u8>,
    /// Y1: the joined account's XUID (AccountLookup::owner, upper hex): the link's player when the stream has no SRX1 identity
    /// (lanes, no gateway). notice_x360.player_for_engine keys an activity host link by its account's platform id
    account_xuid: Option<Arc<str>>,
    /// Y14: the account the link's last 0x06 launch is (launch_view: the SRX1 XUID's account, else the request's identity), so a
    /// pending launch's player is known before its join (instance_fireteam_x360 leader_present's `_aid(p)` over inst.pending)
    launch_account: Option<i64>,
}

impl LinkState {
    /// The link's player (gateway XUID, upper case): the stream's SRX1 identity (or a service's), else the joined account's XUID.
    fn player(&self) -> Option<String> {
        self.link
            .xuid()
            .or_else(|| self.account_xuid.clone())
            .map(|x| x.to_uppercase())
    }
    fn is_player(&self, xuid: &str) -> bool {
        self.player().is_some_and(|v| v.eq_ignore_ascii_case(xuid))
    }
}

struct InstEntry {
    key: InstKey,
    host_id: u64,
    addr: Addr<InstanceActor>,
    pending: BTreeSet<LinkId>,
    members: BTreeSet<LinkId>,
    manager: Option<Manager>,
    /// unix s at creation (activityhost.Instance.created; the broker's host_settle_s and DynamicHostSource's oldest instance)
    created: f64,
    /// reservations held (kind 12 / the server's): the instance actor reports the count after every change
    reserved: usize,
    /// the reservations: (member index, machine, character id), reported with the count
    reservations: Vec<(u8, [u8; 8], i64)>,
    /// each member link's last snapshot bubble (inst_bubble), reported by the instance actor on a change
    bubbles: HashMap<LinkId, u8>,
    /// the instance's ah_scenario fields (how, scenario): repeated with followed=true for a fireteam follower's join (X9)
    scenario: (Option<&'static str>, String),
    /// SS1 (site_status): the scenario's own name (told.info.name = ah_scenario; site_status_x360 `_place_of_link` reads the same)
    scenario_name: String,
}

#[derive(Default)]
struct HostState {
    /// instance -> (instance_beacon's xdr_raid_done phases, boss_actor_end's first ended boss): SocialFacts raid_done / boss_ended
    ends: HashMap<u64, (BTreeSet<String>, Option<String>)>,
    links: HashMap<LinkId, LinkState>,
    instances: HashMap<u64, InstEntry>,
    by_key: HashMap<InstKey, u64>,
    by_host: HashMap<u64, u64>,
    accounts: HashMap<i64, (u64, LinkId)>,
    /// instances that ended: host id -> (key, its launch). activityhost._instance_for_host found a dead instance by host id too, so a
    /// fireteam follower joining by host id after the last member left still got the instance's activity (bounded: cleared at 4096)
    ended: HashMap<u64, (InstKey, Option<Manager>)>,
    /// ST-8 GHOST_AVOID: account -> {instance key: unix time until which the split does not place it there}
    avoid: HashMap<i64, HashMap<InstKey, f64>>,
    /// member links whose connection closed, kept until their instance reports the leave (LEAVE_LISTENERS need who they were)
    closed: HashMap<LinkId, LinkState>,
    /// netops_x360: instance -> (bubble, the member link holding it), reported by the instance actor while netops is on
    holders: HashMap<u64, Vec<(u8, LinkId)>>,
    /// BEACON_FT-9 / ENTER-1: character -> (row, serial) of the last chain an instance feature published (ContentEvent::Chain); the
    /// WorldServer's chain_end names only [seconds, activity, character], the Python's carried the chain's serial as "parent"
    chains: HashMap<i64, (i64, String)>,
    /// ST-8 ghost_rescue: SHARED_JOINS / RESCUED (crate::ghost)
    ghosts: crate::ghost::Ghosts,
    next_id: u64,
}

/// What the invite broker and the fireteam guard see of a live instance (activityhost.Instance: live() + reserved + created).
#[derive(Debug, Clone)]
pub struct InstFacts {
    /// the registry's instance id (activityhost's id(inst): an ended instance's key can come back as a new one)
    pub id: u64,
    pub key: InstKey,
    pub host_id: u64,
    /// unix s at creation
    pub created: f64,
    /// reservations held
    pub reserved: usize,
    pub members: Vec<MemberFacts>,
    /// the launch's activity index (manager["activity_index"])
    pub activity_index: Option<i32>,
    /// launches under way into it
    pub pending: usize,
    /// Y14: the accounts of those launches, where known (the link's joined account, else its 0x06's)
    pub pending_accounts: Vec<i64>,
    /// the reservations: (member index, machine, character id of the reserved identity)
    pub reservations: Vec<(u8, [u8; 8], i64)>,
}

#[derive(Debug, Clone)]
pub struct MemberFacts {
    pub link: LinkId,
    pub xuid: Option<String>,
    pub account_id: Option<i64>,
    pub character_id: Option<i64>,
    pub member_index: Option<u8>,
    pub machine: Option<[u8; 8]>,
    /// the bubble of its last real snapshot (inst_bubble)
    pub bubble: Option<u8>,
}

/// A member that left an instance (activityhost.LEAVE_LISTENERS' view: fn(engine, instance, why)).
#[derive(Debug, Clone)]
pub struct Left {
    pub host_id: u64,
    pub instance: u64,
    pub link: LinkId,
    pub xuid: Option<String>,
    pub account_id: Option<i64>,
    pub machine: Option<[u8; 8]>,
    pub identity: Option<[u8; 0x28]>,
    pub reason: frontier_instance::LeaveReason,
    /// the members still there: (member index, gateway XUID, account)
    pub remaining: Vec<(u8, Option<String>, Option<i64>)>,
}

pub type LeaveListener = Arc<dyn Fn(&Left) + Send + Sync>;

/// The routing state shared by the service (link actors) and the instance actors (leaves, empty).
#[derive(Default)]
pub struct Registry {
    state: Mutex<HostState>,
    listeners: Mutex<Vec<LeaveListener>>,
    /// ST-8 ghost_rescue's settings (set once at the service's start while composed)
    pub ghost: std::sync::OnceLock<crate::ghost::GhostCfg>,
    /// ServerRE CX1 (S1): the blackbox / instance notice (crate::diag), set once by frontier-server before the first link
    pub diag: std::sync::OnceLock<crate::diag::DiagHandle>,
}

impl Registry {
    fn with<R>(&self, f: impl FnOnce(&mut HostState) -> R) -> R {
        let mut g = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        f(&mut g)
    }

    /// The instance's key as its log lines show it (`list(inst.key)`), for the ah_instance member line (Y8).
    pub(crate) fn key_json(&self, id: u64) -> J {
        self.with(|s| s.instances.get(&id).map(|e| e.key.to_json()))
            .unwrap_or(J::Null)
    }

    /// A member left (or was detached): its link is no longer routed to the instance.
    pub(crate) fn member_gone(&self, inst: u64, link: LinkId, detached: bool) {
        self.with(|s| {
            if let Some(e) = s.instances.get_mut(&inst) {
                e.members.remove(&link);
            }
            if let Some(l) = s.links.get_mut(&link) {
                if l.instance == Some(inst) {
                    l.instance = None;
                    if detached {
                        l.stopped = Some("superseded by a rejoin".into());
                    }
                }
            }
            s.accounts.retain(|_, v| *v != (inst, link));
            s.closed.remove(&link);
        })
    }

    /// The instance's last member left: -> true when it ends (no launch pending for it, no join on its way).
    pub(crate) fn instance_empty(&self, inst: u64) -> bool {
        self.with(|s| {
            let Some(e) = s.instances.get(&inst) else {
                return true;
            };
            if !e.pending.is_empty() || !e.members.is_empty() {
                return false;
            }
            Self::forget(s, inst);
            true
        })
    }

    pub(crate) fn instance_stopped(&self, inst: u64) {
        self.with(|s| Self::forget(s, inst));
    }

    fn forget(s: &mut HostState, inst: u64) {
        s.holders.remove(&inst);
        s.ends.remove(&inst);
        if let Some(e) = s.instances.remove(&inst) {
            if s.ended.len() >= 4096 {
                s.ended.clear();
            }
            s.ended
                .insert(e.host_id, (e.key.clone(), e.manager.clone()));
            if s.by_key.get(&e.key) == Some(&inst) {
                s.by_key.remove(&e.key);
            }
            if s.by_host.get(&e.host_id) == Some(&inst) {
                s.by_host.remove(&e.host_id);
            }
            for l in s.links.values_mut() {
                if l.instance == Some(inst) {
                    l.instance = None;
                }
                if l.pending == Some(inst) {
                    l.pending = None;
                }
            }
        }
    }

    pub(crate) fn set_holders(&self, inst: u64, v: Vec<(u8, LinkId)>) {
        self.with(|s| {
            s.holders.insert(inst, v);
        });
    }

    /// netops_x360 `holder_xuid`: the gateway XUID of the member holding `bubble` (None / >= 64 = the domain row 64) in the instance a
    /// host id names, or None (nobody, or holders not tracked: netops off).
    pub fn holder_xuid(&self, host_id: u64, bubble: Option<u8>) -> Option<String> {
        let b = bubble.filter(|b| *b < 64).unwrap_or(64);
        let link = self.with(|s| {
            let inst = s.by_host.get(&host_id)?;
            s.holders.get(inst)?.iter().find(|x| x.0 == b).map(|x| x.1)
        })?;
        self.xuid_of(link)
    }

    /// The gateway XUIDs of the live members of the instance a host id names (netops `_members`).
    pub fn member_xuids(&self, host_id: u64) -> Vec<String> {
        let links: Vec<LinkId> = self.with(|s| {
            s.by_host
                .get(&host_id)
                .and_then(|i| s.instances.get(i))
                .map(|e| e.members.iter().copied().collect())
                .unwrap_or_default()
        });
        let mut out: Vec<String> = Vec::new();
        for l in links {
            if let Some(x) = self.xuid_of(l) {
                if !out.contains(&x) {
                    out.push(x);
                }
            }
        }
        out
    }

    /// activityhost.LEAVE_LISTENERS: called (off the routing lock) for every member that leaves; must not block.
    pub fn add_leave_listener(&self, f: LeaveListener) {
        self.listeners
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(f);
    }

    /// The instance actor saw members leave: `gone` links, their reasons by account, the members still there.
    pub(crate) fn left(
        &self,
        inst: u64,
        gone: &[LinkId],
        reasons: &[(i64, frontier_instance::LeaveReason)],
        remaining: &[(u8, LinkId)],
    ) {
        let listeners = self
            .listeners
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if listeners.is_empty() {
            return;
        }
        let recs: Vec<Left> = self.with(|s| {
            let host_id = s.instances.get(&inst).map_or(0, |e| e.host_id);
            let who = |l: &LinkId| {
                s.links
                    .get(l)
                    .map(|x| (x.player(), x.account))
                    .unwrap_or((None, None))
            };
            let rem: Vec<(u8, Option<String>, Option<i64>)> = remaining
                .iter()
                .map(|(i, l)| {
                    let (x, a) = who(l);
                    (*i, x, a)
                })
                .collect();
            gone.iter()
                .filter_map(|l| {
                    let ls = s.links.get(l).or_else(|| s.closed.get(l))?;
                    let reason = reasons
                        .iter()
                        .find(|(a, _)| Some(*a) == ls.account)
                        .map(|x| x.1)?;
                    Some(Left {
                        host_id,
                        instance: inst,
                        link: *l,
                        xuid: ls.player(),
                        account_id: ls.account,
                        machine: ls.machine,
                        identity: ls.identity,
                        reason,
                        remaining: rem.clone(),
                    })
                })
                .collect()
        });
        for r in &recs {
            for f in &listeners {
                f(r);
            }
        }
    }

    /// The live member link of an instance whose gateway XUID is `xuid` (drop_rejoin `_host_link`).
    pub fn member_by_xuid(&self, host_id: u64, xuid: &str) -> Option<LinkId> {
        self.with(|s| {
            let e = s.by_host.get(&host_id).and_then(|i| s.instances.get(i))?;
            e.members.iter().copied().find(|l| {
                s.links
                    .get(l)
                    .is_some_and(|x| x.stopped.is_none() && x.is_player(xuid))
            })
        })
    }

    /// The live instance a player (gateway XUID) is a member of: (its key, live members). roster_x360 presence / StoreSource._instance_of.
    pub fn instance_of_xuid(&self, xuid: &str) -> Option<(InstKey, usize)> {
        self.with(|s| {
            s.instances.values().find_map(|e| {
                e.members
                    .iter()
                    .any(|l| {
                        s.links
                            .get(l)
                            .is_some_and(|x| x.stopped.is_none() && x.is_player(xuid))
                    })
                    .then(|| (e.key.clone(), e.members.len()))
            })
        })
    }

    /// The gateway XUID (upper case) of a link (also of a member link that closed and has not left yet).
    pub fn xuid_of(&self, link: LinkId) -> Option<String> {
        self.with(|s| {
            s.links
                .get(&link)
                .or_else(|| s.closed.get(&link))
                .and_then(LinkState::player)
        })
    }

    /// Whether a live member of that instance joined with this machine id.
    pub fn has_machine(&self, host_id: u64, machine: &[u8; 8]) -> bool {
        self.with(|s| {
            s.by_host
                .get(&host_id)
                .and_then(|i| s.instances.get(i))
                .is_some_and(|e| {
                    e.members
                        .iter()
                        .any(|l| s.links.get(l).and_then(|x| x.machine) == Some(*machine))
                })
        })
    }

    /// Hands a server-made client message to the instance of that host id as from `link` -> delivered.
    pub fn synthetic(
        &self,
        host_id: u64,
        link: LinkId,
        msg: frontier_instance::ClientMsg,
        why: &'static str,
    ) -> bool {
        let addr = self.with(|s| {
            s.by_host
                .get(&host_id)
                .and_then(|i| s.instances.get(i))
                .map(|e| e.addr.clone())
        });
        addr.is_some_and(|a| a.try_send(InstMsg::Synthetic { link, msg, why }).is_ok())
    }

    /// ST-8: keep `account`'s launches out of the instance `key` until `until` (unix s).
    pub fn avoid(&self, account: i64, key: InstKey, until: f64) {
        self.with(|s| {
            s.avoid.entry(account).or_default().insert(key, until);
        })
    }

    /// lobby_x360 `_live_owners` (DC1 find_live_owner): the gateway identities (upper case) of every instance's live members.
    pub fn live_owners(&self) -> std::collections::HashSet<String> {
        self.with(|s| {
            s.instances
                .values()
                .flat_map(|e| e.members.iter())
                .filter_map(|l| s.links.get(l))
                .filter(|l| l.stopped.is_none())
                .filter_map(LinkState::player)
                .collect()
        })
    }

    /// The instance actor's facts after a handle: the reservations it holds.
    pub(crate) fn set_reserved(&self, inst: u64, list: Vec<(u8, [u8; 8], i64)>) {
        self.with(|s| {
            if let Some(e) = s.instances.get_mut(&inst) {
                e.reserved = list.len();
                e.reservations = list;
            }
        })
    }

    pub(crate) fn set_bubbles(&self, inst: u64, v: Vec<(LinkId, u8)>) {
        self.with(|s| {
            if let Some(e) = s.instances.get_mut(&inst) {
                e.bubbles = v.into_iter().collect();
            }
        })
    }

    fn pending_accounts(s: &HostState, e: &InstEntry) -> Vec<i64> {
        e.pending
            .iter()
            .filter_map(|p| {
                let l = s.links.get(p)?;
                l.account.or(l.launch_account)
            })
            .collect()
    }

    /// Y14 (instance_fireteam_x360 leader_present): the accounts of the launches under way into the instance a host id names.
    pub fn pending_accounts_of_host(&self, host_id: u64) -> Vec<i64> {
        self.with(|s| {
            s.by_host
                .get(&host_id)
                .and_then(|i| s.instances.get(i))
                .map(|e| Self::pending_accounts(s, e))
                .unwrap_or_default()
        })
    }

    fn facts(s: &HostState, id: u64, e: &InstEntry) -> InstFacts {
        InstFacts {
            id,
            key: e.key.clone(),
            host_id: e.host_id,
            created: e.created,
            reserved: e.reserved,
            members: Self::live_members(s, e),
            activity_index: e.manager.as_ref().and_then(|m| m.activity_index),
            pending: e.pending.len(),
            pending_accounts: Self::pending_accounts(s, e),
            reservations: e.reservations.clone(),
        }
    }

    /// Every live instance's facts (admin / chat: activityhost.INSTANCES).
    pub fn all_facts(&self) -> Vec<InstFacts> {
        self.with(|s| {
            s.instances
                .iter()
                .map(|(id, e)| Self::facts(s, *id, e))
                .collect()
        })
    }

    /// The member index the instance gave a link (after its join).
    pub(crate) fn set_member_index(&self, link: LinkId, index: u8) {
        self.with(|s| {
            if let Some(l) = s.links.get_mut(&link) {
                l.member_index = Some(index);
            }
        })
    }

    /// fireteam_broker StoreSource._instance_of + host(): the live instance a player (gateway XUID) is a live member of.
    pub fn facts_of_xuid(&self, xuid: &str) -> Option<InstFacts> {
        self.with(|s| {
            s.instances.iter().find_map(|(id, e)| {
                let live = Self::live_members(s, e);
                live.iter()
                    .any(|m| {
                        m.xuid
                            .as_deref()
                            .is_some_and(|v| v.eq_ignore_ascii_case(xuid))
                    })
                    .then(|| Self::facts(s, *id, e))
            })
        })
    }

    fn live_members(s: &HostState, e: &InstEntry) -> Vec<MemberFacts> {
        e.members
            .iter()
            .filter_map(|l| s.links.get(l).map(|x| (l, x)))
            .filter(|(_, x)| x.stopped.is_none())
            .map(|(l, x)| MemberFacts {
                link: *l,
                xuid: x.player(),
                account_id: x.account,
                character_id: x.character,
                member_index: x.member_index,
                machine: x.machine,
                bubble: e.bubbles.get(l).copied(),
            })
            .collect()
    }

    /// An instance command from outside the service (the beacons' hub callbacks): as [`HostService::command`].
    pub fn command(&self, host_id: u64, c: frontier_instance::Command) -> bool {
        let addr = self.with(|s| {
            s.by_host
                .get(&host_id)
                .and_then(|i| s.instances.get(i))
                .map(|e| e.addr.clone())
        });
        addr.is_some_and(|a| a.try_send(InstMsg::Command(c)).is_ok())
    }

    /// The raid layer: a phase of the instance a host id names is done (its boss is dead): `xdr_raid_done`.
    pub fn note_raid_done(&self, host_id: u64, phase: &str) {
        self.with(|s| {
            if let Some(i) = s.by_host.get(&host_id).copied() {
                s.ends.entry(i).or_default().0.insert(phase.to_string());
            }
        })
    }

    /// The area layer: the instance's boss ended (boss_actor_end `mark_end`; the first one is kept).
    pub fn note_boss_ended(&self, host_id: u64, boss: &str) {
        self.with(|s| {
            if let Some(i) = s.by_host.get(&host_id).copied() {
                let e = s.ends.entry(i).or_default();
                if e.1.is_none() {
                    e.1 = Some(boss.to_string());
                }
            }
        })
    }

    /// SocialFacts `raid_done(instance_id, phase)` (the registry's instance id, as `InstFacts.id`).
    pub fn raid_done(&self, inst: u64, phase: &str) -> bool {
        self.with(|s| s.ends.get(&inst).is_some_and(|e| e.0.contains(phase)))
    }

    /// SocialFacts `boss_ended(instance_id)`: boss_actor_end.first of the instance.
    pub fn boss_ended(&self, inst: u64) -> Option<String> {
        self.with(|s| s.ends.get(&inst).and_then(|e| e.1.clone()))
    }

    /// ST-8 ghost_rescue: a kind 13 for `machine` with no reservation, sent by `releaser` in instance `inst` -> the rescue, if any
    /// (the avoid entry is written here; the caller queues the chain and logs the line).
    pub fn ghost_check(
        &self,
        inst: u64,
        releaser: LinkId,
        target: Option<LinkId>,
        now: f64,
    ) -> Option<(LinkId, crate::ghost::Rescue)> {
        let cfg = self.ghost.get()?.clone();
        self.with(|s| {
            if s.ghosts.joins.is_empty() {
                return None;
            }
            let key = s.instances.get(&inst)?.key.clone();
            let (ghost, rec, other) = s.ghosts.ghost_of(&cfg, &key, releaser, target, now)?;
            let why = format!(
                "kind 13 release_unknown from {}",
                if other == releaser {
                    "a member"
                } else {
                    "the placed console"
                }
            );
            let (other_acc, cid) = (
                s.links.get(&other).and_then(|l| l.account),
                s.links.get(&ghost).and_then(|l| l.character),
            );
            let row = s.instances.get(&inst).and_then(|e| {
                e.manager
                    .as_ref()
                    .and_then(|m| m.activity_index)
                    .map(i64::from)
            });
            // ServerRE FTS1-1: a beacon entry issued the same chain to both consoles (fireteam mates by the beacon's own list): each
            // console sends its own instance request, and the owner's release_unknown 0.22 s after the placement is no refusal
            if let Some(row) = row {
                let beacon_chain = |l: LinkId| {
                    let cid = s.links.get(&l)?.character?;
                    s.chains
                        .get(&cid)
                        .filter(|(r, serial)| *r == row && serial.starts_with("pt5d:enter:"))
                };
                if beacon_chain(ghost).is_some() && beacon_chain(other).is_some() {
                    let (aid, key) = (rec.account, rec.key.to_json());
                    return Some((
                        ghost,
                        crate::ghost::Rescue {
                            avoid: None,
                            chain: None,
                            line: Some(
                                serde_json::json!({"what": "ghost_rescue", "account_id": aid, "key": key, "sent": false,
                                    "why": "both consoles were issued the same beacon entry (fireteam mates): no refusal", "refused_by": other_acc}),
                            ),
                            watch_s: None,
                        },
                    ));
                }
            }
            // ServerRE CX1 B1: a fireteam-relation placement is watched; the console's membership acknowledgement decides at
            // ghost_confirm_s (Registry::ghost_confirm, the instance actor's timer)
            if crate::ghost::watched(&cfg, &rec) {
                let r = crate::ghost::open_watch(&mut s.ghosts, &cfg, inst, ghost, &rec, other_acc, &why, now);
                return Some((ghost, r));
            }
            let r = crate::ghost::rescue(
                &mut s.ghosts,
                &cfg,
                ghost,
                &rec,
                other_acc,
                cid,
                row,
                &why,
                now,
            );
            if let Some((a, k, until)) = &r.avoid {
                s.avoid.entry(*a).or_default().insert(k.clone(), *until);
            }
            Some((ghost, r))
        })
    }

    /// ServerRE CX1 B1: a watch's confirm time came (the instance actor's timer; `outcome` = what its view shows of the link) -> the
    /// watch's end, if one is open (the avoid entry of a rescue is written here; the caller queues the chain and logs the line).
    pub fn ghost_confirm(
        &self,
        inst: u64,
        ghost: LinkId,
        outcome: crate::ghost::Outcome,
        now: f64,
    ) -> Option<crate::ghost::Rescue> {
        let cfg = self.ghost.get()?.clone();
        self.with(|s| {
            if s.ghosts.watches.get(&ghost)?.inst != inst {
                return None;
            }
            let cid = s.links.get(&ghost).and_then(|l| l.character);
            let row = s.instances.get(&inst).and_then(|e| {
                e.manager
                    .as_ref()
                    .and_then(|m| m.activity_index)
                    .map(i64::from)
            });
            let r = crate::ghost::confirm(&mut s.ghosts, &cfg, ghost, outcome, cid, row, now)?;
            if let Some((a, k, until)) = &r.avoid {
                s.avoid.entry(*a).or_default().insert(k.clone(), *until);
            }
            Some(r)
        })
    }

    /// A chain went out for `character` (the instance actor sees every ContentEvent::Chain it publishes).
    pub fn note_chain(&self, character: i64, row: i64, serial: &str) {
        self.with(|s| {
            if s.chains.len() >= 4096 {
                s.chains.clear();
            }
            s.chains.insert(character, (row, serial.to_string()));
        })
    }

    /// The serial of the chain that `character`'s chain_end of `row` ends (taken once).
    pub fn take_chain(&self, character: i64, row: i64) -> Option<String> {
        self.with(|s| match s.chains.get(&character) {
            Some((r, _)) if *r == row => s.chains.remove(&character).map(|x| x.1),
            _ => None,
        })
    }

    /// The live members of the instance a host id names.
    pub fn members_of_host(&self, host_id: u64) -> Option<Vec<MemberFacts>> {
        self.with(|s| {
            let e = s.instances.get(s.by_host.get(&host_id)?)?;
            Some(Self::live_members(s, e))
        })
    }

    /// ENTER-1 `launch_taken`'s second half: a live link of this character other than `link` is in an instance.
    pub fn character_elsewhere(&self, character: i64, link: LinkId) -> bool {
        self.with(|s| {
            s.instances.values().any(|e| {
                Self::live_members(s, e)
                    .iter()
                    .any(|m| m.link != link && m.character_id == Some(character))
            })
        })
    }

    /// The host id of the live instance a member link is in.
    pub fn host_of_link(&self, link: LinkId) -> Option<u64> {
        self.with(|s| {
            let inst = s.links.get(&link)?.instance?;
            s.instances.get(&inst).map(|e| e.host_id)
        })
    }

    /// The host id of the live instance an account is a member of.
    pub fn host_of_account(&self, account: i64) -> Option<u64> {
        self.with(|s| {
            let (inst, _) = s.accounts.get(&account)?;
            s.instances.get(inst).map(|e| e.host_id)
        })
    }

    /// The facts of one live instance by its registry id.
    pub fn facts_of_instance(&self, inst: u64) -> Option<InstFacts> {
        self.with(|s| {
            let e = s.instances.get(&inst)?;
            Some(Self::facts(s, inst, e))
        })
    }

    /// fireteam_broker invited_by / StoreSource.instance_alive: the instance still exists.
    pub fn instance_alive(&self, inst: u64) -> bool {
        self.with(|s| s.instances.contains_key(&inst))
    }

    /// fireteam_x360 DynamicHostSource.host_xuid: the creator (lowest member index) of the OLDEST instance with live members.
    pub fn oldest_creator(&self) -> Option<String> {
        self.with(|s| {
            let mut insts: Vec<(&u64, &InstEntry)> = s.instances.iter().collect();
            insts.sort_by(|a, b| a.1.created.total_cmp(&b.1.created).then(a.0.cmp(b.0)));
            insts.into_iter().find_map(|(_, e)| {
                Self::live_members(s, e)
                    .into_iter()
                    .min_by_key(|m| m.member_index.unwrap_or(u8::MAX))
                    .and_then(|m| m.xuid)
            })
        })
    }

    /// SS1 (site_status_x360 `_host_record` / `_place_of_link`): every live member of every instance with that instance's scenario:
    /// (member, how the launch got its scenario: "directory" / "rule" / "unknown", None = off, the scenario's name). Read-only, one
    /// lock; the status reporter calls it every `every_s` (20 s), never a link or an instance.
    pub fn member_scenarios(&self) -> Vec<(MemberFacts, Option<&'static str>, String)> {
        self.with(|s| {
            s.instances
                .values()
                .flat_map(|e| {
                    Self::live_members(s, e)
                        .into_iter()
                        .map(|m| (m, e.scenario.0, e.scenario_name.clone()))
                })
                .collect()
        })
    }

    /// Live instances (admin, stats): (host id, key, members).
    pub fn instances(&self) -> Vec<(u64, InstKey, usize)> {
        self.with(|s| {
            s.instances
                .values()
                .map(|e| (e.host_id, e.key.clone(), e.members.len()))
                .collect()
        })
    }
}

// ServerRE CX1 (S1): what the diagnostics read of an instance (kept apart from the routing code above).
impl Registry {
    /// The instance's key (as its log lines show it), activity row (-1 = none) and scenario name, for the blackbox and the
    /// `instance` notice.
    pub(crate) fn diag_place(&self, inst: u64) -> (J, i64, String) {
        self.with(|s| {
            let Some(e) = s.instances.get(&inst) else {
                return (J::Null, -1, String::new());
            };
            let row = match &e.key {
                InstKey::Activity { index, .. } => Some(*index),
                _ => e.manager.as_ref().and_then(|m| m.activity_index),
            };
            (
                e.key.to_json(),
                row.map_or(-1, i64::from),
                e.scenario_name.clone(),
            )
        })
    }
}

/// What the service is built from.
pub struct HostDeps {
    /// the bap-gateway rule settings (Python key names)
    pub settings: Map<String, J>,
    /// destiny_re/: relative file settings are taken from here (items.resolve_path)
    pub base: PathBuf,
    pub sink: Arc<dyn LineSink>,
    pub bus: Option<EventBus<WorldEvent>>,
    pub accounts: Option<Arc<dyn AccountLookup>>,
    pub share: Option<Arc<dyn SharePolicy>>,
    pub features: Option<FeatureFactory>,
    /// where InstanceActors run (a logic runtime, or a thread each); never the I/O runtime in the server
    pub placement: Placement,
    pub instance_mailbox: usize,
    pub log_hex: bool,
}

pub struct HostService {
    schema: &'static Schema,
    settings: Map<String, J>,
    content: Arc<Content>,
    sink: Arc<dyn LineSink>,
    bus: Option<EventBus<WorldEvent>>,
    accounts: Option<Arc<dyn AccountLookup>>,
    share: Option<Arc<dyn SharePolicy>>,
    features: Option<FeatureFactory>,
    placement: Placement,
    mailbox: usize,
    log_hex: bool,
    fireteams: Arc<dyn FireteamSource>,
    ft: FtCfg,
    /// PM-1 ah_stranger_share_rows (None = every row shared), read once
    stranger_rows: Option<BTreeSet<i32>>,
    /// fireteam_x360 is composed: its `_share_ok` is SHARE_FILTER under ah_shared_instance "fireteam"
    fireteam_filter: bool,
    /// activity_settings_x360: the world list's sources
    pub activity_settings: Arc<crate::activity_settings::ActivitySettings>,
    pub registry: Arc<Registry>,
    /// instance_beacon_x360's raid layer (xdr_instance_beacon.raid + the world file's raid section)
    pub raid: Option<Arc<crate::raid::RaidLayer>>,
    /// instance_x360's xdr_instance for the beacon areas (boss slain, auto leave, the return zone, end clear)
    pub area: Option<Arc<crate::area::AreaLayer>>,
    /// instance_beacon_x360's beacons (crate::beacon)
    pub beacons: Option<Arc<crate::beacon::feature::BeaconLayer>>,
    /// peer_watch_x360's feed (set by frontier-server: frontier-social's peer watch)
    peer_feed: std::sync::OnceLock<Arc<dyn crate::peer::PeerFeed>>,
    /// strike_level_x360 / venus_launch_x360 / m4_earth_x360's launch refusals (+ the strike level settings source)
    pub gate: crate::launch_gate::SharedGate,
    /// pvp_rotation_x360's launch draws (X6b, crate::pvp)
    pub pvp: crate::pvp::PvpRotation,
}

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("schema: {0}")]
    Schema(String),
}

/// activityhost.Engine._host_id: `ah_host_id` when set (non-zero), else 0x03 << 56 | the first 6 bytes of
/// sha1("destiny_re activity host:" + seed).
pub fn host_id_for(settings: &Map<String, J>, seed: &[u8]) -> u64 {
    if let Some(v) = settings
        .get("ah_host_id")
        .filter(|v| v.as_str() != Some("auto") && !v.is_null())
    {
        if let Some(x) = int_of(v).filter(|x| *x != 0) {
            return x as u64;
        }
    }
    let mut h = Sha1::new();
    h.update(b"destiny_re activity host:");
    h.update(seed);
    let d = h.finalize();
    let mut six = [0u8; 8];
    six[2..8].copy_from_slice(&d[..6]);
    0x0300_0000_0000_0000 | u64::from_be_bytes(six)
}

impl HostService {
    pub fn new(deps: HostDeps) -> Result<HostService, HostError> {
        let schema = Schema::embedded().map_err(|e| HostError::Schema(e.to_string()))?;
        let content = Arc::new(Content::load(&deps.base, &deps.settings));
        let ft = FtCfg::from_settings(&deps.settings);
        let rows = if ft.installed {
            stranger_rows(&deps.settings, &deps.base)
        } else {
            None
        };
        let fireteam_filter = handler_listed(&deps.settings, "fireteam_x360.py")
            && deps.settings.get("xdr_fireteam").is_some_and(J::is_object);
        let raid = match crate::raid::RaidLayer::from_settings(&deps.settings, &deps.base) {
            Ok(r) => r.map(Arc::new),
            Err(e) => {
                deps.sink.line(
                    "host",
                    Line::new("instance_beacon_error")
                        .f("where", "raid")
                        .f("error", e),
                );
                None
            }
        };
        let registry = Arc::new(Registry::default());
        let mut features = deps.features;
        if let Some(r) = &raid {
            // every instance: in a raid phase it runs the phase chain; elsewhere it tells darkness there is no raid restart
            let (inner, r, reg) = (features.clone(), r.clone(), registry.clone());
            features = Some(Arc::new(
                move |l: &FeatureLaunch, c: &Content, d: &ScenarioDumps| {
                    let mut v = inner.as_ref().map(|f| f(l, c, d)).unwrap_or_default();
                    v.features.push(
                        Box::new(r.feature(&l.scenario, Some(reg.clone()))) as Box<dyn Feature>
                    );
                    v
                },
            ));
        }
        let gate = Arc::new(crate::launch_gate::LaunchGate::from_settings(
            &deps.settings,
        ));
        let activity_settings = Arc::new(
            crate::activity_settings::ActivitySettings::from_settings(&deps.settings, &deps.base),
        );
        if !gate.strike_rows.is_empty() {
            let (g, sink) = (gate.clone(), deps.sink.clone());
            activity_settings.add_source(
                "strike_levels",
                Arc::new(move |row: i32, scenario: &str| {
                    let (out, line) = g.strike_entries(row, scenario);
                    if let Some(J::Object(f)) = line {
                        let mut l = Line::new("strike_levels");
                        for (k, v) in f {
                            l = l.f(crate::raid::intern(&k), v);
                        }
                        sink.line("host", l);
                    }
                    out
                }),
            );
        }
        let area = crate::area::AreaLayer::from_settings(&deps.settings, &deps.base).map(Arc::new);
        if let Some(a) = &area {
            let (inner, a, reg) = (features.clone(), a.clone(), registry.clone());
            features = Some(Arc::new(
                move |l: &FeatureLaunch, c: &Content, d: &ScenarioDumps| {
                    let mut v = inner.as_ref().map(|f| f(l, c, d)).unwrap_or_default();
                    if let Some(f) = a.feature(&l.scenario).map(|f| f.with_registry(reg.clone())) {
                        v.features.push(Box::new(f) as Box<dyn Feature>);
                    }
                    v
                },
            ));
        }
        // instance_beacon_x360's beacons (X1d): every instance gets the BeaconFeature (markers, prompts, entries / exits, world beacons)
        let beacons = crate::beacon::feature::BeaconLayer::from_settings(
            &deps.settings,
            &deps.base,
            registry.clone(),
            area.clone(),
            raid.as_deref(),
            deps.sink.clone(),
        )
        .map(Arc::new);
        if let Some(g) = crate::ghost::GhostCfg::from_settings(
            &deps.settings,
            beacons.as_ref().is_some_and(|b| b.enter1.is_some()),
        ) {
            let _ = registry.ghost.set(g);
        }
        if let Some(b) = &beacons {
            let (inner, b) = (features.clone(), b.clone());
            features = Some(Arc::new(
                move |l: &FeatureLaunch, c: &Content, d: &ScenarioDumps| {
                    let mut v = inner.as_ref().map(|f| f(l, c, d)).unwrap_or_default();
                    let variant = l
                        .scenario
                        .split_once('@')
                        .map(|x| x.1.to_string())
                        .filter(|x| x.parse::<i64>().is_err());
                    v.features
                        .push(Box::new(b.feature(&l.scenario, variant)) as Box<dyn Feature>);
                    v
                },
            ));
        }
        Ok(HostService {
            beacons,
            peer_feed: std::sync::OnceLock::new(),
            area,
            gate,
            pvp: crate::pvp::PvpRotation::new(),
            raid,
            fireteams: Arc::new(NoFireteams),
            ft,
            stranger_rows: rows,
            fireteam_filter,
            activity_settings,
            schema,
            content,
            settings: deps.settings,
            sink: deps.sink,
            bus: deps.bus,
            accounts: deps.accounts,
            share: deps.share,
            features,
            placement: deps.placement,
            mailbox: deps.instance_mailbox.max(16),
            log_hex: deps.log_hex,
            registry,
        })
    }

    /// join_watchdog_x360 (when composed): every instance gets the [`crate::join_watchdog::JoinWatchdog`] feature, writing `avoid`.
    pub fn with_avoid(mut self, avoid: frontier_shell::avoid::AvoidTable) -> HostService {
        if let Some(cfg) = crate::join_watchdog::JwCfg::from_settings(&self.settings) {
            let inner = self.features.clone();
            let reg = self.registry.clone();
            self.features = Some(Arc::new(
                move |l: &FeatureLaunch, c: &Content, d: &ScenarioDumps| {
                    let mut v = inner.as_ref().map(|f| f(l, c, d)).unwrap_or_default();
                    v.features
                        .push(Box::new(crate::join_watchdog::JoinWatchdog::new(
                            cfg.clone(),
                            reg.clone(),
                            avoid.clone(),
                        )) as Box<dyn Feature>);
                    v
                },
            ));
        }
        self
    }

    /// peer_watch_x360: every instance made from now on feeds its members' link reports (kinds 44 / 45 / 21, others once a
    /// second) to `feed` (set once, after frontier-social is mounted: it needs the host for its facts). -> false when already set
    pub fn set_peer_feed(&self, feed: Arc<dyn crate::peer::PeerFeed>) -> bool {
        self.peer_feed.set(feed).is_ok()
    }

    /// The WorldServer's fireteams (family 7, published 702 sessions) for the share rules.
    pub fn with_fireteams(mut self, f: Arc<dyn FireteamSource>) -> HostService {
        if let Some(b) = &self.beacons {
            b.set_fireteams(f.clone());
        }
        self.fireteams = f;
        self
    }

    pub fn content(&self) -> &Arc<Content> {
        &self.content
    }

    fn log(&self, conn: &str, line: Line) {
        self.sink.line(conn, line);
    }

    /// One activity-host message of a link (the Service's `handle`, with the link as a trait object).
    pub fn on_message(&self, link: Arc<dyn HostLink>, msg: &BapMessage) {
        let id = link.id();
        self.registry.with(|s| {
            s.links.entry(id).or_insert_with(|| LinkState {
                link: link.clone(),
                manager: None,
                host_id: None,
                pending: None,
                instance: None,
                stopped: None,
                account: None,
                character: None,
                machine: None,
                identity: None,
                launch: None,
                launch_account: None,
                member_index: None,
                account_xuid: None,
            });
        });
        match msg.msg() {
            MGR_REQ => self.on_manager_request(&link, msg),
            C2H => self.on_notification(&link, msg),
            _ => {}
        }
    }

    /// The link closed (activityhost.Engine.on_close).
    pub fn on_closed(&self, link: LinkId) {
        self.pvp.link_gone(link.0);
        let (to, stop) = self.registry.with(|s| {
            let Some(l) = s.links.remove(&link) else {
                return (None, None);
            };
            s.accounts.retain(|_, v| v.1 != link);
            let mut stop = None;
            if let Some(p) = l.pending {
                if let Some(e) = s.instances.get_mut(&p) {
                    e.pending.remove(&link);
                    if e.pending.is_empty() && e.members.is_empty() {
                        stop = Some(e.addr.clone());
                        Registry::forget(s, p);
                    }
                }
            }
            let to = l.instance.and_then(|i| s.instances.get_mut(&i)).map(|e| {
                e.members.remove(&link);
                e.addr.clone()
            });
            if to.is_some() {
                if s.closed.len() >= 4096 {
                    s.closed.clear();
                }
                s.closed.insert(link, l);
            }
            (to, stop)
        });
        if let Some(a) = to {
            if a.try_send(InstMsg::Closed { link }).is_err() {
                // the instance is gone or overloaded: its silence timer reaps the member
            }
        }
        if let Some(a) = stop {
            let _ = a.try_send(InstMsg::Stop);
        }
    }

    fn manager_of(&self, payload: &[u8]) -> (Option<Manager>, Line) {
        match ahc::decode_manager_request(self.schema, payload) {
            Ok(p) => {
                let r = p.request.as_ref();
                let index = r
                    .map(|r| r.activity_index as i32)
                    .or_else(|| p.options.as_ref().map(|o| o.activity_index as i32));
                let m = Manager {
                    activity_index: index,
                    machine: r.map(|r| r.machine).unwrap_or_default(),
                    members: r
                        .map(|r| r.members.iter().map(|i| i.0).collect())
                        .unwrap_or_default(),
                };
                let line = Line::new("ah_request")
                    .f("size", payload.len())
                    .f("tag", p.tag)
                    .f("activity_index", index.map_or(J::Null, J::from))
                    .f("request_kind", r.map_or(J::Null, |r| J::from(r.kind)))
                    .f("nonce", r.map_or(J::Null, |r| J::from(r.nonce)))
                    .f(
                        "member_count",
                        r.map_or(J::Null, |r| J::from(r.member_count)),
                    )
                    .f(
                        "members",
                        J::from(m.members.iter().map(|i| hex(&i[..8])).collect::<Vec<_>>()),
                    )
                    .f("machine", hex(&m.machine))
                    .f("trailer", p.trailer)
                    .f(
                        "allowance_ms",
                        r.map_or(J::Null, |r| J::from(r.allowance_ms)),
                    );
                (Some(m), line)
            }
            Err(e) => (
                None,
                Line::new("ah_request")
                    .f("size", payload.len())
                    .f("undecodable", e.to_string()),
            ),
        }
    }

    /// BAP 0x06 -> 0x07 (activityhost.Engine.on_manager_request).
    fn on_manager_request(&self, link: &Arc<dyn HostLink>, msg: &BapMessage) {
        let (manager, line) = self.manager_of(msg.payload());
        let line = line.f("id", msg.id());
        self.log(link.conn(), line);
        if !truthy(self.settings.get("ah_enabled").or(Some(&J::Bool(true)))) {
            let _ = link.respond(msg, Vec::new());
            return;
        }
        let seed = manager
            .as_ref()
            .map(|m| m.machine.to_vec())
            .unwrap_or_default();
        let mut host_id = host_id_for(&self.settings, &seed);
        let index = manager.as_ref().and_then(|m| m.activity_index);
        let mode = shared_mode(&self.settings);
        let mut launch = Launch {
            link: link.id(),
            xuid: link.xuid(),
            machine: manager.as_ref().map(|m| m.machine).unwrap_or_default(),
            activity_index: index,
            members: manager
                .as_ref()
                .map(|m| m.members.clone())
                .unwrap_or_default(),
            variant: None,
            pvp_map: None,
        };
        // strike_level_x360 / venus_launch_x360 / m4_earth_x360: `_skipped("manager_reply")` -> no 0x07, no instance
        let mut characters: Vec<i64> = self
            .registry
            .with(|s| s.links.get(&link.id()).and_then(|l| l.character))
            .into_iter()
            .collect();
        for m in manager.iter().flat_map(|m| m.members.iter()) {
            if let Ok(b) = <[u8; 8]>::try_from(&m[0x18..0x20]) {
                characters.push(i64::from_be_bytes(b));
            }
        }
        if let Some(r) = self.gate.refuse(index, &characters, now_s()) {
            let mut l = Line::new(r.note);
            if let J::Object(f) = r.fields {
                for (k, v) in f {
                    l = l.f(crate::raid::intern(&k), v);
                }
            }
            if let Some((nid, title, sub)) = r.notice {
                let account = self.launch_account(&launch);
                if let (Some(a), Some(bus)) = (account, &self.bus) {
                    bus.publish(WorldEvent::notice(frontier_instance::Notice {
                        account_id: a,
                        nid: nid.into(),
                        title: title.into(),
                        sub: sub.into(),
                        countdown_s: None,
                        ttl_s: 8.0,
                        cls: None,
                        cancel: false,
                    }));
                }
                l = l.f("notice", account.is_some() && self.bus.is_some());
            }
            self.log(link.conn(), l);
            let _ = link.respond(msg, Vec::new());
            return;
        }
        if let (Some(a), Some(row)) = (&self.area, index) {
            // instance_x360 `_return_cfg`: an armed return (auto leave) starts the patrol launch at the area's return zone
            if let Some(cid) = self.launch_view(&launch).and_then(|p| p.character_id) {
                let (start, line) = a.arrival(cid, i64::from(row), now_s());
                if let Some(st) = start {
                    a.book.set_start(link.id(), (i64::from(st.0), st.1));
                }
                if let Some(J::Object(f)) = line {
                    let mut l = Line::new("instance");
                    for (k, v) in f {
                        l = l.f(crate::raid::intern(&k), v);
                    }
                    self.log(link.conn(), l);
                }
            }
        }
        if let (Some(r), Some(row)) = (&self.raid, index) {
            // instance_beacon_x360 `_launch_cfg`: a raid launch's arrival (the return's start bubble / zone for the instance it makes)
            if let Some(cid) = self.launch_view(&launch).and_then(|p| p.character_id) {
                let pend = r.book.pending(cid).filter(|p| p.row == i64::from(row));
                let (start, line) = r.arrival(cid, i64::from(row), now_s());
                if let (Some(b), Some(p)) = (&self.beacons, pend) {
                    // `_launch_cfg`'s arrival watch on the console's new link (body check, placement, quiet, a phase's fallback)
                    if line.as_ref().and_then(|l| l.get("end")).and_then(J::as_str)
                        == Some("launched")
                    {
                        let sb = start.map_or(-1, |s| i64::from(s.0) >> 3);
                        crate::beacon::feature::launch_arrived(b, cid, &p, sb, 0.0);
                    }
                }
                if let Some(st) = start {
                    r.book.set_start(link.id(), (i64::from(st.0), st.1));
                }
                if let Some(J::Object(f)) = line {
                    let mut l = Line::new("instance_beacon_launch_arrival");
                    for (k, v) in f {
                        l = l.f(crate::raid::intern(&k), v);
                    }
                    self.log(link.conn(), l);
                }
            }
        }
        if let Some(row) = index {
            // pvp_rotation_x360 (X6b): a rotated Crucible row's launch serves one map of its pool, part of its instance key
            launch.pvp_map = self.pvp_launch_map(&launch, row);
        }
        // WALL-B (wall_x360 `decide`, X5's request 07:27Z): a launch of the Wall's row whose character the beacon entry marked is the
        // Wall variant (its own instance key ("activity", 126, "wall"), the variant's scenario / sandbox / script); else the story
        if let (Some(b), Some(row)) = (&self.beacons, index) {
            if let Some((wcfg, marks)) = b.wall.as_ref() {
                if let Some(cid) = self.launch_view(&launch).and_then(|p| p.character_id) {
                    let d = marks.lock().unwrap_or_else(|p| p.into_inner()).decide(
                        wcfg,
                        i64::from(row),
                        cid,
                        now_s(),
                    );
                    if let Some(d) = d {
                        if d.wall {
                            launch.variant =
                                wcfg.get("area").and_then(J::as_str).map(str::to_string);
                            b.wall_boss
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .insert(link.id(), d.boss);
                        }
                        self.log(
                            link.conn(),
                            Line::new("wall")
                                .f("what", "decided")
                                .f("character_id", cid)
                                .f("wall", d.wall)
                                .f("boss", d.boss)
                                .f("expired", d.expired),
                        );
                    }
                }
            }
        }
        if mode.is_some() {
            let launch_account = self.launch_view(&launch).map(|v| v.account_id);
            match self.instance_for_launch(&launch, manager.clone(), host_id) {
                Ok(p) => {
                    host_id = p.host_id;
                    if let (Some(m), Some(row)) = (&launch.pvp_map, index) {
                        self.pvp.adopt(p.inst, row, m, link.id().0);
                        self.log(
                            link.conn(),
                            Line::new("xdr_pvp_rotation")
                                .f("row", row)
                                .f("picked", m.clone())
                                .f("host_id", host_hex(p.host_id)),
                        );
                    }
                    self.registry.with(|s| {
                        if let Some(l) = s.links.get_mut(&link.id()) {
                            l.pending = Some(p.inst);
                            l.launch_account = launch_account;
                        }
                    });
                    self.log(
                        link.conn(),
                        Line::new("ah_instance")
                            .f("change", if p.created { "created" } else { "joining" })
                            .f("host_id", host_hex(host_id))
                            .f("key", p.key.to_json())
                            .f("members", p.members),
                    );
                }
                Err(e) => {
                    self.log(
                        link.conn(),
                        Line::new("ah_instance")
                            .f("change", "refused")
                            .f("reason", e),
                    );
                }
            }
        }
        self.registry.with(|s| {
            if let Some(l) = s.links.get_mut(&link.id()) {
                l.manager = manager.clone();
                l.host_id = Some(host_id);
            }
        });
        let name: Vec<u8> = self.host_name();
        match envelope::manager_reply(host_id, &name) {
            Ok(body) => {
                self.log(
                    link.conn(),
                    Line::new("ah_send")
                        .f("step", "manager_reply")
                        .f("bap", "0x07")
                        .f("id", msg.id())
                        .f("status", 200)
                        .f("size", body.len())
                        .f("host_id", host_id)
                        .f("host_hex", host_hex(host_id))
                        .f("host_name", String::from_utf8_lossy(&name).to_string()),
                );
                let out = OutMessage::ok(&msg.inbound.header, body.to_vec());
                let _ = link.respond(msg, vec![out]);
            }
            Err(e) => {
                self.log(
                    link.conn(),
                    Line::new("ah_send")
                        .f("step", "manager_reply")
                        .f("sent", false)
                        .f("reason", e.to_string()),
                );
                let _ = link.respond(msg, Vec::new());
            }
        }
    }

    fn host_name(&self) -> Vec<u8> {
        let n = self
            .settings
            .get("ah_host_name")
            .and_then(J::as_str)
            .unwrap_or("destiny_re_local_host");
        n.bytes().take(127).collect()
    }

    /// pvp_rotation_x360 at the 0x06 (X6b, [`crate::pvp::PvpRotation::launch_map`]): the instance whose draw the launch may take is
    /// the link's current one (a relaunch from inside), else the live instance of the row the placement would admit it to (any map;
    /// a full or empty one skipped; SHARE_FILTER / the fireteam rule where the placement applies them). None = the row is not rotated.
    fn pvp_launch_map(&self, launch: &Launch, row: i32) -> Option<String> {
        if !crate::pvp::PvpRotation::rotates(&self.settings, &self.content.variants, row) {
            return None;
        }
        let current = self
            .registry
            .with(|s| s.links.get(&launch.link).and_then(|l| l.instance));
        let mode = shared_mode(&self.settings).unwrap_or("activity");
        let filtered = mode == "fireteam" && (self.share.is_some() || self.fireteam_filter);
        let split = mode == "activity"
            && self
                .stranger_rows
                .as_ref()
                .is_some_and(|r| !r.contains(&row));
        let account = self.launch_account(launch);
        let rules = (filtered || split).then(|| self.rules(now_s()));
        let probe = || {
            self.registry.with(|s| {
                let mut ids: Vec<(u8, u64)> = s
                    .instances
                    .iter()
                    .filter_map(|(id, e)| match &e.key {
                        InstKey::Activity {
                            index, variant, n, ..
                        } if *index == row && *variant == launch.variant => Some((*n, *id)),
                        _ => None,
                    })
                    .collect();
                ids.sort_unstable();
                ids.into_iter().map(|(_, id)| id).find(|id| {
                    let Some(e) = s.instances.get(id) else {
                        return false;
                    };
                    let size = e.members.len() + e.pending.len();
                    if size == 0 || size >= MAX_MEMBERS {
                        return false;
                    }
                    if filtered {
                        if let Some(p) = &self.share {
                            return p.may_join(launch, &Self::summary(s, e));
                        }
                    }
                    if let Some(r) = &rules {
                        let members: Vec<i64> = e
                            .members
                            .iter()
                            .filter_map(|l| s.links.get(l).and_then(|x| x.account))
                            .collect();
                        return r.share_ok(account, &members);
                    }
                    true
                })
            })
        };
        let token = self.pvp.token();
        self.pvp.launch_map(
            &self.settings,
            &self.content.variants,
            launch.link.0,
            token,
            row,
            current,
            probe,
        )
    }

    /// The instance of a launch (activityhost.Engine._instance_for_launch with XeniaDestiny's wrappers: instance_fireteam_x360's
    /// PM-1 stranger split and BEACON_FT-12 unique host ids, fireteam_x360's SHARE_FILTER):
    /// - "activity" (ah_shared_instance true) on a row outside ah_stranger_share_rows: a live instance of the row only when a member
    ///   there (or a launch into it) is in this console's fireteam, else the next free key (activity, row, n);
    /// - "activity" otherwise / "scenario": THE live instance of the key;
    /// - "fireteam": a live one SHARE_FILTER lets it into, else the next free key.
    ///
    /// Rust only (V2-8): every mode goes past a full instance (19 consoles) to the next key. -> the placement.
    fn instance_for_launch(
        &self,
        launch: &Launch,
        manager: Option<Manager>,
        host_id: u64,
    ) -> Result<Placed, String> {
        let mode = shared_mode(&self.settings).unwrap_or("activity");
        let index = launch.activity_index;
        let key0 = if mode == "scenario" {
            let rotated = launch.pvp_map.as_deref().and_then(|m| {
                self.pvp
                    .rotated_entry(&self.content.variants, index.unwrap_or(-1), m)
            });
            let ch = self
                .content
                .choose_with(&self.settings, index, rotated.as_ref());
            let cfg = compose(&self.settings, Some(&ch));
            InstKey::Scenario {
                name: self.content.told(&cfg, index.unwrap_or(-1)).info.name,
                n: 0,
            }
        } else {
            InstKey::Activity {
                index: index.unwrap_or(-1),
                variant: launch.variant.clone(),
                map: launch.pvp_map.clone(),
                n: 0,
            }
        };
        if mode == "activity" {
            if let (Some(rows), Some(i)) = (&self.stranger_rows, index) {
                if !rows.contains(&i) {
                    if let Some(p) = self.stranger_split(launch, &key0, manager.clone(), host_id)? {
                        return Ok(p);
                    }
                }
            }
        }
        let filtered = mode == "fireteam" && (self.share.is_some() || self.fireteam_filter);
        let keys: Vec<InstKey> = (0..64).map(|n| key0.with_n(n)).collect();
        let account = self.launch_account(launch);
        let found = self.registry.with(|s| {
            let mut free = None;
            for k in &keys {
                let Some(e) = s
                    .by_key
                    .get(k)
                    .and_then(|id| s.instances.get(id).map(|e| (*id, e)))
                else {
                    free = free.or(Some(k.clone()));
                    continue;
                };
                let (id, e) = e;
                if e.members.len() + e.pending.len() >= MAX_MEMBERS {
                    continue;
                }
                let ok = !filtered
                    || match &self.share {
                        Some(p) => p.may_join(launch, &Self::summary(s, e)),
                        None => {
                            let members: Vec<i64> = e
                                .members
                                .iter()
                                .filter_map(|l| s.links.get(l).and_then(|x| x.account))
                                .collect();
                            self.rules(now_s()).share_ok(account, &members)
                        }
                    };
                if ok {
                    return Ok((id, e.host_id, e.members.len(), k.clone()));
                }
                if !filtered {
                    // "activity" / "scenario": one instance per key; only a full one sends a launch on (V2-8)
                    continue;
                }
            }
            Err(free.unwrap_or_else(|| keys[0].clone()))
        });
        match found {
            Ok((id, h, n, key)) => {
                self.registry.with(|s| {
                    if let Some(e) = s.instances.get_mut(&id) {
                        e.pending.insert(launch.link);
                        if e.manager.is_none() {
                            e.manager = manager;
                        }
                    }
                });
                Ok(Placed {
                    inst: id,
                    host_id: h,
                    created: false,
                    key,
                    members: n,
                })
            }
            Err(key) => {
                let host_id = self.unique_host(host_id, &key);
                let id = self.create_instance(key.clone(), host_id, manager, Some(launch.link))?;
                Ok(Placed {
                    inst: id,
                    host_id,
                    created: true,
                    key,
                    members: 0,
                })
            }
        }
    }

    fn summary(s: &HostState, e: &InstEntry) -> InstanceSummary {
        InstanceSummary {
            host_id: e.host_id,
            key: e.key.clone(),
            members: e
                .members
                .iter()
                .map(|l| MemberSummary {
                    link: *l,
                    xuid: s.links.get(l).and_then(|x| x.player().map(Arc::from)),
                    account_id: s.links.get(l).and_then(|x| x.account),
                })
                .collect(),
        }
    }

    fn rules(&self, now: f64) -> Rules<'_> {
        Rules {
            src: self.fireteams.as_ref(),
            cfg: &self.ft,
            now,
        }
    }

    /// gamestate.STORE.peek(the gateway XUID's 36-byte platform id): the launching console's account, if it logged in here.
    fn launch_account(&self, launch: &Launch) -> Option<i64> {
        let x = launch.xuid.as_ref()?;
        let pid = xuid_platform_id(x, 36)?;
        self.accounts.as_ref()?.account_id(&pid)
    }

    /// PM-1 `_launch_view`: the account, character and machine the launching console is (the gateway's account wins over the
    /// request's), or None when its account is unknown.
    fn launch_view(&self, launch: &Launch) -> Option<Party> {
        let mut machine = Some(launch.machine).filter(|m| m.iter().any(|b| *b != 0));
        let mut ident: Option<&[u8; 0x28]> = None;
        for m in &launch.members {
            if ident.is_none() || machine.is_some_and(|x| m[..8] == x) {
                ident = Some(m);
                if machine.is_none_or(|x| m[..8] == x) {
                    break;
                }
            }
        }
        if machine.is_none() {
            if let Some(i) = ident {
                let mut x = [0u8; 8];
                x.copy_from_slice(&i[..8]);
                machine = Some(x);
            }
        }
        let mut account = None;
        let xuid = launch.xuid.as_ref().filter(|x| !x.is_empty());
        if let Some(x) = xuid {
            account = xuid_platform_id(x, 36).and_then(|p| self.accounts.as_ref()?.account_id(&p));
        }
        let mut character = None;
        if let Some(i) = ident {
            let aid = i64::from_be_bytes(i[0x10..0x18].try_into().ok()?);
            let cid = i64::from_be_bytes(i[0x18..0x20].try_into().ok()?);
            character = Some(cid);
            if account.is_none() && xuid.is_none() {
                account = self
                    .accounts
                    .as_ref()
                    .and_then(|b| b.owner(aid))
                    .map(|_| aid);
            } else if account.is_some_and(|a| a != aid) {
                character = None;
            }
        }
        Some(Party {
            account_id: account?,
            character_id: character,
            machine,
        })
    }

    /// The fireteam rules' view of every live member (instance_fireteam_x360 `_live_links`).
    /// R1-5: may a join that names live instance `inst` by host id (`session`) be placed there? The Python placed any join by its
    /// host id; here only: the link's own 0x06 named that host id, the instance's row is shared with strangers (PM-1's stranger rows,
    /// or every row without PM-1), a reservation holds the joiner's machine (drop_rejoin, the broker), a member's or the creator's
    /// 0x06 listed the joiner's machine (the fireteam's own session), or the joiner's fireteam leader is the leader of a member.
    fn join_by_host(
        &self,
        s: &HostState,
        inst: u64,
        session: u64,
        own_host: Option<u64>,
        account: i64,
        machine: &[u8; 8],
    ) -> Result<&'static str, &'static str> {
        if own_host == Some(session) {
            return Ok("own launch");
        }
        let Some(e) = s.instances.get(&inst) else {
            return Err("no instance");
        };
        let row = e.manager.as_ref().and_then(|m| m.activity_index);
        match (&self.stranger_rows, row) {
            (None, _) => return Ok("shared rows"),
            (Some(rows), Some(r)) if rows.contains(&r) => return Ok("stranger row"),
            _ => {}
        }
        if e.reservations.iter().any(|(_, m, _)| m == machine) {
            return Ok("reservation");
        }
        let listed = |m: &Option<Manager>| {
            m.as_ref()
                .is_some_and(|m| m.members.iter().any(|x| x[..8] == machine[..]))
        };
        if listed(&e.manager)
            || e.members
                .iter()
                .chain(e.pending.iter())
                .any(|l| s.links.get(l).is_some_and(|x| listed(&x.manager)))
        {
            return Ok("launch member");
        }
        let live: Vec<Party> = Self::live_parties(s).into_iter().map(|(_, p)| p).collect();
        let r = self.rules(now_s());
        let lead = r.leader_of(account, &live);
        let same = e
            .members
            .iter()
            .filter_map(|l| s.links.get(l).and_then(|x| x.account))
            .any(|a| a == account || a == lead || r.leader_of(a, &live) == lead);
        if same {
            return Ok("fireteam");
        }
        Err("not this console's launch, fireteam, reservation or a shared row")
    }

    fn live_parties(s: &HostState) -> Vec<(u64, Party)> {
        let mut out = Vec::new();
        for (id, e) in &s.instances {
            for l in &e.members {
                if let Some(x) = s.links.get(l) {
                    if let Some(a) = x.account {
                        out.push((
                            *id,
                            Party {
                                account_id: a,
                                character_id: x.character,
                                machine: x.machine,
                            },
                        ));
                    }
                }
            }
        }
        out
    }

    /// PM-1 (instance_fireteam_x360 `_install_stranger_split`): Ok(None) = the default path decides (account unknown, no free key).
    fn stranger_split(
        &self,
        launch: &Launch,
        key0: &InstKey,
        manager: Option<Manager>,
        host_id: u64,
    ) -> Result<Option<Placed>, String> {
        let row = launch.activity_index.unwrap_or(-1);
        let Some(view) = self.launch_view(launch) else {
            self.log(
                &format!("t{}", launch.link.0),
                Line::new("fireteam_instance")
                    .f("what", "stranger_split")
                    .f("row", row)
                    .f("decided", "shared (account unknown)"),
            );
            return Ok(None);
        };
        let now = now_s();
        let rules = self.rules(now);
        let decided = self.registry.with(|s| {
            let parties = Self::live_parties(s);
            let mut live = vec![view.clone()];
            live.extend(
                parties
                    .iter()
                    .filter(|(_, p)| p.account_id != view.account_id)
                    .map(|(_, p)| p.clone()),
            );
            let mut seen: Vec<J> = Vec::new();
            let mut free: Option<InstKey> = None;
            let mut inst: Option<(u64, String)> = None;
            for n in 0..64u8 {
                let k = key0.with_n(n);
                let Some((id, e)) = s
                    .by_key
                    .get(&k)
                    .and_then(|id| s.instances.get(id).map(|e| (*id, e)))
                    .filter(|(_, e)| !e.members.is_empty() || !e.pending.is_empty())
                else {
                    free = free.or(Some(k));
                    continue;
                };
                let member_ids: Vec<J> = e
                    .members
                    .iter()
                    .map(|l| s.links.get(l).and_then(|x| x.account).map_or(J::Null, J::from))
                    .collect();
                let avoided = s
                    .avoid
                    .get(&view.account_id)
                    .and_then(|m| m.get(&k))
                    .is_some_and(|until| now < *until);
                if avoided {
                    seen.push(serde_json::json!({"key": k.to_json(), "members": member_ids, "share": null, "avoided": true}));
                    continue;
                }
                if e.members.len() + e.pending.len() >= MAX_MEMBERS {
                    // Rust only (V2-8): a full instance takes no 20th console
                    seen.push(serde_json::json!({"key": k.to_json(), "members": member_ids, "share": null, "full": true}));
                    continue;
                }
                let members: Vec<Party> = parties
                    .iter()
                    .filter(|(i, _)| *i == id)
                    .map(|(_, p)| p.clone())
                    .collect();
                let mut pending = Vec::new();
                let mut unknown = 0;
                for p in &e.pending {
                    match s.links.get(p).and_then(|x| x.launch.as_ref()) {
                        Some((v, t)) if now - t <= 120.0 => pending.push(v.clone()),
                        _ => unknown += 1,
                    }
                }
                let (ok, how) = rules.may_share(&view, &members, &pending, unknown, &live);
                seen.push(serde_json::json!({"key": k.to_json(), "members": member_ids, "share": how}));
                if ok {
                    inst = Some((id, how.unwrap_or_default().to_string()));
                    break;
                }
            }
            (inst, free, seen, rules.family7_note(view.account_id, &live))
        });
        let (inst, free, seen, family7) = decided;
        let how = seen
            .iter()
            .find_map(|x| x.get("share").and_then(J::as_str).map(str::to_string));
        let placed = match (inst, free) {
            (None, None) => {
                self.log(
                    &format!("t{}", launch.link.0),
                    Line::new("fireteam_instance")
                        .f("what", "stranger_split")
                        .f("row", row)
                        .f("decided", "shared (no free key)")
                        .f("seen", J::Array(seen)),
                );
                return Ok(None);
            }
            (Some((id, _)), _) => {
                let r = self.registry.with(|s| {
                    let e = s.instances.get_mut(&id)?;
                    e.pending.insert(launch.link);
                    if e.manager.is_none() {
                        e.manager = manager.clone();
                    }
                    Some((e.host_id, e.members.len(), e.key.clone()))
                });
                let Some((h, n, key)) = r else {
                    return Err("the instance ended".into());
                };
                Placed {
                    inst: id,
                    host_id: h,
                    created: false,
                    key,
                    members: n,
                }
            }
            (None, Some(key)) => {
                let host_id = self.unique_host(host_id, &key);
                let id = self.create_instance(key.clone(), host_id, manager, Some(launch.link))?;
                Placed {
                    inst: id,
                    host_id,
                    created: true,
                    key,
                    members: 0,
                }
            }
        };
        self.registry.with(|s| {
            if let Some(l) = s.links.get_mut(&launch.link) {
                l.launch = Some((view.clone(), now));
            }
            // ST-8: the split's placement into a LIVE instance (SHARED_JOINS)
            if !placed.created && placed.members > 0 {
                s.ghosts.placed(
                    launch.link,
                    crate::ghost::SharedJoin {
                        t: now,
                        key: placed.key.clone(),
                        account: view.account_id,
                        how: how.clone(),
                    },
                );
            }
        });
        if !seen.is_empty() || placed.key != *key0 {
            self.log(
                &format!("t{}", launch.link.0),
                Line::new("fireteam_instance")
                    .f("what", "stranger_split")
                    .f("row", row)
                    .f("account_id", view.account_id)
                    .f("key", placed.key.to_json())
                    .f("created", placed.created)
                    .f("seen", J::Array(seen))
                    .f("how", how.map_or(J::Null, J::from))
                    .f("family7", family7.unwrap_or(J::Null)),
            );
        }
        Ok(Some(placed))
    }

    /// BEACON_FT-12 `_make_unique_host`: a new instance whose host id another live instance holds gets a derived one.
    fn unique_host(&self, host_id: u64, key: &InstKey) -> u64 {
        if !(self.ft.installed && self.ft.unique_host_ids) {
            return host_id;
        }
        let taken: BTreeSet<u64> = self.registry.with(|s| {
            s.instances
                .values()
                .filter(|e| !e.members.is_empty() || !e.pending.is_empty())
                .map(|e| e.host_id)
                .collect()
        });
        if !taken.contains(&host_id) {
            return host_id;
        }
        let mut id = host_id;
        let mut n = 0;
        let repr = key.py_repr();
        while taken.contains(&id) && n < 64 {
            n += 1;
            id = derived_host_id(host_id, &repr, n);
        }
        self.log(
            &format!("host:{host_id:x}"),
            Line::new("fireteam_instance")
                .f("what", "unique_host")
                .f("old", host_hex(host_id))
                .f("new", host_hex(id))
                .f("key", key.to_json()),
        );
        id
    }

    /// Makes an instance: the scenario of its launch, its config, its features, its actor (placed off the I/O runtime).
    fn create_instance(
        &self,
        key: InstKey,
        host_id: u64,
        manager: Option<Manager>,
        pending: Option<LinkId>,
    ) -> Result<u64, String> {
        let index = manager.as_ref().and_then(|m| m.activity_index);
        // pvp_rotation_x360 (X6b): an instance of a rotated row serves the map of its key (`_cfg`'s rotated variants entry)
        let rotated = match &key {
            InstKey::Activity { map: Some(m), .. } => {
                self.pvp
                    .rotated_entry(&self.content.variants, index.unwrap_or(-1), m)
            }
            _ => None,
        };
        // WALL-B: a Wall key serves wall_x360's variant entry (boss_variant when every entering console held the overlay)
        let wall_var = match (&key, &self.beacons) {
            (
                InstKey::Activity {
                    variant: Some(v), ..
                },
                Some(b),
            ) => b
                .wall
                .as_ref()
                .filter(|(c, _)| c.get("area").and_then(J::as_str) == Some(v.as_str()))
                .map(|(c, _)| {
                    let boss = pending
                        .and_then(|l| {
                            b.wall_boss
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .remove(&l)
                        })
                        .unwrap_or(false);
                    frontier_features::wall::variant_of(c, boss)
                }),
            _ => None,
        };
        let choice: Choice = self.content.choose_with(
            &self.settings,
            index,
            rotated.as_ref().or(wall_var.as_ref()),
        );
        let cfg = compose(&self.settings, Some(&choice));
        let mut told = self.content.told(&cfg, index.unwrap_or(-1));
        let area_start = match (&self.area, pending) {
            (Some(a), Some(l)) => a.book.take_start(l),
            _ => None,
        };
        if let Some((handle, zone)) = area_start {
            told.info.start_bubble = handle as i32;
            if zone.is_some() {
                told.info.start_zone = zone;
            }
        }
        if let (Some(r), Some(l)) = (&self.raid, pending) {
            if let Some((handle, zone)) = r.book.take_start(l) {
                // the raid's return (Patrol the Moon at the Hellmouth): ah_start_bubble / ah_start_zone for this instance
                told.info.start_bubble = handle as i32;
                if zone.is_some() {
                    told.info.start_zone = zone;
                }
            }
        }
        // a pattern or a list of candidates (cosmo_objects patrol_bubbles, the Wall's boss variant): activityhost._resolve_files
        let pattern = crate::content::sensor_candidates(cfg.get("ah_sensors_file"));
        // whether the scenario has dumps is known once they are read (in the actor); a pattern is enough to try snapshots
        let has_dumps = !pattern.is_empty();
        let closed = closed_bubbles(&cfg, &told.info.name);
        let icfg: InstanceConfig = instance_config(&cfg, has_dumps, closed);
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let info = InstanceInfo {
            host_id,
            scenario: told.info.clone(),
            wall_offset_ms: wall,
        };
        let instance = frontier_instance::Instance::new(icfg, info, 0);
        let section = section_key(&told.info, &choice, index);
        let settings = Arc::new(cfg.clone());
        let features = self.features.clone().map(|f| {
            (
                f,
                FeatureLaunch {
                    scenario: section.clone(),
                    activity_index: index.unwrap_or(-1),
                    host_id,
                    seed: host_id,
                    settings: settings.clone(),
                    dumps_pattern: pattern.clone(),
                    scenario_dir: choice.dir.clone(),
                },
            )
        });
        let ctx = AdapterCtx {
            schema: self.schema,
            dumps: Arc::new(ScenarioDumps::default()),
            scenario: told.info.clone(),
            host_id,
            host_name: self.host_name(),
            max_log_value: cfg
                .get("ah_max_log_value")
                .and_then(int_of)
                .unwrap_or(4096)
                .max(0) as usize,
            log_hex: self.log_hex,
            scenario_how: (choice.how != How::Off).then_some(choice.how.name()),
            shared: shared_mode(&cfg).is_some(),
            settings: self
                .activity_settings
                .entries(index.unwrap_or(-1), &told.info.name),
        };
        if !ctx.settings.is_empty() {
            self.log(
                &format!("host:{host_id:x}"),
                Line::new("activity_settings")
                    .f("activity_index", index.unwrap_or(-1))
                    .f("scenario", told.info.name.clone())
                    .f("count", ctx.settings.len()),
            );
        }
        let conn = format!("host:{host_id:x}");
        let scenario_line = (
            (choice.how != How::Off).then_some(choice.how.name()),
            section.clone(),
        );
        if choice.how != How::Off {
            self.log(
                &conn,
                Line::new("ah_scenario")
                    .f("activity_index", index.map_or(J::Null, J::from))
                    .f("how", choice.how.name())
                    .f("scenario", section)
                    .f(
                        "directory",
                        choice
                            .dir
                            .as_ref()
                            .map_or(J::Null, |d| J::from(d.display().to_string())),
                    )
                    .f("start_bubble", told.info.start_bubble)
                    .f(
                        "activity_checksum",
                        format!("0x{:08X}", told.info.activity_checksum),
                    )
                    .f("checksum_source", told.checksum_source.clone())
                    .f("fallback", choice.fallback)
                    .opt(
                        "others",
                        (!choice.others.is_empty()).then(|| choice.others.clone()),
                    )
                    .opt("problem", told.problem.clone())
                    .opt("hint", choice.hint.clone()),
            );
        }
        let id = self.registry.with(|s| {
            s.next_id += 1;
            s.next_id
        });
        let spec = InstanceSpec {
            peer_feed: self.peer_feed.get().cloned(),
            track_holders: self.settings.get("xdr_netops").is_some_and(J::is_object)
                && handler_listed(&self.settings, "netops_x360.py"),
            gate: Some(self.gate.clone()),
            id,
            instance,
            ctx,
            dumps_pattern: pattern,
            content: self.content.clone(),
            features,
        };
        let actor = InstanceActor::new(
            spec,
            self.sink.clone(),
            self.bus.clone(),
            self.registry.clone(),
        );
        let (addr, _exit) = spawn(
            actor,
            MailboxOpts::new(format!("instance-{host_id:x}"), self.mailbox)
                .placed(self.placement.clone()),
        );
        self.registry.with(|s| {
            s.instances.insert(
                id,
                InstEntry {
                    key: key.clone(),
                    host_id,
                    addr,
                    pending: pending.into_iter().collect(),
                    members: BTreeSet::new(),
                    manager,
                    created: now_s(),
                    reserved: 0,
                    reservations: Vec::new(),
                    bubbles: HashMap::new(),
                    scenario: scenario_line,
                    scenario_name: told.info.name.clone(),
                },
            );
            s.by_key.insert(key, id);
            s.by_host.insert(host_id, id);
        });
        Ok(id)
    }

    /// BAP 0x08 (activityhost.Engine.on_notification): the join here, everything else to the link's instance.
    fn on_notification(&self, link: &Arc<dyn HostLink>, msg: &BapMessage) {
        let id = link.id();
        let (route, stopped) = self.registry.with(|s| {
            let l = s.links.get(&id);
            let stopped = l.and_then(|l| l.stopped.clone());
            let route = l
                .and_then(|l| l.instance)
                .and_then(|i| s.instances.get(&i))
                .map(|e| e.addr.clone());
            (route, stopped)
        });
        let kind = envelope::parse_client_notification(msg.payload())
            .map(|n| n.kind)
            .ok();
        if kind == Some(kinds::kind::JOIN_REQUEST) && route.is_none() && stopped.is_none() {
            self.on_join(link, msg);
            return;
        }
        match route {
            Some(addr) if stopped.is_none() => {
                let m = InstMsg::Client {
                    link: id,
                    id: msg.id(),
                    payload: msg.payload().to_vec(),
                };
                match addr.try_send(m) {
                    Ok(()) => {}
                    Err(SendError::Full(_)) => {
                        // bounded: an instance this far behind cannot serve the link any more; the console reconnects
                        self.log(
                            link.conn(),
                            Line::new("ah_instance")
                                .f("change", "link_dropped")
                                .f("reason", "instance mailbox full"),
                        );
                        link.close("activity instance mailbox full");
                    }
                    Err(SendError::Closed(_)) => {}
                }
            }
            _ => {
                // not a member (no join yet, refused, superseded): logged, not answered (the Python's stopped / pre-join path)
                let mut line = Line::new("ah_client")
                    .f("id", msg.id())
                    .opt("kind", kind)
                    .f("size", msg.payload().len());
                if let Some(r) = stopped {
                    line = line.f("ignored", r);
                }
                self.log(link.conn(), line);
            }
        }
    }

    /// kind 3 join_request (activityhost._on_join + _supersede_rejoin + _attach).
    fn on_join(&self, link: &Arc<dyn HostLink>, msg: &BapMessage) {
        let id = link.id();
        let Ok(n) = envelope::parse_client_notification(msg.payload()) else {
            return;
        };
        let body = n.body.to_vec();
        let decoded =
            ahc::decode_client(self.schema, kinds::kind::JOIN_REQUEST, &body).and_then(|b| {
                let j = ahc::join_request(&b)?;
                Ok((b, j))
            });
        let (b, j) = match decoded {
            Ok(x) => x,
            Err(e) => {
                self.log(
                    link.conn(),
                    Line::new("ah_client")
                        .f("id", msg.id())
                        .f("kind", 3)
                        .f("undecodable", e.to_string()),
                );
                self.log(
                    link.conn(),
                    Line::new("ah_send")
                        .f("step", "join_result")
                        .f("sent", false)
                        .f("reason", "join_request not decodable, cannot echo it"),
                );
                return;
            }
        };
        let mut client_line = Line::new("ah_client")
            .f("id", msg.id())
            .f("kind", 3)
            .f("kind_name", "join_request")
            .f("word", n.word.map_or(J::Null, J::from))
            .f("size", body.len())
            .f("count", 1)
            .f("definition", "0x80800E98")
            .f("value", frontier_ah::logform::log_json(&b.value));
        if self.log_hex {
            client_line = client_line.f("body_hex", hex(&body));
        }
        self.log(link.conn(), client_line);
        let identity = j.identity;
        let account_id = identity.account_id();
        let character_id = identity.character_id();
        // SECURITY_AUDIT B2: the gateway signed this link in as one player; a join naming another account (or a character it
        // does not own) is refused and the link stopped
        if let (Some(xuid), Some(book)) = (link.xuid(), self.accounts.as_ref()) {
            let owner = book.owner(account_id);
            let ok = owner.as_ref().is_some_and(|o| {
                xuid_platform_id(&xuid, o.platform_id.len()).as_deref() == Some(&o.platform_id[..])
                    && o.characters.contains(&character_id)
            });
            if !ok {
                let reason = "identity: the join names another player";
                self.registry.with(|s| {
                    if let Some(l) = s.links.get_mut(&id) {
                        l.stopped = Some(reason.into());
                    }
                });
                self.log(
                    link.conn(),
                    Line::new("ah_join_refused")
                        .f("account_id", account_id)
                        .f("character_id", character_id)
                        .f("bound_xuid", xuid.to_string())
                        .f("account_known", owner.is_some())
                        .f("reason", reason),
                );
                return;
            }
        }
        let session = j.session;
        let (pending, own_host, manager) = self.registry.with(|s| {
            let l = s.links.get(&id);
            (
                l.and_then(|l| l.pending),
                l.and_then(|l| l.host_id),
                l.and_then(|l| l.manager.clone()),
            )
        });
        let mut machine = [0u8; 8];
        machine.copy_from_slice(&identity.0[..8]);
        let host_id = own_host.unwrap_or_else(|| {
            if session != 0 {
                session
            } else {
                host_id_for(&self.settings, &machine)
            }
        });
        let session_id = if session != 0 { session } else { host_id };
        self.log(
            link.conn(),
            Line::new("ah_join")
                .f("nonce", j.nonce)
                .f("host_id_in_request", host_hex(session))
                .f("host_id_matches", session == host_id)
                .f("machine", hex(&machine))
                .f("identity", hex(&identity.0))
                .f("account_id", account_id)
                .f("character_id", character_id)
                .f("session_id", host_hex(session_id)),
        );
        // DC1 ah_supersede_rejoin: the account's old member (another link) leaves first, before this link is placed
        let supersede = truthy(self.settings.get("ah_supersede_rejoin"));
        let old = if supersede {
            self.registry.with(|s| {
                let old = s
                    .accounts
                    .get(&account_id)
                    .copied()
                    .filter(|(_, l)| *l != id);
                if let Some((inst, l)) = old {
                    if let Some(ls) = s.links.get_mut(&l) {
                        ls.stopped = Some("superseded by a rejoin".into());
                        ls.instance = None;
                    }
                    if let Some(e) = s.instances.get_mut(&inst) {
                        e.members.remove(&l);
                    }
                    s.accounts.remove(&account_id);
                    return s
                        .instances
                        .get(&inst)
                        .map(|e| (e.addr.clone(), l, e.host_id));
                }
                None
            })
        } else {
            None
        };
        if let Some((addr, old_link, old_host)) = old {
            let _ = addr.try_send(InstMsg::Superseded { link: old_link });
            self.log(
                link.conn(),
                Line::new("ah_supersede")
                    .f("account_id", account_id)
                    .f("old_link", old_link.0)
                    .f("host_id", host_hex(old_host))
                    .f("hint", "DC1: the account joined again while its old member was still there; the old one left first"),
            );
        }
        // the instance: the one of its 0x06, else the live one its host id names, else one for this launch (or its own, solo)
        let shared = shared_mode(&self.settings).is_some();
        let target: Result<u64, String> = if shared {
            let by = self.registry.with(|s| {
                pending.filter(|p| s.instances.contains_key(p)).or_else(|| {
                    let i = s.by_host.get(&session).copied().filter(|i| s.instances.contains_key(i))?;
                    // R1-5 (notes/REVIEW_R1.md): a join names a live instance by host id only when it may be there
                    match self.join_by_host(s, i, session, own_host, account_id, &machine) {
                        Ok(_) => Some(i),
                        Err(why) => {
                            self.log(
                                link.conn(),
                                Line::new("ah_join_host_refused")
                                    .f("host_id", host_hex(session))
                                    .f("account_id", account_id)
                                    .f("why", why)
                                    .f("hint", "R1-5: a join may name only its own launch's instance, its fireteam's, a reservation for it or a shared (stranger) row; it takes its own launch's instead"),
                            );
                            None
                        }
                    }
                })
            });
            match by {
                Some(i) => Ok(i),
                None => {
                    // an instance that ended, named by host id (the follower of a fireteam whose host left): made again with its
                    // launch, so the follower gets that activity and scenario (ah_follow_instance_activity)
                    let gone = if manager.is_none() && session != 0 {
                        self.registry.with(|s| {
                            s.ended
                                .get(&session)
                                .cloned()
                                .filter(|(k, _)| !s.by_key.contains_key(k))
                        })
                    } else {
                        None
                    };
                    match gone {
                        Some((key, m)) => self.create_instance(key, session, m, None),
                        None => {
                            let launch = Launch {
                                link: id,
                                xuid: link.xuid(),
                                machine,
                                activity_index: manager.as_ref().and_then(|m| m.activity_index),
                                members: manager
                                    .as_ref()
                                    .map(|m| m.members.clone())
                                    .unwrap_or_default(),
                                variant: None,
                                pvp_map: None,
                            };
                            self.instance_for_launch(&launch, manager.clone(), host_id)
                                .map(|r| r.inst)
                        }
                    }
                }
            }
        } else {
            self.create_instance(InstKey::Solo(id), host_id, manager.clone(), None)
        };
        let inst = match target {
            Ok(i) => i,
            Err(e) => {
                self.log(
                    link.conn(),
                    Line::new("ah_instance")
                        .f("change", "refused")
                        .f("reason", e),
                );
                return;
            }
        };
        // Y1 (L1-7 / L1-11): with no SRX1 identity (lanes) the host link's player is the joined account's XUID, as the Python's
        // notice_x360.player_for_engine (the beacons' caps / where / prompt, the leave listeners, netops, presence)
        let account_xuid: Option<Arc<str>> = link
            .xuid()
            .is_none()
            .then(|| self.accounts.as_ref()?.owner(account_id))
            .flatten()
            .map(|o| Arc::from(o.xuid.to_uppercase()));
        let routed = self.registry.with(|s| {
            let e = s.instances.get_mut(&inst)?;
            if !e.members.contains(&id) && e.members.len() >= MAX_MEMBERS {
                return None;
            }
            e.pending.remove(&id);
            e.members.insert(id);
            let addr = e.addr.clone();
            let ihost = e.host_id;
            if let Some(l) = s.links.get_mut(&id) {
                l.instance = Some(inst);
                l.pending = None;
                l.account = Some(account_id);
                l.account_xuid = account_xuid.clone();
                l.character = Some(character_id);
                l.machine = Some(machine);
                l.identity = Some(identity.0);
                l.host_id = Some(ihost);
            }
            s.accounts.insert(account_id, (inst, id));
            // X9: a join with no 0x06 of its own into an instance with a launch = the fireteam follower (activityhost._join's
            // ah_scenario followed=True line; coop_x360's "every guest followed the host's scenario" reads it)
            let followed = match (&manager, &e.manager) {
                (None, Some(m)) => Some((m.activity_index, e.scenario.clone())),
                _ => None,
            };
            Some((addr, ihost, followed))
        });
        let Some((addr, ihost, followed)) = routed else {
            self.log(
                link.conn(),
                Line::new("ah_instance")
                    .f("change", "refused")
                    .f("reason", "the instance is full (19 members)"),
            );
            return;
        };
        if let Some((activity_index, (how, scenario))) = followed {
            self.log(
                link.conn(),
                Line::new("ah_scenario")
                    .f("activity_index", activity_index.map_or(J::Null, J::from))
                    .f("how", how.map_or(J::Null, J::from))
                    .f("scenario", scenario)
                    .f("followed", true)
                    .f("host_id", host_hex(ihost))
                    .f("hint", "joined the instance by its host id without a 0x06 (a fireteam follower): the instance's activity and scenario"),
            );
        }
        let req = JoinRequest {
            link: id,
            identity: JoinIdentity::from_image(&identity.0),
            session,
        };
        let session_id = if session != 0 { session } else { ihost };
        let m = InstMsg::Join {
            link: link.clone(),
            body,
            req,
            session: session_id,
            activity_index: manager.as_ref().and_then(|m| m.activity_index),
        };
        if addr.try_send(m).is_err() {
            self.log(
                link.conn(),
                Line::new("ah_instance")
                    .f("change", "refused")
                    .f("reason", "instance mailbox full or gone"),
            );
            self.registry.member_gone(inst, id, false);
        }
    }

    /// An admin / control command for the instance a host id names (sandbox_ctl, time, kick).
    pub fn command(&self, host_id: u64, c: frontier_instance::Command) -> bool {
        let Some(c) = self.route_chain_end(host_id, c) else {
            return true;
        };
        let addr = self.registry.with(|s| {
            s.by_host
                .get(&host_id)
                .and_then(|i| s.instances.get(i))
                .map(|e| e.addr.clone())
        });
        addr.is_some_and(|a| a.try_send(InstMsg::Command(c)).is_ok())
    }
}

impl HostService {
    /// The WorldServer's `chain_end` [seconds, activity, character] (the host-link part of a chain, worldserver `_chain` ->
    /// control.queue_host): the Python ran it on that character's own link, so
    /// * a character that is not a live member of the instance gets nothing here (the Rust world names its last instance; the
    ///   script's chain_end would otherwise end the activity for the instance's first member and every other: RAID-CH1's stale end);
    /// * a chain of instance_fireteam / the beacons (its serial noted from the ContentEvent::Chain, or a 4th arg) goes to the
    ///   instance's BeaconFeature as "fireteam_chain_end" [seconds, activity, character, parent] (BEACON_FT-9 private end, ENTER-1).
    ///
    /// -> None when the command is answered here (not sent).
    fn route_chain_end(
        &self,
        host_id: u64,
        c: frontier_instance::Command,
    ) -> Option<frontier_instance::Command> {
        let frontier_instance::Command::Feature { name, args } = &c else {
            return Some(c);
        };
        if name != "chain_end" {
            return Some(c);
        }
        let (Some(row), Some(cid)) = (
            args.get(1).and_then(|a| a.trim().parse::<i64>().ok()),
            args.get(2).and_then(|a| a.trim().parse::<i64>().ok()),
        ) else {
            return Some(c);
        };
        let Some(members) = self.registry.members_of_host(host_id) else {
            return Some(c);
        };
        let parent = args
            .get(3)
            .cloned()
            .or_else(|| self.registry.take_chain(cid, row));
        if !members.iter().any(|m| m.character_id == Some(cid)) {
            self.sink.line(
                "host",
                Line::new("fireteam_instance")
                    .f("what", "stale_end")
                    .f("character_id", cid)
                    .f("activity", row)
                    .f("host_id", crate::adapter::host_hex(host_id))
                    .f("parent", parent.map_or(J::Null, J::from))
                    .f("hint", "the chain's character is no member of this instance: its Lifetime 8 is not sent (the Python ran a chain_end on the character's own link only)"),
            );
            return None;
        }
        let fleet = self.beacons.as_ref().is_some_and(|b| b.enter1.is_some());
        match parent {
            Some(p) if fleet && crate::beacon::enter1::private_parent(&p) => {
                let mut a: Vec<String> = args.iter().take(3).cloned().collect();
                a.push(p);
                Some(frontier_instance::Command::Feature {
                    name: "fireteam_chain_end".into(),
                    args: a,
                })
            }
            _ => Some(c),
        }
    }
}

/// Where a launch was placed.
struct Placed {
    inst: u64,
    host_id: u64,
    created: bool,
    key: InstKey,
    members: usize,
}

pub(crate) fn now_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// sandbox.section_key's simple cases: the scenario name, "<name>@<index>" when an activity variant applies, or its "sandbox".
fn section_key(info: &ScenarioInfo, choice: &Choice, index: Option<i32>) -> String {
    match (&choice.variant, index) {
        (Some(v), _) if v.get("sandbox").and_then(J::as_str).is_some() => {
            v["sandbox"].as_str().unwrap_or_default().to_string()
        }
        (Some(_), Some(i)) => format!("{}@{i}", info.name),
        _ => info.name.clone(),
    }
}

/// cosmo_roam keep_out (`xdr_cosmo.closed_bubbles[<scenario>]`) for this scenario; none unless `xdr_cosmo.keep_out` is truthy
/// (cosmo_roam_x360 `_install_keep_out`: the closed list is read only under keep_out).
fn closed_bubbles(cfg: &Map<String, J>, scenario: &str) -> Vec<u8> {
    let cosmo = cfg.get("xdr_cosmo");
    if !truthy(cosmo.and_then(|c| c.get("keep_out"))) {
        return Vec::new();
    }
    cosmo
        .and_then(|c| c.get("closed_bubbles"))
        .and_then(|c| c.get(scenario))
        .and_then(J::as_array)
        .map(|a| {
            a.iter()
                .filter_map(int_of)
                .filter(|b| (0..64).contains(b))
                .map(|b| b as u8)
                .collect()
        })
        .unwrap_or_default()
}

/// frontier-shell's Service seam (LinkHandle = the server's link).
pub struct ShellService(pub Arc<HostService>);

impl Service for ShellService {
    fn name(&self) -> &str {
        "activity_host"
    }
    fn handle(&self, link: &LinkHandle, msg: BapMessage) {
        let l: Arc<dyn HostLink> = Arc::new(ShellLink(link.clone()));
        self.0.on_message(l, &msg);
    }
    fn link_closed(&self, link: &LinkHandle, _why: &str) {
        self.0.on_closed(frontier_instance::LinkId(link.id()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_id_is_the_pythons() {
        // activityhost._host_id: 0x03 << 56 | sha1(b"destiny_re activity host:" + seed)[:6]
        let id = host_id_for(&Map::new(), &[0; 8]);
        assert_eq!(id >> 56, 3);
        let mut m = Map::new();
        m.insert("ah_host_id".into(), J::from("0x1234"));
        assert_eq!(host_id_for(&m, &[0; 8]), 0x1234);
    }

    #[test]
    fn closed_bubbles_only_under_keep_out() {
        // L1b l1brb1: staging composes closed_bubbles with keep_out false -> the Python acks the transfer into bubble 10
        let cfg = |keep_out: J| {
            let mut m = Map::new();
            m.insert(
                "xdr_cosmo".into(),
                serde_json::json!({"keep_out": keep_out, "closed_bubbles": {"cosmo_patrols_1": [10, 17, 21]}}),
            );
            m
        };
        assert!(closed_bubbles(&cfg(J::Bool(false)), "cosmo_patrols_1").is_empty());
        assert!(closed_bubbles(&cfg(J::Null), "cosmo_patrols_1").is_empty());
        let mut absent = cfg(J::Null);
        absent["xdr_cosmo"]
            .as_object_mut()
            .unwrap()
            .remove("keep_out");
        assert!(closed_bubbles(&absent, "cosmo_patrols_1").is_empty());
        assert_eq!(
            closed_bubbles(&cfg(J::Bool(true)), "cosmo_patrols_1"),
            vec![10, 17, 21]
        );
        assert!(closed_bubbles(&cfg(J::Bool(true)), "moon_patrols_1").is_empty());
    }

    #[test]
    fn platform_id_of_a_xuid() {
        assert_eq!(
            xuid_platform_id("0009F10000000002", 12).unwrap(),
            vec![0, 9, 0xF1, 0, 0, 0, 0, 2, 0, 0, 0, 0]
        );
    }
}
