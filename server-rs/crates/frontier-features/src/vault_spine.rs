//! V1 VAULT SPINE, the Vault of Glass's checkpoint ledger (XeniaDestiny/server/handlers/vault_spine_x360.py; settings `xdr_vault` +
//! `xdr_vault_checkpoints`), the instance's side, for the raid scenario venus_raid_1:
//!
//! * RECORD: a checkpoint row fires on a beat (`after_beat`: sandbox, script or run-time beats such as "spire:complete") or a bubble
//!   entry (`after_bubble`): the world event "vault_checkpoint_record" {character_ids (the party), checkpoint, rank, clear, label}; the
//!   WorldServer stores it on each character (forward only; `clear` removes it): [`record`] is that rule for it (REQUEST X2).
//! * RESTORE: at each member's first spawn, the party leader's (the lowest member index) checkpoint - told by the WorldServer as the
//!   command "vault_checkpoint" [character_id, checkpoint id or ""] - orders that member to the checkpoint's bubble / zone after
//!   `restore_delay` s; a Spire still waiting in bubble 28 is marked done (the bus topic [`SPIRE_DONE`]).
//! * The chest rule (`payload_hash` on an incident "on") and the GUARD (`only_in_bubble`) live in the script (script.rs, with
//!   [`only_in_bubble_on`]).
//!
//! Not ported here: the Waking Ruins GATE (`gate_min_level`, beat sandbox:venus_patrols_1:vault_gate) - Patrol Venus, which is closed
//! on staging and prod (venus_off.txt); it needs the effective level (Light) from the WorldServer.

use std::collections::BTreeMap;

use frontier_instance::{
    Feature, InstanceApi, InstanceEvent, LinkId, LogNote, OrderTargets, TransferSpec,
};
use serde_json::{json, Map, Value};

use crate::bus::{BeatFired, BEAT};
use crate::cosmo::custom_event;
use crate::json as js;

pub const SCENARIO: &str = "venus_raid_1";
/// raised for the encounters: the waiting Spire of bubble 28 is done (vault_spine `_restore`)
pub const SPIRE_DONE: &str = "vault_spire_done";

/// vault_spine `combined(settings)`: xdr_vault.checkpoints then xdr_vault_checkpoints, first of each id, with its rank.
pub fn combined(settings: &Map<String, Value>) -> Vec<Map<String, Value>> {
    let mut out: Vec<Map<String, Value>> = Vec::new();
    let a = settings
        .get("xdr_vault")
        .and_then(|v| v.get("checkpoints"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let b = settings
        .get("xdr_vault_checkpoints")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for c in a.into_iter().chain(b) {
        let Some(o) = c.as_object() else { continue };
        let Some(id) = o.get("id").filter(|v| js::truthy(Some(v))) else {
            continue;
        };
        if out.iter().any(|x| x.get("id") == Some(id)) {
            continue;
        }
        let mut d = o.clone();
        if !d.contains_key("rank") {
            d.insert("rank".into(), json!(out.len()));
        }
        out.push(d);
    }
    out
}

/// The spine is on (`install`: xdr_vault a dict, or xdr_vault_checkpoints given).
pub fn enabled(settings: &Map<String, Value>) -> bool {
    settings.get("xdr_vault").is_some_and(Value::is_object)
        || js::truthy(settings.get("xdr_vault_checkpoints"))
}

/// The script's `only_in_bubble` guard is installed with the spine.
pub fn only_in_bubble_on(settings: &Map<String, Value>) -> bool {
    enabled(settings)
}

pub fn rank_of(cps: &[Map<String, Value>], id: Option<&str>) -> i64 {
    cps.iter()
        .find(|c| c.get("id").and_then(Value::as_str) == id && id.is_some())
        .and_then(|c| c.get("rank").and_then(js::int))
        .unwrap_or(-1)
}

/// `match(checkpoints, kind, ...)`: kind "beat" (name) / "bubble" (bubble).
pub fn matching(
    cps: &[Map<String, Value>],
    beat: Option<&str>,
    bubble: Option<i64>,
) -> Vec<Map<String, Value>> {
    cps.iter()
        .filter(|c| match (beat, bubble) {
            (Some(n), _) => c
                .get("after_beat")
                .filter(|v| !v.is_null())
                .is_some_and(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| v.to_string())
                        == n
                }),
            (None, Some(b)) => c.get("after_bubble").and_then(js::int) == Some(b),
            _ => false,
        })
        .cloned()
        .collect()
}

