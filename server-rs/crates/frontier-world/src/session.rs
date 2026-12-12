//! One gateway link's WorldServer: a port of worldserver.Engine (per connection) with gamestate.Connection. Sans-IO: a
//! decoded BAP message in, the `Out`s to send (pushes first, the reply last) and log notes out; the clock is an input.
//!
//! References: destiny_re/server/sre_server/worldserver.py (Engine.on_request / on_subscribe / on_close and the
//! `_reply_*` handlers), game/WORLDSERVER.md (layouts), items.py / tools/char_gen.py (object members).

#![allow(clippy::too_many_arguments)] // (the handlers mirror worldserver.py's signatures)

use std::collections::{BTreeMap, HashMap};

use frontier_codec::{queuez_update, Handle, QueuezFamily, QueuezObject, Value};
use serde_json::{json, Map, Value as Json};

use crate::config::{int_of, number as py_number, settings_seed, truthy};
use crate::feature::WorldFeature;
use crate::items::{self, ItemOptions};
use crate::model::{char_id, char_int, hex, xuid_platform_id, Account, AccountsRead};
use crate::pyjson::{self, log_json};
use crate::rules::{
    code_only, object_class, status_pair, status_s64, vendor_unlocks, Rules, World, UNIVERSE_ROOT,
};

pub const BAP_WS_REQ: u16 = 0x0A;
pub const BAP_WS_RSP: u16 = 0x0B;
pub const BAP_SUB_REQ: u16 = 0x0C;
pub const BAP_SUB_RSP: u16 = 0x0D;
pub const BAP_UNSUB_REQ: u16 = 0x0E;
pub const BAP_UNSUB_RSP: u16 = 0x0F;
pub const BAP_PUSH: u16 = 0x7B;
pub const FAMILY_PEER: u8 = 0;
pub const FAMILY_INSPECT: u8 = 1;
pub const FAMILY_PLAYER: u8 = 2;
pub const FAMILY_ROSTER: u8 = 3;
pub const FAMILY_SELF: u8 = 4;
pub const FAMILY_FIRETEAM: u8 = 7;

const ACCOUNT_PROFILE_OFFSET: u32 = 0x68;
const ACCOUNT_SELECTED_OFFSET: u32 = 0x60;
const CHARACTER_PROFILE_OFFSET: u32 = 0x18E8;
const PROFILE_DESTINATION: u32 = 0x20;
const PROFILE_LOCATION: u32 = 0x480;
const PROFILE_SESSION: u32 = 0x3F0;
const CHARACTER_UNLOCKS: u32 = 0x3BC0;
const ACCOUNT_UNLOCKS: u32 = 0x12A8;
const ACCOUNT_UNLOCKS_B: u32 = 0x16A8;
const CHARACTER_FLAGS_BLOCK: u32 = 0x52F0;
const ALL_ACTIVITIES_BOOL: u32 = 0x9C;
const STAT_OVERRIDE: u32 = 0xC;
const CHARACTER_ACTIVITY: u32 = 0x18D8;
const SHADER_SLOT_FLAG: i64 = 454;
const SHADER_UNLOCK_NODES: [i64; 3] = [1473, 1474, 1680];
const SUBCLASS_GATE_NODE: i64 = 1616;
const UNIVERSE_MAX: usize = 20;
const MAX_CHARACTERS: usize = 10;
const FIRETEAM_GROUP_TAG: u64 = 0x47 << 56;
const FAMILY2_OPEN_SLOTS: (i64, i64) = (2, 2);

/// One message for the client (worldserver.Out): BAP type, id, status (None for a push), payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Out {
    pub msg: u16,
    pub id: u32,
    pub status: Option<u16>,
    pub payload: Vec<u8>,
}

/// A server.jsonl `handler` line: the Python's note name and fields (None fields left out, as bap.py's log()).
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub name: &'static str,
    pub fields: Map<String, Json>,
}

/// What one input may use: the immutable rules, the shared world, the player's own account, the clock, the log.
pub struct Cx<'a> {
    pub rules: &'a Rules,
    pub world: &'a World,
    pub now: f64,
    /// the player's account (owned by its PlayerActor; None before a 503)
    pub account: &'a mut Option<Account>,
    pub features: &'a [std::sync::Arc<dyn WorldFeature>],
    pub notes: Vec<Note>,
    /// the account changed: commit it (worldserver `_save`)
    pub dirty: bool,
}

impl Cx<'_> {
    pub fn log(&mut self, name: &'static str, fields: Json) {
        let mut m = match fields {
            Json::Object(m) => m,
            _ => Map::new(),
        };
        m.retain(|_, v| !v.is_null());
        self.notes.push(Note { name, fields: m });
    }
    fn save(&mut self) {
        self.dirty = true;
    }
    fn now_int(&self) -> i64 {
        self.now as i64
    }
}

macro_rules! fields {
    ($($k:expr => $v:expr),* $(,)?) => {{
        #[allow(unused_mut)]
        let mut m = serde_json::Map::new();
        $( m.insert($k.to_string(), serde_json::json!($v)); )*
        serde_json::Value::Object(m)
    }};
}

#[derive(Clone, Debug, Default)]
struct Sub {
    family: u8,
    root: u64,
    version: i32,
    snapshot_sent: bool,
}

type PushResult = Result<(Out, i32), String>;
/// Y13: how long a family-2 snapshot for another player waits for that player's account to appear (`Session::f2_deferred`).
pub const FAMILY2_DEFER_S: f64 = 2.0;
/// Y13: the signature recorded for an empty family-2 snapshot (no object's signature equals it)
const EMPTY_F2_SIG: &str = "<empty>";
/// (family, version) of the pushes an answer sent.
pub type Pushed = Vec<(u8, i32)>;
/// (definition, object id, value; None = remove the object) of one queuez update.
pub type Objects = Vec<(Handle, u64, Option<Value>)>;

/// gamestate.Connection + the Engine's per-connection fields.
#[derive(Default)]
pub struct Session {
    /// X2b: loot events of this server's own world events (econ_income rows of bounty_turn_in / dismantle), applied at tick()
    pub pending_loot: Vec<crate::loot::LootIn>,
    /// X2b: family-7 claims (subscribes) of this link not yet published as "family7_claim" (drop_rejoin's _on_claim, X1's)
    pub claims: Vec<u64>,
    /// X2b: world events this session's work produced, published by the PlayerActor ("loot_grant" for X4's reward notices)
    pub publish: Vec<(String, Json)>,
    pub identity: Option<String>,
    /// a unique number of this session (FIRETEAM_SET_BY's `id(self)`)
    pub token: u64,
    logged_in: bool,
    pub character: Option<u64>,
    flags_dirty: bool,
    creations: HashMap<String, u64>,
    /// family -> the latest root subscribed or pushed in that family
    latest: HashMap<u8, u64>,
    /// (family, root) -> subscription, in insertion order (XPC-A)
    subs: Vec<Sub>,
    fetches: HashMap<(i64, u64), i32>,
    push_id: u32,
    pub requests: u64,
    pub stopped: Option<String>,
    peer_objects: bool,
    peer_sent: Option<(u64, String)>,
    others_sent: HashMap<(u8, u64), (Option<u64>, Option<String>)>,
    /// Y13 (G1 12:48Z, g1g_a2a s005 t00015): family-2 subscriptions for another player whose account is not in the book yet (it
    /// logs in a moment later): root -> when subscribed. Their snapshot waits for that account (`family2_deferred`), at most
    /// FAMILY2_DEFER_S (then the empty snapshot of before goes out).
    f2_deferred: Vec<(u64, f64)>,
    /// Y13: family-2 roots answered with the empty snapshot (no account yet): their account's first commit pushes the content
    f2_empty: Vec<u64>,
    fireteam_sent: Option<String>,
    player_sent: Option<String>,
    universe_logged: bool,
    curve_logged: bool,
    refused_logged: Option<Vec<String>>,
    /// the character's activity of an activity-host link that is up (gamestate.LIVE_ACTIVITY_RECORDS): its index when the
    /// join event names it
    pub live_activity: Option<Option<i64>>,
    /// the host id of that activity's instance (MemberJoined)
    pub live_host: Option<u64>,
    /// X6: fr5_crucible `_p8_policy`: the stat policy the peer gear block last went out with (None at first)
    pub p8_policy: Option<crate::crucible::Policy>,
    /// X6b: the last roll's drops that were not "nothing" (fr7_cave count_drops reads CTX.last_roll)
    pub(crate) last_roll_drops: i64,
    /// X6b: notices for this player (econ_vendor `_notice`), published on the bus by the actor (WorldEvent::notice)
    pub notices: Vec<frontier_instance::Notice>,
    /// Y10: notices shown `delay` seconds later (progression NOTICE_DELAY_S), published by the actor after that delay
    pub delayed_notices: Vec<(f64, frontier_instance::Notice)>,
}

/// worldserver `_player_signature`: what a family-2 push for another player said.
fn player_signature(objects: &Objects) -> String {
    pyjson::canonical(&Value::List(
        objects
            .iter()
            .map(|(h, i, v)| {
                Some(Value::st([
                    (0, Value::int(h.0)),
                    (1, Value::Int(*i as i128)),
                    (2, v.clone().unwrap_or(Value::empty())),
                ]))
            })
            .collect(),
    ))
}

fn s(v: impl Into<String>) -> Json {
    Json::String(v.into())
}

fn flags_of(setting: &Json) -> BTreeMap<i64, i64> {
    setting
        .as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((crate::config::parse_int_text(k)?, int_of(v)?)))
                .collect()
        })
        .unwrap_or_default()
}

fn flags_value(f: &BTreeMap<i64, i64>) -> Value {
    Value::st(f.iter().map(|(k, v)| (*k as u32, Value::int(*v))))
}

fn ranges(flags: &BTreeMap<i64, i64>) -> Json {
    let mut out: Vec<(i64, i64, i64)> = Vec::new();
    for (&p, &v) in flags {
        match out.last_mut() {
            Some(r) if p == r.1 + 1 && v == r.2 => r.1 = p,
            _ => out.push((p, p, v)),
        }
    }
    if out.is_empty() {
        return Json::Null;
    }
    s(out
        .iter()
        .map(|(lo, hi, v)| {
            if lo == hi {
                format!("{lo}={v}")
            } else {
                format!("{lo}-{hi}={v}")
            }
        })
        .collect::<Vec<_>>()
        .join(" "))
}

/// worldserver.current_character: the latest 501 / 504 (selected_t), else the latest 702 (profile_t); ties: the newest.
pub fn current_character(acc: &Account) -> Option<&Map<String, Json>> {
    let key = |c: &Map<String, Json>| {
        (
            c.get("selected_t").and_then(Json::as_f64).unwrap_or(0.0),
            c.get("profile_t").and_then(Json::as_f64).unwrap_or(0.0),
        )
    };
    let mut best: Option<&Map<String, Json>> = None;
    for c in acc.characters.iter().rev() {
        match best {
            Some(b) if key(c) <= key(b) => {}
            _ => best = Some(c),
        }
    }
    best
}

impl Session {
    pub fn new(identity: Option<String>, token: u64) -> Session {
        Session {
            identity,
            token,
            ..Session::default()
        }
    }

    pub fn logged_in(&self) -> bool {
        self.logged_in
    }

    // ---- subscriptions (gamestate.Connection) ----
    fn sub_index(&self, family: u8, root: u64) -> Option<usize> {
        self.subs
            .iter()
            .position(|s| s.family == family && s.root == root)
    }
    fn subscribe_(&mut self, family: u8, root: u64) -> usize {
        let i = match self.sub_index(family, root) {
            Some(i) => i,
            None => {
                self.subs.push(Sub {
                    family,
                    root,
                    ..Sub::default()
                });
                self.subs.len() - 1
            }
        };
        self.latest.insert(family, root);
        i
    }
    fn latest_sub(&self, family: u8) -> Option<&Sub> {
        let root = *self.latest.get(&family)?;
        self.sub_index(family, root).map(|i| &self.subs[i])
    }
    fn unsubscribe_(&mut self, family: u8, root: u64) {
        if let Some(i) = self.sub_index(family, root) {
            self.subs.remove(i);
        }
        if self.latest.get(&family) == Some(&root) {
            match self.subs.iter().rev().find(|s| s.family == family) {
                Some(rest) => {
                    let r = rest.root;
                    self.latest.insert(family, r);
                }
                None => {
                    self.latest.remove(&family);
                }
            }
        }
    }
    fn next_push_id(&mut self) -> u32 {
        self.push_id = self.push_id.wrapping_add(1);
        self.push_id
    }

    fn refused(&mut self, cx: &mut Cx) {
        let p = &cx.rules.cfg.problems;
        if !p.is_empty() && self.refused_logged.as_ref() != Some(p) {
            self.refused_logged = Some(p.clone());
            cx.log(
                "ws_settings_refused",
                fields!("problems" => p, "hint" => "R276: these values do not fit the client's objects (they raised CodecError when a snapshot or push was built); they are left out - fix the settings"),
            );
        }
    }

    fn status_value(&self, cx: &Cx, pushed: Option<i32>) -> i64 {
        match cx.rules.cfg.get("ws_status_value") {
            Json::String(m) if m == "version" => i64::from(pushed.unwrap_or(0)),
            v => int_of(v).unwrap_or(0),
        }
    }

    // ---- building messages ----
    fn encode(cx: &Cx, handle: Handle, v: &Value) -> Result<Vec<u8>, String> {
        let schema = cx.rules.schema;
        let image = schema
            .value_to_image(handle, v)
            .map_err(|e| e.to_string())?;
        schema
            .encode_image_bytes(handle, &image)
            .map_err(|e| e.to_string())
    }

    /// worldserver `_push`: one family's 0x7B; advances that (family, root)'s version.
    fn push(
        &mut self,
        cx: &mut Cx,
        family: u8,
        root: u64,
        objects: Vec<(Handle, u64, Option<Value>)>,
        snapshot: bool,
        purpose: &str,
        inferred: bool,
    ) -> PushResult {
        let i = match self.sub_index(family, root) {
            Some(i) => i,
            None => self.subscribe_(family, root),
        };
        let mut records = Vec::with_capacity(objects.len());
        let mut described = Vec::new();
        for (h, id, v) in &objects {
            let payload = match v {
                None => Vec::new(),
                Some(v) => Self::encode(cx, *h, v)?,
            };
            let def = cx.rules.schema.get(*h).map_err(|e| e.to_string())?;
            described.push(json!({"type_id": format!("0x{:08X}", def.name_hash), "definition": format!("0x{:08X}", h.0),
                                  "id": id, "size": payload.len()}));
            records.push(QueuezObject {
                type_id: def.name_hash,
                object_id: *id,
                payload,
            });
        }
        self.subs[i].version += 1;
        let version = self.subs[i].version;
        let flags = u8::from(snapshot);
        let body = queuez_update(&[QueuezFamily {
            family: u32::from(family),
            root,
            version,
            flags,
            objects: records,
        }])
        .map_err(|e| e.to_string())?;
        if snapshot {
            self.subs[i].snapshot_sent = true;
        }
        let push_id = self.next_push_id();
        let body_hex = if body.len() <= 4096 {
            hex(&body)
        } else {
            format!("{}...", hex(&body[..4096]))
        };
        cx.log(
            "ws_push",
            fields!("purpose" => purpose, "push_id" => push_id, "family" => family, "root" => root, "version" => version,
                    "flags" => flags, "snapshot" => snapshot, "size" => body.len(),
                    "inferred" => if inferred { Json::Bool(true) } else { Json::Null },
                    "objects" => described, "body_hex" => body_hex),
        );
        Ok((
            Out {
                msg: BAP_PUSH,
                id: push_id,
                status: None,
                payload: body,
            },
            version,
        ))
    }

    /// worldserver `_reply`.
    fn reply(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        handle: Handle,
        value: &Value,
        mode: &str,
        attachment: &[u8],
        extra: Json,
    ) -> Result<Out, String> {
        let body = cx
            .rules
            .schema
            .encode_message_value(number, handle, value, attachment)
            .map_err(|e| e.to_string())?;
        let mut f = fields!("number" => number, "id" => msg_id, "mode" => mode, "bap" => "0x0B", "status" => 200,
                            "response_def" => format!("0x{:08X}", handle.0), "size" => body.len(),
                            "attachment_size" => if attachment.is_empty() { Json::Null } else { json!(attachment.len()) },
                            "body_hex" => if body.len() <= 4096 { hex(&body) } else { format!("{}...", hex(&body[..4096])) });
        if let (Json::Object(m), Json::Object(e)) = (&mut f, extra) {
            m.extend(e);
        }
        cx.log("ws_reply", f);
        Ok(Out {
            msg: BAP_WS_RSP,
            id: msg_id,
            status: Some(200),
            payload: body,
        })
    }

    /// worldserver `_own_response`: the message's own response definition when it is longer than the status pair and
    /// begins with it (601: 0x808017AB), else None.
    fn own_response(cx: &Cx, number: u16) -> Option<Handle> {
        let own = cx.rules.response_def(number)?;
        if own == status_pair() {
            return None;
        }
        let schema = cx.rules.schema;
        let def = schema.get(own).ok()?;
        let first = def.fields.first()?;
        let longer = schema.bits(own).ok()? != schema.bits(status_pair()).ok()?;
        let starts = first.offset == 0
            && matches!(first.kind, frontier_codec::FieldKind::Struct { def, counted_by: None } if def == status_pair());
        (longer && starts).then_some(own)
    }

    /// worldserver `_status_reply`.
    fn status_reply(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        code: i64,
        value: i64,
        mode: &str,
        shape: Option<&str>,
        extra: Json,
    ) -> Result<Out, String> {
        self.status_reply_with(
            cx,
            number,
            msg_id,
            code,
            value,
            mode,
            shape,
            extra,
            Vec::new(),
        )
    }

    /// `_status_reply` with `extra` members for the message's own (longer) response definition (601's nonce echo).
    fn status_reply_with(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        code: i64,
        value: i64,
        mode: &str,
        shape: Option<&str>,
        extra: Json,
        members: Vec<(u32, Value)>,
    ) -> Result<Out, String> {
        let own = if shape.is_some() {
            None
        } else {
            Self::own_response(cx, number)
        };
        let pair = Value::st([(0, Value::int(code)), (4, Value::int(value))]);
        let mut f = fields!("code" => code, "status_value" => value);
        if let (Json::Object(m), Json::Object(e)) = (&mut f, extra) {
            m.extend(e);
        }
        if let Some(own) = own {
            if let Json::Object(m) = &mut f {
                m.insert("shape".into(), s("own"));
            }
            return self.reply(
                cx,
                number,
                msg_id,
                own,
                &Value::st(std::iter::once((0, pair)).chain(members)),
                mode,
                &[],
                f,
            );
        }
        let shape = shape
            .map(str::to_string)
            .or_else(|| cx.rules.cfg.str("ws_status_shape").map(str::to_string))
            .unwrap_or_else(|| "pair".into());
        if shape == "pair_s64" {
            if let Json::Object(m) = &mut f {
                m.insert("shape".into(), s(shape.clone()));
            }
            let v = Value::st([(0, pair), (8, Value::int(0))]);
            return self.reply(cx, number, msg_id, status_s64(), &v, mode, &[], f);
        }
        self.reply(cx, number, msg_id, status_pair(), &pair, mode, &[], f)
    }

    // ---- flags and objects ----
    fn vendor_rows(cx: &Cx) -> Vec<i64> {
        Self::vendor_rows_cfg(&cx.rules.cfg)
    }

    pub(crate) fn vendor_rows_cfg(cfg: &crate::config::WsConfig) -> Vec<i64> {
        let w = cfg.get("ws_vendor_unlocks");
        if !truthy(w) {
            return Vec::new();
        }
        if w == &json!("all") || w == &json!(true) {
            return vec![13, 19, 26];
        }
        match w {
            Json::Object(m) => m
                .iter()
                .filter(|(_, v)| truthy(v))
                .filter_map(|(k, _)| crate::config::parse_int_text(k))
                .collect(),
            Json::Array(a) => a.iter().filter_map(py_number).collect(),
            v => py_number(v).into_iter().collect(),
        }
    }

    fn shader_unlock(cx: &Cx) -> bool {
        Self::shader_unlock_cfg(&cx.rules.cfg)
    }

    pub(crate) fn shader_unlock_cfg(cfg: &crate::config::WsConfig) -> bool {
        let want = cfg.get("ws_shader_unlock");
        truthy(want) || (want.is_null() && cfg.flag("ws_shader_dyes"))
    }

    /// worldserver `_account_flags` -> (array A, array B).
    fn account_flags(
        cx: &Cx,
        acc: Option<&Account>,
        loadout: bool,
    ) -> (BTreeMap<i64, i64>, BTreeMap<i64, i64>) {
        let mut a = flags_of(cx.rules.cfg.get("ws_account_unlocks"));
        let mut b = BTreeMap::new();
        let vu = vendor_unlocks();
        for row in Self::vendor_rows(cx) {
            if let Some(v) = vu.iter().find(|v| v.row == row) {
                for p in &v.account_b {
                    b.insert(*p, 2);
                }
            }
        }
        b.extend(flags_of(cx.rules.cfg.get("ws_account_unlocks_b")));
        if let Some(acc) = acc {
            a.extend(flags_of(&Json::Object(acc.unlocks.clone())));
            b.extend(flags_of(&Json::Object(acc.unlocks_b.clone())));
            if loadout {
                for p in &acc.loadout_unlock_seen {
                    a.entry(*p).or_insert(0);
                }
                a.extend(flags_of(&Json::Object(acc.loadout_unlocks.clone())));
            }
        }
        // instance_beacon_x360 grant_flags (its _account_flags wrapper, outermost)
        if cx.rules.opts.beacon_grants {
            crate::beacon_grants::grant(&mut b, &crate::beacon_grants::GRANT_ACCOUNT_B);
        }
        (a, b)
    }

    fn account_unlocks(cx: &Cx, inner: &mut BTreeMap<u32, Value>, acc: Option<&Account>) {
        let (a, b) = Self::account_flags(cx, acc, true);
        if !a.is_empty() {
            inner.insert(ACCOUNT_UNLOCKS, flags_value(&a));
        }
        if !b.is_empty() {
            inner.insert(ACCOUNT_UNLOCKS_B, Value::st([(1, flags_value(&b))]));
        }
    }

    /// worldserver `_character_unlocks`.
    fn character_unlocks(cx: &Cx, c: &Map<String, Json>, loadout: bool) -> BTreeMap<i64, i64> {
        let mut f = BTreeMap::new();
        let vu = vendor_unlocks();
        for row in Self::vendor_rows(cx) {
            if let Some(v) = vu.iter().find(|v| v.row == row) {
                for p in &v.character {
                    f.insert(*p, 2);
                }
            }
        }
        if Self::shader_unlock(cx) {
            f.insert(SHADER_SLOT_FLAG, 2);
        }
        f.extend(flags_of(cx.rules.cfg.get("ws_character_unlocks")));
        f.extend(flags_of(c.get("unlocks").unwrap_or(&Json::Null)));
        if loadout {
            for p in c
                .get("loadout_unlock_seen")
                .and_then(Json::as_array)
                .map(|a| a.iter().filter_map(int_of).collect::<Vec<_>>())
                .unwrap_or_default()
            {
                f.entry(p).or_insert(0);
            }
            f.extend(flags_of(c.get("loadout_unlocks").unwrap_or(&Json::Null)));
        }
        for feat in cx.features {
            feat.character_unlocks(c, &mut f);
        }
        // m4_earth_x360 "progress": the story's character flags (its Engine._character_unlocks wrapper)
        f.extend(cx.rules.opts.econ.earth_flags(c));
        // instance_beacon_x360 grant_flags (its _character_unlocks wrapper sits outside m4_earth's)
        if cx.rules.opts.beacon_grants {
            crate::beacon_grants::grant(&mut f, &crate::beacon_grants::GRANT_CHARACTER);
        }
        f
    }

