//! The events' overlay waypoint (XeniaDestiny/server/handlers/cosmo_defend_x360.py `OVERLAY`, `_wrap_hub`, `overlay_send` and
//! `EngineEnv.waypoint` DS-10; moon_infiltrate_x360.py `EngineEnv.waypoint` through the same overlay): the instance features
//! (frontier-features defend_feature.rs for DEFEND / THE CHAIN / THE LOOT CAVE, infiltrate.rs for INFILTRATE) publish the world
//! event "notice_waypoint" {character_ids (the members in the bubble), owner (the event's waypoint id), spec (the marker, or null
//! = off), host_id}; this consumer puts the marker on each of those players' notice link that has the "markers" cap and takes it
//! from the players who left (spec present) or from all of them (spec null). Y10 (AUDIT_A1 #3): before this nothing consumed the
//! event, so no event showed a pointer.
//!
//! One marker of ours per console ("mine"); the beacons' own markers messages (frontier-host beacon) keep it: every "markers"
//! message through the hub gets ours appended (`_wrap_hub`, [`frontier_shell::NoticeHub::set_markers_wrap`]), and ours carries the
//! beacons' last items while they are fresh. The marked players are kept per (instance, owner): the Python's per-EngineEnv
//! `wp_players` (an event without host_id keys by owner alone).

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use frontier_actor::{EventBus, Recipient, Subscription};
use frontier_instance::WorldEvent;
use frontier_shell::log::Logger;
use serde_json::{json, Map, Value as J};

pub const TOPIC: &str = "notice_waypoint";

/// The hub as the overlay uses it (tests replace it).
pub trait MarkerHub: Send + Sync + 'static {
    fn caps(&self, player: &str) -> Vec<String>;
    fn send(&self, player: &str, msg: &J) -> usize;
}

impl MarkerHub for frontier_shell::NoticeHub {
    fn caps(&self, player: &str) -> Vec<String> {
        frontier_shell::NoticeHub::caps(self, player)
    }
    fn send(&self, player: &str, msg: &J) -> usize {
        frontier_shell::NoticeHub::send(self, player, msg)
    }
}

/// character id -> the player key of its notice link (the account's XUID)
pub type PlayerOf = Arc<dyn Fn(i64) -> Option<String> + Send + Sync>;

#[derive(Default)]
struct State {
    /// player -> our marker (with "_ttl")
    mine: HashMap<String, Map<String, J>>,
    /// player -> (when, the beacons' last items, their ttl_s)
    others: HashMap<String, (f64, Vec<J>, f64)>,
    /// (host_id, owner) -> the players marked
    marked: HashMap<(u64, String), BTreeSet<String>>,
}

pub struct Waypoints {
    hub: Arc<dyn MarkerHub>,
    player_of: PlayerOf,
    log: Option<Logger>,
    clock: Box<dyn Fn() -> f64 + Send + Sync>,
    st: Mutex<State>,
}

fn key(p: &str) -> String {
    p.trim().to_ascii_uppercase()
}

fn f64_of(v: Option<&J>, d: f64) -> f64 {
    v.and_then(J::as_f64).unwrap_or(d)
}

impl Waypoints {
    pub fn new(
        hub: Arc<dyn MarkerHub>,
        player_of: PlayerOf,
        log: Option<Logger>,
    ) -> Arc<Waypoints> {
        let t0 = Instant::now();
        Self::with_clock(
            hub,
            player_of,
            log,
            Box::new(move || t0.elapsed().as_secs_f64()),
        )
    }

    pub fn with_clock(
        hub: Arc<dyn MarkerHub>,
        player_of: PlayerOf,
        log: Option<Logger>,
        clock: Box<dyn Fn() -> f64 + Send + Sync>,
    ) -> Arc<Waypoints> {
        Arc::new(Waypoints {
            hub,
            player_of,
            log,
            clock,
            st: Mutex::new(State::default()),
        })
    }

