//! Bounties on the server (destiny_re/server/sre_server/bounties.py, WP B4 + P2 TOWER + FR6 + PF7) and the Tower's exotic quest
//! engine (XeniaDestiny/server/handlers/tower_quests.py) with tower_x360's WorldServer hooks (X2b, wave 3).
//!
//! Off unless `ws_bounties_file` names the bounty table (prod: server/bounties.json). What is ported:
//! - the data: bounties.json rows (+ ws_bounty_grids_file grid rows, ws_bounty_custom_file links / objectives / rewards, the PF7
//!   ws_bounty_extra_objectives_file), the objectives file, the event kinds (KINDS + the custom files' + tower_x360's BRIDGE);
//! - `_register`: bucket 26 / 19 rows in the catalog (what the catalog knows wins), done once at load (Rules::new);
//! - `object_values`: a held bounty's progress in its item object (+0x28);
//! - the 901 path: `before_buy` (with the quest engine's `hook_before`) and `after_buy` (accept, turn-in rewards, the reward item
//!   consumed, the `bought` hooks: the quest engine and tower_x360's vendor_buy event);
//! - `record` / `record_all` (objectives, reset_on, per_event, completed tokens, the progress / completed hooks), `give`,
//!   `abandon` (402), `is_bounty_ref`, the custom rewards;
//! - the quest engine: `hook_before` / `hook_bought` / `hook_completed`, `tick` (a lost step given again, make_room, the missive),
//!   `grant_contract`.
//!
//! The event queue (bounties.post / drain) is `World::bounty_pending`: the WorldServer posts its own events (vendor_buy,
//! dismantle) and the world events of tower_x360's bridge there; the session drains it in `Session::bounty_tick`, right after the
//! request or event that posted (the Python drained it on its next gateway tick).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{json, Map, Value as Json};

use crate::catalog::Catalog;
use crate::config::{int_of, truthy, WsConfig};
use crate::items::{self, Changes};

/// (Changes, note) of an item operation, or its refusal text.
pub type Granted = Result<(Changes, Map<String, Json>), String>;

pub const BUCKET: i64 = 26;
pub const FIRST_SLOT: i64 = 220;
pub const SLOT_COUNT: i64 = 5;
pub const TURN_IN_BUCKET: i64 = 19;
pub const EXPERIENCE_ID: i64 = 76;
pub const MAX_PENDING: usize = 256;
pub const KINDS: [&str; 6] = [
    "pve_kill",
    "pvp_kill",
    "pvp_match",
    "activity_complete",
    "player_death",
    "pve_multikill",
];
/// tower_x360 BRIDGE (+ zone_pvp_kill): the kinds it registers at install.
pub const TOWER_BRIDGE: [&str; 13] = [
    "public_event",
    "boss_kill",
    "zone_enter",
    "zone_exit",
    "zone_extract",
    "area_flip",
    "cave_window",
    "crucible_match_end",
    "crucible_medal",
    "pvp_kill",
    "dismantle",
    "vendor_buy",
    "activity_complete",
];
const MISSIVES: [i64; 3] = [1431, 1432, 1433];

fn reputation_track(id: i64) -> Option<(&'static str, Option<i64>)> {
    match id {
        74 => Some(("Crucible", Some(120))),
        80 => Some(("Vanguard", Some(119))),
        73 => Some(("Iron Banner", Some(117))),
        75 => Some(("Reef", None)),
        _ => None,
    }
}

/// tower_quests.QuestBook + QuestEngine's settings.
#[derive(Debug, Default)]
pub struct Quests {
    pub class_missive: BTreeMap<i64, i64>,
    /// quest id -> the quest (quests.json)
    pub quests: BTreeMap<String, Json>,
    pub by_item: BTreeMap<i64, (String, usize)>,
    pub handins: BTreeMap<(i64, i64), (String, usize)>,
    pub starts: BTreeMap<(i64, i64), (String, i64)>,
    pub vendors: Vec<i64>,
    pub missive_auto: bool,
    pub min_level: i64,
    pub wait_s: f64,
    pub one_at_a_time: bool,
    pub tick_s: f64,
    pub contract_wait_s: f64,
    /// xdr_tower_contracts: event name -> bounty shells
    pub contracts: BTreeMap<String, Vec<i64>>,
}

/// What bounties.prepare loaded (the module's _CURRENT / _CFG / EXTRA_KINDS), immutable per settings.
#[derive(Debug, Default)]
pub struct Bounties {
    pub rows: BTreeMap<i64, Json>,
    pub tokens: BTreeMap<i64, i64>,
    pub turn_in: BTreeMap<i64, Json>,
    pub objectives: BTreeMap<i64, Json>,
    pub rewards: BTreeMap<i64, Json>,
    pub extra_kinds: BTreeSet<String>,
    pub reward_consume: bool,
    pub kill_detail: String,
    /// tower_x360 installed: its hooks (quest engine, vendor_buy / dismantle events, the bridge, the tick)
    pub quests: Option<Quests>,
}

fn read(path: &Path) -> Result<Json, String> {
    let b = std::fs::read(path).map_err(|e| format!("OSError: {}: {e}", path.display()))?;
    serde_json::from_slice(&b).map_err(|e| format!("ValueError: {}: {e}", path.display()))
}

fn objectives_of(raw: &Json) -> BTreeMap<i64, Json> {
    raw.as_object()
        .map(|o| {
            o.iter()
                .filter(|(k, _)| !k.starts_with('_'))
                .filter_map(|(k, v)| Some((k.trim().parse::<i64>().ok()?, v.clone())))
                .collect()
        })
        .unwrap_or_default()
}

fn filter_kinds(obj: &Json, out: &mut BTreeSet<String>) {
    for key in ["events", "reset_on"] {
        for f in obj.get(key).and_then(Json::as_array).into_iter().flatten() {
            if let Some(k) = f.get("kind").and_then(Json::as_str) {
                out.insert(k.to_string());
            }
        }
    }
}

