//! ET-1 (XeniaDestiny research/playtest/pt_20261029/NOTES_ET1.md; prod 2026-10-29 21:10:22Z): a member's console had left
//! testplayer1's fireteam on the client (21:09:47 client_error reason 67 `error.lost_fireteam`, 702s with its own session from
//! 21:09:49), but its FIRETEAM_LEADERS entry stayed until the gateway link closed, and the PM-1 split placed it into
//! testplayer1's live Tower (how "leader") that its host never reserved for it: an empty Tower. ST-8's stale_family7 should have
//! refused that entry; on the Rust server it never did, because the production FireteamSource (`WorldFireteams`) did not implement
//! `claim()` (the trait's default None makes `family7_stale` false) - the port's tests used a test source that did.
//! Here a real HostService (prod's split settings) reads a real `World` through `WorldFireteams`; the World's tables are written
//! as the WorldServer writes them (session.rs on_subscribe: leaders / set_by / claims; the 0xAB tap: lost) and each character's
//! newest 702 session sits in the account book (profile 32 / 1008 / 0 / 4, profile_t).

#[path = "../../frontier-host/tests/common/mod.rs"]
mod host_common;

use std::path::PathBuf;
use std::sync::Arc;

use frontier_host::{AccountLookup, AccountOwner, Collect, HostDeps, HostService};
use frontier_server::fireteams::{note_lost_fireteam, WorldFireteams};
use frontier_world::{Account, AccountBook, World};
use host_common::{until, Console};
use serde_json::{json, Value as J};

const LEADER: i64 = 201;
const MEMBER: i64 = 202;

fn xuid(acc: i64) -> String {
    format!("0009F100{:08X}", acc)
}

fn host_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../frontier-host")
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

/// The host's gateway lookup (the platform id of 0009F100<account> <-> the account), as tests/ghost.rs.
struct Book;
impl AccountLookup for Book {
    fn account_id(&self, p: &[u8]) -> Option<i64> {
        (p.len() == 36 && p[..4] == [0, 9, 0xF1, 0])
            .then(|| i64::from(u32::from_be_bytes(p[4..8].try_into().unwrap())))
    }
    fn owner(&self, a: i64) -> Option<AccountOwner> {
        let x = xuid(a);
        Some(AccountOwner {
            platform_id: frontier_host::service::xuid_platform_id(&x, 36)?,
            xuid: x,
            characters: vec![a * 10 + 1],
        })
    }
}

/// A 702 fireteam session: XNKID 00584452 00<acc> 00<n>, hosted at ina 0a6300<acc>; None = a zero session (21:09:48's 702).
fn session(owner: i64, n: u8) -> Vec<u8> {
    let mut s = vec![0u8; 60];
    s[..8].copy_from_slice(&[0x00, 0x58, 0x44, 0x52, 0x00, owner as u8, 0x00, n]);
    s[8..12].copy_from_slice(&[0x0a, 0x63, 0x00, owner as u8]);
    s
}

fn account(id: i64, sess: Option<Vec<u8>>, profile_t: f64) -> Account {
    let pid = frontier_world::model::xuid_platform_id(&xuid(id), 36).unwrap();
    let mut a = Account::new(id as u64, &pid, 0.0);
    let bytes = sess.unwrap_or_else(|| vec![0u8; 60]);
    a.characters = vec![json!({"id": id * 10 + 1, "profile_t": profile_t, "profile": {"32": {"1008": {"0": {"4": bytes}}}}})
        .as_object()
        .unwrap()
        .clone()];
    a
}

fn svc(world: Arc<World>, sink: Arc<Collect>) -> Arc<HostService> {
    // prod's composition for the split (settings_aws.txt: instance_fireteam_x360 + st8_stranger_guard.txt; the Tower is no share row)
    let settings = json!({
        "ah_scenarios_dir": host_dir().join("tests/fixtures/scen").display().to_string(),
        "ah_host_name": "frontier_test_host",
        "ah_shared_instance": true, "ah_bubble_protocol": "bt2", "ah_supersede_rejoin": true,
        "ah_entity_index_scheme": "pool", "ah_member_index_reuse": "above",
        "ah_peer_reservations": true,
        "xdr_handlers_early": ["instance_x360.py", "instance_fireteam_x360.py"],
        "xdr_fireteam_instance": {"stagger_s": 1.0, "stale_family7": true, "stale_family7_grace_s": 20.0},
        "ah_stranger_share_rows": ["pvp"],
    })
    .as_object()
    .cloned()
    .unwrap();
    Arc::new(
        HostService::new(HostDeps {
            settings,
            base: host_dir(),
            sink,
            bus: None,
            accounts: Some(Arc::new(Book)),
            share: None,
            features: Some(frontier_host::features::content_features()),
            placement: frontier_actor::Placement::Current,
            instance_mailbox: 1024,
            log_hex: false,
        })
        .unwrap()
        .with_fireteams(Arc::new(WorldFireteams(world))),
    )
}

