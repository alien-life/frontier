//! KC-1 boss kill counts in the chat (research/chat/NOTES_KC1.md; the user 2026-10-29: "Kill Count for bosses, personal dm in grey text
//! for nightfall/raid clears. a command for /kc <username>"). Per account (XUID), in kills<sfx>.json beside the account file:
//! - every raid phase's boss kill (frontier-host raid.rs "raid_boss_kill": SARDOK / PHOGOTH / CROTA in the CHAMBER OF FLIES) -> key = the
//!   phase id, "Your Crota kill count is: 4.";
//! - every raid clear ("raid_complete") -> key "raid:<raid slug>", "Your Chamber of Flies completion count is: 4.";
//! - every Nightfall clear (frontier-features nightfall.rs "nightfall_complete") -> key "nightfall", "Your Nightfall clear count is: 3.".
//!
//! Each count goes to its player as a grey note ([`Chat::note`]); `/kc [player]` lists one account's counts. A seed
//! (`bap-gateway.xdr_kc_seed` {"accounts": {XUID: {key: n}}, "labels": {key: label}}, prod: prod_kc.txt from prod's logs) is a floor:
//! count = max(count, seed), so applying it at every start never counts a kill twice.

use serde_json::{json, Map, Value};

use super::{refuse, Call, ChatCmd, Refuse, State};
use crate::admin::py_str;

/// `xdr_chat_cmd.kc` defaults: `order` = how /kc lists the keys (any other key follows in key order)
pub fn defaults() -> Value {
    json!({"on": true, "order": ["sardok", "phogoth", "crota", "raid:chamber_of_flies", "nightfall"]})
}

