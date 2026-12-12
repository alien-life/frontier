//! The WorldServer's actors.
//!
//! - [`PlayerActor`]: one per player (key = the link's XUID, else the link). Owns the player's account while it is
//!   signed in and one [`Session`] per gateway link of that player; runs the sans-IO rules, answers on the link in request
//!   order, commits the account to the book after every change. Placed off the I/O runtime. Stops itself when it has had
//!   no link for [`IDLE_STOP`].
//! - [`AccountsWriter`]: persists the book: on a change it builds the whole document (gamestate.Store.save) and hands it
//!   to the shell's Store (temp + fsync + rename + .prev; per-path coalescing). Debounced by [`WRITE_DEBOUNCE`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use frontier_actor::{Actor, Addr, Ctx, Exit};
use frontier_instance::{ContentEvent, WorldEvent};
use frontier_shell::link::LinkId;
use frontier_shell::log::{Fields, Logger};
use frontier_shell::store::Store;
use frontier_shell::{BapMessage, LinkHandle, OutMessage, ReplySource};
use serde_json::Value as Json;

use crate::feature::WorldFeature;
use crate::model::Account;
use crate::rules::{Rules, World};
use crate::session::{
    Cx, Note, Out, Session, BAP_SUB_REQ, BAP_UNSUB_REQ, BAP_WS_REQ, FAMILY2_DEFER_S,
};

/// A player actor without links stops after this long (a reconnecting console finds it still holding its account).
pub const IDLE_STOP: Duration = Duration::from_secs(60);
/// The accounts file is written at most this often (the Store coalesces further).
pub const WRITE_DEBOUNCE: Duration = Duration::from_millis(50);
/// The chains whose serial resets the record's chain mark first: the beacons' / raid layer's "beacon:" (RAID-CH1), instance_fireteam's
/// "pt5d:enter:" (`_chain_one_locked`) and ENTER-1's relaunch "enter1:retry:" (`relaunch`) - X1e's REQUEST.
pub fn chain_resets_mark(beat: &str) -> bool {
    ["beacon:", "pt5d:enter:", "enter1:retry:"]
        .iter()
        .any(|p| beat.starts_with(p))
}

/// X1e's ENTER-1 launch_lost (instance_fireteam `_reset_chained` with no chain after it): "reset_chained" {character_id, why}
pub const RESET_CHAINED: &str = "reset_chained";

pub fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// What every PlayerActor shares.
/// fn(the committed account, the committing player's key).
pub type FollowFn = Arc<dyn Fn(u64, &str) + Send + Sync>;

pub struct Shared {
    pub world: Arc<World>,
    pub log: Logger,
    pub features: Vec<Arc<dyn WorldFeature>>,
    pub writer: Option<Addr<AccountsWriter>>,
    /// the family-2 follow (worldserver `_player_tick`, event-driven): fn(the committed account, the committing player's key) tells
    /// the other players' actors; set by the service
    pub follow: std::sync::OnceLock<FollowFn>,
    /// X2b: the event bus, for the events the WorldServer itself publishes (family7_claim)
    pub bus: Option<frontier_actor::EventBus<WorldEvent>>,
    /// X6: account id -> the player key of the actor holding it (filled at login: a link without an SRX1 identity is keyed by the
    /// link, so the service could not route that account's events - L1 07:12Z "NO LOOT" on the gateway-less lane)
    pub keys: std::sync::Mutex<HashMap<u64, String>>,
}

impl Shared {
    /// The player key holding this account (see `keys`).
    pub fn key_of(&self, account: u64) -> Option<String> {
        self.keys
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&account)
            .cloned()
    }
    fn write_notes(&self, conn: &str, notes: Vec<Note>) {
        for n in notes {
            let fields: Fields = n.fields.into_iter().map(|(k, v)| (k.into(), v)).collect();
            self.log.note(conn, n.name, fields);
        }
    }
    fn committed(&self) {
        if let Some(w) = &self.writer {
            let _ = w.try_send(WriterMsg::Dirty);
        }
    }
}

pub enum PlayerMsg {
    /// a client message of one of the player's gateway links (0x0A / 0x0C / 0x0E)
    Message {
        link: LinkHandle,
        msg: BapMessage,
        rules: Arc<Rules>,
    },
    /// the link is gone
    Closed { link: LinkId, rules: Arc<Rules> },
    /// an event of the bus for this player's account
    Event {
        event: WorldEvent,
        rules: Arc<Rules>,
    },
    /// SP4: another member's kill shared with this player's character (loot.post's copy: no nonce, "shared")
    SharedLoot {
        character_id: i64,
        ev: crate::loot::LootIn,
        rules: Arc<Rules>,
    },
    /// another player's account changed: family-2 subscriptions that follow it get their delta
    Follow { account: u64, rules: Arc<Rules> },
    /// X2b: bounty events were queued for this character (tower_x360's bridge, the host's bounty_post): run its tick
    Tick {
        character_id: u64,
        rules: Arc<Rules>,
    },
    /// X2b (X5's mm_regroup_record): the record-only chain of a member that left with its matchmaking fireteam, after its delay
    RegroupRecord {
        character_id: u64,
        activity: i64,
        left_at: f64,
        rules: Arc<Rules>,
    },
    /// X6b: a world event published later (wall_x360's reward notice, `_later(delay + 8.0, ...)`)
    Publish { event: WorldEvent },
    /// Y13: a /give gift is owed to this player: the tick of its latest logged-in link (Session::tick delivers it)
    Wake { rules: Arc<Rules> },
    /// DROP1: the next pending drop of this player is due for the drop fall-back (Session::drop_fallback_tick); armed by arm_drop_wake
    DropWake { rules: Arc<Rules> },
    /// Y13: the deferred family-2 snapshots of this link that are still waiting go out (empty when the account never came)
    Deferred2 { link: LinkId, rules: Arc<Rules> },
    /// the idle timer: stop when there is still no link
    IdleCheck,
}

