//! The Cosmodrome slice's instance hooks (XeniaDestiny/server/handlers/cosmo_roam_x360.py, setting `xdr_cosmo`; with
//! boss_actor_end.py, its SP7 helper). Ported here: the section hooks `extras` / `exit_on_boss` / `squad_respawn`
//! (sandbox::scenario_section / squad_respawn through the document's [`crate::sandbox::COSMO_MARK`]), `boss_events`
//! (`_script_event` squad_wiped / sense: boss_kill, cosmo_boss, the X649 claim rule, SP7 actor-form bosses and their held
//! loot; EC9 public_event / activity_complete on the patrol's beats) and `gold_chests` (the chest's incident -> the
//! WorldServer's weekly lock and roll). The WorldServer and launch sides (variants, own_tables, guaranteed, boss_legend,
//! overflow, catalog, the cave window) are X2's / X1's; `portal_guard` needs the character's level (a request). Mapping and
//! parity: notes/NOTES_X3.md.
//!
//! World events this feature publishes are [`WorldEvent::Custom`] with the Python's `xdr_events.emit(topic, **fields)`
//! fields as a JSON object carried in `Record::Other` ([`custom_event`], read back with [`custom_fields`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use frontier_instance::{
    Feature, InstanceApi, InstanceEvent, InstanceView, LinkId, LogNote, LootEvent, LootSource,
    Millis, OpaqueValue, Record, ShareScope, SlotKey, WorldEvent,
};
use serde_json::{json, Map, Value};

use crate::bus::{
    BeatFired, Claimed, SenseChange, SquadKill, BEAT, SENSE, SQUAD_KILL, SQUAD_WIPED,
};
use crate::combat::loot_share;
use crate::json as js;
use crate::sandbox::{base_name, scenario_section};
use crate::slots::{key_text, slot_key};
use crate::Shared;

/// boss_actor_end.DEFAULT: Omnigul's squad -> her actor
const BAE_DEFAULT: (&str, &str) = ("74D68DD5/1/48", "74D68DD5/2/49");
/// boss_actor_end.DEDUP_S
const DEDUP_MS: Millis = 120_000;
/// the X649 window between a claimed unit death and the boss squad's wipe
const LAST_DEATH_MS: Millis = 6_000;
/// GOLD_INCIDENT / GOLD_DEFINITION / GOLD_TABLE
pub const GOLD_INCIDENT: u16 = 661;
const GOLD_DEFINITION: u32 = 0x8080_0388;
pub const GOLD_TABLE: &str = "cosmo_gold_chest";
/// EC9: beat -> the public event's id; the patrol missions
const PUBLIC_BEATS: [(&str, &str); 2] = [("pe_done", "steppes"), ("pw_done", "divide")];
const PATROL_BEATS: [&str; 6] = [
    "pm_cordon_done",
    "pm_south_done",
    "pm_sweep_done",
    "pm_ants_done",
    "pm_goodfight_done",
    "pm_touchy_done",
];

/// `xdr_cosmo` (with `xdr_cosmo_extra` laid over it, as install() does).
#[derive(Clone, Debug, Default)]
pub struct CosmoCfg {
    pub features: BTreeSet<String>,
    pub exit_on_boss: bool,
    /// boss_actor_end.actor_map: boss squad -> the actors whose death flags end it (all of them, any order)
    pub actor_map: BTreeMap<SlotKey, Vec<SlotKey>>,
}