    fn line(&self, fields: Vec<(&'static str, J)>) {
        if let Some(l) = &self.log {
            let mut f: frontier_shell::log::Fields = vec![("note".into(), json!("cosmo_defend"))];
            f.extend(fields.into_iter().map(|(k, v)| (k.into(), v)));
            l.write("handler", f);
        }
    }

    /// `_wrap_hub`'s send: a markers message of ours goes out as it is (without "_defend"); anyone else's (the beacons') is
    /// remembered as the player's "others" and gets our marker appended.
    pub fn wrap(&self, player: &str, msg: J) -> J {
        let J::Object(mut m) = msg else { return msg };
        if m.remove("_defend").is_some() {
            return J::Object(m);
        }
        let items: Vec<J> = m
            .get("items")
            .and_then(J::as_array)
            .map(|a| a.iter().filter(|i| i.is_object()).cloned().collect())
            .unwrap_or_default();
        let ttl = f64_of(m.get("ttl_s"), 0.0);
        let now = (self.clock)();
        let mine = {
            let mut st = self.st.lock().unwrap_or_else(|p| p.into_inner());
            st.others.insert(key(player), (now, items.clone(), ttl));
            st.mine.get(&key(player)).cloned()
        };
        if let Some(mine) = mine {
            let my_ttl = f64_of(mine.get("_ttl"), 3.0);
            let mut all = items;
            all.push(J::Object(
                mine.into_iter()
                    .filter(|(k, _)| !k.starts_with('_'))
                    .collect(),
            ));
            m.insert("items".into(), J::Array(all));
            m.insert("ttl_s".into(), json!(ttl.max(my_ttl)));
        }
        J::Object(m)
    }

    /// `overlay_send(player, spec, owner=)`: put (spec) or take (None) our marker on one console -> the message sent, or None (no
    /// "markers" cap, nothing to change, another event's marker with `owner`, a spec without its fields).
    pub fn overlay_send(&self, player: &str, spec: Option<&J>, owner: Option<&str>) -> Option<J> {
        if player.trim().is_empty() {
            return None;
        }
        let k = key(player);
        if !self.hub.caps(&k).iter().any(|c| c == "markers") {
            return None;
        }
        let now = (self.clock)();
        let (mine, others, o_ttl) = {
            let mut st = self.st.lock().unwrap_or_else(|p| p.into_inner());
            let had = st.mine.get(&k).cloned();
            let mine = match spec {
                None => {
                    if let (Some(o), Some(h)) = (owner, had.as_ref()) {
                        if h.get("id").and_then(J::as_str) != Some(o) {
                            return None;
                        }
                    }
                    st.mine.remove(&k)?;
                    None
                }
                Some(s) => {
                    let pos = s.get("pos")?.as_array()?.clone();
                    let mut m = Map::new();
                    m.insert("id".into(), s.get("id")?.clone());
                    m.insert("label".into(), s.get("label")?.clone());
                    m.insert("sub".into(), s.get("sub")?.clone());
                    m.insert(
                        "kind".into(),
                        s.get("kind").cloned().unwrap_or_else(|| json!("objective")),
                    );
                    m.insert("pos".into(), J::Array(pos));
                    m.insert("_ttl".into(), json!(f64_of(s.get("ttl_s"), 3.0)));
                    st.mine.insert(k.clone(), m.clone());
                    Some(m)
                }
            };
            let (others, o_ttl) = match st.others.get(&k) {
                Some((t, items, ttl)) if !items.is_empty() && now - t <= ttl.max(3.0) => {
                    (items.clone(), *ttl)
                }
                _ => (Vec::new(), 0.0),
            };
            (mine, others, o_ttl)
        };
        let ttl = match (&mine, spec) {
            (Some(_), Some(s)) => f64_of(s.get("ttl_s"), 3.0),
            _ if !others.is_empty() => o_ttl.max(3.0),
            _ => 0.0,
        };
        let mut items = others;
        if let Some(m) = mine {
            items.push(J::Object(
                m.into_iter().filter(|(k, _)| !k.starts_with('_')).collect(),
            ));
        }
        let msg = json!({"type": "markers", "items": items, "ttl_s": ttl});
        let mut sent = msg.clone();
        sent["_defend"] = json!(true);
        self.hub.send(&k, &sent);
        Some(msg)
    }

    /// `EngineEnv.waypoint(spec)` for one "notice_waypoint" event.
    pub fn on_event(&self, f: &J) {
        let spec = f.get("spec").filter(|s| s.is_object());
        let owner = f.get("owner").and_then(J::as_str).map(str::to_string);
        let host = f.get("host_id").and_then(J::as_u64).unwrap_or(0);
        let mut here = BTreeSet::new();
        for c in f
            .get("character_ids")
            .and_then(J::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(p) = c.as_i64().and_then(|c| (self.player_of)(c)) {
                if !p.trim().is_empty() {
                    here.insert(key(&p));
                }
            }
        }
        let mk = (host, owner.clone().unwrap_or_default());
        let marked = {
            let st = self.st.lock().unwrap_or_else(|p| p.into_inner());
            st.marked.get(&mk).cloned().unwrap_or_default()
        };
        let mut now_marked = marked.clone();
        let take: Vec<String> = if spec.is_some() {
            marked.difference(&here).cloned().collect()
        } else {
            marked.iter().cloned().collect()
        };
        for p in take {
            self.overlay_send(&p, None, owner.as_deref());
            now_marked.remove(&p);
        }
        if let Some(s) = spec {
            for p in &here {
                if self.overlay_send(p, Some(s), None).is_some() {
                    if !now_marked.contains(p) {
                        self.line(vec![
                            ("waypoint", json!("on")),
                            ("player", json!(p)),
                            ("pos", s.get("pos").cloned().unwrap_or(J::Null)),
                            ("label", s.get("label").cloned().unwrap_or(J::Null)),
                            ("owner", json!(owner)),
                        ]);
                    }
                    now_marked.insert(p.clone());
                }
            }
        }
        let mut st = self.st.lock().unwrap_or_else(|p| p.into_inner());
        if now_marked.is_empty() {
            st.marked.remove(&mk);
        } else {
            st.marked.insert(mk, now_marked);
        }
    }
}

/// Subscribes the overlay to the bus ("notice_waypoint") and wraps the hub's markers messages.
pub fn route(
    bus: &EventBus<WorldEvent>,
    hub: &frontier_shell::NoticeHub,
    wp: Arc<Waypoints>,
) -> Subscription {
    let w = wp.clone();
    hub.set_markers_wrap(Arc::new(move |p: &str, m: J| w.wrap(p, m)));
    let r = Recipient::from_sink("notice_waypoint", move |ev: WorldEvent| {
        if let WorldEvent::Custom {
            topic,
            data: frontier_instance::Record::Other(o),
        } = &ev
        {
            if topic == TOPIC {
                if let Some(f) = o.0.downcast_ref::<J>() {
                    wp.on_event(f);
                }
            }
        }
    });
    bus.subscribe_filtered(
        r,
        |ev| matches!(ev, WorldEvent::Custom { topic, .. } if topic == TOPIC),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeHub {
        sent: Mutex<Vec<(String, J)>>,
        no_cap: BTreeSet<String>,
        wp: std::sync::OnceLock<Arc<Waypoints>>,
    }
    impl MarkerHub for FakeHub {
        fn caps(&self, p: &str) -> Vec<String> {
            if self.no_cap.contains(p) {
                vec!["notice".into()]
            } else {
                vec!["notice".into(), "markers".into()]
            }
        }
        fn send(&self, p: &str, m: &J) -> usize {
            // the real hub's send runs the wrap
            let m = self.wp.get().map_or(m.clone(), |w| w.wrap(p, m.clone()));
            self.sent.lock().unwrap().push((p.to_string(), m));
            1
        }
    }

    fn setup(no_cap: &[&str]) -> (Arc<FakeHub>, Arc<Waypoints>, Arc<Mutex<f64>>) {
        let hub = Arc::new(FakeHub {
            no_cap: no_cap.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        });
        let t = Arc::new(Mutex::new(100.0));
        let t2 = t.clone();
        let wp = Waypoints::with_clock(
            hub.clone(),
            Arc::new(|c| Some(format!("000900000000000{c}"))),
            None,
            Box::new(move || *t2.lock().unwrap()),
        );
        let _ = hub.wp.set(wp.clone());
        (hub, wp, t)
    }

    fn spec() -> J {
        json!({"id": "cosmo:loot_cave", "label": "CLEAR", "sub": "wave 1 of 3  4:10", "kind": "objective",
               "pos": [-736.0, -411.5, 63.0], "ttl_s": 3.0})
    }

    #[test]
    fn on_for_the_members_off_for_who_left_and_at_the_end() {
        let (hub, wp, _) = setup(&["0009000000000003"]);
        wp.on_event(&json!({"character_ids": [1, 2, 3], "owner": "cosmo:loot_cave", "spec": spec(), "host_id": 7}));
        let sent = std::mem::take(&mut *hub.sent.lock().unwrap());
        // player 3 has no markers cap: nothing for it
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].0, "0009000000000001");
        assert_eq!(
            sent[0].1,
            json!({"type": "markers", "ttl_s": 3.0, "items": [{"id": "cosmo:loot_cave", "label": "CLEAR", "sub": "wave 1 of 3  4:10",
                   "kind": "objective", "pos": [-736.0, -411.5, 63.0]}]})
        );
        // 2 left the bubble: its marker is taken (an empty set), 1 keeps it
        wp.on_event(&json!({"character_ids": [1], "owner": "cosmo:loot_cave", "spec": spec(), "host_id": 7}));
        let sent = std::mem::take(&mut *hub.sent.lock().unwrap());
        assert_eq!(sent[0].0, "0009000000000002");
        assert_eq!(
            sent[0].1,
            json!({"type": "markers", "items": [], "ttl_s": 0.0})
        );
        assert_eq!(sent[1].0, "0009000000000001");
        // another instance's event of the same owner does not touch these marks
        wp.on_event(
            &json!({"character_ids": [], "owner": "cosmo:loot_cave", "spec": spec(), "host_id": 8}),
        );
        assert!(hub.sent.lock().unwrap().is_empty());
        // the end: spec null takes it from every marked player
        wp.on_event(
            &json!({"character_ids": [1], "owner": "cosmo:loot_cave", "spec": null, "host_id": 7}),
        );
        let sent = std::mem::take(&mut *hub.sent.lock().unwrap());
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1["items"], json!([]));
        // nothing marked any more: a second end sends nothing
        wp.on_event(
            &json!({"character_ids": [1], "owner": "cosmo:loot_cave", "spec": null, "host_id": 7}),
        );
        assert!(hub.sent.lock().unwrap().is_empty());
    }

    #[test]
    fn merged_with_the_beacons_markers() {
        let (hub, wp, t) = setup(&[]);
        let beacon = json!({"type": "markers", "items": [{"id": "beacon:1", "label": "THE LAST ARRAY", "pos": [1, 2, 3]}], "ttl_s": 5.0});
        // the beacons' message first (no marker of ours yet): unchanged, remembered
        assert_eq!(wp.wrap("0009000000000001", beacon.clone()), beacon);
        wp.on_event(&json!({"character_ids": [1], "owner": "cosmo:loot_cave", "spec": spec(), "host_id": 7}));
        let sent = std::mem::take(&mut *hub.sent.lock().unwrap());
        let items = sent[0].1["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["id"], json!("beacon:1"));
        assert_eq!(items[1]["id"], json!("cosmo:loot_cave"));
        assert_eq!(sent[0].1["ttl_s"], json!(3.0));
        // the beacons' next message carries ours
        let m = wp.wrap("0009000000000001", beacon.clone());
        assert_eq!(m["items"].as_array().unwrap().len(), 2);
        assert_eq!(m["ttl_s"], json!(5.0));
        // stale beacon items (older than their ttl) are not repeated in ours
        *t.lock().unwrap() = 200.0;
        wp.on_event(&json!({"character_ids": [1], "owner": "cosmo:loot_cave", "spec": spec(), "host_id": 7}));
        let sent = std::mem::take(&mut *hub.sent.lock().unwrap());
        assert_eq!(sent[0].1["items"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_take_with_owner_leaves_another_events_marker() {
        let (hub, wp, _) = setup(&[]);
        let mut other = spec();
        other["id"] = json!("infil:moon_a");
        wp.on_event(&json!({"character_ids": [1], "owner": "cosmo:loot_cave", "spec": spec(), "host_id": 7}));
        // infiltrate's marker replaces ours on this console (one per console)
        wp.on_event(
            &json!({"character_ids": [1], "owner": "infil:moon_a", "spec": other, "host_id": 7}),
        );
        hub.sent.lock().unwrap().clear();
        // the cave's end does not take infiltrate's marker
        wp.on_event(
            &json!({"character_ids": [], "owner": "cosmo:loot_cave", "spec": null, "host_id": 7}),
        );
        assert!(hub.sent.lock().unwrap().is_empty());
        wp.on_event(
            &json!({"character_ids": [], "owner": "infil:moon_a", "spec": null, "host_id": 7}),
        );
        assert_eq!(hub.sent.lock().unwrap().len(), 1);
    }
}
