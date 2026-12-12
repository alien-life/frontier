//! OVL-SHIP: the content overlay (the Moon, the raid, the Wall; XDR_CONTENT_OVERLAY) built on the player's machine from their own
//! disc (research/release/NOTES_OVL_SHIP.md). The manifest carries a RECIPE (aux file `overlay_recipe.json`, sha256-checked like
//! every manifest file), never the overlay's bytes. Before Xenia starts:
//!   1. the manifest names the overlay directory (env XDR_CONTENT_OVERLAY) and carries the recipe -> wanted;
//!   2. `<storage>/<dir>` already holds exactly the recipe's files (names, sizes, sha256) -> nothing to do;
//!   3. else the files are built from the disc (recipe.rs: the game's own decoder from the player's own default.xex), verified, and
//!      installed all-or-nothing: written and checked in `<storage>/.<dir>.new`, the old directory moved to `.<dir>.old`, the new one
//!      renamed in, checked again; on any failure the old one is put back.
//!
//! A failure never blocks the launch: the caller drops XDR_CONTENT_OVERLAY from the session (the game plays the stock disc) and
//! shows why. Xenia lays every file of the overlay directory over the disc (a plain file unchecked, a .delta checked against the
//! disc file), so nothing else is ever written into it: no stamp, the files are their own record.

pub mod oodle;
pub mod ppc;
pub mod recipe;
pub mod xex;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use sha2::{Digest, Sha256};

pub use recipe::Recipe;

/// The manifest aux file that carries the recipe (make_manifest.py OVERLAY_RECIPE_NAME).
pub const RECIPE_FILE: &str = "overlay_recipe.json";
pub const ENV_DIR: &str = "XDR_CONTENT_OVERLAY";

/// What the UI reads while the overlay is prepared.
#[derive(Default)]
pub struct Status {
    pub permille: AtomicU32,
    pub line: Mutex<String>,
}

impl Status {
    pub fn set(&self, permille: u32, line: &str) {
        self.permille.store(permille.min(1000), Ordering::Relaxed);
        *self.line.lock().unwrap() = line.to_string();
    }
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The manifest asks for no overlay recipe (an older world, or no overlay): the session is left as it is.
    NotRequested,
    /// The installed directory already is this build.
    Current { build_id: String },
    /// Built from the disc and installed.
    Built { build_id: String, secs: f32 },
    /// Not built: the session must play the stock disc (the caller drops XDR_CONTENT_OVERLAY).
    Failed(String),
}

impl Outcome {
    /// One line for the player.
    pub fn note(&self) -> Option<String> {
        match self {
            Outcome::NotRequested => None,
            Outcome::Current { .. } => Some("Moon content: ready (made from your disc earlier).".into()),
            Outcome::Built { secs, .. } => Some(format!("Moon content: built from your disc in {secs:.0} s.")),
            Outcome::Failed(e) => Some(format!("The Moon content could not be built from your disc, so this session plays without it: {e}")),
        }
    }
}

/// The recipe a manifest asks for: Some((overlay dir, recipe bytes)) when it names an overlay directory AND carries the recipe.
pub fn requested(m: &frontier_proto::manifest::Manifest) -> Option<Result<(String, Vec<u8>), String>> {
    let dir = m.env.get(ENV_DIR)?;
    if !m.aux_files.iter().any(|a| a.name == RECIPE_FILE) {
        return None;
    }
    Some(m.file(RECIPE_FILE).map(|b| (dir.clone(), b)).map_err(|e| format!("the overlay recipe: {e}")))
}

/// True when `<storage>/<dir>` holds exactly the recipe's files, byte for byte.
pub fn is_current(dest: &Path, r: &Recipe) -> bool {
    let Ok(top) = std::fs::read_dir(dest) else { return false };
    let top: Vec<_> = top.flatten().collect();
    if top.len() != 1 || top[0].file_name() != "packages" {
        return false;
    }
    let Ok(pk) = std::fs::read_dir(dest.join("packages")) else { return false };
    let names: Vec<String> = pk.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    if names.len() != r.files.len() {
        return false;
    }
    r.files.iter().all(|f| {
        let p = dest.join("packages").join(&f.name);
        std::fs::metadata(&p).is_ok_and(|md| md.is_file() && md.len() == f.size)
            && std::fs::read(&p).is_ok_and(|b| recipe::hex(&Sha256::digest(&b)) == f.sha256)
    })
}

/// The directory holds only what this launcher (or install_abyss_overlay.sh) writes: packages/*.pkg.delta.
fn ours(dest: &Path) -> bool {
    let Ok(top) = std::fs::read_dir(dest) else { return false };
    for e in top.flatten() {
        if e.file_name() != "packages" || !e.path().is_dir() {
            return false;
        }
        let Ok(pk) = std::fs::read_dir(e.path()) else { return false };
        for f in pk.flatten() {
            if !f.file_name().to_string_lossy().ends_with(".pkg.delta") || !f.path().is_file() {
                return false;
            }
        }
    }
    true
}

