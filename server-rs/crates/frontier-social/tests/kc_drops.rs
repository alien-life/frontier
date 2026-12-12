//! KC-1 (research/chat/NOTES_KC1.md): boss kill counts and drop lines in the chat. Kill counts: raid_boss_kill / raid_complete /
//! nightfall_complete count per account, each player hears a grey note (a chat_ack with cid -1, why "note": the alpha.8 client draws its
//! msg as a grey line), /kc [player] lists them, a seed is a floor. Drops: an exotic / legendary in a loot grant, or an exotic out of a
//! decrypt, is a gold server line to the finder's instance only, not kept in the history; legendary-only lines are held past the burst.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use frontier_social::chat::{self, Chat};
use frontier_social::chat_cmd::{self, ChatCmd};
use frontier_social::facts::{AccountView, CharacterView};
use frontier_social::notices::LootGrant;
use serde_json::{json, Value};

type Calls = Arc<Mutex<Vec<(String, String, String, i64)>>>;
type Logs = Arc<Mutex<Vec<(String, Value)>>>;

const A: &str = "0009F10000000011";
const B: &str = "0009F10000000012"; // A's instance
const S: &str = "0009F10000000013"; // another instance
const N: &str = "0009F10000000014"; // A's instance, a client without the chat cap

struct T {
    w: Shared,
    c: Arc<Chat>,
    k: Arc<ChatCmd>,
    q: Calls,
    logs: Logs,
    dir: std::path::PathBuf,
}

fn setup(tag: &str, seed: Option<Value>) -> T {
    let world: Shared = Arc::new(Mutex::new(World {
        clock: 1_800_000_000.0,
        ..World::default()
    }));
    {
        let mut g = world.lock().unwrap();
        for (i, x) in [A, B, S, N].iter().enumerate() {
            g.accounts.push(AccountView {
                account_id: 100 + i as i64,
                xuid: x.to_string(),
                characters: vec![CharacterView {
                    id: 1000 + i as i64,
                    name: Some(format!("P{i}")),
                    class: Some(1),
                    level: Some(20),
                    selected_t: 1_799_999_000.0,
                    profile_t: 1_799_999_000.0,
                    session: None,
                }],
            });
            let c = g.conns.entry(x.to_string()).or_default();
            if *x != N {
                c.caps = ["chat".to_string()].into();
            }
            c.conns.push(true);
        }
        g.next_inst = 3;
        for (id, row) in [(1, 186), (2, 41)] {
            g.insts.push(Inst {
                id,
                key: json!(["activity", row]),
                host_id: 7,
                age: 0.0,
                created: Some(1_799_999_000.0 + id as f64),
                members: Vec::new(),
            });
        }
        for x in [A, B, N] {
            g.add(&json!(["activity", 186]), x, Some(1), None);
        }
        g.add(&json!(["activity", 41]), S, Some(1), None);
    }
    let dir = std::env::temp_dir().join(format!("kc1_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut bap = json!({
        "ws_state_file": dir.join("accounts.json"),
        "xdr_chat": {"channels": ["instance", "fireteam", "global"], "fireteam_keep_s": 600},
        "xdr_chat_cmd": {},
    })
    .as_object()
    .cloned()
    .unwrap();
    if let Some(s) = seed {
        bap.insert("xdr_kc_seed".into(), s);
    }
    let logs: Logs = Arc::default();
    let l2 = logs.clone();
    let log: frontier_social::admin::LogFn = Arc::new(move |n: &str, f: Vec<(String, Value)>| {
        let m: serde_json::Map<String, Value> = f.into_iter().collect();
        l2.lock().unwrap().push((n.to_string(), Value::Object(m)));
    });
    let (hub, facts, env) = (
        Arc::new(FakeHub(world.clone())),
        Arc::new(Facts(world.clone())),
        Arc::new(SimEnv(world.clone())),
    );
    let c = Chat::new(
        chat::config(Some(&bap)).unwrap(),
        bap.clone(),
        hub,
        facts.clone(),
        env,
        log.clone(),
        None,
    );
    let k = ChatCmd::new(
        chat_cmd::config(Some(&bap)).unwrap(),
        bap,
        c.clone(),
        None,
        facts,
        log,
    );
    let q: Calls = Arc::default();
    let q2 = q.clone();
    c.set_command_hook(Some(Arc::new(
        move |x: &str, ch: &str, t: &str, cid: i64| {
            q2.lock()
                .unwrap()
                .push((x.into(), ch.into(), t.into(), cid))
        },
    )));
    T {
        w: world,
        c,
        k,
        q,
        logs,
        dir,
    }
}

