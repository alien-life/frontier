//! frontier_social::facts::SocialFacts over this server (X4's request 06:58Z; X1c): accounts and characters from frontier-world's book
//! (gamestate.STORE), instances from frontier-host's registry (activityhost.INSTANCES: members with their snapshot bubble and gateway
//! identity, reservations), FIRETEAM_LEADERS from the World, the invite broker (fireteam_x360's or the roster's), the control queues
//! as the Rust paths that replace them (a character "chain" = ContentEvent::Chain on the bus; a host "transfer" for a character = a
//! Command::Transfer of that member into its instance), the raid layer's phase by the instance's row, and the instance reset
//! (chat_cmd_x360 fire_reset: the raid restart in a raid phase, else a chain of every member into the row).
//! X7: `can_reset` (instance_beacon_x360 composed) and `give_item` (chat_cmd_x360 /give = frontier_world::gifts::give_item over the
//! WorldServer's book and the Rules of the current settings; the delivery is the receiver's world link's, X2-16).

use std::sync::Arc;

use frontier_actor::EventBus;
use frontier_instance::{Command, ContentEvent, OrderTargets, TransferSpec, WorldEvent};
use frontier_social::facts::{
    AccountView, CharacterView, GiftOutcome, InstanceView, InviteAnswer, MemberView, QueueKind,
    QueuedCommand, ReservedView, ResetOutcome, SocialFacts,
};
use frontier_world::{AccountsRead, World};
use serde_json::{json, Map, Value as J};

pub struct ServerFacts {
    pub world: Arc<World>,
    pub host: Option<Arc<frontier_host::HostService>>,
    pub broker: Option<Arc<crate::broker::Broker>>,
    pub roster: Option<Arc<crate::roster::Roster>>,
    pub bus: EventBus<WorldEvent>,
    pub pvp_rows: Vec<i64>,
    /// the Rules of the live settings (/give; None = /give off)
    pub rules: Option<Arc<crate::rules_cache::RulesCache>>,
    /// instance_beacon_x360.py is composed (chat_cmd `_beacon()` is not None): resets are possible
    pub beacon: bool,
}

/// pvp_match_x360.pvp_rows(xdr_pvp_scenarios_dir or None): the playlist rows of variants.json and the `activities` of every scenario
/// directory under xdr_pvp_scenarios_dir (relative to the content root), else XeniaDestiny/server/scenarios_pvp beside destiny_re/.
/// chat_x360 `_is_pvp` (the CRUCIBLE label, /reset-instance's "crucible" refusal) and KBM D2's Crucible input line use these rows.
pub fn pvp_rows_of(bap: &Map<String, J>) -> Vec<i64> {
    let base = frontier_host::content_root(bap);
    let root = match bap
        .get("xdr_pvp_scenarios_dir")
        .and_then(J::as_str)
        .filter(|d| !d.is_empty())
    {
        Some(d) if std::path::Path::new(d).is_absolute() => std::path::PathBuf::from(d),
        Some(d) => base.join(d),
        None => base
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .join("XeniaDestiny/server/scenarios_pvp"),
    };
    frontier_host::share::pvp_rows(&root)
        .into_iter()
        .map(i64::from)
        .collect()
}

fn now_s() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn character_view(c: &Map<String, J>) -> CharacterView {
    CharacterView {
        id: c.get("id").and_then(J::as_i64).unwrap_or(0),
        name: c.get("name").and_then(J::as_str).map(str::to_string),
        class: c.get("class").and_then(J::as_i64),
        level: frontier_world::items::character_level(c)
            .or_else(|| c.get("level").and_then(J::as_i64)),
        selected_t: c.get("selected_t").and_then(J::as_f64).unwrap_or(0.0),
        profile_t: c.get("profile_t").and_then(J::as_f64).unwrap_or(0.0),
        session: crate::fireteams::session_of(c).map(|p| p.session.to_vec()),
    }
}

fn account_view(a: &frontier_world::Account) -> AccountView {
    AccountView {
        account_id: a.account_id as i64,
        xuid: a.xuid(),
        characters: a.characters.iter().map(character_view).collect(),
    }
}

impl ServerFacts {
    fn character(&self, account: Option<i64>, character: Option<i64>) -> Option<CharacterView> {
        let a = self.world.book.by_id(account? as u64)?;
        a.character(character? as u64).map(character_view)
    }

