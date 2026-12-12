//! Social and admin services: chat, chat commands, admin control, notices (mission / Crucible), words, the ghost-light push,
//! peer watch, and KBM's input_mode display (ARCHITECTURE.md section 11). Owner X4. Mounted by frontier-server (X1) with
//! [`mount`]; everything reads the rest of the server through [`facts::SocialFacts`], which frontier-server implements.

pub mod admin;
pub mod chat;
pub mod chat_cmd;
pub mod control;
pub mod facts;
pub mod ghost_push;
pub mod hub;
pub mod input_mode;
pub mod notices;
pub mod peer_watch;
pub mod write_behind;

use std::sync::Arc;
use std::time::Duration;

use frontier_actor::EventBus;
use frontier_instance::WorldEvent;
use frontier_shell::ServiceCtx;
use serde_json::{json, Value};

use crate::admin::{Admin, AdminCfg, LogFn};
use crate::control::CommandReader;
use crate::facts::SocialFacts;
use crate::hub::{Env, Hub, RealEnv};
use crate::input_mode::InputModes;

/// What [`mount`] started. Hold it for the server's lifetime (the loops stop when it is dropped).
pub struct Social {
    pub admin: Option<Arc<Admin>>,
    pub chat: Option<Arc<chat::Chat>>,
    pub chat_cmd: Option<Arc<chat_cmd::ChatCmd>>,
    /// crucible_notice_x360 / mission_notice_x360 (fed by the WorldServer's "loot_grant" world events)
    pub reward_notices: Vec<Arc<notices::RewardNotices>>,
    /// STALL-1 peer watch (bap xdr_peer_watch): fed by the activity host through [`Social::peer_observe`]
    pub peer_watch: Option<Arc<std::sync::Mutex<peer_watch::PeerWatch>>>,
    log: LogFn,
    /// KBM D2: the Crucible's [KB] / [PAD] line
    pub crucible_inputs: Option<Arc<notices::CrucibleInputs>>,
    /// PT5-B2 the Ghost light push (fed by the instance's "ghost_light" world events)
    pub ghost: Option<Arc<ghost_push::GhostPush>>,
    pub input_modes: InputModes,
    stop: tokio_stop::Stop,
}

/// A clonable handle on the peer watch and its log (the activity host's feed holds it, not the whole [`Social`]).
#[derive(Clone)]
pub struct PeerSink {
    pw: Arc<std::sync::Mutex<peer_watch::PeerWatch>>,
    log: LogFn,
}

impl PeerSink {
    /// = [`Social::peer_observe`]
    pub fn observe(
        &self,
        host_id: u64,
        me: &peer_watch::PeerMember,
        obs: &peer_watch::Observation,
        members: &[peer_watch::PeerMember],
        now: f64,
    ) {
        let lines = match self.pw.lock() {
            Ok(mut g) => g.observe(host_id, me, obs, members, now),
            Err(_) => return,
        };
        for l in lines {
            (self.log)(peer_watch::NOTE, l);
        }
    }
    /// = [`Social::peer_forget`]
    pub fn forget(&self, host_id: u64) {
        if let Ok(mut g) = self.pw.lock() {
            g.forget(host_id);
        }
    }
}

impl Social {
    /// The peer watch's handle when `xdr_peer_watch` is on (None = off: nothing to feed).
    pub fn peer_sink(&self) -> Option<PeerSink> {
        Some(PeerSink {
            pw: self.peer_watch.clone()?,
            log: self.log.clone(),
        })
    }

    /// peer_watch_x360 `observe`: one decoded client notification (kind 44 / 45 / 21, else Other) of member `me` of the instance
    /// `host_id`, with the instance's live members, at unix time `now`. Writes the `peer_watch` lines. Cheap; never blocks for long.
    pub fn peer_observe(
        &self,
        host_id: u64,
        me: &peer_watch::PeerMember,
        obs: &peer_watch::Observation,
        members: &[peer_watch::PeerMember],
        now: f64,
    ) {
        let Some(pw) = &self.peer_watch else { return };
        let lines = match pw.lock() {
            Ok(mut g) => g.observe(host_id, me, obs, members, now),
            Err(_) => return,
        };
        for l in lines {
            (self.log)(peer_watch::NOTE, l);
        }
    }
    /// The instance ended (its watch goes).
    pub fn peer_forget(&self, host_id: u64) {
        if let Some(pw) = &self.peer_watch {
            if let Ok(mut g) = pw.lock() {
                g.forget(host_id);
            }
        }
    }
}

