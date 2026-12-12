//! The local server stack of the self-hosted (single-player) build: the launcher brings it up by itself.
//!
//! A player who downloads only the launcher has nothing listening on 127.0.0.1. [`ensure`] makes sure there is: when the control
//! service does not answer, it finds Docker, writes the stack's definition (the repository's own docker-compose.yml, carried in this
//! binary) to the data directory, runs `docker compose up -d` with the image of this launcher's release and waits for the game
//! server. Every dead end is a [`Problem`] with a sentence the player can act on. [`stop_started`] stops what this launcher started;
//! a stack that was already running (play.sh, a source checkout) is left alone.

use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The stack's definition: the repository's docker-compose.yml. Its project name is fixed (`frontier`), so the launcher and a
/// source checkout in any folder run the same stack and keep the same saved characters.
pub const COMPOSE: &str = include_str!("../../../../docker-compose.yml");

/// The image of this launcher's release (the release workflow sets FRONTIER_STACK_IMAGE); a build without one runs the latest.
const BUILD_IMAGE: Option<&str> = option_env!("FRONTIER_STACK_IMAGE");
const LATEST_IMAGE: &str = "ghcr.io/alien-life/frontier-server:latest";

/// Where Docker comes from (shown with [`Problem::NoDocker`]).
pub const DOCKER_URL: &str = "https://www.docker.com/get-started/";

/// How long the game server may take to report ready after `docker compose up` (the first start also makes its keys).
const READY_TIMEOUT: Duration = Duration::from_secs(180);
/// How long Docker Desktop may take to come up after the launcher started it (Windows).
const DESKTOP_TIMEOUT: Duration = Duration::from_secs(150);

/// Other private networks to try when the compose file's default one is taken on this computer: (subnet, server, gateway).
const SUBNETS: [(&str, &str, &str); 3] = [
    ("10.253.37.0/28", "10.253.37.2", "10.253.37.3"),
    ("10.253.38.0/28", "10.253.38.2", "10.253.38.3"),
    ("172.31.253.0/28", "172.31.253.2", "172.31.253.3"),
];

pub fn image() -> String {
    if let Ok(v) = std::env::var("FRONTIER_IMAGE") {
        if !v.trim().is_empty() {
            return v.trim().to_string();
        }
    }
    BUILD_IMAGE.filter(|s| !s.trim().is_empty()).unwrap_or(LATEST_IMAGE).to_string()
}

/// What the stack is doing, for the window.
#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// nothing looked at yet
    Idle,
    Checking,
    /// Docker Desktop was found stopped and is being started
    StartingDocker,
    /// `docker compose up` is running: the last line it printed (a download on the first run)
    Starting(String),
    /// the containers are up; the game server is not ready yet
    Waiting,
    Ready,
    Failed(Problem),
}

/// Why the stack is not running, in terms the player can act on.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    NoDocker,
    DockerNotRunning,
    /// Linux: the daemon runs, this user may not talk to it
    DockerPermission,
    NoCompose,
    /// a published port is taken (0 = could not tell which)
    PortBusy(u16),
    /// the image could not be downloaded: (image, what Docker said)
    Image(String, String),
    /// containers of an older Frontier stack under another project name hold the stack's names
    OldStack,
    /// started, not ready in time
    Timeout,
    Other(String),
}