impl Bounties {
    /// bounties.prepare (+ tower_x360's install when the handler is listed). -> None when ws_bounties_file is unset or unusable
    /// (the problem text is pushed to `problems`, as the Python's ws_bounty_error).
    pub fn load(
        cfg: &WsConfig,
        settings: &Map<String, Json>,
        content_root: &Path,
        handlers: &[String],
        cat: &mut Catalog,
        problems: &mut Vec<String>,
    ) -> Option<Bounties> {
        let raw = cfg.str("ws_bounties_file").filter(|s| !s.is_empty())?;
        let resolve = |p: &str| crate::rules::resolve_path(content_root, p);
        let mut b = Bounties::default();
        let res: Result<(), String> = (|| {
            let doc = read(&resolve(raw))?;
            for r in doc
                .get("bounties")
                .and_then(Json::as_array)
                .ok_or("KeyError: bounties")?
            {
                let i = r.get("index").and_then(int_of).ok_or("KeyError: index")?;
                b.rows.insert(i, r.clone());
            }
            for (i, r) in &b.rows {
                if r.get("state").and_then(Json::as_str) == Some("active") {
                    if let Some(t) = r.get("completes_to").and_then(int_of) {
                        b.tokens.insert(t, *i);
                    }
                }
            }
            for (k, v) in doc
                .get("turn_in_items")
                .and_then(Json::as_object)
                .cloned()
                .unwrap_or_default()
            {
                if let Ok(i) = k.trim().parse::<i64>() {
                    b.turn_in.insert(i, v);
                }
            }
            let opath = resolve(
                cfg.str("ws_bounty_objectives_file")
                    .filter(|s| !s.is_empty())
                    .unwrap_or("server/bounty_objectives.json"),
            );
            if opath.exists() {
                b.objectives = objectives_of(&read(&opath)?);
            }
            if let Some(g) = cfg.str("ws_bounty_grids_file").filter(|s| !s.is_empty()) {
                let grids = read(&resolve(g))?;
                for (k, gr) in grids
                    .get("grids")
                    .and_then(Json::as_object)
                    .cloned()
                    .unwrap_or_default()
                {
                    let Ok(i) = k.trim().parse::<i64>() else {
                        continue;
                    };
                    let Some(r) = b.rows.get_mut(&i).and_then(Json::as_object_mut) else {
                        continue;
                    };
                    if r.get("state").and_then(Json::as_str) != Some("active") {
                        continue;
                    }
                    r.insert(
                        "grid_row".into(),
                        gr.get("grid_row").cloned().unwrap_or(Json::Null),
                    );
                    if r.get("progression").is_none_or(Json::is_null) {
                        for key in ["progression", "steps", "target"] {
                            r.insert(key.into(), gr.get(key).cloned().unwrap_or(Json::Null));
                        }
                    }
                    if r.get("completes_to").is_none_or(Json::is_null) {
                        if let Some(t) = gr.get("completes_to").filter(|v| !v.is_null()) {
                            r.insert("completes_to".into(), t.clone());
                        }
                    }
                }
            }
            let mut kinds = BTreeSet::new();
            if let Some(c) = cfg.str("ws_bounty_custom_file").filter(|s| !s.is_empty()) {
                let custom = read(&resolve(c))?;
                for k in custom
                    .get("kinds")
                    .and_then(Json::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(k) = k.as_str() {
                        kinds.insert(k.to_string());
                    }
                }
                for (k, v) in custom
                    .get("links")
                    .and_then(Json::as_object)
                    .cloned()
                    .unwrap_or_default()
                {
                    if k.starts_with('_') {
                        continue;
                    }
                    let (Ok(i), Some(nxt)) = (k.trim().parse::<i64>(), int_of(&v)) else {
                        continue;
                    };
                    let Some(r) = b.rows.get_mut(&i).and_then(Json::as_object_mut) else {
                        continue;
                    };
                    if r.get("state").and_then(Json::as_str) != Some("active")
                        || r.get("completes_to").is_some_and(|v| !v.is_null())
                    {
                        continue;
                    }
                    r.insert("completes_to".into(), json!(nxt));
                    b.tokens.insert(nxt, i);
                }
                let objs = objectives_of(custom.get("objectives").unwrap_or(&Json::Null));
                for o in objs.values() {
                    filter_kinds(o, &mut kinds);
                }
                b.objectives.extend(objs);
                b.rewards = objectives_of(custom.get("rewards").unwrap_or(&Json::Null));
            }
            if let Some(e) = cfg
                .str("ws_bounty_extra_objectives_file")
                .filter(|s| !s.is_empty())
            {
                let extra = read(&resolve(e))?;
                let objs = objectives_of(extra.get("objectives").unwrap_or(&Json::Null));
                for o in objs.values() {
                    filter_kinds(o, &mut kinds);
                }
                b.objectives.extend(objs);
            }
            b.extra_kinds = kinds;
            Ok(())
        })();
        if let Err(e) = res {
            problems.push(format!("ws_bounties_file: {e} (the bounty path is off)"));
            return None;
        }
        b.reward_consume = cfg
            .str("ws_bounty_reward_item")
            .filter(|s| !s.is_empty())
            .is_none_or(|s| s == "consume");
        let kd = cfg
            .str("ws_bounty_kill_detail")
            .map(str::to_lowercase)
            .unwrap_or_else(|| "melee".into());
        b.kill_detail = if ["off", "melee", "all"].contains(&kd.as_str()) {
            kd
        } else {
            "melee".into()
        };
        if handlers.iter().any(|h| h == "tower_x360.py") {
            for k in TOWER_BRIDGE {
                b.extra_kinds.insert(k.into());
            }
            b.extra_kinds.insert("zone_pvp_kill".into());
            let xd = crate::econ::xd_root(content_root);
            let qpath = settings
                .get("xdr_tower_quests_file")
                .and_then(Json::as_str)
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| xd.join("server/tower/quests.json"));
            match read(&qpath) {
                Ok(doc) => b.quests = Some(Quests::new(&doc, settings)),
                Err(e) => problems.push(format!("tower_x360 install: {e}")),
            }
        }
        b.register(cat);
        Some(b)
    }

    /// bounties._register: the bucket rows and item rows (what the catalog knows wins, key by key).
    fn register(&self, cat: &mut Catalog) {
        cat.buckets
            .entry(BUCKET)
            .or_insert((FIRST_SLOT, SLOT_COUNT, 0));
        cat.buckets.entry(TURN_IN_BUCKET).or_insert((199, 1, 0));
        let put = |cat: &mut Catalog, index: i64, entry: Map<String, Json>| {
            let mut base = cat
                .items
                .get(&index)
                .and_then(Json::as_object)
                .cloned()
                .unwrap_or_default();
            for (k, v) in entry {
                base.entry(k).or_insert(v);
            }
            cat.items.insert(index, Json::Object(base));
        };
        for (i, r) in &self.rows {
            let mut e = Map::new();
            e.insert("bucket".into(), json!(BUCKET));
            e.insert(
                "instanced".into(),
                json!(r.get("state").and_then(Json::as_str) == Some("active")),
            );
            e.insert("equip_slot".into(), Json::Null);
            e.insert("name".into(), r.get("name").cloned().unwrap_or(Json::Null));
            e.insert(
                "bounty".into(),
                r.get("class").cloned().unwrap_or(Json::Null),
            );
            e.insert(
                "bounty_state".into(),
                r.get("state").cloned().unwrap_or(Json::Null),
            );
            put(cat, *i, e);
        }
        for (i, t) in &self.turn_in {
            let token = t.get("for_token").and_then(int_of);
            let name = token
                .and_then(|tk| self.rows.get(&tk))
                .and_then(|r| r.get("name"))
                .and_then(Json::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("?");
            let mut e = Map::new();
            e.insert(
                "bucket".into(),
                json!(t.get("bucket").and_then(int_of).unwrap_or(TURN_IN_BUCKET)),
            );
            e.insert("instanced".into(), json!(true));
            e.insert("equip_slot".into(), Json::Null);
            e.insert("name".into(), json!(format!("Bounty Reward ({name})")));
            e.insert(
                "bounty_reward".into(),
                t.get("for_token").cloned().unwrap_or(Json::Null),
            );
            e.insert(
                "bucket_source".into(),
                t.get("bucket_source").cloned().unwrap_or(Json::Null),
            );
            put(cat, *i, e);
        }
    }

    pub fn known_kind(&self, kind: &str) -> bool {
        KINDS.contains(&kind) || self.extra_kinds.contains(kind)
    }

    fn row(&self, index: i64) -> Option<&Json> {
        self.rows.get(&index)
    }

    fn active(&self, index: i64) -> bool {
        self.row(index)
            .and_then(|r| r.get("state"))
            .and_then(Json::as_str)
            == Some("active")
    }
}

// ---- the bag ----------------------------------------------------------------------------------------------------------------

/// bounties._held: [(slot, entry)] of the bounties in the bag.
pub fn held(b: &Bounties, s: &Map<String, Json>) -> Vec<(i64, items::Entry)> {
    items::slots(s)
        .into_iter()
        .filter(|(slot, e)| {
            (FIRST_SLOT..FIRST_SLOT + SLOT_COUNT).contains(slot) && b.rows.contains_key(&e.index)
        })
        .collect()
}

fn held_one(
    b: &Bounties,
    s: &Map<String, Json>,
    index: Option<i64>,
    iid: u64,
) -> Option<(i64, items::Entry)> {
    held(b, s)
        .into_iter()
        .find(|(_, e)| index == Some(e.index) || (iid != 0 && e.iid == iid))
}

fn info_mut(s: &mut Map<String, Json>, iid: u64) -> &mut Map<String, Json> {
    if !s.get("item_info").is_some_and(Json::is_object) {
        s.insert("item_info".into(), json!({}));
    }
    let m = s
        .get_mut("item_info")
        .and_then(Json::as_object_mut)
        .expect("item_info is an object");
    let e = m
        .entry(iid.to_string())
        .or_insert_with(|| Json::Object(Map::new()));
    if !e.is_object() {
        *e = Json::Object(Map::new());
    }
    e.as_object_mut().expect("an object")
}

