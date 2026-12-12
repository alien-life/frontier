//! The WorldServer as a frontier-shell service (BAP 0x0A WorldServer requests, 0x0C / 0x0E subscribes) and the
//! constructors frontier-server's main calls:
//!
//! ```ignore
//! let world = frontier_world::accounts(&ctx.settings, &ctx.log);      // loads the accounts file (ws_persist / ws_state_file)
//! let ctx = ctx.with_accounts(world.clone());                          // Arc<World>: frontier_shell::accounts::AccountLookup
//! let mounted = frontier_world::service(&ctx, bus.clone(), world);     // types [0x0A, 0x0C, 0x0E]
//! ```
//!
//! Routing: each message goes to its player's [`PlayerActor`] (key = the link's XUID, else the link id), spawned on the
//! first message on the logic runtime (ServiceCtx.logic, else the world's own two-thread runtime). The link's actor only
//! does a map lookup and a `try_send` (a full player mailbox closes that link, as a full link queue does).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use frontier_actor::{spawn, Addr, EventBus, MailboxOpts, Placement, Recipient, SendError};
use frontier_instance::WorldEvent;
use frontier_shell::accounts::{AccountLookup, AccountOwner};
use frontier_shell::log::Logger;
use frontier_shell::{fields, BapMessage, LinkHandle, Mounted, Service, ServiceCtx, Settings};
use serde_json::{Map, Value as Json};

use crate::actor::{AccountsWriter, PlayerActor, PlayerMsg, Shared};
use crate::feature::WorldFeature;
use crate::model::{AccountBook, AccountsRead};
use crate::rules::{Rules, World};
use crate::session::{BAP_SUB_REQ, BAP_UNSUB_REQ, BAP_WS_REQ};

/// The BAP message types the WorldServer takes.
pub const BAP_TYPES: [u16; 3] = [BAP_WS_REQ, BAP_SUB_REQ, BAP_UNSUB_REQ];
/// A player's mailbox.
pub const PLAYER_MAILBOX: usize = 1024;

impl AccountLookup for World {
    fn account_id(&self, platform_id: &[u8]) -> Option<i64> {
        self.book.peek(platform_id).map(|a| a.account_id as i64)
    }
    fn owner(&self, account_id: i64) -> Option<AccountOwner> {
        let a = self.book.by_id(account_id as u64)?;
        Some(AccountOwner {
            platform_id: a.platform_id.clone(),
            xuid: a.xuid(),
            characters: a.character_ids().into_iter().map(|i| i as i64).collect(),
        })
    }
}

/// The bap-gateway rule's settings (where every ws_* key lives).
fn bap_settings(s: &Settings) -> Map<String, Json> {
    s.bap().map().cloned().unwrap_or_default()
}

/// Where relative content paths resolve (items.resolve_path: destiny_re/): `ws_content_root` (a Rust-only key), else
/// $FRONTIER_CONTENT_ROOT, else ./destiny_re when it exists, else the working directory.
pub fn content_root(settings: &Map<String, Json>) -> PathBuf {
    if let Some(p) = settings.get("ws_content_root").and_then(Json::as_str) {
        return PathBuf::from(p);
    }
    if let Ok(p) = std::env::var("FRONTIER_CONTENT_ROOT") {
        return PathBuf::from(p);
    }
    let d = Path::new("destiny_re");
    if d.is_dir() {
        return d.to_path_buf();
    }
    PathBuf::from(".")
}

/// gamestate: the state file when ws_persist is on (ws_state_file, default server/state/accounts.json under destiny_re/;
/// a relative ws_state_file is taken from the working directory, as os.path.abspath does).
pub fn state_file(settings: &Map<String, Json>) -> Option<PathBuf> {
    let cfg = crate::config::WsConfig::from_settings(settings);
    if !cfg.flag("ws_persist") {
        return None;
    }
    Some(match cfg.str("ws_state_file").filter(|s| !s.is_empty()) {
        Some(p) => PathBuf::from(p),
        None => content_root(settings).join("server/state/accounts.json"),
    })
}