    /// worldserver `_account_value`.
    fn account_value(cx: &Cx, acc: &Account, with_profile: bool) -> Value {
        let mut v = BTreeMap::new();
        v.insert(0, Value::Int(acc.account_id as i128));
        v.insert(
            8,
            Value::st([
                (0, Value::int(0)),
                (
                    8,
                    Value::List(
                        acc.character_ids()
                            .into_iter()
                            .map(|i| Some(Value::Int(i as i128)))
                            .collect(),
                    ),
                ),
            ]),
        );
        let seed = if acc.profile.is_none() {
            settings_seed(cx.rules.cfg.get("ws_account_settings_seed")).unwrap_or_default()
        } else {
            Vec::new()
        };
        let done = cx.rules.cfg.flag("ws_new_account_done");
        if with_profile && acc.profile.is_some() {
            v.insert(
                ACCOUNT_PROFILE_OFFSET,
                pyjson::to_value(acc.profile.as_ref().unwrap_or(&Json::Null)),
            );
        } else if done || !seed.is_empty() {
            let mut record = BTreeMap::new();
            if done {
                record.insert(0, Value::int(1));
            }
            for (off, val) in seed {
                record.insert(off, Value::int(val));
            }
            v.insert(
                ACCOUNT_PROFILE_OFFSET,
                Value::st([(0x410, Value::st([(0x10, Value::Struct(record))]))]),
            );
        }
        Self::account_unlocks(cx, &mut v, Some(acc));
        for (k, m) in items::account_members(&acc.inventory) {
            v.insert(k, m);
        }
        Value::st([(0, Value::Struct(v))])
    }

    fn ammo_fractions(cx: &Cx) -> Option<[f64; 3]> {
        let v = cx.rules.cfg.get("ws_ammo_fractions");
        if !truthy(v) {
            return None;
        }
        let a = v.as_array()?;
        if a.len() < 3 {
            return None;
        }
        let mut out = [0.0; 3];
        for (i, x) in a.iter().take(3).enumerate() {
            out[i] = x.as_f64()?.clamp(0.0, 1.0);
        }
        Some(out)
    }

    /// worldserver `_profile_out`.
    fn profile_out(cx: &Cx, profile: Option<&Json>) -> Option<Value> {
        let f = Self::ammo_fractions(cx);
        let Some(f) = f else {
            return profile.filter(|p| !p.is_null()).map(pyjson::to_value);
        };
        let mut out = match profile.map(pyjson::to_value) {
            Some(Value::Struct(m)) => m,
            _ => BTreeMap::new(),
        };
        let mut first = match out.remove(&0) {
            Some(Value::Struct(m)) => m,
            _ => BTreeMap::new(),
        };
        first.insert(
            0,
            Value::st([
                (0, Value::Real(f[0] as f32)),
                (4, Value::Real(f[1] as f32)),
                (8, Value::Real(f[2] as f32)),
            ]),
        );
        out.insert(0, Value::Struct(first));
        Some(Value::Struct(out))
    }

    fn location_hash(setting: &Json) -> Option<u32> {
        match setting {
            Json::Null | Json::Bool(false) => None,
            Json::String(t) if t.is_empty() || t == "off" => None,
            Json::Number(n) => n.as_i64().map(|i| i as u32),
            Json::String(t) => Some(
                crate::config::parse_int_text(t.trim())
                    .map(|i| i as u32)
                    .unwrap_or_else(|| fnv1(t.trim())),
            ),
            _ => None,
        }
    }

    /// worldserver `_character_value`.
    fn character_value(&mut self, cx: &mut Cx, c: &Map<String, Json>, with_profile: bool) -> Value {
        let mut inner = items::base_character_triple(c);
        if with_profile
            && (c.get("profile").is_some_and(|p| !p.is_null())
                || Self::ammo_fractions(cx).is_some())
        {
            if let Some(p) = Self::profile_out(cx, c.get("profile")) {
                inner.insert(CHARACTER_PROFILE_OFFSET, p);
            }
        }
        let location = if with_profile {
            Self::location_hash(cx.rules.cfg.get("ws_character_location"))
        } else {
            None
        };
        if let Some(loc) = location {
            let mut profile = match Self::profile_out(cx, c.get("profile")) {
                Some(Value::Struct(m)) => m,
                _ => BTreeMap::new(),
            };
            let stored = profile
                .get(&PROFILE_DESTINATION)
                .and_then(|d| d.get(PROFILE_LOCATION))
                .and_then(Value::as_i64);
            let dest = profile
                .entry(PROFILE_DESTINATION)
                .or_insert_with(Value::empty);
            if !matches!(dest, Value::Struct(_)) {
                *dest = Value::empty();
            }
            dest.set(PROFILE_LOCATION, Value::int(loc));
            inner.insert(CHARACTER_PROFILE_OFFSET, Value::Struct(profile));
            cx.log(
                "ws_character_location",
                fields!("character_id" => char_id(c), "sent" => format!("0x{loc:08X}"),
                        "stored" => stored.map(|x| format!("0x{:08X}", x as u32)),
                        "setting" => cx.rules.cfg.get("ws_character_location")),
            );
        }
        let unlocks = Self::character_unlocks(cx, c, true);
        if !unlocks.is_empty() {
            inner.insert(CHARACTER_UNLOCKS, flags_value(&unlocks));
        }
        if cx.rules.cfg.flag("ws_all_activities") {
            inner.insert(
                CHARACTER_FLAGS_BLOCK,
                Value::st([(ALL_ACTIVITIES_BOOL, Value::int(1))]),
            );
        }
        let ov = stat_overrides(cx.rules.cfg.get("ws_level_stat_override"));
        if !ov.is_empty() {
            let block = inner
                .entry(CHARACTER_FLAGS_BLOCK)
                .or_insert_with(Value::empty);
            block.set(
                STAT_OVERRIDE,
                Value::st([
                    (0, Value::int(1)),
                    (
                        4,
                        Value::st(ov.iter().enumerate().map(|(i, (st, v))| {
                            (
                                (8 * i) as u32,
                                Value::st([(0, Value::int(*st)), (4, Value::int(*v))]),
                            )
                        })),
                    ),
                ]),
            );
        }
        if let Some(rec) = cx.rules.cfg.get("ws_activity_record").as_object() {
            if let Some(act) = rec
                .get("activity")
                .filter(|v| !v.is_null())
                .and_then(py_number)
            {
                inner.insert(
                    CHARACTER_ACTIVITY,
                    Value::st([
                        (0, Value::int(act)),
                        (
                            0xC,
                            Value::int(i64::from(rec.get("done").is_some_and(truthy))),
                        ),
                    ]),
                );
            }
        }
        for (k, v) in items::character_members(c, &cx.rules.opts) {
            inner.insert(k, v);
        }
        // tower_x360 (P2 TOWER, FR6-I7): the week's vendor seed in struct 808018BB +0xA4 (character +0x5394)
        if let Some(seed) = cx.rules.opts.econ.weekly_seed(cx.now as i64) {
            let block = inner.entry(0x52F0).or_insert_with(Value::empty);
            if !matches!(block, Value::Struct(_)) {
                *block = Value::empty();
            }
            block.set(0xA4, Value::int(i64::from(seed)));
        }
        let mut v = Value::st([(0, Value::Struct(inner))]);
        for feat in cx.features {
            feat.character_value(c, &mut v);
        }
        v
    }

    /// worldserver `_universe_nodes` -> ([{0: node, 2: value}], problems).
    fn universe_nodes(cx: &Cx) -> (Vec<(i64, i64)>, Vec<String>) {
        Self::universe_nodes_cfg(&cx.rules.cfg)
    }