impl Problem {
    /// One short line (the play bar).
    pub fn short(&self) -> &'static str {
        match self {
            Problem::NoDocker => "Docker is not installed",
            Problem::DockerNotRunning => "Docker is not running",
            Problem::DockerPermission => "Docker: permission denied",
            Problem::NoCompose => "Docker Compose is missing",
            Problem::PortBusy(_) => "A port is already in use",
            Problem::Image(..) => "The server download failed",
            Problem::OldStack => "An older stack is in the way",
            Problem::Timeout => "The local server is slow to start",
            Problem::Other(_) => "The local server did not start",
        }
    }

    /// What happened and what to do, for the player.
    pub fn message(&self) -> String {
        match self {
            Problem::NoDocker => {
                if cfg!(windows) {
                    format!("Docker is not installed. The Frontier runs its game server in Docker: install Docker Desktop ({DOCKER_URL}), start it, then try again.")
                } else {
                    format!("Docker is not installed. The Frontier runs its game server in Docker: install Docker Engine with the Compose plugin ({DOCKER_URL}), then try again.")
                }
            }
            Problem::DockerNotRunning => {
                if cfg!(windows) {
                    "Docker is installed but not running. Start Docker Desktop, wait until it says it is running, then try again.".into()
                } else {
                    "Docker is installed but not running. Start it (for example: sudo systemctl start docker), then try again.".into()
                }
            }
            Problem::DockerPermission => "Docker is running, but this user may not use it (permission denied). Add yourself to the docker group \
                                          (sudo usermod -aG docker $USER), sign out and in again, then try again."
                .into(),
            Problem::NoCompose => "This Docker has no `docker compose` command. Install the Docker Compose plugin (Docker Desktop includes it), then try again.".into(),
            Problem::PortBusy(0) => "A port the local server needs is already in use by another program on this computer. Close that program \
                                     (or another copy of The Frontier), then try again."
                .into(),
            Problem::PortBusy(p) => format!(
                "Port {p} on this computer is already in use by another program, so the local server cannot start. Close that program (or another copy of The Frontier), then try again."
            ),
            Problem::Image(image, detail) => {
                format!("The game server for this launcher ({image}) could not be downloaded: {detail}. Check your internet connection and try again.")
            }
            Problem::OldStack => "Containers of an older Frontier stack are in the way. Remove them (docker rm -f frontier-server frontier-gateway frontier-control) \
                                  and try again: your saved characters are kept."
                .into(),
            Problem::Timeout => "The local server was started but did not become ready in time. Try again; if it keeps happening, look at \
                                 `docker compose -p frontier logs`."
                .into(),
            Problem::Other(s) => format!("The local server could not be started: {s}. Try again; `docker compose -p frontier logs` shows more."),
        }
    }
}

/// What Docker printed when a command failed -> the problem. `None` = the stack's private network overlaps another one (the
/// caller tries the next subnet).
pub fn classify(stderr: &str, image: &str) -> Option<Problem> {
    let low = stderr.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| low.contains(n));
    if has(&["pool overlaps", "overlaps with other one on this address space"]) {
        return None;
    }
    Some(if has(&["port is already allocated", "address already in use", "ports are not available", "only one usage of each socket address"]) {
        Problem::PortBusy(port_in(&low))
    } else if has(&["permission denied"]) && has(&["docker.sock", "docker daemon socket"]) {
        Problem::DockerPermission
    } else if has(&["cannot connect to the docker daemon", "error during connect", "docker daemon is not running", "docker_engine", "dockerdesktoplinuxengine"]) {
        Problem::DockerNotRunning
    } else if has(&["is already in use by container"]) {
        Problem::OldStack
    } else if has(&["manifest unknown", "pull access denied", "not found: manifest", "repository does not exist", "unauthorized", "denied", "no such host",
        "tls handshake timeout", "i/o timeout", "connection refused", "network is unreachable", "temporary failure in name resolution"])
    {
        Problem::Image(image.to_string(), last_line(stderr))
    } else {
        Problem::Other(last_line(stderr))
    })
}

/// The host port an "in use" message names: the number after a host address ("127.0.0.1:8360", "0.0.0.0:18443"), else one of
/// the stack's own ports if the text has it, else 0.
fn port_in(low: &str) -> u16 {
    let after = |at: usize| low[at..].chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse::<u16>().ok();
    for host in ["127.0.0.1:", "0.0.0.0:", "[::]:", "[::1]:"] {
        if let Some(p) = low.find(host).and_then(|i| after(i + host.len())) {
            return p;
        }
    }
    [8360u16, 18443].into_iter().find(|p| low.contains(&p.to_string())).unwrap_or(0)
}

fn last_line(s: &str) -> String {
    let l = s.lines().map(str::trim).filter(|l| !l.is_empty()).next_back().unwrap_or("no message from Docker");
    l.chars().take(240).collect()
}