/// Loads the accounts (the book every service reads) once at start.
pub fn accounts(settings: &Settings, log: &Logger) -> Arc<World> {
    let s = bap_settings(settings);
    let book = match state_file(&s) {
        Some(path) => {
            let b = AccountBook::load(&path);
            log.write(
                "handler",
                fields![
                    ("note", "ws_state"),
                    ("file", path.display().to_string()),
                    ("accounts", b.info.accounts),
                    ("source", b.info.source.unwrap_or("none")),
                    ("load_error", b.info.load_error.clone()),
                    ("load_warning", b.info.load_warning.clone())
                ],
            );
            b
        }
        None => AccountBook::in_memory(),
    };
    Arc::new(World::new(book))
}

fn own_logic_runtime() -> Option<tokio::runtime::Handle> {
    static RT: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("world-logic")
            .enable_time()
            .build()
            .ok()
    })
    .as_ref()
    .map(|r| r.handle().clone())
}

struct RulesCache {
    settings: Arc<Settings>,
    rules: Arc<Rules>,
}

pub struct WorldService {
    shared: Arc<Shared>,
    settings_rx: tokio::sync::watch::Receiver<Arc<Settings>>,
    rules: Mutex<RulesCache>,
    players: Mutex<HashMap<String, Addr<PlayerActor>>>,
    /// account id -> player key (where an event for that account goes)
    by_account: Mutex<HashMap<u64, String>>,
    placement: Placement,
    log: Logger,
}

impl WorldService {
    fn key(link: &LinkHandle) -> String {
        match link.identity() {
            Some(x) => x.trim().to_ascii_uppercase(),
            None => format!("link:{}", link.id()),
        }
    }

    /// The rules for the newest settings (rebuilt only when the settings changed: a rules reload).
    fn rules(&self) -> Arc<Rules> {
        let current = self.settings_rx.borrow().clone();
        let mut c = self.rules.lock().unwrap_or_else(|p| p.into_inner());
        if !Arc::ptr_eq(&c.settings, &current) {
            let s = bap_settings(&current);
            self.configure_raid_first(&s);
            match Rules::new(&s, &content_root(&s)) {
                Ok(r) => c.rules = Arc::new(r),
                Err(e) => self
                    .log
                    .write("handler", fields![("note", "ws_unavailable"), ("error", e)]),
            }
            c.settings = current;
        }
        c.rules.clone()
    }

    /// X6: raid_first_x360 `install`: the configuration of these settings (the record path, what it owes) -> its log lines.
    fn configure_raid_first(&self, s: &Map<String, Json>) {
        let default = content_root(s).join("server/state/accounts.json");
        for l in self.shared.world.raid_first.configure(s, Some(&default)) {
            let mut f: frontier_shell::log::Fields =
                vec![("note".into(), Json::from(crate::raid_first::NOTE))];
            f.extend(l.into_iter().map(|(k, v)| (k.into(), v)));
            self.log.write("handler", f);
        }
        // nightfall_loot_x360 install (NF-LOOT): the same rule for its record
        for l in self
            .shared
            .world
            .nightfall_loot
            .configure(s, Some(&default))
        {
            let mut f: frontier_shell::log::Fields =
                vec![("note".into(), Json::from(crate::nightfall_loot::NOTE))];
            f.extend(l.into_iter().map(|(k, v)| (k.into(), v)));
            self.log.write("handler", f);
        }
    }

    fn spawn_player(&self, key: &str) -> Addr<PlayerActor> {
        let (addr, _exit) = spawn(
            PlayerActor::new(key.to_string(), self.shared.clone()),
            MailboxOpts::new(format!("player {key}"), PLAYER_MAILBOX)
                .placed(self.placement.clone()),
        );
        addr
    }

