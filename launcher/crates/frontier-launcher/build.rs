//! Embeds our Xenia build (FRONTIER_XENIA_BIN=<path to xenia / xenia.exe>) zstd-compressed, with its SHA-256, so the launcher is
//! one file. Without it the launcher uses FRONTIER_DEV_XENIA at run time (development builds).

use std::io::Write as _;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(frontier_payload)");
    println!("cargo::rerun-if-env-changed=FRONTIER_XENIA_BIN");
    for k in ["FRONTIER_SITE", "FRONTIER_GATEWAY", "FRONTIER_GATEWAY_KEY", "FRONTIER_RELEASE_VERSION"] {
        println!("cargo::rerun-if-env-changed={k}");
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let dst = out.join("xenia.zst");
    match std::env::var_os("FRONTIER_XENIA_BIN") {
        Some(p) => {
            println!("cargo::rerun-if-changed={}", p.to_string_lossy());
            let raw = std::fs::read(&p).unwrap_or_else(|e| panic!("FRONTIER_XENIA_BIN {}: {e}", p.to_string_lossy()));
            let sha = {
                use sha2::Digest as _;
                let d = sha2::Sha256::digest(&raw);
                d.iter().map(|b| format!("{b:02x}")).collect::<String>()
            };
            let z = zstd::encode_all(&raw[..], 19).expect("zstd");
            std::fs::File::create(&dst).unwrap().write_all(&z).unwrap();
            println!("cargo::rustc-cfg=frontier_payload");
            println!("cargo::rustc-env=FRONTIER_XENIA_SHA256={sha}");
            println!("cargo::rustc-env=FRONTIER_XENIA_SIZE={}", raw.len());
        }
        None => {
            std::fs::File::create(&dst).unwrap();
        }
    }
    // the .exe's icon and version (Windows builds; the site's mark)
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        #[cfg(windows)]
        {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/frontier.ico");
            // the staging launcher (feature "staging") names itself so in Explorer and the task manager
            let staging = std::env::var_os("CARGO_FEATURE_STAGING").is_some();
            res.set("ProductName", if staging { "THE FRONTIER - STAGING" } else { "THE FRONTIER" });
            res.set("FileDescription", if staging { "THE FRONTIER launcher (staging)" } else { "THE FRONTIER launcher" });
            res.set("LegalCopyright", "A non-commercial fan project");
            if let Err(e) = res.compile() {
                println!("cargo::warning=no exe icon: {e}");
            }
        }
    }
}
