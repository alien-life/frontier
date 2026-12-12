//! SP4 shared loot (activityhost `_loot_share` + loot.post's copies): the scope a kill's share takes.

use frontier_instance::{LootEvent, LootShare, LootSource, ShareScope, SlotKey};
use frontier_world::loot::{share_targets, LootConfig};
use serde_json::json;

fn event(scope: ShareScope, slot: Option<SlotKey>) -> LootEvent {
    LootEvent {
        character_id: 1,
        source: LootSource::SquadKill {
            slot,
            count: 1,
            alive: None,
            was: None,
            unclaimed: false,
            victim_label: None,
            bubble: None,
            scenario: None,
        },
        nonce: None,
        share: Some(LootShare {
            scope,
            boss_scope: ShareScope::Instance,
            bubble: Some(4),
            bubble_members: vec![2],
            instance_members: vec![2, 3, 1],
            kill_xp_all: false,
        }),
    }
}

#[test]
fn scope_by_policy_and_table() {
    let mut cfg = LootConfig::default();
    assert_eq!(
        share_targets(&cfg, &event(ShareScope::Killer, None)),
        vec![]
    );
    let b = share_targets(&cfg, &event(ShareScope::Bubble, None));
    assert_eq!(
        b,
        vec![(
            2,
            json!({"from": 1, "scope": "bubble", "boss": false, "xp": false})
        )]
    );
    let i = share_targets(&cfg, &event(ShareScope::Instance, None));
    assert_eq!(i.iter().map(|x| x.0).collect::<Vec<_>>(), vec![2, 3]);
    // a boss table on the squad: boss_scope, xp shared
    cfg.tables
        .insert("boss_t".into(), json!({"boss": true, "xp": 900}));
    let mut sq = serde_json::Map::new();
    sq.insert("kill".into(), json!("boss_t"));
    cfg.squads.insert((0xECF574B5, 1, 28), sq);
    let slot = SlotKey {
        bundle: 0xECF574B5,
        kind: 1,
        index: 28,
    };
    let t = share_targets(&cfg, &event(ShareScope::Killer, Some(slot)));
    assert_eq!(
        t[0].1,
        json!({"from": 1, "scope": "instance", "boss": true, "xp": true})
    );
    assert_eq!(t.len(), 2);
}