    /// Sends to the player's actor, spawning it (again) when it is not running.
    fn send(&self, key: &str, mut msg: PlayerMsg) -> Result<(), &'static str> {
        let mut players = self.players.lock().unwrap_or_else(|p| p.into_inner());
        for _ in 0..2 {
            let addr = match players.get(key) {
                Some(a) if !a.is_closed() => a.clone(),
                _ => {
                    let a = self.spawn_player(key);
                    players.insert(key.to_string(), a.clone());
                    a
                }
            };
            match addr.try_send(msg) {
                Ok(()) => return Ok(()),
                Err(SendError::Full(_)) => return Err("player mailbox full"),
                Err(SendError::Closed(m)) => {
                    players.remove(key);
                    msg = m;
                }
            }
        }
        Err("player actor gone")
    }

    /// pvp_match_x360 _char_class: "titan" | "hunter" | "warlock" of a known character, else null.
    fn class_name_of(&self, cid: u64) -> serde_json::Value {
        let book = &self.shared.world.book;
        let class = book
            .account_of_character(cid)
            .and_then(|a| book.by_id(a))
            .and_then(|a| a.character(cid).and_then(|c| c.get("class").cloned()));
        match class {
            Some(serde_json::Value::Number(n)) => match n.as_i64() {
                Some(0) => serde_json::json!("titan"),
                Some(1) => serde_json::json!("hunter"),
                Some(2) => serde_json::json!("warlock"),
                _ => serde_json::Value::Null,
            },
            Some(serde_json::Value::String(s))
                if ["titan", "hunter", "warlock"].contains(&s.as_str()) =>
            {
                serde_json::Value::String(s)
            }
            _ => serde_json::Value::Null,
        }
    }

    /// X2b: a Tick for the player actor holding this character.
    fn tick_character(&self, cid: u64, rules: &Arc<Rules>) {
        let Some(account) = self.shared.world.book.account_of_character(cid) else {
            return;
        };
        let key = self
            .by_account
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&account)
            .cloned();
        let key = key
            .or_else(|| self.shared.key_of(account))
            .or_else(|| self.shared.world.book.by_id(account).map(|a| a.xuid()));
        if let Some(key) = key {
            let players = self.players.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(a) = players.get(&key) {
                let _ = a.try_send(PlayerMsg::Tick {
                    character_id: cid,
                    rules: rules.clone(),
                });
            }
        }
    }

    /// The family-2 follow (`Shared::follow`) for the accounts of these characters, each once (no committing player to skip).
    fn follow_characters(&self, characters: &[i64], skip: Option<u64>) {
        let Some(follow) = self.shared.follow.get() else {
            return;
        };
        let mut accounts: Vec<u64> = characters
            .iter()
            .filter_map(|c| self.shared.world.book.account_of_character(*c as u64))
            .collect();
        accounts.sort_unstable();
        accounts.dedup();
        accounts.retain(|a| Some(*a) != skip);
        for a in accounts {
            follow(a, "");
        }
    }

    /// Where events for an account go (filled when its link logs in: the account's XUID is the player key on prod).
    fn route_event(&self, event: WorldEvent) {
        // Y2 (G1 10:49Z, g1e_k8 s003 t00045): the characters whose instance's member count changed. fireteam_x360's open slots of
        // a family-2 object (+0x20 / +0x21) count the members of the instance its account's characters are in; the Python's
        // `_player_tick` polls every tick and pushes the delta when another member joins or leaves. Here a family-2 follow runs
        // only at an account commit, so those membership changes went out late or never: their accounts are followed now.
        let touched = match &event {
            WorldEvent::MemberJoined {
                host_id,
                character_id,
                ..
            } => self.shared.world.member_joined(*host_id, *character_id),
            WorldEvent::MemberLeft {
                host_id,
                character_id,
                ..
            } => self.shared.world.member_left(*host_id, *character_id),
            _ => Vec::new(),
        };
        if !touched.is_empty() {
            // Y13 (G1 13:09Z, g1g_k0s s005 t00105): the event's own account is followed by its player actor, once, after it has
            // applied the event to the character's activity record (else a peer gets the stale record first and a 2nd version
            // right after). Only when no actor holds that account does the follow run here.
            let own = crate::events::account_of(&event).filter(|a| self.player_of(*a).is_some());
            self.follow_characters(&touched, own);
        }
        // SP4: the kill's shares go to the other members' players as their own rolls (loot.post's copies)
        if let WorldEvent::Content(frontier_instance::ContentEvent::Loot(l)) = &event {
            let rules = self.rules();
            let (world, now) = (&self.shared.world, crate::actor::unix_now());
            let cave = rules.opts.cave.as_deref();
            let ov = |slot: Option<(i64, i64, i64)>, what: &str| {
                world
                    .cave
                    .squad_table(cave, slot, what, now, |t| rules.loot.tables.contains_key(t))
            };
            for (cid, shared) in crate::loot::share_targets_with(&rules.loot, l, &ov) {
                let mut ev = crate::loot::LootIn::from_event(l);
                ev.nonce = None;
                ev.shared = Some(shared);
                let Some(account) = self.shared.world.book.account_of_character(cid as u64) else {
                    continue;
                };
                let key = self
                    .by_account
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&account)
                    .cloned();
                let key = key
                    .or_else(|| self.shared.key_of(account))
                    .or_else(|| self.shared.world.book.by_id(account).map(|a| a.xuid()));
                if let Some(key) = key {
                    let players = self.players.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(a) = players.get(&key) {
                        let _ = a.try_send(PlayerMsg::SharedLoot {
                            character_id: cid,
                            ev,
                            rules: rules.clone(),
                        });
                    }
                }
            }
        }
        // X2b: tower_x360's bridge (world events -> bounty events) and the host's own bounty events ("bounty_post"
        // {character_id, event, scenario}: activityhost._bounty_pve_kill / player_death / pve_multikill / activity_complete)
        // X6: raid_first_x360 award (RF-1): the members owed the emblem, each told to tick (its world link delivers)
        if let WorldEvent::Custom { topic, data } = &event {
            // Y10: fr7_cave CAVE-E1 `_event_keys` / `_event_drop`: THE LOOT CAVE's wave squads and their kill table (the instance's
            // defend_feature publishes them at each wave's placement and at the end); crate::cave::Cave::squad_table reads them
            if topic.as_str() == "squad_table" || topic.as_str() == "squad_table_drop" {
                if let Some(f) = crate::events::custom_fields(data) {
                    if topic.as_str() == "squad_table" {
                        self.shared
                            .world
                            .cave
                            .event_keys(f, crate::actor::unix_now());
                    } else {
                        self.shared.world.cave.event_drop(f);
                    }
                }
                return;
            }
            if topic.as_str() == "raid_complete" {
                if let Some(f) = crate::events::custom_fields(data) {
                    let (ids, lines) = self
                        .shared
                        .world
                        .raid_first
                        .award(f, crate::actor::unix_now());
                    for l in lines {
                        let mut fl: frontier_shell::log::Fields =
                            vec![("note".into(), Json::from(crate::raid_first::NOTE))];
                        fl.extend(l.into_iter().map(|(k, v)| (k.into(), v)));
                        self.log.write("handler", fl);
                    }
                    let rules = self.rules();
                    for cid in ids {
                        self.tick_character(cid as u64, &rules);
                    }
                }
            }
            // X6: nightfall_loot_x360 award (X5's nightfall.rs publishes nightfall_complete once per instance)
            if topic.as_str() == "nightfall_complete" {
                if let Some(f) = crate::events::custom_fields(data) {
                    let (owed, lines) = self.shared.world.nightfall_loot.award(
                        f,
                        crate::actor::unix_now(),
                        &self.rules().loot.engram_kinds,
                    );
                    for l in lines {
                        let mut fl: frontier_shell::log::Fields =
                            vec![("note".into(), Json::from(crate::nightfall_loot::NOTE))];
                        fl.extend(l.into_iter().map(|(k, v)| (k.into(), v)));
                        self.log.write("handler", fl);
                    }
                    let rules = self.rules();
                    for (cid, got) in owed {
                        if !got.is_empty() {
                            self.tick_character(cid as u64, &rules);
                        }
                    }
                }
            }
        }
        if let WorldEvent::Custom { topic, data } = &event {
            let rules = self.rules();
            if let (Some(b), Some(f)) = (
                rules.opts.econ.bounties.as_ref(),
                crate::events::custom_fields(data),
            ) {
                let now = crate::actor::unix_now();
                let owners = if topic.as_str() == "bounty_post" {
                    let cid = f.get("character_id").and_then(serde_json::Value::as_u64);
                    match (cid, f.get("event")) {
                        (Some(c), Some(ev)) => {
                            let mut ev = ev.clone();
                            // pvp_match_x360 _char_class: the victim's class from its character (X3: victim_character_id)
                            if ev
                                .get("victim_class")
                                .is_none_or(serde_json::Value::is_null)
                            {
                                if let Some(v) = f
                                    .get("victim_character_id")
                                    .and_then(serde_json::Value::as_u64)
                                {
                                    ev["victim_class"] = self.class_name_of(v);
                                }
                            }
                            crate::bounties::post(
                                b,
                                &self.shared.world,
                                c,
                                &ev,
                                f.get("scenario").and_then(serde_json::Value::as_str),
                                now,
                            );
                            vec![c]
                        }
                        _ => Vec::new(),
                    }
                } else {
                    crate::bounties::bridge(b, &self.shared.world, topic, f, now)
                };
                for cid in owners {
                    self.tick_character(cid, &rules);
                }
            }
        }
        // X6b: control.py's character-command offers name no account: every player actor looks (the first session it names takes it)
        if matches!(&event, WorldEvent::Custom { topic, .. } if topic.as_str() == crate::control_cmd::OFFER)
        {
            let rules = self.rules();
            let players = self.players.lock().unwrap_or_else(|p| p.into_inner());
            for a in players.values() {
                let _ = a.try_send(PlayerMsg::Event {
                    event: event.clone(),
                    rules: rules.clone(),
                });
            }
            return;
        }
        let account = crate::events::account_of(&event).or_else(|| {
            let cid = crate::events::character_of(&event)? as u64;
            self.shared.world.book.account_of_character(cid)
        });
        let Some(account) = account else { return };
        if let Some(a) = self.player_of(account) {
            let _ = a.try_send(PlayerMsg::Event {
                event,
                rules: self.rules(),
            });
        }
    }

    /// The actor of the player holding this account (the event route: by_account, the login's key, else the XUID key).
    fn player_of(&self, account: u64) -> Option<Addr<PlayerActor>> {
        let key = {
            let map = self.by_account.lock().unwrap_or_else(|p| p.into_inner());
            map.get(&account).cloned()
        };
        let key = key
            .or_else(|| self.shared.key_of(account))
            .or_else(|| self.shared.world.book.by_id(account).map(|a| a.xuid()))?;
        let players = self.players.lock().unwrap_or_else(|p| p.into_inner());
        players.get(&key).cloned()
    }
}