    fn members_of(
        &self,
        instance_id: u64,
    ) -> Option<(u64, Option<i32>, Vec<frontier_host::service::MemberFacts>)> {
        let f = self
            .host
            .as_ref()?
            .registry
            .facts_of_instance(instance_id)?;
        Some((f.host_id, f.activity_index, f.members))
    }

    fn chain(&self, character: i64, row: i64, seconds: f32, beat: &str) {
        self.bus.publish(WorldEvent::Content(ContentEvent::Chain {
            character_id: character,
            activity: row,
            seconds,
            noend: false,
            beat: beat.into(),
        }));
    }
}

impl SocialFacts for ServerFacts {
    fn accounts(&self) -> Vec<AccountView> {
        self.world
            .book
            .accounts()
            .iter()
            .map(|a| account_view(a))
            .collect()
    }

    fn instances(&self) -> Vec<InstanceView> {
        let Some(h) = &self.host else {
            return Vec::new();
        };
        h.registry
            .all_facts()
            .into_iter()
            .map(|f| {
                let key = f.key.to_json();
                let activity_index = f.activity_index.map(i64::from).or_else(|| match &f.key {
                    frontier_host::InstKey::Activity { index, .. } => Some(i64::from(*index)),
                    _ => None,
                });
                let members = f
                    .members
                    .iter()
                    .map(|m| {
                        let acc = m.account_id.and_then(|a| self.world.book.by_id(a as u64));
                        MemberView {
                            index: m.member_index.map(i64::from),
                            xuid: acc.as_ref().map(|a| a.xuid()).or_else(|| m.xuid.clone()),
                            identity: m.xuid.clone(),
                            character: self.character(m.account_id, m.character_id),
                            bubble: m.bubble.map(i64::from),
                            machine: m.machine,
                        }
                    })
                    .collect();
                InstanceView {
                    id: f.id,
                    key,
                    activity_index,
                    host_id: f.host_id,
                    created: f.created,
                    pending: f.pending,
                    members,
                    reserved: f
                        .reservations
                        .iter()
                        .map(|(i, m, _)| ReservedView {
                            index: Some(i64::from(*i)),
                            machine: *m,
                            by: None,
                            age_s: None,
                        })
                        .collect(),
                }
            })
            .collect()
    }

    fn fireteam_leaders(&self) -> Vec<(i64, i64)> {
        self.world
            .fireteams()
            .leaders
            .iter()
            .map(|(m, l)| (*m as i64, *l as i64))
            .collect()
    }

    fn roster_gamertag(&self, xuid: &str) -> Option<String> {
        let r = self.roster.as_ref()?;
        Some(r.gamertag(xuid, &r.names()))
    }

    fn pvp_rows(&self) -> Vec<i64> {
        self.pvp_rows.clone()
    }

    fn has_broker(&self) -> bool {
        self.broker.is_some()
    }

    fn admin_invite(
        &self,
        host: &str,
        invitee: &str,
        deliver: &str,
        force: bool,
    ) -> Option<InviteAnswer> {
        let b = self.broker.as_ref()?;
        let (code, body, inv) = b.admin_invite(host, invitee, deliver, force, now_s());
        Some(InviteAnswer {
            code,
            body,
            invite: inv.map(|i| i.to_vec()),
        })
    }

    fn invited_by(&self, claimant: &str, leader: &str) -> Option<bool> {
        Some(self.broker.as_ref()?.invited_by(claimant, leader, now_s()))
    }

    fn drop_invite(&self, invitee: &str, etag: Option<&str>, instance_id: u64) -> bool {
        let Some(b) = &self.broker else {
            return false;
        };
        let a = b.forget(invitee, "admin command timed out", Some(instance_id));
        let r = b.take_ready(&invitee.to_uppercase(), etag).is_some();
        a || r
    }

