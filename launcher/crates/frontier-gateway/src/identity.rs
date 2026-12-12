//! The gateway's identity: its self-signed certificate (kept across restarts so the launcher's pin stays valid) and the
//! development site key that `dev-key` / `dev-ticket` use for local tests. The real site key is the website's; the gateway
//! only ever holds its public half.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use ed25519_dalek::SigningKey;
use rcgen::{CertificateParams, DnType, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

pub const CERT_FILE: &str = "gateway.crt.der";
pub const KEY_FILE: &str = "gateway.key.der";
pub const DEV_KEY_FILE: &str = "dev_site.key";
const NAME: &str = "frontier-gateway";

/// The gateway certificate (DER) and its PKCS#8 private key (DER, ECDSA P-256).
pub struct Identity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
}

impl Identity {
    /// SHA-256 of the certificate DER, 64 hex digits: the launcher's `FRONTIER_GATEWAY_KEY`.
    pub fn fingerprint(&self) -> String {
        frontier_proto::pin::cert_fingerprint(&self.cert_der)
    }

    /// The rustls server config for QUIC: TLS 1.3 only, ALPN `frontier/1`.
    pub fn tls_server_config(&self) -> Result<rustls::ServerConfig> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(self.cert_der.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der.clone())),
            )?;
        cfg.alpn_protocols = vec![frontier_proto::ALPN.to_vec()];
        Ok(cfg)
    }
}

/// Loads `<state>/gateway.{crt,key}.der`, or makes them (self-signed, subject and SAN "frontier-gateway", valid to 2099).
pub fn load_or_create(state: &Path) -> Result<Identity> {
    fs::create_dir_all(state).with_context(|| format!("creating state dir {}", state.display()))?;
    let cert_path = state.join(CERT_FILE);
    let key_path = state.join(KEY_FILE);
    if cert_path.exists() && key_path.exists() {
        return Ok(Identity {
            cert_der: fs::read(&cert_path)?,
            key_der: fs::read(&key_path)?,
        });
    }
    let key = KeyPair::generate().context("generating the gateway key")?;
    let mut params = CertificateParams::new(vec![NAME.to_string()]).context("certificate params")?;
    params.distinguished_name.push(DnType::CommonName, NAME);
    params.not_before = rcgen::date_time_ymd(2025, 1, 1);
    params.not_after = rcgen::date_time_ymd(2099, 12, 31);
    let cert = params.self_signed(&key).context("self-signing the gateway certificate")?;
    let id = Identity {
        cert_der: cert.der().to_vec(),
        key_der: key.serialize_der(),
    };
    write_private(&key_path, &id.key_der)?;
    fs::write(&cert_path, &id.cert_der)?;
    Ok(id)
}

/// Writes a file readable by its owner only (0600 on unix).
fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut f = opts.open(path).with_context(|| format!("writing {}", path.display()))?;
    f.write_all(data)?;
    Ok(())
}

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut buf)
        .map_err(|_| anyhow!("no operating-system randomness"))?;
    Ok(buf)
}

/// The dev site key in `<state>/dev_site.key` (base64 of the 32-byte seed). Created when missing; an existing key is kept.
pub fn load_or_create_dev_key(state: &Path) -> Result<SigningKey> {
    let path = state.join(DEV_KEY_FILE);
    if !path.exists() {
        fs::create_dir_all(state)?;
        let seed = random_bytes::<32>()?;
        let text = base64::engine::general_purpose::STANDARD.encode(seed);
        write_private(&path, format!("{text}\n").as_bytes())?;
    }
    load_dev_key(state)
}

/// The dev site key that must already exist (`dev-key` makes it).
pub fn load_dev_key(state: &Path) -> Result<SigningKey> {
    let path = state.join(DEV_KEY_FILE);
    let text = fs::read_to_string(&path).with_context(|| format!("reading {} (run dev-key first)", path.display()))?;
    let seed = base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .context("dev site key is not base64")?;
    let seed: [u8; 32] = seed.try_into().map_err(|_| anyhow!("dev site key is not 32 bytes"))?;
    Ok(SigningKey::from_bytes(&seed))
}

/// A random 16-hex-digit token (ticket ids).
pub fn random_hex16() -> Result<String> {
    let b = random_bytes::<8>()?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// The `--site-key` argument: base64 of the 32-byte public key, or `@path` to a file holding it.
pub fn parse_site_key(arg: &str) -> Result<[u8; 32]> {
    let text = match arg.strip_prefix('@') {
        Some(path) => fs::read_to_string(path).with_context(|| format!("reading site key {path}"))?,
        None => arg.to_string(),
    };
    let raw = base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .context("site key is not base64")?;
    match <[u8; 32]>::try_from(raw.as_slice()) {
        Ok(k) => Ok(k),
        Err(_) => bail!("site key must be 32 bytes, got {}", raw.len()),
    }
}