    pub(crate) fn universe_nodes_cfg(
        cfg: &crate::config::WsConfig,
    ) -> (Vec<(i64, i64)>, Vec<String>) {
        let mut wanted: BTreeMap<i64, i64> = BTreeMap::new();
        let vu = vendor_unlocks();
        for row in Self::vendor_rows_cfg(cfg) {
            if let Some(v) = vu.iter().find(|v| v.row == row) {
                wanted.extend(v.universe.iter().copied());
            }
        }
        let grant = cfg
            .get("ws_subclass_grant")
            .as_str()
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| "none".into());
        if truthy(cfg.get("ws_subclass_grant"))
            && !["none", "off", "false", "0"].contains(&grant.as_str())
        {
            wanted.insert(SUBCLASS_GATE_NODE, 2);
        }
        if Self::shader_unlock_cfg(cfg) {
            for n in SHADER_UNLOCK_NODES {
                wanted.insert(n, 2);
            }
        }
        if let Some(m) = cfg.get("ws_universe_nodes").as_object() {
            for (k, v) in m {
                if let (Some(n), Some(v)) = (crate::config::parse_int_text(k), int_of(v)) {
                    wanted.insert(n, v);
                }
            }
        }
        let mut notes = Vec::new();
        if wanted.remove(&273).is_some() {
            notes.push("node 273 left out: the opening's node (CHARACTER.md section 4): the story table and four Gunsmith offers test it".to_string());
        }
        let bad: Vec<i64> = wanted
            .iter()
            .filter(|(n, v)| !(-1..=2).contains(*v) || !(0..0x8000).contains(*n))
            .map(|(n, _)| *n)
            .collect();
        for n in bad {
            let v = wanted.remove(&n).unwrap_or(0);
            notes.push(format!(
                "node {n} value {v} left out (nodes 0..32767, values -1..2)"
            ));
        }
        let mut nodes: Vec<(i64, i64)> = wanted.into_iter().collect();
        if nodes.len() > UNIVERSE_MAX {
            let rest: Vec<i64> = nodes[UNIVERSE_MAX..].iter().map(|n| n.0).collect();
            notes.push(format!(
                "{} nodes, the list holds {UNIVERSE_MAX}: left out {rest:?}",
                nodes.len()
            ));
            nodes.truncate(UNIVERSE_MAX);
        }
        (nodes, notes)
    }

    /// worldserver `_server_object` (80801941 of the 503 and 104 replies).
    fn server_object(&mut self, cx: &mut Cx, now: i64) -> Value {
        let mut obj = BTreeMap::new();
        obj.insert(0, Value::Int(UNIVERSE_ROOT as i128));
        obj.insert(8, Value::int(now));
        if let Some(f) = int_of(cx.rules.cfg.get("ws_universe_flags")) {
            obj.insert(0xC4, Value::int(f & 0xFFFF_FFFF));
        }
        let (entries, notes) = Self::universe_nodes(cx);
        if !entries.is_empty() {
            obj.insert(
                0x3C,
                Value::st([(
                    4,
                    Value::List(
                        entries
                            .iter()
                            .map(|(n, v)| {
                                Some(Value::st([(0, Value::int(*n)), (2, Value::int(*v))]))
                            })
                            .collect(),
                    ),
                )]),
            );
        }
        if (!entries.is_empty() || !notes.is_empty()) && !self.universe_logged {
            self.universe_logged = true;
            let nodes: Map<String, Json> = entries
                .iter()
                .map(|(n, v)| (n.to_string(), json!(v)))
                .collect();
            cx.log(
                "ws_universe_nodes",
                fields!("nodes" => if nodes.is_empty() { Json::Null } else { Json::Object(nodes) },
                        "problems" => if notes.is_empty() { Json::Null } else { json!(notes) }),
            );
        }
        Value::Struct(obj)
    }

    fn server_time(cx: &Cx) -> i64 {
        match cx.rules.cfg.get("ws_server_time") {
            Json::Null => cx.now_int(),
            Json::String(t) if t == "now" => cx.now_int(),
            v => int_of(v).unwrap_or_else(|| cx.now_int()),
        }
    }

    fn character(cx: &Cx, id: Option<u64>) -> Option<Map<String, Json>> {
        cx.account.as_ref()?.character(id?).cloned()
    }

    /// custom_items.boosts' setdefault (R245): the worn custom items' boost expiries fixed at the server time the gear block is built
    /// with, written back (saved) when one was missing. -> the character as fixed
    fn fixed_boosts(cx: &mut Cx, mut c: Map<String, Json>) -> Map<String, Json> {
        let now = Self::server_time(cx);
        if crate::econ::custom::fix_boosts(&mut c, &cx.rules.opts, now) {
            Self::put_character(cx, c.clone());
            cx.save();
        }
        c
    }

    fn put_character(cx: &mut Cx, c: Map<String, Json>) {
        if let Some(acc) = cx.account.as_mut() {
            let id = char_id(&c);
            if let Some(slot) = acc.character_mut(id) {
                *slot = c;
            }
        }
    }

    // ---- BAP 0x0C / 0x0E ----
    /// Engine.on_subscribe.
    pub fn on_subscribe(
        &mut self,
        cx: &mut Cx,
        msg: u16,
        msg_id: u32,
        payload: &[u8],
    ) -> Option<Vec<Out>> {
        self.refused(cx);
        let unsubscribe = msg == BAP_UNSUB_REQ;
        if payload.len() < 9 {
            cx.log(
                "ws_subscribe",
                fields!("id" => msg_id, "undecodable" => hex(payload), "hint" => "expected u8 family | u64 root"),
            );
            return None;
        }
        let family = payload[0];
        let mut r = [0u8; 8];
        r.copy_from_slice(&payload[1..9]);
        let root = u64::from_be_bytes(r);
        if family == 7 && !unsubscribe {
            // drop_rejoin_x360's on_subscribe wrapper: a family-7 claim (Join Fireteam), for X1's _on_claim (the actor publishes it)
            self.claims.push(root);
        }
        let own_id = cx
            .account
            .as_ref()
            .filter(|_| self.logged_in)
            .map(|a| a.account_id);
        cx.log(
            "ws_subscribe",
            fields!("id" => msg_id, "unsubscribe" => if unsubscribe { json!(true) } else { Json::Null }, "family" => family,
                    "root" => root, "root_is_account" => own_id == Some(root),
                    "extra" => if payload.len() > 9 { s(hex(&payload[9..])) } else { Json::Null }),
        );
        if let Some(reason) = &self.stopped {
            let reason = reason.clone();
            cx.log(
                "ws_reply",
                fields!("to" => format!("0x{msg:X}"), "id" => msg_id, "mode" => "stopped", "reason" => reason, "unanswered" => true),
            );
            return Some(Vec::new());
        }
        if unsubscribe {
            self.unsubscribe_(family, root);
            self.others_sent.remove(&(family, root));
            if family == FAMILY_PLAYER {
                self.f2_deferred.retain(|(r, _)| *r != root);
                self.f2_empty.retain(|r| *r != root);
            }
            cx.log(
                "ws_reply",
                fields!("to" => "0x0E", "id" => msg_id, "mode" => "status", "bap" => "0x0F", "status" => 200, "inferred" => true),
            );
            return Some(vec![Out {
                msg: BAP_UNSUB_RSP,
                id: msg_id,
                status: Some(200),
                payload: Vec::new(),
            }]);
        }
        let mut out = vec![Out {
            msg: BAP_SUB_RSP,
            id: msg_id,
            status: Some(200),
            payload: Vec::new(),
        }];
        cx.log(
            "ws_reply",
            fields!("to" => "0x0C", "id" => msg_id, "mode" => "status", "bap" => "0x0D", "status" => 200,
                    "basis" => "0x0D has no body (read); status 200 = subscribed (read)"),
        );
        self.subscribe_(family, root);
        if family == FAMILY_PLAYER && !self.f2_deferred.is_empty() {
            // Y13: deferred family-2 snapshots of other roots go out before this one's answer (the Python's order)
            let mut early = self.family2_flush(cx, None, false, Some(root));
            out.append(&mut early);
        }
        let result = self.subscribe_push(cx, family, root, own_id);
        match result {
            Ok(mut pushes) => out.append(&mut pushes),
            Err(e) => {
                cx.log("bap_error", fields!("error" => e));
                return Some(Vec::new());
            }
        }
        for feat in cx.features {
            feat.on_subscribe(family, root, &mut out);
        }
        Some(out)
    }

    fn subscribe_push(
        &mut self,
        cx: &mut Cx,
        family: u8,
        root: u64,
        own_id: Option<u64>,
    ) -> Result<Vec<Out>, String> {
        let cfg = &cx.rules.cfg;
        let family0 = cfg.str("ws_family0").unwrap_or("peer").to_string();
        let empty_families: Vec<i64> = cfg
            .get("ws_empty_snapshot_families")
            .as_array()
            .map(|a| a.iter().filter_map(int_of).collect())
            .unwrap_or_default();
        let mut out = Vec::new();
        if family == FAMILY_SELF && cfg.flag_or("ws_send_account_snapshot", true) {
            let keep = cfg.flag_or("ws_keep_profile", true);
            let value = match cx
                .account
                .as_ref()
                .filter(|a| own_id == Some(a.account_id) && a.account_id == root)
            {
                Some(acc) => Self::account_value(cx, acc, keep),
                None => {
                    cx.log(
                        "ws_account",
                        fields!("detail" => "subscribe root is not this connection's 503 account; an empty snapshot is served for the root as given", "root" => root),
                    );
                    let empty = Account::new(root, b"", cx.now);
                    Self::account_value(cx, &empty, keep)
                }
            };
            let h = object_class(4, 0).ok_or("no class (4, 0)")?;
            let (p, _) = self.push(
                cx,
                FAMILY_SELF,
                root,
                vec![(h, root, Some(value))],
                true,
                "account snapshot after subscribe",
                false,
            )?;
            out.push(p);
        } else if family == FAMILY_SELF {
            cx.log("ws_push", fields!("purpose" => "account snapshot after subscribe", "sent" => false, "reason" => "ws_send_account_snapshot is false"));
        } else if family == FAMILY_PEER && (family0 == "peer" || family0 == "empty") {
            let mut objects = Vec::new();
            let mut ch: Option<Map<String, Json>> = None;
            self.peer_objects = family0 == "peer";
            if family0 == "peer" {
                let own = own_id == Some(root);
                let owner: Option<Account> = if own {
                    cx.account.clone()
                } else {
                    cx.world.book.by_id(root).map(|a| (*a).clone())
                };
                if let Some(owner) = &owner {
                    ch = if own {
                        Self::character(cx, self.character).map(|c| Self::fixed_boosts(cx, c))
                    } else {
                        None
                    };
                    if ch.is_none() {
                        ch = current_character(owner).cloned();
                    }
                }
                let mut peer = vec![(0u32, Value::Int(root as i128))];
                if let Some(c) = &ch {
                    peer.push((8, Value::Int(char_id(c) as i128)));
                }
                objects.push((
                    object_class(0, 0).ok_or("no class (0, 0)")?,
                    root,
                    Some(Value::st(peer)),
                ));
                if let Some(c) = &ch {
                    let now = Self::server_time(cx);
                    objects.push((
                        object_class(0, 1).ok_or("no class (0, 1)")?,
                        char_id(c),
                        Some(items::peer_character_value(c, &cx.rules.opts, now)),
                    ));
                    if own {
                        self.peer_sent =
                            Some((char_id(c), items::gear_signature(c, &cx.rules.opts, now)));
                    }
                    let gear = items::peer_equipped(c);
                    if !gear.is_empty() || items::character_level(c).is_some() {
                        let eq: Map<String, Json> = gear
                            .iter()
                            .map(|(k, v)| (k.to_string(), json!(v.1)))
                            .collect();
                        cx.log(
                            "ws_peer_gear",
                            fields!("character_id" => char_id(c), "equipped" => eq, "level" => items::character_level(c), "unverified" => true),
                        );
                    }
                }
            }
            let purpose = if objects.is_empty() {
                "empty snapshot for family 0"
            } else {
                "family-0 (peer) snapshot"
            };
            let inferred = objects.is_empty();
            let (p, _) = self.push(cx, family, root, objects, true, purpose, inferred)?;
            if own_id != Some(root) {
                let sig = if cx.rules.cfg.flag("ws_peer_follow") {
                    ch.as_ref()
                        .map(|c| items::gear_signature(c, &cx.rules.opts, Self::server_time(cx)))
                } else {
                    None
                };
                self.others_sent
                    .insert((family, root), (ch.as_ref().map(char_id), sig));
            }
            out.push(p);
        } else if family == FAMILY_INSPECT && cfg.str("ws_family1") == Some("inspect") {
            let (objects, cid) = self.inspect_objects(cx, root);
            let (p, _) = self.push(
                cx,
                family,
                root,
                objects,
                true,
                "family-1 (inspection) snapshot",
                true,
            )?;
            cx.log(
                "ws_inspect",
                fields!("root" => root, "character_id" => cid, "unverified" => true),
            );
            out.push(p);
        } else if family == FAMILY_FIRETEAM && cfg.flag_or("ws_family7", true) {
            out.extend(self.fireteam_subscribe(cx, root, own_id)?);
        } else if family == FAMILY_PLAYER
            && cfg.get("ws_family2_self").is_object()
            && own_id == Some(root)
            && self.character.is_some()
        {
            let c = Self::character(cx, self.character).ok_or("no character")?;
            let objects = self.self_family2(cx, root, &c);
            let (p, _) = self.push(
                cx,
                family,
                root,
                objects,
                true,
                "family-2 snapshot for the console's own account (ws_family2_self, R162 test)",
                true,
            )?;
            out.push(p);
        } else if family == FAMILY_PLAYER
            && cfg.flag_or("ws_family2_others", true)
            && own_id.is_some()
            && own_id != Some(root)
            && cx.world.book.by_id(root).is_some()
        {
            let (objects, cid) = self.player_objects(cx, root);
            let sig = player_signature(&objects);
            self.player_sent = Some(sig.clone());
            self.others_sent.insert((family, root), (cid, Some(sig)));
            let (p, _) = self.push(
                cx,
                family,
                root,
                objects,
                true,
                "family-2 snapshot for another player",
                true,
            )?;
            out.push(p);
        } else if family == FAMILY_PLAYER
            && cfg.flag_or("ws_family2_others", true)
            && own_id.is_some()
            && own_id != Some(root)
            && empty_families.contains(&i64::from(family))
            && cfg.flag_or("ws_family2_wait", true)
        {
            // Y13: the account is not in the book (a player who subscribes to a roster entry just before that player's login
            // creates it). The Python answers this subscription with an empty snapshot and its `_player_tick` never re-sends it
            // (no signature to differ from): the peer stays an empty object. The snapshot waits for the account instead - the
            // Python's own reply when it gets to the subscription after the login (g1g_a2a: v1 with the character, 12.25 s).
            // ws_family2_wait false = the Python's code exactly (the empty snapshot at once, never re-sent).
            if !self.f2_deferred.iter().any(|(r, _)| *r == root) {
                self.f2_deferred.push((root, cx.now));
            }
            cx.log(
                "ws_subscribe_deferred",
                fields!("family" => family, "root" => root, "max_s" => FAMILY2_DEFER_S,
                        "reason" => "no account with this root yet: the snapshot waits for its login"),
            );
        } else if empty_families.contains(&i64::from(family)) {
            let (p, _) = self.push(
                cx,
                family,
                root,
                Vec::new(),
                true,
                &format!("empty snapshot for family {family}"),
                true,
            )?;
            out.push(p);
        } else {
            cx.log(
                "ws_push",
                fields!("purpose" => format!("snapshot for family {family}"), "sent" => false,
                        "reason" => "no objects are implemented for this family and it is not in ws_empty_snapshot_families; subscribed, nothing pushed"),
            );
        }
        Ok(out)
    }

    fn family2_activity(cx: &Cx, c: &Map<String, Json>) -> i64 {
        match cx.rules.cfg.get("ws_family2_activity") {
            Json::Null => -1,
            Json::String(m) if m == "none" => -1,
            Json::String(m) if m == "current" => {
                let act = c.get("activity").and_then(Json::as_object);
                match act {
                    Some(a)
                        if !a.get("done").is_some_and(truthy)
                            && !a.get("closed").is_some_and(truthy) =>
                    {
                        a.get("index").and_then(int_of).unwrap_or(-1)
                    }
                    _ => -1,
                }
            }
            v => int_of(v).unwrap_or(-1),
        }
    }

    /// The open slots of family 2 (+0x20 / +0x21): FAMILY2_OPEN_SLOTS, or with fireteam_x360's open_slots the places left in
    /// the fireteam (size - the members of the instance the account's characters are in; -1 = full).
    fn open_slots(cx: &Cx, chars: &[u64]) -> (i64, i64) {
        let Some(size) = cx.rules.opts.econ.fireteam_size else {
            return FAMILY2_OPEN_SLOTS;
        };
        let members = chars
            .iter()
            .map(|c| cx.world.instance_members_of(*c as i64))
            .max()
            .unwrap_or(0) as i64;
        let free = size - members;
        let v = if free <= 0 { -1 } else { free.min(127) };
        (v, v)
    }

    fn slots_block(slots: (i64, i64)) -> Value {
        Value::st([
            (
                0,
                Value::st([
                    (0, Value::int(slots.0)),
                    (1, Value::int(slots.1)),
                    (2, Value::int(0)),
                    (3, Value::int(0)),
                ]),
            ),
            (4, Value::int(0)),
            (8, Value::int(0)),
        ])
    }

    /// worldserver `_inspect_objects` (PF1-2, ws_family1 "inspect"): class 0 {account, current character}, class 1 808017A5 (the
    /// family-4 members and the peer object's at their family-1 offsets), class 2 the worn items' objects (at most 20).
    fn inspect_objects(&self, cx: &Cx, root: u64) -> (Objects, Option<u64>) {
        let owner = cx.world.book.by_id(root);
        let ch = owner.as_ref().and_then(|o| current_character(o).cloned());
        let mut objects = Vec::new();
        let mut v0 = vec![(0u32, Value::Int(root as i128))];
        if let Some(c) = &ch {
            v0.push((8, Value::Int(char_id(c) as i128)));
        }
        if let Some(h) = object_class(1, 0) {
            objects.push((h, root, Some(Value::st(v0))));
        }
        let (Some(c), Some(owner)) = (ch, owner) else {
            return (objects, None);
        };
        let opts = &cx.rules.opts;
        let peer = match items::peer_character_value(&c, opts, Self::server_time(cx)) {
            Value::Struct(m) => m,
            _ => BTreeMap::new(),
        };
        let mut v = BTreeMap::new();
        v.insert(0, Value::Int(char_id(&c) as i128));
        for k in [8u32, 0xC] {
            if let Some(x) = peer.get(&k) {
                v.insert(k, x.clone());
            }
        }
        if let Some(x) = peer.get(&items::PEER_GEAR) {
            v.insert(0xFF8, x.clone());
        }
        if let Some(x) = peer.get(&items::PEER_PROGRESS) {
            v.insert(0x1768, x.clone());
        }
        for (k, m) in items::character_members(&c, opts) {
            if k == items::CHARACTER_PROGRESSIONS {
                v.insert(0x30, m);
            } else if k == items::CHARACTER_EQUIPPED {
                v.insert(0xA10, m);
            }
        }
        let unlocks = Self::character_unlocks(cx, &c, true);
        if !unlocks.is_empty() {
            v.insert(0xAB0, flags_value(&unlocks));
        }
        let st = items::state(&c).cloned().unwrap_or_default();
        let index_of: BTreeMap<u64, i64> = items::slots(&st)
            .values()
            .filter(|e| e.iid != 0)
            .map(|e| (e.iid, e.index))
            .collect();
        let worn: BTreeMap<i64, u64> = items::equipped(&st)
            .into_iter()
            .filter(|(s, i)| *i != 0 && index_of.contains_key(i) && (0..20).contains(s))
            .collect();
        if !worn.is_empty() {
            v.insert(
                0x828,
                Value::st([(
                    8,
                    Value::st(worn.iter().map(|(s, i)| {
                        (
                            (0x18 * s) as u32,
                            Value::st([
                                (0, Value::int(index_of[i])),
                                (8, Value::Int(*i as i128)),
                                (0x10, Value::int(1)),
                                (0x14, Value::int(0)),
                            ]),
                        )
                    })),
                )]),
            );
        }
        let cid = char_id(&c);
        if let Some(h) = object_class(1, 1) {
            objects.push((h, cid, Some(Value::Struct(v))));
        }
        let worn_ids: std::collections::BTreeSet<u64> = items::equipped(&st)
            .values()
            .copied()
            .filter(|i| *i != 0)
            .collect();
        if let Some(h) = object_class(1, 2) {
            let vals = crate::econ::item_values(
                &c,
                owner.account_id,
                &owner.inventory,
                None,
                opts,
                &cx.rules.catalog,
            );
            for (iid, val) in vals
                .into_iter()
                .filter(|(i, _)| worn_ids.contains(i))
                .take(20)
            {
                objects.push((h, iid, Some(val)));
            }
        }
        (objects, Some(cid))
    }

    /// worldserver `_player_objects` -> (objects, the character id).
    fn player_objects(&self, cx: &Cx, root: u64) -> (Objects, Option<u64>) {
        let owner = cx.world.book.by_id(root);
        let ch = owner.as_ref().and_then(|o| current_character(o).cloned());
        let mut objects = Vec::new();
        let mut v0 = vec![(0u32, Value::Int(root as i128))];
        if let Some(c) = &ch {
            v0.push((8, Value::Int(char_id(c) as i128)));
        }
        if let Some(h) = object_class(2, 0) {
            objects.push((h, root, Some(Value::st(v0))));
        }
        if let (Some(c), Some(h)) = (&ch, object_class(2, 1)) {
            let mut v = BTreeMap::new();
            v.insert(0, Value::Int(char_id(c) as i128));
            v.insert(8, Value::int(Self::family2_activity(cx, c)));
            let ids: Vec<u64> = owner
                .as_ref()
                .map(|o| o.character_ids())
                .unwrap_or_default();
            v.insert(0x20, Self::slots_block(Self::open_slots(cx, &ids)));
            if let Some(emblem) = items::emblem_plate_code(c, &cx.rules.opts) {
                let level = items::gear_level(c, &cx.rules.opts)
                    .filter(|l| *l != 0)
                    .or_else(|| items::character_level(c).filter(|l| *l != 0))
                    .unwrap_or(1);
                v.insert(
                    0xC,
                    Value::st([
                        (0, Value::int(level)),
                        (4, Value::Real(level as f32)),
                        (
                            8,
                            Value::st([
                                (0, Value::Real(0.0)),
                                (4, Value::int(0)),
                                (8, Value::int(emblem)),
                            ]),
                        ),
                    ]),
                );
            }
            objects.push((h, char_id(c), Some(Value::Struct(v))));
        }
        (objects, ch.as_ref().map(char_id))
    }

    /// worldserver `_self_family2` (R162 test, ws_family2_self).
    fn self_family2(
        &self,
        cx: &Cx,
        root: u64,
        c: &Map<String, Json>,
    ) -> Vec<(Handle, u64, Option<Value>)> {
        let spec = cx.rules.cfg.get("ws_family2_self");
        let level = spec.get("level").and_then(int_of).unwrap_or_else(|| {
            items::gear_level(c, &cx.rules.opts)
                .filter(|l| *l != 0)
                .or_else(|| items::character_level(c).filter(|l| *l != 0))
                .unwrap_or(1)
        });
        let level_float = spec
            .get("level_float")
            .and_then(Json::as_f64)
            .unwrap_or(level as f64);
        let fraction = spec.get("fraction").and_then(Json::as_f64).unwrap_or(0.0);
        let plate = items::emblem_plate_code(c, &cx.rules.opts).unwrap_or(-1);
        let mut out = Vec::new();
        if let Some(h) = object_class(2, 0) {
            out.push((
                h,
                root,
                Some(Value::st([
                    (0, Value::Int(root as i128)),
                    (8, Value::Int(char_id(c) as i128)),
                ])),
            ));
        }
        if let Some(h) = object_class(2, 1) {
            out.push((
                h,
                char_id(c),
                Some(Value::st([
                    (0, Value::Int(char_id(c) as i128)),
                    (8, Value::int(Self::family2_activity(cx, c))),
                    (
                        0xC,
                        Value::st([
                            (0, Value::int(level)),
                            (4, Value::Real(level_float as f32)),
                            (
                                8,
                                Value::st([
                                    (0, Value::Real(fraction as f32)),
                                    (4, Value::int(0)),
                                    (8, Value::int(plate)),
                                ]),
                            ),
                        ]),
                    ),
                    (0x20, Self::slots_block(Self::open_slots(cx, &[char_id(c)]))),
                ])),
            ));
        }
        out
    }

    /// worldserver on_subscribe's family-7 branch + `_fireteam_objects` + `_fireteam_claim_ok`.
    fn fireteam_subscribe(
        &mut self,
        cx: &mut Cx,
        root: u64,
        own_id: Option<u64>,
    ) -> Result<Vec<Out>, String> {
        if let (Some(me), true) = (own_id, own_id != Some(root)) {
            let ok = match &cx.world.fireteam_guard {
                None => true,
                Some(guard) => {
                    let claimant = cx.account.as_ref().map(Account::xuid).unwrap_or_default();
                    match cx.world.book.by_id(root) {
                        Some(l) => guard(&claimant, &l.xuid()),
                        None => false,
                    }
                }
            };
            if !ok {
                cx.log(
                    "ws_fireteam_refused",
                    fields!("root" => root, "reason" => "no invite from this leader"),
                );
                let (p, _) = self.push(
                    cx,
                    FAMILY_FIRETEAM,
                    root,
                    Vec::new(),
                    true,
                    "empty family 7 (no invite from this leader)",
                    true,
                )?;
                self.fireteam_sent = None;
                return Ok(vec![p]);
            }
            let mut ft = cx.world.fireteams();
            let before = ft.leaders.insert(me, root);
            ft.set_by.insert(me, self.token);
            // ST-8 `_install_claim_clock`: every accepted family-7 claim (a repeat on the same leader too)
            ft.claims.insert(me, (root, cx.now));
            drop(ft);
            if before != Some(root) {
                // X6 (X1 / X5's regroup filter): a member's fireteam leader changed
                self.publish.push((
                    "fireteam_leader".into(),
                    json!({"account_id": me, "leader_account_id": root}),
                ));
            }
        }
        let (objects, sig) = Self::fireteam_objects(cx, root);
        self.fireteam_sent = sig;
        let purpose = if objects.is_empty() {
            "empty snapshot for family 7"
        } else {
            "family-7 (fireteam) snapshot"
        };
        let (p, _) = self.push(cx, FAMILY_FIRETEAM, root, objects, true, purpose, true)?;
        cx.log("ws_fireteam", fields!("root" => root, "unverified" => true));
        Ok(vec![p])
    }

    /// worldserver `_fireteam_objects`: the family-7 objects of `root`'s published session and their signature.
    fn fireteam_objects(cx: &Cx, root: u64) -> (Objects, Option<String>) {
        let owner = cx.world.book.by_id(root);
        match owner {
            None => (Vec::new(), None),
            Some(owner) => {
                let ch = owner
                    .characters
                    .iter()
                    .filter(|c| c.get("profile").is_some_and(Json::is_object))
                    .fold(None::<&Map<String, Json>>, |best, c| {
                        let t = |c: &Map<String, Json>| {
                            c.get("profile_t").and_then(Json::as_f64).unwrap_or(0.0)
                        };
                        match best {
                            Some(b) if t(c) <= t(b) => Some(b),
                            _ => Some(c),
                        }
                    });
                let session = ch
                    .and_then(|c| c.get("profile"))
                    .and_then(|p| p.get(PROFILE_DESTINATION.to_string()))
                    .and_then(|d| d.get(PROFILE_SESSION.to_string()))
                    .cloned();
                let leader = cx
                    .world
                    .fireteams()
                    .leaders
                    .get(&root)
                    .copied()
                    .unwrap_or(root);
                let group = FIRETEAM_GROUP_TAG | (leader & 0x00FF_FFFF_FFFF_FFFF);
                let published = session
                    .as_ref()
                    .and_then(|s| s.get("0"))
                    .and_then(|z| z.get("0"))
                    .is_some_and(truthy);
                let session_v = if published {
                    pyjson::to_value(session.as_ref().unwrap_or(&Json::Null))
                } else {
                    Value::st([(
                        0,
                        Value::st([(0, Value::int(0)), (4, Value::List(Vec::new()))]),
                    )])
                };
                let sig = format!("{group}:{}", pyjson::canonical(&session_v));
                let mut objs = Vec::new();
                if let (Some(h0), Some(h1)) = (object_class(7, 0), object_class(7, 1)) {
                    objs.push((
                        h0,
                        root,
                        Some(Value::st([
                            (0, Value::Int(root as i128)),
                            (8, Value::Int(group as i128)),
                        ])),
                    ));
                    objs.push((
                        h1,
                        group,
                        Some(Value::st([(0, Value::Int(group as i128)), (8, session_v)])),
                    ));
                }
                (objs, Some(sig))
            }
        }
    }

    /// worldserver `_fireteam_tick`, event-driven (the PlayerActor runs it when the followed account commits): a family-7 delta
    /// when that account's published session changed; with a guard that closes the leak (fireteam_guard_rechecks, prod's join
    /// "open") the guard is asked again first, quietly.
    pub fn fireteam_tick(&mut self, cx: &mut Cx) -> Result<Vec<Out>, String> {
        let Some(sub) = self.latest_sub(FAMILY_FIRETEAM).cloned() else {
            return Ok(Vec::new());
        };
        if !sub.snapshot_sent || !cx.rules.cfg.flag_or("ws_family7", true) {
            return Ok(Vec::new());
        }
        let (objects, sig) = Self::fireteam_objects(cx, sub.root);
        if objects.is_empty() || sig == self.fireteam_sent {
            return Ok(Vec::new());
        }
        if let (Some(guard), true, Some(acc)) = (
            cx.world.fireteam_guard.as_ref(),
            cx.world.fireteam_guard_rechecks,
            cx.account.as_ref(),
        ) {
            if sub.root != acc.account_id {
                let ok = cx
                    .world
                    .book
                    .by_id(sub.root)
                    .is_some_and(|l| guard(&acc.xuid(), &l.xuid()));
                if !ok {
                    return Ok(Vec::new());
                }
            }
        }
        self.fireteam_sent = sig;
        let (p, _) = self.push(
            cx,
            FAMILY_FIRETEAM,
            sub.root,
            objects,
            false,
            "family-7 (fireteam) delta: the account's published fireteam session changed (its 702)",
            true,
        )?;
        cx.log(
            "ws_fireteam",
            fields!("root" => sub.root, "delta" => true, "unverified" => true),
        );
        Ok(vec![p])
    }

    /// The account a family-7 subscription of this session follows.
    pub fn follows_fireteam(&self) -> Option<u64> {
        self.latest_sub(FAMILY_FIRETEAM).map(|s| s.root)
    }

    /// Engine.on_close: the fireteam entry this session set goes with it.
    pub fn on_close(&mut self, cx: &mut Cx) -> Vec<Out> {
        if let Some(acc) = cx.account.as_ref().filter(|_| self.logged_in) {
            let id = acc.account_id;
            let mut ft = cx.world.fireteams();
            if ft.set_by.get(&id) == Some(&self.token) {
                ft.set_by.remove(&id);
                let leader = ft.leaders.remove(&id);
                ft.claims.remove(&id);
                ft.lost.remove(&id);
                drop(ft);
                if leader.is_some() {
                    self.publish.push((
                        "fireteam_leader".into(),
                        json!({"account_id": id, "leader_account_id": null}),
                    ));
                }
                cx.log("ws_fireteam", fields!("account_id" => id, "left_leader" => leader, "reason" => "connection closed"));
            }
        }
        for feat in cx.features {
            feat.on_close(self.character, cx.account.as_ref());
        }
        Vec::new()
    }

    // ---- BAP 0x0A ----
    /// Engine.on_request: -> None when nothing answers (the rule's default reply), else the Outs.
    pub fn on_request(&mut self, cx: &mut Cx, msg_id: u32, payload: &[u8]) -> Option<Vec<Out>> {
        self.refused(cx);
        self.requests += 1;
        let number = frontier_codec::message_number(payload);
        let row_req = number.and_then(|n| cx.rules.request_def(n));
        let mut decoded: Option<Value> = None;
        match (number, row_req) {
            (Some(n), Some(h)) => match cx.rules.schema.decode_message(payload, |_| Ok(h)) {
                Ok(m) => {
                    let v = cx.rules.schema.message_value(&m).ok();
                    cx.log(
                        "ws_request",
                        fields!("id" => msg_id, "number" => n, "message_name" => cx.rules.message_name(n),
                                "request_def" => format!("0x{:08X}", h.0),
                                "value" => v.as_ref().map(log_json), "bits_used" => m.bits_used,
                                "padding_bits" => m.padding_bits,
                                "attachment" => if m.attachment.is_empty() { Json::Null } else { s(hex(&m.attachment)) }),
                    );
                    decoded = v;
                }
                Err(e) => cx.log(
                    "ws_request",
                    fields!("id" => msg_id, "number" => n, "message_name" => cx.rules.message_name(n),
                            "request_def" => format!("0x{:08X}", h.0), "undecodable" => e.to_string(), "payload_hex" => hex(payload)),
                ),
            },
            _ => cx.log(
                "ws_request",
                fields!("id" => msg_id, "number" => number, "known" => false, "payload_hex" => hex(payload),
                        "hint" => "no request definition known for this message number"),
            ),
        }
        let number = number?;
        for feat in cx.features {
            if let Some(outs) = feat.on_request(
                number,
                msg_id,
                decoded.as_ref(),
                self.character,
                cx.account.as_mut(),
            ) {
                return Some(outs);
            }
        }
        let spec: Option<Json> = match cx.rules.cfg.get("ws_replies").get(number.to_string()) {
            Some(v) => Some(v.clone()),
            None => builtin(number).map(|m| json!(m)),
        };
        let spec: Option<Map<String, Json>> = spec.map(|v| match v {
            Json::String(m) => {
                let mut o = Map::new();
                o.insert("mode".into(), Json::String(m));
                o
            }
            Json::Object(o) => o,
            _ => Map::new(),
        });
        let response = cx.rules.response_def(number);
        if spec.is_none()
            && cx.rules.cfg.str("ws_unknown_reply") == Some("zero")
            && response.is_some()
            && self.stopped.is_none()
        {
            let h = response?;
            return Some(
                match self.reply(cx, number, msg_id, h, &Value::empty(), "zero", &[],
                                 fields!("code" => 0, "unverified" => true,
                                         "hint" => "a number this server has no reply for: answered with its response definition from ws_table_file, every member zero (code 0), so that the request does not block the replies behind it for 60 s; what it asked for was NOT done")) {
                    Ok(o) => vec![o],
                    Err(e) => {
                        cx.log("ws_reply", fields!("number" => number, "id" => msg_id, "mode" => "zero", "unanswered" => true,
                                                     "hint" => format!("response definition 0x{:08X} could not be built: {e}", h.0)));
                        Vec::new()
                    }
                },
            );
        }
        let spec = spec?;
        let mut mode = spec
            .get("mode")
            .and_then(Json::as_str)
            .unwrap_or("status_pair")
            .to_string();
        if let Some(reason) = &self.stopped {
            let reason = reason.clone();
            cx.log("ws_reply", fields!("number" => number, "id" => msg_id, "mode" => "stopped", "reason" => reason, "unanswered" => true));
            return Some(Vec::new());
        }
        if mode == "silence" {
            cx.log("ws_reply", fields!("number" => number, "id" => msg_id, "mode" => "silence", "unanswered" => true,
                                         "hint" => "left unanswered on purpose (ws_replies / built-in table); the client closes after 60 s without a reply"));
            return Some(Vec::new());
        }
        if decoded.is_none() && ["equip", "unequip", "node_select"].contains(&mode.as_str()) {
            mode = "item_refuse".into();
        }
        if decoded.is_none()
            && [
                "login",
                "family",
                "profile",
                "create",
                "select",
                "character_profile",
            ]
            .contains(&mode.as_str())
        {
            cx.log(
                "ws_reply",
                fields!("number" => number, "id" => msg_id, "mode" => mode, "unanswered" => true,
                                         "hint" => "request not decodable, cannot answer"),
            );
            return Some(Vec::new());
        }
        let dv = decoded.unwrap_or_else(Value::empty);
        let result = match mode.as_str() {
            "login" => self.reply_login(cx, number, msg_id, &dv, &spec),
            "family" => self.reply_family(cx, number, msg_id, &dv, &spec),
            "profile" => self.reply_profile(cx, number, msg_id, &dv, &spec),
            "create" => self.reply_create(cx, number, msg_id, &dv, &spec),
            "select" => self.reply_select(cx, number, msg_id, &dv, &spec),
            "character_profile" => self.reply_character_profile(cx, number, msg_id, &dv, &spec),
            "logout" => self.reply_logout(cx, number, msg_id, &spec),
            "story" => self.reply_story(cx, number, msg_id, &dv, &spec),
            "orbit" => self.reply_orbit(cx, number, msg_id, &spec),
            "status_pair" => self.reply_status_pair(cx, number, msg_id, &spec),
            "status_s64" => self.reply_status_s64(cx, number, msg_id, &spec),
            "code" => {
                let code = spec_int(&spec, "code", 0);
                self.reply(
                    cx,
                    number,
                    msg_id,
                    code_only(),
                    &Value::st([(0, Value::int(code))]),
                    "code",
                    &[],
                    fields!("code" => code),
                )
                .map(|o| vec![o])
            }
            "equip" | "unequip" => self.reply_item_change(cx, number, msg_id, &dv, &spec, &mode),
            "pickup" => self.reply_pickup(cx, number, msg_id, &dv, &spec),
            "item_transfer" => self.reply_item_transfer(cx, number, msg_id, &dv, &spec),
            "item_action" => self.reply_item_action(cx, number, msg_id, &dv, &spec),
            "node_select" => self.reply_node_select(cx, number, msg_id, &dv, &spec),
            "vendor_buy" => self.reply_vendor_buy(cx, number, msg_id, &dv, &spec),
            "vendor_sell" => self.reply_vendor_sell(cx, number, msg_id, &dv, &spec),
            "item_refuse" => self.reply_item_refuse(cx, number, msg_id, &spec, &mode),
            _ => {
                cx.log("ws_reply", fields!("number" => number, "id" => msg_id, "mode" => mode, "unanswered" => true, "hint" => "unknown reply mode"));
                Ok(Vec::new())
            }
        };
        Some(match result {
            Ok(o) => o,
            Err(e) => {
                cx.log("bap_error", fields!("error" => e, "number" => number));
                Vec::new()
            }
        })
    }

    // -- 503 login_account --
    fn reply_login(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let record = dv.get(0).cloned().unwrap_or_else(Value::empty);
        let raw = record.get(0).cloned().unwrap_or_else(Value::empty);
        let platform_id: Vec<u8> = (0..36u32)
            .map(|i| raw.get(i).and_then(Value::as_i64).unwrap_or(0) as u8)
            .collect();
        let client_key = record.get(0x28).and_then(Value::as_u64).unwrap_or(0);
        if let Some(identity) = &self.identity {
            if xuid_platform_id(identity, platform_id.len()).as_deref() != Some(&platform_id[..]) {
                self.stopped = Some("identity: the 503 login names another player".into());
                cx.log("ws_account_refused", fields!("platform_id" => hex(&platform_id), "bound_xuid" => identity,
                                                     "reason" => self.stopped.clone(),
                                                     "hint" => "the client's platform id is not the XUID of the ticket the gateway checked (wire.py SRX1)"));
                return Ok(Vec::new());
            }
        }
        let wanted = match cx.rules.cfg.get("ws_account_id") {
            Json::Null => None,
            Json::String(a) if a == "auto" => None,
            v => py_number(v).map(|i| i as u64),
        };
        let reuse = cx
            .account
            .as_ref()
            .is_some_and(|a| a.platform_id == platform_id);
        let created = if reuse {
            if let (Some(w), Some(a)) = (wanted, cx.account.as_mut()) {
                a.account_id = w;
            }
            false
        } else {
            let (acc, created) = cx.world.book.account_for(&platform_id, wanted, cx.now);
            *cx.account = Some(acc);
            created
        };
        let keep = cx.rules.cfg.flag_or("ws_keep_profile", true);
        let acc = cx.account.as_mut().ok_or("no account")?;
        acc.logins += 1;
        acc.client_key = json!(client_key);
        if !keep {
            acc.profile = None;
        }
        let (account_id, logins, has_profile, nchars, text) = (
            acc.account_id,
            acc.logins,
            acc.profile.is_some(),
            acc.characters.len(),
            acc.platform_text(),
        );
        self.logged_in = true;
        cx.save();
        let code = spec
            .get("code")
            .and_then(int_of)
            .unwrap_or_else(|| cx.rules.cfg.int("ws_login_code", 0));
        let now = Self::server_time(cx);
        let sums: Vec<i64> = cx
            .rules
            .cfg
            .get("ws_checksums")
            .as_array()
            .map(|a| a.iter().filter_map(int_of).collect())
            .unwrap_or_default();
        let mut v = BTreeMap::new();
        v.insert(0, Value::st([(0, Value::int(code)), (4, Value::int(0))]));
        v.insert(8, Value::Int(account_id as i128));
        v.insert(0x18, self.server_object(cx, now));
        if let Some(&a) = sums.first().filter(|x| **x != 0) {
            v.insert(0x10, Value::int(a));
        }
        if let Some(&b) = sums.get(1).filter(|x| **x != 0) {
            v.insert(0x14, Value::int(b));
        }
        cx.log("ws_account", fields!("platform_id" => hex(&platform_id), "platform_text" => text,
                                     "client_key" => format!("0x{client_key:016X}"), "account_id" => account_id,
                                     "account_hex" => format!("0x{account_id:016X}"), "new" => created, "logins" => logins,
                                     "has_profile" => has_profile, "characters" => nchars));
        let h = cx
            .rules
            .response_def(503)
            .ok_or("no 503 response definition")?;
        Ok(vec![self.reply(
            cx,
            number,
            msg_id,
            h,
            &Value::Struct(v),
            "login",
            &[],
            fields!("code" => code, "account_id" => account_id, "server_time" => now,
                                   "server_object_id" => format!("0x{UNIVERSE_ROOT:016X}")),
        )?])
    }

    // -- 206 fetch_family --
    fn reply_family(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let family = dv.get(0).and_then(Value::as_i64).unwrap_or(0);
        let root = dv.get(8).and_then(Value::as_u64).unwrap_or(0);
        let code = spec_int(spec, "code", 0);
        let mut records = Vec::new();
        let mut levels = Map::new();
        let mut nchars = 0;
        if family == i64::from(FAMILY_ROSTER) {
            let chars: Vec<Map<String, Json>> = match cx.account.as_ref() {
                Some(a) if self.logged_in && a.account_id == root => a.characters.clone(),
                _ => Vec::new(),
            };
            nchars = chars.len();
            let h = object_class(3, 0).ok_or("no class (3, 0)")?;
            let roster = Value::st([
                (0, Value::Int(root as i128)),
                (
                    8,
                    Value::st([
                        (0, Value::int(0)),
                        (
                            8,
                            Value::List(
                                chars
                                    .iter()
                                    .map(|c| Some(Value::Int(char_id(c) as i128)))
                                    .collect(),
                            ),
                        ),
                    ]),
                ),
            ]);
            records.push(QueuezObject {
                type_id: cx.rules.schema.get(h).map_err(|e| e.to_string())?.name_hash,
                object_id: root,
                payload: Self::encode(cx, h, &roster)?,
            });
            let hs = object_class(3, 1).ok_or("no class (3, 1)")?;
            let mode = cx.rules.cfg.get("ws_summary_gear").clone();
            let mode = if mode.is_null() && !cx.rules.cfg.raw().contains_key("ws_summary_gear") {
                json!("level")
            } else {
                mode
            };
            for c in &chars {
                let mut v = items::base_character_triple(c);
                if let Some(g) = items::summary_gear_value(c, &mode, &cx.rules.opts) {
                    v.insert(items::SUMMARY_GEAR, g);
                    levels.insert(char_id(c).to_string(), json!(items::character_level(c)));
                }
                if let Some(e) = items::emblem_plate_code(c, &cx.rules.opts) {
                    v.insert(
                        items::SUMMARY_PLATE,
                        Value::st([
                            (0, Value::Real(0.0)),
                            (4, Value::int(0)),
                            (8, Value::int(e)),
                        ]),
                    );
                }
                records.push(QueuezObject {
                    type_id: cx
                        .rules
                        .schema
                        .get(hs)
                        .map_err(|e| e.to_string())?
                        .name_hash,
                    object_id: char_id(c),
                    payload: Self::encode(cx, hs, &Value::Struct(v))?,
                });
            }
        }
        let e = self.fetches.entry((family, root)).or_insert(0);
        *e += 1;
        let version = *e;
        let attachment = queuez_update(&[QueuezFamily {
            family: family as u32,
            root,
            version,
            flags: 1,
            objects: records,
        }])
        .map_err(|e| e.to_string())?;
        let (variant, h, v) = if cx.rules.cfg.str("ws_206_body") == Some("status_pair") {
            (
                "status_pair",
                status_pair(),
                Value::st([(0, Value::int(code)), (4, Value::int(0))]),
            )
        } else {
            ("code", code_only(), Value::st([(0, Value::int(code))]))
        };
        Ok(vec![self.reply(cx, number, msg_id, h, &v, "family", &attachment,
                           fields!("code" => code, "family" => family, "root" => root, "body_variant" => variant,
                                   "update_version" => version, "update_flags" => 1,
                                   "roster_characters" => if family == i64::from(FAMILY_ROSTER) { json!(nchars) } else { Json::Null },
                                   "summary_levels" => if levels.is_empty() { Json::Null } else { Json::Object(levels) }))?])
    }

    fn family4_live(&self) -> Option<u64> {
        self.latest_sub(FAMILY_SELF)
            .filter(|s| s.snapshot_sent)
            .map(|s| s.root)
    }

    // -- 701 profile_set_account_profile --
    fn reply_profile(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let profile = dv.get(0).cloned().unwrap_or_else(Value::empty);
        let mut out = Vec::new();
        let mut version = None;
        let has_account = self.logged_in && cx.account.is_some();
        if has_account {
            if let Some(acc) = cx.account.as_mut() {
                acc.profile = Some(pyjson::to_json(&profile));
                acc.profile_updates += 1;
            }
            cx.save();
        }
        match self.family4_live() {
            Some(root) if has_account => {
                let h = object_class(4, 0).ok_or("no class (4, 0)")?;
                let v = Value::st([(0, Value::st([(0, Value::Int(root as i128)), (ACCOUNT_PROFILE_OFFSET, profile)]))]);
                let (p, ver) = self.push(cx, FAMILY_SELF, root, vec![(h, root, Some(v))], false, "account profile of 701 echoed (delta)", false)?;
                out.push(p);
                version = Some(ver);
            }
            _ => cx.log("ws_push", fields!("purpose" => "account profile of 701 echoed (delta)", "sent" => false,
                                           "reason" => if has_account { "family 4 has no snapshot on this connection yet" } else { "no account on this connection" })),
        }
        let code = spec_int(spec, "code", 0);
        let sv = self.status_value(cx, version);
        out.push(self.status_reply(
            cx,
            number,
            msg_id,
            code,
            sv,
            "profile",
            spec.get("shape").and_then(Json::as_str),
            fields!("pushed_version" => version),
        )?);
        Ok(out)
    }

    // -- 501 login_create_character --
    fn reply_create(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let code = spec_int(spec, "code", 0);
        if !self.logged_in || cx.account.is_none() {
            cx.log("ws_reply", fields!("number" => number, "id" => msg_id, "mode" => "create", "unanswered" => true,
                                       "hint" => "no account on this connection (no 503 yet)"));
            return Ok(Vec::new());
        }
        let n = cx.account.as_ref().map_or(0, |a| a.characters.len());
        if n >= MAX_CHARACTERS {
            cx.log("ws_character", fields!("created" => false, "reason" => format!("the account already has {MAX_CHARACTERS} characters")));
            let fc = spec_int(spec, "full_code", 1);
            let v = Value::st([
                (0, Value::st([(0, Value::int(fc)), (4, Value::int(0))])),
                (8, Value::int(0)),
            ]);
            return Ok(vec![self.reply(
                cx,
                number,
                msg_id,
                status_s64(),
                &v,
                "create",
                &[],
                fields!("code" => fc, "s64" => 0),
            )?]);
        }
        let triple = dv.get(0).cloned().unwrap_or_else(Value::empty);
        let name_bytes: Vec<u8> = (0..17u32)
            .map(|i| {
                dv.get(0x28)
                    .and_then(|b| b.get(0))
                    .and_then(|b| b.get(i))
                    .and_then(Value::as_i64)
                    .unwrap_or(0) as u8
            })
            .collect();
        let name: String = name_bytes
            .split(|b| *b == 0)
            .next()
            .unwrap_or(&[])
            .iter()
            .map(|b| char::from(*b))
            .collect();
        let key = pyjson::canonical(dv);
        let existing = self.creations.get(&key).copied().filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        });
        let repeated = existing.is_some();
        let now = cx.now;
        let cid = match existing {
            Some(id) => id,
            None => {
                let acc = cx.account.as_mut().ok_or("no account")?;
                let id = acc.add_character(
                    triple.get(0).and_then(Value::as_i64).unwrap_or(0),
                    triple.get(1).and_then(Value::as_i64).unwrap_or(0),
                    triple.get(2).and_then(Value::as_i64).unwrap_or(0),
                    pyjson::to_json(&dv.get(4).cloned().unwrap_or_else(Value::empty)),
                    &name,
                    now,
                );
                self.creations.insert(key, id);
                id
            }
        };
        self.character = Some(cid);
        let (account_id, total) = {
            let acc = cx.account.as_mut().ok_or("no account")?;
            if let Some(c) = acc.character_mut(cid) {
                c.insert("selected_t".into(), json!(round3(now)));
            }
            (acc.account_id, acc.characters.len())
        };
        cx.save();
        let c = Self::character(cx, Some(cid)).ok_or("character gone")?;
        cx.log("ws_character", fields!("created" => !repeated, "repeated_request" => if repeated { json!(true) } else { Json::Null },
                                       "character_id" => cid, "character_hex" => format!("0x{cid:016X}"),
                                       "race" => char_int(&c, "race"), "gender" => char_int(&c, "gender"), "klass" => char_int(&c, "class"),
                                       "character_name" => name, "account_id" => account_id, "account_characters" => total));
        let (mut out, version) = self.character_push(
            cx,
            cid,
            "new character: account object + character object (delta)",
            true,
            false,
        )?;
        let sv = self.status_value(cx, version);
        let v = Value::st([
            (0, Value::st([(0, Value::int(code)), (4, Value::int(sv))])),
            (8, Value::Int(cid as i128)),
        ]);
        out.push(self.reply(cx, number, msg_id, status_s64(), &v, "create", &[],
                            fields!("code" => code, "status_value" => sv, "pushed_version" => version, "s64" => cid))?);
        Ok(out)
    }

    // -- 504 login_character --
    fn reply_select(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let code = spec_int(spec, "code", 0);
        let wanted = dv.get(0).and_then(Value::as_u64).unwrap_or(0);
        let found = self.logged_in
            && cx
                .account
                .as_ref()
                .is_some_and(|a| a.character(wanted).is_some());
        let mut out = Vec::new();
        let mut version = None;
        if !found {
            cx.log("ws_character", fields!("selected" => false, "character_id" => wanted,
                                           "reason" => "no such character on this connection's account; status pair sent without an update"));
        } else {
            self.character = Some(wanted);
            let now = cx.now;
            if let Some(c) = cx.account.as_mut().and_then(|a| a.character_mut(wanted)) {
                c.insert("selected_t".into(), json!(round3(now)));
            }
            let c = Self::character(cx, Some(wanted)).ok_or("character gone")?;
            cx.log("ws_character", fields!("selected" => true, "character_id" => wanted, "character_hex" => format!("0x{wanted:016X}"),
                                           "race" => char_int(&c, "race"), "gender" => char_int(&c, "gender"), "klass" => char_int(&c, "class"),
                                           "character_name" => c.get("name")));
            let first = cx.rules.cfg.flag("ws_character_first");
            let (pushes, v) = self.character_push(
                cx,
                wanted,
                "character picked: account object + character object (delta)",
                false,
                first,
            )?;
            out.extend(pushes);
            version = v;
        }
        let sv = self.status_value(cx, version);
        out.push(self.status_reply(
            cx,
            number,
            msg_id,
            code,
            sv,
            "select",
            spec.get("shape").and_then(Json::as_str),
            fields!("pushed_version" => version, "character_id" => wanted),
        )?);
        Ok(out)
    }

    // -- 702 profile_set_character_profile --
    fn reply_character_profile(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let code = spec_int(spec, "code", 0);
        let profile = dv.get(0).cloned();
        let mut out = Vec::new();
        let mut version = None;
        let cid = self.character.filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        });
        if let (Some(id), Some(p)) = (cid, &profile) {
            let now = cx.now;
            if let Some(c) = cx.account.as_mut().and_then(|a| a.character_mut(id)) {
                c.insert("profile".into(), pyjson::to_json(p));
                c.insert("profile_t".into(), json!(round3(now)));
            }
            cx.save();
        }
        match (cid, &profile, self.family4_live()) {
            (Some(id), Some(p), Some(root)) if self.logged_in => {
                let h = object_class(4, 1).ok_or("no class (4, 1)")?;
                let pj = pyjson::to_json(p);
                let po = Self::profile_out(cx, Some(&pj)).unwrap_or_else(Value::empty);
                let v = Value::st([(0, Value::st([(0, Value::Int(id as i128)), (CHARACTER_PROFILE_OFFSET, po)]))]);
                let purpose = if Self::ammo_fractions(cx).is_some() {
                    "character profile of 702 echoed (delta) with ws_ammo_fractions"
                } else {
                    "character profile of 702 echoed (delta)"
                };
                let (o, ver) = self.push(cx, FAMILY_SELF, root, vec![(h, id, Some(v))], false, purpose, false)?;
                out.push(o);
                version = Some(ver);
            }
            _ => cx.log("ws_push", fields!("purpose" => "character profile of 702 echoed (delta)", "sent" => false,
                                           "reason" => if cid.is_none() { "no character is logged in on this connection" } else { "request not decodable or family 4 not live" })),
        }
        let sv = self.status_value(cx, version);
        out.push(self.status_reply(
            cx,
            number,
            msg_id,
            code,
            sv,
            "character_profile",
            spec.get("shape").and_then(Json::as_str),
            fields!("pushed_version" => version),
        )?);
        Ok(out)
    }

    // -- 505: the character logs out --
    fn reply_logout(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let code = spec_int(spec, "code", 0);
        let was = self.character;
        let keep = cx.rules.cfg.flag_or("ws_logout_keeps_character", true);
        let mut out = Vec::new();
        let mut version = None;
        if let Some(id) = was {
            if self.flags_dirty && self.logged_in && cx.account.is_some() {
                self.flags_dirty = false;
                let (p, v) =
                    self.character_push(cx, id, "story flags after 105 (delta)", false, false)?;
                out.extend(p);
                version = v;
            }
        }
        if !keep {
            self.character = None;
        }
        let sv = self.status_value(cx, version);
        out.push(self.status_reply(cx, number, msg_id, code, sv, "logout", spec.get("shape").and_then(Json::as_str),
                                   fields!("character_id" => was, "character_kept" => if was.is_some() { json!(keep) } else { Json::Null },
                                           "pushed_version" => version))?);
        Ok(out)
    }

    // -- 105: a story / activity clip was played --
    fn reply_story(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let code = spec_int(spec, "code", 0);
        let index = dv.get(0).and_then(Value::as_i64);
        let cid = self.character.filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        });
        let mut changes = Json::Null;
        if let (Some(id), Some(index)) = (cid, index) {
            let story_flags = cx
                .rules
                .cfg
                .get("ws_story_flags")
                .get(index.to_string())
                .cloned();
            let logged = self.logged_in;
            if let Some(acc) = cx.account.as_mut() {
                if let Some(c) = acc.character_mut(id) {
                    let story = c.entry("story").or_insert_with(|| json!([]));
                    if let Some(a) = story.as_array_mut() {
                        a.push(json!(index));
                    }
                    if let Some(ch) = story_flags.as_ref().filter(|v| truthy(v)) {
                        let u = c.entry("unlocks").or_insert_with(|| json!({}));
                        if let (Some(u), Some(m)) = (
                            u.as_object_mut(),
                            ch.get("character").and_then(Json::as_object),
                        ) {
                            for (k, v) in m {
                                u.insert(k.clone(), json!(int_of(v).unwrap_or(0)));
                            }
                        }
                    }
                }
                if let Some(ch) = story_flags.as_ref().filter(|v| truthy(v)) {
                    if logged {
                        for (key, target) in [
                            ("account", &mut acc.unlocks),
                            ("account_b", &mut acc.unlocks_b),
                        ] {
                            if let Some(m) = ch.get(key).and_then(Json::as_object) {
                                for (k, v) in m {
                                    target.insert(k.clone(), json!(int_of(v).unwrap_or(0)));
                                }
                            }
                        }
                    }
                    self.flags_dirty = true;
                    changes = ch.clone();
                }
            }
            cx.save();
        }
        cx.log("ws_story", fields!("index" => index, "character_id" => cid, "flag_changes" => changes,
                                   "hint" => "the client has played the clip of this story / activity index and follows its chain (next: a launch)"));
        let sv = self.status_value(cx, None);
        Ok(vec![self.status_reply(
            cx,
            number,
            msg_id,
            code,
            sv,
            "story",
            spec.get("shape").and_then(Json::as_str),
            fields!("story_index" => index),
        )?])
    }

    // -- 104 director_enter_orbit --
    fn reply_orbit(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let code = spec_int(spec, "code", 0);
        let now = Self::server_time(cx);
        let sv = self.status_value(cx, None);
        let obj = self.server_object(cx, now);
        let v = Value::st([
            (0, Value::st([(0, Value::int(code)), (4, Value::int(sv))])),
            (8, obj),
        ]);
        let h = cx
            .rules
            .response_def(104)
            .ok_or("no 104 response definition")?;
        Ok(vec![self.reply(cx, number, msg_id, h, &v, "orbit", &[],
                           fields!("code" => code, "server_time" => now, "server_object_id" => format!("0x{UNIVERSE_ROOT:016X}")))?])
    }

    fn reply_status_pair(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let code = spec_int(spec, "code", 0);
        let value = match spec.get("value") {
            Some(v) => int_of(v).unwrap_or(0),
            None => self.status_value(cx, None),
        };
        Ok(vec![self.status_reply(
            cx,
            number,
            msg_id,
            code,
            value,
            "status_pair",
            spec.get("shape").and_then(Json::as_str),
            json!({}),
        )?])
    }

    fn reply_status_s64(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let code = spec_int(spec, "code", 0);
        let value = match spec.get("value") {
            Some(v) => int_of(v).unwrap_or(0),
            None => self.status_value(cx, None),
        };
        let ident = spec.get("id").and_then(py_number).unwrap_or(0);
        let v = Value::st([
            (
                0,
                Value::st([(0, Value::int(code)), (4, Value::int(value))]),
            ),
            (8, Value::int(ident)),
        ]);
        Ok(vec![self.reply(
            cx,
            number,
            msg_id,
            status_s64(),
            &v,
            "status_s64",
            &[],
            fields!("code" => code, "status_value" => value, "s64" => ident),
        )?])
    }

    /// worldserver `_reply_item_refuse` (also the answer of the inventory / vendor modes not ported yet: the request is
    /// refused, the client's queue keeps moving).
    fn reply_item_refuse(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        spec: &Map<String, Json>,
        mode: &str,
    ) -> Result<Vec<Out>, String> {
        let refuse = spec
            .get("refuse_code")
            .and_then(int_of)
            .unwrap_or_else(|| cx.rules.cfg.int("ws_item_refuse_code", 4));
        let name = item_request_name(number);
        cx.log("ws_item", fields!("request" => name, "done" => false, "mode" => mode,
                                  "reason" => "not carried out by this server: answered as refused so that the client's request queue keeps moving"));
        Ok(vec![self.status_reply(
            cx,
            number,
            msg_id,
            refuse,
            0,
            "item_refuse",
            spec.get("shape").and_then(Json::as_str),
            fields!("request" => name, "unverified" => true),
        )?])
    }

    // -- 403 / 404: the inventory screen equips / takes off an item (game/ITEMS.md section 4) --
    /// worldserver `_item_change`.
    fn reply_item_change(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
        action: &str,
    ) -> Result<Vec<Out>, String> {
        let name = item_request_name(number);
        let refuse = spec
            .get("refuse_code")
            .and_then(int_of)
            .unwrap_or_else(|| cx.rules.cfg.int("ws_item_refuse_code", 4));
        let cid = self.character.filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        });
        let iid = dv.get(0).and_then(Value::as_int).map(|i| i as u64);
        let (Some(cid), Some(iid)) = (cid, iid) else {
            cx.log("ws_item", fields!("request" => name, "done" => false,
                                      "reason" => if cid.is_none() { "no character on this connection" } else { "no instance id" }));
            return Ok(vec![self.status_reply(
                cx,
                number,
                msg_id,
                refuse,
                0,
                "item_refuse",
                None,
                fields!("request" => name, "unverified" => true),
            )?]);
        };
        let mut c = Self::character(cx, Some(cid)).ok_or("character gone")?;
        let result = if action == "equip" {
            let inv = cx
                .account
                .as_ref()
                .map(|a| a.inventory.clone())
                .unwrap_or_default();
            crate::econ::equip_item(&mut c, &inv, &cx.rules.catalog, iid, &cx.rules.opts)
        } else {
            items::unequip_item(&mut c, iid)
        };
        let (changes, note) = match result {
            Ok(r) => r,
            Err(e) => {
                cx.log(
                    "ws_item",
                    fields!("request" => name, "done" => false, "character_id" => cid,
                                          "instance_id" => format!("0x{iid:016X}"), "reason" => e),
                );
                return Ok(vec![self.status_reply(
                    cx,
                    number,
                    msg_id,
                    refuse,
                    0,
                    "item_refuse",
                    None,
                    fields!("request" => name, "unverified" => true),
                )?]);
            }
        };
        if let Some(slot) = note.get("equip_slot").and_then(int_of) {
            items::note_player_slot(&mut c, slot);
        }
        Self::put_character(cx, c.clone());
        cx.save();
        let (mut out, pushes) = self.items_push(
            cx,
            cid,
            &changes,
            &format!("{}: equipped ids (delta)", name.unwrap_or("item")),
        )?;
        let mut pushes = pushes;
        if !pushes.iter().any(|p| p.0 == FAMILY_PEER) {
            if let Some(p) = self.peer_push(
                cx,
                &c,
                &format!(
                    "family-0 (peer) delta: gear after {}",
                    name.unwrap_or("item")
                ),
                false,
            )? {
                out.push(p);
                pushes.push((FAMILY_PEER, 0));
            }
        }
        let version = pushes.iter().find(|p| p.0 == FAMILY_SELF).map(|p| p.1);
        let mut f = Json::Object(note);
        if let Json::Object(m) = &mut f {
            m.insert("request".into(), json!(name));
            m.insert("done".into(), json!(true));
            m.insert("character_id".into(), json!(cid));
        }
        cx.log("ws_item", f);
        let code = spec_int(spec, "code", 0);
        let sv = self.status_value(cx, version);
        out.push(self.status_reply(
            cx,
            number,
            msg_id,
            code,
            sv,
            action,
            spec.get("shape").and_then(Json::as_str),
            fields!("request" => name, "pushed_version" => version, "unverified" => true),
        )?);
        Ok(out)
    }

    /// worldserver `_reply_node_select` (801 / 802: {s64 item instance id, s8 node}, F611) through progression_x360's price
    /// wrapper (_w_reply_node_select: an upgrade that costs materials is refused while they are short, else taken after it).
    fn reply_node_select(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let name = item_request_name(number);
        let refuse = spec
            .get("refuse_code")
            .and_then(int_of)
            .unwrap_or_else(|| cx.rules.cfg.int("ws_item_refuse_code", 4));
        let cid = self.character.filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        });
        let iid = dv.get(0).and_then(Value::as_int).map(|i| i as u64);
        let node = dv.get(8).and_then(Value::as_int).map(|i| i as i64);
        let (Some(cid), Some(iid), Some(node)) = (cid, iid, node) else {
            cx.log("ws_item", fields!("request" => name, "done" => false,
                                      "reason" => if cid.is_none() { "no character on this connection" } else { "not decodable" }));
            return Ok(vec![self.status_reply(
                cx,
                number,
                msg_id,
                refuse,
                0,
                "item_refuse",
                None,
                fields!("request" => name, "unverified" => true),
            )?]);
        };
        let mut c = Self::character(cx, Some(cid)).ok_or("character gone")?;
        let mut inv = cx
            .account
            .as_ref()
            .map(|a| a.inventory.clone())
            .unwrap_or_default();
        let prog = cx.rules.opts.econ.progression.clone();
        let plan = match prog.as_ref() {
            Some(p) if crate::econ::progression::record(&c).is_some() => {
                crate::econ::progression::upgrade_plan(
                    p,
                    &mut c,
                    &cx.rules.catalog,
                    iid,
                    node,
                    &cx.rules.opts,
                )
            }
            _ => None,
        };
        if let Some(plan) = &plan {
            let cost: Vec<(i64, i64)> = plan["cost"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| Some((k.parse().ok()?, int_of(v)?)))
                        .collect()
                })
                .unwrap_or_default();
            let short_of: Vec<i64> = cost
                .iter()
                .filter(|(i, n)| crate::gear::stack_total(&c, &inv, *i) < *n)
                .map(|(i, _)| *i)
                .collect();
            let short = !short_of.is_empty();
            if short {
                Self::put_character(cx, c);
                cx.log("progression", fields!("character_id" => cid, "refused" => plan["key"], "index" => plan["index"], "cost" => plan["cost"]));
                // progression_x360 _w_node_select's NEED <cost> notice (Y10, AUDIT_A1 #8)
                let (title, sub) = crate::econ::progression::need_notice(plan, &cost, &short_of);
                self.vendor_notice(cx, "prog_cost", &title, &sub, 8.0);
                return Ok(vec![self.status_reply(
                    cx,
                    number,
                    msg_id,
                    refuse,
                    0,
                    "item_refuse",
                    None,
                    fields!("request" => "talent_node_select", "unverified" => true),
                )?]);
            }
        }
        let modifiers = cx.rules.cfg.flag_or("ws_node_modifier_words", true);
        let (changes, note) = match crate::nodes::select_node(
            &mut c,
            &cx.rules.catalog,
            iid,
            node,
            modifiers,
            &cx.rules.opts,
        ) {
            Ok(r) => r,
            Err(e) => {
                Self::put_character(cx, c);
                cx.log("ws_item", fields!("request" => name, "done" => false, "character_id" => cid,
                                          "instance_id" => format!("0x{iid:016X}"), "node" => node, "reason" => e));
                return Ok(vec![self.status_reply(
                    cx,
                    number,
                    msg_id,
                    refuse,
                    0,
                    "item_refuse",
                    None,
                    fields!("request" => name, "unverified" => true),
                )?]);
            }
        };
        Self::put_character(cx, c.clone());
        cx.save();
        let (mut out, pushes) = self.items_push(
            cx,
            cid,
            &changes,
            &format!(
                "{}: the item's talent nodes (delta)",
                name.unwrap_or("item")
            ),
        )?;
        let version = pushes.iter().find(|p| p.0 == FAMILY_SELF).map(|p| p.1);
        let mut f = Json::Object(note);
        if let Json::Object(m) = &mut f {
            m.retain(|_, v| !v.is_null());
            m.insert("request".into(), json!(name));
            m.insert("done".into(), json!(true));
            m.insert("character_id".into(), json!(cid));
        }
        cx.log("ws_item", f);
        let sv = self.status_value(cx, version);
        out.push(self.status_reply(
            cx,
            number,
            msg_id,
            spec_int(spec, "code", 0),
            sv,
            "node_select",
            None,
            fields!("request" => name, "pushed_version" => version, "unverified" => true),
        )?);
        if let (Some(plan), Some(_p)) = (plan, prog) {
            if crate::econ::progression::applied(&c, iid, &plan, &cx.rules.opts) {
                let mut taken = items::Changes::default();
                let mut cost: Vec<(i64, i64)> = plan["cost"]
                    .as_object()
                    .map(|m| {
                        m.iter()
                            .filter_map(|(k, v)| Some((k.parse().ok()?, int_of(v)?)))
                            .collect()
                    })
                    .unwrap_or_default();
                cost.sort();
                for (i, n) in cost {
                    taken.merge(crate::gear::take_items(
                        &mut c,
                        &mut inv,
                        &cx.rules.catalog,
                        i,
                        n,
                    )?);
                }
                if let Some(s) = items::state_mut(&mut c, false) {
                    let info = crate::nodes::item_info_mut(s, iid);
                    if let Some(Json::Array(paid)) = info.get("paid").cloned() {
                        let mut set: std::collections::BTreeSet<String> = paid
                            .iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect();
                        set.insert(plan["key"].as_str().unwrap_or("").to_string());
                        info.insert("paid".into(), json!(set));
                    }
                }
                if let Some(a) = cx.account.as_mut() {
                    a.inventory = inv;
                }
                Self::put_character(cx, c);
                cx.save();
                let (pushes, _p) = self.items_push(
                    cx,
                    cid,
                    &taken,
                    "progression: an upgrade's materials (delta)",
                )?;
                let last = out.pop();
                out.extend(pushes);
                out.extend(last);
                cx.log("progression", fields!("character_id" => cid, "paid" => plan["key"], "index" => plan["index"], "cost" => plan["cost"]));
            }
        }
        Ok(out)
    }

    // -- 601 loot_pickup_item: the player walked into a drop (game/ITEMS.md section 12, REQUESTS R65) --
    /// worldserver `_reply_pickup`: the response (0x808017AB) is the status pair followed by the request's nonce triple.
    fn reply_pickup(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let refuse = spec
            .get("refuse_code")
            .and_then(int_of)
            .unwrap_or_else(|| cx.rules.cfg.int("ws_item_refuse_code", 4));
        let triple = dv.get(8).cloned().unwrap_or_else(Value::empty);
        let nonce = triple.get(0).cloned().unwrap_or_else(Value::empty);
        let serial = nonce.get(0).and_then(Value::as_int);
        let ident = nonce.get(8).and_then(Value::as_int);
        let third = triple.get(0x10).and_then(Value::as_int).unwrap_or(0);
        let echo = vec![(
            8u32,
            Value::st([
                (
                    0,
                    Value::st([
                        (0, Value::Int(serial.unwrap_or(0))),
                        (8, Value::Int(ident.unwrap_or(0))),
                    ]),
                ),
                (0x10, Value::Int(third)),
            ]),
        )];
        let cid = self.character.filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        });
        let shape = spec.get("shape").and_then(Json::as_str);
        let entry = match (cid, serial, ident) {
            (Some(c), Some(s_), Some(i_)) => {
                let ch = Self::character(cx, Some(c)).ok_or("character gone")?;
                items::find_pending_loot(&ch, s_ as i64, i_ as i64)
            }
            _ => None,
        };
        let Some(entry) = entry else {
            cx.log("ws_item", fields!("request" => "loot_pickup_item", "done" => false, "key" => dv.get(0).and_then(Value::as_i64),
                                      "nonce" => [serial.map(|x| x as i64), ident.map(|x| x as i64)], "third" => third as i64,
                                      "reason" => if cid.is_some() { "no pending drop of this character carries that nonce" } else { "no character" },
                                      "unverified" => true));
            return Ok(vec![self.status_reply_with(
                cx,
                number,
                msg_id,
                refuse,
                0,
                "item_refuse",
                shape,
                fields!("request" => "loot_pickup_item", "unverified" => true),
                echo,
            )?]);
        };
        let cid = cid.ok_or("no character")?;
        let (mut out, pushes, note) = match self.deliver_pending(
            cx,
            cid,
            &entry,
            "loot_pickup_item: the picked-up item (delta)",
            "loot_pickup_item: the drop's entry cleared",
        )? {
            Ok(r) => r,
            Err(e) => {
                cx.log(
                    "ws_item",
                    fields!("request" => "loot_pickup_item", "done" => false, "reason" => e),
                );
                return Ok(vec![self.status_reply_with(
                    cx,
                    number,
                    msg_id,
                    refuse,
                    0,
                    "item_refuse",
                    shape,
                    fields!("request" => "loot_pickup_item", "unverified" => true),
                    echo,
                )?]);
            }
        };
        let mut f = Json::Object(note);
        if let Json::Object(m) = &mut f {
            m.insert("request".into(), json!("loot_pickup_item"));
            m.insert("done".into(), json!(true));
            m.insert("entry".into(), json!(entry.entry));
        }
        cx.log("ws_item", f);
        let version = pushes
            .iter()
            .filter(|p| p.0 == FAMILY_SELF)
            .map(|p| p.1)
            .max();
        let code = spec_int(spec, "code", 0);
        let sv = self.status_value(cx, version);
        out.push(self.status_reply_with(cx, number, msg_id, code, sv, "pickup", shape,
                                        fields!("request" => "loot_pickup_item", "pushed_version" => version, "unverified" => true), echo)?);
        Ok(out)
    }

    /// worldserver `_drop_to_inventory` and the two pushes after it (the pickup 601 and the drop fall-back): the pending drop's item
    /// into the inventory through the prod wrappers (gear::add_item_with: fr2 engram_room's LOST ITEMS / vault when its bucket is full,
    /// fr2 ilvl's stage of the dropping table), the account saved, the item's delta and the drop's cleared entry pushed.
    /// -> Ok(Err(why)) when the item could not be added (nothing changed); Err only for a push that failed after the save.
    fn deliver_pending(
        &mut self,
        cx: &mut Cx,
        cid: u64,
        entry: &items::Pending,
        item_purpose: &str,
        clear_purpose: &str,
    ) -> Result<Result<(Vec<Out>, Pushed, Map<String, Json>), String>, String> {
        let mut c = Self::character(cx, Some(cid)).ok_or("character gone")?;
        let acc_id = cx.account.as_ref().map_or(0, |a| a.account_id);
        let mut inv = cx
            .account
            .as_ref()
            .map(|a| a.inventory.clone())
            .unwrap_or_default();
        // fr2 ilvl's pickup: the dropping table's ilvl_stage, else the entry's own fr2_stage
        let stage = entry
            .raw
            .get("table")
            .and_then(Json::as_str)
            .and_then(|t| cx.rules.loot.tables.get(t))
            .and_then(|t| t.get("ilvl_stage"))
            .and_then(Json::as_str)
            .or_else(|| entry.raw.get("fr2_stage").and_then(Json::as_str))
            .map(str::to_string);
        let added = items::drop_to_inventory(
            &mut c,
            acc_id,
            &mut inv,
            &cx.rules.catalog,
            entry,
            &cx.rules.opts,
            stage.filter(|_| cx.rules.opts.econ.fr2_on("ilvl")),
        );
        let (changes, note) = match added {
            Ok(r) => r,
            Err(e) => return Ok(Err(e)),
        };
        if let Some(a) = cx.account.as_mut() {
            a.inventory = inv;
        }
        Self::put_character(cx, c.clone());
        cx.save();
        let (mut out, mut pushes) = self.items_push(cx, cid, &changes, item_purpose)?;
        let cleared = Value::st([(
            0,
            Value::st([
                (0, Value::Int(cid as i128)),
                (items::CHARACTER_LOOT, items::loot_cleared(entry.entry)),
            ]),
        )]);
        let hc = object_class(4, 1).ok_or("no class (4, 1)")?;
        if let Some((p, v)) =
            self.push_family4(cx, vec![(hc, cid, Some(cleared))], clear_purpose)?
        {
            out.push(p);
            pushes.push((FAMILY_SELF, v));
        }
        Ok(Ok((out, pushes, note)))
    }

    /// The character this session's link plays, when the account still holds it.
    fn own_character(&self, cx: &Cx) -> Option<u64> {
        self.character.filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        })
    }

    /// worldserver `_drop_fallback_tick` (DROP1, research/playtest/pt_20261104/NOTES_DROP1.md; the port had left it out): drops
    /// nobody picked up (no request 601) within ws_loot_drop_fallback seconds (DEFAULTS 60; null = off) go into the inventory the way
    /// a pickup puts them (deliver_pending: a full bucket overflows to LOST ITEMS / the vault where the prod wrappers do) and leave
    /// the world. A drop that still finds no room stays in the world (a pickup can take it once there is room), marked
    /// fallback_failed, and is not tried again; any other refusal drops the entry. The player actor calls this after every tick of
    /// the link and wakes itself for the next drop due (actor.rs arm_drop_wake).
    pub fn drop_fallback_tick(&mut self, cx: &mut Cx) -> Vec<Out> {
        let Some(limit) = drop_fallback_limit(&cx.rules.cfg) else {
            return Vec::new();
        };
        let Some(cid) = self.own_character(cx) else {
            return Vec::new();
        };
        let Some(ch) = Self::character(cx, Some(cid)) else {
            return Vec::new();
        };
        let now = cx.now;
        // at most DROP_FALLBACK_PER_TICK per tick (not in the Python, which never had a backlog: the port's missing fall-back left up to
        // 45 drops on one character, 2026-11-03); the rest go at the actor's next DropWake, 1 s later
        let old: Vec<items::Pending> = items::pending_loot(&ch)
            .into_iter()
            .filter(|e| fallback_waits(e) && now - pending_t(e) >= limit)
            .take(DROP_FALLBACK_PER_TICK)
            .collect();
        let mut out = Vec::new();
        for entry in old {
            let r = self.deliver_pending(
                cx,
                cid,
                &entry,
                "loot drop not picked up: into the inventory (delta)",
                "loot drop not picked up: entry cleared",
            );
            match r {
                Ok(Ok((o, _pushes, note))) => {
                    out.extend(o);
                    let mut m = note;
                    m.remove("index");
                    m.remove("hint");
                    m.retain(|_, v| !v.is_null());
                    m.insert("request".into(), json!("loot_drop_fallback"));
                    m.insert("done".into(), json!(true));
                    m.insert("character_id".into(), json!(cid));
                    m.insert("index".into(), json!(entry.index));
                    m.insert("after_s".into(), json!(limit));
                    m.insert("hint".into(), json!("the drop was not picked up (no request 601) within ws_loot_drop_fallback: it went into the inventory"));
                    cx.log("ws_item", Json::Object(m));
                }
                Ok(Err(e)) => {
                    let full = e.contains("is full");
                    if let Some(mut c) = Self::character(cx, Some(cid)) {
                        if full {
                            // the bucket is full: the drop stays in the world and the fall-back is not tried again (the Python's
                            // run 065438Z retried and logged it every 0.5 s)
                            let t = (now * 10.0).round_ties_even() / 10.0; // Python round(t, 1)
                            items::mark_pending_loot(
                                &mut c,
                                entry.entry,
                                "fallback_failed",
                                json!(t),
                            );
                        } else {
                            items::clear_pending_loot(&mut c, entry.entry);
                        }
                        Self::put_character(cx, c);
                        cx.save();
                    }
                    let mut raw = entry.raw.clone();
                    raw.insert("entry".into(), json!(entry.entry));
                    let mut f = fields!("request" => "loot_drop_fallback", "done" => false, "reason" => e, "entry" => raw);
                    if full {
                        f["kept_in_world"] = json!(true);
                    }
                    cx.log("ws_item", f);
                }
                Err(e) => {
                    // a push failed after the item was saved into the inventory (the entry is cleared in the state)
                    cx.log("ws_item", fields!("request" => "loot_drop_fallback", "done" => true, "character_id" => cid,
                                              "index" => entry.index, "after_s" => limit, "push_error" => e));
                }
            }
        }
        out
    }

    /// Seconds until the next drop of this link's character is due for the fall-back (0 = due now); None = none waits or it is off.
    pub fn drop_fallback_due(
        &self,
        rules: &Rules,
        account: Option<&Account>,
        now: f64,
    ) -> Option<f64> {
        let limit = drop_fallback_limit(&rules.cfg)?;
        let ch = account?.character(self.character?)?;
        items::pending_loot(ch)
            .iter()
            .filter(|e| fallback_waits(e))
            .map(|e| (pending_t(e) + limit - now).max(0.0))
            .reduce(f64::min)
    }

    /// worldserver `_reply_item_transfer` (405, R206 4 / F740): with ws_item_transfer a move into or out of the vault.
    fn reply_item_transfer(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let cid = self.character.filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        });
        let Some(cid) = cid.filter(|_| cx.rules.cfg.flag("ws_item_transfer")) else {
            return self.reply_item_refuse(cx, number, msg_id, spec, "item_transfer");
        };
        let name = item_request_name(number);
        let refuse = spec
            .get("refuse_code")
            .and_then(int_of)
            .unwrap_or_else(|| cx.rules.cfg.int("ws_item_refuse_code", 4));
        let g = |off: u32, d: i64| dv.get(off).and_then(Value::as_i64).unwrap_or(d);
        let iid = dv.get(8).and_then(Value::as_int).map_or(0, |i| i as u64);
        let mut c = Self::character(cx, Some(cid)).ok_or("character gone")?;
        let mut inv = cx
            .account
            .as_ref()
            .map(|a| a.inventory.clone())
            .unwrap_or_default();
        let vault_map = cx.rules.cfg.get("ws_vault_buckets").clone();
        let kept = crate::econ::shader_kept(&c, &cx.rules.opts, iid, false)
            .map(|t| format!("{t}: it does not go into the vault"));
        // postmaster_x360 "claim": a 405 from the Postmaster's row is the vault's move with its transfer list
        let claim = cx
            .rules
            .opts
            .econ
            .postmaster_claim
            .clone()
            .filter(|(v, _)| *v == g(0, -1));
        let vault_map = match &claim {
            Some((_v, t)) => t.clone(),
            None => vault_map,
        };
        let vendor = if claim.is_some() {
            crate::gear::VAULT_VENDOR
        } else {
            g(0, -1)
        };
        let r = if let Some(k) = kept {
            Err(k)
        } else {
            crate::gear::transfer_item(
                &mut c,
                &mut inv,
                &cx.rules.catalog,
                vendor,
                g(1, -1),
                iid,
                g(0x10, -1),
                g(0x14, 1),
                if vault_map.is_null() {
                    None
                } else {
                    Some(&vault_map)
                },
            )
        };
        let (mut changes, note) = match r {
            Ok(x) => x,
            Err(e) => {
                cx.log("ws_item", fields!("request" => name, "done" => false, "value" => log_json(dv), "reason" => e));
                return Ok(vec![self.status_reply(
                    cx,
                    number,
                    msg_id,
                    refuse,
                    0,
                    "item_refuse",
                    None,
                    fields!("request" => name, "unverified" => true),
                )?]);
            }
        };
        if !cx.rules.cfg.flag_or("ws_transfer_item_object", true) {
            changes.items.clear();
        }
        if let Some(a) = cx.account.as_mut() {
            a.inventory = inv;
        }
        Self::put_character(cx, c);
        cx.save();
        let (mut out, pushes) = self.items_push(
            cx,
            cid,
            &changes,
            "405 vault transfer: the slots and the item (delta)",
        )?;
        let version = pushes.iter().find(|p| p.0 == FAMILY_SELF).map(|p| p.1);
        let mut f = Json::Object(note);
        if let Json::Object(m) = &mut f {
            m.insert("request".into(), json!(name));
            m.insert("done".into(), json!(true));
        }
        cx.log("ws_item", f);
        let code = spec_int(spec, "code", 0);
        let sv = self.status_value(cx, version);
        out.push(self.status_reply(
            cx,
            number,
            msg_id,
            code,
            sv,
            "item_transfer",
            None,
            fields!("request" => name, "pushed_version" => version, "unverified" => true),
        )?);
        Ok(out)
    }

    // ---- loot (worldserver `_loot_tick` / `_loot_grant`) ----
    /// The host-link loot events of this session's character (loot.drain + Triggers.due + `_loot_grant` each).
    pub fn on_loot(&mut self, cx: &mut Cx, events: &[crate::loot::LootIn]) -> Vec<Out> {
        let Some(cid) = self.character.filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        }) else {
            return Vec::new();
        };
        if !cx.rules.loot.enabled() || !self.logged_in {
            return Vec::new();
        }
        let mut out = Vec::new();
        // fr7_cave's loot.Config.squad_table wrapper (Y10): a cave squad's kill rolls the cave's / the running event's table
        let due = {
            let (world, rules, now) = (cx.world, cx.rules, cx.now);
            let cave = rules.opts.cave.as_deref();
            let ov = |slot: Option<(i64, i64, i64)>, what: &str| {
                world
                    .cave
                    .squad_table(cave, slot, what, now, |t| rules.loot.tables.contains_key(t))
            };
            rules.loot.due_with(events, &ov)
        };
        for (table, trigger) in due {
            match self.loot_grant(cx, cid, &table, trigger) {
                Ok(o) => out.extend(o),
                Err(e) => cx.log("bap_error", fields!("error" => e, "where" => "loot_grant")),
            }
        }
        out
    }

    /// worldserver `_loot_grant`: one roll of `table` applied and pushed.
    pub fn loot_grant(
        &mut self,
        cx: &mut Cx,
        cid: u64,
        table: &str,
        trigger: Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        self.loot_grant_with(cx, cid, table, trigger, None)
    }

    /// `_loot_grant` with pre_changes (a dismantled item's emptied slot goes into the same family-4 delta), through
    /// econ_income's wrapper (a row's weekly limit; after the grant the pledge mirror and the rank engrams).
    pub fn loot_grant_with(
        &mut self,
        cx: &mut Cx,
        cid: u64,
        table: &str,
        trigger: Map<String, Json>,
        pre: Option<items::Changes>,
    ) -> Result<Vec<Out>, String> {
        let shared = trigger.get("shared").is_some_and(crate::config::truthy);
        let src = trigger
            .get("type")
            .or_else(|| trigger.get("source"))
            .cloned()
            .unwrap_or(Json::Null);
        let beat = trigger.get("beat").cloned().unwrap_or(Json::Null);
        let mark = cx.notes.len();
        // cosmo_roam_x360's _loot_grant wrapper (fr7_cave grant_table / count_drops): inside missive_drop's, outside econ_income's
        let cave = cx.rules.opts.cave.clone();
        let (use_table, capped) = match &cave {
            Some(c) => cx.world.cave.grant_table(c, table, cid, cx.now, |t| {
                cx.rules.loot.tables.contains_key(t)
            }),
            None => (table.to_string(), false),
        };
        self.last_roll_drops = 0;
        let mut out = self.loot_grant_income(cx, cid, &use_table, trigger, pre)?;
        if let Some(c) = cave
            .as_deref()
            .filter(|c| cx.world.cave.capped(c, &use_table))
        {
            let n = std::mem::take(&mut self.last_roll_drops);
            cx.world.cave.count(c, cid, cx.now, n);
            if let Some(ev) = cx.world.cave.took_part(c, cid, cx.now) {
                cx.log("cosmo_cave", fields!("stream_part" => true, "character_id" => cid, "period" => ev["window"].clone(),
                                             "hint" => "PF8: cave_window open for this character (its first stream roll of the period)"));
                self.publish.push(("cave_window".into(), ev));
            }
        }
        if capped {
            cx.log("cosmo_cave", fields!("capped" => true, "character_id" => cid, "table" => table, "used" => use_table.clone(),
                                         "hint" => "P3: the player's cap for this window is reached: this kill rolled the ordinary table"));
        }
        // X4 (mission / crucible notices): what the grant's own loot_roll line says, as "loot_grant" on the bus
        if let Some(n) = cx.notes[mark..].iter().rev().find(|n| {
            n.name == "loot_roll" && n.fields.get("table").and_then(Json::as_str) == Some(table)
        }) {
            let granted = n
                .fields
                .get("granted")
                .cloned()
                .unwrap_or_else(|| json!([]));
            let not_granted = n
                .fields
                .get("not_granted")
                .cloned()
                .unwrap_or_else(|| json!([]));
            let mut items_info = Map::new();
            for g in granted
                .as_array()
                .into_iter()
                .flatten()
                .chain(not_granted.as_array().into_iter().flatten())
            {
                if let Some(i) = g.get("index").and_then(int_of) {
                    let cat = &cx.rules.catalog;
                    // KC-1: + the engram's tier (engram rows have no "tier") and the bucket, for the chat's drop lines
                    items_info.insert(i.to_string(), json!({"name": cat.item_get(i, "name"), "tier": cat.item_get(i, "tier"),
                                                            "instanced": cat.item_get(i, "instanced"), "engram": cat.item_get(i, "engram"),
                                                            "bucket": cat.item_get(i, "bucket")}));
                }
            }
            let xuid = cx.account.as_ref().map(Account::xuid);
            self.publish.push(("loot_grant".into(), json!({"xuid": xuid, "character_id": cid, "table": table, "beat": beat,
                                                           "granted": granted, "not_granted": not_granted, "items": items_info})));
        }
        // missive_drop_x360 (REL1-F): its _loot_grant wrapper sits outside econ_income's
        out.extend(self.missive_roll(cx, cid, table, src, shared));
        Ok(out)
    }

    /// `_loot_grant` through econ_income's wrapper.
    fn loot_grant_income(
        &mut self,
        cx: &mut Cx,
        cid: u64,
        table: &str,
        trigger: Map<String, Json>,
        pre: Option<items::Changes>,
    ) -> Result<Vec<Out>, String> {
        let Some(inc) = cx.rules.opts.econ.income.clone() else {
            return self.loot_grant_core(cx, cid, table, trigger, pre);
        };
        let beat = trigger
            .get("beat")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        let row = inc.row_for_beat(&beat).cloned();
        let c = Self::character(cx, Some(cid)).ok_or("character gone")?;
        let mut weekly = (true, None, 0);
        if let Some(r) = &row {
            weekly = crate::econ::income::weekly(&c, r, cx.now);
            if !weekly.0 {
                cx.log("econ_income", fields!("what" => "refused", "row" => r.get("id"), "character_id" => cid, "week" => weekly.1, "used" => weekly.2));
                return Ok(Vec::new());
            }
        }
        let before = crate::econ::income::reps(&inc, &c);
        let mut out = self.loot_grant_core(cx, cid, table, trigger, pre)?;
        let mut c = Self::character(cx, Some(cid)).ok_or("character gone")?;
        if let Some(r) = &row {
            crate::econ::income::record_grant(&mut c, r, weekly.1, weekly.2);
            Self::put_character(cx, c.clone());
            cx.save();
            cx.log("econ_income", fields!("what" => "granted", "row" => r.get("id"), "table" => table, "character_id" => cid));
        }
        // REL1-C pledge: the Vanguard / Crucible gain mirrored onto the worn faction item's progression
        if let Some((fac, index)) = crate::econ::income::pledged(&inc, &c) {
            let after = crate::econ::income::reps(&inc, &c);
            let gain = crate::econ::income::pledge_gain(&inc, &before, &after);
            if gain > 0 {
                let mut inv = cx
                    .account
                    .as_ref()
                    .map(|a| a.inventory.clone())
                    .unwrap_or_default();
                let x = crate::econ::XpCtx {
                    earning: true,
                    bounty: false,
                    carry: &cx.world.xp_carry,
                };
                let mut lines = Vec::new();
                let (d, _n) = crate::econ::add_xp(
                    &mut c,
                    &mut inv,
                    &cx.rules.catalog,
                    gain,
                    Some(fac),
                    &cx.rules.opts,
                    &x,
                    &mut lines,
                );
                Self::put_character(cx, c.clone());
                cx.save();
                let (p, _) = self.items_push(
                    cx,
                    cid,
                    &d,
                    &format!("econ_income pledge: +{gain} on {fac} (worn {index})"),
                )?;
                out.extend(p);
                cx.log("econ_income", fields!("what" => "pledge", "character_id" => cid, "faction" => fac, "item" => index, "amount" => gain));
            }
        }
        let after = crate::econ::income::reps(&inc, &c);
        for (t, b, prog, rank) in crate::econ::income::ranks(&inc, &before, &after) {
            if !cx.rules.loot.tables.contains_key(&t) {
                cx.log("econ_income", fields!("what" => "error", "where" => "rank", "error" => format!("table {t} is not in the loot configuration")));
                continue;
            }
            let mut trig = Map::new();
            trig.insert("type".into(), json!("beat"));
            trig.insert("beat".into(), json!(b));
            out.extend(self.loot_grant_with(cx, cid, &t, trig, None)?);
            // econ_income _ranks' notice "<FACTION> RANK n" (Y10, AUDIT_A1 LOW)
            let (nid, title, sub, ttl) = crate::econ::income::rank_notice(&inc, prog, rank);
            self.vendor_notice(cx, &nid, &title, &sub, ttl);
            cx.log(
                "econ_income",
                fields!("what" => "rank", "character_id" => cid, "beat" => b, "title" => title),
            );
        }
        Ok(out)
    }

    /// worldserver `_loot_grant` (with the progression / xp_rate / fr2 layers).
    fn loot_grant_core(
        &mut self,
        cx: &mut Cx,
        cid: u64,
        table: &str,
        trigger: Map<String, Json>,
        pre: Option<items::Changes>,
    ) -> Result<Vec<Out>, String> {
        let mut c = Self::character(cx, Some(cid)).ok_or("character gone")?;
        let mut inv = cx
            .account
            .as_ref()
            .map(|a| a.inventory.clone())
            .unwrap_or_default();
        let mut pre = pre;
        // progression_x360 _w_loot_grant: a kill's gear XP (by the kill's rank) goes into the same delta
        if let Some(p) = cx.rules.opts.econ.progression.as_ref() {
            let ty = trigger.get("type").and_then(Json::as_str).unwrap_or("");
            if crate::econ::progression::record(&c).is_some()
                && crate::econ::progression::KILL_TRIGGERS.contains(&ty)
            {
                let mut lines = Vec::new();
                let rank = crate::econ::progression::kill_rank(p, table);
                let d = crate::econ::progression::gear_xp(
                    p,
                    &mut c,
                    &cx.rules.catalog,
                    &rank,
                    &cx.rules.opts,
                    &mut lines,
                );
                for (n, f) in lines {
                    cx.log(n, f);
                }
                let any =
                    !d.items.is_empty() || d.equipped || d.progressions || !d.char_slots.is_empty();
                if any {
                    let mut merged = pre.take().unwrap_or_default();
                    merged.merge(d);
                    pre = Some(merged);
                }
            }
        }
        // cosmo_roam boss_char (L2): a boss table rolls once per kill of the boss: "on_wipe" = only the kill that wipes the squad,
        // "once_s" = not again for this character within N seconds (items state "boss_last")
        let tdoc = cx
            .rules
            .loot
            .tables
            .get(table)
            .cloned()
            .unwrap_or(Json::Null);
        if cx.rules.loot.cosmo.contains("boss_legend")
            && tdoc.get("legendary").is_some_and(truthy)
            && trigger.get("type").and_then(Json::as_str) == Some("squad_kill")
        {
            {
                let alive = trigger.get("alive").cloned().unwrap_or(Json::Null);
                let skip = if tdoc.get("on_wipe").is_some_and(truthy)
                    && !(alive.is_null() || alive.as_i64() == Some(0))
                {
                    Some("the squad is not wiped yet".to_string())
                } else {
                    let once = tdoc.get("once_s").and_then(Json::as_f64).unwrap_or(0.0);
                    if once != 0.0 {
                        let st = items::state_mut(&mut c, true).ok_or("no state")?;
                        let last = st.entry("boss_last").or_insert_with(|| json!({}));
                        if !last.is_object() {
                            *last = json!({});
                        }
                        let t0 = last.get(table).and_then(Json::as_f64).unwrap_or(0.0);
                        if cx.now - t0 < once {
                            Some(format!("rolled {:.0} s ago", cx.now - t0))
                        } else {
                            last[table] = json!(cx.now);
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some(reason) = skip {
                    cx.log(
                        "cosmo_boss_skip",
                        fields!("table" => table, "character_id" => cid, "reason" => reason),
                    );
                    if let Some(a) = cx.account.as_mut() {
                        a.inventory = inv;
                    }
                    Self::put_character(cx, c);
                    return Ok(Vec::new());
                }
            }
        }
        // fr2 ilvl's grant: the table's ilvl_stage is the stage of what it gives
        let stage = cx
            .rules
            .loot
            .tables
            .get(table)
            .and_then(|t| t.get("ilvl_stage"))
            .and_then(Json::as_str)
            .map(str::to_string);
        let klass = c.get("class").and_then(int_of);
        let seed = cx.rules.loot.seed;
        let result = {
            let mut rngs = cx.world.rngs.lock().unwrap_or_else(|p| p.into_inner());
            let rng = rngs.entry(seed).or_insert_with(|| match seed {
                Some(sd) => crate::pyrandom::PyRandom::new(sd),
                None => crate::pyrandom::PyRandom::unseeded(),
            });
            let (r, legend) = crate::loot::roll_cosmo(
                &cx.rules.loot,
                table,
                rng,
                klass,
                items::state_mut(&mut c, true),
            );
            if let Some(l) = legend {
                cx.log("cosmo_legendary", l);
            }
            r
        };
        self.last_roll_drops = result.drops.iter().filter(|d| d.2.is_some()).count() as i64;
        let mut xp = result.xp;
        if trigger.get("shared").and_then(|s| s.get("xp")) == Some(&json!(false)) {
            xp = 0;
        }
        let cat = &cx.rules.catalog;
        let opts = &cx.rules.opts;
        let mut changes = pre.unwrap_or_default();
        let mut granted: Vec<Json> = Vec::new();
        let mut refused: Vec<Json> = Vec::new();
        if xp != 0 {
            let mut lines = Vec::new();
            let x = crate::econ::XpCtx {
                earning: true,
                bounty: false,
                carry: &cx.world.xp_carry,
            };
            let (d, note) = crate::econ::add_xp(
                &mut c,
                &mut inv,
                cat,
                xp,
                result.progression,
                opts,
                &x,
                &mut lines,
            );
            for (n, f) in lines {
                cx.notes.push(Note {
                    name: n,
                    fields: f.as_object().cloned().unwrap_or_default(),
                });
            }
            changes.merge(d);
            let mut n = note;
            n.insert("what".into(), json!("xp"));
            granted.push(Json::Object(n));
            let ty = trigger.get("type").and_then(Json::as_str).unwrap_or("");
            if crate::gear::progress_on(opts)
                && (ty == "squad_kill" || ty == "incident")
                && result.progression.is_none_or(|p| p == cat.xp_progression)
            {
                let scale = cx
                    .rules
                    .cfg
                    .get("ws_weapon_xp_scale")
                    .as_f64()
                    .unwrap_or(10.0);
                let (d, w) = items::add_gear_xp(&mut c, cat, (xp as f64 * scale) as i64, opts);
                changes.merge(d);
                if !w.is_empty() {
                    granted.push(json!({"what": "weapon_xp", "weapons": w}));
                }
            }
        }
        let mut picks: Vec<(Json, i64, &str)> = Vec::new();
        if let Some((entry, q)) = result.currency.clone().filter(|c| c.1 != 0) {
            picks.push((entry, q, "currency"));
        }
        for (_n, _r, drop, q) in &result.drops {
            if let Some(d) = drop {
                picks.push((d.clone(), *q, "drop"));
            }
        }
        let table_doc = cx
            .rules
            .loot
            .tables
            .get(table)
            .cloned()
            .unwrap_or(Json::Null);
        let mode = table_doc
            .get("drop")
            .and_then(Json::as_str)
            .map(str::to_string)
            .or_else(|| cx.rules.cfg.str("ws_loot_drop").map(str::to_string))
            .unwrap_or_else(|| "inventory".into());
        let nonce = trigger.get("nonce").filter(|n| n.is_object()).cloned();
        let mut dropped: Vec<items::Pending> = Vec::new();
        for (entry, quantity, what) in picks {
            let r: Result<(), String> = (|| {
                let info = crate::loot::item_info(&cx.rules.loot, cat, &entry)?;
                let index = info.get("index").and_then(int_of).unwrap_or(0);
                let pattern = info.get("pattern").and_then(int_of);
                if what == "drop"
                    && mode == "world"
                    && nonce.is_some()
                    && info.get("instanced") != Some(&json!(false))
                {
                    for _ in 0..quantity.max(1) {
                        if let Some(p) = items::add_pending_loot(
                            &mut c,
                            index,
                            nonce.as_ref().unwrap_or(&Json::Null),
                            table,
                            pattern,
                            info.get("name"),
                            cx.now,
                        ) {
                            dropped.push(p);
                        }
                    }
                    granted.push(json!({"what": "drop", "index": index, "quantity": quantity, "name": info.get("name"),
                                        "into": "the world (pending-loot entry)", "nonce": nonce}));
                    return Ok(());
                }
                let slot = entry.get("slot").and_then(int_of);
                let to_acc = entry.get("account").is_some_and(truthy);
                if what == "currency" || info.get("instanced") == Some(&json!(false)) {
                    let (d, mut note) = crate::econ::add_stack(
                        &mut c,
                        &mut inv,
                        cat,
                        index,
                        quantity,
                        info.get("bucket").and_then(int_of),
                        slot.map(|s| (s, to_acc)),
                        opts,
                    )?;
                    changes.merge(d);
                    note.insert("what".into(), json!(what));
                    note.insert(
                        "name".into(),
                        info.get("name").cloned().unwrap_or(Json::Null),
                    );
                    granted.push(Json::Object(note));
                } else {
                    for _ in 0..quantity.max(1) {
                        let args = crate::gear::AddItem {
                            bucket: info.get("bucket").and_then(int_of),
                            slot,
                            equip_slot: info.get("equip_slot").and_then(int_of),
                            to_account: to_acc,
                            equip_if_empty: entry.get("equip_if_empty").is_some_and(truthy),
                            pattern,
                            pattern_source: info
                                .get("pattern_source")
                                .and_then(Json::as_str)
                                .map(str::to_string),
                            stage: stage.clone(),
                            ..Default::default()
                        };
                        let (d, mut note) =
                            crate::gear::add_item_with(&mut c, &mut inv, cat, index, &args, opts)?;
                        changes.merge(d);
                        note.insert("what".into(), json!(what));
                        note.insert(
                            "name".into(),
                            info.get("name").cloned().unwrap_or(Json::Null),
                        );
                        granted.push(Json::Object(note));
                    }
                }
                Ok(())
            })();
            if let Err(e) = r {
                refused.push(json!({"what": what, "entry": entry, "reason": e}));
            }
        }
        let nth = {
            let s = items::state_mut(&mut c, true).ok_or("no state")?;
            let n = s.get("granted").and_then(int_of).unwrap_or(0) + 1;
            s.insert("granted".into(), json!(n));
            n
        };
        if let Some(a) = cx.account.as_mut() {
            a.inventory = inv;
        }
        Self::put_character(cx, c.clone());
        cx.save();
        let any = !changes.char_slots.is_empty()
            || !changes.account_slots.is_empty()
            || !changes.items.is_empty()
            || changes.equipped
            || changes.progressions
            || changes.level
            || !changes.cooldowns.is_empty();
        let (mut out, mut pushes) = if any {
            self.items_push(cx, cid, &changes, &format!("loot: table {table}"))?
        } else {
            (Vec::new(), Vec::new())
        };
        if !dropped.is_empty() {
            let entries: Vec<(i64, Option<&items::Pending>)> =
                dropped.iter().map(|d| (d.entry, Some(d))).collect();
            let v = Value::st([(
                0,
                Value::st([
                    (0, Value::Int(cid as i128)),
                    (items::CHARACTER_LOOT, items::loot_entries_value(&entries)),
                ]),
            )]);
            let h = object_class(4, 1).ok_or("no class (4, 1)")?;
            if let Some((p, ver)) = self.push_family4(
                cx,
                vec![(h, cid, Some(v))],
                &format!("loot: table {table}, a drop at the kill (pending-loot entry)"),
            )? {
                out.push(p);
                pushes.push((FAMILY_SELF, ver));
            }
        }
        let trig: Map<String, Json> = trigger.into_iter().filter(|(_, v)| !v.is_null()).collect();
        cx.log("loot_roll", fields!("trigger" => trig, "table" => table, "randoms" => result.randoms,
                                    "granted" => if granted.is_empty() { Json::Null } else { json!(granted) },
                                    "not_granted" => if refused.is_empty() { Json::Null } else { json!(refused) },
                                    "character_id" => cid, "sent" => !out.is_empty(), "nth" => nth));
        Ok(out)
    }

    /// (level, items state "boss_first") of this session's character: what cosmo_roam's portal_guard reads inside the instance.
    pub fn member_level(&self, cx: &Cx) -> Option<(Option<i64>, Json)> {
        let c = cx.account.as_ref()?.character(self.character?)?;
        let bf = items::state(c)
            .and_then(|s| s.get("boss_first"))
            .cloned()
            .unwrap_or_else(|| json!({}));
        Some((items::character_level(c), bf))
    }

    /// X3's REQUEST (2026-10-28 05:00Z): Command::Feature{"member_level", [character_id, level, boss_first JSON]} to the host of
    /// the character's live activity, at its join and when either changes (cosmo_roam portal_guard: _script_match min / max level,
    /// the ladder).
    pub fn send_member_level(&self, cx: &mut Cx) {
        let (Some(host), Some(cid), Some((level, bf))) =
            (self.live_host, self.character, self.member_level(cx))
        else {
            return;
        };
        let Some(send) = cx.world.host_commands.get() else {
            return;
        };
        let args = vec![
            cid.to_string(),
            level.unwrap_or(1).to_string(),
            bf.to_string(),
        ];
        let ok = send(
            host,
            frontier_instance::Command::Feature {
                name: "member_level".into(),
                args,
            },
        );
        cx.log(
            "member_level",
            fields!("character_id" => cid, "host_id" => host, "level" => level, "delivered" => ok),
        );
    }

    // ---- activity records (R131.1 / R178 / R203) ----
    /// An activity-host link of this character joined (WorldEvent::MemberJoined): the character's activity record
    /// (char["activity"], as activityhost wrote it) when the join names the activity.
    pub fn activity_joined(&mut self, cx: &mut Cx, index: Option<i64>) {
        let Some(cid) = self.character else { return };
        self.live_activity = Some(index);
        // activityhost `_join` (X6, D1-4 a): the record is written at every join, index -1 when the launch named none, with
        // start_pushed false (a record of an earlier activity - record_sent, chained, ... - is replaced whole)
        let now = cx.now;
        if let Some(c) = cx.account.as_mut().and_then(|a| a.character_mut(cid)) {
            c.insert(
                "activity".into(),
                json!({"index": index.unwrap_or(-1), "joined": now, "done": false, "start_pushed": false, "due": null}),
            );
        }
        cx.save();
    }

    /// worldserver `_activity_record_tick` (ws_activity_record_auto, R131.1 / F617): the launched activity's record (done 0) in the
    /// character object, once per live join.
    pub fn activity_record_auto(&mut self, cx: &mut Cx) -> Result<Vec<Out>, String> {
        let Some(cid) = self.character else {
            return Ok(Vec::new());
        };
        if !cx.rules.cfg.flag("ws_activity_record_auto")
            || !matches!(self.live_activity, Some(Some(_)))
        {
            return Ok(Vec::new());
        }
        let act = cx
            .account
            .as_ref()
            .and_then(|a| a.character(cid))
            .and_then(|c| c.get("activity"))
            .cloned()
            .unwrap_or(Json::Null);
        if ["record_sent", "start_pushed", "done", "closed"]
            .iter()
            .any(|k| act.get(*k).is_some_and(truthy))
        {
            return Ok(Vec::new());
        }
        let Some(index) = act.get("index").and_then(int_of).filter(|i| *i >= 0) else {
            return Ok(Vec::new());
        };
        let Some(push) = self.activity_push(
            cx,
            index,
            false,
            "activity record: the launched activity (R131.1, done 0)",
        )?
        else {
            return Ok(Vec::new());
        };
        if let Some(Json::Object(a)) = cx
            .account
            .as_mut()
            .and_then(|a| a.character_mut(cid))
            .and_then(|c| c.get_mut("activity"))
        {
            a.insert("record_sent".into(), json!(true));
            a.insert("start_pushed".into(), json!(true));
        }
        cx.save();
        cx.log("ws_activity_record", fields!("character_id" => cid, "activity_index" => index, "done" => 0, "unverified" => true));
        Ok(vec![push])
    }

    /// worldserver `_player_tick`: a family-2 subscription for another player follows that player's current character and
    /// activity (a delta when its objects would read differently than what was sent; a switched character's old object is
    /// removed first, ws_family2_switch "remove"). Event-driven here: called when that player's account is committed.
    pub fn player_tick(&mut self, cx: &mut Cx) -> Result<Vec<Out>, String> {
        let Some(sub) = self.latest_sub(FAMILY_PLAYER).cloned() else {
            return Ok(Vec::new());
        };
        self.player_follow(cx, sub, true)
    }

    /// player_tick on one family-2 subscription; `latest`: it is the family's latest (the Python's `player_sent` fallback is kept for
    /// that one only).
    fn player_follow(&mut self, cx: &mut Cx, sub: Sub, latest: bool) -> Result<Vec<Out>, String> {
        let own = cx.account.as_ref().map(|a| a.account_id);
        if !sub.snapshot_sent
            || own.is_none()
            || Some(sub.root) == own
            || !cx.rules.cfg.flag_or("ws_family2_others", true)
            || cx.world.book.by_id(sub.root).is_none()
        {
            return Ok(Vec::new());
        }
        let (mut objects, cid) = self.player_objects(cx, sub.root);
        let sig = player_signature(&objects);
        let key = (FAMILY_PLAYER, sub.root);
        let (sent_id, sent_sig) = self
            .others_sent
            .get(&key)
            .cloned()
            .unwrap_or((None, self.player_sent.clone()));
        if latest {
            self.player_sent = Some(sig.clone());
        }
        self.others_sent.insert(key, (cid, Some(sig.clone())));
        if cid.is_some() {
            // (Y13: an object that went out empty is followed until it carries the character)
            self.f2_empty.retain(|r| *r != sub.root);
        }
        if sent_sig.is_none() || sent_sig.as_deref() == Some(sig.as_str()) {
            return Ok(Vec::new());
        }
        let switched = sent_id.is_some() && cid != sent_id;
        let mode = cx
            .rules
            .cfg
            .str("ws_family2_switch")
            .unwrap_or("remove")
            .to_lowercase();
        let snapshot = switched && mode == "snapshot";
        if switched && mode == "remove" {
            let h = object_class(2, 1).ok_or("no class (2, 1)")?;
            objects.insert(0, (h, sent_id.unwrap_or(0), None));
        }
        let purpose = if snapshot {
            "family-2 snapshot: the other player's current character changed"
        } else {
            "family-2 delta: the other player's current character or activity changed"
        };
        let (p, _) = self.push(
            cx,
            FAMILY_PLAYER,
            sub.root,
            objects,
            snapshot,
            purpose,
            true,
        )?;
        cx.log("ws_player", fields!("root" => sub.root, "delta" => !snapshot, "character_id" => cid, "unverified" => true,
                                    "switched_from" => if switched { json!(sent_id) } else { Json::Null }));
        Ok(vec![p])
    }

    /// Y13: the deferred family-2 snapshots (see `f2_deferred`): the ones whose account is in the book now, and with `expire` the
    /// ones older than FAMILY2_DEFER_S (an empty snapshot, as before), go out. `only`: just this root (its account committed).
    pub fn family2_deferred(&mut self, cx: &mut Cx, only: Option<u64>, expire: bool) -> Vec<Out> {
        self.family2_flush(cx, only, expire, None)
    }

    /// family2_deferred's work; `before`: a family-2 subscription to this root is being answered - every OTHER deferred one goes out
    /// first (content when its account is known now, else empty), in the Python's order (it answers subscriptions in turn).
    fn family2_flush(
        &mut self,
        cx: &mut Cx,
        only: Option<u64>,
        expire: bool,
        before: Option<u64>,
    ) -> Vec<Out> {
        let mut out = Vec::new();
        let own_id = cx.account.as_ref().map(|a| a.account_id);
        let pending = std::mem::take(&mut self.f2_deferred);
        for (root, since) in pending {
            let known = cx.world.book.by_id(root).is_some();
            let due =
                (expire && cx.now - since >= FAMILY2_DEFER_S) || before.is_some_and(|b| b != root);
            let mine = only.is_none_or(|o| o == root);
            if before == Some(root) || (!(mine && known) && !due) {
                self.f2_deferred.push((root, since));
                continue;
            }
            if self.sub_index(FAMILY_PLAYER, root).is_none() {
                continue; // unsubscribed meanwhile
            }
            cx.log(
                "ws_subscribe_deferred",
                fields!("family" => FAMILY_PLAYER, "root" => root, "sent" => true, "account" => known,
                        "waited_s" => cx.now - since),
            );
            let pushed = if known {
                self.subscribe_push(cx, FAMILY_PLAYER, root, own_id)
            } else {
                // the empty snapshot of before; its signature differs from any object's, so the account's first commit pushes the
                // content as a delta (family2_empty_follow) - no peer stays an empty object
                self.others_sent
                    .insert((FAMILY_PLAYER, root), (None, Some(EMPTY_F2_SIG.into())));
                self.f2_empty.push(root);
                self.push(
                    cx,
                    FAMILY_PLAYER,
                    root,
                    Vec::new(),
                    true,
                    "empty snapshot for family 2",
                    true,
                )
                .map(|(p, _)| vec![p])
            };
            match pushed {
                Ok(mut p) => out.append(&mut p),
                Err(e) => cx.log("bap_error", fields!("error" => e)),
            }
        }
        out
    }

    /// Y13: a deferred family-2 snapshot is waiting (the actor's timer then flushes it after FAMILY2_DEFER_S).
    pub fn has_deferred_family2(&self) -> bool {
        !self.f2_deferred.is_empty()
    }

    /// Y13: this account's family-2 snapshot waits here for its login, or went out empty and waits for its content.
    pub fn defers_family2(&self, account: u64) -> bool {
        self.f2_deferred.iter().any(|(r, _)| *r == account) || self.f2_empty.contains(&account)
    }

    /// Y13: a family-2 subscription that got the empty snapshot (its account was not in the book): the account's first commit sends
    /// the content as a delta, whether or not it is the family's latest subscription.
    pub fn family2_empty_follow(&mut self, cx: &mut Cx, account: u64) -> Vec<Out> {
        if !self.f2_empty.contains(&account) || cx.world.book.by_id(account).is_none() {
            return Vec::new();
        }
        let Some(sub) = self
            .sub_index(FAMILY_PLAYER, account)
            .map(|i| self.subs[i].clone())
        else {
            self.f2_empty.retain(|r| *r != account);
            return Vec::new();
        };
        let latest = self.latest.get(&FAMILY_PLAYER) == Some(&account);
        match self.player_follow(cx, sub, latest) {
            Ok(o) => o,
            Err(e) => {
                cx.log("bap_error", fields!("error" => e));
                Vec::new()
            }
        }
    }

    /// The account a family-2 subscription of this session follows (its latest family-2 root, not the own account).
    pub fn follows(&self, own: Option<u64>) -> Option<u64> {
        self.latest_sub(FAMILY_PLAYER)
            .map(|s| s.root)
            .filter(|r| Some(*r) != own)
    }

    /// X6: fr5_crucible `_loot_tick_wrapper`: the character's stat policy (normalised / gear-on / none) against the one the peer gear
    /// block last went out with; a change forces a family-0 peer push (entering / leaving a Crucible activity pushes nothing else).
    pub fn p8_stats_tick(&mut self, cx: &mut Cx) -> Vec<Out> {
        let Some(p) = cx.rules.opts.p8_stats.clone() else {
            return Vec::new();
        };
        let Some(cid) = self.character else {
            return Vec::new();
        };
        let Some(c) = Self::character(cx, Some(cid)) else {
            return Vec::new();
        };
        let Some((before, after)) = p.tick(&c, cx.now, &mut self.p8_policy) else {
            return Vec::new();
        };
        let purpose = crate::crucible::stats_purpose(before, after);
        match self.peer_push(cx, &c, &purpose, true) {
            Ok(push) => {
                cx.notes.push(crate::crucible::stats_note(
                    before,
                    after,
                    cid,
                    push.is_some(),
                ));
                push.into_iter().collect()
            }
            Err(e) => {
                cx.log(
                    "p8",
                    json!({"_event": "error", "where": "stats_tick", "error": e}),
                );
                Vec::new()
            }
        }
    }

    /// The host link left (MemberLeft): the record is no longer live.
    pub fn activity_left(&mut self, cx: &mut Cx) {
        let Some(cid) = self.character else { return };
        if self.live_activity.take().is_some() {
            if let Some(a) = cx
                .account
                .as_mut()
                .and_then(|a| a.character_mut(cid))
                .and_then(|c| c.get_mut("activity"))
                .and_then(Json::as_object_mut)
            {
                // (activityhost on_close: the time of the close)
                a.insert("closed".into(), json!(cx.now));
            }
            cx.save();
        }
    }

    /// instance_beacon_x360 `_reset_chained` (ENTER-1 / RAID-CH1, X6): the character's live activity record still carries the chain
    /// mark of a launch the console never took; cleared (chained None, done / record_sent / start_pushed false) so the next chain
    /// goes out. -> the row it was chained to
    pub fn reset_chained(&mut self, cx: &mut Cx, serial: &str) -> Option<Json> {
        let cid = self.character?;
        let a = cx
            .account
            .as_mut()?
            .character_mut(cid)?
            .get_mut("activity")?
            .as_object_mut()?;
        let was = a.get("chained").filter(|v| !v.is_null())?.clone();
        if a.get("closed").is_some_and(truthy) {
            return None;
        }
        a.insert("chained".into(), Json::Null);
        for k in ["done", "record_sent", "start_pushed"] {
            a.insert(k.into(), json!(false));
        }
        cx.save();
        cx.log(
            "instance_beacon",
            json!({"_event": "launch", "rechain": true, "record_was_chained": was, "character_id": cid, "serial": serial,
                   "hint": "RAID-CH1: a stale chain mark on the target's record, cleared before its chain"}),
        );
        Some(was)
    }

    /// worldserver `_command_chain` for a beat's chain (ContentEvent::Chain, R203): the launched activity's record (done 0)
    /// when it has not gone out, X's reward progressions, then the record {X, done 1}. The host link's Lifetime 8 is the
    /// instance's own part.
    pub fn chain(&mut self, cx: &mut Cx, index: i64, orbit: bool) -> Result<Vec<Out>, String> {
        let cid = self.character.ok_or("no character on this connection")?;
        if !(0..0x8000).contains(&index) {
            return Err("an activity index 0..32767".into());
        }
        if self.family4_live().is_none() {
            return Err("no family-4 subscription on this connection yet".into());
        }
        let mut c = Self::character(cx, Some(cid)).ok_or("character gone")?;
        let mut activity = if orbit {
            Map::new()
        } else {
            if self.live_activity.is_none() {
                return Err("the character is in no activity of this server (no activity-host link has joined)".into());
            }
            c.get("activity")
                .and_then(Json::as_object)
                .cloned()
                .unwrap_or_default()
        };
        if let Some(ch) = activity.get("chained").filter(|v| !v.is_null()) {
            return Err(format!("this activity was chained to {ch} already"));
        }
        let mut out = Vec::new();
        let mut steps = Vec::new();
        let first = activity
            .get("index")
            .and_then(Json::as_i64)
            .filter(|i| *i >= 0);
        if !activity.get("record_sent").is_some_and(truthy)
            && !activity.get("start_pushed").is_some_and(truthy)
        {
            if let Some(i) = first {
                if let Some(p) =
                    self.activity_push(cx, i, false, "chain: the launched activity first (done 0)")?
                {
                    out.push(p);
                    activity.insert("record_sent".into(), json!(true));
                    activity.insert("start_pushed".into(), json!(true));
                    steps.push(json!({"record": i, "done": 0}));
                }
            }
        }
        let wanted: Vec<i64> = match cx
            .rules
            .cfg
            .get("ws_record_progressions")
            .get(index.to_string())
        {
            Some(Json::Array(a)) => a.iter().filter_map(int_of).collect(),
            Some(v) => int_of(v).into_iter().collect(),
            None => Vec::new(),
        };
        let added = items::add_zero_rows(&mut c, &wanted, false);
        Self::put_character(cx, c.clone());
        if !added.is_empty() {
            let ch = items::Changes {
                progressions: true,
                ..items::Changes::default()
            };
            let (more, _) = self.items_push(
                cx,
                cid,
                &ch,
                &format!("chain: activity {index}'s reward progressions (delta)"),
            )?;
            out.extend(more);
            steps.push(json!({"progressions_added": added}));
        }
        if let Some(p) = self.activity_push(
            cx,
            index,
            true,
            &format!("chain: activity record {{{index}, done 1}} (R178)"),
        )? {
            out.push(p);
        }
        steps.push(json!({"record": index, "done": 1}));
        activity.insert("done".into(), json!(true));
        activity.insert("chained".into(), json!(index));
        let now = cx.now;
        if let Some(c) = cx.account.as_mut().and_then(|a| a.character_mut(cid)) {
            if !orbit {
                c.insert("activity".into(), Json::Object(activity.clone()));
            }
            let done = c.entry("completed").or_insert_with(|| json!([]));
            if let Some(a) = done.as_array_mut() {
                a.push(json!({"index": activity.get("index").cloned().unwrap_or(Json::Null), "t": now, "trigger": format!("sandbox_ctl chain {index}")}));
            }
        }
        cx.save();
        cx.log("ws_chain", fields!("character_id" => cid, "from_activity" => first, "to_activity" => index, "steps" => steps, "unverified" => true));
        Ok(out)
    }

    /// ws_mission_end's trigger from a beat (ContentEvent::MissionEnd): the character's live activity is due; its record
    /// goes out with done = 1 (worldserver `_mission_tick`).
    pub fn mission_end(&mut self, cx: &mut Cx, beat: &str) -> Result<Vec<Out>, String> {
        let cid = self.character.ok_or("no character")?;
        let Some(Some(index)) = self.live_activity else {
            return Err("no live activity with a known index".into());
        };
        let mut out = Vec::new();
        let now = cx.now;
        let started = cx
            .account
            .as_ref()
            .and_then(|a| a.character(cid))
            .and_then(|c| c.get("activity"))
            .and_then(|a| a.get("start_pushed"))
            .is_some_and(truthy);
        let start_record = cx
            .rules
            .cfg
            .get("ws_mission_end")
            .get("start_record")
            .is_none_or(truthy);
        if start_record && !started {
            if let Some(p) = self.activity_push(
                cx,
                index,
                false,
                "activity record: activity started (delta)",
            )? {
                out.push(p);
            }
        }
        if let Some(c) = cx.account.as_mut().and_then(|a| a.character_mut(cid)) {
            if let Some(a) = c.get_mut("activity").and_then(Json::as_object_mut) {
                a.insert("start_pushed".into(), json!(true));
                a.insert("done".into(), json!(true));
                a.insert("due".into(), json!(beat));
            }
            let done = c.entry("completed").or_insert_with(|| json!([]));
            if let Some(a) = done.as_array_mut() {
                a.push(json!({"index": index, "t": now, "trigger": beat}));
            }
        }
        cx.save();
        if let Some(p) =
            self.activity_push(cx, index, true, "activity record: activity done (delta)")?
        {
            out.push(p);
        }
        cx.log("ws_mission_end", fields!("character_id" => cid, "activity_index" => index, "trigger" => beat, "inferred" => true));
        Ok(out)
    }

    /// worldserver `_reply_item_action` (402): a consumable stack used up (R124, R168, R206 3 boosts / cooldowns), else with
    /// ws_item_discard a discard / dismantle (the loot file's dismantle tables), else refused. Bounty abandon: not ported.
    fn reply_item_action(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        if let Some(r) = self.bounty_abandon(cx, number, msg_id, dv, spec) {
            return r; // B4: the bag's Abandon of a bounty
        }
        let name = item_request_name(number);
        let refuse = spec
            .get("refuse_code")
            .and_then(int_of)
            .unwrap_or_else(|| cx.rules.cfg.int("ws_item_refuse_code", 4));
        let r = dv.get(0).cloned().unwrap_or_else(Value::empty);
        let index = r.get(0x10).and_then(Value::as_i64);
        let instanced = r.get(0).and_then(Value::as_i64).unwrap_or(0) != 0;
        let iid = r.get(8).and_then(Value::as_int).map_or(0, |i| i as u64);
        let action = dv.get(0x18).and_then(Value::as_i64);
        let cid = self.character.filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        });
        let boosts = cx.rules.cfg.get("ws_synthesis_boosts").clone();
        let twin_of = match index {
            Some(781) => Some(780),
            Some(783) => Some(782),
            Some(785) => Some(784),
            _ => None,
        }
        .filter(|t| !instanced && boosts.get(t.to_string()).is_some());
        let consumable = index.is_some_and(|i| {
            cx.rules
                .catalog
                .item_get(i, "consumable")
                .is_some_and(truthy)
        });
        let (Some(cid), Some(index)) = (cid, index) else {
            return self.reply_item_refuse(cx, number, msg_id, spec, "item_action");
        };
        if (!cx.rules.cfg.flag_or("ws_item_consume", true) || instanced || !consumable)
            && twin_of.is_none()
        {
            if cx.rules.cfg.flag("ws_item_discard") {
                return self
                    .item_discard(cx, number, msg_id, cid, instanced, iid, index, action, spec);
            }
            return self.reply_item_refuse(cx, number, msg_id, spec, "item_action");
        }
        let mut c = Self::character(cx, Some(cid)).ok_or("character gone")?;
        let mut inv = cx
            .account
            .as_ref()
            .map(|a| a.inventory.clone())
            .unwrap_or_default();
        let cat = &cx.rules.catalog;
        let res = if twin_of.is_some() {
            if crate::gear::stack_total(&c, &inv, index) <= 0 {
                Err(format!("no stack of item {index} is owned"))
            } else {
                crate::gear::take_items(&mut c, &mut inv, cat, index, 1).map(|ch| {
                    let mut n = Map::new();
                    n.insert("index".into(), json!(index));
                    n.insert("consumed".into(), json!(1));
                    n.insert("twin_of".into(), json!(twin_of));
                    (ch, n)
                })
            }
        } else {
            crate::gear::consume_item(&mut c, &mut inv, cat, index)
        };
        let (mut changes, mut note) = match res {
            Ok(x) => x,
            Err(e) => {
                cx.log("ws_item", fields!("request" => name, "done" => false, "index" => index, "action" => action, "reason" => e));
                return Ok(vec![self.status_reply(
                    cx,
                    number,
                    msg_id,
                    refuse,
                    0,
                    "item_refuse",
                    None,
                    fields!("request" => name, "unverified" => true),
                )?]);
            }
        };
        let boost = boosts.get(twin_of.unwrap_or(index).to_string()).cloned();
        let grant = if boost.is_none() {
            cx.rules
                .cfg
                .get("ws_synthesis_grant")
                .get(index.to_string())
                .and_then(int_of)
        } else {
            None
        };
        if let Some(g) = grant {
            let b = cx.rules.cfg.int("ws_synthesis_grant_bucket", 1);
            match crate::gear::add_stack(
                &mut c,
                &mut inv,
                cat,
                g,
                1,
                Some(if b == 0 { 1 } else { b }),
                None,
            ) {
                Ok((d, gn)) => {
                    changes.merge(d);
                    note.insert(
                        "granted".into(),
                        json!({"index": g, "slot": gn.get("slot"), "quantity": gn.get("quantity")}),
                    );
                }
                Err(e) => {
                    note.insert("grant_failed".into(), json!(e));
                }
            }
        }
        let mut cooldown = cx.rules.cfg.get("ws_synthesis_cooldown").clone();
        if cooldown.is_null() && boost.as_ref().is_some_and(Json::is_object) && twin_of.is_none() {
            cooldown = json!({"seconds": 300, "slot": 1});
        }
        if twin_of.is_some() {
            cooldown = Json::Null;
        }
        let now = Self::server_time(cx);
        let set_cd =
            |c: &mut Map<String, Json>, slot: i64, until: i64, changes: &mut items::Changes| {
                if let Some(s) = items::state_mut(c, true) {
                    if !s.get("cooldowns").is_some_and(Json::is_object) {
                        s.insert("cooldowns".into(), json!({}));
                    }
                    if let Some(m) = s.get_mut("cooldowns").and_then(Json::as_object_mut) {
                        m.insert(slot.to_string(), json!(until));
                    }
                }
                changes.cooldowns.insert(slot, until);
            };
        if cooldown.is_object() && cat.item_get(index, "ammo").is_some() {
            let slot = cooldown.get("slot").and_then(int_of).unwrap_or(1);
            let until = now + cooldown.get("seconds").and_then(int_of).unwrap_or(300);
            set_cd(&mut c, slot, until, &mut changes);
            note.insert("cooldown".into(), json!({"slot": slot, "until": until}));
        }
        if let Some(b) = boost.as_ref().filter(|b| b.is_object()) {
            let slot = b.get("slot").and_then(int_of).unwrap_or(2);
            let until = now + b.get("seconds").and_then(int_of).unwrap_or(10);
            set_cd(&mut c, slot, until, &mut changes);
            note.insert("boost".into(), json!({"slot": slot, "until": until}));
        }
        if let Some(a) = cx.account.as_mut() {
            a.inventory = inv;
        }
        Self::put_character(cx, c);
        cx.save();
        let (mut out, pushes) =
            self.items_push(cx, cid, &changes, "402 consume: the stack (delta)")?;
        let version = pushes.iter().find(|p| p.0 == FAMILY_SELF).map(|p| p.1);
        let mut f = Json::Object(note);
        if let Json::Object(m) = &mut f {
            m.insert("request".into(), json!(name));
            m.insert("done".into(), json!(true));
        }
        cx.log("ws_item", f);
        let code = spec_int(spec, "code", 0);
        let sv = self.status_value(cx, version);
        out.push(self.status_reply(
            cx,
            number,
            msg_id,
            code,
            sv,
            "item_action",
            None,
            fields!("request" => name, "pushed_version" => version, "unverified" => true),
        )?);
        Ok(out)
    }

    /// worldserver `_item_discard` (402 with ws_item_discard): discard (engrams, materials) or dismantle (weapons, armour:
    /// the loot file's dismantle tables rolled into the same delta).
    fn item_discard(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        cid: u64,
        instanced: bool,
        iid: u64,
        index: i64,
        quantity: Option<i64>,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let name = item_request_name(number);
        let refuse = spec
            .get("refuse_code")
            .and_then(int_of)
            .unwrap_or_else(|| cx.rules.cfg.int("ws_item_refuse_code", 4));
        let mut c = Self::character(cx, Some(cid)).ok_or("character gone")?;
        let mut inv = cx
            .account
            .as_ref()
            .map(|a| a.inventory.clone())
            .unwrap_or_default();
        let kept = if instanced {
            crate::econ::shader_kept(&c, &cx.rules.opts, iid, true)
                .map(|t| format!("{t}: the last one is not deleted"))
        } else {
            None
        };
        let r = match kept {
            Some(k) => Err(k),
            None => crate::gear::discard_item(
                &mut c,
                &mut inv,
                &cx.rules.catalog,
                instanced,
                iid,
                index,
                quantity,
            ),
        };
        let (mut changes, mut note) = match r {
            Ok(x) => x,
            Err(e) => {
                cx.log("ws_item", fields!("request" => name, "done" => false, "index" => index, "instanced" => instanced, "reason" => e));
                return Ok(vec![self.status_reply(
                    cx,
                    number,
                    msg_id,
                    refuse,
                    0,
                    "item_refuse",
                    None,
                    fields!("request" => name, "unverified" => true),
                )?]);
            }
        };
        let dismantled = note.get("action").and_then(Json::as_str) == Some("dismantle");
        // fr2 dismantle (EC7b D13): Glimmer and Motes of Light by tier into the same changes
        if let Some(f) = cx
            .rules
            .opts
            .econ
            .fr2
            .as_ref()
            .filter(|f| f.on("dismantle") && dismantled)
        {
            let d = f.cfg.get("dismantle").cloned().unwrap_or(Json::Null);
            let kinds: Vec<String> = d
                .get("kinds")
                .and_then(Json::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Json::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_else(|| vec!["weapon".into(), "armour".into()]);
            if note
                .get("kind")
                .and_then(Json::as_str)
                .is_some_and(|k| kinds.iter().any(|x| x == k))
            {
                let t = note
                    .get("tier")
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .to_lowercase();
                let t = if t.is_empty() || t == "basic" {
                    "common".to_string()
                } else {
                    t
                };
                let amount = |key: &str| {
                    d.get(key)
                        .and_then(|m| m.get(&t))
                        .and_then(int_of)
                        .unwrap_or(0)
                };
                let mut granted = Map::new();
                for (item, n) in [
                    (
                        d.get("glimmer_item").and_then(int_of).unwrap_or(899),
                        amount("glimmer"),
                    ),
                    (
                        d.get("motes_item").and_then(int_of).unwrap_or(902),
                        amount("motes"),
                    ),
                ] {
                    if n > 0 {
                        let b = cx.rules.catalog.item_get(item, "bucket").and_then(int_of);
                        if let Ok((dl, _)) = crate::econ::add_stack(
                            &mut c,
                            &mut inv,
                            &cx.rules.catalog,
                            item,
                            n,
                            b,
                            None,
                            &cx.rules.opts,
                        ) {
                            changes.merge(dl);
                            granted.insert(item.to_string(), json!(n));
                        }
                    }
                }
                if !granted.is_empty() {
                    note.insert("fr2_dismantle".into(), Json::Object(granted));
                }
            }
        }
        if let Some(a) = cx.account.as_mut() {
            a.inventory = inv;
        }
        Self::put_character(cx, c);
        // tower_x360's discard_item wrapper: a dismantle is a bounty event (the character's queue) and a world event (econ_income)
        if dismantled
            && cx
                .rules
                .opts
                .econ
                .bounties
                .as_ref()
                .is_some_and(|b| b.quests.is_some())
        {
            let ev = json!({"item_kind": note.get("kind"), "tier": note.get("tier"), "index": note.get("index")});
            let mut post = ev.clone();
            post["kind"] = json!("dismantle");
            let mut e = ev;
            e["character_id"] = json!(cid);
            let fx = crate::bounties::Effects {
                events: vec![("dismantle".into(), e)],
                posts: vec![post],
            };
            self.bounty_effects(cx, cid, fx);
        }
        let prefix = match cx.rules.cfg.raw().get("ws_dismantle_tables") {
            Some(Json::String(p)) if !p.is_empty() => Some(p.clone()),
            None => Some("dismantle".to_string()),
            _ => None,
        };
        let mut table = None;
        let mut out = Vec::new();
        let mut pushed = false;
        if note.get("action").and_then(Json::as_str) == Some("dismantle") {
            if let Some(p) = prefix {
                let tried = crate::gear::dismantle_tables(
                    note.get("kind").and_then(Json::as_str),
                    note.get("tier").and_then(Json::as_str),
                    &p,
                );
                table = tried
                    .iter()
                    .find(|t| cx.rules.loot.tables.contains_key(*t))
                    .cloned();
                note.insert("tables_tried".into(), json!(tried));
                if let Some(t) = &table {
                    let mut trig = Map::new();
                    trig.insert("type".into(), json!("dismantle"));
                    trig.insert(
                        "index".into(),
                        note.get("index").cloned().unwrap_or(Json::Null),
                    );
                    trig.insert(
                        "kind".into(),
                        note.get("kind").cloned().unwrap_or(Json::Null),
                    );
                    trig.insert(
                        "tier".into(),
                        note.get("tier").cloned().unwrap_or(Json::Null),
                    );
                    out = self.loot_grant_with(cx, cid, t, trig, Some(changes.clone()))?;
                    pushed = true;
                }
            }
        }
        note.insert("reward_table".into(), json!(table));
        if !pushed {
            cx.save();
            let action = note
                .get("action")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();
            out = self
                .items_push(
                    cx,
                    cid,
                    &changes,
                    &format!("402 {action}: the emptied slots (delta)"),
                )?
                .0;
        }
        let version = if out.is_empty() {
            None
        } else {
            self.family4_live()
                .and_then(|r| self.sub_index(FAMILY_SELF, r))
                .map(|i| self.subs[i].version)
        };
        let mut f = Json::Object(note);
        if let Json::Object(m) = &mut f {
            m.insert("request".into(), json!(name));
            m.insert("done".into(), json!(true));
        }
        cx.log("ws_item", f);
        let code = spec_int(spec, "code", 0);
        let sv = self.status_value(cx, version);
        out.push(self.status_reply(
            cx,
            number,
            msg_id,
            code,
            sv,
            "item_discard",
            None,
            fields!("request" => name, "pushed_version" => version, "unverified" => true),
        )?);
        Ok(out)
    }

    /// worldserver `_items_push`: a family-4 delta with what `changes` touched (+ a family-0 delta when the gear changed).
    /// -> (Outs, [(family, version)])
    pub fn items_push(
        &mut self,
        cx: &mut Cx,
        cid: u64,
        changes: &items::Changes,
        purpose: &str,
    ) -> Result<(Vec<Out>, Pushed), String> {
        let Some(root) = self.family4_live() else {
            cx.log("ws_push", fields!("purpose" => purpose, "sent" => false,
                                      "reason" => "family 4 has no snapshot on this connection yet; the state is kept and goes out with the next character object"));
            return Ok((Vec::new(), Vec::new()));
        };
        let acc = cx.account.clone().ok_or("no account")?;
        let c = acc.character(cid).cloned().ok_or("character gone")?;
        let mut objects: Objects = Vec::new();
        let am = items::account_members_delta(changes);
        if !am.is_empty() {
            let mut v = BTreeMap::new();
            v.insert(0, Value::Int(root as i128));
            v.extend(am);
            objects.push((
                object_class(4, 0).ok_or("no class (4, 0)")?,
                root,
                Some(Value::st([(0, Value::Struct(v))])),
            ));
        }
        let cm = items::character_members_delta(&c, changes, &cx.rules.opts);
        if !cm.is_empty() {
            let mut v = BTreeMap::new();
            v.insert(0, Value::Int(cid as i128));
            v.extend(cm);
            objects.push((
                object_class(4, 1).ok_or("no class (4, 1)")?,
                cid,
                Some(Value::st([(0, Value::Struct(v))])),
            ));
        }
        let wanted: Vec<u64> = changes.items.iter().map(|i| i.0).collect();
        if !wanted.is_empty() {
            let hi = object_class(4, 2).ok_or("no class (4, 2)")?;
            for (i, v) in crate::econ::item_values(
                &c,
                acc.account_id,
                &acc.inventory,
                Some(&wanted),
                &cx.rules.opts,
                &cx.rules.catalog,
            ) {
                objects.push((hi, i, Some(v)));
            }
        }
        if objects.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let (p, version) = self.push(cx, FAMILY_SELF, root, objects, false, purpose, true)?;
        let mut out = vec![p];
        let mut pushes = vec![(FAMILY_SELF, version)];
        let progress_xp = cx.rules.opts.peer_progress == json!("xp");
        if changes.equipped
            || changes.level
            || (changes.progressions && progress_xp)
            || (!changes.cooldowns.is_empty() && cx.rules.opts.timed_entries)
        {
            let what = purpose.split(':').next().unwrap_or(purpose).to_string();
            if let Some(p) = self.peer_push(
                cx,
                &c,
                &format!("family-0 (peer) delta: gear, for: {what}"),
                false,
            )? {
                out.push(p);
                pushes.push((FAMILY_PEER, 0));
            }
        }
        Ok((out, pushes))
    }

    // ---- the family-4 delta of a character (501 / 504 / 505) ----
    /// worldserver `_character_push` -> (Outs, version).
    /// worldserver `_ensure_loadout`: ws_loadout gives the character its items once (or at every 501 / 504 with
    /// ws_loadout_apply "always" / "merge").
    fn ensure_loadout(&mut self, cx: &mut Cx, c: &mut Map<String, Json>, when: &str) {
        let (setting, error) = cx.rules.loadout.clone();
        if let Some(e) = error {
            cx.log(
                "ws_loadout",
                fields!("applied" => false, "error" => e, "hint" => "ws_loadout is used instead"),
            );
        }
        if !truthy(&setting) {
            return;
        }
        let mode = cx
            .rules
            .cfg
            .str("ws_loadout_apply")
            .unwrap_or("new")
            .to_string();
        let has_items = c.get("items").is_some_and(|v| !v.is_null());
        if has_items && mode != "always" && mode != "merge" {
            return;
        }
        let klass = crate::model::char_int(c, "class");
        let cid = char_id(c);
        let (desc, problem) = crate::loadout::loadout_for(&setting, klass, &cx.rules.opts);
        let Some(desc) = desc else {
            cx.log("ws_loadout", fields!("applied" => false, "character_id" => cid, "klass" => klass,
                                         "reason" => problem.unwrap_or_else(|| format!("ws_loadout has no entry for class {klass}"))));
            return;
        };
        let mut inv = cx
            .account
            .as_ref()
            .map(|a| a.inventory.clone())
            .unwrap_or_default();
        let (summary, mut problems) = if mode == "merge" && has_items {
            let (_ch, summary, problems) = crate::loadout::merge_loadout(
                c,
                &mut inv,
                &desc,
                &cx.rules.catalog,
                &cx.rules.opts,
            );
            (summary, problems)
        } else {
            crate::loadout::apply_loadout(c, &mut inv, &desc, &cx.rules.catalog, &cx.rules.opts)
        };
        if let Some(acc) = cx.account.as_mut() {
            acc.inventory = inv;
        }
        crate::loadout::loadout_flags(cx.account.as_mut(), c, &desc, &mut problems);
        cx.save();
        cx.log("ws_loadout", fields!("applied" => true, "when" => when, "character_id" => cid, "klass" => klass,
                                     "equipped" => summary.get("equipped"), "bag" => summary.get("bag"),
                                     "stacks" => summary.get("stacks"),
                                     "problems" => if problems.is_empty() { Json::Null } else { json!(problems) },
                                     "unverified" => true));
    }

    fn character_push(
        &mut self,
        cx: &mut Cx,
        cid: u64,
        purpose: &str,
        with_list: bool,
        character_first: bool,
    ) -> Result<(Vec<Out>, Option<i32>), String> {
        let Some(root) = self.family4_live() else {
            cx.log("ws_push", fields!("purpose" => purpose, "sent" => false, "reason" => "family 4 has no snapshot on this connection yet"));
            return Ok((Vec::new(), None));
        };
        let mut c = Self::character(cx, Some(cid)).ok_or("character gone")?;
        self.ensure_loadout(cx, &mut c, purpose.split(':').next().unwrap_or(purpose));
        for feat in cx.features {
            feat.on_character_load(&mut c, cx.account.as_mut());
        }
        let mut inv = cx
            .account
            .as_ref()
            .map(|a| a.inventory.clone())
            .unwrap_or_default();
        if items::state(&c).is_some() {
            let (changed, lines) =
                crate::econ::refresh_extras(&mut c, &mut inv, &cx.rules.catalog, &cx.rules.opts);
            for (name, f) in lines {
                cx.log(name, f);
            }
            if changed {
                cx.save();
                cx.log(
                    "ws_item_extras",
                    fields!("character_id" => cid, "unverified" => true),
                );
            }
        }
        // worldserver _ammo_stock (R124)
        let want = cx.rules.cfg.int("ws_ammo_stock", 0);
        if want > 0 {
            let added = crate::loadout::ammo_stock(
                &mut c,
                &mut inv,
                &cx.rules.catalog,
                want,
                &cx.rules.opts,
            );
            if !added.is_empty() {
                cx.save();
                cx.log("ws_ammo_stock", fields!("character_id" => cid, "stock" => want, "added" => added, "unverified" => true));
            }
        }
        // worldserver _subclass_grant (G4), replaced by progression_x360's login pass when that handler is on
        if let Some(p) = cx.rules.opts.econ.progression.as_ref() {
            let mut lines = Vec::new();
            if crate::econ::progression::login(
                p,
                &mut c,
                &mut inv,
                &cx.rules.catalog,
                cx.now as i64,
                &cx.rules.opts,
                &mut lines,
            ) {
                cx.save();
            }
            for (name, f) in lines {
                cx.log(name, f);
            }
        } else {
            let mode = cx
                .rules
                .cfg
                .str("ws_subclass_grant")
                .unwrap_or("none")
                .to_string();
            let (_ch, given) = crate::nodes::grant_subclasses(
                &mut c,
                &mut inv,
                &cx.rules.catalog,
                &mode,
                &cx.rules.opts,
            );
            if !given.is_empty() {
                cx.save();
                cx.log(
                    "ws_subclass_grant",
                    fields!("character_id" => cid, "given" => given, "unverified" => true),
                );
            }
        }
        if let Some(acc) = cx.account.as_mut() {
            if acc.inventory != inv {
                acc.inventory = inv;
                cx.dirty = true;
            }
        }
        // one_exotic_weapon (state_of(char) creates the state); the swap itself is not ported: logged when it would apply
        items::state_mut(&mut c, true);
        if cx.rules.cfg.flag_or("ws_one_exotic_weapon", true) {
            let exotic: Vec<i64> = items::state(&c)
                .map(|s| {
                    let idx: BTreeMap<u64, i64> =
                        items::slots(s).values().map(|e| (e.iid, e.index)).collect();
                    items::equipped(s)
                        .into_iter()
                        .filter(|(sl, iid)| {
                            items::WEAPON_SLOTS.contains(sl)
                                && idx
                                    .get(iid)
                                    .and_then(|i| cx.rules.catalog.item_get(*i, "tier"))
                                    == Some(&json!("Exotic"))
                        })
                        .map(|(sl, _)| sl)
                        .collect()
                })
                .unwrap_or_default();
            if exotic.len() > 1 {
                cx.log("ws_one_exotic_weapon", fields!("character_id" => cid, "slots" => exotic, "unported" => "the swap of the other exotic weapons"));
            }
        }
        if let Some(st) = cx
            .rules
            .cfg
            .get("ws_character_stats")
            .as_object()
            .filter(|m| !m.is_empty())
        {
            if let Some(s) = items::state_mut(&mut c, true) {
                let m: Map<String, Json> = st
                    .iter()
                    .map(|(k, v)| (k.clone(), json!(int_of(v).unwrap_or(0))))
                    .collect();
                s.insert("stats_default".into(), Json::Object(m));
            }
        }
        if cx.rules.cfg.flag("ws_level_progression") {
            let cat = &cx.rules.catalog;
            let start = cx.rules.cfg.int("ws_start_xp", 0);
            if items::ensure_level(&mut c, cat, start, &cx.rules.opts.xp_mirror) {
                cx.save();
                cx.log("ws_level", fields!("character_id" => cid, "progression" => cat.xp_progression,
                                           "level" => items::character_level(&c), "unverified" => true));
            }
            let mut record = Vec::new();
            if let Some(m) = cx.rules.cfg.get("ws_record_progressions").as_object() {
                for v in m.values() {
                    match v {
                        Json::Array(a) => record.extend(a.iter().filter_map(int_of)),
                        v => record.extend(int_of(v)),
                    }
                }
            }
            let added = items::add_zero_rows(&mut c, &record, false);
            let rep: Vec<i64> = match cx.rules.cfg.get("ws_reputation_progressions") {
                Json::Array(a) => a.iter().filter_map(int_of).collect(),
                v => int_of(v).into_iter().collect(),
            };
            let rep_added = items::add_zero_rows(&mut c, &rep, true);
            if !added.is_empty() || !rep_added.is_empty() {
                cx.save();
            }
            let rows: Vec<Json> = items::state(&c)
                .map(items::progressions)
                .unwrap_or_default()
                .iter()
                .map(|(i, v)| json!([i, v]))
                .collect();
            cx.log("ws_progressions", fields!("character_id" => cid, "level" => items::character_level(&c),
                                              "record_added" => if added.is_empty() { Json::Null } else { json!(added) },
                                              "reputation_added" => if rep_added.is_empty() { Json::Null } else { json!(rep_added) },
                                              "progressions" => rows));
        }
        Self::put_character(cx, c.clone());
        cx.save();
        let acc = cx.account.clone().ok_or("no account")?;
        let mut av = BTreeMap::new();
        av.insert(0, Value::Int(root as i128));
        av.insert(ACCOUNT_SELECTED_OFFSET, Value::Int(cid as i128));
        if with_list {
            av.insert(
                8,
                Value::st([
                    (0, Value::int(0)),
                    (
                        8,
                        Value::List(
                            acc.character_ids()
                                .into_iter()
                                .map(|i| Some(Value::Int(i as i128)))
                                .collect(),
                        ),
                    ),
                ]),
            );
        }
        Self::account_unlocks(cx, &mut av, Some(&acc));
        for (k, m) in items::account_members(&acc.inventory) {
            av.insert(k, m);
        }
        let sent = Self::character_unlocks(cx, &c, false);
        let (fa, fb) = Self::account_flags(cx, Some(&acc), false);
        let to_map = |f: &BTreeMap<i64, i64>| -> Json {
            if f.is_empty() {
                Json::Null
            } else {
                Json::Object(f.iter().map(|(k, v)| (k.to_string(), json!(v))).collect())
            }
        };
        let seen_c: Vec<i64> = c
            .get("loadout_unlock_seen")
            .and_then(Json::as_array)
            .map(|a| a.iter().filter_map(int_of).collect())
            .unwrap_or_default();
        let char_loadout: BTreeMap<i64, i64> = Self::character_unlocks(cx, &c, true)
            .into_iter()
            .filter(|(k, _)| seen_c.contains(k))
            .collect();
        let acc_loadout: BTreeMap<i64, i64> = Self::account_flags(cx, Some(&acc), true)
            .0
            .into_iter()
            .filter(|(k, _)| acc.loadout_unlock_seen.contains(k))
            .collect();
        let unlocks = fields!("character" => to_map(&sent), "account" => to_map(&fa), "account_b" => to_map(&fb),
                              "all_activities" => if cx.rules.cfg.flag("ws_all_activities") { json!(true) } else { Json::Null },
                              "character_loadout" => ranges(&char_loadout), "account_loadout" => ranges(&acc_loadout));
        if unlocks
            .as_object()
            .is_some_and(|m| m.values().any(|v| !v.is_null()))
        {
            let mut f = unlocks;
            if let Json::Object(m) = &mut f {
                m.insert("character_id".into(), json!(cid));
            }
            cx.log("ws_unlocks", f);
        }
        let owned = crate::econ::item_values(
            &c,
            acc.account_id,
            &acc.inventory,
            None,
            &cx.rules.opts,
            &cx.rules.catalog,
        );
        let hi = object_class(4, 2).ok_or("no class (4, 2)")?;
        let owned: Vec<(Handle, u64, Option<Value>)> =
            owned.into_iter().map(|(i, v)| (hi, i, Some(v))).collect();
        if items::has_items(&c) {
            cx.log(
                "ws_inventory",
                fields!("character_id" => cid, "item_objects" => owned.len()),
            );
        }
        let ha = object_class(4, 0).ok_or("no class (4, 0)")?;
        let hc = object_class(4, 1).ok_or("no class (4, 1)")?;
        let account_obj = (ha, root, Some(Value::st([(0, Value::Struct(av))])));
        let char_obj = (hc, cid, Some(self.character_value(cx, &c, true)));
        let (mut out, version) = if character_first {
            let mut first_objs = vec![char_obj];
            first_objs.extend(owned);
            let (first, _) = self.push(
                cx,
                FAMILY_SELF,
                root,
                first_objs,
                false,
                &format!("{purpose}: character object first"),
                false,
            )?;
            let (push, v) = self.push(
                cx,
                FAMILY_SELF,
                root,
                vec![account_obj],
                false,
                &format!("{purpose}: then the account object"),
                false,
            )?;
            (vec![first, push], v)
        } else {
            let mut objs = vec![account_obj, char_obj];
            objs.extend(owned);
            let (push, v) = self.push(cx, FAMILY_SELF, root, objs, false, purpose, false)?;
            (vec![push], v)
        };
        if let Some(p) = self.peer_push(
            cx,
            &c,
            "family-0 (peer) delta: the character and its gear",
            false,
        )? {
            out.push(p);
        }
        Ok((out, Some(version)))
    }

    /// worldserver `_peer_push`.
    pub(crate) fn peer_push(
        &mut self,
        cx: &mut Cx,
        c: &Map<String, Json>,
        purpose: &str,
        force: bool,
    ) -> Result<Option<Out>, String> {
        let Some(acc_id) = cx
            .account
            .as_ref()
            .filter(|_| self.logged_in)
            .map(|a| a.account_id)
        else {
            return Ok(None);
        };
        let Some(i) = self.sub_index(FAMILY_PEER, acc_id) else {
            return Ok(None);
        };
        if !self.subs[i].snapshot_sent || !self.peer_objects {
            return Ok(None);
        }
        let fixed = Self::fixed_boosts(cx, c.clone());
        let c = &fixed;
        let now = Self::server_time(cx);
        let state = (char_id(c), items::gear_signature(c, &cx.rules.opts, now));
        if Some(&state) == self.peer_sent.as_ref() && !force {
            return Ok(None);
        }
        let objects = vec![
            (
                object_class(0, 0).ok_or("no class (0, 0)")?,
                acc_id,
                Some(Value::st([
                    (0, Value::Int(acc_id as i128)),
                    (8, Value::Int(char_id(c) as i128)),
                ])),
            ),
            (
                object_class(0, 1).ok_or("no class (0, 1)")?,
                char_id(c),
                Some(items::peer_character_value(c, &cx.rules.opts, now)),
            ),
        ];
        let (p, _) = self.push(cx, FAMILY_PEER, acc_id, objects, false, purpose, false)?;
        self.peer_sent = Some(state);
        Ok(Some(p))
    }

    /// Server-initiated: the family-4 delta of an object set (grants, records); None when family 4 is not live.
    pub fn push_family4(
        &mut self,
        cx: &mut Cx,
        objects: Vec<(Handle, u64, Option<Value>)>,
        purpose: &str,
    ) -> Result<Option<(Out, i32)>, String> {
        match self.family4_live() {
            Some(root) => self
                .push(cx, FAMILY_SELF, root, objects, false, purpose, true)
                .map(Some),
            None => Ok(None),
        }
    }

    /// The activity record of the character (+0x18D8) as a family-4 delta (worldserver `_activity_push`).
    pub fn activity_push(
        &mut self,
        cx: &mut Cx,
        index: i64,
        done: bool,
        purpose: &str,
    ) -> Result<Option<Out>, String> {
        let Some(cid) = self.character else {
            return Ok(None);
        };
        let h = object_class(4, 1).ok_or("no class (4, 1)")?;
        let v = Value::st([(
            0,
            Value::st([
                (0, Value::Int(cid as i128)),
                (
                    CHARACTER_ACTIVITY,
                    Value::st([(0, Value::int(index)), (0xC, Value::int(i64::from(done)))]),
                ),
            ]),
        )]);
        Ok(self
            .push_family4(cx, vec![(h, cid, Some(v))], purpose)?
            .map(|p| p.0))
    }

    /// Used by tests and the actor: the latest curve note line (once per session).
    pub fn curve_logged(&mut self) -> bool {
        std::mem::replace(&mut self.curve_logged, true)
    }

    /// The options this session's rules build items with.
    pub fn item_options<'a>(&self, cx: &'a Cx) -> &'a ItemOptions {
        &cx.rules.opts
    }
}