fn launch(s: &HostService, c: &mut Console, row: i16) -> u64 {
    let m = c.manager_request_as(row, true);
    s.on_message(c.dyn_link(), &m);
    let r = c.take();
    u64::from_be_bytes(r[0].body[1..9].try_into().unwrap())
}

/// The member's family-7 state for one case.
struct Case {
    name: &'static str,
    /// the member's newest 702 session (None = zero) and its age
    member_702: Option<Vec<u8>>,
    member_702_age_s: f64,
    /// the claim's age (None = no claim clock entry: the Rust server before ET-1)
    claim_age_s: Option<f64>,
    /// a lost_fireteam report this long ago
    lost_age_s: Option<f64>,
    /// the split shares the member into the leader's live Tower
    shared: bool,
}

/// testplayer1 (the leader) hosts a live Tower; the member's console launches the Tower after the family-7 claim.
async fn run(case: &Case) -> (bool, J) {
    let t = now();
    let book = AccountBook::in_memory();
    book.commit(&account(LEADER, Some(session(LEADER, 1)), t - 5.0));
    book.commit(&account(
        MEMBER,
        case.member_702.clone(),
        t - case.member_702_age_s,
    ));
    let world = Arc::new(World::new(book));
    {
        let mut ft = world.fireteams();
        ft.leaders.insert(MEMBER as u64, LEADER as u64);
        ft.set_by.insert(MEMBER as u64, 1);
        if let Some(a) = case.claim_age_s {
            ft.claims.insert(MEMBER as u64, (LEADER as u64, t - a));
        }
    }
    if let Some(a) = case.lost_age_s {
        let (aid, claim) =
            note_lost_fireteam(&world, &xuid(MEMBER), t - a).expect("the XUID names the member");
        assert_eq!(aid, MEMBER as u64);
        assert_eq!(claim.map(|c| c.0), case.claim_age_s.map(|_| LEADER as u64));
    }
    let sink = Arc::new(Collect::default());
    let s = svc(world, sink.clone());
    let mut a = Console::new(1, 1, LEADER, Some(&xuid(LEADER)));
    let mut b = Console::new(2, 2, MEMBER, Some(&xuid(MEMBER)));
    let h = launch(&s, &mut a, 0);
    let j = a.join(h);
    s.on_message(a.dyn_link(), &j);
    until("the leader's join", || a.received() >= 3).await;
    let hb = launch(&s, &mut b, 0);
    let line = sink
        .notes("fireteam_instance")
        .into_iter()
        .map(|(_, l)| l)
        .find(|l| {
            l.get("what") == Some(&json!("stranger_split"))
                && l.get("account_id") == Some(&json!(MEMBER))
        })
        .unwrap_or_else(|| panic!("{}: the member's split line", case.name));
    let fields = J::Object(
        line.fields
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    );
    (hb == h, fields)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_console_out_of_its_fireteam_gets_its_own_tower() {
    let cases = [
        // 21:10:22Z: the claim 16 min old, the member's 702 15 s old with its OWN session (0058445200070002 at its own ina)
        Case {
            name: "own_702",
            member_702: Some(session(MEMBER, 2)),
            member_702_age_s: 15.0,
            claim_age_s: Some(983.0),
            lost_age_s: None,
            shared: false,
        },
        // 21:09:48Z: the 702 right after the loss has a zero session (no published session) - only the lost_fireteam report says so
        Case {
            name: "lost_zero_702",
            member_702: None,
            member_702_age_s: 0.5,
            claim_age_s: Some(983.0),
            lost_age_s: Some(1.0),
            shared: false,
        },
        // the same without the report: nothing to go on, the entry counts (as before)
        Case {
            name: "zero_702_no_report",
            member_702: None,
            member_702_age_s: 0.5,
            claim_age_s: Some(983.0),
            lost_age_s: None,
            shared: true,
        },
        // a real member: its 702 carries the leader's session -> shared (the leader's console reserves for it)
        Case {
            name: "member",
            member_702: Some(session(LEADER, 1)),
            member_702_age_s: 3.0,
            claim_age_s: Some(983.0),
            lost_age_s: None,
            shared: true,
        },
        // a lost_fireteam BEFORE the claim (it rejoined since): the claim is newer, the entry counts
        Case {
            name: "lost_before_claim",
            member_702: None,
            member_702_age_s: 0.5,
            claim_age_s: Some(30.0),
            lost_age_s: Some(60.0),
            shared: true,
        },
        // the own session inside the grace (claimed 10 s ago, the 702 5 s ago): the entry counts, as the Python's
        Case {
            name: "own_702_in_grace",
            member_702: Some(session(MEMBER, 2)),
            member_702_age_s: 5.0,
            claim_age_s: Some(10.0),
            lost_age_s: None,
            shared: true,
        },
        // the Rust server before ET-1: no claim clock entry -> the guard never fires (the bug)
        Case {
            name: "no_claim",
            member_702: Some(session(MEMBER, 2)),
            member_702_age_s: 15.0,
            claim_age_s: None,
            lost_age_s: None,
            shared: true,
        },
    ];
    for c in &cases {
        let (shared, line) = run(c).await;
        assert_eq!(
            shared, c.shared,
            "{}: shared into the leader's Tower; line {line}",
            c.name
        );
        assert_eq!(line["created"], json!(!c.shared), "{}: {line}", c.name);
        assert_eq!(
            line["how"],
            if c.shared { json!("leader") } else { J::Null },
            "{}: {line}",
            c.name
        );
        let f7 = &line["family7"];
        assert_eq!(f7["leader"], json!(LEADER), "{}: {line}", c.name);
        assert_eq!(f7["stale"], json!(!c.shared), "{}: {line}", c.name);
        assert_eq!(
            f7["claim_age_s"].as_f64().map(f64::round),
            c.claim_age_s,
            "{}: {line}",
            c.name
        );
        assert_eq!(
            f7["lost_fireteam_age_s"].as_f64().map(f64::round),
            c.lost_age_s,
            "{}: {line}",
            c.name
        );
    }
}

/// stale_family7_lost false: the report is recorded and logged, the split goes by the 702s alone (as before ET-1).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_family7_lost_off_ignores_the_report() {
    let world = Arc::new(World::new(AccountBook::in_memory()));
    assert!(
        note_lost_fireteam(&world, &xuid(MEMBER), now()).is_none(),
        "an unknown XUID records nothing"
    );
    let src = WorldFireteams(world.clone());
    use frontier_shell::fireteams::FireteamSource;
    assert_eq!(src.claim(MEMBER), None);
    assert_eq!(src.lost_fireteam(MEMBER), None);
    let s = json!({"xdr_handlers_early": ["instance_fireteam_x360.py"],
                   "xdr_fireteam_instance": {"stale_family7": true, "stale_family7_lost": false}});
    let cfg = frontier_host::share::FtCfg::from_settings(s.as_object().unwrap());
    assert!(cfg.stale_family7 && !cfg.stale_family7_lost);
    let t = now();
    world.book.commit(&account(MEMBER, None, t - 0.5));
    {
        let mut ft = world.fireteams();
        ft.leaders.insert(MEMBER as u64, LEADER as u64);
        ft.claims.insert(MEMBER as u64, (LEADER as u64, t - 983.0));
    }
    note_lost_fireteam(&world, &xuid(MEMBER), t - 1.0).unwrap();
    let live = [frontier_host::share::Party {
        account_id: MEMBER,
        character_id: Some(MEMBER * 10 + 1),
        machine: None,
    }];
    let r = frontier_host::share::Rules {
        src: &src,
        cfg: &cfg,
        now: t,
    };
    assert!(
        !r.family7_stale(MEMBER, LEADER, &live),
        "off: the report alone does not make it stale"
    );
    let on = frontier_host::share::FtCfg {
        stale_family7_lost: true,
        ..cfg.clone()
    };
    let r = frontier_host::share::Rules {
        src: &src,
        cfg: &on,
        now: t,
    };
    assert!(
        r.family7_stale(MEMBER, LEADER, &live),
        "on (the default): stale"
    );
}