impl CosmoCfg {
    pub fn from_settings(settings: &Map<String, Value>) -> Option<CosmoCfg> {
        let mut raw = settings.get("xdr_cosmo")?.as_object()?.clone();
        if let Some(extra) = settings.get("xdr_cosmo_extra").and_then(Value::as_object) {
            for (k, v) in extra {
                raw.insert(k.clone(), v.clone());
            }
        }
        let mut features: BTreeSet<String> = raw
            .get("features")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        if js::truthy(raw.get("keep_out")) {
            features.insert("keep_out".into());
        }
        let mut actor_map = BTreeMap::new();
        match raw.get("boss_actor_end").and_then(Value::as_object) {
            Some(m) => {
                for (k, v) in m {
                    let acts: Vec<SlotKey> = js::one_or_many(Some(v))
                        .into_iter()
                        .filter_map(slot_key)
                        .collect();
                    if let (Some(sq), false) =
                        (slot_key(&Value::String(k.clone())), acts.is_empty())
                    {
                        actor_map.insert(sq, acts);
                    }
                }
            }
            None => {
                if let (Some(sq), Some(a)) = (
                    slot_key(&json!(BAE_DEFAULT.0)),
                    slot_key(&json!(BAE_DEFAULT.1)),
                ) {
                    actor_map.insert(sq, vec![a]);
                }
            }
        }
        Some(CosmoCfg {
            features,
            exit_on_boss: js::truthy(raw.get("exit_on_boss")),
            actor_map,
        })
    }

    pub fn has(&self, f: &str) -> bool {
        self.features.contains(f)
    }

    /// The boss squads whose falls roll no loot (`_install_boss_loot_hold`, with boss_events).
    pub fn loot_held(&self) -> BTreeSet<SlotKey> {
        if self.has("boss_events") {
            self.actor_map.keys().copied().collect()
        } else {
            BTreeSet::new()
        }
    }

    /// `boss_actor_end.squad_of`.
    fn squad_of(&self, actor: &SlotKey) -> Option<SlotKey> {
        self.actor_map
            .iter()
            .find(|(_, acts)| acts.contains(actor))
            .map(|(sq, _)| *sq)
    }
}

/// `is_cosmodrome`: the patrol, the free-roam areas and the portal scenarios (never the Vault's or Venus's).
pub fn is_cosmodrome(base: &str) -> bool {
    base == "cosmo_patrols_1" || base.starts_with("act_cosmo_") || base.starts_with("cosmo_portal_")
}

/// `weekly_reset`: the unix second of the last Tuesday 17:00 UTC at or before `unix_s`.
pub fn weekly_reset(unix_s: i64) -> i64 {
    const DAY: i64 = 86_400;
    let days = unix_s.div_euclid(DAY);
    // 1970-01-01 was a Thursday: weekday() Monday = 0 -> (days + 3) mod 7
    let weekday = (days + 3).rem_euclid(7);
    let back = (weekday - 1).rem_euclid(7);
    let mut reset = (days - back) * DAY + 17 * 3600;
    if reset > unix_s {
        reset -= 7 * DAY;
    }
    reset
}

/// A world event with named fields (`xdr_events.emit(topic, **fields)`).
pub fn custom_event(topic: &str, fields: Value) -> WorldEvent {
    WorldEvent::Custom {
        topic: topic.into(),
        data: Record::Other(OpaqueValue(Arc::new(fields))),
    }
}

/// The fields of a [`custom_event`].
pub fn custom_fields(data: &Record) -> Option<&Value> {
    match data {
        Record::Other(o) => o.0.downcast_ref::<Value>(),
        _ => None,
    }
}

/// The object name hash of an interaction payload (class 0x80800388, +0x18; `chest_hash`), when it decodes.
pub fn chest_hash(data: &[u8]) -> Option<u32> {
    if data.is_empty() {
        return None;
    }
    let schema = frontier_codec::Schema::embedded().ok()?;
    let mut r = frontier_codec::BitReader::new(data);
    let v = schema
        .decode_value(frontier_codec::Handle(GOLD_DEFINITION), &mut r)
        .ok()?;
    v.get(0x18).and_then(|x| x.as_int()).map(|h| h as u32)
}

