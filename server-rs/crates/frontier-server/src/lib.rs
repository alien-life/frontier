//! frontier-server: the ONLY place services are assembled (ARCHITECTURE.md 9.1 / 9.2; owner V1).
//!
//! [`assemble`] builds, from the shell's [`Core`]:
//! - ONE `EventBus<frontier_instance::WorldEvent>` handed to every service constructor (cross-service effects are events),
//! - ONE [`ServiceCtx`] (settings, log, directory, store, the notice hub, the accounts view),
//! - the connect services: HTTP (sign-on, Demonware auth, content manifest: the rule table's HTTP rules), raw (the
//!   Demonware lobby + its directory actor), the notice hub as the notice port's router,
//! - the BAP TypeRouter: BAP control (0x03 / 0x10 / 0x12 / 0x17, stand-in 0x0C / 0x0E; and the fallback = default_reply
//!   silence) plus the service crates' mounts: the activity host (V2: 6 / 8) and the WorldServer (V4: 0x0A / 0x0C / 0x0E).
//!   Until a crate exports its constructor, its stand-in is [`stubs`] (the Python's silence, named in the log): the
//!   WorldServer is V4's `frontier_world::service` (wired 2026-10-28), the activity host V2's `frontier_host::service` (2026-10-28).

use std::sync::{Arc, OnceLock};

use frontier_actor::EventBus;
use frontier_instance::WorldEvent;
use frontier_shell::avoid::AvoidTable;
use frontier_shell::connect::{BapControl, ConnectHttp, LobbyHooks, LobbyService};
use frontier_shell::services::StubService;
use frontier_shell::{Core, Mounted, ServiceCtx, Services, TypeRouter};

pub mod broker;
pub mod broker_facts;
pub mod broker_http;
pub mod fireteams;
pub mod hooks;
pub mod netops;
pub mod netops_watch;
pub mod peer_feed;
pub mod ratings;
pub mod roster;
pub mod rules_cache;
pub mod sandbox_control;
pub mod site_status;
pub mod social_facts;
pub mod stubs;
pub mod waypoints;
pub mod where_poll;

/// What [`assemble`] made, for main and the tests.
pub struct Assembly {
    pub services: Services,
    pub ctx: ServiceCtx,
    pub bus: EventBus<WorldEvent>,
    /// every mount registered, in order (later registrations of a type replace earlier ones)
    pub mounts: Vec<(String, Mounted)>,
    /// the matchmaking avoid table (join watchdog, drop-rejoin -> the lobby's finds)
    pub avoid: AvoidTable,
    /// roster_x360 S1 (its tick runs while this is held)
    pub roster: Option<Arc<roster::Roster>>,
    /// fireteam_x360's broker half (the invite broker, the family-7 guard)
    pub fireteam: Option<Arc<broker_facts::FireteamLayer>>,
    /// X4's frontier-social (admin control dir, chat, KBM input modes): held for the process's life
    pub social: frontier_social::Social,
    /// control.py's sandbox control (None without sandbox_control_dir)
    pub sandbox: Option<Arc<sandbox_control::Control>>,
    /// peer_watch_x360's feed is installed on the activity host (xdr_peer_watch on)
    pub peer_feed: bool,
    /// fr5_crucible_x360's rating file (X6's ratings.rs): the book read at start + the writer's bus subscription (held)
    pub ratings: ratings::Ratings,
    /// the WorldServer's account book and its state file (None without ws_persist): R1-9's shutdown write
    pub accounts: Option<(Arc<frontier_world::rules::World>, std::path::PathBuf)>,
}

impl Assembly {
    /// R1-9: the state a deploy restart must not lose, written before the Store's last flush (Server::shutdown_with): the
    /// accounts book as it is NOW (the accounts writer debounces a Dirty by 50 ms, and a Dirty still in its mailbox would be
    /// lost), then chat_cmd's queued titles / playtime writes. The same document the writer would write; nothing is written
    /// over a state file that did not load (gamestate.Store.save's rule, as the writer).
    pub async fn flush_state(&self) {
        if let Some((world, path)) = &self.accounts {
            if world.book.info.load_error.is_none() {
                let (doc, seq) = world.book.document();
                let r = self.ctx.store.write(path.clone(), &doc);
                self.ctx.log.write(
                    "handler",
                    frontier_shell::fields![
                        ("note", "ws_state_shutdown_write"),
                        ("file", path.display().to_string()),
                        ("seq", seq),
                        ("error", r.err().map(|e| e.to_string()))
                    ],
                );
            }
        }
        if let Some(cc) = self.social.chat_cmd.clone() {
            let _ = tokio::task::spawn_blocking(move || cc.flush_files()).await;
        }
    }
}