impl PlayerMsg {
    /// The rules a message carries (None: Publish, IdleCheck).
    fn rules(&self) -> Option<&Arc<Rules>> {
        match self {
            PlayerMsg::Message { rules, .. }
            | PlayerMsg::Closed { rules, .. }
            | PlayerMsg::Event { rules, .. }
            | PlayerMsg::SharedLoot { rules, .. }
            | PlayerMsg::Follow { rules, .. }
            | PlayerMsg::Tick { rules, .. }
            | PlayerMsg::RegroupRecord { rules, .. }
            | PlayerMsg::Wake { rules }
            | PlayerMsg::DropWake { rules }
            | PlayerMsg::Deferred2 { rules, .. } => Some(rules),
            PlayerMsg::Publish { .. } | PlayerMsg::IdleCheck => None,
        }
    }
}

pub struct PlayerActor {
    pub key: String,
    account: Option<Account>,
    sessions: HashMap<LinkId, (LinkHandle, Session)>,
    shared: Arc<Shared>,
    next_token: u64,
    idle_since: Option<tokio::time::Instant>,
    /// Y13: true while a membership event is handled - a commit then skips the follow, the handler follows once at the end
    hold_follow: bool,
    /// DROP1: when the DropWake that is armed fires (unix seconds); None = none armed
    drop_wake_at: Option<f64>,
}

impl PlayerActor {
    pub fn new(key: String, shared: Arc<Shared>) -> PlayerActor {
        PlayerActor {
            key,
            account: None,
            sessions: HashMap::new(),
            shared,
            next_token: 0,
            idle_since: None,
            hold_follow: false,
            drop_wake_at: None,
        }
    }

    fn out_message(o: Out) -> OutMessage {
        OutMessage {
            msg: o.msg,
            id: o.id,
            status: o.status,
            payload: o.payload,
        }
    }

    fn commit(&mut self, dirty: bool) {
        if dirty {
            if let Some(acc) = &self.account {
                self.shared.world.book.commit(acc);
                self.shared.committed();
                if self.hold_follow {
                    // (the membership event's handler follows once at its end)
                } else if let Some(f) = self.shared.follow.get() {
                    f(acc.account_id, &self.key);
                }
            }
        }
    }
}