pub struct CosmoRoam {
    sh: Arc<Shared>,
    cfg: Arc<CosmoCfg>,
    base: String,
    /// "cosmo_last_death": (when, the claim, the squad it was claimed for)
    last_death: Option<(Millis, Claimed, SlotKey)>,
    /// boss_actor_end "xdr_bae_dead": per boss squad, the listed actors whose death flag was seen
    dead: BTreeMap<SlotKey, BTreeSet<SlotKey>>,
    /// boss_actor_end.first: (purpose, actor) -> first report
    seen: BTreeMap<(&'static str, SlotKey), Millis>,
}

impl CosmoRoam {
    pub fn new(sh: Arc<Shared>, cfg: Arc<CosmoCfg>) -> CosmoRoam {
        let base = base_name(&sh.scenario).to_string();
        CosmoRoam {
            sh,
            cfg,
            base,
            last_death: None,
            dead: BTreeMap::new(),
            seen: BTreeMap::new(),
        }
    }

    fn character(view: &InstanceView<'_>, link: LinkId) -> Option<i64> {
        view.member(link).map(|m| m.identity.character_id)
    }

    /// `share_cids`: [cid] plus the other members the SP4 policy's `what` scope names.
    fn share_cids(&self, view: &InstanceView<'_>, cid: i64, boss: bool) -> Vec<i64> {
        let mut out = vec![cid];
        let Some(policy) = self.sh.settings.loot_share.as_ref() else {
            return out;
        };
        let scope = if boss { policy.boss } else { policy.beat };
        let members = view.members();
        let bubble = members
            .iter()
            .find(|m| m.identity.character_id == cid)
            .and_then(|m| m.entered_bubble);
        for m in &members {
            let c = m.identity.character_id;
            if out.contains(&c) {
                continue;
            }
            let take = match scope {
                ShareScope::Instance => true,
                ShareScope::Bubble => bubble.is_some() && m.entered_bubble == bubble,
                _ => false,
            };
            if take {
                out.push(c);
            }
        }
        out
    }

    /// `boss_of`: the section's "bosses" entry for a squad.
    fn boss_of(&self, slot: &SlotKey) -> Option<(String, Map<String, Value>)> {
        let sd = self.sh.sandbox.as_ref()?;
        let sec = scenario_section(&sd.doc, &self.sh.scenario);
        let bosses = sec.get("bosses")?.as_object()?;
        bosses.iter().find_map(|(text, info)| {
            (slot_key(&Value::String(text.clone())) == Some(*slot))
                .then(|| (text.clone(), info.as_object().cloned().unwrap_or_default()))
        })
    }

    /// `boss_actor_end.first`: once per (purpose, actor) within DEDUP_MS.
    fn first(&mut self, purpose: &'static str, actor: SlotKey, now: Millis) -> bool {
        match self.seen.get(&(purpose, actor)) {
            Some(t) if now.saturating_sub(*t) < DEDUP_MS => false,
            _ => {
                self.seen.insert((purpose, actor), now);
                true
            }
        }
    }

    /// `boss_actor_end.actor_death` + `holds` + `first`: a mapped actor's death flag (+0x30 0 -> 1) that ends its boss,
    /// reported by the console that holds its bubble. -> (actor, squad)
    fn actor_hit(&mut self, ch: &SenseChange, api: &InstanceApi<'_>) -> Option<(SlotKey, SlotKey)> {
        let squad = self.cfg.squad_of(&ch.key)?;
        let flag = |f: &crate::bus::Flat| f.get(&0x30).is_some_and(|v| *v as i64 != 0);
        if !flag(&ch.after) || flag(&ch.before) {
            return None;
        }
        let acts = self.cfg.actor_map.get(&squad)?.clone();
        if acts.len() > 1 {
            let dead = self.dead.entry(squad).or_default();
            dead.insert(ch.key);
            if !acts.iter().all(|a| dead.contains(a)) {
                return None;
            }
        }
        let view = api.view();
        let bubble = ch.bubble.unwrap_or(64);
        let holder = view.holder(bubble);
        let mine = view.member(ch.link).map(|m| m.identity.machine);
        if holder.is_some() && holder != mine {
            return None;
        }
        if !self.first("cosmo_boss", ch.key, api.now()) {
            return None;
        }
        Some((ch.key, squad))
    }

