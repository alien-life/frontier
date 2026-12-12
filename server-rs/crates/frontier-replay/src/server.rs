//! Servers under test as processes (NOTES_V3 V3-2): the Python server or a frontier-server binary, both started by
//! tools/py_server.sh (the /rpcs3 view, a per-run state copy, 127.0.0.1 only) under server-rs/tools/capped.sh (the memory cap;
//! the transient scope is also where the CPU is read: cgroup v2 cpu.stat of the scope = every process of that server).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::{Child, Command};

#[derive(Debug, Clone)]
pub enum Flavor {
    Python,
    /// a frontier-server binary
    Rust(PathBuf),
}

#[derive(Debug, Clone)]
pub struct ServerSpec {
    pub flavor: Flavor,
    pub settings: PathBuf,
    /// extra settings lines appended last (the per-run ports, bap_tick_defer, ...)
    pub extra: Vec<String>,
    pub seed_accounts: Option<PathBuf>,
    /// memory cap of the server's scope (capped.sh CAP)
    pub cap: String,
}

pub struct Server {
    child: Child,
    pub port: u16,
    pub run_dir: PathBuf,
    pub cgroup: Option<PathBuf>,
}

/// server-rs/ (this crate is server-rs/crates/frontier-replay)
pub fn server_rs_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn free_port() -> std::io::Result<u16> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(l.local_addr()?.port())
}

impl Server {
    pub async fn start(spec: &ServerSpec, run_dir: &Path) -> Result<Server, String> {
        std::fs::create_dir_all(run_dir).map_err(|e| e.to_string())?;
        let port = free_port().map_err(|e| e.to_string())?;
        let notice = free_port().map_err(|e| e.to_string())?;
        let broker = free_port().map_err(|e| e.to_string())?;
        // the notice hub and the invite broker bind their own ports: per run, on loopback (prod: 18090 / 18360)
        let mut extra = vec![
            format!("bap-gateway.xdr_notice={{\"host\": \"127.0.0.1\", \"port\": {notice}}}"),
            format!("bap-gateway.xdr_fireteam+={{\"broker\": {{\"bind\": \"127.0.0.1\", \"port\": {broker}, \"secret_file\": \"/rpcs3/destiny_re/server/state/broker_secret\", \"host_xuid\": null, \"settle_s\": 20, \"deny\": [], \"auto_invite\": false, \"orbit_invites\": true}}}}"),
        ];
        extra.extend(spec.extra.iter().cloned());
        let extra_file = run_dir.join("extra_settings.txt");
        std::fs::write(&extra_file, extra.join("\n") + "\n").map_err(|e| e.to_string())?;
        let root = server_rs_dir();
        let mut cmd = Command::new(root.join("tools/capped.sh"));
        cmd.arg(root.join("crates/frontier-replay/tools/py_server.sh"))
            .arg(run_dir)
            .arg(&spec.settings)
            .arg(port.to_string())
            .arg(&extra_file)
            .env("CAP", &spec.cap)
            .stdin(Stdio::null())
            .stdout(std::fs::File::create(run_dir.join("stdout.log")).map_err(|e| e.to_string())?)
            .stderr(std::fs::File::create(run_dir.join("stderr.log")).map_err(|e| e.to_string())?)
            .process_group(0)
            .kill_on_drop(true);
        if let Some(a) = &spec.seed_accounts {
            cmd.env("PY_SEED_ACCOUNTS", a);
        }
        if let Flavor::Rust(bin) = &spec.flavor {
            cmd.env("RUST_BIN", bin);
        }
        let child = cmd.spawn().map_err(|e| format!("spawn: {e}"))?;
        let mut srv = Server {
            child,
            port,
            run_dir: run_dir.to_path_buf(),
            cgroup: None,
        };
        let ready = run_dir.join("out/server/ready");
        for _ in 0..600 {
            if srv.cgroup.is_none() {
                srv.cgroup = srv.child.id().and_then(cgroup_of);
            }
            if ready.exists()
                && tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .is_ok()
            {
                return Ok(srv);
            }
            if let Ok(Some(st)) = srv.child.try_wait() {
                return Err(format!(
                    "server exited before ready ({st}); see {}/stderr.log",
                    run_dir.display()
                ));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        srv.stop().await;
        Err(format!(
            "server not ready in 60 s; see {}",
            run_dir.display()
        ))
    }

    pub fn log_path(&self) -> PathBuf {
        self.run_dir.join("out/server/server.jsonl")
    }

    /// (CPU seconds, memory peak bytes) of the server's scope.
    pub fn usage(&self) -> Option<(f64, u64)> {
        let cg = self.cgroup.as_ref()?;
        let cpu = std::fs::read_to_string(cg.join("cpu.stat")).ok()?;
        let usec: f64 = cpu
            .lines()
            .find_map(|l| l.strip_prefix("usage_usec "))
            .and_then(|v| v.trim().parse().ok())?;
        let peak = std::fs::read_to_string(cg.join("memory.peak"))
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        Some((usec / 1e6, peak))
    }

    /// SIGTERM to the process group, then the scope's cgroup.kill after 10 s.
    pub async fn stop(&mut self) {
        if let Some(pid) = self.child.id() {
            let _ = Command::new("kill")
                .args(["-TERM", "--", &format!("-{pid}")])
                .status()
                .await;
        }
        if tokio::time::timeout(Duration::from_secs(10), self.child.wait())
            .await
            .is_err()
        {
            if let Some(cg) = &self.cgroup {
                let _ = std::fs::write(cg.join("cgroup.kill"), "1");
            }
            let _ = self.child.kill().await;
        }
    }
}

/// The cgroup v2 directory of a process (`0::/user.slice/...`).
fn cgroup_of(pid: u32) -> Option<PathBuf> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let rel = s.lines().find_map(|l| l.strip_prefix("0::"))?;
    // capped.sh exec's systemd-run, which moves itself into its own run-*.scope before it exec's the command; until then the
    // child is in OUR cgroup (frontier-replay runs under capped.sh too)
    let mine = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let mine = mine.lines().find_map(|l| l.strip_prefix("0::"))?;
    (rel.contains("run-") && rel != mine).then(|| PathBuf::from(format!("/sys/fs/cgroup{rel}")))
}
