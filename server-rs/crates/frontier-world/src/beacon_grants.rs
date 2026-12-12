//! instance_beacon_x360's fresh-character unlocks (XeniaDestiny/server/handlers/instance_beacon_x360.py `_install_grants`, GRANT_CHARACTER /
//! GRANT_ACCOUNT_B; X6b, NOTES_X6B X6B-4): the beacon instance rows need character flags 39 (dome C's visibility) and 41 (the Last
//! Array's) and account B 12 (Crota's unlock: the shared strike / raid / Crucible set, n271), at state 2. Added to the flags the server
//! sends (each the higher of the flag's own state and 2), nothing stored. The Python wrapped `Engine._character_unlocks` /
//! `_account_flags` outermost (instance_beacon sits in xdr_handlers, after m4_earth's wrapper), so the grant is applied last.

use std::collections::BTreeMap;

use serde_json::{Map, Value as Json};

pub const GRANT_CHARACTER: [(i64, i64); 2] = [(39, 2), (41, 2)];
pub const GRANT_ACCOUNT_B: [(i64, i64); 1] = [(12, 2)];

/// The grant is on: instance_beacon_x360 installed (listed in xdr_handlers / xdr_handlers_early when a list is set, `xdr_instance_beacon`
/// an object) and its `grant_flags` truthy (default true).
pub fn enabled(settings: &Map<String, Json>) -> bool {
    let Some(cfg) = settings
        .get("xdr_instance_beacon")
        .and_then(Json::as_object)
    else {
        return false;
    };
    let lists: Vec<&Vec<Json>> = ["xdr_handlers_early", "xdr_handlers"]
        .iter()
        .filter_map(|k| settings.get(*k).and_then(Json::as_array))
        .collect();
    let listed = lists.is_empty()
        || lists.iter().any(|l| {
            l.iter()
                .filter_map(Json::as_str)
                .any(|h| h.rsplit('/').next() == Some("instance_beacon_x360.py"))
        });
    listed && cfg.get("grant_flags").is_none_or(crate::config::truthy)
}

/// `flags[pos] = max(int(flags.get(pos, 0)), state)` for each granted flag.
pub fn grant(flags: &mut BTreeMap<i64, i64>, grants: &[(i64, i64)]) {
    for (pos, state) in grants {
        let e = flags.entry(*pos).or_insert(0);
        *e = (*e).max(*state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn m(v: Json) -> Map<String, Json> {
        v.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn on_with_the_beacon_layer() {
        assert!(enabled(&m(
            json!({"xdr_instance_beacon": {"grant_flags": true}})
        )));
        assert!(enabled(&m(json!({"xdr_instance_beacon": {}}))));
        assert!(!enabled(&m(
            json!({"xdr_instance_beacon": {"grant_flags": false}})
        )));
        assert!(!enabled(&m(json!({"xdr_instance_beacon": true}))));
        assert!(!enabled(&m(
            json!({"xdr_instance_beacon": {}, "xdr_handlers": ["wall_x360.py"]})
        )));
        let mut f = BTreeMap::from([(39, 0), (41, 3), (5, 1)]);
        grant(&mut f, &GRANT_CHARACTER);
        assert_eq!(f, BTreeMap::from([(5, 1), (39, 2), (41, 3)]));
    }
}