impl T {
    fn sent(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.w.lock().unwrap().sent)
            .into_iter()
            .map(|v| (v[0].as_str().unwrap().to_string(), v[1].clone()))
            .collect()
    }
    /// the grey notes sent: (to, text)
    fn notes(sent: &[(String, Value)]) -> Vec<(String, String)> {
        sent.iter()
            .filter(|(_, m)| m["type"] == "chat_ack" && m["why"] == "note")
            .map(|(p, m)| {
                assert_eq!((&m["cid"], &m["ok"]), (&json!(-1), &json!(false)), "{m}");
                (p.clone(), m["msg"].as_str().unwrap().to_string())
            })
            .collect()
    }
    /// the server lines sent: (to, text)
    fn lines(sent: &[(String, Value)]) -> Vec<(String, String)> {
        sent.iter()
            .filter(|(_, m)| m["type"] == "chat" && m["ch"] == "server")
            .map(|(p, m)| (p.clone(), m["text"].as_str().unwrap().to_string()))
            .collect()
    }
    async fn say(&self, x: &str, text: &str) -> Vec<String> {
        self.w.lock().unwrap().sent.clear();
        self.c.on_chat_send(
            x,
            &json!({"event": "chat_send", "ch": "instance", "text": text, "cid": 1}),
            true,
        );
        let calls: Vec<_> = std::mem::take(&mut *self.q.lock().unwrap());
        for (x, ch, t, cid) in calls {
            self.k.clone().on_command(x, ch, t, cid).await;
        }
        Self::lines(&self.sent())
            .into_iter()
            .map(|(_, t)| t)
            .collect()
    }
    fn file(&self) -> Value {
        self.k.flush_files();
        serde_json::from_slice(&std::fs::read(self.dir.join("kills.json")).expect("kills.json"))
            .unwrap()
    }
}

fn boss_kill(phase: &str, boss: &str, last: bool) -> Value {
    json!({"character_ids": [1000, 1001], "players": [A, B], "raid": "CHAMBER OF FLIES", "phase": phase, "boss": boss, "last": last})
}

fn pair(p: &str, t: &str) -> (String, String) {
    (p.to_string(), t.to_string())
}