impl PlayerActor {
    fn handle_msg(&mut self, msg: PlayerMsg, ctx: &mut Ctx<Self>) {
        match msg {
            PlayerMsg::Message { link, msg, rules } => {
                self.idle_since = None;
                let id = link.id();
                if !self.sessions.contains_key(&id) {
                    self.next_token += 1;
                    let token = (self.next_token << 20) ^ id;
                    let identity = link.identity().map(str::to_string);
                    self.sessions
                        .insert(id, (link.clone(), Session::new(identity, token)));
                }
                let Some((_, session)) = self.sessions.get_mut(&id) else {
                    return;
                };
                let features: Vec<Arc<dyn WorldFeature>> = self.shared.features.clone();
                let mut cx = Cx {
                    rules: &rules,
                    world: &self.shared.world,
                    now: unix_now(),
                    account: &mut self.account,
                    features: &features,
                    notes: Vec::new(),
                    dirty: false,
                };
                let was_logged_in = session.logged_in();
                let had_deferred = session.has_deferred_family2();
                let outs = match msg.msg() {
                    BAP_WS_REQ => session.on_request(&mut cx, msg.id(), msg.payload()),
                    BAP_SUB_REQ | BAP_UNSUB_REQ => {
                        session.on_subscribe(&mut cx, msg.msg(), msg.id(), msg.payload())
                    }
                    _ => None,
                };
                let (notes, dirty) = (std::mem::take(&mut cx.notes), cx.dirty);
                let logged_in = session.logged_in();
                if !had_deferred && session.has_deferred_family2() {
                    ctx.schedule_after(
                        Duration::from_secs_f64(FAMILY2_DEFER_S),
                        PlayerMsg::Deferred2 {
                            link: id,
                            rules: rules.clone(),
                        },
                    );
                }
                Self::publish_session(&self.shared, session);
                // drop_rejoin_x360 _on_claim is X1's (frontier-host): the claim goes out as "family7_claim" {player, root}
                for root in std::mem::take(&mut session.claims) {
                    if let (Some(bus), Some(player)) = (&self.shared.bus, session.identity.as_ref())
                    {
                        let data =
                            serde_json::json!({"player": player.to_uppercase(), "root": root});
                        bus.publish(WorldEvent::Custom {
                            topic: "family7_claim".into(),
                            data: frontier_instance::Record::Other(frontier_instance::OpaqueValue(
                                Arc::new(data),
                            )),
                        });
                    }
                }
                self.shared.write_notes(link.conn(), notes);
                self.commit(dirty);
                if logged_in && !was_logged_in {
                    if let Some(acc) = &self.account {
                        self.shared
                            .keys
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .insert(acc.account_id, self.key.clone());
                    }
                }
                if logged_in && !was_logged_in && link.identity().is_none() {
                    // a link without an SRX1 identity is filed under the account's XUID once it has logged in
                    if let Some(acc) = &self.account {
                        link.set_xuid(Arc::from(acc.xuid()));
                    }
                }
                let _ = match outs {
                    None => link.respond(&msg, Vec::new(), ReplySource::Unanswered),
                    Some(o) => link.respond(
                        &msg,
                        o.into_iter().map(Self::out_message).collect(),
                        ReplySource::Engine,
                    ),
                };
                // X2b: the gateway tick's queued work, event-driven (bounty events / tower quest tick / income loot), after the reply
                self.run_tick(id, &rules);
            }
            PlayerMsg::Closed { link, rules } => {
                if let Some((handle, mut session)) = self.sessions.remove(&link) {
                    let features: Vec<Arc<dyn WorldFeature>> = self.shared.features.clone();
                    let mut cx = Cx {
                        rules: &rules,
                        world: &self.shared.world,
                        now: unix_now(),
                        account: &mut self.account,
                        features: &features,
                        notes: Vec::new(),
                        dirty: false,
                    };
                    let _ = session.on_close(&mut cx);
                    let (notes, dirty) = (std::mem::take(&mut cx.notes), cx.dirty);
                    Self::publish_session(&self.shared, &mut session);
                    self.shared.write_notes(handle.conn(), notes);
                    self.commit(dirty);
                }
                if self.sessions.is_empty() {
                    self.idle_since = Some(ctx.now());
                    ctx.schedule_after(IDLE_STOP, PlayerMsg::IdleCheck);
                }
            }
            PlayerMsg::Publish { event } => {
                if let Some(bus) = &self.shared.bus {
                    bus.publish(event);
                }
            }
            PlayerMsg::Event { event, rules } => {
                // Y13 (G1 13:09Z, g1g_k0s s005 t00105): a membership event changes this account twice - the instance's member
                // count (the world map, already updated by the service) and the character's activity record (on_activity_event).
                // The service leaves this account's family-2 follow to us: ONE follow after both, as the Python's next
                // `_player_tick` sees them together (before, the service's follow pushed the stale record, then our commit a 2nd).
                if let Some(account) = crate::events::account_of(&event) {
                    self.hold_follow = true;
                    self.on_event(event, &rules);
                    self.hold_follow = false;
                    if let Some(f) = self.shared.follow.get() {
                        // ("": this actor too, as the service did at 318b299 - its own family-7 subscription follows itself)
                        f(account, "");
                    }
                    return;
                }
                // X6b: control.py's character commands (X7's sandbox_character offers)
                if let WorldEvent::Custom { topic, data } = &event {
                    if topic.as_str() == crate::control_cmd::OFFER {
                        if let Some(f) = crate::events::custom_fields(data).cloned() {
                            self.control_offer(&f, &rules);
                        }
                        return;
                    }
                }
                // X6b: wall_x360's reward notice after the clear's loot, its text by whether the daily engram was paid
                if let WorldEvent::Custom { topic, data } = &event {
                    if topic.as_str() == crate::wall::COMPLETE {
                        let f = crate::events::custom_fields(data).cloned();
                        let day_of = |me: &Self, cid: Option<u64>| {
                            cid.and_then(|c| me.account.as_ref()?.character(c))
                                .and_then(crate::items::state)
                                .and_then(|s| s.get(crate::wall::STATE_KEY)?.get("day").cloned())
                        };
                        let cid = f
                            .as_ref()
                            .and_then(|f| f.get("character_id"))
                            .and_then(serde_json::Value::as_u64);
                        let before = day_of(self, cid);
                        self.on_event(event, &rules);
                        let after = day_of(self, cid);
                        if let Some((delay, n)) = f.as_ref().and_then(|f| {
                            crate::wall::reward_notice(f, after.is_some() && after != before)
                        }) {
                            ctx.schedule_after(
                                std::time::Duration::from_secs_f64(delay),
                                PlayerMsg::Publish {
                                    event: WorldEvent::notice(n),
                                },
                            );
                        }
                        return;
                    }
                }
                // activityhost _mm_regroup record_only (X5 publishes "mm_regroup_record"): the timer is the actor's
                if let WorldEvent::Custom { topic, data } = &event {
                    if topic.as_str() == "mm_regroup_record" {
                        if let Some(f) = crate::events::custom_fields(data) {
                            let (Some(cid), Some(activity)) = (
                                f.get("character_id").and_then(serde_json::Value::as_u64),
                                f.get("activity").and_then(serde_json::Value::as_i64),
                            ) else {
                                return;
                            };
                            let after = f
                                .get("after_s")
                                .and_then(serde_json::Value::as_f64)
                                .unwrap_or(75.0)
                                .max(0.0);
                            let left_at = f
                                .get("left_at_ms")
                                .and_then(serde_json::Value::as_f64)
                                .map_or(unix_now(), |m| m / 1000.0);
                            ctx.schedule_after(
                                std::time::Duration::from_secs_f64(after),
                                PlayerMsg::RegroupRecord {
                                    character_id: cid,
                                    activity,
                                    left_at,
                                    rules: rules.clone(),
                                },
                            );
                        }
                        return;
                    }
                }
                self.on_event(event, &rules)
            }
            PlayerMsg::RegroupRecord {
                character_id,
                activity,
                left_at,
                rules,
            } => self.regroup_record(character_id, activity, left_at, &rules),
            PlayerMsg::Follow { account, rules } => self.on_follow(account, &rules),
            PlayerMsg::SharedLoot {
                character_id,
                ev,
                rules,
            } => {
                if self.account.is_some() {
                    self.roll_loot(character_id, vec![ev], &rules);
                }
            }
            PlayerMsg::Tick {
                character_id,
                rules,
            } => {
                let ids: Vec<LinkId> = self
                    .sessions
                    .iter()
                    .filter(|(_, (_, s))| s.character == Some(character_id))
                    .map(|(id, _)| *id)
                    .collect();
                if let Some(id) = ids.into_iter().max() {
                    self.run_tick(id, &rules);
                }
            }
            PlayerMsg::Wake { rules } => {
                let id = self
                    .sessions
                    .iter()
                    .filter(|(_, (_, s))| s.logged_in() && s.character.is_some())
                    .map(|(id, _)| *id)
                    .max();
                if let Some(id) = id {
                    self.run_tick(id, &rules);
                }
            }
            PlayerMsg::DropWake { rules } => {
                self.drop_wake_at = None;
                let ids: Vec<LinkId> = self
                    .sessions
                    .iter()
                    .filter(|(_, (_, s))| s.logged_in() && s.character.is_some())
                    .map(|(id, _)| *id)
                    .collect();
                for id in ids {
                    self.run_tick(id, &rules);
                }
            }
            PlayerMsg::Deferred2 { link, rules } => {
                let features: Vec<Arc<dyn WorldFeature>> = self.shared.features.clone();
                let Some((handle, session)) = self.sessions.get_mut(&link) else {
                    return;
                };
                let mut cx = Cx {
                    rules: &rules,
                    world: &self.shared.world,
                    now: unix_now(),
                    account: &mut self.account,
                    features: &features,
                    notes: Vec::new(),
                    dirty: false,
                };
                let outs = session.family2_deferred(&mut cx, None, true);
                let notes = std::mem::take(&mut cx.notes);
                if session.has_deferred_family2() {
                    ctx.schedule_after(
                        Duration::from_secs_f64(FAMILY2_DEFER_S / 4.0),
                        PlayerMsg::Deferred2 {
                            link,
                            rules: rules.clone(),
                        },
                    );
                }
                let handle = handle.clone();
                self.shared.write_notes(handle.conn(), notes);
                for o in outs {
                    let _ = handle.push(Self::out_message(o));
                }
            }
            PlayerMsg::IdleCheck => {
                if self.sessions.is_empty()
                    && self
                        .idle_since
                        .is_some_and(|t| ctx.now().duration_since(t) >= IDLE_STOP)
                {
                    ctx.stop();
                }
            }
        }
    }
}