/// worldserver.BUILTIN: what each message number is answered with.
pub fn builtin(number: u16) -> Option<&'static str> {
    Some(match number {
        503 => "login",
        206 => "family",
        701 => "profile",
        702 => "character_profile",
        501 => "create",
        504 => "select",
        505 => "logout",
        105 => "story",
        104 => "orbit",
        403 => "equip",
        404 => "unequip",
        402 => "item_action",
        405 => "item_transfer",
        901 => "vendor_buy",
        903 => "vendor_sell",
        801 | 802 => "node_select",
        601 => "pickup",
        _ => return None,
    })
}

fn item_request_name(n: u16) -> Option<&'static str> {
    Some(match n {
        801 => "talent_node_select",
        802 => "talent_node_select_2",
        402 => "inventory_perform_item_action",
        403 => "inventory_equip_item",
        404 => "inventory_unequip_item",
        405 => "inventory_transfer_item",
        901 => "vendor_buy_item",
        903 => "vendor_sell_item",
        601 => "loot_pickup_item",
        _ => return None,
    })
}

fn spec_int(spec: &Map<String, Json>, key: &str, d: i64) -> i64 {
    spec.get(key).and_then(int_of).unwrap_or(d)
}

/// DROP1: the most drops one fall-back tick delivers (a backlog goes out over several ticks, 1 s apart).
pub const DROP_FALLBACK_PER_TICK: usize = 8;