fn unix_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// `/rpcs3/<p>` -> beside destiny_re (the container's checkout root); relative -> under destiny_re.
fn rpcs3_path(bap: &serde_json::Map<String, serde_json::Value>, p: &str) -> std::path::PathBuf {
    let root = frontier_host::content_root(bap);
    match p.strip_prefix("/rpcs3/") {
        Some(rest) => root.parent().unwrap_or(&root).join(rest),
        None if std::path::Path::new(p).is_absolute() => std::path::PathBuf::from(p),
        None => root.join(p),
    }
}

/// fireteam_x360 `_start_broker` + install: the source, the broker (secret, HTTP listeners), the layer, its leave listener.
fn fireteam_layer(
    cfg: broker_facts::FireteamCfg,
    bap: &serde_json::Map<String, serde_json::Value>,
    world: &Arc<frontier_world::World>,
    registry: Option<Arc<frontier_host::service::Registry>>,
    log: &frontier_shell::log::Logger,
) -> Arc<broker_facts::FireteamLayer> {
    let b = cfg.broker.clone();
    let source = Arc::new(broker_facts::ServerSource {
        world: Arc::downgrade(world),
        registry: registry.clone(),
        fixed_host: b.as_ref().and_then(|b| b.host_xuid.clone()),
        started: unix_now(),
        left_at: Default::default(),
        orbit_on: std::sync::atomic::AtomicBool::new(b.as_ref().is_some_and(|b| b.orbit_invites)),
        orbit_max_age_s: b.as_ref().map_or(600.0, |b| b.orbit_max_age_s),
        online_fn: Default::default(),
        member_fn: cfg.colocated_reserve,
    });
    let line = |what: &str, mut f: Vec<(String, serde_json::Value)>| {
        f.insert(0, ("what".into(), what.into()));
        f.insert(0, ("note".into(), "fireteam".into()));
        log.write(
            "handler",
            f.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        );
    };
    let mut broker = None;
    if let Some(bs) = &b {
        let path = rpcs3_path(bap, &bs.secret_file);
        match broker::load_secret(&path, true) {
            Ok(Some(secret)) => {
                let br = Arc::new(broker::Broker::new(
                    source.clone(),
                    secret,
                    bs.cfg.clone(),
                    Some(broker_facts::broker_log(log.clone())),
                ));
                let (bind, port, any, log2) = (bs.bind.clone(), bs.port, bs.allow_any, log.clone());
                let (cap, settle, host) = (bs.cfg.capacity, bs.cfg.settle_s, bs.host_xuid.clone());
                let srv = br.clone();
                tokio::spawn(async move {
                    let (what, extra) = match broker_http::serve(srv, &bind, port, any).await {
                        Ok(addrs) => (
                            "broker_up",
                            vec![
                                (
                                    "listen",
                                    serde_json::json!(addrs
                                        .iter()
                                        .map(|a| a.to_string())
                                        .collect::<Vec<_>>()),
                                ),
                                ("capacity", serde_json::json!(cap)),
                                ("settle_s", serde_json::json!(settle)),
                                (
                                    "host_xuid",
                                    serde_json::json!(host
                                        .unwrap_or_else(|| "creator of the live instance".into())),
                                ),
                            ],
                        ),
                        Err(e) => ("install_failed", vec![("error", serde_json::json!(e))]),
                    };
                    let mut f: Vec<(String, serde_json::Value)> = vec![
                        ("note".into(), "fireteam".into()),
                        ("what".into(), what.into()),
                    ];
                    f.extend(extra.into_iter().map(|(k, v)| (k.to_string(), v)));
                    log2.write(
                        "handler",
                        f.into_iter().map(|(k, v)| (k.into(), v)).collect(),
                    );
                });
                broker = Some(br);
            }
            Ok(None) => line(
                "install_failed",
                vec![("error".into(), "no broker secret".into())],
            ),
            Err(e) => line(
                "install_failed",
                vec![("error".into(), format!("{}: {e}", path.display()).into())],
            ),
        }
    }
    let size = cfg.size;
    let has_broker = broker.is_some();
    let layer = Arc::new(broker_facts::FireteamLayer::new(
        cfg,
        broker,
        source,
        log.clone(),
    ));
    if let Some(r) = &registry {
        let l = layer.clone();
        r.add_leave_listener(Arc::new(move |left| l.on_leave(left)));
    }
    line(
        "installed",
        vec![
            ("size".into(), size.into()),
            ("broker".into(), has_broker.into()),
        ],
    );
    layer
}