impl Drop for Social {
    fn drop(&mut self) {
        self.stop.fire();
    }
}

mod tokio_stop {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    /// A flag the background loops check every round.
    #[derive(Clone, Default)]
    pub struct Stop(Arc<AtomicBool>);
    impl Stop {
        pub fn fire(&self) {
            self.0.store(true, Ordering::Relaxed);
        }
        pub fn fired(&self) -> bool {
            self.0.load(Ordering::Relaxed)
        }
    }
}

/// The shell's logger as a [`LogFn`]: a `handler` line on conn "hub" with the note (the Python layers' lines came from the hub's
/// reader threads or their own loop: notice_x360's logtag `detached(log, "hub")`).
pub fn log_fn(log: &frontier_shell::log::Logger) -> LogFn {
    let log = log.clone();
    Arc::new(move |note: &str, f: Vec<(String, Value)>| {
        log.note(
            "hub",
            note.to_string(),
            f.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        );
    })
}

/// The XUID's account id through the WorldServer's book (platform id = the XUID's 8 bytes + 28 zero bytes, FINDINGS X77).
pub fn account_of(ctx: &ServiceCtx) -> input_mode::AccountOf {
    let accounts = ctx.accounts.clone();
    Arc::new(move |xuid: &str| {
        let mut pid = (0..8)
            .map(|i| u8::from_str_radix(xuid.get(2 * i..2 * i + 2)?, 16).ok())
            .collect::<Option<Vec<u8>>>()?;
        pid.resize(36, 0);
        accounts.account_id(&pid)
    })
}

/// The constructor X1 calls in frontier-server (after the WorldServer, the activity host and the broker exist, so `facts` can read
/// them): installs every social layer its setting turns on. Must run on a tokio runtime (the loops are tasks there).
pub fn mount(ctx: &ServiceCtx, bus: EventBus<WorldEvent>, facts: Arc<dyn SocialFacts>) -> Social {
    let hub: Arc<dyn Hub> = Arc::new(ctx.notices.clone());
    let env: Arc<dyn Env> = Arc::new(RealEnv::current());
    mount_with(ctx, bus, facts, hub, env)
}