impl Service for WorldService {
    fn name(&self) -> &str {
        "worldserver"
    }

    fn handle(&self, link: &LinkHandle, msg: BapMessage) {
        let key = Self::key(link);
        if msg.msg() == BAP_WS_REQ {
            // remember which player an account id belongs to (event routing): the identity is the account's XUID
            if let Some(x) = link.identity() {
                if let Some(acc) = crate::model::xuid_platform_id(x, 36)
                    .and_then(|p| self.shared.world.book.peek(&p))
                {
                    self.by_account
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(acc.account_id, key.clone());
                }
            }
        }
        let rules = self.rules();
        if let Err(why) = self.send(
            &key,
            PlayerMsg::Message {
                link: link.clone(),
                msg,
                rules,
            },
        ) {
            link.close(why);
        }
    }

    fn link_closed(&self, link: &LinkHandle, _why: &str) {
        let key = Self::key(link);
        let exists = self
            .players
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&key);
        if exists {
            let _ = self.send(
                &key,
                PlayerMsg::Closed {
                    link: link.id(),
                    rules: self.rules(),
                },
            );
        }
    }
}

/// frontier-server's constructor (V1's wiring contract, board 2026-10-28 02:14Z / 02:18Z).
pub fn service(ctx: &ServiceCtx, bus: EventBus<WorldEvent>, world: Arc<World>) -> Mounted {
    service_with(ctx, bus, world, Vec::new())
}

