//! BAP control: the link-level messages handlers/bap.py answers itself on a gateway link (`_builtin` + `_answer`), with
//! W1's `bap::link` helpers. Registered in the TypeRouter for its types and as the router's fallback: a message no
//! service takes is answered the Python's way (default_reply silence: a `bap_reply` note mode "silence", the request
//! left unanswered for the reply-order rule) - not `unmatched`, which the Python writes only without a bap-gateway rule.
//!
//! | BAP type | answer | Python |
//! |---|---|---|
//! | 0x17 acct_id_trans | 0x18: the request's header and ids, one u64 account id per id (the 360's 8-byte XUIDs widened, X82) | `_acct_reply` (+ bap_x360.py) |
//! | 0x12 client_config | 0x13: nanopb {1: the request's u64, 2: client_config_version [, 3: client_config_hex]} | `_config_reply` |
//! | 0x10 ahp | 0x11: host id, ah_address, 0, ah_port | activityhost.py `resolve_reply` |
//! | 0x0C / 0x0E sub / unsub | 0x0D / 0x0F status 200 (STAND-IN until the WorldServer service registers these types: no account snapshot push) | worldserver.py `on_subscribe` |
//! | 0x03 goodbye, anything else | nothing (a notification, or default_reply silence) | `_answer` |
//!
//! Sign-in (0x19, 0x79, 0x12E, 0xFA) and the client's error reports (0xAB) are W1's SignInServer's, in the link actor.
//! On an activity-host link only 0x06 / 0x08 are answered (bap.py `_builtin`); everything else here is silence.

use std::sync::Arc;

use frontier_connect::bap::link::{
    acct_reply, auto_account_id, config_reply, AcctLookup, M_ACCT_REQ, M_AHP_REQ, M_CONFIG_REQ,
};
use frontier_connect::bap::OutMessage;
use frontier_connect::note::opt;
use frontier_connect::settings::{int, int0};
use frontier_connect::{hex, Note};
use serde_json::Value;
use tokio::sync::watch;

use crate::accounts::AccountLookup;
use crate::config::{RuleSettings, Settings};
use crate::link::LinkHandle;
use crate::log::Logger;
use crate::services::Service;
use crate::wire::{BapMessage, ReplySource, Role};

pub const M_GOODBYE: u16 = 0x03;
pub const M_SUB_REQ: u16 = 0x0C;
pub const M_UNSUB_REQ: u16 = 0x0E;

/// The types BAP control answers (register it for these; it is also the router's fallback).
pub const BAP_CONTROL_TYPES: [u16; 6] = [
    M_GOODBYE,
    M_AHP_REQ,
    M_CONFIG_REQ,
    M_ACCT_REQ,
    M_SUB_REQ,
    M_UNSUB_REQ,
];

/// activityhost.py DEFAULTS
const AH_ADDRESS: &str = "198.19.0.2";
const AH_PORT: i64 = 7600;
/// activityhost.py BASIS["resolve"]
const BASIS_RESOLVE: &str = "reply layout executed on the client's decoder and resolver handler";

pub struct BapControl {
    settings: watch::Receiver<Arc<Settings>>,
    accounts: Arc<dyn AccountLookup>,
    log: Logger,
}

impl BapControl {
    pub fn new(
        settings: watch::Receiver<Arc<Settings>>,
        accounts: Arc<dyn AccountLookup>,
        log: Logger,
    ) -> BapControl {
        BapControl {
            settings,
            accounts,
            log,
        }
    }

    fn note(&self, link: &LinkHandle, n: Note) {
        self.log.note_w1(link.conn(), n);
    }

    /// handlers/bap.py `_acct_reply`'s per-id source order.
    fn lookup(&self, s: &RuleSettings<'_>, pid: &[u8; 36]) -> AcctLookup {
        if let Some(id) = self.accounts.account_id(pid) {
            return AcctLookup {
                account_id: id as u64,
                source: "account of this server process",
            };
        }
        match s.get("ws_account_id") {
            Some(v) if !v.is_null() && v.as_str() != Some("auto") => {
                return AcctLookup {
                    account_id: int0(v).unwrap_or(0) as u64,
                    source: "rule setting ws_account_id",
                }
            }
            _ => {}
        }
        match s.get("acct_id_unknown") {
            None => {}
            Some(Value::String(d)) if d == "derive" => {}
            Some(v) => {
                return AcctLookup {
                    account_id: int0(v).unwrap_or(0) as u64,
                    source: "rule setting acct_id_unknown",
                }
            }
        }
        AcctLookup {
            account_id: auto_account_id(pid),
            source: "derived (no login of this platform id yet)",
        }
    }

