//! KBM's server side (research/kbm/PLAN_KBM.md 3.5 / D2; the KBM session's contract, relayed by the orchestrator 2026-10-28): the
//! client says which input it plays with, on the NOTICE link, as an unsolicited event line
//!     {"event": "input_mode", "mode": "kbm" | "pad"}
//! sent on every device change and again about once a minute (every 1800 frames), so a reconnected link learns it. No hello cap. The
//! player is the connection's (SRX1 / hello), as for every notice event. The Python server has no handler (notice_x360 counted it as
//! event_unrouted): there is no Python twin; staging runs this.
//!
//! Kept per player in memory (dropped when the player has no notice connection left), logged on CHANGE (`input_mode` note: xuid,
//! mode, was), published on the event bus as the custom world event "input_mode" {xuid, account_id, mode} for the roster and the
//! Crucible, and readable through [`InputModes::mode`]. Mixed input is allowed: nothing is enforced. Nothing heard = pad.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use frontier_actor::EventBus;
use frontier_instance::{OpaqueValue, Record, WorldEvent};
use serde_json::{json, Value};

use crate::admin::LogFn;
use crate::hub::{hex16, Hub};

pub const EVENT: &str = "input_mode";
/// The world event topic (custom, JSON fields).
pub const TOPIC: &str = "input_mode";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum InputMode {
    #[default]
    Pad,
    Kbm,
}

impl InputMode {
    pub fn parse(s: &str) -> Option<InputMode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "kbm" => Some(InputMode::Kbm),
            "pad" => Some(InputMode::Pad),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            InputMode::Pad => "pad",
            InputMode::Kbm => "kbm",
        }
    }
    /// The short tag others see (roster entry, Crucible name suffix): "KB" / "PAD".
    pub fn tag(&self) -> &'static str {
        match self {
            InputMode::Pad => "PAD",
            InputMode::Kbm => "KB",
        }
    }
}

/// Resolves a XUID to its account id (the WorldServer's book), for the bus event.
pub type AccountOf = Arc<dyn Fn(&str) -> Option<i64> + Send + Sync>;

/// Every player's current input mode. Cheap to clone.
#[derive(Clone)]
pub struct InputModes {
    inner: Arc<Inner>,
}

struct Inner {
    modes: RwLock<HashMap<String, InputMode>>,
    hub: Arc<dyn Hub>,
    log: LogFn,
    bus: Option<EventBus<WorldEvent>>,
    account_of: AccountOf,
}

/// The custom world event for a mode change.
pub fn world_event(xuid: &str, account_id: Option<i64>, mode: InputMode) -> WorldEvent {
    WorldEvent::Custom {
        topic: TOPIC.into(),
        data: Record::Other(OpaqueValue(Arc::new(
            json!({"xuid": xuid, "account_id": account_id, "mode": mode.as_str()}),
        ))),
    }
}

/// The fields of an "input_mode" world event: (xuid, account_id, mode).
pub fn from_event(ev: &WorldEvent) -> Option<(String, Option<i64>, InputMode)> {
    let WorldEvent::Custom {
        topic,
        data: Record::Other(o),
    } = ev
    else {
        return None;
    };
    if topic != TOPIC {
        return None;
    }
    let v = o.0.downcast_ref::<Value>()?;
    Some((
        v.get("xuid")?.as_str()?.to_string(),
        v.get("account_id").and_then(Value::as_i64),
        InputMode::parse(v.get("mode")?.as_str()?)?,
    ))
}

impl InputModes {
    pub fn new(
        hub: Arc<dyn Hub>,
        log: LogFn,
        bus: Option<EventBus<WorldEvent>>,
        account_of: AccountOf,
    ) -> InputModes {
        InputModes {
            inner: Arc::new(Inner {
                modes: RwLock::new(HashMap::new()),
                hub,
                log,
                bus,
                account_of,
            }),
        }
    }

    /// The notice event `{"event": "input_mode", "mode"}` from `player`'s connection.
    pub fn on_event(&self, player: &str, msg: &Value) {
        let Some(x) = hex16(player) else { return };
        let Some(mode) = msg
            .get("mode")
            .and_then(Value::as_str)
            .and_then(InputMode::parse)
        else {
            (self.inner.log)(
                EVENT,
                vec![
                    ("xuid".into(), json!(x)),
                    ("refused".into(), json!(true)),
                    (
                        "mode".into(),
                        json!(msg.get("mode").map(|v| v
                            .to_string()
                            .chars()
                            .take(32)
                            .collect::<String>())),
                    ),
                ],
            );
            return;
        };
        let was = {
            let Ok(mut m) = self.inner.modes.write() else {
                return;
            };
            m.insert(x.clone(), mode)
        };
        if was == Some(mode) {
            return;
        }
        let account = (self.inner.account_of)(&x);
        (self.inner.log)(
            EVENT,
            vec![
                ("xuid".into(), json!(x)),
                ("mode".into(), json!(mode.as_str())),
                ("was".into(), json!(was.map(|w| w.as_str()))),
                ("account_id".into(), json!(account)),
            ],
        );
        if let Some(bus) = &self.inner.bus {
            bus.publish(world_event(&x, account, mode));
        }
    }

    /// The player's mode: pad when nothing was heard or the player has no notice connection now.
    pub fn mode(&self, xuid: &str) -> InputMode {
        let x = xuid.trim().to_ascii_uppercase();
        if self.inner.hub.connections(&x) == 0 {
            return InputMode::Pad;
        }
        self.inner
            .modes
            .read()
            .ok()
            .and_then(|m| m.get(&x).copied())
            .unwrap_or_default()
    }

    /// Every connected player whose mode was heard.
    pub fn all(&self) -> Vec<(String, InputMode)> {
        let mut v: Vec<(String, InputMode)> = self
            .inner
            .modes
            .read()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), *v)).collect())
            .unwrap_or_default();
        v.retain(|(x, _)| self.inner.hub.connections(x) > 0);
        v.sort();
        v
    }

    /// Drops the players without a notice connection (b: "dropped on disconnect"). -> how many. A dropped player back to pad is
    /// published, so readers of the bus see it too.
    pub fn prune(&self) -> usize {
        let gone: Vec<(String, InputMode)> = {
            let Ok(mut m) = self.inner.modes.write() else {
                return 0;
            };
            let gone: Vec<(String, InputMode)> = m
                .iter()
                .filter(|(x, _)| self.inner.hub.connections(x) == 0)
                .map(|(x, v)| (x.clone(), *v))
                .collect();
            for (x, _) in &gone {
                m.remove(x);
            }
            gone
        };
        for (x, was) in &gone {
            (self.inner.log)(
                EVENT,
                vec![
                    ("xuid".into(), json!(x)),
                    ("mode".into(), Value::Null),
                    ("was".into(), json!(was.as_str())),
                    ("why".into(), json!("disconnected")),
                ],
            );
            if *was != InputMode::Pad {
                if let Some(bus) = &self.inner.bus {
                    bus.publish(world_event(x, (self.inner.account_of)(x), InputMode::Pad));
                }
            }
        }
        gone.len()
    }
}
