//! The WorldServer side of the Crucible (X6; NOTES_X6 X6-1). The instance side (pvp_match_x360's engine, fr5_crucible's slice,
//! fr5_fairplay's reward plan) is frontier-features' (NOTES_X3 X3-18 .. X3-23); it publishes world events, and the parts of the
//! Python that touched the WorldServer are here:
//!
//! - **rewards** (`fr5_fairplay_x360._post_rewards`): the instance publishes "crucible_reward" {character_id, result, mode, tier,
//!   tables, bonus, gear, table_dropped} per real player at the match end, each list in preference order; the WorldServer posts the
//!   FIRST name of each list its loot file has (`_reward_plan`'s `known` = `loot.config_for(raw).tables`) as a table event
//!   (`loot.post(cid, {"source": "table", "table": t, "beat": "xdr_match_end" | "_bonus" | "_gear"})`), in that order, and logs one
//!   "fr5_fair" `reward` line. [`reward_posts`] / [`reward_loot`].
//! - **stats** (`fr5_crucible_x360` `_install_stats` + `_loot_tick_wrapper`, FR5-I7): while a character's LIVE activity row is a
//!   normalised Crucible playlist (`stats_policy`), `items.character_stats` gets the fixed totals of `xdr_p8.stats.totals` and every
//!   weapon of `items.weapon_stats` the Attack (stat 10) `weapon_level`; gear-on playlists (the Iron Banner week, modes outside
//!   `modes`) keep the real numbers. A change of the policy forces a family-0 peer push ([`StatsCfg::tick`]). [`StatsCfg`].
//! - **pvp_kill / crucible_medal / crucible_match_end**: their WorldServer consumers are tower_x360's bridge (bounties, already in
//!   crate::bounties::BRIDGE_TOPICS), econ_income's rows (crate::econ::income) and the B4b "bounty_post" (service.rs); nothing
//!   else on the WorldServer reads them (grep of XeniaDestiny/server/handlers, 2026-10-28: zone_x360 = the Venus frontier, off on
//!   staging; crucible_notice / words = frontier-social). [`events_consumed`] names them for the notes / tests.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value as Json};

use crate::config::{int_of, truthy};
use crate::loot::LootIn;

/// The log names of the two Python modules.
pub const NOTE_FAIR: &str = "fr5_fair";
pub const NOTE_P8: &str = "p8";

/// The world events of the Crucible slice the WorldServer consumes (fr5_crucible's `events`, pvp_match's B4b).
pub fn events_consumed() -> &'static [&'static str] {
    &[
        "crucible_reward",
        "pvp_kill",
        "crucible_medal",
        "crucible_match_end",
        "bounty_post",
    ]
}

/// fr5_crucible / fairplay `hexid`
pub fn hexid(x: i64) -> String {
    format!("{:016x}", x as u64)
}

// ---- rewards (fr5_fairplay_x360 _post_rewards) ------------------------------------------------------------------------------