impl Actor for PlayerActor {
    type Msg = PlayerMsg;

    fn handle(&mut self, msg: PlayerMsg, ctx: &mut Ctx<Self>) {
        // DROP1: after any message that can change this player's drops (a kill's loot event, a login, a pickup, a tick), the wake
        // for the next drop the fall-back is due to deliver (one armed at a time)
        let rules = msg.rules().cloned();
        self.handle_msg(msg, ctx);
        if let Some(rules) = rules {
            self.arm_drop_wake(ctx, &rules);
        }
    }

    /// R1-8 (X7b's REQUEST, notes/x7b_world_r1_8.patch.md): a panic or a kill ends this player only; its links close so the console
    /// reconnects into a fresh actor (instead of a new, not-logged-in Session on the same link), and server.jsonl says why. A normal
    /// stop (idle) and a closed mailbox (shutdown) change nothing.
    fn stopped(&mut self, why: &Exit) {
        let reason = match why {
            Exit::Panicked(m) => format!("panicked: {m}"),
            Exit::Killed(m) => format!("killed: {m}"),
            Exit::Stopped | Exit::MailboxClosed => return,
        };
        for (link, _) in self.sessions.values() {
            link.close("player actor ended");
        }
        self.shared.log.write(
            "handler",
            frontier_shell::fields![
                ("note", "ws_actor_ended"),
                ("key", self.key.as_str()),
                ("reason", reason),
                ("links", self.sessions.len())
            ],
        );
    }
}