    /// `_script_event` squad_wiped / an actor-form boss's death flag (boss_events).
    fn boss_event(
        &mut self,
        link: LinkId,
        slot: SlotKey,
        bubble: Option<u8>,
        actor: Option<SlotKey>,
        api: &mut InstanceApi<'_>,
    ) {
        let Some((text, info)) = self.boss_of(&slot) else {
            return;
        };
        let field = |k: &str| info.get(k).cloned().unwrap_or(Value::Null);
        let txt = |v: Value| match v {
            Value::String(s) => s,
            Value::Null => String::new(),
            other => other.to_string(),
        };
        if actor.is_none() && self.cfg.actor_map.contains_key(&slot) {
            api.log(
                LogNote::new("cosmo_boss")
                    .s("boss", txt(field("id")))
                    .s("slot", text)
                    .s("area", txt(field("area")))
                    .b("killed", false)
                    .s("hint", "SP7: an actor-form boss ends on its actor's death flag (Sense +0x30), not on its squad's 0 alive"),
            );
            return;
        }
        let now = api.now();
        let child = SlotKey {
            bundle: slot.bundle,
            kind: 2,
            index: slot.index.wrapping_add(1),
        };
        let mut death = self
            .last_death
            .filter(|(t, _, s)| {
                now.saturating_sub(*t) < LAST_DEATH_MS && (*s == slot || *s == child)
            })
            .map(|(_, d, _)| d);
        let attributed = death.is_some();
        if death.is_none() && actor.is_some() {
            death = Some(Claimed {
                character: None,
                nonce: None,
            });
        }
        let Some(death) = death else {
            api.log(
                LogNote::new("cosmo_boss")
                    .s("boss", txt(field("id")))
                    .s("slot", text)
                    .s("area", txt(field("area")))
                    .b("killed", false)
                    .s("hint", "X649: the boss squad shows 0 alive but no unit death of it was claimed: not a kill"),
            );
            return;
        };
        let Some(cid) = death
            .character
            .or_else(|| Self::character(&api.view(), link))
        else {
            return;
        };
        let cids = self.share_cids(&api.view(), cid, true);
        for each in &cids {
            api.publish(custom_event(
                "boss_kill",
                json!({"character_id": each, "boss": field("id"), "area": field("area"), "scenario": self.base}),
            ));
        }
        let mut n = LogNote::new("cosmo_boss")
            .s("boss", txt(field("id")))
            .s("name", txt(field("name")))
            .s("slot", text)
            .s("area", txt(field("area")))
            .i("character_id", cid)
            .b("attributed", attributed)
            .s("table", txt(field("table")));
        if cids.len() > 1 {
            n = n.l("shared_with", cids[1..].to_vec());
        }
        if let Some(a) = actor {
            n = n.s("actor", key_text(&a));
        }
        api.log(n.s("hint", "P3: the boss squad is wiped (boss_kill emitted); its own loot table rolled on the kill and the next respawn is the section's squad_respawn"));
        if actor.is_some() && self.sh.settings.loot_enabled {
            let share = loot_share(&self.sh, &api.view(), cid, bubble, None);
            crate::bus::post_loot(
                api,
                LootEvent {
                    character_id: cid,
                    source: LootSource::SquadKill {
                        slot: Some(SlotKey {
                            bundle: slot.bundle,
                            kind: 1,
                            index: slot.index,
                        }),
                        count: 1,
                        alive: Some(0),
                        was: Some(1),
                        unclaimed: false,
                        victim_label: None,
                        bubble: bubble.map(i64::from),
                        scenario: Some(api.view().scenario().name.clone()),
                    },
                    nonce: death.nonce,
                    share,
                },
            );
        }
    }

