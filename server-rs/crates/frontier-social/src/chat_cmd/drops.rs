//! KC-1 drop lines in the chat (research/chat/NOTES_KC1.md; the user 2026-10-29: "global drop announcer. for exotics and legendaries";
//! decided: both tiers to the finder's instance only). A gold server line to every chat client in the finder's instance (the finder
//! included):
//! - a loot grant (the WorldServer's "loot_grant" world event, [`LootGrant`]) whose `granted` drops hold an exotic or legendary
//!   engram or item: "Guardian received a drop: Exotic Engram." / "Guardian received a drop: Hard Light (Exotic).";
//! - a Cryptarch decrypt into an item of `decrypt_tiers` (the WorldServer's "decrypt" world event; default exotic only, as everyone
//!   decrypts legendary engrams in the Tower): "Guardian decrypted Gjallarhorn (Exotic).".
//!
//! A line with an exotic in it always goes out; a legendary-only line is held to `legendary_burst` lines per instance per
//! `legendary_window_s` (a Crucible match end or a raid chest gives many at once; a held line is logged, not sent). Lines are not kept
//! in the chat history (a "server" history line would reach every player at their next sign-in, not just this instance).

use serde_json::{json, Map, Value};

use super::{f, ChatCmd};
use crate::admin::py_str;
use crate::notices::LootGrant;

/// `xdr_chat_cmd.drops` defaults
pub fn defaults() -> Value {
    // exclude_buckets: 19 = the faction pledge tokens ("Dead Orbit Vote", legendary, instanced): not a drop to show off
    json!({"on": true, "tiers": ["exotic", "legendary"], "decrypt_tiers": ["exotic"], "items_max": 4,
           "legendary_burst": 8, "legendary_window_s": 60, "exclude_buckets": [19]})
}

/// One announced item: its tier (lower case) and how it reads.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub tier: String,
    pub text: String,
}

fn tier_of(info: &Value, key: &str) -> String {
    info.get(key)
        .map(py_str)
        .filter(|t| t != "None")
        .unwrap_or_default()
        .trim()
        .to_lowercase()
}

/// The exotic / legendary drops of a grant (`tiers` = the tiers announced; items of `exclude_buckets` skipped), in grant order.
pub fn found_in(g: &LootGrant, tiers: &[String], exclude_buckets: &[i64]) -> Vec<Found> {
    let mut out = Vec::new();
    for e in &g.granted {
        if e.get("what").and_then(Value::as_str) != Some("drop") {
            continue;
        }
        let Some(index) = e.get("index").and_then(Value::as_i64) else {
            continue;
        };
        let info = g.items.get(&index).cloned().unwrap_or(Value::Null);
        let engram = tier_of(&info, "engram");
        if !engram.is_empty() {
            if tiers.contains(&engram) {
                out.push(Found {
                    text: format!("{} Engram", super::kc::title_case(&engram)),
                    tier: engram,
                });
            }
            continue;
        }
        let tier = tier_of(&info, "tier");
        if !tiers.contains(&tier) || info.get("instanced") == Some(&json!(false)) {
            continue;
        }
        if info
            .get("bucket")
            .and_then(Value::as_i64)
            .is_some_and(|b| exclude_buckets.contains(&b))
        {
            continue;
        }
        let name = e
            .get("name")
            .filter(|v| v.is_string())
            .or_else(|| info.get("name").filter(|v| v.is_string()))
            .map(py_str)
            .unwrap_or_default();
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        out.push(Found {
            text: format!("{name} ({})", super::kc::title_case(&tier)),
            tier,
        });
    }
    out
}

/// "a, b and 2 more"
fn listing(found: &[Found], max: usize) -> String {
    let max = max.max(1);
    let mut parts: Vec<String> = found.iter().take(max).map(|f| f.text.clone()).collect();
    if found.len() > max {
        parts.push(format!("{} more", found.len() - max));
    }
    match parts.len() {
        0 => String::new(),
        1 => parts.remove(0),
        n => format!("{} and {}", parts[..n - 1].join(", "), parts[n - 1]),
    }
}

impl ChatCmd {
    fn drops_cfg(&self) -> Map<String, Value> {
        self.cfg
            .get("drops")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    }

