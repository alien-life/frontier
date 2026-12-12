//! What the social services read from the rest of the server: accounts, characters, activity-host instances, fireteams, the
//! invite broker, the control queues. frontier-server implements [`SocialFacts`] over frontier-world, frontier-host's
//! registry and its broker (X1's wiring); the tests implement it over a scripted world.
//!
//! The Python read these straight out of module globals (gamestate.STORE, activityhost.INSTANCES, worldserver.FIRETEAM_LEADERS,
//! fireteam_broker.ACTIVE, control.QUEUES); every view here names the global it replaces. Calls must not block (short critical
//! sections only): they run on notice readers and the admin / chat tasks.

use serde_json::{Map, Value};

/// One character of an account (gamestate.Account.characters[i]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CharacterView {
    pub id: i64,
    pub name: Option<String>,
    /// 0 titan, 1 hunter, 2 warlock (the stored "class")
    pub class: Option<i64>,
    /// items.character_level(char), else items.level
    pub level: Option<i64>,
    pub selected_t: f64,
    pub profile_t: f64,
    /// The 60 bytes of the newest 702's fireteam session (profile +0x20 +0x3F0 +0 +4), as stored; None when absent / short.
    pub session: Option<Vec<u8>>,
}

/// One account (gamestate.Account).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AccountView {
    pub account_id: i64,
    /// the first 8 bytes of the platform id, upper hex
    pub xuid: String,
    pub characters: Vec<CharacterView>,
}

impl AccountView {
    /// admin_x360 / chat_x360 `_current_char`: the newest selected_t, then profile_t (chat's `max(reversed(...))` = the
    /// first of equals counted from the end; admin's plain `max` = the first from the start).
    pub fn current(&self, from_end: bool) -> Option<&CharacterView> {
        let key = |c: &CharacterView| (c.selected_t, c.profile_t);
        let mut best: Option<&CharacterView> = None;
        let iter: Box<dyn Iterator<Item = &CharacterView>> = if from_end {
            Box::new(self.characters.iter().rev())
        } else {
            Box::new(self.characters.iter())
        };
        for c in iter {
            match best {
                Some(b) if key(c) <= key(b) => {}
                _ => best = Some(c),
            }
        }
        best
    }
}

/// A live member of an instance (activityhost's member engine).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemberView {
    pub index: Option<i64>,
    /// the account's XUID (account_id -> platform id), else the gateway identity (admin_x360 `_member_xuid`)
    pub xuid: Option<String>,
    /// the gateway-bound XUID of the member's link (Engine.identity, SRX1), when the gateway named one
    pub identity: Option<String>,
    /// the member's character as the instance holds it (m.character)
    pub character: Option<CharacterView>,
    /// the member's bubble (inst_bubble: its last snapshot's), None until the first
    pub bubble: Option<i64>,
    pub machine: Option<[u8; 8]>,
}

/// A reservation held by an instance (inst.reserved).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReservedView {
    pub index: Option<i64>,
    pub machine: [u8; 8],
    pub by: Option<Value>,
    pub age_s: Option<f64>,
}

/// One activity-host instance (activityhost.INSTANCES[key]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InstanceView {
    /// the registry's id (the Python's id(inst): a key can come back as a new instance)
    pub id: u64,
    /// the key in its list form (["activity", 40] / ["activity", 40, 1] / ["scenario", name] ...)
    pub key: Value,
    /// manager["activity_index"], else key[1] of an "activity" key
    pub activity_index: Option<i64>,
    pub host_id: u64,
    /// unix s at creation (chat's newest-instance-wins order; admin's age)
    pub created: f64,
    /// launches under way into it (len(inst.pending))
    pub pending: usize,
    pub members: Vec<MemberView>,
    pub reserved: Vec<ReservedView>,
}

/// The broker's answer to an admin invite (fireteam_broker.Broker.admin_invite): (code, body, invite bytes).
#[derive(Debug, Clone, PartialEq)]
pub struct InviteAnswer {
    pub code: u16,
    pub body: Map<String, Value>,
    pub invite: Option<Vec<u8>>,
}

/// Which control queue a command goes to (sre_server/control.py QUEUES).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueKind {
    /// a host-link command (transfer, ...)
    Host,
    /// a character command (chain, ...)
    Character,
}

/// A command for the control queues (control.queue_host / queue_character).
#[derive(Debug, Clone, PartialEq)]
pub struct QueuedCommand {
    pub serial: String,
    pub cmd: String,
    pub args: Vec<String>,
    /// the character id the command is for (control's "player")
    pub player: String,
    pub from_beat: Option<String>,
}