#[tokio::test]
async fn raid_bosses_raid_clears_and_nightfalls_count_with_a_grey_note() {
    let t = setup("count", None);
    t.k.on_raid_boss_kill(&boss_kill("sardok", "SARDOK", false));
    assert_eq!(
        T::notes(&t.sent()),
        [
            pair(A, "Your Sardok kill count is: 1."),
            pair(B, "Your Sardok kill count is: 1.")
        ]
    );
    t.k.on_raid_boss_kill(&boss_kill("sardok", "SARDOK", false));
    t.k.on_raid_boss_kill(&boss_kill("crota", "CROTA", true));
    t.k.kc_raid_complete(&boss_kill("crota", "CROTA", true));
    let notes = T::notes(&t.sent());
    assert_eq!(
        notes,
        [
            pair(A, "Your Sardok kill count is: 2."),
            pair(B, "Your Sardok kill count is: 2."),
            pair(A, "Your Crota kill count is: 1."),
            pair(B, "Your Crota kill count is: 1."),
            pair(A, "Your Chamber of Flies completion count is: 1."),
            pair(B, "Your Chamber of Flies completion count is: 1."),
        ]
    );
    // the Nightfall's event names characters only: their accounts are counted (A's character 1000)
    t.k.on_nightfall_complete(&json!({"character_ids": [1000], "row": 229, "scenario": "cosmo_portal_1", "beat": "lr_end", "host_id": 7}));
    assert_eq!(
        T::notes(&t.sent()),
        [pair(A, "Your Nightfall clear count is: 1.")]
    );
    let f = t.file();
    assert_eq!(
        f["accounts"][A],
        json!({"sardok": 2, "crota": 1, "raid:chamber_of_flies": 1, "nightfall": 1})
    );
    assert_eq!(
        f["accounts"][B],
        json!({"sardok": 2, "crota": 1, "raid:chamber_of_flies": 1})
    );
    assert_eq!(f["labels"]["raid:chamber_of_flies"], "Chamber of Flies");
    // every count is a chat_kc line
    let kc: Vec<Value> = t
        .logs
        .lock()
        .unwrap()
        .iter()
        .filter(|(n, _)| n == "chat_kc")
        .map(|(_, f)| f["key"].clone())
        .collect();
    assert_eq!(
        kc,
        [
            json!("sardok"),
            json!("sardok"),
            json!("crota"),
            json!("raid:chamber_of_flies"),
            json!("nightfall")
        ]
    );
}

#[tokio::test]
async fn a_client_without_the_chat_cap_is_counted_but_gets_no_note() {
    let t = setup("nocap", None);
    t.k.on_raid_boss_kill(&json!({"character_ids": [1003], "players": [N], "raid": "CHAMBER OF FLIES", "phase": "phogoth", "boss": "PHOGOTH"}));
    assert!(t.sent().is_empty());
    assert_eq!(t.k.kills_of(N)["phogoth"], 1);
}

#[tokio::test]
async fn kc_lists_your_counts_and_a_named_players() {
    let t = setup("cmd", None);
    t.k.on_raid_boss_kill(&boss_kill("crota", "CROTA", true));
    t.k.kc_raid_complete(&boss_kill("crota", "CROTA", true));
    t.k.on_raid_boss_kill(&boss_kill("sardok", "SARDOK", false));
    t.k.on_nightfall_complete(&json!({"character_ids": [1000]}));
    // kc.order: Sardok, Phogoth, Crota, the raid, the Nightfall
    assert_eq!(
        t.say(A, "/kc").await,
        ["Your kill counts: Sardok 1, Crota 1, Chamber of Flies 1, Nightfall 1."]
    );
    assert_eq!(
        t.say(S, "/kc P1").await,
        ["P1's kill counts: Sardok 1, Crota 1, Chamber of Flies 1."]
    );
    assert_eq!(
        t.say(A, "/killcount p2").await,
        ["P2 has no boss kills yet."]
    );
    assert_eq!(t.say(S, "/kc").await, ["You have no boss kills yet."]);
    assert_eq!(t.say(A, "/kc nobody").await, ["No player nobody."]);
    let help = t.say(A, "/help").await.join("\n");
    assert!(help.contains("/kc [player] - boss kill counts"), "{help}");
}

#[tokio::test]
async fn the_seed_is_a_floor_applied_once_per_start() {
    let seed = json!({"accounts": {A: {"crota": 5, "raid:chamber_of_flies": 5}, "not-a-xuid": {"crota": 9}},
                      "labels": {"crota": "Crota", "raid:chamber_of_flies": "Chamber of Flies"}});
    let t = setup("seed", Some(seed.clone()));
    assert_eq!(t.k.seed_kc(), 2);
    assert_eq!(t.k.seed_kc(), 0, "once per process");
    t.k.on_raid_boss_kill(&boss_kill("crota", "CROTA", true));
    assert_eq!(
        T::notes(&t.sent())[0],
        pair(A, "Your Crota kill count is: 6.")
    );
    t.k.flush_files();
    // a restart with the same seed (the file kept): nothing raised, the kill since the seed kept
    let dir = t.dir.clone();
    drop(t);
    let t2 = setup_keep(&dir, seed);
    assert_eq!(t2.k.seed_kc(), 0);
    assert_eq!(t2.k.kills_of(A)["crota"], 6);
    assert_eq!(t2.k.kills_of(A)["raid:chamber_of_flies"], 5);
}

