//! WALL-B the level 3 Wall instance (XeniaDestiny/server/handlers/wall_x360.py, setting `xdr_wall`; research/npe/PLAN_WALL.md 8 / 9).
//!
//! Row 126 (A Guardian Rises' own scenario) runs as the roam VARIANT "wall" only for a launch the patrol beacon `wall` started:
//!
//! * **mark / decide / variant** (the launch path, X1's frontier-host calls these): [`Marks::mark`] = instance_beacon's enter hook
//!   `mark` (pending per character, `pending_ttl_s`; WB-8 BOSS only when every entering console holds the overlay), [`Marks::decide`]
//!   = `decide` (a launch of `row` consumes its character's fresh mark once: the Wall, else the story), [`variant_of`] = the variant
//!   entry for `ah_activity_variants[row]` (`boss_variant` over `variant` for a boss mark), [`with_variant`] = the settings with it.
//! * **complete** (this feature, in a Wall instance = the variant's sandbox section): the chain's `complete_beat` (wall_boss_done)
//!   fired -> once per instance, per member: the world event "wall_complete" {character_id, account_id, tables: clear + daily table
//!   names, daily_hour, beat "wall_complete", reward notice words} (the WorldServer owns the character's daily record
//!   `items.state_of(char)["wall"]` and the loot post: [`rewards_for`] is that rule as a pure function), the INSTANCE COMPLETE notice
//!   `notice_delay_s` later (countdown `auto_leave_s`), and `notice_delay_s + auto_leave_s` later the world event "auto_leave"
//!   {account_id, area} for a member still in the instance (instance_x360's `_auto_leave_due`, X1).
//!
//! Log note `wall` (what = marked, decided, complete, notice, auto_leave).

use std::collections::BTreeMap;

use frontier_instance::{Feature, InstanceApi, InstanceEvent, LogNote, Notice, WorldEvent};
use serde_json::{json, Map, Value};

use crate::bus::{BeatFired, BEAT};
use crate::cosmo::custom_event;
use crate::json as js;

pub const COMPLETE_NID: &str = "slain";
pub const REWARD_NID: &str = "mission_rewards";
const T_NOTICE: u64 = 1;
const T_LEAVE: u64 = 2;

/// wall_x360.DEFAULTS
pub fn defaults() -> Map<String, Value> {
    json!({
        "area": "wall",
        "row": 126,
        "variant": {"scenario": "act_cosmo_m0_highway", "sandbox": "act_cosmo_m0_highway@wall", "start_bubble": 112, "start_zone": "EAEC2335",
                    "settings": {"ah_script_file": "/rpcs3/XeniaDestiny/server/scenarios_roam/chains/wall.json"}},
        "pending_ttl_s": 240.0,
        "overlay_consoles": [],
        "boss_variant": {"settings": {"ah_script_file": "/rpcs3/XeniaDestiny/server/scenarios_roam/chains/wall_boss.json",
                                      "ah_sensors_file": ["/rpcs3/XeniaDestiny/server/scenarios_roam/wall/overlay/sensors_b{bubble}.json",
                                                          "/rpcs3/XeniaDestiny/server/scenarios_earth/act_cosmo_m0_highway/sensors_b{bubble}.json"]}},
        "complete_beat": "wall_boss_done",
        "complete_title": "INSTANCE COMPLETE",
        "complete_sub": "RETURNING TO THE COSMODROME",
        "beacon_sub": "LEAVE AT THE BEACON",
        "auto_leave_s": 30.0,
        "notice_delay_s": 4.0,
        "clear_table": "wall_clear",
        "daily_table": "wall_daily_engram",
        "daily_hour": 17,
        "reward_notice": true,
        "reward_title": "THE WALL",
        "reward_sub_daily": "An engram (daily), Vanguard reputation and Glimmer",
        "reward_sub": "Vanguard reputation and Glimmer (the engram again after the daily reset)",
    })
    .as_object()
    .cloned()
    .unwrap_or_default()
}

