//! The THE FRONTIER game gateway: QUIC edge for the launcher. It checks the website's game tickets, serves the session manifest,
//! relays the funnel and notice streams to the game server, and relays peer datagrams between consoles.

pub mod allow_list;
pub mod broker;
pub mod conn;
pub mod crash;
pub mod identity;
pub mod invite;
pub mod manifest_store;
pub mod registry;
pub mod relay;
pub mod version_gate;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use quinn::{IdleTimeout, TransportConfig, VarInt};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

use manifest_store::ManifestStore;
use registry::Registry;

/// Configuration of a gateway.
#[derive(Clone, Debug)]
pub struct ServeConfig {
    pub listen: SocketAddr,
    pub state_dir: PathBuf,
    pub manifest_dir: PathBuf,
    /// The website's Ed25519 public key (raw 32 bytes) that signs game tickets.
    pub site_key: [u8; 32],
    /// The game server's address (its funnel TCP and UDP port, its notice TCP port).
    pub upstream: Ipv4Addr,
    pub funnel_port: u16,
    pub notice_port: u16,
    /// The game server's fireteam invite broker (None = no invites).
    pub broker: Option<broker::BrokerCfg>,
    /// CR: where crash reports from launchers are stored (None = refused, the launcher keeps them; crash.rs).
    pub crash: Option<crash::CrashCfg>,
}

/// State shared by all connections.
pub struct Shared {
    pub upstream: Ipv4Addr,
    pub funnel_port: u16,
    pub notice_port: u16,
    pub broker: Option<broker::BrokerCfg>,
    pub site_key: [u8; 32],
    pub manifests: ManifestStore,
    pub registry: Registry,
    pub next_conn: AtomicU64,
    /// VG: the launcher version gate (`<manifest dir>/gate.json`; no file = no gate).
    pub gate: version_gate::GateStore,
    /// The account allow list (`<manifest dir>/allow.json`; no file = every account may connect).
    pub allow: allow_list::AllowStore,
    /// CR: the crash report store (None = reports refused).
    pub crash: Option<crash::CrashStore>,
}

/// A running gateway. `shutdown` sends Bye to every connection and stops it.
pub struct Running {
    addr: SocketAddr,
    fingerprint: String,
    endpoint: quinn::Endpoint,
    shutdown_tx: watch::Sender<bool>,
    accept: JoinHandle<()>,
}

impl Running {
    /// The bound address (useful with port 0).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The certificate fingerprint the launcher pins (64 hex digits).
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Says Bye to every connection, waits up to five seconds for them to close, then closes the endpoint.
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.accept.await;
        self.endpoint.close(VarInt::from_u32(0), b"gateway restarting");
        let _ = tokio::time::timeout(Duration::from_secs(2), self.endpoint.wait_idle()).await;
    }
}

fn transport() -> Result<TransportConfig> {
    let mut tc = TransportConfig::default();
    tc.datagram_receive_buffer_size(Some(1 << 20));
    tc.datagram_send_buffer_size(1 << 20);
    tc.keep_alive_interval(Some(Duration::from_secs(5)));
    tc.max_idle_timeout(Some(IdleTimeout::try_from(Duration::from_secs(30)).context("idle timeout")?));
    tc.max_concurrent_bidi_streams(VarInt::from_u32(128));
    Ok(tc)
}

/// Starts the gateway: loads (or makes) its identity, validates the manifest, binds the QUIC endpoint and begins accepting.
pub async fn start(cfg: ServeConfig) -> Result<Running> {
    let identity = identity::load_or_create(&cfg.state_dir)?;
    let manifests = ManifestStore::new(cfg.manifest_dir.clone());
    manifests.load().context("the session manifest does not load")?;
    let tls = identity.tls_server_config()?;
    let mut server = quinn::ServerConfig::with_crypto(Arc::new(quinn::crypto::rustls::QuicServerConfig::try_from(tls)?));
    server.transport_config(Arc::new(transport()?));
    let endpoint = quinn::Endpoint::server(server, cfg.listen).with_context(|| format!("binding {}", cfg.listen))?;
    let addr = endpoint.local_addr()?;
    let fingerprint = identity.fingerprint();
    let shared = Arc::new(Shared {
        upstream: cfg.upstream,
        funnel_port: cfg.funnel_port,
        notice_port: cfg.notice_port,
        broker: cfg.broker.clone(),
        site_key: cfg.site_key,
        manifests,
        registry: Registry::default(),
        next_conn: AtomicU64::new(1),
        gate: version_gate::GateStore::new(cfg.manifest_dir.join(version_gate::FILE)),
        allow: allow_list::AllowStore::new(cfg.manifest_dir.join(allow_list::FILE)),
        crash: cfg.crash.clone().map(crash::CrashStore::new).transpose()?,
    });
    if let Some(b) = cfg.broker.clone() {
        tokio::spawn(invite::probe(b));
    }
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let accept = tokio::spawn(accept_loop(endpoint.clone(), shared, shutdown_rx));
    tracing::info!(%addr, %fingerprint, upstream = %cfg.upstream, funnel = cfg.funnel_port, notice = cfg.notice_port, "gateway listening");
    Ok(Running { addr, fingerprint, endpoint, shutdown_tx, accept })
}

async fn accept_loop(endpoint: quinn::Endpoint, shared: Arc<Shared>, mut shutdown: watch::Receiver<bool>) {
    let mut set = JoinSet::new();
    loop {
        tokio::select! {
            inc = endpoint.accept() => match inc {
                Some(i) => {
                    set.spawn(conn::handle(i, shared.clone(), shutdown.clone()));
                }
                None => break,
            },
            Some(_) = set.join_next(), if !set.is_empty() => {}
            _ = shutdown.changed() => break,
        }
    }
    // let the connections say bye and finish
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        while set.join_next().await.is_some() {}
    })
    .await;
}