/// roster_x360 `broker()`: the fireteam layer's broker, else the roster's own (no HTTP, no guard; secret empty). The roster's
/// `orbit` switch turns the ORBIT rule on; in orbit "online" = the console's notice link is up.
fn roster_broker(
    inv: &roster::InviteCfg,
    fireteam: Option<&Arc<broker_facts::FireteamLayer>>,
    world: &Arc<frontier_world::World>,
    registry: Option<Arc<frontier_host::service::Registry>>,
    hub: &frontier_shell::NoticeHub,
    log: &frontier_shell::log::Logger,
) -> Option<Arc<broker::Broker>> {
    let (source, own) = match fireteam.filter(|f| f.broker.is_some()) {
        Some(f) => (f.source.clone(), None),
        None => {
            let s = Arc::new(broker_facts::ServerSource {
                world: Arc::downgrade(world),
                registry,
                fixed_host: None,
                started: unix_now(),
                left_at: Default::default(),
                orbit_on: Default::default(),
                orbit_max_age_s: 600.0,
                online_fn: Default::default(),
                member_fn: false,
            });
            let b = Arc::new(broker::Broker::new(
                s.clone(),
                Vec::new(),
                broker::BrokerCfg {
                    capacity: inv.capacity,
                    settle_s: inv.settle_s,
                    host_settle_s: inv.host_settle_s,
                    auto_invite: true,
                    invite_ttl_s: inv.ttl_s,
                    rate_per_min: inv.rate_per_min,
                    ..broker::BrokerCfg::default()
                },
                Some(broker_facts::broker_log(log.clone())),
            ));
            (s, Some(b))
        }
    };
    use std::sync::atomic::Ordering;
    if inv.orbit {
        source.orbit_on.store(true, Ordering::Relaxed);
    }
    if source.orbit_on.load(Ordering::Relaxed) {
        let h = hub.clone();
        *source.online_fn.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(Arc::new(move |x: &str| {
                h.players().iter().any(|p| p.eq_ignore_ascii_case(x))
            }));
    }
    own.or_else(|| fireteam.and_then(|f| f.broker.clone()))
}

/// A member-addressed world event -> (the account, the Command::Feature for its instance); None for any other event.
/// A "chat_reply" world event -> (the XUID to tell, the line): a leading `about` XUID in the text becomes `name_of(about)`.
pub fn chat_reply_line(
    ev: &WorldEvent,
    name_of: impl Fn(&str) -> String,
) -> Option<(String, String)> {
    let WorldEvent::Custom { topic, data } = ev else {
        return None;
    };
    if topic != "chat_reply" {
        return None;
    }
    let f = frontier_world::events::custom_fields(data)?;
    let x = f.get("xuid")?.as_str()?.to_string();
    let text = f.get("text")?.as_str()?;
    let text = match f.get("about").and_then(serde_json::Value::as_str) {
        Some(a) if !a.is_empty() => match text.strip_prefix(a) {
            Some(rest) => format!("{}{rest}", name_of(a)),
            None => text.to_string(),
        },
        _ => text.to_string(),
    };
    Some((x, text))
}

pub fn member_command(ev: &WorldEvent) -> Option<(i64, frontier_instance::Command)> {
    let WorldEvent::Custom {
        topic,
        data: frontier_instance::Record::Other(o),
    } = ev
    else {
        return None;
    };
    let f = o.0.downcast_ref::<serde_json::Value>()?;
    let a = f.get("account_id").and_then(serde_json::Value::as_i64)?;
    let i = |k: &str| f.get(k).and_then(serde_json::Value::as_i64);
    let (name, args) = match topic.as_str() {
        "fireteam_leader" => {
            let mut args = vec![a.to_string()];
            if let Some(l) = i("leader_account_id") {
                args.push(l.to_string());
            }
            ("regroup_leader", args)
        }
        "auto_leave" => (
            "auto_leave",
            vec![
                a.to_string(),
                i("character_id").map_or_else(String::new, |c| c.to_string()),
                f.get("area")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            ],
        ),
        _ => return None,
    };
    Some((
        a,
        frontier_instance::Command::Feature {
            name: name.into(),
            args,
        },
    ))
}

