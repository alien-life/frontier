//! Assembly and lifecycle (server.py `Server.start` / `stop`, `__main__.py` main): `<run-dir>/server/` holds server.jsonl
//! and the `ready` file (written once every listener is bound, removed at stop: the harness contract).
//!
//! ```ignore
//! let core = Core::open(settings)?;                 // log, directory, store
//! let services = Services::stubs(&core.log);        // wave 2: the real router / http / raw / notice services
//! let server = Server::start(core, services).await?;
//! server.shutdown("signal").await;
//! ```

use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::config::Settings;
use crate::conn::{accept_loop, ConnEnv, Limiter};
use crate::directory::Directory;
use crate::fields;
use crate::link::LinkConfig;
use crate::log::{BlobPolicy, Logger};
use crate::notice::{self, NoticeConfig, NoticeConns};
use crate::services::Services;
use crate::store::Store;

/// The shared parts services are built from.
pub struct Core {
    pub settings: Arc<Settings>,
    pub settings_rx: watch::Receiver<Arc<Settings>>,
    settings_tx: watch::Sender<Arc<Settings>>,
    pub log: Logger,
    pub directory: Directory,
    pub store: Store,
    pub notice: NoticeConns,
    pub out_dir: PathBuf,
    signon: crate::wire::SignonRef,
}

impl Core {
    /// The sign-on registry of this process (the HTTP sign-on writes it, every BAP link's hello reads it).
    pub fn signon(&self) -> crate::wire::SignonRef {
        self.signon.clone()
    }

    /// Opens `<run-dir>/server/server.jsonl` and starts the directory and the store (needs a tokio runtime).
    pub fn open(settings: Settings) -> std::io::Result<Core> {
        let run_dir = settings
            .server
            .run_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));
        let out_dir = run_dir.join("server");
        std::fs::create_dir_all(&out_dir)?;
        let _ = std::fs::remove_file(out_dir.join("ready"));
        let c = &settings.server;
        let log = Logger::open(
            &out_dir.join("server.jsonl"),
            c.log_queue,
            BlobPolicy {
                hex: c.log_hex,
                limit: c.max_log_bytes,
            },
        )?;
        let directory = Directory::spawn(65_536);
        let store = Store::spawn(log.clone(), 65_536);
        let settings = Arc::new(settings);
        let (settings_tx, settings_rx) = watch::channel(settings.clone());
        Ok(Core {
            settings,
            settings_rx,
            settings_tx,
            log,
            directory,
            store,
            notice: NoticeConns::default(),
            out_dir,
            signon: crate::wire::new_signon_ref(),
        })
    }
}

pub struct Server {
    pub core: Core,
    pub funnel: std::net::SocketAddr,
    pub notice: Option<std::net::SocketAddr>,
    pub limiter: Arc<Limiter>,
    cancel: CancellationToken,
    tracker: TaskTracker,
    conn_seq: Arc<AtomicU64>,
}

fn raise_nofile(want: u64) -> Option<u64> {
    let (soft, hard) = rlimit::Resource::NOFILE.get().ok()?;
    let want = want.min(hard);
    if want > soft && rlimit::Resource::NOFILE.set(want, hard).is_ok() {
        return Some(want);
    }
    Some(soft)
}

async fn bind(
    core: &Core,
    addr: &str,
    port: u16,
    kind: &str,
    transport: &str,
) -> std::io::Result<TcpListener> {
    match TcpListener::bind((addr, port)).await {
        Ok(l) => {
            let p = l.local_addr()?.port();
            core.log.write(
                "listen",
                fields![
                    ("transport", transport),
                    ("kind", kind),
                    ("addr", addr),
                    ("port", p)
                ],
            );
            Ok(l)
        }
        Err(e) => {
            core.log.write(
                "listen_failed",
                fields![
                    ("transport", transport),
                    ("kind", kind),
                    ("addr", addr),
                    ("port", port),
                    ("error", e.to_string())
                ],
            );
            Err(e)
        }
    }
}

