//! THE FRONTIER launcher: drop your own disc image, sign in, pick the settings, play on the hosted world
//! (XeniaDestiny/research/release/PLAN_LAUNCHER.md).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod account;
mod config;
mod crash;
// ServerRE CX1: crash report v2 (the card, the game's crash folder, the I6 log filter)
mod crash_card;
mod crash_game;
mod crash_send;
mod disc;
mod edge;
mod invite;
mod logfilter;
mod overlay;
mod paths;
mod payload;
#[cfg(any(feature = "dev", feature = "staging"))]
mod selftest;
mod session;
mod settings;
mod stack;
mod ui;
mod version_gate;

/// Licence notices shown on the About screen (the same text ships beside the download).
pub const NOTICES: &str = include_str!("../assets/NOTICES.txt");

/// Development builds only: FRONTIER_DEV_* settings from `frontier-dev.env` beside the program (KEY=VALUE lines), so a test on the
/// Windows PC needs only a double-click (no environment to set). Keys already in the environment win.
#[cfg(feature = "dev")]
fn load_dev_env() {
    let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) else { return };
    let Ok(text) = std::fs::read_to_string(dir.join("frontier-dev.env")) else { return };
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            if k.starts_with("FRONTIER_DEV_") && std::env::var_os(k).is_none() {
                // single-threaded here, before any other thread exists
                unsafe { std::env::set_var(k, v.trim()) };
            }
        }
    }
}

fn main() -> eframe::Result {
    #[cfg(feature = "dev")]
    load_dev_env();
    // CR: a launcher panic leaves a report for the next start
    crash::install_panic_hook(paths::Paths::new().root);
    #[cfg(any(feature = "dev", feature = "staging"))]
    if std::env::args().nth(1).as_deref() == Some("--selftest") {
        std::process::exit(selftest::run());
    }
    // OVL-SHIP (dev / staging builds): `--build-overlay <recipe.json> <disc.iso>` runs the Play flow's overlay step by itself, into this
    // launcher's own storage directory (FRONTIER_STAGING_DATA / FRONTIER_DEV_DATA move it), and prints what it did
    #[cfg(any(feature = "dev", feature = "staging"))]
    if std::env::args().nth(1).as_deref() == Some("--build-overlay") {
        std::process::exit(overlay::cli(&std::env::args().skip(2).collect::<Vec<_>>()));
    }
    // a file dropped on the program's icon arrives as the first argument
    let dropped = std::env::args_os().nth(1).map(std::path::PathBuf::from).filter(|p| p.is_file());
    #[allow(unused_mut)]
    let mut size = [1120.0f32, 780.0];
    #[cfg(feature = "dev")]
    if let Some((w, h)) = std::env::var("FRONTIER_DEV_WINDOW").ok().and_then(|v| {
        let (a, b) = v.split_once('x')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    }) {
        size = [w, h];
    }
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(config::WINDOW_TITLE)
            .with_app_id(config::APP_ID)
            .with_inner_size(size)
            .with_min_inner_size([860.0, 600.0])
            .with_drag_and_drop(true)
            .with_icon(std::sync::Arc::new(egui::IconData {
                // the site's mark (website/src/app/icon.svg), 256 x 256 RGBA
                rgba: include_bytes!("../assets/icon-256.rgba").to_vec(),
                width: 256,
                height: 256,
            })),
        ..Default::default()
    };
    eframe::run_native(config::WINDOW_TITLE, opts, Box::new(move |cc| Ok(Box::new(ui::app::App::new(cc, dropped)))))
}