fn bounty_value(s: &Map<String, Json>, iid: u64) -> i64 {
    items::item_info(s, iid)
        .and_then(|i| i.get("bounty"))
        .and_then(|b| b.get("value"))
        .and_then(int_of)
        .unwrap_or(0)
}

/// bounties.is_bounty_ref: a 402's item reference names a bounty in the bag.
pub fn is_bounty_ref(
    b: &Bounties,
    c: &Map<String, Json>,
    instanced: bool,
    iid: u64,
    index: Option<i64>,
) -> bool {
    let empty = Map::new();
    let s = items::state(c).unwrap_or(&empty);
    if instanced {
        return held_one(b, s, None, iid).is_some();
    }
    let Some(index) = index else { return false };
    if b.row(index)
        .and_then(|r| r.get("state"))
        .and_then(Json::as_str)
        != Some("completed")
    {
        return false;
    }
    held_one(b, s, Some(index), 0).is_some()
}

/// bounties.object_values: a held bounty's progress as its item object's instance (+0x28).
pub fn object_values(
    b: &Bounties,
    c: &Map<String, Json>,
    out: &mut [(u64, frontier_codec::Value)],
) {
    let Some(s) = items::state(c) else { return };
    for (iid, v) in out.iter_mut() {
        let Some(h) = items::item_info(s, *iid).and_then(|i| i.get("bounty")) else {
            continue;
        };
        let Some(row) = h.get("index").and_then(int_of).and_then(|i| b.row(i)) else {
            continue;
        };
        let Some(prog) = row.get("progression").and_then(int_of) else {
            continue;
        };
        if !matches!(v, frontier_codec::Value::Struct(_)) {
            continue;
        }
        let value = h.get("value").and_then(int_of).unwrap_or(0);
        let mut inst = vec![(
            0u32,
            frontier_codec::Value::st([
                (0, frontier_codec::Value::int(value)),
                (4, frontier_codec::Value::int(0)),
                (8, frontier_codec::Value::int(0)),
                (0xC, frontier_codec::Value::int(prog)),
            ]),
        )];
        if let Some(g) = row.get("grid_row").and_then(int_of) {
            inst.push((0x20, frontier_codec::Value::int(g)));
        }
        v.set(items::ITEM_INSTANCE, frontier_codec::Value::st(inst));
    }
}

/// What the hooks and the session need back from the bounty functions: XP grants (the session's add_xp with its context) and
/// world events (quest_step, bounty_turn_in, vendor_buy, dismantle) for the bus / econ_income.
#[derive(Debug, Default)]
pub struct Effects {
    pub events: Vec<(String, Json)>,
    /// bounties.post for the character (vendor_buy, dismantle): drained by the session's bounty tick
    pub posts: Vec<Json>,
}

/// The item functions bounties.py calls through the prod wrappers (add_item, add_stack, add_xp), supplied by the session.
pub trait Grants {
    fn add_item(
        &mut self,
        c: &mut Map<String, Json>,
        inv: &mut Map<String, Json>,
        index: i64,
    ) -> Result<(Changes, Map<String, Json>), String>;
    fn add_stack(
        &mut self,
        c: &mut Map<String, Json>,
        inv: &mut Map<String, Json>,
        index: i64,
        quantity: i64,
        bucket: Option<i64>,
    ) -> Result<(Changes, Map<String, Json>), String>;
    fn add_xp(
        &mut self,
        c: &mut Map<String, Json>,
        inv: &mut Map<String, Json>,
        amount: i64,
    ) -> (Changes, Map<String, Json>);
}

/// bounties._set_progress (+ the progress / completed hooks: the quest engine's hook_completed).
#[allow(clippy::too_many_arguments)]
fn set_progress(
    b: &Bounties,
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    slot: i64,
    entry: &items::Entry,
    amount: Option<i64>,
    absolute: Option<i64>,
    g: &mut dyn Grants,
    fx: &mut Effects,
    now: f64,
) -> Result<(Changes, Map<String, Json>), String> {
    let row = b.row(entry.index).cloned().unwrap_or(Json::Null);
    let target = row.get("target").and_then(int_of);
    let s = items::state_mut(c, true).ok_or("no state")?;
    let before = bounty_value(s, entry.iid);
    let mut value = absolute.unwrap_or(before + amount.unwrap_or(0));
    value = match target {
        Some(t) => value.max(0).min(t),
        None => value.max(0),
    };
    {
        let info = info_mut(s, entry.iid);
        let h = info
            .entry("bounty")
            .or_insert_with(|| json!({"index": entry.index, "value": 0}));
        if let Some(o) = h.as_object_mut() {
            o.insert("value".into(), json!(value));
        }
    }
    let mut ch = Changes::default();
    let mut note = Map::new();
    note.insert("index".into(), json!(entry.index));
    note.insert(
        "name".into(),
        row.get("name").cloned().unwrap_or(Json::Null),
    );
    note.insert("slot".into(), json!(slot));
    note.insert("instance_id".into(), json!(format!("0x{:016X}", entry.iid)));
    note.insert("progress".into(), json!(value));
    note.insert("target".into(), json!(target));
    note.insert("was".into(), json!(before));
    let completes = row.get("completes_to").and_then(int_of);
    if let (Some(t), Some(token)) = (target, completes) {
        if value >= t {
            if let Some(m) = s.get_mut("slots").and_then(Json::as_object_mut) {
                m.remove(&slot.to_string());
            }
            if let Some(m) = s.get_mut("item_info").and_then(Json::as_object_mut) {
                m.remove(&entry.iid.to_string());
            }
            ch.char_slots.insert(slot, None);
            if cat.item_get(token, "instanced") == Some(&Json::Bool(false)) {
                let (d, tn) = g.add_stack(c, inv, token, 1, Some(BUCKET))?;
                ch.merge(d);
                note.insert("completed".into(), json!(true));
                note.insert("token".into(), json!(token));
                note.insert(
                    "token_slot".into(),
                    tn.get("slot").cloned().unwrap_or(Json::Null),
                );
                note.insert(
                    "token_quantity".into(),
                    tn.get("total").cloned().unwrap_or(Json::Null),
                );
            } else {
                let s = items::state_mut(c, true).ok_or("no state")?;
                let new_iid = s.get("next_iid").and_then(Json::as_u64).unwrap_or(0);
                s.insert("next_iid".into(), json!(new_iid + 1));
                if let Some(m) = s.get_mut("slots").and_then(Json::as_object_mut) {
                    m.insert(slot.to_string(), json!([token, new_iid, 1]));
                }
                ch.char_slots.insert(
                    slot,
                    Some(items::Entry {
                        index: token,
                        iid: new_iid,
                        quantity: 1,
                    }),
                );
                ch.items.push((new_iid, false));
                let nxt = b.row(token);
                if nxt.and_then(|r| r.get("state")).and_then(Json::as_str) == Some("active")
                    && nxt
                        .and_then(|r| r.get("target"))
                        .is_some_and(|v| !v.is_null())
                {
                    info_mut(s, new_iid)
                        .insert("bounty".into(), json!({"index": token, "value": 0}));
                }
                note.insert("completed".into(), json!(true));
                note.insert("token".into(), json!(token));
                note.insert(
                    "token_instance_id".into(),
                    json!(format!("0x{new_iid:016X}")),
                );
            }
            if let Some(q) = &b.quests {
                q.hook_completed(c, entry.index, fx, now);
            }
            return Ok((ch, note));
        }
    }
    ch.items.push((entry.iid, false));
    Ok((ch, note))
}

fn matches_filter(filt: &Json, event: &Json, approximate: bool) -> bool {
    let Some(f) = filt.as_object() else {
        return false;
    };
    if event.get("kind") != f.get("kind") {
        return false;
    }
    for (key, want) in f {
        if key == "kind" || key == "note" || want.is_null() {
            continue;
        }
        let got = event.get(key).filter(|v| !v.is_null());
        let Some(got) = got else {
            if approximate {
                continue;
            }
            return false;
        };
        let ok = match want {
            Json::Object(ops) => ops_match(ops, got),
            Json::Array(a) => a.iter().any(|w| crate::pyjson::py_eq(w, got)),
            w => crate::pyjson::py_eq(w, got),
        };
        if !ok {
            return false;
        }
    }
    true
}