    /// EC9 `public_beat` for every member the SP4 beat scope names.
    fn public_beat(&mut self, beat: &BeatFired, api: &mut InstanceApi<'_>) {
        let name = beat.name.rsplit(':').next().unwrap_or(&beat.name);
        let public = PUBLIC_BEATS
            .iter()
            .find(|(b, _)| *b == name)
            .map(|(_, id)| *id);
        if public.is_none() && !PATROL_BEATS.contains(&name) {
            return;
        }
        if !is_cosmodrome(&self.base) {
            return;
        }
        let Some(cid) = beat.source.and_then(|l| Self::character(&api.view(), l)) else {
            return;
        };
        for each in self.share_cids(&api.view(), cid, false) {
            let ev = match public {
                Some(id) => custom_event(
                    "public_event",
                    json!({"character_ids": [each], "id": id, "scenario": self.base, "bubble": null, "result": "complete",
                           "tier": null, "area": "patrol", "beat": name}),
                ),
                None => custom_event(
                    "activity_complete",
                    json!({"character_id": each, "activity": "patrol", "scenario": self.base, "beat": name}),
                ),
            };
            api.publish(ev);
        }
    }

    /// `gold_chest`: the chest's key and week go to the WorldServer, which keeps the per-character weekly lock in the
    /// character's items state and rolls `cosmo_gold_chest` (the Python did both from the host link).
    fn gold_chest(&mut self, link: LinkId, ints: &[u16], data: &[u8], api: &mut InstanceApi<'_>) {
        if !is_cosmodrome(&self.base) {
            return;
        }
        let Some(cid) = Self::character(&api.view(), link) else {
            return;
        };
        let h = chest_hash(data);
        let key = match h {
            Some(h) => format!("{}:{h:08X}", self.base),
            None => format!(
                "{}:ints-{}",
                self.base,
                ints.iter()
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join("-")
            ),
        };
        let week = weekly_reset(api.view().wall_ms().div_euclid(1000));
        api.publish(custom_event(
            "cosmo_gold_chest",
            json!({"character_id": cid, "chest": key, "week": week, "table": GOLD_TABLE, "beat": "cosmo_gold_chest",
                   "scenario": self.base, "hash": h.map(|h| format!("{h:08X}")), "ints": ints}),
        ));
        api.log(
            LogNote::new("cosmo_gold_chest")
                .s("what", "requested")
                .s("chest", key)
                .i("character_id", cid)
                .i("week", week)
                .l("ints", ints.iter().map(|i| *i as i64).collect())
                .s(
                    "hint",
                    "PT1 A2: the WorldServer pays the table once per chest per character per week",
                ),
        );
    }
}

impl Feature for CosmoRoam {
    fn name(&self) -> &'static str {
        "cosmo_roam"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        let bosses = self.cfg.has("boss_events");
        match ev {
            InstanceEvent::Custom { topic, .. } if bosses && topic == SQUAD_KILL => {
                if let Some((_, k)) = ev.payload::<SquadKill>() {
                    if let Some(d) = k.death {
                        self.last_death = Some((api.now(), d, k.slot));
                    }
                }
            }
            InstanceEvent::Custom { topic, .. } if bosses && topic == SQUAD_WIPED => {
                if let Some((_, k)) = ev.payload::<SquadKill>() {
                    let k = k.clone();
                    self.boss_event(k.link, k.slot, k.bubble, None, api);
                }
            }
            InstanceEvent::Custom { topic, .. } if bosses && topic == SENSE => {
                if let Some((_, ch)) = ev.payload::<SenseChange>() {
                    let ch = ch.clone();
                    if let Some((actor, squad)) = self.actor_hit(&ch, api) {
                        self.boss_event(ch.link, squad, ch.bubble, Some(actor), api);
                    }
                }
            }
            InstanceEvent::Custom { topic, .. } if bosses && topic == BEAT => {
                if let Some((_, b)) = ev.payload::<BeatFired>() {
                    let b = b.clone();
                    self.public_beat(&b, api);
                }
            }
            InstanceEvent::Incident { link, incident } if self.cfg.has("gold_chests") => {
                for rec in &incident.records {
                    if rec.contains(&GOLD_INCIDENT) {
                        self.gold_chest(*link, rec, &incident.data, api);
                    }
                }
            }
            _ => {}
        }
    }
}
