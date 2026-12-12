//! wall_x360's WorldServer half (XeniaDestiny/server/handlers/wall_x360.py `complete` / `rewards_for`; X6b, NOTES_X6B X6B-3): THE WALL's
//! clear reward and its daily engram.
//!
//! The instance (frontier-features wall.rs, X5) publishes, once per instance and per member, "wall_complete" {character_id, account_id,
//! area, clear_table, daily_table, daily_hour, beat, reward_notice: {nid, title, sub_daily, sub, delay_s, ttl_s, cls} | null}. Here, on the
//! member's own player: `rewards_for` on the character's items state "wall" ({day, clears, last}): the clear table, plus the daily table
//! at the first clear since the daily reset; each posted as a loot event with the beat ([`complete_loot`], an arm of
//! `econ::custom_event_loot`), then the reward notice `delay_s` after the event (the Python's `_later(delay + 8.0, ...)`), its sub the
//! daily text when the daily table was paid ([`reward_notice`]).

use serde_json::{json, Map, Value as Json};

use crate::loot::LootIn;

pub const COMPLETE: &str = "wall_complete";
pub const STATE_KEY: &str = "wall";

/// wall_x360.daily_reset: the last `hour`:00 UTC at or before `now`.
pub fn daily_reset(now: f64, hour: i64) -> i64 {
    let day = 86_400i64;
    let t = now.floor() as i64;
    let mut r = t.div_euclid(day) * day + hour * 3600;
    if r > t {
        r -= day;
    }
    r
}

/// wall_x360.rewards_for on the record: -> (tables, daily, day). Records the clear (and the daily).
pub fn rewards_for(
    rec: &mut Map<String, Json>,
    now: f64,
    hour: i64,
    clear_table: &str,
    daily_table: &str,
) -> (Vec<String>, bool, i64) {
    let day = daily_reset(now, hour);
    let daily = rec.get("day").and_then(Json::as_i64) != Some(day);
    let mut tables = vec![clear_table.to_string()];
    if daily {
        tables.push(daily_table.to_string());
        rec.insert("day".into(), json!(day));
    }
    let clears = rec.get("clears").and_then(Json::as_i64).unwrap_or(0) + 1;
    rec.insert("clears".into(), json!(clears));
    rec.insert("last".into(), json!(now.floor() as i64));
    (tables, daily, day)
}

/// One "wall_complete": the character's record updated, its tables as loot events. -> (character, loot events, daily, day)
pub fn complete_loot(
    account: &mut Option<crate::model::Account>,
    f: &Json,
    now: f64,
) -> Option<(i64, Vec<LootIn>, bool, i64)> {
    let cid = f.get("character_id").and_then(Json::as_i64)?;
    let s = |k: &str, d: &str| f.get(k).and_then(Json::as_str).unwrap_or(d).to_string();
    let (clear, daily_t, beat) = (
        s("clear_table", "wall_clear"),
        s("daily_table", "wall_daily_engram"),
        s("beat", COMPLETE),
    );
    let hour = f.get("daily_hour").and_then(Json::as_i64).unwrap_or(17);
    let acc = account.as_mut()?;
    let c = acc.character_mut(cid as u64)?;
    let st = crate::items::state_mut(c, true)?;
    let rec = st
        .entry(STATE_KEY)
        .or_insert_with(|| json!({}))
        .as_object_mut()?;
    let (tables, daily, day) = rewards_for(rec, now, hour, &clear, &daily_t);
    let evs = tables
        .iter()
        .map(|t| LootIn::from_json(&json!({"source": "table", "table": t, "beat": beat.as_str()})))
        .collect();
    Some((cid, evs, daily, day))
}

/// The reward notice of one paid clear (None when the event carries none): (delay, the notice).
pub fn reward_notice(f: &Json, daily: bool) -> Option<(f64, frontier_instance::Notice)> {
    let n = f.get("reward_notice").filter(|n| n.is_object())?;
    let account_id = f.get("account_id").and_then(Json::as_i64)?;
    let s = |k: &str| n.get(k).and_then(Json::as_str).unwrap_or("").to_string();
    Some((
        n.get("delay_s")
            .and_then(Json::as_f64)
            .unwrap_or(12.0)
            .max(0.0),
        frontier_instance::Notice {
            account_id,
            nid: n
                .get("nid")
                .and_then(Json::as_str)
                .unwrap_or("mission_rewards")
                .to_string(),
            title: s("title"),
            sub: if daily { s("sub_daily") } else { s("sub") },
            countdown_s: None,
            ttl_s: n.get("ttl_s").and_then(Json::as_f64).unwrap_or(6.0),
            cls: n.get("cls").and_then(Json::as_str).map(str::to_string),
            cancel: false,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_daily_engram_once_per_reset() {
        // 2026-10-28 18:00 UTC: today's reset is 17:00
        let now = 1_793_210_400.0;
        assert_eq!(daily_reset(now, 17), 1_793_206_800);
        assert_eq!(daily_reset(1_793_206_799.0, 17), 1_793_206_800 - 86_400);
        let mut rec = Map::new();
        let (t, d, _) = rewards_for(&mut rec, now, 17, "wall_clear", "wall_daily");
        assert_eq!((t.len(), d), (2, true));
        let (t, d, _) = rewards_for(&mut rec, now + 60.0, 17, "wall_clear", "wall_daily");
        assert_eq!((t, d), (vec!["wall_clear".to_string()], false));
        assert_eq!(rec["clears"], json!(2));
        let (t, d, _) = rewards_for(&mut rec, now + 86_400.0, 17, "wall_clear", "wall_daily");
        assert_eq!((t.len(), d), (2, true));
    }

    #[test]
    fn the_notice_text_follows_the_daily() {
        let f = json!({"account_id": 7, "reward_notice": {"nid": "mission_rewards", "title": "T", "sub_daily": "D", "sub": "S",
                                                         "delay_s": 12.0, "ttl_s": 6.0, "cls": "reward"}});
        let (delay, n) = reward_notice(&f, true).unwrap();
        assert_eq!(
            (delay, n.sub.as_str(), n.cls.as_deref()),
            (12.0, "D", Some("reward"))
        );
        assert_eq!(reward_notice(&f, false).unwrap().1.sub, "S");
        assert!(reward_notice(&json!({"account_id": 7, "reward_notice": null}), true).is_none());
    }
}