/// setup() over an existing state dir (a restart)
fn setup_keep(dir: &std::path::Path, seed: Value) -> T {
    let t = setup("keep", Some(seed));
    let _ = std::fs::copy(dir.join("kills.json"), t.dir.join("kills.json"));
    t
}

fn grant(x: &str, items: Value, granted: Value) -> LootGrant {
    LootGrant::from_json(
        &json!({"xuid": x, "character_id": 1000, "table": "crota_raid", "beat": null,
                                 "granted": granted, "not_granted": [], "items": items}),
    )
    .unwrap()
}

fn drop_of(index: i64, name: &str) -> Value {
    json!({"what": "drop", "index": index, "quantity": 1, "name": name, "into": "the world (pending-loot entry)"})
}

#[tokio::test]
async fn exotic_and_legendary_drops_go_to_the_finders_instance_only() {
    let t = setup("drops", None);
    let items = json!({"1980": {"name": "Exotic engram (heavy)", "tier": null, "instanced": true, "engram": "exotic"},
                       "2062": {"name": "Hard Light", "tier": "Exotic", "instanced": true, "engram": null},
                       "2202": {"name": "Atheon's Epilogue", "tier": "Legendary", "instanced": true, "engram": null},
                       "1500": {"name": "Some Rare", "tier": "Rare", "instanced": true, "engram": null},
                       "1642": {"name": "Spinmetal", "tier": "Common", "instanced": false, "engram": null}});
    assert_eq!(
        t.k.on_loot_grant(&grant(
            A,
            items.clone(),
            json!([drop_of(1980, "Exotic engram (heavy)")])
        )),
        2
    );
    let sent = t.sent();
    // A and B (chat clients in instance 1); not S (instance 2) nor N (no chat cap)
    assert_eq!(
        T::lines(&sent),
        [
            pair(A, "P0 received a drop: Exotic Engram."),
            pair(B, "P0 received a drop: Exotic Engram.")
        ]
    );
    t.k.on_loot_grant(&grant(
        B,
        items.clone(),
        json!([drop_of(2062, "Hard Light"), drop_of(1500, "Some Rare"), {"what": "currency", "index": 1642, "quantity": 3},
               drop_of(2202, "Atheon's Epilogue"), {"what": "xp", "amount": 100}]),
    ));
    assert_eq!(
        T::lines(&t.sent())[0],
        pair(
            A,
            "P1 received a drop: Hard Light (Exotic) and Atheon's Epilogue (Legendary)."
        )
    );
    // a faction pledge token (bucket 19, legendary): no line
    let vote = json!({"1859": {"name": "Dead Orbit Vote", "tier": "Legendary", "instanced": true, "bucket": 19}});
    assert_eq!(
        t.k.on_loot_grant(&grant(A, vote, json!([drop_of(1859, "Dead Orbit Vote")]))),
        0
    );
    // nothing worth a line: no line
    assert_eq!(
        t.k.on_loot_grant(&grant(
            A,
            items.clone(),
            json!([drop_of(1500, "Some Rare")])
        )),
        0
    );
    // a finder in no instance: logged, no line
    t.w.lock().unwrap().insts.retain(|i| i.id != 2);
    assert_eq!(
        t.k.on_loot_grant(&grant(S, items, json!([drop_of(2062, "Hard Light")]))),
        0
    );
    assert!(t.sent().is_empty());
    // not kept in the history: S (another instance) signing in later sees none of them
    let ctx = t.c.ctx();
    assert!(t
        .c
        .history_for(S, &ctx)
        .iter()
        .all(|h| !h["text"].as_str().unwrap_or("").contains("received a drop")));
    let held: Vec<Value> = t
        .logs
        .lock()
        .unwrap()
        .iter()
        .filter(|(n, f)| n == "chat_drop" && f.get("held").is_some())
        .map(|(_, f)| f["held"].clone())
        .collect();
    assert_eq!(held, [json!("no_instance")]);
}