    /// activityhost.py `resolve_reply`.
    fn resolve(&self, s: &RuleSettings<'_>, payload: &[u8]) -> (Option<Vec<u8>>, Note) {
        let Ok(id) = <[u8; 8]>::try_from(payload) else {
            return (
                None,
                Note::new("ah_resolve")
                    .with("undecodable", hex(payload))
                    .with("hint", "BAP 0x10 is one u64 (8 bytes)"),
            );
        };
        let host_id = u64::from_be_bytes(id);
        let address = s.get("ah_address").map_or_else(
            || AH_ADDRESS.to_string(),
            |v| v.as_str().map_or_else(|| v.to_string(), str::to_string),
        );
        let port = s.get("ah_port").and_then(int).unwrap_or(AH_PORT);
        let octets: Vec<u8> = address
            .split('.')
            .map(|p| p.trim().parse::<u8>().unwrap_or(0))
            .collect();
        let mut body = host_id.to_be_bytes().to_vec();
        body.extend_from_slice(&octets);
        body.extend_from_slice(&0u16.to_be_bytes());
        body.extend_from_slice(&(port as u16).to_be_bytes());
        let n = Note::new("ah_resolve")
            .with("requested_host_id", host_id)
            .with("requested_host_hex", format!("0x{host_id:016X}"))
            .with("address", address)
            .with("port", port)
            .with("size", body.len())
            .with("basis", BASIS_RESOLVE)
            .with("body_hex", hex(&body))
            .with(
                "hint",
                "the client now connects to this address (in stub mode: to this server) and sends a hello of kind 2",
            );
        (Some(body), n)
    }
}

impl Service for BapControl {
    fn name(&self) -> &str {
        "bap-control"
    }

    fn handle(&self, link: &LinkHandle, msg: BapMessage) {
        let settings = self.settings.borrow().clone();
        let s = settings.bap();
        let h = msg.inbound.header;
        let payload = msg.payload();
        let silence = || {
            let _ = link.respond(&msg, Vec::new(), ReplySource::Unanswered);
        };
        if link.role() == Some(Role::ActivityHost) {
            return silence();
        }
        let body = match h.msg {
            M_ACCT_REQ if s.flag("acct_id_reply", true) => {
                acct_reply(payload, |pid| self.lookup(&s, pid))
            }
            M_CONFIG_REQ if s.flag("client_config_reply", true) => {
                let version = s.i64("client_config_version", 1).max(0) as u64;
                let blob = s
                    .get("client_config_hex")
                    .filter(|v| crate::config::truthy(v))
                    .and_then(Value::as_str)
                    .and_then(frontier_connect::unhex);
                config_reply(payload, version, blob.as_deref())
            }
            M_AHP_REQ if s.flag("ah_enabled", true) => {
                let (body, note) = self.resolve(&s, payload);
                body.map(|b| (b, note.clone())).or_else(|| {
                    self.note(link, note);
                    None
                })
            }
            M_SUB_REQ | M_UNSUB_REQ if s.flag("ws_enabled", true) => {
                return self.subscribe_stand_in(link, &msg);
            }
            _ => None,
        };
        match body {
            Some((b, note)) => {
                self.note(link, note);
                let _ = link.respond(&msg, vec![OutMessage::ok(&h, b)], ReplySource::Builtin);
            }
            None => silence(),
        }
    }
}

impl BapControl {
    /// worldserver.py `on_subscribe` without an account: the status answer only (the WorldServer service replaces this).
    fn subscribe_stand_in(&self, link: &LinkHandle, msg: &BapMessage) {
        let h = msg.inbound.header;
        let p = msg.payload();
        let unsubscribe = h.msg == M_UNSUB_REQ;
        if p.len() < 9 {
            self.note(
                link,
                Note::new("ws_subscribe")
                    .with("id", h.id)
                    .with("undecodable", hex(p))
                    .with("hint", "expected u8 family | u64 root"),
            );
            let _ = link.respond(msg, Vec::new(), ReplySource::Unanswered);
            return;
        }
        let family = p[0];
        let mut root = [0u8; 8];
        root.copy_from_slice(&p[1..9]);
        self.note(
            link,
            Note::new("ws_subscribe")
                .with("id", h.id)
                .with("unsubscribe", opt(unsubscribe.then_some(true)))
                .with("family", family)
                .with("root", u64::from_be_bytes(root))
                .with("root_is_account", false)
                .with("extra", opt((p.len() > 9).then(|| hex(&p[9..])))),
        );
        let (to, bap) = if unsubscribe {
            ("0x0E", "0x0F")
        } else {
            ("0x0C", "0x0D")
        };
        self.note(
            link,
            Note::new("ws_reply")
                .with("to", to)
                .with("id", h.id)
                .with("mode", "status")
                .with("bap", bap)
                .with("status", 200)
                .with(
                    "stand_in",
                    "frontier-shell BAP control: no WorldServer service registered for this type",
                ),
        );
        let _ = link.respond(
            msg,
            vec![OutMessage::ok(&h, Vec::new())],
            ReplySource::Engine,
        );
    }
}