/// `record(chars, cp, checkpoints, now)` on one character: -> "cleared" | "ignored" | "recorded" (the character map updated).
pub fn record(
    ch: &mut Map<String, Value>,
    cp: &Map<String, Value>,
    cps: &[Map<String, Value>],
    now: f64,
) -> &'static str {
    let vault = ch.get("vault").filter(|v| v.is_object()).cloned();
    if js::truthy(cp.get("clear")) {
        ch.remove("vault");
        return "cleared";
    }
    let have = match &vault {
        Some(v) => rank_of(cps, v.get("checkpoint").and_then(Value::as_str)),
        None => -2,
    };
    let rank = cp.get("rank").and_then(js::int).unwrap_or(0);
    if have >= rank
        && vault
            .as_ref()
            .is_some_and(|v| v.as_object().is_some_and(|o| !o.is_empty()))
    {
        return "ignored";
    }
    let t = (now * 10.0).round_ties_even() / 10.0;
    let mut hist: Vec<Value> = vault
        .as_ref()
        .and_then(|v| v.get("history"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    hist.push(json!({"id": cp.get("id"), "t": t}));
    let start = hist.len().saturating_sub(16);
    ch.insert(
        "vault".into(),
        json!({"checkpoint": cp.get("id"), "t": t, "history": hist[start..].to_vec()}),
    );
    "recorded"
}

/// `target(char, checkpoints)`: the checkpoint row a character's record names (never a "clear" one).
pub fn target<'a>(
    checkpoint: Option<&str>,
    cps: &'a [Map<String, Value>],
) -> Option<&'a Map<String, Value>> {
    let id = checkpoint?;
    cps.iter()
        .find(|c| c.get("id").and_then(Value::as_str) == Some(id) && !js::truthy(c.get("clear")))
}

pub struct VaultSpine {
    cps: Vec<Map<String, Value>>,
    restore: bool,
    delay: f64,
    /// character id -> its recorded checkpoint (the WorldServer's "vault_checkpoint" command)
    held: BTreeMap<i64, Option<String>>,
    restored: std::collections::BTreeSet<LinkId>,
}

/// The feature when the spine is on and this is the raid's instance.
pub fn feature(settings: &Map<String, Value>, scenario: &str) -> Option<VaultSpine> {
    if !enabled(settings) || scenario.split('@').next().unwrap_or("") != SCENARIO {
        return None;
    }
    let cfg = settings
        .get("xdr_vault")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    Some(VaultSpine {
        cps: combined(settings),
        restore: cfg.get("restore") != Some(&Value::Bool(false)),
        delay: cfg.get("restore_delay").and_then(js::float).unwrap_or(8.0),
        held: BTreeMap::new(),
        restored: Default::default(),
    })
}