/// The same with wave 3's features (registration order = call order of every hook).
#[allow(clippy::result_large_err)] // (the bus recipient closure returns the event back on refusal)
pub fn service_with(
    ctx: &ServiceCtx,
    bus: EventBus<WorldEvent>,
    world: Arc<World>,
    features: Vec<Arc<dyn WorldFeature>>,
) -> Mounted {
    let s = bap_settings(&ctx.settings);
    let rules = match Rules::new(&s, &content_root(&s)) {
        Ok(r) => Arc::new(r),
        Err(e) => {
            ctx.log.write(
                "handler",
                fields![("note", "ws_unavailable"), ("error", e.clone())],
            );
            // the schema is embedded in the binary: only a broken build gets here
            panic!("frontier-world: {e}")
        }
    };
    let placement = match ctx.logic.clone().or_else(own_logic_runtime) {
        Some(h) => Placement::Runtime(h),
        None => Placement::OwnThread,
    };
    let writer = state_file(&s).map(|path| {
        spawn(
            AccountsWriter::new(world.clone(), ctx.store.clone(), path, ctx.log.clone()),
            MailboxOpts::new("accounts writer", 4096),
        )
        .0
    });
    let shared = Arc::new(Shared {
        world,
        log: ctx.log.clone(),
        features,
        writer,
        follow: std::sync::OnceLock::new(),
        bus: Some(bus.clone()),
        keys: Mutex::new(HashMap::new()),
    });
    let svc = Arc::new(WorldService {
        shared,
        settings_rx: ctx.settings_rx.clone(),
        rules: Mutex::new(RulesCache {
            settings: ctx.settings.clone(),
            rules,
        }),
        players: Mutex::new(HashMap::new()),
        by_account: Mutex::new(HashMap::new()),
        placement,
        log: ctx.log.clone(),
    });
    svc.configure_raid_first(&s);
    {
        let weak = Arc::downgrade(&svc);
        let _ = svc
            .shared
            .follow
            .set(Arc::new(move |account: u64, from: &str| {
                if let Some(s) = weak.upgrade() {
                    let rules = s.rules();
                    let players = s.players.lock().unwrap_or_else(|p| p.into_inner());
                    for (k, a) in players.iter() {
                        if k != from {
                            let _ = a.try_send(PlayerMsg::Follow {
                                account,
                                rules: rules.clone(),
                            });
                        }
                    }
                }
            }));
    }
    {
        // Y13: /give wakes the receiver (gifts::give_item)
        let weak = Arc::downgrade(&svc);
        let _ = svc
            .shared
            .world
            .gifts
            .waker
            .set(Arc::new(move |xuid: &str| {
                if let Some(s) = weak.upgrade() {
                    let account = crate::model::xuid_platform_id(xuid, 36)
                        .and_then(|p| s.shared.world.book.peek(&p))
                        .map(|a| a.account_id);
                    if let Some(a) = account.and_then(|a| s.player_of(a)) {
                        let _ = a.try_send(PlayerMsg::Wake { rules: s.rules() });
                    }
                }
            }));
    }
    let weak = Arc::downgrade(&svc);
    let _sub = bus.subscribe(Recipient::from_fn(
        "worldserver events",
        move |e: WorldEvent| {
            if let Some(s) = weak.upgrade() {
                s.route_event(e);
            }
            Ok(())
        },
    ));
    Mounted {
        types: BAP_TYPES.to_vec(),
        service: svc,
    }
}