/// One bring-up: which Docker, where the files go, what to ask for. [`Plan::for_launcher`] is the launcher's own; the tests make
/// theirs (another project, other ports).
pub struct Plan {
    /// the directory of docker-compose.yml (and of `.env` when another subnet had to be chosen)
    pub dir: PathBuf,
    pub compose: String,
    /// the control service: `http://127.0.0.1:8360`
    pub site: String,
    pub image: String,
    /// extra arguments right after `docker compose` (the tests: `-p <project>`)
    pub compose_args: Vec<String>,
    /// extra environment of the compose commands (the tests: other ports)
    pub env: Vec<(String, String)>,
    pub ready_timeout: Duration,
}

impl Plan {
    pub fn for_launcher(paths: &crate::paths::Paths) -> Plan {
        Plan {
            dir: paths.root.join("stack"),
            compose: COMPOSE.to_string(),
            site: crate::config::site(),
            image: image(),
            compose_args: Vec::new(),
            env: Vec::new(),
            ready_timeout: READY_TIMEOUT,
        }
    }
    fn file(&self) -> PathBuf {
        self.dir.join("docker-compose.yml")
    }
}

static PHASE: Mutex<Phase> = Mutex::new(Phase::Idle);
/// One bring-up at a time (the start-up check and PLAY may both ask).
static RUN: Mutex<()> = Mutex::new(());
/// The stack this launcher started (docker, its plan's directory and compose arguments): what [`stop_started`] stops.
static STARTED: Mutex<Option<(PathBuf, PathBuf, Vec<String>)>> = Mutex::new(None);
static REPAINT: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);

pub fn phase() -> Phase {
    PHASE.lock().map(|p| p.clone()).unwrap_or(Phase::Idle)
}

fn set_phase(p: Phase) {
    if let Ok(mut g) = PHASE.lock() {
        *g = p;
    }
    if let Ok(g) = REPAINT.lock() {
        if let Some(f) = g.as_ref() {
            f();
        }
    }
}

/// The window's repaint hook: called whenever the phase changes.
pub fn on_change(f: impl Fn() + Send + 'static) {
    if let Ok(mut g) = REPAINT.lock() {
        *g = Some(Box::new(f));
    }
}

/// Checks and, if needed, starts the stack in the background (the launcher's start, the "try again" link).
pub fn ensure_in_background(paths: crate::paths::Paths) {
    std::thread::spawn(move || {
        let _ = ensure(&paths);
    });
}

/// Makes sure the local stack answers: Ok when the game server is ready. Blocks (a first run downloads the image); the phase
/// says where it is.
pub fn ensure(paths: &crate::paths::Paths) -> Result<(), Problem> {
    let _one = RUN.lock().unwrap_or_else(|p| p.into_inner());
    let plan = Plan::for_launcher(paths);
    let r = ensure_with(&plan, &set_phase);
    match &r {
        Ok(started) => {
            if let Some(s) = started {
                if let Ok(mut g) = STARTED.lock() {
                    *g = Some(s.clone());
                }
            }
            set_phase(Phase::Ready);
        }
        Err(p) => set_phase(Phase::Failed(p.clone())),
    }
    r.map(|_| ())
}

/// Stops the stack if this launcher started it (the launcher's exit). Does not wait for Docker.
pub fn stop_started() {
    let Some((docker, dir, args)) = STARTED.lock().ok().and_then(|mut g| g.take()) else { return };
    let mut c = compose(&docker, &dir, &args);
    c.arg("stop").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let _ = c.spawn();
}

/// The control service's view: Some((game server ready, the gateway has its key)) when it answers at all.
fn control_state(site: &str) -> Option<(bool, bool)> {
    let cfg = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(2))).build();
    let mut resp = ureq::Agent::new_with_config(cfg).get(&format!("{}/api/launcher/connect", site.trim_end_matches('/'))).call().ok()?;
    if resp.status().as_u16() != 200 {
        return None;
    }
    let v: serde_json::Value = resp.body_mut().read_json().ok()?;
    Some((
        v.get("server_ready").and_then(|x| x.as_bool()).unwrap_or(false),
        v.get("gateway_key").and_then(|x| x.as_str()).is_some_and(|k| !k.is_empty()),
    ))
}