/// Installs `files` as `<storage>/<dir>/packages/*` all-or-nothing (see the module doc). The recipe checks the result.
pub fn install(storage: &Path, r: &Recipe, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    let dest = storage.join(&r.dir);
    let new = storage.join(format!(".{}.new", r.dir));
    let old = storage.join(format!(".{}.old", r.dir));
    let io = |what: &str, p: &Path, e: std::io::Error| format!("{what} {}: {e}", p.display());
    std::fs::create_dir_all(storage).map_err(|e| io("storage", storage, e))?;
    let _ = std::fs::remove_dir_all(&new);
    std::fs::create_dir_all(new.join("packages")).map_err(|e| io("creating", &new, e))?;
    for (name, data) in files {
        let p = new.join("packages").join(name);
        let mut f = std::fs::File::create(&p).map_err(|e| io("writing", &p, e))?;
        f.write_all(data).and_then(|_| f.sync_all()).map_err(|e| io("writing", &p, e))?;
    }
    if !is_current(&new, r) {
        let _ = std::fs::remove_dir_all(&new);
        return Err("the new content files did not read back correctly; nothing was changed".into());
    }
    let link = std::fs::symlink_metadata(&dest).map(|m| m.file_type().is_symlink()).unwrap_or(false);
    let had_old = dest.exists() || link;
    if link {
        // a link to a build folder (a developer's install): the link goes, its target is left alone
        std::fs::remove_file(&dest).map_err(|e| io("removing the link", &dest, e))?;
    } else if had_old {
        if !ours(&dest) {
            let _ = std::fs::remove_dir_all(&new);
            return Err(format!("{} holds files the launcher did not make; move it aside to let the launcher rebuild it", dest.display()));
        }
        let _ = std::fs::remove_dir_all(&old);
        std::fs::rename(&dest, &old).map_err(|e| io("moving aside", &dest, e))?;
    }
    let swapped = std::fs::rename(&new, &dest).map_err(|e| io("installing", &dest, e)).and_then(|_| {
        if is_current(&dest, r) {
            Ok(())
        } else {
            Err("the installed content files did not read back correctly".into())
        }
    });
    if let Err(e) = swapped {
        let _ = std::fs::remove_dir_all(&dest);
        let back = !link && had_old && std::fs::rename(&old, &dest).is_ok();
        let _ = std::fs::remove_dir_all(&new);
        return Err(format!("{e}; {}", if back { "the previous content was put back" } else { "nothing is installed" }));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// The whole step: current check, build, install. Never panics; the outcome says what happened.
pub fn prepare_recipe(storage: &Path, iso: &Path, dir: &str, bytes: &[u8], status: &Status, log: &mut dyn FnMut(&str)) -> Outcome {
    let t0 = Instant::now();
    let r = match Recipe::parse(bytes) {
        Ok(r) => r,
        Err(e) => return Outcome::Failed(e),
    };
    if r.dir != dir {
        return Outcome::Failed(format!("the recipe is for overlay {:?}, the session names {dir:?}", r.dir));
    }
    let dest = storage.join(&r.dir);
    status.set(0, "Checking the content made from your disc");
    if is_current(&dest, &r) {
        log(&format!("overlay {} build {}: current ({} files)", r.dir, r.build_id, r.files.len()));
        status.set(1000, "Content ready");
        return Outcome::Current { build_id: r.build_id };
    }
    log(&format!("overlay {} build {}: not current, building {} files from {}", r.dir, r.build_id, r.files.len(), iso.display()));
    let files = match recipe::build(&r, iso, &|p, l| status.set(p, l)) {
        Ok(f) => f,
        Err(e) => {
            log(&format!("overlay build failed: {e}"));
            return Outcome::Failed(e);
        }
    };
    status.set(960, "Installing the content");
    if let Err(e) = install(storage, &r, &files) {
        log(&format!("overlay install failed: {e}"));
        return Outcome::Failed(e);
    }
    let secs = t0.elapsed().as_secs_f32();
    for (n, d) in &files {
        log(&format!("  {n} {} bytes sha256 {}", d.len(), recipe::hex(&Sha256::digest(d))));
    }
    log(&format!("overlay {} build {}: built and installed in {secs:.1} s", r.dir, r.build_id));
    status.set(1000, "Content ready");
    Outcome::Built { build_id: r.build_id, secs }
}

/// The manifest-driven step the Play flow runs (see `requested`).
pub fn prepare(storage: &Path, iso: &Path, m: &frontier_proto::manifest::Manifest, status: &Status, log: &mut dyn FnMut(&str)) -> Outcome {
    match requested(m) {
        None => Outcome::NotRequested,
        Some(Err(e)) => Outcome::Failed(e),
        Some(Ok((dir, bytes))) => prepare_recipe(storage, iso, &dir, &bytes, status, log),
    }
}

/// `<logs>/overlay.log`, appended (restarted past 1 MB): what each preparation did.
pub fn logger(logs: PathBuf) -> impl FnMut(&str) {
    move |line: &str| {
        let _ = std::fs::create_dir_all(&logs);
        let p = logs.join("overlay.log");
        if std::fs::metadata(&p).is_ok_and(|m| m.len() > 1 << 20) {
            let _ = std::fs::remove_file(&p);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let _ = writeln!(f, "{t} {line}");
        }
    }
}

/// `--build-overlay <recipe.json> <disc.iso>` (dev / staging builds): exit 0 = built or already current, 1 = failed, 2 = usage.
#[cfg(any(feature = "dev", feature = "staging"))]
pub fn cli(args: &[String]) -> i32 {
    let [recipe, iso] = args else {
        eprintln!("usage: --build-overlay <recipe.json> <disc.iso>");
        return 2;
    };
    let Ok(bytes) = std::fs::read(recipe) else {
        eprintln!("cannot read {recipe}");
        return 2;
    };
    let paths = crate::paths::Paths::new();
    let dir = Recipe::parse(&bytes).map(|r| r.dir).unwrap_or_default();
    let status = Status::default();
    let mut file_log = logger(paths.logs());
    let mut log = |l: &str| {
        println!("{l}");
        file_log(l);
    };
    let o = prepare_recipe(&paths.storage(), Path::new(iso), &dir, &bytes, &status, &mut log);
    println!("storage {}: {o:?}", paths.storage().display());
    if matches!(o, Outcome::Failed(_)) {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests;
