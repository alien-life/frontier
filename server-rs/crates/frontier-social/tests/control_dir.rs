//! The control directory driven the way the user and the orchestrator drive it: XeniaDestiny/tools/world_admin.py itself, as a
//! subprocess, against the Rust admin's poll loop (frontier_social::poll_commands over a temp run directory, the real clock), plus
//! world_admin.py's SSM host script (the `--world staging` path, AWS_CONTROL pointed at the temp directory) run with bash: it greps
//! admin_results.jsonl for `{"serial":"<s>",`, so the Rust result lines must start with the serial. Nothing touches AWS.

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use frontier_social::admin::{Admin, AdminCfg};
use frontier_social::control::{self, CommandReader};
use frontier_social::facts::{AccountView, CharacterView};
use frontier_social::hub::{unix_now, RealEnv};
use serde_json::{json, Value};

const ADMIN: &str = "0009F10000000009";
const HOST: &str = "0009000000C00001";

fn world_admin() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tools/world_admin.py")
}

/// world_admin.py --run <run> --json <args>: (exit code, stdout)
fn wa(run: &Path, args: &[&str], job_timeout: u32) -> (Option<i32>, String) {
    let out = std::process::Command::new("python3")
        .arg(world_admin())
        .arg("--run")
        .arg(run)
        .args([
            "--json",
            "--timeout",
            "10",
            "--job-timeout",
            &job_timeout.to_string(),
        ])
        .args(args)
        .output()
        .expect("python3");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).to_string(),
    )
}