#[tokio::test]
async fn legendary_only_lines_are_held_past_the_burst_exotics_never() {
    let t = setup("burst", None);
    let items = json!({"2202": {"name": "Atheon's Epilogue", "tier": "Legendary", "instanced": true},
                       "2062": {"name": "Hard Light", "tier": "Exotic", "instanced": true}});
    for _ in 0..9 {
        t.k.on_loot_grant(&grant(
            A,
            items.clone(),
            json!([drop_of(2202, "Atheon's Epilogue")]),
        ));
    }
    assert_eq!(
        T::lines(&t.sent()).len(),
        8 * 2,
        "8 lines (default legendary_burst) to A and B, the 9th held"
    );
    assert!(
        t.k.on_loot_grant(&grant(
            A,
            items.clone(),
            json!([drop_of(2062, "Hard Light")])
        )) > 0
    );
    t.w.lock().unwrap().clock += 61.0;
    assert!(
        t.k.on_loot_grant(&grant(
            A,
            items,
            json!([drop_of(2202, "Atheon's Epilogue")])
        )) > 0,
        "the window moved on"
    );
}

#[tokio::test]
async fn an_exotic_decrypt_is_announced_a_legendary_one_is_not() {
    let t = setup("decrypt", None);
    assert_eq!(t.k.on_decrypt(&json!({"xuid": A, "character_id": 1000, "engram": 1980, "index": 2062, "name": "Hard Light", "tier": "Exotic"})), 2);
    assert_eq!(
        T::lines(&t.sent())[0],
        pair(A, "P0 decrypted Hard Light (Exotic).")
    );
    assert_eq!(t.k.on_decrypt(&json!({"xuid": A, "character_id": 1000, "engram": 1975, "index": 2202, "name": "Atheon's Epilogue", "tier": "Legendary"})), 0);
    assert!(t.sent().is_empty());
}

#[tokio::test]
async fn off_switches() {
    let bap_kc_off = json!({"kc": {"on": false}, "drops": {"on": false}});
    let cfg = chat_cmd::config(Some(
        &json!({"xdr_chat_cmd": bap_kc_off})
            .as_object()
            .cloned()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(cfg["kc"]["on"], false);
    assert_eq!(
        cfg["kc"]["order"][0], "sardok",
        "merged key by key over the defaults"
    );
    assert_eq!(cfg["drops"]["tiers"], json!(["exotic", "legendary"]));
}

/// server/layers/prod_kc.txt (the prod world's seed from its logs, research/chat/NOTES_KC1.md) parses and applies as a floor
#[tokio::test]
async fn the_prod_seed_layer_applies() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../server/layers/prod_kc.txt"
    );
    let text = std::fs::read_to_string(path).expect("prod_kc.txt");
    let line = text
        .lines()
        .find_map(|l| l.strip_prefix("bap-gateway.xdr_kc_seed="))
        .expect("the seed line");
    let seed: Value = serde_json::from_str(line).expect("seed json");
    let accounts = seed["accounts"].as_object().expect("accounts");
    assert!(!accounts.is_empty());
    let t = setup("prodseed", Some(seed.clone()));
    assert!(t.k.seed_kc() > 0);
    // one account (0009F10000000007): every count of the seed, completions equal to Crota kills
    let acct = &seed["accounts"]["0009F10000000007"];
    let got = t.k.kills_of("0009F10000000007");
    for k in [
        "sardok",
        "phogoth",
        "crota",
        "raid:chamber_of_flies",
        "nightfall",
    ] {
        assert_eq!(got.get(k), acct.get(k), "{k}");
    }
    assert_eq!(acct["crota"], acct["raid:chamber_of_flies"]);
    for (x, c) in accounts {
        assert_eq!(x.len(), 16, "{x}");
        assert_eq!(c.get("crota"), c.get("raid:chamber_of_flies"), "{x}");
    }
}