/// DROP1: ws_loot_drop_fallback as the Python's `float(limit)` (None = the setting is null: the fall-back is off).
fn drop_fallback_limit(cfg: &crate::config::WsConfig) -> Option<f64> {
    match cfg.get("ws_loot_drop_fallback") {
        Json::Number(n) => n.as_f64(),
        Json::String(s) => s.trim().parse::<f64>().ok(),
        Json::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
    .filter(|l| l.is_finite())
}

/// DROP1: a pending drop the fall-back still tries (`not e.get("fallback_failed")`).
fn fallback_waits(e: &items::Pending) -> bool {
    !e.raw.get("fallback_failed").is_some_and(truthy)
}

/// DROP1: the time a pending drop was added (`e.get("t", 0)`).
fn pending_t(e: &items::Pending) -> f64 {
    e.raw.get("t").and_then(Json::as_f64).unwrap_or(0.0)
}

/// Python round(t, 3).
fn round3(t: f64) -> f64 {
    (t * 1000.0).round() / 1000.0
}

/// worldserver.fnv1: 32-bit FNV-1 of a name.
pub fn fnv1(text: &str) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for b in text.bytes() {
        h = h.wrapping_mul(0x0100_0193);
        h ^= u32::from(b);
    }
    h
}

/// worldserver.stat_overrides.
fn stat_overrides(setting: &Json) -> Vec<(i64, i64)> {
    let rows: Vec<(i64, i64)> = match setting {
        Json::Null | Json::Bool(false) => return Vec::new(),
        Json::Object(m) => m
            .iter()
            .filter_map(|(k, v)| Some((k.parse().ok()?, int_of(v)?)))
            .collect(),
        v => int_of(v).map(|x| vec![(0, x)]).unwrap_or_default(),
    };
    rows.into_iter()
        .filter(|(s, _)| (-128..128).contains(s))
        .take(7)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1_matches_findings() {
        assert_eq!(fnv1("cosmo"), 0xB22417AE);
        assert_eq!(fnv1("moon"), 0xBA7B60B2);
    }
}

pub mod m4;
mod vendor_replies;