/// [`mount`] with the hub and the environment given (tests).
pub fn mount_with(
    ctx: &ServiceCtx,
    bus: EventBus<WorldEvent>,
    facts: Arc<dyn SocialFacts>,
    hub: Arc<dyn Hub>,
    env: Arc<dyn Env>,
) -> Social {
    let log = log_fn(&ctx.log);
    let bap = ctx.settings.bap().map().cloned().unwrap_or_default();
    let stop = tokio_stop::Stop::default();

    // KBM input_mode: always on (a client that never sends the event is pad)
    let input_modes = InputModes::new(hub.clone(), log.clone(), Some(bus.clone()), account_of(ctx));
    {
        let im = input_modes.clone();
        hub.subscribe(
            input_mode::EVENT,
            "social.input_mode",
            Some(Arc::new(move |p: &str, m: &Value| im.on_event(p, m))),
        );
    }

    // SA1 admin over the control directory
    let mut admin = None;
    if let Some(cfg) = AdminCfg::from_settings(Some(&bap)) {
        let dir = control::control_dir(Some(&bap), ctx.settings.server.run_dir.as_deref());
        let results: admin::ResultFn = {
            let (dir, log) = (dir.clone(), log.clone());
            Arc::new(move |line: &Value| {
                let Some(d) = &dir else { return };
                if let Err(e) = control::write_result(d, line) {
                    log(
                        admin::FEATURE,
                        vec![
                            ("what".into(), json!("error")),
                            ("where".into(), json!("results")),
                            ("error".into(), json!(e.to_string())),
                            ("directory".into(), json!(d.to_string_lossy())),
                        ],
                    );
                }
            })
        };
        let poll_s = cfg
            .raw
            .get("poll_s")
            .and_then(admin::num)
            .unwrap_or(0.5)
            .max(0.1);
        let a = Admin::new(
            cfg.clone(),
            bap.clone(),
            hub.clone(),
            facts.clone(),
            env.clone(),
            log.clone(),
            results,
        );
        {
            let a2 = a.clone();
            hub.subscribe(
                "fireteam",
                "admin_x360.fireteam",
                Some(Arc::new(move |p: &str, m: &Value| {
                    a2.on_fireteam_event(p, m)
                })),
            );
        }
        a.line(
            "installed",
            vec![
                ("admins".into(), json!(cfg.admins.keys().collect::<Vec<_>>())),
                ("control_dir".into(), json!(dir.as_ref().map(|d| d.to_string_lossy()))),
                ("hub".into(), json!(true)),
                ("lead_via".into(), cfg.raw.get("lead_via").cloned().unwrap_or(Value::Null)),
                ("hint".into(), json!("research/admin/PLAN_SA.md; commands: tools/world_admin.py (Rust: frontier-social)")),
            ],
        );
        if let Some(dir) = dir {
            // made at once (0777), as the Python's control.write_status did on its first round: world_admin.py refuses a run without it
            if let Err(e) = control::ensure_dir(&dir) {
                a.line(
                    "error",
                    vec![
                        ("where".into(), json!("control_dir")),
                        ("error".into(), json!(e.to_string())),
                    ],
                );
            }
            let reader = Arc::new(CommandReader::new(dir));
            let (a2, stop2, im) = (a.clone(), stop.clone(), input_modes.clone());
            // the first look happens at once (it marks where this run's commands start), then every poll_s
            tokio::spawn(async move {
                loop {
                    if stop2.fired() {
                        break;
                    }
                    a2.housekeeping();
                    a2.watch_tick();
                    im.prune();
                    poll_commands(&a2, &reader);
                    tokio::time::sleep(Duration::from_secs_f64(poll_s)).await;
                }
            });
        }
        admin = Some(a);
    }
    // CH-1 chat
    let mut chat_l = None;
    if let Some(ccfg) = chat::config(Some(&bap)) {
        let c = chat::Chat::new(
            ccfg.clone(),
            bap.clone(),
            hub.clone(),
            facts.clone(),
            env.clone(),
            log.clone(),
            None,
        );
        let c2 = c.clone();
        hub.subscribe(
            "chat_send",
            "chat_x360.chat_send",
            Some(Arc::new(move |p: &str, m: &Value| {
                c2.on_chat_send(p, m, true)
            })),
        );
        let c3 = c.clone();
        hub.subscribe(
            "fireteam",
            "chat_x360.fireteam",
            Some(Arc::new(move |p: &str, m: &Value| {
                c3.on_fireteam_event(p, m)
            })),
        );
        if let Some(a) = &admin {
            let api: Arc<dyn admin::ChatApi> = c.clone();
            let _ = a.chat.set(api);
        }
        let tick_s = ccfg
            .get("tick_s")
            .and_then(admin::num)
            .unwrap_or(2.0)
            .max(0.1);
        let (c4, stop2) = (c.clone(), stop.clone());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs_f64(tick_s)).await;
                if stop2.fired() {
                    break;
                }
                c4.tick();
            }
        });
        chat_l = Some(c);
    }
    // CMD-1 slash commands + titles (after the chat layer, as chat_commands.txt after chat.txt)
    let mut cmd_l = None;
    if let (Some(ccfg), Some(c)) = (chat_cmd::config(Some(&bap)), chat_l.clone()) {
        let cc = chat_cmd::ChatCmd::new(
            ccfg.clone(),
            bap.clone(),
            c,
            admin.clone(),
            facts.clone(),
            log.clone(),
        );
        if cc
            .cfg
            .get("titles")
            .and_then(|t| t.get("on"))
            .is_none_or(frontier_shell::config::truthy)
        {
            let c2 = cc.clone();
            hub.subscribe(
                "title_set",
                "chat_cmd_x360.title_set",
                Some(Arc::new(move |p: &str, m: &Value| c2.on_title_set(p, m))),
            );
        }
        let c3 = cc.clone();
        bus.subscribe(frontier_actor::Recipient::from_sink(
            "chat_cmd_x360",
            move |ev: WorldEvent| {
                if let WorldEvent::Custom {
                    topic,
                    data: frontier_instance::Record::Other(o),
                } = &ev
                {
                    if let Some(v) = o.0.downcast_ref::<Value>() {
                        match topic.as_str() {
                            "raid_complete" => {
                                c3.on_raid_complete(v);
                                c3.kc_raid_complete(v);
                            }
                            // KC-1: kill counts (raid bosses, raid / Nightfall clears) and the drop lines
                            "raid_boss_kill" => {
                                c3.on_raid_boss_kill(v);
                            }
                            "boss_kill" => c3.on_bus_done(topic, v),
                            "nightfall_complete" => {
                                c3.on_bus_done(topic, v);
                                c3.on_nightfall_complete(v);
                            }
                            "decrypt" => {
                                c3.on_decrypt(v);
                            }
                            notices::TOPIC => {
                                if let Some(g) = notices::LootGrant::from_json(v) {
                                    c3.on_loot_grant(&g);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            },
        ));
        let tick_s = ccfg
            .get("tick_s")
            .and_then(admin::num)
            .unwrap_or(1.0)
            .max(0.1);
        let (c4, stop2) = (cc.clone(), stop.clone());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs_f64(tick_s)).await;
                if stop2.fired() {
                    break;
                }
                c4.tick();
            }
        });
        cmd_l = Some(cc);
    }
    // EC10 / X632 reward notices: on when the handler is composed (xdr_handlers) and the notice hub runs
    let composed = |f: &str| {
        bap.get("xdr_handlers")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|h| h.as_str() == Some(f)))
    };
    let hub_on = bap
        .get("xdr_notice")
        .is_some_and(frontier_shell::config::truthy);
    let mut reward_notices = Vec::new();
    for (kind, file) in [
        (notices::Kind::Crucible, "crucible_notice_x360.py"),
        (notices::Kind::Mission, "mission_notice_x360.py"),
    ] {
        let Some(ncfg) = notices::config(kind, &bap).filter(|_| hub_on && composed(file)) else {
            continue;
        };
        let beats = if kind == notices::Kind::Mission {
            let root = ncfg
                .get("scenarios_dir")
                .and_then(Value::as_str)
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| {
                    let r = chat::content_root(&bap);
                    r.parent()
                        .unwrap_or(std::path::Path::new("."))
                        .join("XeniaDestiny/server/scenarios_earth")
                });
            notices::script_beats(&root)
        } else {
            Default::default()
        };
        let rn =
            notices::RewardNotices::new(kind, ncfg, beats, hub.clone(), env.clone(), log.clone());
        let r2 = rn.clone();
        bus.subscribe(frontier_actor::Recipient::from_sink(
            file,
            move |ev: WorldEvent| {
                if let Some(g) = notices::LootGrant::from_event(&ev) {
                    r2.collect(&g);
                }
            },
        ));
        reward_notices.push(rn);
    }
    // PT5-B2 the Ghost light push
    let mut ghost = None;
    if let Some(gcfg) = ghost_push::config(&bap).filter(|_| hub_on) {
        let gp = ghost_push::GhostPush::new(gcfg, hub.clone(), env.clone(), log.clone());
        let (g2, accounts) = (gp.clone(), ctx.accounts.clone());
        bus.subscribe(frontier_actor::Recipient::from_sink(
            "ghost_light_x360",
            move |ev: WorldEvent| match &ev {
                WorldEvent::Custom {
                    topic,
                    data: frontier_instance::Record::Other(o),
                } if topic == ghost_push::CAP => {
                    let Some(v) = o.0.downcast_ref::<Value>() else {
                        return;
                    };
                    let Some(x) = v
                        .get("account_id")
                        .and_then(Value::as_i64)
                        .and_then(|a| accounts.owner(a))
                        .map(|o| o.xuid)
                    else {
                        return;
                    };
                    let boxes = v
                        .get("boxes")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    g2.on_set(
                        &x,
                        v.get("key").cloned().unwrap_or(Value::Null),
                        boxes,
                        v.get("names").cloned().unwrap_or(Value::Null),
                    );
                }
                WorldEvent::MemberLeft { account_id, .. } => {
                    if let Some(o) = accounts.owner(*account_id) {
                        g2.stop(&o.xuid);
                    }
                }
                _ => {}
            },
        ));
        let (g3, stop2, every) = (gp.clone(), stop.clone(), gp.throttle_s());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs_f64(every)).await;
                if stop2.fired() {
                    break;
                }
                g3.tick();
            }
        });
        ghost = Some(gp);
    }
    // KBM D2: who plays with mouse and keyboard, shown in the Crucible (on when the Crucible notice layer is composed)
    let mut crucible_inputs = None;
    if hub_on
        && composed("crucible_notice_x360.py")
        && notices::config(notices::Kind::Crucible, &bap).is_some()
    {
        let ci = notices::CrucibleInputs::new(
            facts.clone(),
            hub.clone(),
            input_modes.clone(),
            chat_l.clone(),
            log.clone(),
        );
        let c2 = ci.clone();
        bus.subscribe(frontier_actor::Recipient::from_sink(
            "crucible_inputs",
            move |ev: WorldEvent| match &ev {
                WorldEvent::MemberJoined { .. } | WorldEvent::MemberLeft { .. } => c2.mark(),
                WorldEvent::Custom { topic, .. } if topic == input_mode::TOPIC => c2.mark(),
                _ => {}
            },
        ));
        let (c3, stop2) = (ci.clone(), stop.clone());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if stop2.fired() {
                    break;
                }
                c3.tick();
            }
        });
        crucible_inputs = Some(ci);
    }
    if admin.is_none() {
        // the input-mode table is still pruned
        let (stop2, im) = (stop.clone(), input_modes.clone());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                if stop2.fired() {
                    break;
                }
                im.prune();
            }
        });
    }
    Social {
        admin,
        chat: chat_l,
        chat_cmd: cmd_l,
        reward_notices,
        ghost,
        crucible_inputs,
        peer_watch: peer_watch::config(&bap)
            .map(|c| Arc::new(std::sync::Mutex::new(peer_watch::PeerWatch::new(c)))),
        log,
        input_modes,
        stop,
    }
}