/// "CHAMBER OF FLIES" -> "Chamber of Flies", "SARDOK" -> "Sardok"
pub fn title_case(s: &str) -> String {
    s.split_whitespace()
        .enumerate()
        .map(|(i, w)| {
            let low = w.to_lowercase();
            if i > 0 && ["of", "the", "a", "an", "and", "in", "on"].contains(&low.as_str()) {
                return low;
            }
            let mut c = low.chars();
            match c.next() {
                Some(first) => first.to_uppercase().chain(c).collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// "CHAMBER OF FLIES" -> "chamber_of_flies"
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for w in s
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        if !out.is_empty() {
            out.push('_');
        }
        out.push_str(&w.to_ascii_lowercase());
    }
    out
}

/// What a count is of: its key, its label and the noun of the note ("kill" / "completion" / "clear").
struct Kind<'a> {
    key: String,
    label: String,
    noun: &'a str,
}

impl ChatCmd {
    fn kc_cfg(&self) -> Map<String, Value> {
        self.cfg
            .get("kc")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    }

    pub fn kc_on(&self) -> bool {
        self.kc_cfg()
            .get("on")
            .is_none_or(frontier_shell::config::truthy)
    }

    fn kills_doc<'a>(&self, st: &'a mut State) -> &'a mut Map<String, Value> {
        if st.kills.is_none() {
            let doc = std::fs::read(&self.kills_path)
                .ok()
                .and_then(|d| serde_json::from_slice::<Value>(&d).ok())
                .filter(Value::is_object);
            st.kills = Some(doc.unwrap_or_else(|| json!({})));
        }
        let doc = st.kills.get_or_insert_with(|| json!({}));
        if !doc.is_object() {
            *doc = json!({});
        }
        let m = doc.as_object_mut().expect("object");
        for k in ["accounts", "labels"] {
            if !m.get(k).is_some_and(Value::is_object) {
                m.insert(k.into(), json!({}));
            }
        }
        m
    }

    fn save_kills(&self, st: &mut State) {
        let path = self.kills_path.clone();
        let doc = self.kills_doc(st);
        doc.insert("_comment".into(), json!("KC-1 (server-rs frontier-social chat_cmd/kc.rs): boss kill counts of this world (XUID -> key -> count, labels = how a key reads); counted only by the server"));
        let v = Value::Object(doc.clone());
        self.write_json(&path, &v);
    }

    /// One account's counts (key -> n).
    pub fn kills_of(&self, x: &str) -> Map<String, Value> {
        let mut st = self.st();
        self.kills_doc(&mut st)["accounts"]
            .get(x.to_ascii_uppercase())
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    }

    /// +1 for every XUID (each once) -> (xuid, new count); saved once
    fn count_kill(&self, xs: &[String], kind: &Kind) -> Vec<(String, i64)> {
        let mut st = self.st();
        let doc = self.kills_doc(&mut st);
        if let Some(l) = doc.get_mut("labels").and_then(Value::as_object_mut) {
            l.insert(kind.key.clone(), json!(kind.label));
        }
        let mut out: Vec<(String, i64)> = Vec::new();
        let accs = doc
            .get_mut("accounts")
            .and_then(Value::as_object_mut)
            .expect("accounts");
        for x in xs {
            let x = x.to_ascii_uppercase();
            if out.iter().any(|(y, _)| *y == x) {
                continue;
            }
            let rec = accs.entry(x.clone()).or_insert_with(|| json!({}));
            if !rec.is_object() {
                *rec = json!({});
            }
            let m = rec.as_object_mut().expect("object");
            let n = m.get(&kind.key).and_then(Value::as_i64).unwrap_or(0) + 1;
            m.insert(kind.key.clone(), json!(n));
            out.push((x, n));
        }
        if !out.is_empty() {
            self.save_kills(&mut st);
        }
        out
    }

    /// Counts the kill for its players, tells each of them in grey and logs `chat_kc`.
    fn on_kill(&self, ev: &Value, kind: Kind) -> Vec<(String, i64)> {
        if !self.kc_on() {
            return Vec::new();
        }
        let none = Vec::new();
        let xs = self.xuids_for(
            ev.get("players").and_then(Value::as_array).unwrap_or(&none),
            ev.get("character_ids")
                .and_then(Value::as_array)
                .unwrap_or(&none),
        );
        let got = self.count_kill(&xs, &kind);
        let mut told = 0;
        for (x, n) in &got {
            told += self.chat.note(
                x,
                &format!("Your {} {} count is: {n}.", kind.label, kind.noun),
            );
        }
        self.line(
            "chat_kc",
            vec![
                ("key", json!(kind.key)),
                ("label", json!(kind.label)),
                (
                    "counts",
                    json!(got.iter().map(|(x, n)| json!([x, n])).collect::<Vec<_>>()),
                ),
                ("told", json!(told)),
            ],
        );
        got
    }

    /// bus "raid_boss_kill" {character_ids, players, raid, phase, boss, last}
    pub fn on_raid_boss_kill(&self, ev: &Value) -> Vec<(String, i64)> {
        let phase = ev.get("phase").map(py_str).unwrap_or_default();
        let boss = ev.get("boss").map(py_str).unwrap_or_default();
        let key = slug(&phase);
        if key.is_empty() {
            return Vec::new();
        }
        let label = if boss.is_empty() || boss == "None" {
            title_case(&phase)
        } else {
            title_case(&boss)
        };
        self.on_kill(
            ev,
            Kind {
                key,
                label,
                noun: "kill",
            },
        )
    }

    /// bus "raid_complete" {character_ids, players, raid, phase, boss}: the raid's completion count
    pub fn kc_raid_complete(&self, ev: &Value) -> Vec<(String, i64)> {
        let raid = ev.get("raid").map(py_str).unwrap_or_default();
        let s = slug(&raid);
        if s.is_empty() {
            return Vec::new();
        }
        self.on_kill(
            ev,
            Kind {
                key: format!("raid:{s}"),
                label: title_case(&raid),
                noun: "completion",
            },
        )
    }

    /// bus "nightfall_complete" {character_ids, row, scenario, beat, host_id} (once per instance)
    pub fn on_nightfall_complete(&self, ev: &Value) -> Vec<(String, i64)> {
        self.on_kill(
            ev,
            Kind {
                key: "nightfall".into(),
                label: "Nightfall".into(),
                noun: "clear",
            },
        )
    }

    /// `xdr_kc_seed` as a floor (once per process; logged `chat_kc` op seed) -> counts raised
    pub fn seed_kc(&self) -> usize {
        {
            let mut st = self.st();
            if st.kc_seed_done {
                return 0;
            }
            st.kc_seed_done = true;
        }
        if !self.kc_on() {
            return 0;
        }
        let Some(seed) = self.settings.get("xdr_kc_seed") else {
            return 0;
        };
        let Some(accounts) = seed.get("accounts").and_then(Value::as_object) else {
            self.line(
                "chat_cmd_error",
                vec![
                    ("where", json!("kc_seed")),
                    ("error", json!("xdr_kc_seed has no accounts object")),
                ],
            );
            return 0;
        };
        let mut st = self.st();
        let doc = self.kills_doc(&mut st);
        if let (Some(l), Some(src)) = (
            doc.get_mut("labels").and_then(Value::as_object_mut),
            seed.get("labels").and_then(Value::as_object),
        ) {
            for (k, v) in src {
                l.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        let accs = doc
            .get_mut("accounts")
            .and_then(Value::as_object_mut)
            .expect("accounts");
        let mut raised = 0;
        for (x, counts) in accounts {
            let (Some(x), Some(counts)) = (crate::hub::hex16(x), counts.as_object()) else {
                continue;
            };
            let rec = accs.entry(x).or_insert_with(|| json!({}));
            if !rec.is_object() {
                *rec = json!({});
            }
            let m = rec.as_object_mut().expect("object");
            for (k, n) in counts {
                let Some(n) = n.as_i64().filter(|n| *n > 0) else {
                    continue;
                };
                if m.get(k).and_then(Value::as_i64).unwrap_or(0) < n {
                    m.insert(k.clone(), json!(n));
                    raised += 1;
                }
            }
        }
        if raised > 0 {
            self.save_kills(&mut st);
        }
        drop(st);
        self.line(
            "chat_kc",
            vec![
                ("op", json!("seed")),
                ("accounts", json!(accounts.len())),
                ("raised", json!(raised)),
            ],
        );
        raised
    }

    /// "Sardok 5, Phogoth 5, Crota 4, Chamber of Flies 4, Nightfall 3" (kc.order first, then the rest by key), or None
    pub fn kc_summary(&self, x: &str) -> Option<String> {
        let counts = self.kills_of(x);
        let labels = {
            let mut st = self.st();
            self.kills_doc(&mut st)["labels"]
                .as_object()
                .cloned()
                .unwrap_or_default()
        };
        let order: Vec<String> = self
            .kc_cfg()
            .get("order")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(py_str).collect())
            .unwrap_or_default();
        let mut keys: Vec<&String> = counts
            .keys()
            .filter(|k| counts[*k].as_i64().unwrap_or(0) > 0)
            .collect();
        keys.sort_by_key(|k| {
            (
                order.iter().position(|o| o == *k).unwrap_or(usize::MAX),
                (*k).clone(),
            )
        });
        let parts: Vec<String> = keys
            .iter()
            .map(|k| {
                let label = labels
                    .get(*k)
                    .map(py_str)
                    .unwrap_or_else(|| title_case(&k.replace(['_', ':'], " ")));
                format!("{label} {}", counts[*k].as_i64().unwrap_or(0))
            })
            .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    /// `/kc [player]`
    pub(super) fn c_kc(&self, c: &Call) -> Result<Option<Value>, Refuse> {
        if !self.kc_on() {
            return Err(refuse("off", "Kill counts are not kept on this world."));
        }
        let who = if c.args.is_empty() {
            c.x.clone()
        } else {
            self.resolve(&c.raw)?
        };
        let me = who == c.x;
        let text = match (self.kc_summary(&who), me) {
            (Some(s), true) => format!("Your kill counts: {s}."),
            (Some(s), false) => format!("{}'s kill counts: {s}.", self.name_of(&who)),
            (None, true) => "You have no boss kills yet.".to_string(),
            (None, false) => format!("{} has no boss kills yet.", self.name_of(&who)),
        };
        self.reply(&c.x, &text);
        Ok(Some(json!({"target": who})))
    }
}