impl Server {
    pub async fn start(core: Core, services: Services) -> std::io::Result<Server> {
        let s = core.settings.clone();
        let c = &s.server;
        let nofile = raise_nofile(c.nofile);
        core.log.write(
            "start",
            fields![
                ("pid", std::process::id()),
                (
                    "server",
                    format!("frontier-server {}", env!("CARGO_PKG_VERSION"))
                ),
                ("addr", c.addr.as_str()),
                ("tcp_port", c.tcp_port),
                ("udp_port", c.udp_port),
                ("direct_tcp", c.direct_tcp.clone()),
                ("direct_udp", c.direct_udp.clone()),
                (
                    "dns_answer",
                    c.dns_answer.clone().unwrap_or_else(|| c.addr.clone())
                ),
                (
                    "rules",
                    s.rules
                        .path
                        .as_ref()
                        .map_or_else(|| "(composed)".to_string(), |p| p.display().to_string())
                ),
                ("ca_cert", Value::Null),
                (
                    "tls_error",
                    "TLS is not ported (the 360 path is plaintext behind the gateway)"
                ),
                ("identity_from", c.identity_from.clone()),
                ("identity_required", c.identity_required),
                ("max_connections", c.max_connections),
                ("max_connections_per_key", c.max_connections_per_key),
                ("stream_dumps", false),
                ("nofile", nofile.map_or(Value::Null, Value::from)),
            ],
        );
        log_rules(&core.log, &s);
        let cancel = CancellationToken::new();
        let tracker = TaskTracker::new();
        let limiter = Limiter::new(
            c.max_connections,
            c.max_connections_per_key,
            core.log.clone(),
        );
        let conn_seq = Arc::new(AtomicU64::new(0));
        let env = ConnEnv {
            cfg: Arc::new(c.clone()),
            log: core.log.clone(),
            services: services.clone(),
            directory: core.directory.clone(),
            limiter: limiter.clone(),
            cancel: cancel.clone(),
            conn_seq: conn_seq.clone(),
            sign_in: crate::wire::sign_in_config(&s.bap()),
            link_cfg: LinkConfig {
                stats_interval: Duration::from_secs_f64(c.bap_stats_interval.max(0.0)),
                frame_log: c.bap_frame_log,
                mailbox: c.link_mailbox.max(1),
                out_queue: c.link_out_queue.max(1),
            },
        };
        let funnel_l = bind(&core, &c.addr, c.tcp_port, "funnel", "tcp").await?;
        let funnel = funnel_l.local_addr()?;
        let mut bound_tcp = vec![json!({"port": funnel.port(), "kind": "funnel"})];
        tracker.spawn(accept_loop(
            funnel_l,
            "funnel",
            env.clone(),
            tracker.clone(),
        ));
        for port in &c.direct_tcp {
            if let Ok(l) = bind(&core, &c.addr, *port, "direct", "tcp").await {
                bound_tcp.push(json!({"port": l.local_addr()?.port(), "kind": "direct"}));
                tracker.spawn(accept_loop(l, "direct", env.clone(), tracker.clone()));
            }
        }
        let mut notice_addr = None;
        if let Some(ncfg) = NoticeConfig::from_settings(&s) {
            let l = bind(&core, &ncfg.host, ncfg.port, "notice", "tcp").await?;
            notice_addr = Some(l.local_addr()?);
            bound_tcp.push(json!({"port": l.local_addr()?.port(), "kind": "notice"}));
            tracker.spawn(notice::serve(
                l,
                ncfg,
                core.notice.clone(),
                services.notice.clone(),
                core.log.clone(),
                c.notice_out_queue,
                cancel.clone(),
                tracker.clone(),
            ));
        }
        if c.rules_reload_s > 0.0 {
            tracker.spawn(watch_rules(
                core.settings_tx.clone(),
                core.log.clone(),
                Duration::from_secs_f64(c.rules_reload_s),
                cancel.clone(),
            ));
        }
        let ready = json!({
            "pid": std::process::id(), "addr": c.addr, "tcp_port": funnel.port(), "udp_port": c.udp_port,
            "bound": {"tcp": bound_tcp, "udp": []}, "ca_cert": null, "log": core.log.path().display().to_string(),
            "rules": s.rules.path.as_ref().map(|p| p.display().to_string()),
            "notice_port": notice_addr.map(|a| a.port()),
        });
        let ready_path = core.out_dir.join("ready");
        let tmp = core.out_dir.join("ready.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&ready).unwrap_or_default())?;
        std::fs::rename(&tmp, &ready_path)?;
        let fields_ready = ready
            .as_object()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|(k, v)| (k.into(), v))
            .collect();
        core.log.write("ready", fields_ready);
        Ok(Server {
            core,
            funnel,
            notice: notice_addr,
            limiter,
            cancel,
            tracker,
            conn_seq,
        })
    }