impl PlayerActor {
    /// Membership and the content events that act on the character's activity record (join / leave, a beat's chain,
    /// mission end): applied on the session whose character they name, pushes on that link.
    fn on_activity_event(&mut self, event: &WorldEvent, rules: &Arc<Rules>) {
        let cid = match event {
            WorldEvent::MemberJoined { character_id, .. }
            | WorldEvent::MemberLeft { character_id, .. }
            | WorldEvent::Content(ContentEvent::Chain { character_id, .. })
            | WorldEvent::Content(ContentEvent::MissionEnd { character_id, .. }) => {
                *character_id as u64
            }
            // X8: m4_earth's completion record (C-X6b-1) and ENTER-1's launch_lost reset (X1e's REQUEST), both per character
            WorldEvent::Custom { topic, data }
                if topic.as_str() == crate::session::m4::M4_COMPLETE
                    || topic.as_str() == RESET_CHAINED =>
            {
                match crate::events::custom_fields(data)
                    .and_then(|f| f.get("character_id"))
                    .and_then(serde_json::Value::as_u64)
                {
                    Some(c) => c,
                    None => return,
                }
            }
            _ => return,
        };
        let Some(id) = self
            .sessions
            .iter()
            .filter(|(_, (_, s))| s.character == Some(cid))
            .map(|(id, _)| *id)
            .max()
        else {
            return;
        };
        let features: Vec<Arc<dyn WorldFeature>> = self.shared.features.clone();
        let Some((link, session)) = self.sessions.get_mut(&id) else {
            return;
        };
        let mut cx = Cx {
            rules,
            world: &self.shared.world,
            now: unix_now(),
            account: &mut self.account,
            features: &features,
            notes: Vec::new(),
            dirty: false,
        };
        let result = match event {
            WorldEvent::MemberJoined {
                host_id,
                activity_index,
                ..
            } => {
                session.live_host = Some(*host_id);
                session.activity_joined(
                    &mut cx,
                    (*activity_index >= 0).then_some(i64::from(*activity_index)),
                );
                session.send_member_level(&mut cx);
                crate::moon_loot::send_state(session, &mut cx);
                session.activity_record_auto(&mut cx).map(|mut o| {
                    o.extend(session.p8_stats_tick(&mut cx));
                    o
                })
            }
            WorldEvent::MemberLeft { .. } => {
                session.activity_left(&mut cx);
                Ok(session.p8_stats_tick(&mut cx))
            }
            WorldEvent::Content(ContentEvent::Chain {
                activity,
                noend,
                seconds,
                character_id,
                beat,
            }) => {
                // RAID-CH1 / ENTER-1: a beacon's launch (the raid layer's "beacon:enter:raid:<row>:<seq>") clears a stale chain mark first;
                // X1e ENTER-1: instance_fireteam resets it before every "pt5d:enter:" chain and ENTER-1's relaunch "enter1:retry:"
                if chain_resets_mark(beat) {
                    session.reset_chained(&mut cx, beat);
                }
                let r = session.chain(&mut cx, *activity, false);
                if r.is_ok() && !*noend {
                    // the host link's part (control.queue_host "chain_end"): Lifetime 8 after `seconds`, in the instance
                    let sent = match (session.live_host, cx.world.host_commands.get()) {
                        (Some(h), Some(f)) => f(
                            h,
                            frontier_instance::Command::Feature {
                                name: "chain_end".into(),
                                args: vec![
                                    format!("{seconds}"),
                                    activity.to_string(),
                                    character_id.to_string(),
                                    // X1e: the chain's serial (the host prefers args[3] over its own book)
                                    beat.clone(),
                                ],
                            },
                        ),
                        _ => false,
                    };
                    cx.notes.push(crate::session::Note {
                        name: "ws_chain_end",
                        fields: serde_json::json!({"host_id": session.live_host, "after": seconds, "sent": sent})
                            .as_object()
                            .cloned()
                            .unwrap_or_default(),
                    });
                }
                r
            }
            WorldEvent::Content(ContentEvent::MissionEnd { beat, .. }) => {
                session.mission_end(&mut cx, beat)
            }
            WorldEvent::Custom { topic, data } => {
                if let Some(f) = crate::events::custom_fields(data) {
                    if topic.as_str() == RESET_CHAINED {
                        let why = f
                            .get("why")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("");
                        session.reset_chained(&mut cx, &format!("enter1:launch_lost:{why}"));
                    } else {
                        session.m4_record(&mut cx, f);
                    }
                }
                Ok(Vec::new())
            }
            _ => Ok(Vec::new()),
        };
        Self::publish_session(&self.shared, session);
        let outs = match result {
            Ok(o) => o,
            Err(e) => {
                cx.notes.push(crate::session::Note {
                    name: "ws_event_refused",
                    fields: serde_json::json!({"error": e})
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                });
                Vec::new()
            }
        };
        let (notes, dirty) = (std::mem::take(&mut cx.notes), cx.dirty);
        let link = link.clone();
        self.shared.write_notes(link.conn(), notes);
        self.commit(dirty);
        for o in outs {
            let _ = link.push(Self::out_message(o));
        }
    }