/// `poll_once`: the new command lines, each run as its own task (a join / goto waits minutes; nothing waits behind it).
pub fn poll_commands(a: &Arc<Admin>, reader: &CommandReader) -> usize {
    let mut n = 0;
    for t in reader.take() {
        match t {
            control::Taken::Skipped(bytes) => a.line(
                "control",
                vec![
                    ("directory".into(), json!(reader.dir().to_string_lossy())),
                    ("skipped_bytes".into(), json!(bytes)),
                    (
                        "hint".into(),
                        json!(
                            "admin_commands.jsonl held lines at the first look: an earlier run's"
                        ),
                    ),
                ],
            ),
            control::Taken::Bad(why) => (a.results)(&control::bad_line(&why, a.env.now())),
            // (the admin reader is not lenient: a non-object line is Bad)
            control::Taken::Other(_) => {
                (a.results)(&control::bad_line("not an object", a.env.now()))
            }
            control::Taken::Command(doc) => {
                n += 1;
                let a2 = a.clone();
                let fut: hub::BoxFuture<()> = Box::pin(async move {
                    let line = a2.run_command(&doc).await;
                    (a2.results)(&line);
                });
                if !a.env.spawn(fut) {
                    // a test environment: the caller drives commands with run_command directly
                }
            }
        }
    }
    n
}
