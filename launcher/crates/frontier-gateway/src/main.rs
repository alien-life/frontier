//! frontier-gateway: the QUIC game edge of THE FRONTIER (see XeniaDestiny/research/release/PLAN_LAUNCHER.md, section 6).

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;

#[cfg(feature = "dev")]
use anyhow::bail;
use anyhow::{Context, Result};
#[cfg(feature = "dev")]
use base64::Engine as _;
use clap::{Parser, Subcommand};
use frontier_gateway::{identity, ServeConfig};
#[cfg(feature = "dev")]
use frontier_proto::ticket::{self, Claims};
use tokio::signal::unix::{signal, SignalKind};

#[derive(Parser)]
#[command(name = "frontier-gateway", version, about = "THE FRONTIER game gateway")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Runs the gateway until SIGINT or SIGTERM.
    Serve {
        #[arg(long, default_value = "0.0.0.0:18443")]
        listen: SocketAddr,
        #[arg(long)]
        state: PathBuf,
        #[arg(long)]
        manifest: PathBuf,
        /// The website's Ed25519 public key: base64 of 32 bytes, or @file holding it.
        #[arg(long)]
        site_key: String,
        /// The game server's private IPv4 address.
        #[arg(long)]
        upstream: Ipv4Addr,
        #[arg(long, default_value_t = 18080)]
        funnel_port: u16,
        #[arg(long, default_value_t = 18090)]
        notice_port: u16,
        /// The game server's fireteam invite broker (host:port on its private network). Both broker options unset = no invites.
        #[arg(long, requires = "broker_secret_file")]
        broker: Option<SocketAddr>,
        /// The broker's secret: the hex file the server reads (fireteam_x360.py broker.secret_file).
        #[arg(long, requires = "broker")]
        broker_secret_file: Option<PathBuf>,
        /// CR: store the launchers' crash reports in this directory (unset = refused; the launcher keeps them).
        #[arg(long)]
        crash_reports: Option<PathBuf>,
        /// CR: the crash report store's cap in MB (the oldest reports are removed first).
        #[arg(long, default_value_t = 512)]
        crash_store_mb: u64,
        /// CR: crash reports per account in any 24 hours.
        #[arg(long, default_value_t = 10)]
        crash_per_day: u32,
    },
    /// CR: lists the stored crash reports (read only): one line each, or the meta files as JSON lines with --json.
    CrashList {
        #[arg(long)]
        dir: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Creates the gateway certificate if missing and prints its pin: FRONTIER_GATEWAY_KEY=<sha256 hex>.
    Keyinfo {
        #[arg(long)]
        state: PathBuf,
    },
    /// Development only: makes (or reuses) a site key pair in <state>/dev_site.key and prints the public key.
    #[cfg(feature = "dev")]
    DevKey {
        #[arg(long)]
        state: PathBuf,
    },
    /// Development only: prints a game ticket signed with the dev site key.
    #[cfg(feature = "dev")]
    DevTicket {
        #[arg(long)]
        state: PathBuf,
        #[arg(long)]
        aid: u64,
        #[arg(long)]
        tag: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();
    match Cli::parse().cmd {
        Cmd::Serve { listen, state, manifest, site_key, upstream, funnel_port, notice_port, broker, broker_secret_file, crash_reports, crash_store_mb, crash_per_day } => {
            let broker = match (broker, broker_secret_file) {
                (Some(addr), Some(path)) => {
                    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
                    let secret = frontier_gateway::broker::parse_secret(&text).map_err(anyhow::Error::msg)?;
                    Some(frontier_gateway::broker::BrokerCfg { addr, secret })
                }
                _ => None,
            };
            let cfg = ServeConfig {
                broker,
                listen,
                state_dir: state,
                manifest_dir: manifest,
                site_key: identity::parse_site_key(&site_key)?,
                upstream,
                funnel_port,
                notice_port,
                crash: crash_reports.map(|dir| frontier_gateway::crash::CrashCfg { max_store: crash_store_mb << 20, per_day: crash_per_day, ..frontier_gateway::crash::CrashCfg::new(dir) }),
            };
            let running = frontier_gateway::start(cfg).await?;
            let mut term = signal(SignalKind::terminate()).context("SIGTERM handler")?;
            tokio::select! {
                r = tokio::signal::ctrl_c() => r.context("SIGINT handler")?,
                _ = term.recv() => {}
            }
            tracing::info!("shutting down");
            running.shutdown().await;
            Ok(())
        }
        Cmd::CrashList { dir, json } => {
            if json {
                for m in frontier_gateway::crash::list(&dir) {
                    println!("{m}");
                }
            } else {
                for l in frontier_gateway::crash::list_lines(&dir) {
                    println!("{l}");
                }
            }
            Ok(())
        }
        Cmd::Keyinfo { state } => {
            let id = identity::load_or_create(&state)?;
            println!("FRONTIER_GATEWAY_KEY={}", id.fingerprint());
            Ok(())
        }
        #[cfg(feature = "dev")]
        Cmd::DevKey { state } => {
            let key = identity::load_or_create_dev_key(&state)?;
            println!("{}", base64::engine::general_purpose::STANDARD.encode(key.verifying_key().to_bytes()));
            Ok(())
        }
        #[cfg(feature = "dev")]
        Cmd::DevTicket { state, aid, tag } => {
            if tag.is_empty() || tag.len() > 15 {
                bail!("a gamertag is 1-15 characters");
            }
            let key = identity::load_dev_key(&state)?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .context("clock")?
                .as_secs() as i64;
            let n = aid + 1;
            let claims = Claims {
                v: 1,
                aid,
                xuid: format!("0009F1{aid:010X}"),
                tag,
                vip: format!("10.99.{}.{}", (n / 254) % 256, n % 254 + 1),
                iat: now,
                exp: now + 600,
                jti: identity::random_hex16()?,
            };
            println!("{}", ticket::sign(&claims, &key));
            Ok(())
        }
    }
}