/// `config_of(settings)`: DEFAULTS with `xdr_wall` over them (variant / boss_variant merged one level), None when absent or
/// `enabled: false`.
pub fn config_of(settings: &Map<String, Value>) -> Option<Map<String, Value>> {
    let raw = match settings.get("xdr_wall")? {
        Value::Bool(true) => Map::new(),
        Value::Object(o) => o.clone(),
        _ => return None,
    };
    if raw.get("enabled") == Some(&Value::Bool(false)) {
        return None;
    }
    let mut cfg = defaults();
    for (k, v) in raw {
        if k.starts_with('_') {
            continue;
        }
        if (k == "variant" || k == "boss_variant") && v.is_object() {
            if let (Some(Value::Object(base)), Value::Object(over)) = (cfg.get_mut(&k), v.clone()) {
                base.extend(over);
                continue;
            }
        }
        cfg.insert(k, v);
    }
    let row = cfg.get("row").and_then(js::int)?;
    cfg.insert("row".into(), json!(row));
    Some(cfg)
}

fn f(cfg: &Map<String, Value>, k: &str, d: f64) -> f64 {
    cfg.get(k).and_then(js::float).unwrap_or(d)
}

fn s<'a>(cfg: &'a Map<String, Value>, k: &str) -> &'a str {
    cfg.get(k).and_then(Value::as_str).unwrap_or("")
}

/// `holds_overlay(xuid, cfg)`: the console's XUID on `overlay_consoles`, or "*" there.
pub fn holds_overlay(xuid: Option<&str>, cfg: &Map<String, Value>) -> bool {
    let ok: Vec<String> = cfg
        .get("overlay_consoles")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|x| {
            x.as_str()
                .map(str::to_string)
                .unwrap_or_else(|| x.to_string())
                .trim()
                .to_uppercase()
        })
        .collect();
    ok.iter().any(|x| x == "*") || xuid.is_some_and(|x| ok.contains(&x.trim().to_uppercase()))
}

/// A pending mark (`_st()["pending"]` entry).
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub t: f64,
    pub character_id: i64,
    pub boss: bool,
}

/// The pending marks of one server (`_st()["pending"]`, keyed by character id). Times are seconds on the caller's clock.
#[derive(Clone, Debug, Default)]
pub struct Marks {
    pub pending: BTreeMap<i64, Mark>,
}

/// What `decide` said for a link.
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    /// the Wall (`xdr_area_variant` = area) or the story
    pub wall: bool,
    pub boss: bool,
    /// a mark was there but older than pending_ttl_s
    pub expired: bool,
}

impl Marks {
    /// `mark(area, members)`: (character id, the console's XUID) per entering member. -> (the number marked, boss) and the `wall`
    /// log line (what = marked).
    pub fn mark(
        &mut self,
        cfg: &Map<String, Value>,
        area: &str,
        members: &[(i64, Option<String>)],
        now: f64,
    ) -> (usize, bool, LogNote) {
        if area != s(cfg, "area") {
            return (0, false, LogNote::new("wall").s("what", "not_this_area"));
        }
        let boss = !members.is_empty()
            && members
                .iter()
                .all(|(_, x)| holds_overlay(x.as_deref(), cfg));
        let ttl = f(cfg, "pending_ttl_s", 240.0);
        self.pending.retain(|_, r| now - r.t <= ttl);
        for (cid, _) in members {
            self.pending.insert(
                *cid,
                Mark {
                    t: now,
                    character_id: *cid,
                    boss,
                },
            );
        }
        let n = LogNote::new("wall")
            .s("what", "marked")
            .s("area", area)
            .l("characters", members.iter().map(|m| m.0).collect())
            .i("row", cfg.get("row").and_then(js::int).unwrap_or(-1))
            .s("finale", if boss { "boss" } else { "wave" });
        (members.len(), boss, n)
    }

