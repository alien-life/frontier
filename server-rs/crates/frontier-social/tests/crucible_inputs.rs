//! KBM D2: the Crucible line "CRUCIBLE: Name [KB] / Name [PAD]" to each member of a PvP instance when its members or their input modes
//! change (chat cap -> a private server chat line, else a notice); nothing for a patrol; nothing again while unchanged.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use frontier_social::chat::{self, Chat};
use frontier_social::facts::{AccountView, CharacterView};
use frontier_social::hub::Hub;
use frontier_social::input_mode::InputModes;
use frontier_social::notices::CrucibleInputs;
use serde_json::{json, Value};

#[test]
fn crucible_shows_input_modes() {
    let (a, b) = ("0009000000D40001", "0009000000D40002");
    let world: Shared = Arc::new(Mutex::new(World {
        clock: 1000.0,
        pvp: vec![46],
        ..World::default()
    }));
    {
        let mut g = world.lock().unwrap();
        for (i, (x, n)) in [(a, "Ann"), (b, "Bob")].iter().enumerate() {
            g.accounts.push(AccountView {
                account_id: i as i64 + 1,
                xuid: x.to_string(),
                characters: vec![CharacterView {
                    id: 10 + i as i64,
                    name: Some(n.to_string()),
                    ..CharacterView::default()
                }],
            });
            let c = g.conns.entry(x.to_string()).or_default();
            c.conns.push(false);
        }
        g.conns.get_mut(a).unwrap().caps = ["chat".to_string()].into();
        g.insts.push(Inst {
            id: 1,
            key: json!(["activity", 46]),
            host_id: 0x46,
            age: 0.0,
            created: None,
            members: vec![],
        });
        g.insts.push(Inst {
            id: 2,
            key: json!(["activity", 40]),
            host_id: 0x40,
            age: 0.0,
            created: None,
            members: vec![],
        });
        g.add(&json!(["activity", 46]), a, Some(1), None);
        g.add(&json!(["activity", 46]), b, Some(1), None);
    }
    let hub: Arc<dyn Hub> = Arc::new(FakeHub(world.clone()));
    let nolog = Arc::new(|_n: &str, _f: Vec<(String, Value)>| {});
    let bap = json!({"xdr_chat": {}}).as_object().cloned().unwrap();
    let chat = Chat::new(
        chat::config(Some(&bap)).unwrap(),
        bap.clone(),
        hub.clone(),
        Arc::new(Facts(world.clone())),
        Arc::new(SimEnv(world.clone())),
        nolog.clone(),
        Some((
            std::env::temp_dir().join("x4_ci_mutes.json"),
            std::env::temp_dir().join("x4_ci_chat"),
        )),
    );
    let modes = InputModes::new(hub.clone(), nolog.clone(), None, Arc::new(|_x: &str| None));
    let ci = CrucibleInputs::new(
        Arc::new(Facts(world.clone())),
        hub.clone(),
        modes.clone(),
        Some(chat),
        nolog,
    );
    modes.on_event(a, &json!({"event": "input_mode", "mode": "kbm"}));
    assert_eq!(ci.tick(), 2);
    let sent: Vec<Value> = std::mem::take(&mut world.lock().unwrap().sent);
    assert_eq!(sent[0][1]["type"], "chat");
    assert_eq!(sent[0][1]["text"], "CRUCIBLE: Ann [KB] / Bob [PAD]");
    assert_eq!(sent[1][1]["type"], "show");
    assert_eq!(sent[1][1]["sub"], "Ann [KB] / Bob [PAD]");
    ci.mark();
    assert_eq!(ci.tick(), 0, "unchanged: nothing again");
    modes.on_event(b, &json!({"event": "input_mode", "mode": "kbm"}));
    ci.mark();
    assert_eq!(ci.tick(), 2);
    assert_eq!(
        world.lock().unwrap().sent[0][1]["text"],
        "CRUCIBLE: Ann [KB] / Bob [KB]"
    );
}

/// Y2 (L1 10:53Z, runs/20261028T103039Z-l1rtb2-srv): a shared PATROL instance (row 40) whose member leaves gets no Crucible line, and
/// without the chat layer the line names the players as chat_x360 `name_of` does (the character's name, else "Guardian <last 4>"),
/// never by XUID.
#[test]
fn patrol_gets_nothing_and_names_without_the_chat_layer() {
    let (a, b, c) = ("0009000000D40001", "0009000000D40002", "0009000000D40003");
    let world: Shared = Arc::new(Mutex::new(World {
        clock: 1000.0,
        pvp: vec![44, 46],
        ..World::default()
    }));
    {
        let mut g = world.lock().unwrap();
        for (i, (x, n)) in [(a, "Ann"), (b, "Bob")].iter().enumerate() {
            g.accounts.push(AccountView {
                account_id: i as i64 + 1,
                xuid: x.to_string(),
                characters: vec![CharacterView {
                    id: 10 + i as i64,
                    name: Some(n.to_string()),
                    ..CharacterView::default()
                }],
            });
        }
        for x in [a, b, c] {
            g.conns.entry(x.to_string()).or_default().conns.push(false);
        }
        for (id, row) in [(1u64, 40i64), (2, 44)] {
            g.insts.push(Inst {
                id,
                key: json!(["activity", row]),
                host_id: 0x100 + id,
                age: 0.0,
                created: None,
                members: vec![],
            });
        }
        g.add(&json!(["activity", 40]), a, Some(7), None);
        g.add(&json!(["activity", 40]), c, Some(7), None);
    }
    let hub: Arc<dyn Hub> = Arc::new(FakeHub(world.clone()));
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let l2 = lines.clone();
    let log = Arc::new(move |n: &str, _f: Vec<(String, Value)>| {
        l2.lock().unwrap().push(n.to_string())
    });
    let modes = InputModes::new(hub.clone(), log.clone(), None, Arc::new(|_x: &str| None));
    let ci = CrucibleInputs::new(Arc::new(Facts(world.clone())), hub, modes.clone(), None, log);
    // the patrol: a member leaves (the l1rtb2 case), a mode changes -> nothing at all
    assert_eq!(ci.tick(), 0);
    world.lock().unwrap().insts[0].members.retain(|m| m.0 != a);
    ci.mark();
    modes.on_event(c, &json!({"event": "input_mode", "mode": "pad"}));
    ci.mark();
    assert_eq!(ci.tick(), 0, "a patrol row is not a Crucible row");
    assert!(world.lock().unwrap().sent.is_empty());
    assert!(!lines.lock().unwrap().iter().any(|n| n == "crucible_notice"));
    // a Crucible instance with no chat layer: a notice naming the players, no XUID
    {
        let mut g = world.lock().unwrap();
        g.add(&json!(["activity", 44]), b, Some(1), None);
        g.add(&json!(["activity", 44]), c, Some(1), None);
    }
    ci.mark();
    assert_eq!(ci.tick(), 2);
    let sent: Vec<Value> = std::mem::take(&mut world.lock().unwrap().sent);
    assert_eq!(sent[0][1]["type"], "show");
    assert_eq!(sent[0][1]["sub"], "Bob [PAD] / Guardian 0003 [PAD]");
    assert!(!sent.iter().any(|s| s[1].to_string().contains(c)), "{sent:?}");
}