/// What one "crucible_reward" event posts.
#[derive(Clone, Debug, PartialEq)]
pub struct RewardPosts {
    pub character_id: i64,
    /// (table, beat) in post order: the result table, the bonus, the gear
    pub posts: Vec<(String, &'static str)>,
    /// the "reward" line's fields (character, result, table, tried, posted, bonus, gear)
    pub line: Map<String, Json>,
}

fn names(v: Option<&Json>) -> Vec<String> {
    v.and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Json::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// `_reward_plan`'s pick + `_post_rewards`: the event's lists -> the posts. `known(table)` = the loot file has that table.
/// None when the event names no character.
pub fn reward_posts(f: &Json, known: &dyn Fn(&str) -> bool) -> Option<RewardPosts> {
    let cid = f.get("character_id").and_then(int_of)?;
    let pick = |list: &[String]| list.iter().find(|n| known(n)).cloned();
    let tried = names(f.get("tables"));
    // table_dropped: the PF4 floor "none" (the instance's plan had no table for this player)
    let table = if f.get("table_dropped").is_some_and(truthy) {
        None
    } else {
        pick(&tried)
    };
    let bonus = pick(&names(f.get("bonus")));
    let gear = pick(&names(f.get("gear")));
    let mut posts = Vec::new();
    if let Some(t) = &table {
        posts.push((t.clone(), "xdr_match_end"));
    }
    if let Some(t) = &bonus {
        posts.push((t.clone(), "xdr_match_end_bonus"));
    }
    if let Some(t) = &gear {
        posts.push((t.clone(), "xdr_match_end_gear"));
    }
    let mut line = Map::new();
    line.insert("character".into(), json!(hexid(cid)));
    line.insert(
        "result".into(),
        f.get("result").cloned().unwrap_or(Json::Null),
    );
    line.insert("table".into(), json!(table));
    line.insert("tried".into(), json!(tried));
    line.insert("posted".into(), json!(table.is_some()));
    line.insert("bonus".into(), json!(bonus));
    line.insert("gear".into(), json!(gear));
    Some(RewardPosts {
        character_id: cid,
        posts,
        line,
    })
}

/// The loot events of one "crucible_reward" (what `crate::econ::custom_event_loot` returns for that topic): the posts as table
/// events for the character, rolled on its world link (worldserver `_loot_tick`). None when nothing is posted.
pub fn reward_loot(rules: &crate::rules::Rules, f: &Json) -> Option<(i64, Vec<LootIn>)> {
    let known = |t: &str| rules.loot.tables.contains_key(t);
    let p = reward_posts(f, &known)?;
    let evs: Vec<LootIn> = p
        .posts
        .iter()
        .map(|(t, beat)| {
            LootIn::from_json(&json!({"source": "table", "table": t, "beat": beat,
                                      "result": f.get("result"), "mode": f.get("mode")}))
        })
        .collect();
    (!evs.is_empty()).then_some((p.character_id, evs))
}

/// The "fr5_fair" reward line of [`reward_posts`] as a session note.
pub fn reward_note(p: &RewardPosts) -> crate::session::Note {
    let mut fields = p.line.clone();
    fields.insert("_event".into(), json!("reward"));
    fields.retain(|_, v| !v.is_null());
    crate::session::Note {
        name: NOTE_FAIR,
        fields,
    }
}

// ---- stats (fr5_crucible_x360 FR5-I7) ---------------------------------------------------------------------------------------

/// pvp_match_x360 MODE_ROWS (director rows -> the mode byte of their definition, research/pvp/out/pvp_rows.tsv). The same table as
/// frontier_features::pvp_engine (this crate does not depend on frontier-features); tests/crucible_world.rs checks every row 0..600
/// against the Python's `mode_of_row`.
#[rustfmt::skip]
const MODE_ROWS: &[(&str, &[i64])] = &[
    ("rumble", &[44, 45, 58, 63, 68, 73, 78, 83, 88, 93, 98, 103, 108, 292, 301, 306, 311, 386, 395, 400, 405, 410, 452, 464]),
    ("clash", &[46, 47, 59, 64, 69, 74, 79, 84, 89, 94, 99, 104, 109, 293, 302, 307, 312, 387, 396, 401, 406, 411]),
    ("control", &[9, 50, 51, 61, 66, 71, 76, 81, 86, 91, 96, 101, 106, 111, 295, 304, 309, 314, 389, 398, 403, 408, 413, 454, 455, 463]),
    ("salvage", &[54, 55, 62, 67, 72, 77, 82, 87, 92, 97, 102, 107, 112, 298, 305, 310, 315, 392, 399, 404, 409, 414]),
    ("skirmish", &[48, 49, 60, 65, 70, 75, 80, 85, 90, 95, 100, 105, 110, 113, 294, 303, 308, 313, 388, 397, 402, 407, 412]),
    ("control", &[7, 8, 465, 466]),
    ("trials", &[56, 57, 299, 300, 393, 394]),
    ("ironbanner", &[53, 297, 391]),
    ("combined_arms", &[52, 296, 390]),
];

/// pvp_match_x360 `mode_of_row`
pub fn mode_of_row(row: i64) -> Option<&'static str> {
    MODE_ROWS
        .iter()
        .find(|(_, rows)| rows.contains(&row))
        .map(|(m, _)| *m)
}

/// fr5_crucible NORMALISED_MODES
pub const NORMALISED_MODES: [&str; 6] = [
    "rumble",
    "clash",
    "skirmish",
    "control",
    "salvage",
    "combined_arms",
];
/// DEFAULT_STATS (Defense of a full set at item level 20, Intellect / Discipline / Strength)
pub const DEFAULT_STATS: [(i64, i64); 4] = [(1, 513), (5, 150), (6, 150), (7, 150)];
/// DEFAULT_WEAPON_LEVEL (the weapons' Attack, stat 10, at level 20)
pub const DEFAULT_WEAPON_LEVEL: i64 = 180;
pub const ATTACK_STAT: i64 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    Normalised,
    GearOn,
}

impl Policy {
    pub fn name(self) -> &'static str {
        match self {
            Policy::Normalised => "normalised",
            Policy::GearOn => "gear_on",
        }
    }
}