    /// `decide(engine)` for a link whose activity index and character are known (call once per link; the caller keeps the answer:
    /// `xdr_wall_decided`). None when the row is not the Wall's (undecided, as the Python returns False without deciding).
    pub fn decide(
        &mut self,
        cfg: &Map<String, Value>,
        activity_index: i64,
        character_id: i64,
        now: f64,
    ) -> Option<Decision> {
        if cfg.get("row").and_then(js::int) != Some(activity_index) {
            return None;
        }
        let rec = self.pending.remove(&character_id);
        let fresh = rec
            .as_ref()
            .is_some_and(|r| now - r.t <= f(cfg, "pending_ttl_s", 240.0));
        Some(Decision {
            wall: fresh,
            boss: fresh && rec.as_ref().is_some_and(|r| r.boss),
            expired: rec.is_some() && !fresh,
        })
    }
}

/// `variant_of(cfg, boss)`: the Wall's variant entry, `boss_variant` over it (its settings merged) for the boss.
pub fn variant_of(cfg: &Map<String, Value>, boss: bool) -> Map<String, Value> {
    let mut v = cfg
        .get("variant")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if boss {
        let mut b = cfg
            .get("boss_variant")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut st = v
            .get("settings")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(Value::Object(bs)) = b.remove("settings") {
            st.extend(bs);
        }
        v.extend(b);
        v.insert("settings".into(), Value::Object(st));
    }
    v
}

/// `with_variant(raw, cfg, boss)`: `ah_activity_variants` = the session's table (`base`, already read: scenarios._table) with
/// [row] = the Wall's variant.
pub fn with_variant(
    raw: &Map<String, Value>,
    base: &Map<String, Value>,
    cfg: &Map<String, Value>,
    boss: bool,
) -> Map<String, Value> {
    let mut merged = base.clone();
    let row = cfg.get("row").and_then(js::int).unwrap_or(-1);
    merged.insert(row.to_string(), Value::Object(variant_of(cfg, boss)));
    let mut out = raw.clone();
    out.insert("ah_activity_variants".into(), Value::Object(merged));
    out
}

/// `daily_reset(now, hour)`: the unix time of the last daily reset (hour:00 UTC) at or before `now`.
pub fn daily_reset(now: f64, hour: i64) -> i64 {
    let t = now.floor() as i64;
    let day = t.div_euclid(86400) * 86400;
    let r = day + hour * 3600;
    if r > t {
        r - 86400
    } else {
        r
    }
}

/// `rewards_for(char, now, cfg)` on the character's `wall` record ({"day", "clears", "last"}, updated): -> (tables, daily, day).
/// For the WorldServer (the record is the character's).
pub fn rewards_for(
    rec: &mut Map<String, Value>,
    now: f64,
    cfg: &Map<String, Value>,
) -> (Vec<String>, bool, i64) {
    let day = daily_reset(now, cfg.get("daily_hour").and_then(js::int).unwrap_or(17));
    let daily = rec.get("day").and_then(js::int) != Some(day);
    let mut tables = vec![s(cfg, "clear_table").to_string()];
    if daily {
        tables.push(s(cfg, "daily_table").to_string());
        rec.insert("day".into(), json!(day));
    }
    let clears = rec.get("clears").and_then(js::int).unwrap_or(0) + 1;
    rec.insert("clears".into(), json!(clears));
    rec.insert("last".into(), json!(now.floor() as i64));
    (tables, daily, day)
}

/// The Wall instance's completion (a Wall instance only: [`feature`]).
pub struct WallComplete {
    cfg: Map<String, Value>,
    done: bool,
    /// (account id, character id) paid at the completion
    paid: Vec<(i64, i64)>,
}

/// The feature when `xdr_wall` is on and this instance runs the Wall's section (`variant.sandbox`).
pub fn feature(settings: &Map<String, Value>, scenario: &str) -> Option<WallComplete> {
    let cfg = config_of(settings)?;
    let section = cfg
        .get("variant")
        .and_then(|v| v.get("sandbox"))
        .and_then(Value::as_str)?;
    (scenario == section).then(|| WallComplete {
        cfg,
        done: false,
        paid: Vec::new(),
    })
}

impl WallComplete {
    pub fn done(&self) -> bool {
        self.done
    }

