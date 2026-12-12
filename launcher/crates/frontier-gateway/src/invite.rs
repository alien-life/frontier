//! Fireteam invites for one connected console (PLAN_LAUNCHER M2, NOTES_M2_SERVER section 5, option B): a long poll of the game
//! server's invite broker for this console's XUID; each invite is pushed to the launcher as `Control::Invite`; the launcher's
//! `InviteAck` is posted back to the broker as `POST /v1/ack`. The task ends when the control stream does.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use frontier_proto::frames::Control;
use tokio::sync::mpsc;

use crate::broker::{self, BrokerCfg, INVITE_LEN, WAIT_S};
use crate::Shared;

/// How long the launcher may take to answer an offer before the gateway stops waiting for it.
const ANSWER_WAIT: Duration = Duration::from_secs(30);
/// The broker starts with the server's first console (fireteam_x360 installs its layer on the first BAP link), so a poll before
/// that gets "no route": retried at most every 5 s, so a guest is not held back by a long back-off.
const MAX_BACKOFF: Duration = Duration::from_secs(5);

/// Checks the broker is reachable (`/healthz`, no token) and logs it. Called once at start-up.
pub async fn probe(cfg: BrokerCfg) {
    match broker::request(cfg.addr, "GET", "/healthz", None, None, Duration::from_secs(8)).await {
        Ok(r) if r.status == 200 => tracing::info!(broker = %cfg.addr, "invite: broker reachable"),
        Ok(r) => tracing::warn!(broker = %cfg.addr, status = r.status, "invite: broker answered /healthz with an unexpected status"),
        Err(e) => tracing::info!(broker = %cfg.addr, error = %e, "invite: broker not up yet (it starts with the first console on the server); polling it"),
    }
}

/// The inviter's XUID is the second big-endian u64 of the XINVITE_INFO (the first is the invitee's).
pub fn inviter_xuid(inv: &[u8]) -> Option<String> {
    let b: [u8; 8] = inv.get(8..16)?.try_into().ok()?;
    Some(format!("{:016X}", u64::from_be_bytes(b)))
}

/// Serves the invites of one console until its control stream ends (`out` closed) or the broker is not configured.
/// `acks` carries the launcher's answers: (ok, detail).
pub async fn run(xuid: String, shared: Arc<Shared>, out: mpsc::Sender<Control>, mut acks: mpsc::Receiver<(bool, String)>) {
    let Some(cfg) = shared.broker.clone() else { return };
    let mut etag: Option<String> = None;
    let mut backoff = Duration::from_secs(1);
    let mut last_reason = String::new();
    loop {
        let path = match &etag {
            Some(e) => format!("/v1/invite?wait={WAIT_S}&etag={e}"),
            None => format!("/v1/invite?wait={WAIT_S}"),
        };
        let token = broker::token_for(&cfg.secret, &xuid);
        let res = broker::request(cfg.addr, "GET", &path, Some(&token), None, Duration::from_secs(WAIT_S + 15)).await;
        let r = match res {
            Ok(r) => r,
            Err(e) => {
                if e != last_reason {
                    tracing::warn!(xuid = %xuid, error = %e, "invite: broker request failed; retrying");
                    last_reason = e;
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(MAX_BACKOFF);
                continue;
            }
        };
        backoff = Duration::from_secs(1);
        match r.status {
            204 => last_reason.clear(), // the wait ran out with nothing new: poll again
            200 => {
                let v: serde_json::Value = match serde_json::from_slice(&r.body) {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!(xuid = %xuid, error = %e, "invite: broker sent unreadable JSON");
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        continue;
                    }
                };
                let new_etag = v["etag"].as_str().unwrap_or_default().to_string();
                let inv = match v["invite_b64"].as_str().map(|s| base64::engine::general_purpose::STANDARD.decode(s)) {
                    Some(Ok(b)) if b.len() == INVITE_LEN && !new_etag.is_empty() => b,
                    _ => {
                        tracing::warn!(xuid = %xuid, "invite: broker invite is not {INVITE_LEN} bytes or has no etag; ignored");
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        continue;
                    }
                };
                let host = inviter_xuid(&inv).and_then(|x| shared.registry.tag_for_xuid(&x));
                let hex = broker::hex(&inv);
                if out.send(Control::Invite { xinvite_hex: hex, host: host.clone() }).await.is_err() {
                    return;
                }
                tracing::info!(xuid = %xuid, etag = %new_etag, host = host.as_deref().unwrap_or("-"), "invite: offered {xuid} etag={new_etag} host={}", host.as_deref().unwrap_or("-"));
                last_reason.clear();
                match tokio::time::timeout(ANSWER_WAIT, acks.recv()).await {
                    Ok(Some((ok, detail))) => {
                        let state = if ok { "taken" } else { "failed" };
                        let body = serde_json::json!({ "etag": new_etag, "state": state }).to_string();
                        let ack_token = broker::token_for(&cfg.secret, &xuid);
                        let status = match broker::request(cfg.addr, "POST", "/v1/ack", Some(&ack_token), Some(body.as_bytes()), Duration::from_secs(10)).await {
                            Ok(a) => a.status.to_string(),
                            Err(e) => format!("error: {e}"),
                        };
                        tracing::info!(xuid = %xuid, etag = %new_etag, state, detail = %detail, broker_status = %status, "invite: acked {xuid} etag={new_etag} state={state} ({detail}) broker={status}");
                        if ok {
                            etag = Some(new_etag);
                        } else {
                            // the launcher could not take it: the broker may offer it again
                            etag = None;
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        }
                    }
                    Ok(None) => return,
                    Err(_) => {
                        tracing::warn!(xuid = %xuid, etag = %new_etag, "invite: the launcher did not answer {new_etag} within {}s", ANSWER_WAIT.as_secs());
                        etag = Some(new_etag);
                    }
                }
            }
            _ => {
                // a refusal: {ok:false, reason, ...}; log the reason once per change, then poll again
                let reason = serde_json::from_slice::<serde_json::Value>(&r.body)
                    .ok()
                    .and_then(|v| v["reason"].as_str().map(str::to_string))
                    .unwrap_or_else(|| format!("http {}", r.status));
                if reason != last_reason {
                    tracing::info!(xuid = %xuid, reason = %reason, "invite: {xuid} not offered: {reason}");
                    last_reason = reason;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}