/// The Python's policy text (None -> null).
pub fn policy_json(p: Option<Policy>) -> Json {
    p.map_or(Json::Null, |p| json!(p.name()))
}

/// `xdr_p8.stats` (+ its `ironbanner`), present only while fr5_crucible_x360 would install the stat wrappers.
#[derive(Clone, Debug, PartialEq)]
pub struct StatsCfg {
    pub totals: BTreeMap<i64, i64>,
    pub weapon_level: i64,
    pub modes: Vec<String>,
    /// `xdr_p8.ironbanner` as set (a dict, `true`, ...); None when absent / falsy
    pub ironbanner: Option<Json>,
}

impl StatsCfg {
    /// fr5_crucible `install`: the handler listed (xdr_handlers), a Crucible overlay (xdr_pvp_overlay: a non-empty list, so its match
    /// module, which carries `mode_of_row`, is loaded) and `xdr_p8` a non-empty dict with a truthy "stats".
    pub fn from_settings(s: &Map<String, Json>) -> Option<StatsCfg> {
        let listed = ["xdr_handlers_early", "xdr_handlers"].iter().any(|k| {
            s.get(*k).and_then(Json::as_array).is_some_and(|a| {
                a.iter()
                    .filter_map(Json::as_str)
                    .any(|n| n.rsplit('/').next() == Some("fr5_crucible_x360.py"))
            })
        });
        let overlay = s
            .get("xdr_pvp_overlay")
            .and_then(Json::as_array)
            .is_some_and(|a| !a.is_empty());
        let p8 = s
            .get("xdr_p8")
            .and_then(Json::as_object)
            .filter(|o| !o.is_empty())?;
        let st = p8.get("stats").filter(|v| truthy(v))?;
        if !listed || !overlay {
            return None;
        }
        let obj = st.as_object();
        // `st.get("totals") or DEFAULT_STATS` / `int(st.get("weapon_level") or 180)` / `st.get("modes") or NORMALISED_MODES`
        let totals: BTreeMap<i64, i64> =
            match obj.and_then(|o| o.get("totals")).filter(|v| truthy(v)) {
                Some(Json::Object(m)) => m
                    .iter()
                    .filter_map(|(k, v)| Some((k.trim().parse::<i64>().ok()?, int_of(v)?)))
                    .collect(),
                _ => DEFAULT_STATS.into_iter().collect(),
            };
        let weapon_level = obj
            .and_then(|o| o.get("weapon_level"))
            .filter(|v| truthy(v))
            .and_then(int_of)
            .unwrap_or(DEFAULT_WEAPON_LEVEL);
        let modes = match obj.and_then(|o| o.get("modes")).filter(|v| truthy(v)) {
            Some(Json::Array(a)) => a
                .iter()
                .filter_map(Json::as_str)
                .map(str::to_string)
                .collect(),
            _ => NORMALISED_MODES.iter().map(|m| m.to_string()).collect(),
        };
        Some(StatsCfg {
            totals,
            weapon_level,
            modes,
            ironbanner: p8.get("ironbanner").filter(|v| truthy(v)).cloned(),
        })
    }

    /// `stats_policy(char_row, raw, now)`: None outside a Crucible row.
    pub fn policy(&self, row: Option<i64>, now: f64) -> Option<Policy> {
        let row = row?;
        let mode = mode_of_row(row)?;
        if let Some(ib) = &self.ironbanner {
            // `ironbanner_active(ib if isinstance(ib, dict) else {}, ...)`: a non-dict setting (true) reads as {} = never active
            if ironbanner_active(ib.as_object(), now, Some(row)) {
                return Some(Policy::GearOn);
            }
        }
        Some(if self.modes.iter().any(|m| m == mode) {
            Policy::Normalised
        } else {
            Policy::GearOn
        })
    }

    /// The `character_stats` wrapper: the fixed totals over the real ones while normalised. -> applied
    pub fn character_stats(
        &self,
        c: &Map<String, Json>,
        now: f64,
        out: &mut BTreeMap<i64, i64>,
    ) -> bool {
        if self.policy(live_row(c), now) != Some(Policy::Normalised) {
            return false;
        }
        out.extend(self.totals.iter().map(|(k, v)| (*k, *v)));
        true
    }

    /// The `weapon_stats` wrapper: every weapon's Attack = weapon_level while normalised (only when there are weapon stats).
    pub fn weapon_stats(
        &self,
        c: &Map<String, Json>,
        now: f64,
        out: &mut BTreeMap<i64, BTreeMap<i64, i64>>,
    ) -> bool {
        if out.is_empty() || self.policy(live_row(c), now) != Some(Policy::Normalised) {
            return false;
        }
        for stats in out.values_mut() {
            stats.insert(ATTACK_STAT, self.weapon_level);
        }
        true
    }

