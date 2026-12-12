//! moon_loot_x360's WorldServer half (XeniaDestiny/server/handlers/moon_loot_x360.py; X6b, NOTES_X6B X6B-2): the Moon's Spinmetal nodes,
//! loot chests, golden chests and yellow-bar kills - the ONLY Spinmetal source by the user's design.
//!
//! The Python ran in the activity host's process and wrote the character directly: `char_state` (items state "moon_loot": {day, nodes,
//! chests, opened, gold}), the limits, then `loot.post(char, {"source": "table", "table": t, "beat": beat})`. In Rust the split is
//! (X2 07:11Z, X5-11): the instance (frontier-features moon_loot.rs) applies the limits on its copy of the record and publishes
//! "moon_loot_pay" {character_id, kind, slot, tables, beat, state}; this side stores `state` as the character's "moon_loot" record and
//! posts each table as a loot event ([`pay_loot`], an arm of `econ::custom_event_loot`, rolled on the character's own world link). The
//! record goes to the instance as Command::Feature "moon_loot_state" [character_id, json] at every join ([`send_state`]); after a pay the
//! instance already holds the record it published, so nothing is re-sent.

use serde_json::{json, Map, Value as Json};

use crate::loot::LootIn;
use crate::session::{Cx, Session};

pub const PAY: &str = "moon_loot_pay";
pub const STATE_KEY: &str = "moon_loot";

/// moon_loot_x360 `install`: the handler listed (xdr_handlers / xdr_handlers_early, when a list is set) and `xdr_moon_loot` an object
/// with a truthy "enabled".
pub fn enabled(settings: &Map<String, Json>) -> bool {
    let on = settings
        .get("xdr_moon_loot")
        .and_then(Json::as_object)
        .and_then(|m| m.get("enabled"))
        .is_some_and(crate::config::truthy);
    let lists: Vec<&Vec<Json>> = ["xdr_handlers_early", "xdr_handlers"]
        .iter()
        .filter_map(|k| settings.get(*k).and_then(Json::as_array))
        .collect();
    let listed = lists.is_empty()
        || lists.iter().any(|l| {
            l.iter()
                .filter_map(Json::as_str)
                .any(|h| h.rsplit('/').next() == Some("moon_loot_x360.py"))
        });
    on && listed
}

/// One "moon_loot_pay": the record replaced by the instance's (when it sent one), then each table as a table event with the pay's
/// beat (pay_node / pay_chest / the golden branch of `incident` / on_kill's elite post). -> (character, loot events)
pub fn pay_loot(
    account: &mut Option<crate::model::Account>,
    f: &Json,
) -> Option<(i64, Vec<LootIn>)> {
    let cid = f.get("character_id").and_then(Json::as_i64)?;
    let beat = f
        .get("beat")
        .and_then(Json::as_str)
        .unwrap_or("moon_loot")
        .to_string();
    let tables: Vec<String> = f
        .get("tables")
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Json::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if let Some(st) = f.get("state").filter(|s| s.is_object()) {
        let acc = account.as_mut()?;
        let c = acc.character_mut(cid as u64)?;
        let s = crate::items::state_mut(c, true)?;
        s.insert(STATE_KEY.into(), st.clone());
    }
    let evs = tables
        .iter()
        .map(|t| LootIn::from_json(&json!({"source": "table", "table": t, "beat": beat.as_str()})))
        .collect();
    Some((cid, evs))
}

/// The character's record as the instance gets it: items state "moon_loot", {} when none yet.
pub fn record_of(session: &Session, cx: &Cx) -> Json {
    let Some(cid) = session.character else {
        return json!({});
    };
    cx.account
        .as_ref()
        .and_then(|a| a.character(cid))
        .and_then(crate::items::state)
        .and_then(|s| s.get(STATE_KEY))
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}))
}

/// At a join of this session's character (WorldEvent::MemberJoined): "moon_loot_state" [character_id, json] into its instance, so the
/// instance's limits start from the stored record (the Python's `char_state` read the character itself). Only with moon_loot on.
pub fn send_state(session: &Session, cx: &mut Cx) {
    if !cx.rules.opts.moon_loot {
        return;
    }
    let (Some(host), Some(cid)) = (session.live_host, session.character) else {
        return;
    };
    let Some(send) = cx.world.host_commands.get() else {
        return;
    };
    let record = record_of(session, cx);
    let ok = send(
        host,
        frontier_instance::Command::Feature {
            name: "moon_loot_state".into(),
            args: vec![cid.to_string(), record.to_string()],
        },
    );
    cx.log(
        "moon_loot_state",
        json!({"character_id": cid, "host_id": host, "delivered": ok}),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(v: Json) -> Map<String, Json> {
        v.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn enabled_follows_install() {
        // moon_loot_x360.install: an object with a truthy "enabled"; the handler listed when a list is set
        assert!(enabled(&m(json!({"xdr_moon_loot": {"enabled": true}}))));
        assert!(!enabled(&m(json!({"xdr_moon_loot": {"enabled": false}}))));
        assert!(!enabled(&m(json!({"xdr_moon_loot": true}))));
        assert!(!enabled(&m(json!({}))));
        assert!(enabled(&m(
            json!({"xdr_moon_loot": {"enabled": 1}, "xdr_handlers": ["/rpcs3/XeniaDestiny/server/handlers/moon_loot_x360.py"]})
        )));
        assert!(!enabled(&m(
            json!({"xdr_moon_loot": {"enabled": 1}, "xdr_handlers": ["other_x360.py"]})
        )));
    }

    #[test]
    fn a_pay_without_an_account_posts_nothing_it_cannot_store() {
        let f = json!({"character_id": 5, "kind": "node", "tables": ["moon_spinmetal_node"], "beat": "moon_loot_node",
                       "state": {"day": 1, "nodes": 1}});
        assert!(pay_loot(&mut None, &f).is_none());
        // no state (the instance never had one): the tables only
        let f = json!({"character_id": 5, "kind": "elite", "tables": ["moon_elite_spinmetal"], "beat": "moon_loot_elite",
                       "state": null});
        let (c, evs) = pay_loot(&mut None, &f).unwrap();
        assert_eq!((c, evs.len()), (5, 1));
    }
}
