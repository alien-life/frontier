//! EC7a income (XeniaDestiny/server/handlers/econ_income_x360.py, design/economy/income.json): world events (X3's WorldEvent::Custom
//! "boss_kill", "public_event", "activity_complete", ...) post the matching live rows' loot tables to the event's character
//! (beat "econ_income:<row>"); a row's weekly limit (Tuesday 17:00 UTC), a cooldown; after any grant the D12 rank engrams and the
//! REL1-C faction pledge mirror. The grant half is in Session::loot_grant_with.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value as Json};

use crate::config::int_of;

pub const BEAT: &str = "econ_income:";
pub const RANK_BEAT: &str = "econ_rank:";

#[derive(Debug, Clone)]
pub struct Income {
    pub doc: Json,
    pub rows_by_id: BTreeMap<String, Json>,
    /// event name -> live rows
    pub live: BTreeMap<String, Vec<Json>>,
    pub disabled: BTreeSet<String>,
    /// reputation progression -> (steps, repeat_last, display)
    pub reps: BTreeMap<i64, (Vec<i64>, bool, String)>,
}

const MATCH_KEYS: [&str; 16] = [
    "result",
    "mode",
    "scenario",
    "scenario_prefix",
    "boss",
    "boss_not",
    "boss_prefix",
    "boss_not_prefix",
    "area",
    "tier",
    "zone",
    "activity",
    "class",
    "custom",
    "encounter",
    "min_items",
];