    /// activityhost _mm_regroup record_only: unless the character started another activity after the leave (PF3), the record of
    /// `activity` in orbit (chain "noend" "orbit") on the link holding it.
    fn regroup_record(&mut self, cid: u64, activity: i64, left_at: f64, rules: &Arc<Rules>) {
        let features: Vec<Arc<dyn WorldFeature>> = self.shared.features.clone();
        let Some(id) = self
            .sessions
            .iter()
            .filter(|(_, (_, s))| s.character == Some(cid))
            .map(|(id, _)| *id)
            .max()
        else {
            return;
        };
        let joined = self
            .account
            .as_ref()
            .and_then(|a| a.character(cid))
            .and_then(|c| c.get("activity"))
            .map(|r| {
                (
                    r.get("joined")
                        .and_then(serde_json::Value::as_f64)
                        .unwrap_or(0.0),
                    r.get("index").cloned(),
                )
            });
        let Some((link, session)) = self.sessions.get_mut(&id) else {
            return;
        };
        let mut cx = Cx {
            rules,
            world: &self.shared.world,
            now: unix_now(),
            account: &mut self.account,
            features: &features,
            notes: Vec::new(),
            dirty: false,
        };
        let outs = match joined {
            Some((j, now_in)) if j > left_at => {
                cx.notes.push(crate::session::Note {
                    name: "ah_mm_regroup",
                    fields: serde_json::json!({"character_id": cid, "activity": activity, "skipped": true, "now_in": now_in,
                                               "why": "the member started an activity after the leave: not pulled out"})
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                });
                Vec::new()
            }
            _ => session.chain(&mut cx, activity, true).unwrap_or_default(),
        };
        Self::publish_session(&self.shared, session);
        let (notes, dirty) = (std::mem::take(&mut cx.notes), cx.dirty);
        let link = link.clone();
        self.shared.write_notes(link.conn(), notes);
        self.commit(dirty);
        for o in outs {
            let _ = link.push(Self::out_message(o));
        }
    }