    fn complete(&mut self, api: &mut InstanceApi<'_>) {
        if self.done {
            return;
        }
        self.done = true;
        let cfg = &self.cfg;
        let tables = [s(cfg, "clear_table"), s(cfg, "daily_table")];
        let mut paid = Vec::new();
        for m in api.view().members() {
            let id = m.identity;
            paid.push((id.account_id, id.character_id));
            api.publish(custom_event(
                "wall_complete",
                json!({"character_id": id.character_id, "account_id": id.account_id, "area": s(cfg, "area"),
                       "clear_table": tables[0], "daily_table": tables[1],
                       "daily_hour": cfg.get("daily_hour").and_then(js::int).unwrap_or(17), "beat": "wall_complete",
                       "reward_notice": js::truthy(cfg.get("reward_notice")).then(|| json!({
                           "nid": REWARD_NID, "title": s(cfg, "reward_title"), "sub_daily": s(cfg, "reward_sub_daily"),
                           "sub": s(cfg, "reward_sub"), "delay_s": f(cfg, "notice_delay_s", 4.0) + 8.0, "ttl_s": 6.0, "cls": "reward"}))}),
            ));
        }
        api.log(
            LogNote::new("wall")
                .s("what", "complete")
                .s("area", s(cfg, "area"))
                .l("members", paid.iter().map(|p| p.1).collect())
                .s("beat", s(cfg, "complete_beat")),
        );
        let delay = js::ms(f(cfg, "notice_delay_s", 4.0));
        let auto = f(cfg, "auto_leave_s", 0.0);
        api.schedule_in(T_NOTICE, delay);
        if auto > 0.0 {
            api.schedule_in(T_LEAVE, delay + js::ms(auto));
        }
        self.paid = paid;
    }

    fn notices(&mut self, api: &mut InstanceApi<'_>) {
        let auto = f(&self.cfg, "auto_leave_s", 0.0);
        let sub = if auto > 0.0 {
            s(&self.cfg, "complete_sub")
        } else {
            s(&self.cfg, "beacon_sub")
        };
        for (aid, _) in self.paid.clone() {
            api.publish(WorldEvent::notice(Notice {
                account_id: aid,
                nid: COMPLETE_NID.into(),
                title: s(&self.cfg, "complete_title").into(),
                sub: sub.into(),
                countdown_s: (auto > 0.0).then_some(auto),
                ttl_s: if auto > 0.0 { auto } else { 12.0 },
                cls: Some("world".into()),
                cancel: false,
            }));
            api.log(
                LogNote::new("wall")
                    .s("what", "notice")
                    .s("id", COMPLETE_NID)
                    .i("account_id", aid),
            );
        }
    }

    fn auto_leave(&mut self, api: &mut InstanceApi<'_>) {
        let area = s(&self.cfg, "area").to_string();
        for (aid, cid) in self.paid.clone() {
            if api.view().member_by_account(aid).is_none() {
                api.log(
                    LogNote::new("wall")
                        .s("what", "auto_leave")
                        .b("ok", false)
                        .b("skipped", true)
                        .i("character_id", cid)
                        .s("why", "the link is gone: the console left already"),
                );
                continue;
            }
            api.publish(custom_event(
                "auto_leave",
                json!({"account_id": aid, "character_id": cid, "area": area}),
            ));
            api.log(
                LogNote::new("wall")
                    .s("what", "auto_leave")
                    .b("asked", true)
                    .i("character_id", cid),
            );
        }
    }
}

impl Feature for WallComplete {
    fn name(&self) -> &'static str {
        "wall"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::Timer { key } if *key == T_NOTICE => self.notices(api),
            InstanceEvent::Timer { key } if *key == T_LEAVE => self.auto_leave(api),
            InstanceEvent::Custom { .. } => {
                if let Some((BEAT, b)) = ev.payload::<BeatFired>() {
                    if b.name == s(&self.cfg, "complete_beat") {
                        self.complete(api);
                    }
                }
            }
            _ => {}
        }
    }
}