    /// Graceful stop: listeners close, every connection is asked to end (links close through their own path, so services
    /// hear `link_closed`), up to `shutdown_grace_s` is given, the store is flushed, `stop` is logged, the log flushed.
    pub async fn shutdown(self) {
        self.shutdown_with(async {}).await
    }

    /// [`Self::shutdown`] with a step between the connections' end and the Store's flush (R1-9: the services write what
    /// they still hold, e.g. the accounts book, so the flush covers it); bounded by 10 s.
    pub async fn shutdown_with(self, before_store_flush: impl std::future::Future<Output = ()>) {
        let grace = Duration::from_secs_f64(self.core.settings.server.shutdown_grace_s.max(0.0));
        self.cancel.cancel();
        self.tracker.close();
        let clean = tokio::time::timeout(grace, self.tracker.wait())
            .await
            .is_ok();
        let _ = tokio::time::timeout(Duration::from_secs(10), before_store_flush).await;
        let flushed = tokio::time::timeout(Duration::from_secs(10), self.core.store.flush())
            .await
            .is_ok();
        let _ = std::fs::remove_file(self.core.out_dir.join("ready"));
        self.core.log.write(
            "stop",
            fields![
                (
                    "connections",
                    self.conn_seq.load(std::sync::atomic::Ordering::Relaxed)
                ),
                ("clean", clean),
                ("store_flushed", flushed),
                ("log_dropped", self.core.log.dropped())
            ],
        );
        self.core.log.flush().await;
    }

    pub fn log(&self) -> &Logger {
        &self.core.log
    }
}

fn log_rules(log: &Logger, s: &Settings) {
    let enabled: Vec<Value> = s
        .rules
        .rules
        .iter()
        .filter(|r| r.enabled)
        .map(|r| Value::from(r.name.as_str()))
        .collect();
    let mut f = fields![
        (
            "path",
            s.rules
                .path
                .as_ref()
                .map_or_else(|| "(composed)".to_string(), |p| p.display().to_string())
        ),
        ("rules", enabled),
        ("count", s.rules.rules.len()),
    ];
    if !s.server.rule_overrides.is_empty() {
        f.push((
            "setting_overrides".into(),
            Value::Object(s.rules.overrides_applied.clone()),
        ));
        f.push((
            "setting_overrides_unmatched".into(),
            Value::from(s.rules.overrides_unmatched.clone()),
        ));
    }
    log.write("rules_loaded", f);
}

/// rules.py `RuleTable.watch`: a changed rules file (mtime or size) is re-read; a file that does not parse is reported
/// and the previous table stays.
async fn watch_rules(
    tx: watch::Sender<Arc<Settings>>,
    log: Logger,
    every: Duration,
    cancel: CancellationToken,
) {
    let sig = |p: &PathBuf| {
        std::fs::metadata(p)
            .ok()
            .map(|m| (m.modified().ok(), m.len()))
    };
    let Some(path) = tx.borrow().rules.path.clone() else {
        return;
    };
    let mut last = sig(&path);
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(every) => {}
        }
        let now = sig(&path);
        if now == last {
            continue;
        }
        last = now;
        let cur = tx.borrow().clone();
        match cur.reload_rules() {
            Ok(next) => {
                log_rules(&log, &next);
                let _ = tx.send(Arc::new(next));
            }
            Err(e) => log.write(
                "rules_error",
                fields![
                    ("path", path.display().to_string()),
                    ("error", e.to_string())
                ],
            ),
        }
    }
}
