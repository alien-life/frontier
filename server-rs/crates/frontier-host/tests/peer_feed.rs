//! The peer_watch feed (frontier_host::peer, X4's request): a member's kind 21 reaches the feed as its merged transfer record, other
//! kinds as Other at most once a second, and the instance's end as forget.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use frontier_host::peer::{PeerFeed, PeerMemberInfo, PeerObs};
use frontier_host::Collect;
use serde_json::json;

#[derive(Default)]
struct Feed(Mutex<Vec<(u64, PeerMemberInfo, PeerObs, usize)>>);

impl PeerFeed for Feed {
    fn observe(
        &self,
        h: u64,
        me: &PeerMemberInfo,
        obs: &PeerObs,
        members: &[PeerMemberInfo],
        _now: f64,
    ) {
        self.0
            .lock()
            .unwrap()
            .push((h, me.clone(), obs.clone(), members.len()));
    }
    fn forget(&self, _h: u64) {}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transfer_records_reach_the_feed() {
    let sink = Arc::new(Collect::default());
    let svc = service(fixture_settings(json!({"ah_shared_instance": true})), sink);
    let feed = Arc::new(Feed::default());
    assert!(svc.set_peer_feed(feed.clone()));
    let mut a = Console::new(1, 1, 601, Some("0009F10000000259"));
    let m = a.manager_request(40);
    svc.on_message(a.dyn_link(), &m);
    let h = u64::from_be_bytes(a.take()[0].body[1..9].try_into().unwrap());
    let j = a.join(h);
    svc.on_message(a.dyn_link(), &j);
    until("joined", || a.received() >= 5).await;
    let t = a.transfer(8 << 3, 7 << 3, 3, 2);
    svc.on_message(a.dyn_link(), &t);
    until("the transfer observed", || {
        feed.0
            .lock()
            .unwrap()
            .iter()
            .any(|o| matches!(o.2, PeerObs::Transfer(..)))
    })
    .await;
    let g = feed.0.lock().unwrap();
    let o = g
        .iter()
        .find(|o| matches!(o.2, PeerObs::Transfer(..)))
        .unwrap();
    assert_eq!(o.0, h);
    assert_eq!(o.2, PeerObs::Transfer(Some(64), Some(56), Some(2), Some(3)));
    assert_eq!(o.1.player.as_deref(), Some("0009F10000000259"));
    assert_eq!(o.3, 1);
}