    /// X6b: one "sandbox_character" offer: the first session it names takes it (once per offer id in the process), answers
    /// "sandbox_taken", runs the command (crate::control_cmd) and answers "sandbox_result" (+ chain's "sandbox_queue_host").
    fn control_offer(&mut self, f: &serde_json::Value, rules: &Arc<Rules>) {
        use crate::control_cmd as cc;
        let Some(offer) = f.get("offer").and_then(serde_json::Value::as_u64) else {
            return;
        };
        let player = f
            .get("player")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let cmd = f
            .get("cmd")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        let serial = f
            .get("serial")
            .map(|s| s.as_str().map_or_else(|| s.to_string(), str::to_string))
            .unwrap_or_default();
        let args: Vec<String> = f
            .get("args")
            .and_then(serde_json::Value::as_array)
            .map(|a| {
                a.iter()
                    .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let features: Vec<Arc<dyn WorldFeature>> = self.shared.features.clone();
        let mut ids: Vec<LinkId> = self.sessions.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            let Some((link, session)) = self.sessions.get_mut(&id) else {
                continue;
            };
            let mut cx = Cx {
                rules,
                world: &self.shared.world,
                now: unix_now(),
                account: &mut self.account,
                features: &features,
                notes: Vec::new(),
                dirty: false,
            };
            if !cc::is_for_me(player.as_deref(), session, &cx)
                || !self.shared.world.offers.take(offer)
            {
                continue;
            }
            let publish = |topic: &str, data: serde_json::Value| {
                if let Some(bus) = &self.shared.bus {
                    bus.publish(WorldEvent::Custom {
                        topic: topic.into(),
                        data: frontier_instance::Record::Other(frontier_instance::OpaqueValue(
                            Arc::new(data),
                        )),
                    });
                }
            };
            publish(cc::TAKEN, serde_json::json!({"offer": offer}));
            let done = cc::run(session, &mut cx, &cmd, &args, &serial, player.as_deref());
            if let Some(q) = done.queue_host.clone() {
                publish(cc::QUEUE_HOST, q);
            }
            let mut r =
                serde_json::json!({"offer": offer, "serial": serial, "cmd": cmd, "ok": done.ok});
            r[if done.ok { "result" } else { "error" }] = done.result.clone();
            publish(cc::RESULT, r);
            Self::publish_session(&self.shared, session);
            let (notes, dirty) = (std::mem::take(&mut cx.notes), cx.dirty);
            let link = link.clone();
            self.shared.write_notes(link.conn(), notes);
            self.commit(dirty);
            for o in done.outs {
                let _ = link.push(Self::out_message(o));
            }
            return;
        }
    }

    /// X2b: the world events a session queued (Session::publish), on the bus.
    fn publish_session(shared: &Shared, session: &mut Session) {
        // X8 (C-X6b-2): econ_vendor's NO ROOM notices for the stack clamps of this work (a clamp of another character on this thread
        // goes to that character's account all the same)
        let clamp_notes = session.cap_notices(&shared.world);
        shared.write_notes("worldserver", clamp_notes);
        let Some(bus) = &shared.bus else {
            session.publish.clear();
            session.notices.clear();
            session.delayed_notices.clear();
            return;
        };
        for n in std::mem::take(&mut session.notices) {
            bus.publish(WorldEvent::notice(n));
        }
        // Y10: progression's NOTICE_DELAY_S notices (NEW SUBCLASS after the game's LEVEL UP banner): a timer task, as the Python's
        // threading.Timer (no runtime: shown now)
        for (delay, n) in std::mem::take(&mut session.delayed_notices) {
            match tokio::runtime::Handle::try_current() {
                Ok(rt) => {
                    let bus = bus.clone();
                    // (detached: the JoinHandle is dropped)
                    drop(rt.spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs_f64(delay.max(0.0)))
                            .await;
                        bus.publish(WorldEvent::notice(n));
                    }));
                }
                Err(_) => {
                    bus.publish(WorldEvent::notice(n));
                }
            }
        }
        for (topic, data) in std::mem::take(&mut session.publish) {
            bus.publish(WorldEvent::Custom {
                topic,
                data: frontier_instance::Record::Other(frontier_instance::OpaqueValue(Arc::new(
                    data,
                ))),
            });
        }
    }

    /// DROP1: one DropWake for the soonest pending drop of this player's logged-in links that the fall-back still has to deliver
    /// (the Python ticked a world link every 1 s while drops waited; this actor ticks a link only on its requests, so a quiet player
    /// would wait for the next one). A wake already armed for about that time (or earlier, still ahead) is kept.
    fn arm_drop_wake(&mut self, ctx: &mut Ctx<Self>, rules: &Arc<Rules>) {
        let now = unix_now();
        let due = self
            .sessions
            .values()
            .filter(|(_, s)| s.logged_in())
            .filter_map(|(_, s)| s.drop_fallback_due(rules, self.account.as_ref(), now))
            .reduce(f64::min);
        let Some(due) = due else {
            return;
        };
        // a little after the drop's age reaches the limit, and never sooner than 1 s from now (a due drop the tick could not
        // deliver is marked or cleared by it, so this does not spin)
        let delay = (due + 0.25).max(1.0);
        let at = now + delay;
        if self.drop_wake_at.is_some_and(|w| w > now && w <= at + 0.5) {
            return;
        }
        self.drop_wake_at = Some(at);
        ctx.schedule_after(
            Duration::from_secs_f64(delay),
            PlayerMsg::DropWake {
                rules: rules.clone(),
            },
        );
    }

    /// X2b: Session::tick on one link (worldserver on_tick's `_loot_tick` / `_bounty_tick` parts this server queues itself).
    fn run_tick(&mut self, id: LinkId, rules: &Arc<Rules>) {
        let features: Vec<Arc<dyn WorldFeature>> = self.shared.features.clone();
        let Some((link, session)) = self.sessions.get_mut(&id) else {
            return;
        };
        if !session.logged_in() {
            return;
        }
        let mut cx = Cx {
            rules,
            world: &self.shared.world,
            now: unix_now(),
            account: &mut self.account,
            features: &features,
            notes: Vec::new(),
            dirty: false,
        };
        let mut outs = session.tick(&mut cx);
        // DROP1: worldserver on_tick's `_drop_fallback_tick` (after the loot and bounty parts, as in the Python)
        outs.extend(session.drop_fallback_tick(&mut cx));
        Self::publish_session(&self.shared, session);
        let (notes, dirty) = (std::mem::take(&mut cx.notes), cx.dirty);
        let link = link.clone();
        self.shared.write_notes(link.conn(), notes);
        self.commit(dirty);
        for o in outs {
            let _ = link.push(Self::out_message(o));
        }
    }

    /// Another player's account was committed: `_player_tick` on the sessions whose family-2 subscription follows it.
    fn on_follow(&mut self, account: u64, rules: &Arc<Rules>) {
        let own = self.account.as_ref().map(|a| a.account_id);
        let features: Vec<Arc<dyn WorldFeature>> = self.shared.features.clone();
        let ids: Vec<LinkId> = self
            .sessions
            .iter()
            .filter(|(_, (_, s))| {
                s.follows(own) == Some(account)
                    || s.follows_fireteam() == Some(account)
                    || s.defers_family2(account)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            let Some((link, session)) = self.sessions.get_mut(&id) else {
                continue;
            };
            let mut cx = Cx {
                rules,
                world: &self.shared.world,
                now: unix_now(),
                account: &mut self.account,
                features: &features,
                notes: Vec::new(),
                dirty: false,
            };
            // Y13: a family-2 snapshot that waited for this account's login goes out first (then player_tick has nothing new)
            let mut outs = session.family2_deferred(&mut cx, Some(account), false);
            outs.extend(session.family2_empty_follow(&mut cx, account));
            if session.follows(own) == Some(account) {
                outs.extend(session.player_tick(&mut cx).unwrap_or_default());
            }
            // worldserver _fireteam_tick (event-driven): the followed leader's 702
            if session.follows_fireteam() == Some(account) {
                outs.extend(session.fireteam_tick(&mut cx).unwrap_or_default());
            }
            let notes = std::mem::take(&mut cx.notes);
            let link = link.clone();
            self.shared.write_notes(link.conn(), notes);
            for o in outs {
                let _ = link.push(Self::out_message(o));
            }
        }
    }

    /// Loot events for one of this account's characters: rolled on the gateway session holding it (`_loot_tick`).
    fn roll_loot(&mut self, character_id: i64, evs: Vec<crate::loot::LootIn>, rules: &Arc<Rules>) {
        let features: Vec<Arc<dyn WorldFeature>> = self.shared.features.clone();
        let ids: Vec<LinkId> = self
            .sessions
            .iter()
            .filter(|(_, (_, s))| s.character == Some(character_id as u64))
            .map(|(id, _)| *id)
            .collect();
        // (one roll: the session that logged the character in last, as loot.drain takes the events once)
        if let Some(id) = ids.into_iter().max() {
            if let Some((link, session)) = self.sessions.get_mut(&id) {
                let mut cx = Cx {
                    rules,
                    world: &self.shared.world,
                    now: unix_now(),
                    account: &mut self.account,
                    features: &features,
                    notes: Vec::new(),
                    dirty: false,
                };
                let level_before = session.member_level(&cx);
                let outs = session.on_loot(&mut cx, &evs);
                Self::publish_session(&self.shared, session);
                if session.member_level(&cx) != level_before {
                    session.send_member_level(&mut cx);
                }
                let (notes, dirty) = (std::mem::take(&mut cx.notes), cx.dirty);
                let link = link.clone();
                self.shared.write_notes(link.conn(), notes);
                self.commit(dirty);
                for o in outs {
                    let _ = link.push(Self::out_message(o));
                }
            }
        }
    }

    /// An event for this player's account. Loot (V5's ContentEvent::Loot) is rolled on the gateway session whose
    /// character it names and pushed on that link (worldserver `_loot_tick`); every event also goes to the features.
    fn on_event(&mut self, event: WorldEvent, rules: &Arc<Rules>) {
        if self.account.is_none() {
            return;
        }
        self.on_activity_event(&event, rules);
        let mut loot: Option<(i64, Vec<crate::loot::LootIn>)> = None;
        if let WorldEvent::Content(ContentEvent::Loot(l)) = &event {
            loot = Some((
                l.character_id,
                vec![crate::loot::LootIn::from_event_fr2(l, rules)],
            ));
        }
        if let WorldEvent::Custom { topic, data } = &event {
            if let Some(f) = crate::events::custom_fields(data) {
                loot = crate::econ::custom_event_loot(
                    &mut self.account,
                    &self.shared.world,
                    rules,
                    topic,
                    f,
                    unix_now(),
                );
                if loot.is_some() {
                    self.commit(true);
                }
            }
        }
        if let Some((character_id, evs)) = loot {
            self.roll_loot(character_id, evs, rules);
        }
        let Some(acc) = self.account.as_mut() else {
            return;
        };
        let before = acc.clone();
        for f in &self.shared.features {
            f.on_world_event(&event, acc);
        }
        let changed = self.account.as_ref() != Some(&before);
        self.commit(changed);
    }
}