impl VaultSpine {
    fn fire(&mut self, beat: Option<&str>, bubble: Option<i64>, api: &mut InstanceApi<'_>) {
        let party: Vec<i64> = api
            .view()
            .members()
            .iter()
            .map(|m| m.identity.character_id)
            .collect();
        for cp in matching(&self.cps, beat, bubble) {
            let id = cp
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let clear = js::truthy(cp.get("clear"));
            api.publish(custom_event(
                "vault_checkpoint_record",
                json!({"character_ids": party, "checkpoint": id, "rank": cp.get("rank"), "clear": clear,
                       "label": cp.get("label"), "checkpoints": self.cps}),
            ));
            // the party's own record moves with it (the next restore reads it)
            let rank = cp.get("rank").and_then(js::int).unwrap_or(0);
            for c in &party {
                let have = self.held.get(c).cloned().flatten();
                if clear {
                    self.held.insert(*c, None);
                } else if have.is_none() || rank_of(&self.cps, have.as_deref()) < rank {
                    self.held.insert(*c, Some(id.clone()));
                }
            }
            api.log(
                LogNote::new("vault_checkpoint")
                    .s("what", if clear { "clear" } else { "record" })
                    .s("checkpoint", id)
                    .s(
                        "fired_by",
                        beat.map(str::to_string)
                            .unwrap_or_else(|| format!("bubble {}", bubble.unwrap_or(-1))),
                    ),
            );
        }
    }

    fn restore(&mut self, link: LinkId, api: &mut InstanceApi<'_>) {
        if !self.restore || !self.restored.insert(link) {
            return;
        }
        let lead = api
            .view()
            .members()
            .iter()
            .min_by_key(|m| m.index)
            .map(|m| m.identity.character_id);
        let cp = lead
            .and_then(|c| self.held.get(&c).cloned().flatten())
            .and_then(|id| target(Some(&id), &self.cps).cloned());
        let Some(cp) = cp else {
            api.log(
                LogNote::new("vault_checkpoint")
                    .s("what", "skipped")
                    .s(
                        "why",
                        "the party's leader holds no checkpoint (a fresh run starts at the Spire)",
                    )
                    .at(link),
            );
            return;
        };
        let Some(bubble) = cp
            .get("bubble")
            .and_then(js::int)
            .and_then(|b| u8::try_from(b).ok())
        else {
            return;
        };
        let id = cp
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        api.raise(SPIRE_DONE, frontier_instance::Record::int(28));
        api.order_transfer(TransferSpec {
            bubble,
            zone: cp.get("zone").and_then(js::u32_of),
            targets: OrderTargets::Links(vec![link]),
            targeted: true,
            delay_ms: js::ms(self.delay),
            settle_ms: None,
        });
        api.log(
            LogNote::new("vault_checkpoint")
                .s("what", "restore")
                .s("checkpoint", id)
                .i("bubble", bubble as i64)
                .at(link),
        );
    }
}

impl Feature for VaultSpine {
    fn name(&self) -> &'static str {
        "vault_spine"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::Command { name, args } if name == "vault_checkpoint" => {
                if let Some(c) = args.first().and_then(|s| js::int_text(s)) {
                    let id = args.get(1).filter(|s| !s.is_empty()).cloned();
                    self.held.insert(c, id);
                }
            }
            InstanceEvent::BubbleEntered { bubble, .. } => {
                self.fire(None, Some(*bubble as i64), api)
            }
            InstanceEvent::Spawned { link, .. } => self.restore(*link, api),
            InstanceEvent::Custom { .. } => {
                if let Some((BEAT, b)) = ev.payload::<BeatFired>() {
                    let name = b.name.clone();
                    self.fire(Some(&name), None, api);
                }
            }
            _ => {}
        }
    }
}

/// vault_spine `_beat_tick` GUARD: a due beat with "only_in_bubble" N is dropped (with this line) while its member is in another bubble.
pub fn only_in_bubble_drop(beat_name: &str, beat: &Value, here: Option<i64>) -> Option<LogNote> {
    let want = beat
        .get("only_in_bubble")
        .filter(|v| !v.is_null())
        .and_then(js::int)?;
    let here = here?;
    (here != want).then(|| {
        LogNote::new("vault_checkpoint")
            .s("what", "dropped")
            .s("beat", beat_name)
            .s(
                "why",
                format!("the client is in bubble {here}, the beat is for bubble {want}"),
            )
    })
}