pub trait SocialFacts: Send + Sync + 'static {
    /// gamestate.STORE.accounts()
    fn accounts(&self) -> Vec<AccountView>;
    /// gamestate.STORE.peek(platform id of `xuid`)
    fn account(&self, xuid: &str) -> Option<AccountView> {
        let x = xuid.to_ascii_uppercase();
        self.accounts().into_iter().find(|a| a.xuid == x)
    }
    /// gamestate.STORE.by_id
    fn account_by_id(&self, account_id: i64) -> Option<AccountView> {
        self.accounts()
            .into_iter()
            .find(|a| a.account_id == account_id)
    }
    /// activityhost.INSTANCES (live members only: inst.live(), not left)
    fn instances(&self) -> Vec<InstanceView>;
    /// worldserver.FIRETEAM_LEADERS as (member account, leader account) pairs
    fn fireteam_leaders(&self) -> Vec<(i64, i64)> {
        Vec::new()
    }
    /// instance_fireteam_x360 `_fireteam_accounts(leader_of(aid))` when that layer runs (chat's server fireteam); None = the
    /// layer is off (chat then reads FIRETEAM_LEADERS)
    fn fleet_fireteam(&self, _account_id: i64) -> Option<Vec<i64>> {
        None
    }
    /// roster_x360.gamertag when the roster layer runs (its names file first); None = not installed
    fn roster_gamertag(&self, _xuid: &str) -> Option<String> {
        None
    }
    /// XUIDs of gateway connections with a character seen within 120 s (control.STATUS "gateway" rows; admin `online`)
    fn gateway_online(&self) -> Vec<String> {
        Vec::new()
    }
    /// pvp_match_x360.pvp_rows (chat's CRUCIBLE label)
    fn pvp_rows(&self) -> Vec<i64> {
        Vec::new()
    }
    /// fireteam_broker.ACTIVE (or the roster's broker) is there
    fn has_broker(&self) -> bool {
        false
    }
    /// Broker.admin_invite(host, invitee, deliver, force); None = no broker
    fn admin_invite(
        &self,
        _host: &str,
        _invitee: &str,
        _deliver: &str,
        _force: bool,
    ) -> Option<InviteAnswer> {
        None
    }
    /// Broker.invited_by(claimant, leader); None = no broker
    fn invited_by(&self, _claimant: &str, _leader: &str) -> Option<bool> {
        None
    }
    /// admin_x360 `_drop_invite`: Broker.forget(invitee, why, instance_id) and the launcher's ready copy with that etag
    fn drop_invite(&self, _invitee: &str, _etag: Option<&str>, _instance_id: u64) -> bool {
        false
    }
    /// control.queue_host / queue_character; false = no control queue in this server
    fn queue_command(&self, _kind: QueueKind, _cmd: QueuedCommand) -> bool {
        false
    }

    /// instance_beacon_x360's raid phase of this player's link (`_raid_phase_of`), when the raid layer runs: the phase id
    fn raid_phase(&self, _xuid: &str) -> Option<String> {
        None
    }
    /// the instance's xdr_raid_done holds this phase (its boss is dead)
    fn raid_done(&self, _instance_id: u64, _phase: &str) -> bool {
        false
    }
    /// boss_actor_end's xdr_bae_ended of the instance: the first ended boss, if any
    fn boss_ended(&self, _instance_id: u64) -> Option<String> {
        None
    }
    /// instance resets are possible on this server (the Python: instance_beacon_x360 is loaded)
    fn can_reset(&self) -> bool {
        false
    }
    /// The restart of chat_cmd_x360 `fire_reset` (instance_beacon_x360 raid_restart for a raid phase, else _launch_targets with the
    /// spec the fireteam arrived with, else the plain row): None = this server cannot reset instances (the Python without
    /// instance_beacon: "unavailable"). `by` = "reset:<xuid>".
    fn reset_instance(
        &self,
        _instance_id: u64,
        _requester: &str,
        _by: &str,
        _raid_delay_s: f64,
    ) -> Option<ResetOutcome> {
        None
    }
    /// The /give path (gift_items.py's order on the player's world link); None = not available on this server
    fn give_item(
        &self,
        _to: &str,
        _query: &str,
        _n: i64,
        _by: &str,
    ) -> Option<Result<GiftOutcome, String>> {
        None
    }
}

/// What a reset did (chat_cmd_x360 fire_reset: how = raid_restart | launch_targets, ok, extra fields for the softlock line).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResetOutcome {
    pub ok: bool,
    pub how: String,
    pub extra: Map<String, Value>,
}

/// A gift placed (chat_cmd_x360 give: the gift id, the item index and name).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GiftOutcome {
    pub gift: String,
    pub index: i64,
    pub name: String,
}