// ---- the accounts file ----------------------------------------------------------------------------------------

pub enum WriterMsg {
    Dirty,
    Flush,
}

pub struct AccountsWriter {
    world: Arc<World>,
    store: Store,
    path: PathBuf,
    log: Logger,
    written: u64,
    pending: bool,
    reported: bool,
}

impl AccountsWriter {
    pub fn new(world: Arc<World>, store: Store, path: PathBuf, log: Logger) -> AccountsWriter {
        let written = world.book.seq();
        AccountsWriter {
            world,
            store,
            path,
            log,
            written,
            pending: false,
            reported: false,
        }
    }
}

impl Actor for AccountsWriter {
    type Msg = WriterMsg;
    fn handle(&mut self, msg: WriterMsg, ctx: &mut Ctx<Self>) {
        match msg {
            WriterMsg::Dirty => {
                if !self.pending {
                    self.pending = true;
                    ctx.schedule_after(WRITE_DEBOUNCE, WriterMsg::Flush);
                }
            }
            WriterMsg::Flush => {
                self.pending = false;
                if let Some(e) = &self.world.book.info.load_error {
                    // gamestate.Store.save: nothing is written over a file that did not load
                    if !self.reported {
                        self.reported = true;
                        self.log.write(
                            "handler",
                            frontier_shell::fields![
                                ("note", "ws_state_error"),
                                ("error", format!("refusing to save: {} did not load ({e}); fix or move the file, then restart", self.path.display())),
                                ("file", self.path.display().to_string())
                            ],
                        );
                    }
                    return;
                }
                let (doc, seq) = self.world.book.document();
                if seq == self.written {
                    return;
                }
                match self.store.write(self.path.clone(), &doc) {
                    Ok(()) => self.written = seq,
                    Err(e) => {
                        self.log.write(
                            "handler",
                            frontier_shell::fields![
                                ("note", "ws_state_error"),
                                ("error", e.to_string()),
                                ("file", self.path.display().to_string())
                            ],
                        );
                        self.pending = true;
                        ctx.schedule_after(Duration::from_millis(500), WriterMsg::Flush);
                    }
                }
            }
        }
    }
}

/// The document the writer would write now (tests).
pub fn document(world: &World) -> Json {
    world.book.document().0
}

#[cfg(test)]
mod tests {
    #[test]
    fn chain_serials_that_reset_the_mark() {
        for b in [
            "beacon:enter:raid:186:1",
            "pt5d:enter:40:3",
            "enter1:retry:186:2",
        ] {
            assert!(super::chain_resets_mark(b), "{b}");
        }
        for b in ["boss_dead", "sandbox_ctl chain", "lifetime:chain_end"] {
            assert!(!super::chain_resets_mark(b), "{b}");
        }
    }
}