    fn drops_list(&self, k: &str) -> Vec<String> {
        self.drops_cfg()
            .get(k)
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|t| py_str(t).trim().to_lowercase()).collect())
            .unwrap_or_default()
    }

    pub fn drops_on(&self) -> bool {
        self.drops_cfg()
            .get("on")
            .is_none_or(frontier_shell::config::truthy)
    }

    /// The line to the finder's instance (held when legendary-only and over the burst) -> recipients reached
    fn drop_line(&self, x: &str, found: &[Found], text: String, source: &str) -> usize {
        let ctx = self.chat.ctx();
        let Some((targets, info)) = self.chat.recipients(x, "instance", &ctx) else {
            self.line(
                "chat_drop",
                vec![
                    ("from_x", json!(x)),
                    ("source", json!(source)),
                    ("text", json!(text)),
                    ("held", json!("no_instance")),
                ],
            );
            return 0;
        };
        let inst = ctx.imap.get(&x.to_ascii_uppercase()).map(|i| i.id);
        let exotic = found.iter().any(|f| f.tier == "exotic");
        if let (false, Some(id)) = (exotic, inst) {
            let cfg = self.drops_cfg();
            let burst = f(&cfg, "legendary_burst", 8.0).max(0.0) as usize;
            let win = f(&cfg, "legendary_window_s", 60.0);
            let now = self.env.now();
            let mut st = self.st();
            let q = st.drop_times.entry(id).or_default();
            while q.front().is_some_and(|t| now - *t > win) {
                q.pop_front();
            }
            if q.len() >= burst {
                drop(st);
                self.line(
                    "chat_drop",
                    vec![
                        ("from_x", json!(x)),
                        ("source", json!(source)),
                        ("text", json!(text)),
                        ("inst", info.get("inst").cloned().unwrap_or(Value::Null)),
                        ("held", json!("legendary_burst")),
                    ],
                );
                return 0;
            }
            q.push_back(now);
        }
        let reached = self
            .chat
            .send_line_to(&targets, "server", "", "", &text, Some(&info), false);
        self.line(
            "chat_drop",
            vec![
                ("from_x", json!(x)),
                ("source", json!(source)),
                ("text", json!(text)),
                ("inst", info.get("inst").cloned().unwrap_or(Value::Null)),
                ("label", info.get("label").cloned().unwrap_or(Value::Null)),
                ("n", json!(targets.len())),
                ("reached", json!(reached)),
                (
                    "tiers",
                    json!(found.iter().map(|f| f.tier.clone()).collect::<Vec<_>>()),
                ),
            ],
        );
        reached
    }

    /// bus "loot_grant" -> recipients reached
    pub fn on_loot_grant(&self, g: &LootGrant) -> usize {
        if !self.drops_on() || g.xuid.is_empty() {
            return 0;
        }
        let exclude: Vec<i64> = self
            .drops_cfg()
            .get("exclude_buckets")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        let found = found_in(g, &self.drops_list("tiers"), &exclude);
        if found.is_empty() {
            return 0;
        }
        let max = f(&self.drops_cfg(), "items_max", 4.0) as usize;
        let text = format!(
            "{} received a drop: {}.",
            self.name_of(&g.xuid),
            listing(&found, max)
        );
        self.drop_line(&g.xuid, &found, text, &format!("loot:{}", g.table))
    }

    /// bus "decrypt" {xuid, character_id, engram, index, name, tier} -> recipients reached
    pub fn on_decrypt(&self, ev: &Value) -> usize {
        if !self.drops_on() {
            return 0;
        }
        let Some(x) = ev.get("xuid").and_then(crate::hub::hex16_value) else {
            return 0;
        };
        let tier = tier_of(ev, "tier");
        let name = ev
            .get("name")
            .map(py_str)
            .filter(|n| !n.is_empty() && n != "None");
        let (true, Some(name)) = (self.drops_list("decrypt_tiers").contains(&tier), name) else {
            return 0;
        };
        let found = [Found {
            text: format!("{name} ({})", super::kc::title_case(&tier)),
            tier,
        }];
        let text = format!("{} decrypted {}.", self.name_of(&x), found[0].text);
        self.drop_line(&x, &found, text, "decrypt")
    }
}