fn temp_run() -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "x4_control_{}_{}",
        std::process::id(),
        unix_now() as u64
    ));
    std::fs::create_dir_all(d.join("server").join("control")).expect("temp run dir");
    d
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn world_admin_py_drives_the_rust_control_dir() {
    if !world_admin().exists() {
        eprintln!("skipped: no XeniaDestiny/tools/world_admin.py beside the checkout");
        return;
    }
    let run = temp_run();
    let cdir = run.join("server").join("control");
    let now = unix_now();
    let world: Shared = Arc::new(Mutex::new(World {
        clock: now,
        broker_on: true,
        ..World::default()
    }));
    {
        let mut g = world.lock().unwrap();
        for (i, (x, name)) in [(HOST, "Hostchar"), (ADMIN, "Teststaging1")]
            .iter()
            .enumerate()
        {
            g.accounts.push(AccountView {
                account_id: 100 + i as i64,
                xuid: x.to_string(),
                characters: vec![CharacterView {
                    id: 0x5000 + i as i64,
                    name: Some(name.to_string()),
                    class: Some(1),
                    level: Some(20),
                    selected_t: now - 600.0,
                    profile_t: now - 30.0,
                    session: None,
                }],
            });
            g.conns.entry(x.to_string()).or_default().conns.push(false);
            g.conns.get_mut(*x).unwrap().caps = ["invite"].iter().map(|s| s.to_string()).collect();
        }
        g.insts.push(Inst {
            id: 1,
            key: json!(["activity", 40]),
            host_id: 0x77,
            age: 60.0,
            created: None,
            members: vec![(HOST.into(), 0, Some(7), HOST.into())],
        });
    }
    let bap = json!({"xdr_admin": {"admins": {ADMIN: "teststaging1"}, "join_wait_s": 6}, "sandbox_control_dir": "{run}/server/control",
                     "ah_shared_instance": true});
    let bap = bap.as_object().cloned().unwrap();
    assert_eq!(
        control::control_dir(Some(&bap), Some(&run)),
        Some(cdir.clone())
    );
    let cfg = AdminCfg::from_settings(Some(&bap)).expect("cfg");
    let cd2 = cdir.clone();
    let admin = Admin::new(
        cfg,
        bap,
        Arc::new(FakeHub(world.clone())),
        Arc::new(Facts(world.clone())),
        Arc::new(RealEnv::current()),
        Arc::new(|_n: &str, _f: Vec<(String, Value)>| {}),
        Arc::new(move |l: &Value| {
            let _ = control::write_result(&cd2, l);
        }),
    );
    // an earlier run's line: skipped at the first look
    std::fs::write(
        cdir.join("admin_commands.jsonl"),
        "{\"serial\":\"old\",\"cmd\":\"who\",\"args\":[]}\n",
    )
    .unwrap();
    let reader = Arc::new(CommandReader::new(cdir.clone()));
    let (a2, r2) = (admin.clone(), reader.clone());
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let s2 = stop.clone();
    let poller = tokio::spawn(async move {
        for _ in 0..600 {
            if s2.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            frontier_social::poll_commands(&a2, &r2);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;

    let lines = |out: &str| -> Vec<Value> {
        out.lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    };

    // who
    let r1 = run.clone();
    let (code, out) = tokio::task::spawn_blocking(move || wa(&r1, &["who"], 15))
        .await
        .unwrap();
    let got = lines(&out);
    assert_eq!(code, Some(0), "{out}");
    assert_eq!(got[0]["result"]["count"], json!(2), "{out}");
    assert_eq!(got[0]["result"]["consoles"][0]["xuid"], json!(HOST));
    assert_eq!(
        got[0]["result"]["consoles"][0]["activity_name"],
        json!("Patrol: Cosmodrome")
    );
    // a refusal: exit 1
    let r1 = run.clone();
    let (code, out) = tokio::task::spawn_blocking(move || wa(&r1, &["find", "zz-nobody"], 15))
        .await
        .unwrap();
    assert_eq!(code, Some(1), "{out}");
    assert_eq!(lines(&out)[0]["error"], json!("no_such_player"));

    // join: the job line follows; the admin arrives 1.5 s after the invite
    let w2 = world.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        w2.lock()
            .unwrap()
            .add(&json!(["activity", 40]), ADMIN, Some(7), None);
    });
    let run2 = run.clone();
    let (code, out) = tokio::task::spawn_blocking(move || wa(&run2, &["join", "hostchar"], 20))
        .await
        .unwrap();
    let got = lines(&out);
    assert_eq!(code, Some(0), "{out}");
    assert_eq!(got.len(), 2, "{out}");
    assert_eq!(got[1]["result"]["state"], json!("done"), "{out}");
    assert_eq!(got[1]["result"]["result"]["guard"], json!(true), "{out}");

    // the SSM host script of `world_admin.py --world staging` (AWS_CONTROL -> this directory), run with bash: the grep finds the line
    let serial = format!("wa-test-{}", std::process::id());
    let script_py = format!(
        "import importlib.util,json,sys\nspec=importlib.util.spec_from_file_location('wa',{wa:?})\nm=importlib.util.module_from_spec(spec)\n\
         spec.loader.exec_module(m)\nm.AWS_CONTROL={cd:?}\nline=m.command_line({serial:?},'admins',[],None)\nsys.stdout.write(m.aws_script(line,{serial:?},10,False))\n",
        wa = world_admin().to_string_lossy(), cd = cdir.to_string_lossy(), serial = serial);
    let (code, out) = tokio::task::spawn_blocking(move || {
        let script = std::process::Command::new("python3")
            .args(["-c", &script_py])
            .output()
            .expect("python3");
        let o = std::process::Command::new("bash")
            .arg("-c")
            .arg(String::from_utf8_lossy(&script.stdout).to_string())
            .output()
            .expect("bash");
        (
            o.status.code(),
            String::from_utf8_lossy(&o.stdout).to_string(),
        )
    })
    .await
    .unwrap();
    assert_eq!(code, Some(0), "{out}");
    let got = lines(&out);
    assert_eq!(got.len(), 1, "{out}");
    assert!(
        out.starts_with(&format!("{{\"serial\":\"{serial}\",")),
        "{out}"
    );
    assert_eq!(
        got[0]["result"]["admins"][0]["label"],
        json!("teststaging1")
    );

    // the earlier run's line was never answered
    let results = std::fs::read_to_string(cdir.join("admin_results.jsonl")).unwrap();
    assert!(!results.contains("\"serial\":\"old\""), "{results}");
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = poller.await;
    let _ = std::fs::remove_dir_all(&run);
}