    /// `_loot_tick_wrapper`'s test: the policy of the character now against the one this connection last sent (`_p8_policy`, None at
    /// first). -> Some((before, now)) when it changed (`last` updated): the caller forces a family-0 peer push and logs [`stats_note`].
    pub fn tick(
        &self,
        c: &Map<String, Json>,
        now: f64,
        last: &mut Option<Policy>,
    ) -> Option<(Option<Policy>, Option<Policy>)> {
        let policy = self.policy(live_row(c), now);
        if policy == *last {
            return None;
        }
        let before = std::mem::replace(last, policy);
        Some((before, policy))
    }
}

/// The purpose text of the forced peer push.
pub fn stats_purpose(before: Option<Policy>, after: Option<Policy>) -> String {
    let n = |p: Option<Policy>| p.map_or("None", Policy::name);
    format!(
        "p8: the gear block for the Crucible activity ({} -> {})",
        n(before),
        n(after)
    )
}

/// The "p8" `stats` line (`_say(log, "stats", policy, before, character, pushed)`).
pub fn stats_note(
    before: Option<Policy>,
    after: Option<Policy>,
    character_id: u64,
    pushed: bool,
) -> crate::session::Note {
    let mut fields = Map::new();
    fields.insert("_event".into(), json!("stats"));
    fields.insert("policy".into(), policy_json(after));
    fields.insert("before".into(), policy_json(before));
    fields.insert("character".into(), json!(hexid(character_id as i64)));
    fields.insert("pushed".into(), json!(pushed));
    fields.retain(|_, v| !v.is_null());
    crate::session::Note {
        name: NOTE_P8,
        fields,
    }
}

/// `_live_activity_row`: the index of the character's activity record while it is live (an activity-host link of this server joined:
/// frontier-world writes the record at MemberJoined and marks it "closed" at MemberLeft), a non-negative integer. INFERRED
/// difference: the Python also required the record object to be one of this process's LIVE_ACTIVITY_RECORDS; a record left open by
/// a previous process (a crash mid-activity) reads as live here until the character's next join / leave.
pub fn live_row(c: &Map<String, Json>) -> Option<i64> {
    let a = c.get("activity")?.as_object()?;
    if a.get("closed").is_some_and(truthy) {
        return None;
    }
    match a.get("index")? {
        Json::Number(n) => n.as_i64().filter(|i| *i >= 0),
        _ => None,
    }
}

// ---- Iron Banner week (fr5_crucible week_number / ironbanner_active; the same rule as frontier_features::crucible) ----

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// "%Y-%m-%dT%H:%M:%SZ" -> unix seconds
pub fn parse_utc(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    if b.len() != 20 || b[4] != b'-' || b[10] != b'T' || b[19] != b'Z' {
        return None;
    }
    let n = |a: usize, z: usize| s.get(a..z)?.parse::<i64>().ok();
    let days = days_from_civil(n(0, 4)?, n(5, 7)?, n(8, 10)?);
    Some((days * 86_400 + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)?) as f64)
}

/// `week_number`
pub fn week_number(now: f64, epoch: &str) -> i64 {
    let e = parse_utc(epoch).unwrap_or(0.0);
    ((now - e) / (7.0 * 86_400.0)).floor() as i64
}

/// `ironbanner_active` (without `force_file`, a live-run test hook): an empty / absent config is never active; forced, or this
/// week's number mod `every` == `phase`; and `row` one of its playlists.
pub fn ironbanner_active(cfg: Option<&Map<String, Json>>, now: f64, row: Option<i64>) -> bool {
    let Some(cfg) = cfg.filter(|c| !c.is_empty()) else {
        return false;
    };
    let get = |k: &str| cfg.get(k);
    let every = get("every").and_then(int_of).unwrap_or(4);
    let phase = get("phase").and_then(int_of).unwrap_or(0);
    let epoch = get("epoch")
        .and_then(Json::as_str)
        .unwrap_or("2026-10-06T17:00:00Z");
    let on = get("force").is_some_and(truthy)
        || (every > 0 && week_number(now, epoch).rem_euclid(every) == phase);
    let rows: Vec<i64> = match get("playlists") {
        Some(Json::Array(a)) => a.iter().filter_map(int_of).collect(),
        _ => vec![46, 47],
    };
    on && row.is_none_or(|r| rows.contains(&r))
}