fn wait_ready(site: &str, timeout: Duration) -> bool {
    let t0 = Instant::now();
    loop {
        if control_state(site) == Some((true, true)) {
            return true;
        }
        if t0.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(700));
    }
}

fn quiet(cmd: &mut Command) -> &mut Command {
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flashes behind the launcher
    }
    cmd
}

fn docker_candidates() -> Vec<PathBuf> {
    let mut v = vec![PathBuf::from("docker")];
    if cfg!(windows) {
        for base in ["ProgramFiles", "ProgramW6432"] {
            if let Some(p) = std::env::var_os(base) {
                v.push(Path::new(&p).join("Docker").join("Docker").join("resources").join("bin").join("docker.exe"));
            }
        }
    } else {
        v.extend(["/usr/bin/docker", "/usr/local/bin/docker", "/snap/bin/docker"].map(PathBuf::from));
    }
    v
}

/// The docker program, if there is one (it answers `--version`).
fn find_docker() -> Option<PathBuf> {
    docker_candidates().into_iter().find(|d| quiet(&mut Command::new(d)).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success()))
}

/// `docker info`: Ok when the daemon answers, else what it said.
fn daemon(docker: &Path) -> Result<(), String> {
    match quiet(&mut Command::new(docker)).args(["info", "--format", "{{.ServerVersion}}"]).stdout(Stdio::null()).stderr(Stdio::piped()).output() {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(String::from_utf8_lossy(&o.stderr).into_owned()),
        Err(e) => Err(e.to_string()),
    }
}

/// Windows: Docker Desktop's program, if installed.
fn docker_desktop() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    ["ProgramFiles", "ProgramW6432"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|p| Path::new(&p).join("Docker").join("Docker").join("Docker Desktop.exe"))
        .find(|p| p.is_file())
}

fn compose(docker: &Path, dir: &Path, args: &[String]) -> Command {
    let mut c = Command::new(docker);
    quiet(&mut c).arg("compose").args(args).arg("-f").arg(dir.join("docker-compose.yml")).args(["--ansi", "never"]).current_dir(dir);
    c
}

/// `docker compose up -d`, its output line by line into the phase. Err = everything it printed.
fn up(docker: &Path, plan: &Plan, env: &[(String, String)], on_phase: &dyn Fn(Phase)) -> Result<(), String> {
    let mut c = compose(docker, &plan.dir, &plan.compose_args);
    c.args(["up", "-d", "--no-build", "--remove-orphans"]).stdout(Stdio::null()).stderr(Stdio::piped());
    if std::env::var_os("FRONTIER_IMAGE").is_none() {
        c.env("FRONTIER_IMAGE", &plan.image);
    }
    for (k, v) in plan.env.iter().chain(env) {
        c.env(k, v);
    }
    let mut child = c.spawn().map_err(|e| e.to_string())?;
    let mut all = String::new();
    if let Some(err) = child.stderr.take() {
        for line in BufReader::new(err).lines().map_while(Result::ok) {
            let line = line.trim().to_string();
            if !line.is_empty() {
                on_phase(Phase::Starting(line.chars().take(120).collect()));
                all.push_str(&line);
                all.push('\n');
            }
        }
    }
    match child.wait() {
        Ok(s) if s.success() => Ok(()),
        Ok(_) => Err(all),
        Err(e) => Err(e.to_string()),
    }
}

