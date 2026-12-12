//! The lobby's hooks into the rest of the server (frontier_shell::connect::LobbyHooks; lobby_x360's module lookups in the Python):
//! DC1 find_live_owner from the activity host's live members, the FR23-J / ST-8 avoid table (join watchdog, drop-rejoin), and the
//! ST-8 C/D find listener. X1, wave 3.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use frontier_connect::lobby::directory::{Avoid, MatchSession};
use frontier_host::HostService;
use frontier_shell::avoid::AvoidTable;
use frontier_shell::connect::LobbyHooks;

/// An ST-8 C/D listener: `owner`'s find was answered with `sessions` (drop_rejoin `on_find`).
pub type FoundFn = Arc<dyn Fn(&str, &[MatchSession]) + Send + Sync>;

pub struct ServerLobbyHooks {
    pub host: Option<Arc<HostService>>,
    pub avoid: AvoidTable,
    pub found: Vec<FoundFn>,
}

fn now_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

impl LobbyHooks for ServerLobbyHooks {
    fn on_found(&self, owner: &str, sessions: &[MatchSession]) {
        for f in &self.found {
            f(owner, sessions);
        }
    }

    /// None (no filter) without an activity host, as `_live_owners` when activityhost is not loaded.
    fn live_owners(&self) -> Option<HashSet<String>> {
        self.host.as_ref().map(|h| h.registry.live_owners())
    }

    fn avoid(&self, owner: &str) -> Option<Avoid> {
        self.avoid.get(owner, now_s())
    }
}

/// client_error reason 67 (client_error_reasons.json `error.lost_fireteam`)
pub const LOST_FIRETEAM: u64 = 67;

/// Observes the links of the whole server without answering anything (registered as one more service: every service sees every
/// close): gateway closes (worldserver.Engine.on_close, drop_rejoin's `_gw_closed_near`) and the client's error reports in BAP 0xAB
/// (bap_x360 CLIENT_ERROR_HOOKS, drop_rejoin's r33; ET-1's lost_fireteam). 0xAB is forwarded to `inner` (BAP control) unchanged.
pub struct LinkTap {
    pub inner: Arc<dyn frontier_shell::Service>,
    pub drop_rejoin: Option<Arc<frontier_host::drop_rejoin::DropRejoin>>,
    /// ET-1: a reason 67 report marks the console's family-7 claim (fireteams::note_lost_fireteam) for ST-8's stale_family7
    pub world: Arc<frontier_world::World>,
    pub log: Arc<dyn frontier_host::sink::LineSink>,
    /// ServerRE CX1 (S1): the blackbox sees every BAP link close and every 0xAB client error
    pub diag: Option<frontier_host::diag::DiagHandle>,
}

impl LinkTap {
    /// ET-1 (research/playtest/pt_20261029/NOTES_ET1.md; prod 2026-10-29 21:09:47Z): the console says it left its fireteam; its
    /// FIRETEAM_LEADERS entry stays until the gateway link closes, so the PM-1 split would place it into the old leader's instance
    /// (an empty Tower). Recorded only; share.rs's stale_family7 reads it.
    fn lost_fireteam(&self, link: &frontier_shell::LinkHandle, xuid: &str) {
        let now = now_s();
        let Some((aid, claim)) = crate::fireteams::note_lost_fireteam(&self.world, xuid, now)
        else {
            return;
        };
        let leader = self.world.fireteams().leaders.get(&aid).copied();
        self.log.line(
            link.conn(),
            frontier_host::adapter::Line::new("fireteam_instance")
                .f("what", "lost_fireteam")
                .f("account_id", aid)
                .f("leader", leader.map_or(serde_json::Value::Null, serde_json::Value::from))
                .f(
                    "claim_age_s",
                    claim.map_or(serde_json::Value::Null, |(_, t)| (((now - t) * 10.0).round() / 10.0).into()),
                )
                .f(
                    "hint",
                    "ET-1: client_error reason 67 (error.lost_fireteam): with stale_family7 its family-7 entry no longer \
                     counts for the split / beacon / regroup followers (until its next claim)",
                ),
        );
    }
}