/// Wiring options (tests swap the lobby hooks).
#[derive(Default)]
pub struct Options {
    /// None = the server's own ([`hooks::ServerLobbyHooks`]: live owners from the activity host, the avoid table)
    pub lobby_hooks: Option<Arc<dyn LobbyHooks>>,
    /// the runtime game logic is placed on (ServiceCtx::logic; ARCHITECTURE 3: never the I/O runtime's workers)
    pub logic: Option<tokio::runtime::Handle>,
}

/// Builds every service. Must run on the server's tokio runtime.
pub fn assemble(core: &Core, opts: Options) -> Assembly {
    let bus: EventBus<WorldEvent> = EventBus::default();
    let mut ctx = ServiceCtx::new(core);
    ctx.logic = opts.logic.clone();

    let bap = ctx.settings.bap().map().cloned().unwrap_or_default();
    // R1-11: the control directories (admin, sandbox) are 0700 / 0600, owned by --chown / $SRE_CHOWN / $DRE_UID when given
    frontier_social::control::set_owner(ctx.settings.server.chown.as_deref());
    // the WorldServer first (V4): its account book answers BAP 0x17 and the activity host's join check
    let mut book = frontier_world::accounts(&ctx.settings, &ctx.log);
    // fireteam_x360 (SECURITY_AUDIT B2): with the broker on, a family-7 claim is the guard's to allow; the guard is set into the World
    // before anything shares it and answers through `ft_slot` once the layer exists (until then every claim is kept, as before)
    let ft_cfg = broker_facts::FireteamCfg::from_settings(&bap);
    let ft_slot: Arc<OnceLock<Arc<broker_facts::FireteamLayer>>> = Arc::default();
    if ft_cfg.as_ref().is_some_and(|c| c.broker.is_some()) {
        if let Some(w) = Arc::get_mut(&mut book) {
            // FIRETEAM_GUARD.closes_leak (join "open"): the family-7 delta asks the guard again (X2's _fireteam_tick)
            w.fireteam_guard_rechecks = ft_cfg
                .as_ref()
                .is_some_and(|c| c.join == "open" || c.refuse_same);
            let slot = ft_slot.clone();
            w.fireteam_guard = Some(Arc::new(move |c: &str, l: &str| {
                slot.get().is_none_or(|f| f.guard(c, l))
            }));
        }
    }
    let ctx = ctx
        .with_accounts(book.clone())
        .with_fireteams(Arc::new(fireteams::WorldFireteams(book.clone())));
    let world = frontier_world::service(&ctx, bus.clone(), book.clone());
    let avoid = AvoidTable::default();
    let (host, host_svc) = frontier_host::service_with_avoid(&ctx, bus.clone(), avoid.clone());
    // the way back from the WorldServer into an instance (a beat's chain ends the activity: Lifetime 8, Command::Feature)
    if let Some(h) = host_svc.clone() {
        let _ = book
            .host_commands
            .set(Arc::new(move |id, c| h.command(id, c)));
    }
    // fireteam_x360's broker half: the invite broker (HTTP on 18360), its facts, the guard, the leave listeners
    let fireteam = ft_cfg.map(|cfg| {
        fireteam_layer(
            cfg,
            &bap,
            &book,
            host_svc.as_ref().map(|h| h.registry.clone()),
            &ctx.log,
        )
    });
    if let Some(f) = &fireteam {
        let _ = ft_slot.set(f.clone());
    }
    // drop_rejoin_x360 (ST-8 C / D, CB1): leaves from the activity host, gateway closes and 0xAB reports from the tap, finds from the lobby
    let drop_rejoin = host_svc.as_ref().and_then(|h| {
        frontier_host::drop_rejoin::DropRejoin::install(
            &bap,
            h.registry.clone(),
            avoid.clone(),
            Arc::new(ctx.log.clone()),
        )
    });
    // ServerRE CX1 (S1, PLAN_CX1 I2 / I7): the blackbox and the `instance` notice, on unless xdr_diag.blackbox / .instance_notice
    // is false; installed before the first link so every instance actor sees it
    let diag = host_svc.as_ref().map(|h| {
        let hub = ctx.notices.clone();
        frontier_host::diag::DiagHandle::install(
            frontier_host::diag::DiagCfg::from_settings(&bap),
            &h.registry,
            Arc::new(ctx.log.clone()),
            Some(Arc::new(move |x: &str, m: &serde_json::Value| {
                hub.send(x, m)
            })),
        )
    });
    // drop_rejoin `_on_claim`: X2's "family7_claim" {player, root} world event (a Join Fireteam subscribe) -> the reservation
    if let Some(d) = drop_rejoin.clone() {
        let r = frontier_actor::Recipient::from_sink("drop_rejoin_claim", move |ev: WorldEvent| {
            if let WorldEvent::Custom {
                topic,
                data: frontier_instance::Record::Other(o),
            } = &ev
            {
                if let Some(f) =
                    o.0.downcast_ref::<serde_json::Value>()
                        .filter(|_| topic == "family7_claim")
                {
                    if let (Some(p), Some(root)) = (
                        f.get("player").and_then(serde_json::Value::as_str),
                        f.get("root").and_then(serde_json::Value::as_i64),
                    ) {
                        d.on_claim(p, root, unix_now());
                    }
                }
            }
        });
        let _ = bus.subscribe_filtered(
            r,
            |ev| matches!(ev, WorldEvent::Custom { topic, .. } if topic == "family7_claim"),
        );
    }
    // member-addressed world events -> a Command::Feature into that member's instance (the instance holding the account):
    //  * "fireteam_leader" {account_id, leader_account_id | null} (X2) -> "regroup_leader" [account_id(, leader)] (X5's regroup filter)
    //  * "auto_leave" {account_id, character_id, area} (X5's wall: instance_x360 `_auto_leave_due`) -> "auto_leave" [account_id,
    //    character_id, area] (X1d's area feature: that member's `_return_one`)
    if let Some(h) = host_svc.clone() {
        let r = frontier_actor::Recipient::from_sink("member_commands", move |ev: WorldEvent| {
            if let Some((a, c)) = member_command(&ev) {
                if let Some(host_id) = h.registry.host_of_account(a) {
                    h.command(host_id, c);
                }
            }
        });
        let _ = bus.subscribe_filtered(r, |ev| {
            matches!(ev, WorldEvent::Custom { topic, .. } if topic == "fireteam_leader" || topic == "auto_leave")
        });
    }
    let mut found: Vec<hooks::FoundFn> = Vec::new();
    if let Some(d) = drop_rejoin.clone() {
        found.push(Arc::new(move |owner, sessions| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0.0, |x| x.as_secs_f64());
            d.on_find(owner, sessions, now)
        }));
    }
    // moon_infiltrate's position reads: "where_poll" events -> hub "where" requests -> Command::Feature "where" into the instance
    if let Some(h) = host_svc.clone() {
        let reg = h.registry.clone();
        let poller = where_poll::WherePoller::new(
            ctx.notices.clone(),
            ctx.accounts.clone(),
            Arc::new(move |a| reg.host_of_account(a)),
            Arc::new(move |id, c| h.command(id, c)),
            tokio::runtime::Handle::current(),
        );
        let _ = where_poll::route(&bus, poller);
    }
    // netops_x360 kill_player: "netops_kill" / "raid_wipe" world events (X3's darkness)
    let netops = netops::Netops::new(
        netops::NetopsCfg::from_settings(&bap),
        ctx.notices.clone(),
        ctx.accounts.clone(),
        ctx.log.clone(),
    );
    if netops.cfg.is_some() {
        let _ = netops::route(&bus, netops);
        // the rest of netops_x360 (unit_watch on the bubble holder, unit_set): "netops_watch" / "netops_unwatch" / "netops_set"
        if let Some(h) = host_svc.clone() {
            let w = netops_watch::Watcher::new(
                netops_watch::WatchCfg::from_settings(&bap),
                ctx.notices.clone(),
                h,
                ctx.log.clone(),
            );
            w.spawn_router(&tokio::runtime::Handle::current());
            let _ = netops_watch::route(&bus, w);
        }
    }
    // notices from instance features (join watchdog, X3's content) -> the notice hub
    let _notices = hooks::route_notices(&bus, ctx.notices.clone(), ctx.accounts.clone());
    // Y10: the events' overlay waypoint (cosmo_defend_x360 overlay_send / _wrap_hub): "notice_waypoint" from DEFEND / THE CHAIN /
    // THE LOOT CAVE / INFILTRATE -> the members' markers, merged with the beacons' own markers messages
    {
        let (w, accounts) = (book.clone(), ctx.accounts.clone());
        let wp = waypoints::Waypoints::new(
            Arc::new(ctx.notices.clone()),
            Arc::new(move |cid: i64| {
                let a = w.book.account_of_character(u64::try_from(cid).ok()?)?;
                accounts.owner(i64::try_from(a).ok()?).map(|o| o.xuid)
            }),
            Some(ctx.log.clone()),
        );
        let _ = waypoints::route(&bus, &ctx.notices, wp);
    }
    // roster_x360 S1: the FRIENDS column over the notice link
    let roster =
        roster::RosterCfg::from_settings(&bap, &frontier_host::content_root(&bap)).map(|cfg| {
            let started = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64());
            let mut r = roster::Roster::new(
                cfg,
                Arc::new(roster::ServerView {
                    hub: ctx.notices.clone(),
                    world: book.clone(),
                    host: host_svc.clone(),
                    fireteams: ctx.fireteams.clone(),
                }),
                Some(ctx.log.clone()),
                started,
            );
            r.broker_from_fireteam = fireteam.as_ref().is_some_and(|f| f.broker.is_some());
            r.broker = roster_broker(
                &r.cfg.invite,
                fireteam.as_ref(),
                &book,
                host_svc.as_ref().map(|h| h.registry.clone()),
                &ctx.notices,
                &ctx.log,
            );
            let r = Arc::new(r);
            r.subscribe(&ctx.notices);
            r.spawn();
            r
        });
    // X4: frontier-social over this server's facts (SocialFacts: social_facts.rs)
    let rules_cache = Arc::new(rules_cache::RulesCache::new(ctx.settings_rx.clone()));
    let social = {
        let broker = fireteam
            .as_ref()
            .and_then(|f| f.broker.clone())
            .or_else(|| roster.as_ref().and_then(|r| r.broker.clone()));
        // Y2: the PvP rows (pvp_match_x360.pvp_rows, as chat_x360 `_is_pvp` reads them), NOT ah_stranger_share_rows: staging's
        // stranger rows hold the patrols 40 / 41, which put the CRUCIBLE input line and label into a shared patrol (L1 10:53Z)
        let pvp_rows = social_facts::pvp_rows_of(&bap);
        let facts = Arc::new(social_facts::ServerFacts {
            world: book.clone(),
            host: host_svc.clone(),
            broker,
            roster: roster.clone(),
            bus: bus.clone(),
            pvp_rows,
            rules: Some(rules_cache.clone()),
            beacon: frontier_host::share::handler_listed(&bap, "instance_beacon_x360.py"),
        });
        frontier_social::mount(&ctx, bus.clone(), facts)
    };
    // /give's replies (frontier-world gift_tick: "You received ...", "<xuid> received ...", "... is waiting"): "chat_reply" {xuid, text,
    // about?} -> a private server line to that player (chat_cmd_x360 `_reply`), `about` shown by its chat name (chat_x360 name_of)
    if let Some(cc) = social.chat_cmd.clone() {
        let r = frontier_actor::Recipient::from_sink("chat_reply", move |ev: WorldEvent| {
            let name_of = |x: &str| frontier_social::chat::display_name(cc.facts.as_ref(), x);
            if let Some((x, text)) = chat_reply_line(&ev, name_of) {
                cc.reply(&x, &text);
            }
        });
        let _ = bus.subscribe_filtered(
            r,
            |ev| matches!(ev, WorldEvent::Custom { topic, .. } if topic == "chat_reply"),
        );
    }
    // peer_watch_x360: the host's link reports -> frontier-social's peer watch (the STALL `peer_watch` lines)
    let peer_feed = match (&host_svc, social.peer_sink()) {
        (Some(h), Some(sink)) => h.set_peer_feed(Arc::new(peer_feed::SocialPeerFeed(sink))),
        _ => false,
    };
    // control.py: the sandbox control directory (world_sandbox.py / sandbox_ctl.py / xe2e): commands.jsonl, results.jsonl, status.json
    let sandbox =
        sandbox_control::ControlCfg::from_settings(&bap, ctx.settings.server.run_dir.as_deref())
            .map(|cfg| {
                let online: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
                let world = Arc::new(sandbox_control::ServerWorld {
                    host: host_svc.clone(),
                    world: book.clone(),
                    rules: rules_cache.clone(),
                    online: online.clone(),
                    loot_settings: {
                        let rx = ctx.settings_rx.clone();
                        Box::new(move || rx.borrow().bap().map().cloned().unwrap_or_default())
                    },
                });
                let c = sandbox_control::Control::new(
                    cfg,
                    &bap,
                    world,
                    Some(bus.clone()),
                    ctx.log.clone(),
                );
                // the first look now: lines already there at the start are an earlier run's (control.py: the first look of the process)
                c.poll(unix_now());
                let sub = sandbox_control::route(&bus, c.clone());
                let (me, dir) = (Arc::downgrade(&c), ctx.directory.clone());
                let every = std::time::Duration::from_secs_f64(c.cfg.poll_s);
                tokio::spawn(async move {
                    let _sub = sub;
                    loop {
                        tokio::time::sleep(every).await;
                        let players = dir
                            .query(|s| s.players.keys().map(|k| k.to_string()).collect::<Vec<_>>())
                            .await
                            .unwrap_or_default();
                        let Some(c) = me.upgrade() else {
                            return;
                        };
                        if let Ok(mut g) = online.lock() {
                            *g = players;
                        }
                        c.poll(unix_now());
                    }
                });
                c
            });
    if let Some(r) = &roster {
        let im = social.input_modes.clone();
        let _ = r.kbm.set(Arc::new(move |x: &str| {
            im.mode(x) == frontier_social::input_mode::InputMode::Kbm
        }));
    }
    // fr5_crucible_x360's ratings (X6-4): read the file once, persist every "crucible_ratings" event through the Store
    let ratings = ratings::install(
        &bus,
        &ctx.store,
        &bap,
        &frontier_host::content_root(&bap),
        &ctx.log,
    );
    // X6b: every instance made from now on starts from the book's ratings (laid over the content store by the feature factory)
    if let Some(h) = &host_svc {
        h.content().set_ratings(ratings.book.clone());
    }
    // SS1 site_status_x360: the signed status push to the site (players online and where, the clocks), one background task; off
    // unless the composition lists the handler and names xdr_site_status (prod only)
    let _site_status = site_status::install(&ctx, book.clone(), host_svc.clone());
    let lobby_hooks: Arc<dyn LobbyHooks> = opts.lobby_hooks.unwrap_or_else(|| {
        Arc::new(hooks::ServerLobbyHooks {
            host: host_svc.clone(),
            avoid: avoid.clone(),
            found,
        })
    });

    let control = Arc::new(BapControl::new(
        ctx.settings_rx.clone(),
        ctx.accounts.clone(),
        ctx.log.clone(),
    ));
    let control_mount = Mounted {
        types: frontier_shell::connect::bapctl::BAP_CONTROL_TYPES.to_vec(),
        service: control.clone(),
    };
    // rules.py: with a bap-gateway rule every frame is the handler's (silence = no `unmatched`); without one, `unmatched`
    let fallback: Arc<dyn frontier_shell::Service> = if core
        .settings
        .rules
        .rule("bap-gateway")
        .is_some_and(|r| r.enabled)
    {
        control.clone()
    } else {
        Arc::new(StubService::new(core.log.clone()))
    };
    let mut mounts = vec![
        ("bap-control".to_string(), control_mount),
        ("world".to_string(), world),
        ("host".to_string(), host),
    ];
    // the tap forwards 0xAB to BAP control unchanged; mounted always for ET-1's lost_fireteam (drop_rejoin's hooks only when composed)
    mounts.push((
        "link-tap".to_string(),
        Mounted {
            types: vec![0xAB],
            service: Arc::new(hooks::LinkTap {
                inner: control.clone(),
                drop_rejoin,
                world: book.clone(),
                log: Arc::new(ctx.log.clone()),
                diag: diag.clone(),
            }),
        },
    ));
    let mut router = TypeRouter::new(fallback);
    for (_, m) in &mounts {
        router = router.register(&m.types, m.service.clone());
    }
    let raw: Arc<dyn frontier_shell::services::RawService> = Arc::new(LobbyService::new(
        ctx.settings_rx.clone(),
        lobby_hooks,
        ctx.log.clone(),
    ));
    let notice: Arc<dyn frontier_shell::services::NoticeRouter> = Arc::new(ctx.notices.clone());
    // ServerRE CX1 (S1): lobby closes and `where` replies for the blackbox
    let (raw, notice) = match &diag {
        Some(d) if d.cfg.book.blackbox => (
            Arc::new(hooks::RawTap {
                inner: raw,
                diag: d.clone(),
            }) as Arc<dyn frontier_shell::services::RawService>,
            Arc::new(hooks::NoticeTap {
                inner: notice,
                diag: d.clone(),
            }) as Arc<dyn frontier_shell::services::NoticeRouter>,
        ),
        _ => (raw, notice),
    };
    let services = Services {
        router: Arc::new(router),
        http: Arc::new(ConnectHttp::new(
            ctx.settings_rx.clone(),
            core.signon(),
            ctx.log.clone(),
        )),
        raw,
        notice,
        signon: core.signon(),
    };
    Assembly {
        services,
        ctx,
        bus,
        mounts,
        avoid,
        roster,
        fireteam,
        social,
        sandbox,
        peer_feed,
        ratings,
        accounts: frontier_world::service::state_file(&bap).map(|p| (book.clone(), p)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontier_instance::{Command, OpaqueValue, Record};

    fn ev(topic: &str, f: serde_json::Value) -> WorldEvent {
        WorldEvent::Custom {
            topic: topic.into(),
            data: Record::Other(OpaqueValue(Arc::new(f))),
        }
    }

    #[test]
    fn chat_reply_lines() {
        let name_of = |x: &str| format!("Name{}", &x[x.len() - 2..]);
        let line = |v: serde_json::Value| chat_reply_line(&ev("chat_reply", v), name_of);
        assert_eq!(
            line(
                serde_json::json!({"xuid": "0009F10000000041", "text": "You received Gjallarhorn (vault)."})
            ),
            Some((
                "0009F10000000041".into(),
                "You received Gjallarhorn (vault).".into()
            ))
        );
        assert_eq!(
            line(
                serde_json::json!({"xuid": "0009F10000000002", "text": "0009F10000000041 received Gjallarhorn x1.",
                                    "about": "0009F10000000041"})
            ),
            Some((
                "0009F10000000002".into(),
                "Name41 received Gjallarhorn x1.".into()
            ))
        );
        assert_eq!(line(serde_json::json!({"text": "no xuid"})), None);
        assert_eq!(
            chat_reply_line(
                &ev("auto_leave", serde_json::json!({"xuid": "x", "text": "t"})),
                name_of
            ),
            None
        );
    }

    #[test]
    fn member_commands() {
        let c = |n: &str, a: &[&str]| {
            Some((
                n.to_string(),
                a.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            ))
        };
        let mc = |e: &WorldEvent| {
            member_command(e).map(|(acc, cmd)| match cmd {
                Command::Feature { name, args } => {
                    assert_eq!(acc, 7);
                    (name, args)
                }
                _ => panic!("not a feature command"),
            })
        };
        assert_eq!(
            mc(&ev(
                "auto_leave",
                serde_json::json!({"account_id": 7, "character_id": 99, "area": "wall"})
            )),
            c("auto_leave", &["7", "99", "wall"])
        );
        assert_eq!(
            mc(&ev(
                "fireteam_leader",
                serde_json::json!({"account_id": 7, "leader_account_id": 3})
            )),
            c("regroup_leader", &["7", "3"])
        );
        assert_eq!(
            mc(&ev(
                "fireteam_leader",
                serde_json::json!({"account_id": 7, "leader_account_id": null})
            )),
            c("regroup_leader", &["7"])
        );
        assert_eq!(
            mc(&ev("auto_leave", serde_json::json!({"area": "wall"}))),
            None
        );
        assert_eq!(mc(&ev("other", serde_json::json!({"account_id": 7}))), None);
    }
}
