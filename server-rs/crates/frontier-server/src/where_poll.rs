//! moon_infiltrate_x360 `_ask` / `poll` (X1 for X3's infiltrate feature, board 2026-10-28 06:22Z): the members' positions read from
//! their Xenia over the notice hub. The instance publishes world event "where_poll" {account_ids, period_s, owner, timeout_s} whenever
//! its polled set or period changes (empty account_ids = stop). Each polled console gets a hub request "where" (Hub.request_for_player);
//! the answer goes into the account's instance as Command::Feature{name: "where", args: [account_id, x, y, z]} ([account_id] when
//! the read failed or timed out), and the next request follows period_s after the answer. A console without a notice connection is
//! asked again on the next round (the Python's "the next tick starts a loop again").

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use frontier_instance::{Command, WorldEvent};
use frontier_shell::accounts::AccountLookup;
use frontier_shell::NoticeHub;
use serde_json::Value as J;

/// Delivers a command into the instance of a host id (HostService::command).
pub type CommandFn = Arc<dyn Fn(u64, Command) -> bool + Send + Sync>;
/// The host id of the instance an account is in.
pub type HostOfFn = Arc<dyn Fn(i64) -> Option<u64> + Send + Sync>;

#[derive(Clone, Debug, PartialEq)]
struct Poll {
    period_s: f64,
    timeout_s: f64,
    /// bumped on every change: a loop of an older generation ends
    gen: u64,
}

pub struct WherePoller {
    hub: NoticeHub,
    accounts: Arc<dyn AccountLookup>,
    host_of: HostOfFn,
    command: CommandFn,
    /// (owner, account) -> the poll
    polls: Mutex<HashMap<(String, i64), Poll>>,
    gen: Mutex<u64>,
    rt: tokio::runtime::Handle,
}

impl WherePoller {
    pub fn new(
        hub: NoticeHub,
        accounts: Arc<dyn AccountLookup>,
        host_of: HostOfFn,
        command: CommandFn,
        rt: tokio::runtime::Handle,
    ) -> Arc<WherePoller> {
        Arc::new(WherePoller {
            hub,
            accounts,
            host_of,
            command,
            polls: Mutex::new(HashMap::new()),
            gen: Mutex::new(0),
            rt,
        })
    }

    /// One "where_poll" event: the owner's set is replaced.
    pub fn on_poll(self: &Arc<Self>, fields: &J) {
        let owner = fields
            .get("owner")
            .and_then(J::as_str)
            .unwrap_or("")
            .to_string();
        let period_s = fields
            .get("period_s")
            .and_then(J::as_f64)
            .unwrap_or(1.0)
            .max(0.1);
        let timeout_s = fields
            .get("timeout_s")
            .and_then(J::as_f64)
            .unwrap_or(2.0)
            .max(0.1);
        let ids: Vec<i64> = fields
            .get("account_ids")
            .and_then(J::as_array)
            .map(|a| a.iter().filter_map(J::as_i64).collect())
            .unwrap_or_default();
        let gen = {
            let mut g = self.gen.lock().unwrap_or_else(|p| p.into_inner());
            *g += 1;
            *g
        };
        let started: Vec<i64> = {
            let mut p = self.polls.lock().unwrap_or_else(|p| p.into_inner());
            p.retain(|(o, _), _| *o != owner);
            for a in &ids {
                p.insert(
                    (owner.clone(), *a),
                    Poll {
                        period_s,
                        timeout_s,
                        gen,
                    },
                );
            }
            ids.clone()
        };
        for a in started {
            self.ask(owner.clone(), a, gen);
        }
    }

    fn current(&self, owner: &str, account: i64, gen: u64) -> Option<Poll> {
        self.polls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&(owner.to_string(), account))
            .filter(|p| p.gen == gen)
            .cloned()
    }

    fn later(self: &Arc<Self>, owner: String, account: i64, gen: u64, after: f64) {
        let w: Weak<WherePoller> = Arc::downgrade(self);
        self.rt.spawn(async move {
            tokio::time::sleep(Duration::from_secs_f64(after)).await;
            if let Some(me) = w.upgrade() {
                me.ask(owner, account, gen);
            }
        });
    }

    /// `_ask`: one request; the answer (or the time-out) goes into the instance, then the next request after period_s.
    fn ask(self: &Arc<Self>, owner: String, account: i64, gen: u64) {
        let Some(poll) = self.current(&owner, account, gen) else {
            return;
        };
        let Some(xuid) = self.accounts.owner(account).map(|o| o.xuid) else {
            self.later(owner, account, gen, poll.period_s);
            return;
        };
        let me = Arc::downgrade(self);
        let (o2, period) = (owner.clone(), poll.period_s);
        let cb: frontier_shell::notice_hub::ReplyFn = Box::new(move |msg: Option<J>| {
            let Some(me) = me.upgrade() else {
                return;
            };
            if me.current(&o2, account, gen).is_none() {
                return;
            }
            let pos = msg
                .as_ref()
                .filter(|m| m.get("ok") == Some(&J::Bool(true)))
                .and_then(|m| {
                    Some((
                        m.get("x")?.as_f64()?,
                        m.get("y")?.as_f64()?,
                        m.get("z")?.as_f64()?,
                    ))
                });
            if msg.is_some() {
                me.deliver(account, pos);
            }
            me.later(o2, account, gen, period);
        });
        let n = self.hub.request(
            &xuid,
            "where",
            None,
            Some(cb),
            Duration::from_secs_f64(poll.timeout_s),
        );
        if n == 0 {
            self.later(owner, account, gen, poll.period_s);
        }
    }

    /// The read into the account's instance: Command::Feature "where" [account_id, x, y, z] or [account_id].
    pub fn deliver(&self, account: i64, pos: Option<(f64, f64, f64)>) -> bool {
        let Some(host) = (self.host_of)(account) else {
            return false;
        };
        (self.command)(
            host,
            Command::Feature {
                name: "where".into(),
                args: where_args(account, pos),
            },
        )
    }
}

/// Subscribes the poller to the bus's "where_poll" events.
pub fn route(
    bus: &frontier_actor::EventBus<WorldEvent>,
    poller: Arc<WherePoller>,
) -> frontier_actor::Subscription {
    let r = frontier_actor::Recipient::from_sink("where_poll", move |ev: WorldEvent| {
        if let WorldEvent::Custom { topic, data } = &ev {
            if topic == "where_poll" {
                if let frontier_instance::Record::Other(o) = data {
                    if let Some(f) = o.0.downcast_ref::<J>() {
                        poller.on_poll(f);
                    }
                }
            }
        }
    });
    bus.subscribe_filtered(
        r,
        |ev| matches!(ev, WorldEvent::Custom { topic, .. } if topic == "where_poll"),
    )
}

/// The "where" command's args: [account_id, x, y, z], or [account_id] for no body / a failed read.
pub fn where_args(account: i64, pos: Option<(f64, f64, f64)>) -> Vec<String> {
    let mut args = vec![account.to_string()];
    if let Some((x, y, z)) = pos {
        args.extend([x.to_string(), y.to_string(), z.to_string()]);
    }
    args
}

#[cfg(test)]
mod tests {
    #[test]
    fn args() {
        assert_eq!(
            super::where_args(7, Some((1.5, -2.0, 30.25))),
            ["7", "1.5", "-2", "30.25"]
        );
        assert_eq!(super::where_args(7, None), ["7"]);
        // infiltrate parses them back as floats
        assert_eq!("-2".parse::<f64>().unwrap(), -2.0);
    }
}