impl frontier_shell::Service for LinkTap {
    fn name(&self) -> &str {
        "link_tap"
    }
    fn handle(&self, link: &frontier_shell::LinkHandle, msg: frontier_shell::BapMessage) {
        if msg.msg() == 0xAB {
            if let (Some(x), Some(r)) = (
                link.xuid(),
                frontier_connect::bap::link::client_error_report(msg.payload()),
            ) {
                if let Some(d) = &self.drop_rejoin {
                    d.on_client_error(&x, r.reason, now_s());
                }
                if r.reason == Some(LOST_FIRETEAM) {
                    self.lost_fireteam(link, &x);
                }
                if let Some(d) = &self.diag {
                    d.client_error(&x, link.conn(), r.state, r.reason, r.activity);
                }
            }
        }
        self.inner.handle(link, msg);
    }
    fn link_closed(&self, link: &frontier_shell::LinkHandle, why: &str) {
        if link.role() == Some(frontier_connect::bap::signin::Role::Gateway) {
            if let (Some(x), Some(d)) = (link.xuid(), &self.drop_rejoin) {
                d.gateway_closed(&x, now_s());
            }
        }
        if let Some(d) = &self.diag {
            let role = match link.role() {
                Some(frontier_connect::bap::signin::Role::ActivityHost) => {
                    frontier_host::diag::ROLE_AH
                }
                _ => frontier_host::diag::ROLE_BAP,
            };
            d.link_closed(link.xuid().as_deref(), link.conn(), role, why);
        }
    }
}

/// ServerRE CX1 (S1): the raw service (the Demonware lobby) with the blackbox told of every close of a stream that has a gateway
/// identity (I7's link_closes role "lobby": the XTB1 title return closes the lobby first, the gateway BAP link 0.35 s later).
pub struct RawTap {
    pub inner: Arc<dyn frontier_shell::services::RawService>,
    pub diag: frontier_host::diag::DiagHandle,
}

struct RawTapSession {
    inner: Box<dyn frontier_shell::services::RawSession>,
    diag: frontier_host::diag::DiagHandle,
    xuid: Option<Arc<str>>,
    conn: Arc<str>,
}

impl frontier_shell::services::RawSession for RawTapSession {
    fn on_data(&mut self, data: &[u8]) -> Vec<frontier_shell::services::RawAction> {
        self.inner.on_data(data)
    }
    fn on_close(&mut self, why: &str) {
        self.inner.on_close(why);
        if self.xuid.is_some() {
            self.diag.link_closed(
                self.xuid.as_deref(),
                &self.conn,
                frontier_host::diag::ROLE_LOBBY,
                why,
            );
        }
    }
}

impl frontier_shell::services::RawService for RawTap {
    fn open(
        &self,
        conn: &frontier_shell::services::ConnInfo,
        sink: frontier_shell::services::RawSink,
    ) -> Box<dyn frontier_shell::services::RawSession> {
        Box::new(RawTapSession {
            inner: self.inner.open(conn, sink),
            diag: self.diag.clone(),
            xuid: conn.identity.clone(),
            conn: conn.conn.clone(),
        })
    }
}

/// ServerRE CX1 (S1): the notice port's router with the blackbox told of each player's `where` replies (I7 last_where).
pub struct NoticeTap {
    pub inner: Arc<dyn frontier_shell::services::NoticeRouter>,
    pub diag: frontier_host::diag::DiagHandle,
}

impl frontier_shell::services::NoticeRouter for NoticeTap {
    fn on_line(&self, conn: &frontier_shell::notice::NoticeConn, msg: serde_json::Value) {
        if let Some(p) = conn.player() {
            self.diag.notice_line(&p, &msg);
        }
        self.inner.on_line(conn, msg);
    }
    fn on_hello(&self, conn: &frontier_shell::notice::NoticeConn) {
        self.inner.on_hello(conn);
    }
    fn on_close(&self, conn: &frontier_shell::notice::NoticeConn) {
        self.inner.on_close(conn);
    }
}

/// Notices from instance features (frontier_instance::Notice as WorldEvent::notice; the Python's notice_x360.show_for(engine, ...)):
/// the account's XUID from the accounts view, then the hub's show (or cancel). Runs on the publisher's thread: the hub's send is a
/// non-blocking queue push.
pub fn route_notices(
    bus: &frontier_actor::EventBus<frontier_instance::WorldEvent>,
    hub: frontier_shell::NoticeHub,
    accounts: Arc<dyn frontier_shell::accounts::AccountLookup>,
) -> frontier_actor::Subscription {
    let r = frontier_actor::Recipient::from_sink(
        "notice_route",
        move |ev: frontier_instance::WorldEvent| {
            if let Some(n) = ev.as_notice() {
                if let Some(o) = accounts.owner(n.account_id) {
                    if n.cancel {
                        hub.cancel(&o.xuid, Some(&n.nid));
                    } else {
                        hub.show(
                            &o.xuid,
                            &n.nid,
                            &n.title,
                            &n.sub,
                            n.countdown_s,
                            n.ttl_s,
                            "default",
                            n.cls.as_deref(),
                        );
                    }
                }
            }
        },
    );
    bus.subscribe_filtered(r, |ev| ev.as_notice().is_some())
}