/// The bring-up itself. Ok(None) = the stack was already running (not this launcher's to stop); Ok(Some(..)) = started here.
pub fn ensure_with(plan: &Plan, on_phase: &dyn Fn(Phase)) -> Result<Option<(PathBuf, PathBuf, Vec<String>)>, Problem> {
    on_phase(Phase::Checking);
    match control_state(&plan.site) {
        Some((true, true)) => return Ok(None),
        // answering but not ready: somebody is starting it right now (play.sh, another launcher)
        Some(_) => {
            on_phase(Phase::Waiting);
            return if wait_ready(&plan.site, plan.ready_timeout) { Ok(None) } else { Err(Problem::Timeout) };
        }
        None => {}
    }
    let docker = find_docker().ok_or(Problem::NoDocker)?;
    if let Err(said) = daemon(&docker) {
        let why = classify(&said, &plan.image).unwrap_or(Problem::DockerNotRunning);
        if why == Problem::DockerPermission {
            return Err(why);
        }
        // Windows: start Docker Desktop for the player and wait for it
        let Some(desktop) = docker_desktop() else { return Err(Problem::DockerNotRunning) };
        on_phase(Phase::StartingDocker);
        let _ = quiet(&mut Command::new(desktop)).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        let t0 = Instant::now();
        while daemon(&docker).is_err() {
            if t0.elapsed() >= DESKTOP_TIMEOUT {
                return Err(Problem::DockerNotRunning);
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    }
    if !quiet(&mut Command::new(&docker)).args(["compose", "version"]).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success()) {
        return Err(Problem::NoCompose);
    }
    std::fs::create_dir_all(&plan.dir).map_err(|e| Problem::Other(format!("cannot write {}: {e}", plan.dir.display())))?;
    std::fs::write(plan.file(), &plan.compose).map_err(|e| Problem::Other(format!("cannot write {}: {e}", plan.file().display())))?;

    // the compose file's own network first (or the one an earlier run chose: .env beside the file), then the others
    on_phase(Phase::Starting("Starting the local server".into()));
    let mut result = up(&docker, plan, &[], on_phase);
    let mut tries = SUBNETS.iter();
    while let Err(said) = &result {
        if classify(said, &plan.image).is_some() {
            break;
        }
        let Some((net, server, gateway)) = tries.next() else { break };
        let env = [("FRONTIER_SUBNET", net), ("FRONTIER_SERVER_IP", server), ("FRONTIER_GATEWAY_IP", gateway)].map(|(k, v)| (k.to_string(), v.to_string()));
        result = up(&docker, plan, &env, on_phase);
        if result.is_ok() {
            // remembered for the next start (compose reads .env beside its file)
            let text: String = env.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
            let _ = std::fs::write(plan.dir.join(".env"), text);
        }
    }
    if let Err(said) = result {
        return Err(classify(&said, &plan.image).unwrap_or_else(|| Problem::Other("no free private network for the local server (four were tried)".into())));
    }
    on_phase(Phase::Waiting);
    if !wait_ready(&plan.site, plan.ready_timeout) {
        return Err(Problem::Timeout);
    }
    Ok(Some((docker, plan.dir.clone(), plan.compose_args.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_carried_compose_file_is_the_released_stack() {
        // no build section (a player has no source tree), the image is a variable the launcher sets, one fixed project name
        assert!(COMPOSE.contains("\nname: frontier\n"), "the project name is fixed");
        assert!(COMPOSE.contains("image: ${FRONTIER_IMAGE:-"), "the image comes from the launcher");
        assert!(!COMPOSE.contains("build:"), "nothing to build on a player's machine");
        assert!(!COMPOSE.contains('\r'), "LF line endings on every platform");
        for s in ["  init:", "  server:", "  gateway:", "  control:"] {
            assert!(COMPOSE.contains(s), "{s}");
        }
        // local only: every published port on loopback, the subnets the retry sets are the file's variables
        for line in COMPOSE.lines().filter(|l| l.trim_start().starts_with("- \"") && l.contains(':')) {
            assert!(line.contains("\"127.0.0.1:"), "published on loopback only: {line}");
        }
        for v in ["FRONTIER_SUBNET", "FRONTIER_SERVER_IP", "FRONTIER_GATEWAY_IP"] {
            assert!(COMPOSE.contains(&format!("${{{v}:-")), "{v}");
        }
    }

    #[test]
    fn the_image_is_this_build_s_or_the_latest() {
        let i = image();
        assert!(i.contains('/') && i.contains(':'), "{i}");
        if BUILD_IMAGE.is_none() && std::env::var_os("FRONTIER_IMAGE").is_none() {
            assert_eq!(i, LATEST_IMAGE);
        }
    }

    #[test]
    fn docker_s_words_become_the_player_s_problem() {
        let img = "ghcr.io/x/y:v1";
        let c = |s: &str| classify(s, img);
        assert_eq!(
            c("Error response from daemon: driver failed programming external connectivity on endpoint frontier-control: Bind for 127.0.0.1:8360 failed: port is already allocated"),
            Some(Problem::PortBusy(8360))
        );
        assert_eq!(
            c("Error response from daemon: Ports are not available: exposing port UDP 127.0.0.1:18443 -> 0.0.0.0:0: listen udp 127.0.0.1:18443: bind: Only one usage of each socket address"),
            Some(Problem::PortBusy(18443))
        );
        assert_eq!(c("failed to bind host port for 127.0.0.1:9999:172.18.0.2:8360/tcp: address already in use"), Some(Problem::PortBusy(9999)));
        assert_eq!(c("Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?"), Some(Problem::DockerNotRunning));
        assert_eq!(
            c("error during connect: Get \"http://%2F%2F.%2Fpipe%2FdockerDesktopLinuxEngine/v1.47/info\": open //./pipe/dockerDesktopLinuxEngine: The system cannot find the file specified."),
            Some(Problem::DockerNotRunning)
        );
        assert_eq!(
            c("permission denied while trying to connect to the Docker daemon socket at unix:///var/run/docker.sock: Get ..."),
            Some(Problem::DockerPermission)
        );
        assert_eq!(c("failed to create network frontier_frontier: Error response from daemon: Pool overlaps with other one on this address space"), None);
        assert_eq!(
            c("Error response from daemon: Conflict. The container name \"/frontier-server\" is already in use by container \"abc\". You have to remove (or rename) that container"),
            Some(Problem::OldStack)
        );
        assert!(matches!(c("server Pulling\nError response from daemon: manifest unknown"), Some(Problem::Image(i, d)) if i == img && d.contains("manifest unknown")));
        assert!(matches!(c("Error response from daemon: Head \"https://ghcr.io/v2/x/y/manifests/v1\": denied"), Some(Problem::Image(..))));
        assert!(matches!(c("dial tcp: lookup ghcr.io: no such host"), Some(Problem::Image(..))));
        assert!(matches!(c("something nobody expected\n\n"), Some(Problem::Other(s)) if s == "something nobody expected"));
    }

    #[test]
    fn every_problem_says_what_to_do() {
        for p in [
            Problem::NoDocker,
            Problem::DockerNotRunning,
            Problem::DockerPermission,
            Problem::NoCompose,
            Problem::PortBusy(0),
            Problem::PortBusy(8360),
            Problem::Image("i".into(), "d".into()),
            Problem::OldStack,
            Problem::Timeout,
            Problem::Other("x".into()),
        ] {
            let m = p.message();
            assert!(m.len() > 40 && !p.short().is_empty(), "{m}");
            assert!(m.contains("try again") || m.contains("Try again"), "{m}");
        }
        assert!(Problem::PortBusy(8360).message().contains("8360"));
        assert!(Problem::NoDocker.message().contains(DOCKER_URL));
    }

    /// The real thing against this computer's Docker: `FRONTIER_STACK_TEST_IMAGE=<a local image> cargo test -p frontier-launcher
    /// stack::tests::brings_up -- --ignored`. Its own project, ports and network, removed again at the end.
    #[test]
    #[ignore = "needs Docker and an image: FRONTIER_STACK_TEST_IMAGE"]
    fn brings_up_a_stack_and_finds_it_running_the_second_time() {
        let image = std::env::var("FRONTIER_STACK_TEST_IMAGE").expect("FRONTIER_STACK_TEST_IMAGE");
        let dir = std::env::temp_dir().join(format!("frontier-stack-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // other container names than a player's stack: the fixed names are dropped (compose then names them after the project)
        let text: String = COMPOSE.lines().filter(|l| !l.trim_start().starts_with("container_name:")).map(|l| format!("{l}\n")).collect();
        let plan = Plan {
            dir: dir.clone(),
            compose: text,
            site: "http://127.0.0.1:18363".into(),
            image,
            compose_args: vec!["-p".into(), "frontier-stacktest".into()],
            env: [("FRONTIER_CONTROL_PORT", "18363"), ("FRONTIER_GATEWAY_PORT", "18445"), ("FRONTIER_SUBNET", "10.253.39.0/28"),
                ("FRONTIER_SERVER_IP", "10.253.39.2"), ("FRONTIER_GATEWAY_IP", "10.253.39.3")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .to_vec(),
            ready_timeout: Duration::from_secs(120),
        };
        let seen = Mutex::new(Vec::new());
        let note = |p: Phase| seen.lock().unwrap().push(p);
        let first = ensure_with(&plan, &note);
        let docker = find_docker().expect("docker");
        let down = || {
            let mut c = compose(&docker, &dir, &plan.compose_args);
            for (k, v) in &plan.env {
                c.env(k, v);
            }
            let _ = c.args(["down", "-v", "--remove-orphans"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
            let _ = std::fs::remove_dir_all(&dir);
        };
        let started = match first {
            Ok(s) => s,
            Err(p) => {
                down();
                panic!("{}", p.message());
            }
        };
        let second = ensure_with(&plan, &|_| {});
        let phases = seen.lock().unwrap().clone();
        down();
        assert!(started.is_some(), "the first call starts it");
        assert_eq!(second, Ok(None), "the second finds it running and leaves it alone");
        assert_eq!(phases.first(), Some(&Phase::Checking));
        assert!(phases.iter().any(|p| matches!(p, Phase::Starting(_))) && phases.contains(&Phase::Waiting), "{phases:?}");
    }
    /// Docker's real words for two dead ends, on this computer: a taken port and an image that is not there.
    #[test]
    #[ignore = "needs Docker, an image (FRONTIER_STACK_TEST_IMAGE) and the network"]
    fn names_a_taken_port_and_a_missing_image() {
        let image = std::env::var("FRONTIER_STACK_TEST_IMAGE").expect("FRONTIER_STACK_TEST_IMAGE");
        let docker = find_docker().expect("docker");
        let text: String = COMPOSE.lines().filter(|l| !l.trim_start().starts_with("container_name:")).map(|l| format!("{l}\n")).collect();
        let plan = |tag: &str, image: &str| Plan {
            dir: std::env::temp_dir().join(format!("frontier-stack-test-{tag}-{}", std::process::id())),
            compose: text.clone(),
            site: "http://127.0.0.1:18364".into(),
            image: image.to_string(),
            compose_args: vec!["-p".into(), format!("frontier-stacktest-{tag}")],
            env: [("FRONTIER_CONTROL_PORT", "18364"), ("FRONTIER_GATEWAY_PORT", "18446"), ("FRONTIER_SUBNET", "10.253.40.0/28"),
                ("FRONTIER_SERVER_IP", "10.253.40.2"), ("FRONTIER_GATEWAY_IP", "10.253.40.3")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .to_vec(),
            ready_timeout: Duration::from_secs(60),
        };
        let down = |p: &Plan| {
            let mut c = compose(&docker, &p.dir, &p.compose_args);
            for (k, v) in &p.env {
                c.env(k, v);
            }
            let _ = c.args(["down", "-v", "--remove-orphans"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
            let _ = std::fs::remove_dir_all(&p.dir);
        };
        // 1. another program holds the control port
        let holder = std::net::TcpListener::bind("127.0.0.1:18364").expect("the test's own port");
        let busy = plan("port", &image);
        let r = ensure_with(&busy, &|_| {});
        down(&busy);
        drop(holder);
        assert_eq!(r, Err(Problem::PortBusy(18364)));
        // 2. an image nobody published
        let missing = plan("image", "ghcr.io/alien-life/frontier-server:no-such-tag-for-the-test");
        let r = ensure_with(&missing, &|_| {});
        down(&missing);
        assert!(matches!(&r, Err(Problem::Image(i, _)) if i.ends_with("no-such-tag-for-the-test")), "{r:?}");
    }

}