    fn queue_command(&self, kind: QueueKind, cmd: QueuedCommand) -> bool {
        let Ok(character) = cmd.player.trim().parse::<i64>() else {
            return false;
        };
        match (kind, cmd.cmd.as_str()) {
            (QueueKind::Character, "chain") => {
                let Some(row) = cmd.args.first().and_then(|a| a.parse::<i64>().ok()) else {
                    return false;
                };
                let secs = cmd
                    .args
                    .get(1)
                    .and_then(|a| a.parse::<f32>().ok())
                    .unwrap_or(2.0);
                self.chain(character, row, secs, &cmd.serial);
                true
            }
            (QueueKind::Host, "transfer") => {
                let (Some(h), Some(bubble)) = (
                    &self.host,
                    cmd.args.first().and_then(|a| a.parse::<u8>().ok()),
                ) else {
                    return false;
                };
                let zone = cmd
                    .args
                    .get(1)
                    .and_then(|z| u32::from_str_radix(z, 16).ok());
                let found = h.registry.all_facts().into_iter().find_map(|f| {
                    f.members
                        .iter()
                        .find(|m| m.character_id == Some(character))
                        .map(|m| (f.host_id, m.link))
                });
                let Some((host_id, link)) = found else {
                    return false;
                };
                h.command(
                    host_id,
                    Command::Transfer(TransferSpec {
                        bubble,
                        zone,
                        targets: OrderTargets::Links(vec![link]),
                        targeted: true,
                        delay_ms: 0,
                        settle_ms: None,
                    }),
                )
            }
            _ => false,
        }
    }

    fn raid_phase(&self, xuid: &str) -> Option<String> {
        let h = self.host.as_ref()?;
        let raid = h.raid.as_ref()?;
        let f = h.registry.facts_of_xuid(xuid)?;
        let row = f.activity_index?;
        raid.spec
            .phases
            .iter()
            .find(|p| p.row == i64::from(row))
            .map(|p| p.id.clone())
    }

    /// instance_beacon_x360's xdr_raid_done of the instance (frontier-host Registry, X1d a80935f): /reset-instance's boss_dead
    /// refusal in a raid phase.
    fn raid_done(&self, instance_id: u64, phase: &str) -> bool {
        self.host
            .as_ref()
            .is_some_and(|h| h.registry.raid_done(instance_id, phase))
    }

    /// boss_actor_end's first ended boss of the instance (Registry, X1d a80935f): /reset-instance's boss_dead refusal.
    fn boss_ended(&self, instance_id: u64) -> Option<String> {
        self.host.as_ref()?.registry.boss_ended(instance_id)
    }

    fn can_reset(&self) -> bool {
        self.beacon && self.host.is_some()
    }

    /// chat_cmd_x360 give: find_item + the gift ledger (chat_gifts<sfx>.json); delivered on the receiver's world link at its next tick.
    fn give_item(
        &self,
        to: &str,
        query: &str,
        n: i64,
        by: &str,
    ) -> Option<Result<GiftOutcome, String>> {
        let rules = self.rules.as_ref()?.get()?;
        Some(
            frontier_world::gifts::give_item(&self.world, &rules, to, query, n, by, now_s())
                .map(|(gift, index, name)| GiftOutcome { gift, index, name }),
        )
    }

    fn reset_instance(
        &self,
        instance_id: u64,
        _requester: &str,
        by: &str,
        raid_delay_s: f64,
    ) -> Option<ResetOutcome> {
        let h = self.host.as_ref()?;
        let (host_id, row, members) = self.members_of(instance_id)?;
        let raid = h.raid.as_ref().and_then(|r| {
            let row = i64::from(row?);
            r.spec
                .phases
                .iter()
                .find(|p| p.row == row)
                .map(|p| p.id.clone())
        });
        if let Some(phase) = raid {
            // instance_beacon raid_restart in the instance (RaidFeature: Command "raid_reset")
            let ok = h.command(
                host_id,
                Command::Feature {
                    name: "raid_reset".into(),
                    args: vec![json!({"by": by, "delay_s": raid_delay_s}).to_string()],
                },
            );
            let mut extra = Map::new();
            extra.insert("phase".into(), json!(phase));
            return Some(ResetOutcome {
                ok,
                how: "raid_restart".into(),
                extra,
            });
        }
        let row = i64::from(row?);
        // _launch_targets with the plain row: one chain per live member, launch_stagger 1 s apart in the Python (here at once,
        // each with HELL-3's lead: chain_s = max(3, 1 * (n - 1) + 1.5))
        let n = members.len();
        let chain_s = if n >= 2 {
            3.0f32.max((n - 1) as f32 + 1.5)
        } else {
            3.0
        };
        let mut chains = 0;
        for m in &members {
            if let Some(c) = m.character_id {
                self.chain(c, row, chain_s, &format!("{by}:{row}"));
                chains += 1;
            }
        }
        let mut extra = Map::new();
        extra.insert("row".into(), json!(row));
        extra.insert("chains".into(), json!(chains));
        Some(ResetOutcome {
            ok: chains > 0,
            how: "launch_targets".into(),
            extra,
        })
    }
}