impl Income {
    /// econ_income install: income.json (xdr_econ_income {"file", "disable"}).
    pub fn load(
        settings: &Map<String, Json>,
        xd: &std::path::Path,
    ) -> Option<Result<Income, String>> {
        let cfg = settings
            .get("xdr_econ_income")
            .filter(|v| crate::config::truthy(v))?;
        let path = match cfg.get("file").and_then(Json::as_str) {
            Some(f) => xd.join(f),
            None => xd.join("design/economy/income.json"),
        };
        let doc: Json = match std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
        {
            Ok(d) => d,
            Err(e) => return Some(Err(format!("income {}: {e}", path.display()))),
        };
        let disabled = cfg
            .get("disable")
            .and_then(Json::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let mut reps = BTreeMap::new();
        for (k, v) in doc
            .get("progressions")
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default()
        {
            if let Ok(p) = k.parse::<i64>() {
                reps.insert(
                    p,
                    (
                        crate::nodes::int_list(v.get("steps")),
                        v.get("repeat_last").is_some_and(crate::config::truthy),
                        v.get("display")
                            .and_then(Json::as_str)
                            .unwrap_or("")
                            .to_string(),
                    ),
                );
            }
        }
        let (mut rows_by_id, mut live) = (BTreeMap::new(), BTreeMap::<String, Vec<Json>>::new());
        for row in doc
            .get("rows")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default()
        {
            if row
                .get("match")
                .and_then(Json::as_object)
                .is_some_and(|m| m.keys().any(|k| !MATCH_KEYS.contains(&k.as_str())))
            {
                continue;
            }
            let id = row
                .get("id")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();
            rows_by_id.insert(id, row.clone());
            if row.get("status").and_then(Json::as_str) == Some("live") {
                live.entry(
                    row.get("event")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_string(),
                )
                .or_default()
                .push(row);
            }
        }
        Some(Ok(Income {
            doc,
            rows_by_id,
            live,
            disabled,
            reps,
        }))
    }

    pub fn row_for_beat(&self, beat: &str) -> Option<&Json> {
        self.rows_by_id.get(beat.strip_prefix(BEAT)?)
    }
}

fn base(scenario: Option<&Json>) -> String {
    let s = scenario.and_then(Json::as_str).unwrap_or("");
    s.split('@')
        .next()
        .unwrap_or("")
        .split('#')
        .next()
        .unwrap_or("")
        .to_string()
}

fn is_cosmodrome(b: &str) -> bool {
    !b.is_empty()
        && (b == "cosmo_patrols_1" || b.starts_with("act_cosmo_") || b.starts_with("cosmo_portal_"))
}

/// econ_income match_row.
pub fn match_row(row: &Json, ev: &Json) -> bool {
    let b = base(ev.get("scenario"));
    let boss = ev
        .get("boss")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string();
    let get = |k: &str| ev.get(k).cloned().unwrap_or(Json::Null);
    for (key, want) in row
        .get("match")
        .and_then(Json::as_object)
        .cloned()
        .unwrap_or_default()
    {
        let w = want
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| want.to_string());
        let ok = match key.as_str() {
            "result" | "mode" | "boss" | "area" | "activity" | "class" | "encounter" => {
                get(&key) == want
            }
            "scenario" => {
                if w == "cosmodrome" {
                    is_cosmodrome(&b)
                } else {
                    b.starts_with(&w)
                }
            }
            "scenario_prefix" => b.starts_with(&w),
            "boss_not" => get("boss") != want,
            "boss_prefix" => boss.starts_with(&w),
            "boss_not_prefix" => !boss.starts_with(&w),
            "tier" => {
                ev.get("tier")
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .to_lowercase()
                    == w
            }
            "zone" => !get("zone").is_null() == crate::config::truthy(&want),
            "custom" => crate::config::truthy(&get("custom")) == crate::config::truthy(&want),
            "min_items" => {
                ev.get("items")
                    .and_then(Json::as_array)
                    .map_or(0, |a| a.len()) as i64
                    >= int_of(&want).unwrap_or(0)
            }
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// econ_income _owner: character_id, else the first of character_ids.
pub fn owner(ev: &Json) -> Option<i64> {
    ev.get("character_id").and_then(Json::as_i64).or_else(|| {
        ev.get("character_ids")?
            .as_array()?
            .iter()
            .find_map(Json::as_i64)
    })
}

/// econ_income rule_table.
fn rule_table(inc: &Income, row: &Json, ev: &Json) -> Option<String> {
    if row.get("rule").and_then(Json::as_str) == Some("bounty_reputation") {
        let spec = inc
            .doc
            .get("bounty_reputation")?
            .get(ev.get("reputation_id")?.to_string())?;
        let prog = spec.get("progression").and_then(int_of)?;
        let v = ev.get("reputation_value").and_then(int_of)?;
        return Some(format!("econ_bnt_rep_{prog}_{v}"));
    }
    row.get("table").and_then(Json::as_str).map(str::to_string)
}

/// econ_income _on_event: the tables a world event posts (with their beats), cooldowns applied. -> (owner, [(table, beat)])
pub fn on_event(
    inc: &Income,
    topic: &str,
    ev: &Json,
    now: f64,
    cooldown: &std::sync::Mutex<std::collections::HashMap<(String, i64), f64>>,
) -> Option<(i64, Vec<(String, String)>)> {
    let rows: Vec<&Json> = inc
        .live
        .get(topic)?
        .iter()
        .filter(|r| {
            !inc.disabled
                .contains(r.get("id").and_then(Json::as_str).unwrap_or(""))
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    let who = owner(ev)?;
    let mut out = Vec::new();
    for row in rows {
        if !match_row(row, ev) {
            continue;
        }
        let Some(table) = rule_table(inc, row, ev) else {
            continue;
        };
        let id = row
            .get("id")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        if let Some(cd) = row
            .get("cooldown_s")
            .and_then(Json::as_f64)
            .filter(|c| *c > 0.0)
        {
            let mut m = cooldown.lock().unwrap_or_else(|p| p.into_inner());
            let key = (id.clone(), who);
            if m.get(&key).is_some_and(|last| now - last < cd) {
                continue;
            }
            m.insert(key, now);
        }
        out.push((table, format!("{BEAT}{id}")));
    }
    Some((who, out))
}

/// econ_income week_reset: the last Tuesday 17:00 UTC at or before `now`.
pub fn week_reset(now: f64) -> i64 {
    let t = now.floor() as i64;
    let day = t.div_euclid(86_400);
    let weekday = (day + 3).rem_euclid(7); // 1970-01-01 was a Thursday: Monday = 0
    let back = (weekday - 1).rem_euclid(7);
    let reset = (day - back) * 86_400 + 17 * 3_600;
    if reset > t {
        reset - 7 * 86_400
    } else {
        reset
    }
}

/// econ_income _weekly -> (allowed, week, used).
pub fn weekly(c: &Map<String, Json>, row: &Json, now: f64) -> (bool, Option<i64>, i64) {
    let Some(lim) = row.get("limit").filter(|l| crate::config::truthy(l)) else {
        return (true, None, 0);
    };
    let week = week_reset(now);
    let id = row.get("id").and_then(Json::as_str).unwrap_or("");
    let rec = crate::items::state(c)
        .and_then(|s| s.get("econ_income"))
        .and_then(|e| e.get(id))
        .cloned()
        .unwrap_or(Json::Null);
    let used = if rec.get("week").and_then(int_of) == Some(week) {
        rec.get("n").and_then(int_of).unwrap_or(0)
    } else {
        0
    };
    (
        used < lim.get("max").and_then(int_of).unwrap_or(1),
        Some(week),
        used,
    )
}

/// The weekly record after a grant.
pub fn record_grant(c: &mut Map<String, Json>, row: &Json, week: Option<i64>, used: i64) {
    if !row.get("limit").is_some_and(crate::config::truthy) {
        return;
    }
    let id = row
        .get("id")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(s) = crate::items::state_mut(c, true) {
        let e = s.entry("econ_income").or_insert_with(|| json!({}));
        e[id.as_str()] = json!({"week": week, "n": used + 1});
    }
}

/// econ_income _reps: the reputation values of the tracked progressions.
pub fn reps(inc: &Income, c: &Map<String, Json>) -> BTreeMap<i64, i64> {
    let have: BTreeMap<i64, i64> = crate::items::state(c)
        .map(crate::items::progressions)
        .unwrap_or_default()
        .into_iter()
        .collect();
    inc.reps
        .keys()
        .map(|p| (*p, *have.get(p).unwrap_or(&0)))
        .collect()
}

/// econ_income _ranks: the steps crossed since `before` -> [(table, beat, progression, rank)] of the rank grants.
pub fn ranks(
    inc: &Income,
    before: &BTreeMap<i64, i64>,
    after: &BTreeMap<i64, i64>,
) -> Vec<(String, String, i64, i64)> {
    let table = inc
        .doc
        .get("rank")
        .and_then(|r| r.get("table"))
        .and_then(Json::as_str)
        .unwrap_or("econ_rank_legendary")
        .to_string();
    let mut out = Vec::new();
    for (p, (steps, rep, _d)) in &inc.reps {
        let lo = crate::gear::level_for_xp(steps, *rep, *before.get(p).unwrap_or(&0));
        let hi = crate::gear::level_for_xp(steps, *rep, *after.get(p).unwrap_or(&0));
        for rank in lo + 1..=hi {
            out.push((table.clone(), format!("{RANK_BEAT}{p}:{rank}"), *p, rank));
        }
    }
    out
}

/// econ_income _ranks' notice for one rank: (nid, title = rank.notice.title with {display} / {rank}, sub, ttl_s).
pub fn rank_notice(inc: &Income, prog: i64, rank: i64) -> (String, String, String, f64) {
    let n = inc.doc.get("rank").and_then(|r| r.get("notice"));
    let s = |k: &str, d: &str| {
        n.and_then(|n| n.get(k))
            .and_then(Json::as_str)
            .unwrap_or(d)
            .to_string()
    };
    let display = inc.reps.get(&prog).map(|r| r.2.clone()).unwrap_or_default();
    let title = s("title", "{display} RANK {rank}")
        .replace("{display}", &display)
        .replace("{rank}", &rank.to_string());
    let ttl = n
        .and_then(|n| n.get("ttl_s"))
        .and_then(Json::as_f64)
        .unwrap_or(10.0);
    (s("nid", "econ_rank"), title, s("sub", ""), ttl)
}

/// econ_income _pledged: (faction progression, worn index) of a live pledge.
pub fn pledged(inc: &Income, c: &Map<String, Json>) -> Option<(i64, i64)> {
    let pl = inc.doc.get("pledge")?;
    if pl.get("status").and_then(Json::as_str) != Some("live")
        || inc
            .disabled
            .contains(pl.get("id").and_then(Json::as_str).unwrap_or("d11.pledge"))
    {
        return None;
    }
    let slot = pl.get("slot").and_then(int_of).unwrap_or(5);
    let s = crate::items::state(c)?;
    let iid = crate::items::equipped(s).get(&slot).copied()?;
    let index = crate::nodes::index_of_iid(s, iid);
    let fac = pl.get("items")?.get(index.to_string()).and_then(int_of)?;
    Some((fac, index))
}

/// The pledge's gain: the Vanguard / Crucible gains of the grant.
pub fn pledge_gain(inc: &Income, before: &BTreeMap<i64, i64>, after: &BTreeMap<i64, i64>) -> i64 {
    let from = crate::nodes::int_list(inc.doc.get("pledge").and_then(|p| p.get("from")));
    from.iter()
        .map(|p| after.get(p).unwrap_or(&0) - before.get(p).unwrap_or(&0))
        .filter(|g| *g > 0)
        .sum()
}

#[cfg(test)]
mod tests {
    #[test]
    fn week_reset_is_tuesday_1700() {
        // 2026-10-28 05:00 UTC (Wednesday) -> 2026-10-27 17:00 UTC
        assert_eq!(super::week_reset(1_793_163_600.0), 1_793_120_400);
        // exactly at the reset
        assert_eq!(super::week_reset(1_793_120_400.0), 1_793_120_400);
    }
}