fn ops_match(ops: &Map<String, Json>, got: &Json) -> bool {
    let num = |v: &Json| -> Option<f64> {
        match v {
            Json::Number(n) => n.as_f64(),
            Json::Bool(b) => Some(f64::from(u8::from(*b))),
            Json::String(s) => s.trim().parse().ok(),
            _ => None,
        }
    };
    for (op, arg) in ops {
        let ok = match op.as_str() {
            "prefix" => crate::pyjson::py_str(got).starts_with(&crate::pyjson::py_str(arg)),
            "contains" => crate::pyjson::py_str(got).contains(&crate::pyjson::py_str(arg)),
            "in" => arg
                .as_array()
                .is_some_and(|a| a.iter().any(|x| crate::pyjson::py_eq(x, got))),
            "gte" => matches!((num(got), num(arg)), (Some(a), Some(b)) if a >= b),
            "lte" => matches!((num(got), num(arg)), (Some(a), Some(b)) if a <= b),
            _ => true,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// bounties.record: one event -> each held active bounty whose objective it matches gains one step (per_event).
#[allow(clippy::too_many_arguments)]
pub fn record(
    b: &Bounties,
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    event: &Json,
    g: &mut dyn Grants,
    fx: &mut Effects,
    now: f64,
) -> (Changes, Vec<Json>) {
    let mut ch = Changes::default();
    let mut notes = Vec::new();
    let kind = event.get("kind").and_then(Json::as_str).unwrap_or("");
    if !event.is_object() {
        return (ch, notes);
    }
    if !b.known_kind(kind) {
        notes.push(json!({"ignored": "unknown event kind", "kind": event.get("kind")}));
        return (ch, notes);
    }
    items::state_mut(c, true);
    let bag = items::state(c).map(|s| held(b, s)).unwrap_or_default();
    for (slot, entry) in bag {
        if !b.active(entry.index) {
            continue;
        }
        let Some(obj) = b.objectives.get(&entry.index).filter(|o| truthy(o)) else {
            continue;
        };
        let approximate = obj.get("approximate").is_some_and(truthy);
        let resets = obj
            .get("reset_on")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default();
        if resets.iter().any(|f| matches_filter(f, event, false)) {
            let v = items::state(c).map_or(0, |s| bounty_value(s, entry.iid));
            if v > 0 {
                if let Ok((d, mut note)) =
                    set_progress(b, c, inv, cat, slot, &entry, None, Some(0), g, fx, now)
                {
                    ch.merge(d);
                    note.insert("event".into(), json!(kind));
                    note.insert("reset".into(), json!(true));
                    notes.push(Json::Object(note));
                }
            }
            continue;
        }
        let events = obj
            .get("events")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default();
        if !events.iter().any(|f| matches_filter(f, event, approximate)) {
            continue;
        }
        let per = obj
            .get("per_event")
            .and_then(int_of)
            .filter(|n| *n != 0)
            .unwrap_or(1)
            .max(1);
        if let Ok((d, mut note)) =
            set_progress(b, c, inv, cat, slot, &entry, Some(per), None, g, fx, now)
        {
            ch.merge(d);
            note.insert("event".into(), json!(kind));
            notes.push(Json::Object(note));
        }
    }
    (ch, notes)
}

/// bounties.give: an active bounty into the bag at progress 0.
pub fn give(
    b: &Bounties,
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    index: i64,
    g: &mut dyn Grants,
) -> Result<(Changes, Map<String, Json>), String> {
    let row = b
        .row(index)
        .cloned()
        .ok_or_else(|| format!("item {index} is not a bounty (bucket {BUCKET})"))?;
    if !b.active(index) {
        return Err(format!(
            "item {index} is a completed token, not an active bounty"
        ));
    }
    items::state_mut(c, true);
    if items::state(c)
        .and_then(|s| held_one(b, s, Some(index), 0))
        .is_some()
    {
        return Err(format!("bounty {index} is already in the bag"));
    }
    let (d, note) = g.add_item(c, inv, index)?;
    let slot = note.get("slot").and_then(int_of).ok_or("no slot")?;
    let s = items::state_mut(c, true).ok_or("no state")?;
    let iid = items::slots(s).get(&slot).map_or(0, |e| e.iid);
    info_mut(s, iid).insert("bounty".into(), json!({"index": index, "value": 0}));
    let mut n = Map::new();
    n.insert("given".into(), json!(index));
    n.insert(
        "name".into(),
        row.get("name").cloned().unwrap_or(Json::Null),
    );
    n.insert("slot".into(), json!(slot));
    n.insert("instance_id".into(), json!(format!("0x{iid:016X}")));
    n.insert(
        "target".into(),
        row.get("target").cloned().unwrap_or(Json::Null),
    );
    Ok((d, n))
}

/// bounties.abandon: a 402 on a bounty in the bag. -> None when the reference names none.
pub fn abandon(
    b: &Bounties,
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    instanced: bool,
    iid: u64,
    index: Option<i64>,
) -> Option<Granted> {
    if !is_bounty_ref(b, c, instanced, iid, index) {
        return None;
    }
    let mut ch = Changes::default();
    let mut note = Map::new();
    if instanced {
        let s = items::state_mut(c, true)?;
        let (slot, entry) = held_one(b, s, None, iid)?;
        if let Some(m) = s.get_mut("slots").and_then(Json::as_object_mut) {
            m.remove(&slot.to_string());
        }
        ch.char_slots.insert(slot, None);
        if let Some(m) = s.get_mut("item_info").and_then(Json::as_object_mut) {
            m.remove(&iid.to_string());
        }
        let kept: Vec<Json> = s
            .get("loadout_iids")
            .and_then(Json::as_array)
            .map(|a| {
                a.iter()
                    .filter(|v| v.as_u64() != Some(iid))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        s.insert("loadout_iids".into(), Json::Array(kept));
        let row = b.row(entry.index);
        note.insert("abandoned".into(), json!(entry.index));
        note.insert(
            "name".into(),
            row.and_then(|r| r.get("name"))
                .cloned()
                .unwrap_or(Json::Null),
        );
        note.insert(
            "state".into(),
            row.and_then(|r| r.get("state"))
                .cloned()
                .unwrap_or(Json::Null),
        );
        note.insert("slot".into(), json!(slot));
        note.insert("instance_id".into(), json!(format!("0x{iid:016X}")));
        return Some(Ok((ch, note)));
    }
    let index = index?;
    Some(crate::gear::take_items(c, inv, cat, index, 1).map(|d| {
        note.insert("abandoned".into(), json!(index));
        note.insert(
            "name".into(),
            b.row(index)
                .and_then(|r| r.get("name"))
                .cloned()
                .unwrap_or(Json::Null),
        );
        note.insert("state".into(), json!("completed"));
        note.insert("quantity".into(), json!(1));
        (d, note)
    }))
}

// ---- accept and turn-in (the 901 path) --------------------------------------------------------------------------------------

fn bag_slots(c: &Map<String, Json>) -> BTreeSet<i64> {
    items::state(c)
        .map(|s| items::slots(s).into_keys().collect())
        .unwrap_or_default()
}

/// bounties.before_buy: refusals before the vendor path takes anything (+ the quest engine's hook_before).
pub fn before_buy(
    b: &Bounties,
    c: &mut Map<String, Json>,
    cat: &Catalog,
    vendor: &Json,
    offer_index: i64,
) -> Result<(), String> {
    let Some(offer) = vendor.get("offers").and_then(Json::as_array).and_then(|a| {
        a.iter()
            .find(|o| o.get("index").and_then(int_of) == Some(offer_index))
    }) else {
        return Ok(());
    };
    if let Some(q) = &b.quests {
        q.hook_before(c, vendor, offer)?;
    }
    let empty = Map::new();
    let s = items::state(c).unwrap_or(&empty);
    let item = offer.get("item_index").and_then(int_of).unwrap_or(-1);
    if b.active(item) {
        if held_one(b, s, Some(item), 0).is_some() {
            return Err(format!(
                "bounty {item} is already in the bag: one copy at a time"
            ));
        }
        let price = if offer.get("explicit_price").is_some_and(truthy) {
            offer.get("price_item").and_then(int_of)
        } else {
            None
        };
        if !price.is_some_and(|p| b.rows.contains_key(&p) && held_one(b, s, Some(p), 0).is_some()) {
            crate::gear::free_slot(cat, BUCKET, &bag_slots(c))?;
        }
    }
    if let Some(t) = b.turn_in.get(&item) {
        crate::gear::free_slot(
            cat,
            t.get("bucket").and_then(int_of).unwrap_or(TURN_IN_BUCKET),
            &bag_slots(c),
        )?;
        let active = t
            .get("for_token")
            .and_then(int_of)
            .and_then(|tk| b.tokens.get(&tk));
        if let Some(custom) = active.and_then(|a| b.rewards.get(a)) {
            for rw in custom
                .get("list")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(it) = rw.get("item").and_then(int_of) {
                    if let Some(bk) = cat.item_get(it, "bucket").and_then(int_of) {
                        crate::gear::free_slot(cat, bk, &bag_slots(c))?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// bounties._grant_custom.
fn grant_custom(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    list: &[Json],
    g: &mut dyn Grants,
) -> (Changes, Vec<Json>) {
    let mut ch = Changes::default();
    let mut granted = Vec::new();
    for rw in list {
        let r: Result<(), String> = (|| {
            if let Some(x) = rw.get("xp") {
                let n = int_of(x).ok_or("ValueError: xp")?;
                let (d, xn) = g.add_xp(c, inv, n);
                ch.merge(d);
                granted.push(json!({"what": "experience", "amount": n, "level": xn.get("level"), "custom": true}));
            } else if let Some(st) = rw.get("stack") {
                let i = int_of(st).ok_or("ValueError: stack")?;
                let q = rw
                    .get("quantity")
                    .and_then(int_of)
                    .filter(|q| *q != 0)
                    .unwrap_or(1);
                let bk = cat.item_get(i, "bucket").and_then(int_of);
                let (d, n) = g.add_stack(c, inv, i, q, bk)?;
                ch.merge(d);
                granted.push(json!({"what": "stack", "index": i, "name": cat.item_get(i, "name"), "quantity": q,
                                    "total": n.get("total"), "custom": true}));
            } else if let Some(it) = rw.get("item") {
                let i = int_of(it).ok_or("ValueError: item")?;
                let q = rw
                    .get("quantity")
                    .and_then(int_of)
                    .filter(|q| *q != 0)
                    .unwrap_or(1)
                    .max(1);
                for _ in 0..q {
                    let (d, n) = g.add_item(c, inv, i)?;
                    ch.merge(d);
                    granted.push(json!({"what": "item", "index": i, "name": cat.item_get(i, "name"), "slot": n.get("slot"),
                                        "custom": true}));
                }
            } else if let Some(rep) = rw.get("reputation") {
                let id = int_of(rep).ok_or("ValueError: reputation")?;
                let add = rw.get("value").and_then(int_of).unwrap_or(0);
                let tower = c.entry("tower").or_insert_with(|| json!({}));
                let rm = tower
                    .as_object_mut()
                    .ok_or("TypeError: tower")?
                    .entry("reputation")
                    .or_insert_with(|| json!({}));
                let rm = rm.as_object_mut().ok_or("TypeError: reputation")?;
                let total = rm.get(&id.to_string()).and_then(int_of).unwrap_or(0) + add;
                rm.insert(id.to_string(), json!(total));
                granted.push(json!({"what": "reputation", "id": id, "amount": add, "total": total, "custom": true}));
            } else {
                granted
                    .push(json!({"what": "unknown reward kind", "reward": rw, "applied": false}));
            }
            Ok(())
        })();
        if let Err(e) = r {
            granted
                .push(json!({"what": "reward failed", "reward": rw, "error": e, "applied": false}));
        }
    }
    (ch, granted)
}

/// bounties.after_buy (+ econ_income EC9's bounty_turn_in events, the `bought` hooks: the quest engine, tower_x360 vendor_buy).
#[allow(clippy::too_many_arguments)]
pub fn after_buy(
    b: &Bounties,
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    note: &Map<String, Json>,
    g: &mut dyn Grants,
    fx: &mut Effects,
    now: f64,
) -> (Changes, Vec<Json>) {
    let mut ch = Changes::default();
    let mut notes = Vec::new();
    for given in note
        .get("given")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
    {
        let index = given.get("index").and_then(int_of).unwrap_or(-1);
        let slot = given.get("slot").and_then(int_of);
        let Some(s) = items::state_mut(c, true) else {
            continue;
        };
        let at = slot.and_then(|sl| items::slots(s).get(&sl).cloned());
        if b.active(index) {
            if let (Some(sl), Some(e)) = (slot, at) {
                info_mut(s, e.iid).insert("bounty".into(), json!({"index": index, "value": 0}));
                notes.push(json!({"accepted": index, "slot": sl, "progress": 0}));
            }
        }
    }
    for cost in note
        .get("costs")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
    {
        let token = cost.get("item_index").and_then(int_of).unwrap_or(-1);
        let Some(&active) = b.tokens.get(&token) else {
            continue;
        };
        let row = b.row(active).cloned().unwrap_or(Json::Null);
        let mut granted = Vec::new();
        let custom = b.rewards.get(&active);
        if let Some(cu) = custom {
            let list = cu
                .get("list")
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default();
            let (d, gr) = grant_custom(c, inv, cat, &list, g);
            ch.merge(d);
            granted.extend(gr);
        }
        let replace = custom.is_some_and(|cu| cu.get("replace").is_none_or(truthy));
        if !replace {
            for rw in row
                .get("rewards")
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default()
            {
                let id = rw.get("id").and_then(int_of).unwrap_or(-1);
                let kind = rw.get("kind").and_then(int_of).unwrap_or(-1);
                if id == EXPERIENCE_ID && kind == 3 {
                    let v = rw.get("value").and_then(int_of).unwrap_or(0);
                    let (d, xn) = g.add_xp(c, inv, v);
                    ch.merge(d);
                    granted.push(json!({"what": "experience", "amount": v, "progression": xn.get("progression"),
                                        "value": xn.get("value"), "level": xn.get("level")}));
                } else if let Some((track, prog)) = reputation_track(id) {
                    granted.push(json!({"what": format!("reputation ({track})"), "id": id, "amount": rw.get("value"),
                                        "progression": prog}));
                } else {
                    granted.push(json!({"what": rw.get("meaning"), "id": rw.get("id"), "amount": rw.get("value"), "applied": false}));
                }
            }
        }
        notes.push(
            json!({"turn_in": active, "token": token, "name": row.get("name"), "granted": granted}),
        );
    }
    let reward = note
        .get("reward")
        .and_then(|r| r.get("index"))
        .and_then(int_of)
        .unwrap_or(-1);
    if b.turn_in.contains_key(&reward) && b.reward_consume {
        if let Ok(d) = crate::gear::take_items(c, inv, cat, reward, 1) {
            ch.merge(d);
        }
        notes.push(json!({"reward_item": reward, "taken": true}));
    }
    if let Some(q) = &b.quests {
        // the bought hooks in their registration order: the quest engine, then tower_x360's vendor_buy event
        let (d, qn) = q.hook_bought(c, note, fx, now);
        ch.merge(d);
        notes.extend(qn);
        if let Some(v) = note.get("vendor").and_then(int_of) {
            let ev = json!({"vendor": v, "offer": note.get("offer").and_then(int_of).unwrap_or(-1),
                            "item": note.get("reward").and_then(|r| r.get("index"))});
            let mut post = ev.clone();
            post["kind"] = json!("vendor_buy");
            fx.posts.push(post);
            let mut e = ev;
            e["character_id"] = json!(crate::model::char_id(c));
            fx.events.push(("vendor_buy".into(), e));
        }
    }
    // econ_income EC9: one bounty_turn_in per turn-in
    for n in &notes {
        let Some(active) = n.get("turn_in").and_then(int_of) else {
            continue;
        };
        let row = b.row(active).cloned().unwrap_or(Json::Null);
        let custom = b.rewards.get(&active);
        let (mut rep_id, mut rep_value) = (Json::Null, Json::Null);
        if custom.is_none_or(|cu| !cu.get("replace").is_none_or(truthy)) {
            for rw in row
                .get("rewards")
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default()
            {
                let id = rw.get("id").and_then(int_of).unwrap_or(-1);
                if rw.get("kind").and_then(int_of) == Some(3) && [74, 80, 73, 75].contains(&id) {
                    rep_id = json!(id);
                    rep_value = json!(rw.get("value").and_then(int_of).unwrap_or(0));
                    break;
                }
            }
        }
        fx.events.push((
            "bounty_turn_in".into(),
            json!({"character_id": crate::model::char_id(c), "bounty": active,
                   "class": row.get("class").and_then(Json::as_str).unwrap_or("").to_lowercase(),
                   "reputation_id": rep_id, "reputation_value": rep_value, "custom": custom.is_some()}),
        ));
    }
    (ch, notes)
}

// ---- the quest engine (tower_quests.py) ---------------------------------------------------------------------------------------

fn tower_mut(c: &mut Map<String, Json>) -> &mut Map<String, Json> {
    let t = c.entry("tower").or_insert_with(|| json!({}));
    if !t.is_object() {
        *t = json!({});
    }
    t.as_object_mut().expect("an object")
}

pub fn quests_mut(c: &mut Map<String, Json>) -> &mut Map<String, Json> {
    let q = tower_mut(c).entry("quests").or_insert_with(|| json!({}));
    if !q.is_object() {
        *q = json!({});
    }
    q.as_object_mut().expect("an object")
}

fn quest_states(c: &Map<String, Json>) -> Vec<(String, Json)> {
    c.get("tower")
        .and_then(|t| t.get("quests"))
        .and_then(Json::as_object)
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

impl Quests {
    fn new(doc: &Json, settings: &Map<String, Json>) -> Quests {
        let mut q = Quests::default();
        for (k, v) in doc
            .get("class_missive")
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default()
        {
            if let (Ok(k), Some(v)) = (k.parse::<i64>(), int_of(&v)) {
                q.class_missive.insert(k, v);
            }
        }
        for (qid, quest) in doc
            .get("quests")
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default()
        {
            for (i, s) in quest
                .get("steps")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                if let Some(item) = s.get("item").and_then(int_of) {
                    q.by_item.insert(item, (qid.clone(), i));
                }
                if s.get("kind").and_then(Json::as_str) == Some("carrier") {
                    let h = &s["handin"];
                    if let (Some(v), Some(o)) = (
                        h.get("vendor").and_then(int_of),
                        h.get("offer").and_then(int_of),
                    ) {
                        q.handins.insert((v, o), (qid.clone(), i));
                    }
                }
            }
            for st in quest
                .get("starts")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
            {
                if let (Some(v), Some(o), Some(m)) = (
                    st.get("vendor").and_then(int_of),
                    st.get("offer").and_then(int_of),
                    st.get("missive").and_then(int_of),
                ) {
                    q.starts.insert((v, o), (qid.clone(), m));
                }
            }
            q.quests.insert(qid, quest);
        }
        let num = |k: &str, d: f64| settings.get(k).and_then(Json::as_f64).unwrap_or(d);
        q.vendors = settings
            .get("xdr_tower_quest_vendors")
            .and_then(Json::as_array)
            .filter(|a| !a.is_empty())
            .map(|a| a.iter().filter_map(int_of).collect())
            .unwrap_or_else(|| vec![8, 12, 26]);
        q.missive_auto = settings
            .get("xdr_tower_quest_missive")
            .and_then(Json::as_str)
            .unwrap_or("auto")
            .eq_ignore_ascii_case("auto");
        q.min_level = settings
            .get("xdr_tower_quest_min_level")
            .and_then(int_of)
            .unwrap_or(20);
        q.wait_s = num("xdr_tower_quest_wait_s", 3600.0);
        q.one_at_a_time = settings
            .get("xdr_tower_quest_one_at_a_time")
            .is_none_or(truthy);
        q.tick_s = num("xdr_tower_tick_s", 5.0);
        q.contract_wait_s = num("xdr_tower_contract_wait_s", 1800.0);
        for (k, v) in settings
            .get("xdr_tower_contracts")
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default()
        {
            q.contracts.insert(
                k,
                v.as_array()
                    .map(|a| a.iter().filter_map(int_of).collect())
                    .unwrap_or_default(),
            );
        }
        q
    }

    /// QuestBook.startable for this character's class: a quest of its class, not done, with every hand-in vendor in the Tower.
    pub fn startable(&self, c: &Map<String, Json>) -> bool {
        let klass = c.get("class").and_then(int_of).unwrap_or(0);
        let done = Self::done(c);
        self.quests.iter().any(|(qid, quest)| {
            quest
                .get("classes")
                .and_then(Json::as_array)
                .is_some_and(|a| a.iter().any(|x| int_of(x) == Some(klass)))
                && !done.contains(qid)
                && quest
                    .get("vendors")
                    .and_then(Json::as_array)
                    .is_some_and(|a| {
                        a.iter()
                            .filter_map(int_of)
                            .all(|v| self.vendors.contains(&v))
                    })
        })
    }

    fn quest_name(&self, qid: &str) -> String {
        self.quests
            .get(qid)
            .and_then(|q| q.get("name"))
            .and_then(Json::as_str)
            .unwrap_or(qid)
            .to_string()
    }

    fn done(c: &Map<String, Json>) -> BTreeSet<String> {
        quest_states(c)
            .into_iter()
            .filter(|(_, s)| s.get("state").and_then(Json::as_str) == Some("done"))
            .map(|(q, _)| q)
            .collect()
    }

    fn active(c: &Map<String, Json>) -> Vec<(String, Json)> {
        quest_states(c)
            .into_iter()
            .filter(|(_, s)| s.get("state").and_then(Json::as_str) == Some("active"))
            .collect()
    }

    fn step_event(
        &self,
        c: &Map<String, Json>,
        qid: &str,
        step: usize,
        done: bool,
        fx: &mut Effects,
    ) {
        fx.events.push((
            "quest_step".into(),
            json!({"character_id": crate::model::char_id(c), "quest": qid, "step": step, "done": done}),
        ));
    }

    /// QuestEngine.hook_before: a quest start that cannot work is refused before the 901 takes the missive.
    pub fn hook_before(
        &self,
        c: &mut Map<String, Json>,
        vendor: &Json,
        offer: &Json,
    ) -> Result<(), String> {
        let key = (
            vendor.get("index").and_then(int_of).unwrap_or(-1),
            offer.get("index").and_then(int_of).unwrap_or(-1),
        );
        let Some((qid, _)) = self.starts.get(&key) else {
            return Ok(());
        };
        quests_mut(c); // (the Python\'s _done / _active setdefault the quest state)
        let q = &self.quests[qid];
        let name = self.quest_name(qid);
        if Self::done(c).contains(qid) {
            return Err(format!("the quest {name} is already completed"));
        }
        let mut missing: Vec<i64> = q
            .get("vendors")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
            .filter_map(int_of)
            .filter(|v| !self.vendors.contains(v))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        missing.sort_unstable();
        if !missing.is_empty() {
            let list = missing
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "the quest {name} needs the hand-in vendor(s) [{list}], which are not in the Tower yet"
            ));
        }
        let act = Self::active(c);
        if self.one_at_a_time && !act.is_empty() {
            let names: Vec<String> = act.iter().map(|(a, _)| self.quest_name(a)).collect();
            return Err(format!(
                "finish your current quest ({}) first",
                names.join(", ")
            ));
        }
        Ok(())
    }

    /// QuestEngine.hook_bought: a quest start, a hand-in, the exotic.
    pub fn hook_bought(
        &self,
        c: &mut Map<String, Json>,
        note: &Map<String, Json>,
        fx: &mut Effects,
        now: f64,
    ) -> (Changes, Vec<Json>) {
        let mut notes = Vec::new();
        let key = (
            note.get("vendor").and_then(int_of).unwrap_or(-1),
            note.get("offer").and_then(int_of).unwrap_or(-1),
        );
        if let Some((qid, _)) = self.starts.get(&key) {
            quests_mut(c).insert(
                qid.clone(),
                json!({"state": "active", "step": 0, "t0": now, "t": now}),
            );
            self.step_event(c, qid, 0, false, fx);
            notes.push(json!({"quest": qid, "started": true, "step": 0}));
            return (Changes::default(), notes);
        }
        let Some((qid, i)) = self.handins.get(&key).cloned() else {
            return (Changes::default(), notes);
        };
        let q = self.quests[&qid].clone();
        let steps = q
            .get("steps")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default();
        let exotic = q.get("exotic").and_then(int_of).unwrap_or(-1);
        let step = &steps[i];
        let reward = note
            .get("reward")
            .and_then(|r| r.get("index"))
            .and_then(int_of)
            .unwrap_or(-1);
        let gives = step["handin"].get("gives").and_then(int_of).unwrap_or(-2);
        let st = quests_mut(c)
            .entry(qid.clone())
            .or_insert_with(|| json!({"state": "active", "step": i, "t0": now}));
        if reward == exotic || gives == exotic {
            st["state"] = json!("done");
            st["step"] = json!(steps.len());
            st["t"] = json!(now);
            self.step_event(c, &qid, steps.len(), true, fx);
            notes.push(json!({"quest": qid, "completed": true, "exotic": exotic}));
        } else {
            st["state"] = json!("active");
            st["step"] = json!(i + 1);
            st["t"] = json!(now);
            self.step_event(c, &qid, i + 1, false, fx);
            notes.push(json!({"quest": qid, "step": i + 1, "handed_in": step.get("item")}));
        }
        (Changes::default(), notes)
    }

    /// QuestEngine.hook_completed: a counter reached its target and turned into its link.
    pub fn hook_completed(
        &self,
        c: &mut Map<String, Json>,
        index: i64,
        fx: &mut Effects,
        now: f64,
    ) {
        let Some((qid, i)) = self.by_item.get(&index).cloned() else {
            return;
        };
        let st = quests_mut(c)
            .entry(qid.clone())
            .or_insert_with(|| json!({"state": "active", "step": i, "t0": now}));
        if st.get("state").and_then(Json::as_str) != Some("done") {
            st["state"] = json!("active");
            st["step"] = json!(i + 1);
            st["t"] = json!(now);
        }
        self.step_event(c, &qid, i, true, fx);
    }
}

/// QuestEngine.tick: a running quest's lost step given again, room for the exotic, the missive. -> (Changes, notes)
#[allow(clippy::too_many_arguments)]
pub fn quest_tick(
    b: &Bounties,
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    opts: &items::ItemOptions,
    g: &mut dyn Grants,
    now: f64,
) -> (Changes, Vec<Json>) {
    let mut ch = Changes::default();
    let mut notes = Vec::new();
    let Some(q) = &b.quests else {
        return (ch, notes);
    };
    items::state_mut(c, true);
    quests_mut(c); // (the Python\'s _active setdefault the quest state)
    let mut bag: BTreeMap<i64, i64> = items::state(c)
        .map(|s| {
            held(b, s)
                .into_iter()
                .map(|(sl, e)| (e.index, sl))
                .collect()
        })
        .unwrap_or_default();
    for (qid, st) in Quests::active(c) {
        let Some(quest) = q.quests.get(&qid) else {
            continue;
        };
        let steps = quest
            .get("steps")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default();
        let i = st.get("step").and_then(int_of).unwrap_or(0) as usize;
        if i >= steps.len() {
            continue;
        }
        let item = steps[i].get("item").and_then(int_of).unwrap_or(-1);
        if bag.contains_key(&item)
            || steps.iter().any(|s| {
                s.get("item")
                    .and_then(int_of)
                    .is_some_and(|x| bag.contains_key(&x))
            })
        {
            continue;
        }
        match give(b, c, inv, item, g) {
            Ok((d, n)) => {
                ch.merge(d);
                notes.push(json!({"quest": qid, "restored": item}));
                bag.insert(item, n.get("slot").and_then(int_of).unwrap_or(0));
            }
            Err(e) => notes.push(json!({"quest": qid, "restore_failed": e})),
        }
    }
    for (qid, st) in Quests::active(c) {
        let Some(quest) = q.quests.get(&qid) else {
            continue;
        };
        let steps = quest
            .get("steps")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default();
        let exotic = quest.get("exotic").and_then(int_of).unwrap_or(-1);
        let i = st.get("step").and_then(int_of).unwrap_or(0) as usize;
        if i < steps.len()
            && steps[i].get("kind").and_then(Json::as_str) == Some("carrier")
            && steps[i]["handin"].get("gives").and_then(int_of) == Some(exotic)
            && steps[i]
                .get("item")
                .and_then(int_of)
                .is_some_and(|x| bag.contains_key(&x))
        {
            let (d, n) = make_room(c, inv, cat, opts, exotic);
            ch.merge(d);
            if let Some(mut n) = n {
                n.insert("quest".into(), json!(qid));
                notes.push(Json::Object(n));
            }
        }
    }
    if q.missive_auto
        && Quests::active(c).is_empty()
        && !MISSIVES.iter().any(|m| bag.contains_key(m))
    {
        let klass = c.get("class").and_then(int_of).unwrap_or(0);
        let lvl = items::character_level(c).unwrap_or(0);
        let missive_t = c
            .get("tower")
            .and_then(|t| t.get("missive_t"))
            .and_then(Json::as_f64)
            .unwrap_or(0.0);
        let done = Quests::done(c);
        let startable = q.quests.iter().any(|(qid, quest)| {
            quest
                .get("classes")
                .and_then(Json::as_array)
                .is_some_and(|a| a.iter().any(|x| int_of(x) == Some(klass)))
                && !done.contains(qid)
                && quest
                    .get("vendors")
                    .and_then(Json::as_array)
                    .is_some_and(|a| a.iter().filter_map(int_of).all(|v| q.vendors.contains(&v)))
        });
        if lvl >= q.min_level && now - missive_t >= q.wait_s && startable {
            if let Some(&m) = q.class_missive.get(&klass) {
                match give(b, c, inv, m, g) {
                    Ok((d, n)) => {
                        ch.merge(d);
                        tower_mut(c).insert("missive_t".into(), json!(now));
                        notes.push(json!({"missive": m, "slot": n.get("slot")}));
                    }
                    Err(e) => notes.push(json!({"missive_failed": e})),
                }
            }
        }
    }
    (ch, notes)
}

/// QuestEngine.make_room: a free slot in the bucket of `index`; when full, the last unworn instanced item goes to the vault.
fn make_room(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    opts: &items::ItemOptions,
    index: i64,
) -> (Changes, Option<Map<String, Json>>) {
    let ch = Changes::default();
    let Some(bucket) = cat
        .item_get(index, "bucket")
        .and_then(int_of)
        .filter(|b| cat.buckets.contains_key(b))
    else {
        return (ch, None);
    };
    let (first, count, scope) = cat.buckets[&bucket];
    let have = if scope == 1 {
        items::account_slots(inv)
    } else {
        items::state(c).map(items::slots).unwrap_or_default()
    };
    let used: Vec<i64> = (first..first + count)
        .filter(|s| have.contains_key(s))
        .collect();
    if (used.len() as i64) < count {
        return (ch, None);
    }
    let worn: BTreeSet<u64> = items::state(c)
        .map(|s| items::equipped(s).values().copied().collect())
        .unwrap_or_default();
    let Some(&slot) = used
        .iter()
        .rev()
        .find(|s| have[s].iid != 0 && !worn.contains(&have[s].iid))
    else {
        let mut n = Map::new();
        n.insert("room_for".into(), json!(index));
        n.insert(
            "failed".into(),
            json!(format!("bucket {bucket} is full of worn items")),
        );
        return (ch, Some(n));
    };
    let e = have[&slot];
    let mut n = Map::new();
    n.insert("room_for".into(), json!(index));
    let _ = opts;
    match crate::gear::transfer_item(
        c,
        inv,
        cat,
        crate::gear::VAULT_VENDOR,
        bucket,
        e.iid,
        e.index,
        1,
        None,
    ) {
        Ok((d, tn)) => {
            n.insert("vaulted".into(), json!(e.index));
            n.insert("from_slot".into(), json!(slot));
            n.insert(
                "to_bucket".into(),
                tn.get("to_bucket").cloned().unwrap_or(Json::Null),
            );
            (d, Some(n))
        }
        Err(err) => {
            n.insert("failed".into(), json!(err));
            (ch, Some(n))
        }
    }
}

/// QuestEngine.grant_contract: the bounty `shell` unless held (or its token) or given within `wait_s`.
pub fn grant_contract(
    b: &Bounties,
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    shell: i64,
    wait_s: f64,
    g: &mut dyn Grants,
    now: f64,
) -> (Changes, Vec<Json>) {
    let ch = Changes::default();
    if !b.active(shell) {
        return (
            ch,
            vec![json!({"contract": shell, "failed": "not an active bounty"})],
        );
    }
    let bag: BTreeSet<i64> = items::state(c)
        .map(|s| held(b, s).into_iter().map(|(_, e)| e.index).collect())
        .unwrap_or_default();
    let token = b
        .row(shell)
        .and_then(|r| r.get("completes_to"))
        .and_then(int_of);
    if bag.contains(&shell) || token.is_some_and(|t| bag.contains(&t)) {
        return (ch, Vec::new());
    }
    let last = c
        .get("tower")
        .and_then(|t| t.get("contracts"))
        .and_then(|m| m.get(shell.to_string()))
        .and_then(Json::as_f64)
        .unwrap_or(0.0);
    if now - last < wait_s {
        return (ch, Vec::new());
    }
    match give(b, c, inv, shell, g) {
        Ok((d, n)) => {
            let t = tower_mut(c).entry("contracts").or_insert_with(|| json!({}));
            if let Some(m) = t.as_object_mut() {
                m.insert(shell.to_string(), json!(now));
            }
            let name = b.row(shell).and_then(|r| r.get("name")).cloned();
            (
                d,
                vec![json!({"contract": shell, "slot": n.get("slot"), "name": name})],
            )
        }
        Err(e) => (ch, vec![json!({"contract": shell, "failed": e})]),
    }
}

// ---- the queue and tower_x360's bridge --------------------------------------------------------------------------------------

/// bounties.post (+ tower_x360's kill context: a pve_kill gets the scenario the host names and the character's zone).
/// `scenario`: the activity host's scenario of the kill (its `_bounty_pve_kill` context), when known.
pub fn post(
    b: &Bounties,
    world: &crate::rules::World,
    owner: u64,
    event: &Json,
    scenario: Option<&str>,
    now: f64,
) -> bool {
    let mut ev = event.clone();
    if b.quests.is_some() && ev.get("kind").and_then(Json::as_str) == Some("pve_kill") {
        let zone = world
            .tower_zone
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&owner)
            .cloned();
        if scenario.is_some() || zone.is_some() {
            ev["scenario"] = json!(scenario);
            ev["zone"] = zone.unwrap_or(Json::Null);
        }
    }
    ev["t"] = json!(now);
    let mut q = world
        .bounty_pending
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let list = q.entry(owner).or_default();
    if list.len() < MAX_PENDING {
        list.push(ev);
        true
    } else {
        false
    }
}

/// tower_x360 `_bridge`: a world event of BRIDGE becomes a bounty event for the characters it names (else every character that
/// ticked within 40 s), contracts are queued for their next tick. -> the characters posted to
pub fn bridge(
    b: &Bounties,
    world: &crate::rules::World,
    name: &str,
    f: &Json,
    now: f64,
) -> Vec<u64> {
    let Some(q) = &b.quests else {
        return Vec::new();
    };
    if !TOWER_BRIDGE.contains(&name) {
        return Vec::new();
    }
    let cid = f.get("character_id").and_then(Json::as_u64);
    if let Some(c) = cid {
        let mut z = world.tower_zone.lock().unwrap_or_else(|p| p.into_inner());
        match name {
            "zone_enter" => {
                z.insert(c, f.get("zone").cloned().unwrap_or(Json::Null));
            }
            "zone_exit" => {
                z.remove(&c);
            }
            _ => {}
        }
    }
    if name == "pvp_kill" && !f.get("zone").is_some_and(truthy) {
        return Vec::new();
    }
    if name == "vendor_buy" || name == "dismantle" {
        return Vec::new();
    }
    if name == "activity_complete" {
        let what = f.get("activity");
        if what.and_then(Json::as_str) == Some("patrol") || cid.is_none() {
            return Vec::new();
        }
        let kind_of = what
            .filter(|w| w.is_string())
            .cloned()
            .unwrap_or_else(|| json!("raid"));
        let owners = owners(world, f, now);
        for o in &owners {
            let ev = json!({"kind": "activity_complete", "activity_type": kind_of, "activity": f.get("row"),
                            "scenario": f.get("scenario"), "mission": f.get("mission")});
            post(b, world, *o, &ev, None, now);
        }
        return owners;
    }
    let kind = if name == "pvp_kill" {
        "zone_pvp_kill"
    } else {
        name
    };
    let mut fields: Map<String, Json> = f
        .as_object()
        .map(|m| {
            m.iter()
                .filter(|(k, _)| {
                    !["event", "t", "character_id", "character_ids", "kind"].contains(&k.as_str())
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    fields.insert("kind".into(), json!(kind));
    let contracts = q.contracts.get(name).cloned().unwrap_or_default();
    let mut owners = owners(world, f, now);
    if name == "cave_window"
        && f.get("state").and_then(Json::as_str) == Some("open")
        && f.get("window").is_some_and(|w| !w.is_null())
    {
        let mut seen = world
            .tower_cave_seen
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        seen.retain(|_, t0| now - *t0 <= 6.0 * 3600.0);
        let sc = crate::pyjson::py_str(f.get("scenario").unwrap_or(&Json::Null));
        let win = crate::pyjson::py_str(f.get("window").unwrap_or(&Json::Null));
        owners.retain(|o| {
            let key = (*o, sc.clone(), win.clone());
            match seen.entry(key) {
                std::collections::hash_map::Entry::Occupied(_) => false,
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(now);
                    true
                }
            }
        });
    }
    for o in &owners {
        post(b, world, *o, &Json::Object(fields.clone()), None, now);
        if !contracts.is_empty() {
            let mut p = world
                .tower_contracts
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let l = p.entry(*o).or_default();
            for s in &contracts {
                if !l.contains(s) {
                    l.push(*s);
                }
            }
        }
    }
    owners
}

/// tower_x360 `_owners`: character_id, character_ids, else the characters whose tower tick ran within 40 s.
fn owners(world: &crate::rules::World, f: &Json, now: f64) -> Vec<u64> {
    let mut ids = Vec::new();
    if let Some(c) = f.get("character_id").and_then(Json::as_u64) {
        ids.push(c);
    }
    for c in f
        .get("character_ids")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(Json::as_u64)
    {
        if !ids.contains(&c) {
            ids.push(c);
        }
    }
    if !ids.is_empty() {
        return ids;
    }
    world
        .tower_online
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .filter(|(_, t)| now - **t <= 40.0)
        .map(|(c, _)| *c)
        .collect()
}
