//! OVL-SHIP tests: the recipe applier on a synthetic disc image (copy / zero / literal ops, every check), the all-or-nothing
//! install, the manifest hook; and, when XDR_TEST_DISC + XDR_TEST_RECIPE are set, the real recipe against the real disc (read in
//! place, never copied), with the game's own decoder.

use super::*;
use base64::Engine as _;
use frontier_proto::manifest::{hex_sha256, Manifest, PatchFile, SCHEMA};

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frontier-ovl-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// An XDVDFS directory: entries (name, sector, size, is_dir) chained through their right pointers.
fn dir_bytes(entries: &[(&str, u32, u32, bool)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut offs = Vec::new();
    for (name, ..) in entries {
        offs.push(out.len());
        let n = 14 + name.len();
        out.resize(out.len() + n.div_ceil(4) * 4, 0);
    }
    for (i, (name, sec, size, dir)) in entries.iter().enumerate() {
        let o = offs[i];
        let right = if i + 1 < entries.len() { (offs[i + 1] / 4) as u16 } else { 0 };
        out[o..o + 2].copy_from_slice(&0u16.to_le_bytes());
        out[o + 2..o + 4].copy_from_slice(&right.to_le_bytes());
        out[o + 4..o + 8].copy_from_slice(&sec.to_le_bytes());
        out[o + 8..o + 12].copy_from_slice(&size.to_le_bytes());
        out[o + 12] = if *dir { 0x10 } else { 0x20 };
        out[o + 13] = name.len() as u8;
        out[o + 14..o + 14 + name.len()].copy_from_slice(name.as_bytes());
    }
    out
}

/// A small xiso image: root {packages/, readme.txt}, packages {a.pkg, b.pkg}. Returns (path, a.pkg bytes, b.pkg bytes).
fn synthetic_disc(d: &Path) -> (PathBuf, Vec<u8>, Vec<u8>) {
    const S: usize = 2048;
    let a: Vec<u8> = (0..70_000u32).map(|i| (i * 7 + i / 300) as u8).collect();
    let b: Vec<u8> = (0..5_000u32).map(|i| (i ^ 0x5A) as u8).collect();
    let (root_sec, pk_sec, a_sec, b_sec, r_sec) = (40u32, 41u32, 42u32, 42 + (a.len() / S) as u32 + 1, 50 + (a.len() / S) as u32);
    let pk = dir_bytes(&[("a.pkg", a_sec, a.len() as u32, false), ("b.pkg", b_sec, b.len() as u32, false)]);
    let root = dir_bytes(&[("packages", pk_sec, pk.len() as u32, true), ("readme.txt", r_sec, 5, false)]);
    let mut img = vec![0u8; (r_sec as usize + 2) * S];
    img[32 * S..32 * S + 20].copy_from_slice(b"MICROSOFT*XBOX*MEDIA");
    img[32 * S + 0x14..32 * S + 0x18].copy_from_slice(&root_sec.to_le_bytes());
    img[32 * S + 0x18..32 * S + 0x1c].copy_from_slice(&(root.len() as u32).to_le_bytes());
    img[root_sec as usize * S..][..root.len()].copy_from_slice(&root);
    img[pk_sec as usize * S..][..pk.len()].copy_from_slice(&pk);
    img[a_sec as usize * S..][..a.len()].copy_from_slice(&a);
    img[b_sec as usize * S..][..b.len()].copy_from_slice(&b);
    img[r_sec as usize * S..][..5].copy_from_slice(b"hello");
    let p = d.join("disc.iso");
    std::fs::write(&p, &img).unwrap();
    (p, a, b)
}

/// A recipe for two files made of copy / zero / literal ops, and the bytes it must build.
fn synthetic_recipe(a: &[u8], b: &[u8]) -> (serde_json::Value, Vec<(String, Vec<u8>)>) {
    let lits = b"XDLT-header-and-our-edits".to_vec();
    let mut f1 = Vec::new();
    f1.extend_from_slice(&lits[..11]);
    f1.extend_from_slice(&a[100..20_100]);
    f1.extend_from_slice(&[0u8; 300]);
    f1.extend_from_slice(&lits[11..]);
    f1.extend_from_slice(&b[10..4_010]);
    let mut f2 = Vec::new();
    f2.extend_from_slice(&a[65_000..70_000]);
    f2.extend_from_slice(&lits[..4]);
    let src = |path: &str, data: &[u8]| serde_json::json!({"path": path, "size": data.len(), "head_fnv": format!("{:016x}", recipe::fnv64(&data[..data.len().min(65536)]))});
    let r = serde_json::json!({
        "schema": recipe::SCHEMA, "build_id": "test-1", "dir": "crota_abyss", "decoder": oodle::NAME, "xex_sha1": "00",
        "sources": [src("packages/a.pkg", a), src("packages/b.pkg", b)],
        "decode": [],
        "files": [
            {"name": "one.pkg.delta", "size": f1.len(), "sha256": hex_sha256(&f1),
             "ops": [[1, 0, 11], [2, 0, 100, 20000], [0, 300], [1, 11, lits.len() - 11], [2, 1, 10, 4000]]},
            {"name": "two.pkg.delta", "size": f2.len(), "sha256": hex_sha256(&f2), "ops": [[2, 0, 65000, 5000], [1, 0, 4]]}
        ],
        "literals": base64::engine::general_purpose::STANDARD.encode(&lits),
    });
    (r, vec![("one.pkg.delta".into(), f1), ("two.pkg.delta".into(), f2)])
}

fn no_progress(_: u32, _: &str) {}

#[test]
fn disc_fs_finds_files_by_path() {
    let d = tmp("fs");
    let (iso, a, b) = synthetic_disc(&d);
    let mut fs = crate::disc::DiscFs::open(&iso).unwrap();
    let (abs, size) = fs.find("packages/a.pkg").unwrap();
    assert_eq!(size as usize, a.len());
    assert_eq!(fs.read(abs, 16).unwrap(), &a[..16]);
    let (abs, size) = fs.find("PACKAGES/B.PKG").unwrap();
    assert_eq!(fs.read(abs, size as usize).unwrap(), b);
    let (abs, _) = fs.find("readme.txt").unwrap();
    assert_eq!(fs.read(abs, 5).unwrap(), b"hello");
    assert!(fs.find("packages/c.pkg").is_err());
    assert!(fs.find("packages").is_err(), "a directory is not a file");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn recipe_builds_the_files_and_checks_everything() {
    let d = tmp("build");
    let (iso, a, b) = synthetic_disc(&d);
    let (rj, want) = synthetic_recipe(&a, &b);
    let r = Recipe::parse(serde_json::to_vec(&rj).unwrap().as_slice()).unwrap();
    assert!(!r.needs_decoder());
    let got = recipe::build(&r, &iso, &no_progress).unwrap();
    assert_eq!(got, want);
    // another copy of a source file (its first 64 KiB hash) is refused
    let mut bad = rj.clone();
    bad["sources"][0]["head_fnv"] = serde_json::json!("0000000000000000");
    let e = recipe::build(&Recipe::parse(&serde_json::to_vec(&bad).unwrap()).unwrap(), &iso, &no_progress).unwrap_err();
    assert!(e.contains("not the file"), "{e}");
    // a built file that does not match its sha256 is refused
    let mut bad = rj.clone();
    bad["files"][1]["sha256"] = serde_json::json!(hex_sha256(b"other"));
    let e = recipe::build(&Recipe::parse(&serde_json::to_vec(&bad).unwrap()).unwrap(), &iso, &no_progress).unwrap_err();
    assert!(e.contains("differs"), "{e}");
    // shape checks before any read: an op past a source, a size that the ops do not make, an unsafe name, another schema
    for (k, v) in [
        ("/files/1/ops/0", serde_json::json!([2, 0, 69000, 5000])),
        ("/files/1/size", serde_json::json!(1)),
        ("/files/0/name", serde_json::json!("../x.pkg.delta")),
        ("/dir", serde_json::json!("../crota")),
        ("/schema", serde_json::json!("frontier-overlay-recipe/9")),
        ("/files/0/ops/0", serde_json::json!([1, 20, 11])),
        ("/files/0/ops/1", serde_json::json!([3, 0, 0, 20000])),
    ] {
        let mut bad = rj.clone();
        *bad.pointer_mut(k).unwrap() = v;
        assert!(Recipe::parse(&serde_json::to_vec(&bad).unwrap()).is_err(), "{k}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn install_is_all_or_nothing() {
    let d = tmp("install");
    let (iso, a, b) = synthetic_disc(&d);
    let (rj, want) = synthetic_recipe(&a, &b);
    let bytes = serde_json::to_vec(&rj).unwrap();
    let r = Recipe::parse(&bytes).unwrap();
    let storage = d.join("storage");
    let st = Status::default();
    let mut lines = Vec::new();
    // fresh storage: built and installed; the directory holds exactly the files
    let o = prepare_recipe(&storage, &iso, "crota_abyss", &bytes, &st, &mut |l| lines.push(l.to_string()));
    assert!(matches!(o, Outcome::Built { .. }), "{o:?}");
    assert!(is_current(&storage.join("crota_abyss"), &r));
    for (n, data) in &want {
        assert_eq!(&std::fs::read(storage.join("crota_abyss/packages").join(n)).unwrap(), data);
    }
    assert!(!storage.join(".crota_abyss.new").exists() && !storage.join(".crota_abyss.old").exists());
    assert_eq!(st.permille.load(Ordering::Relaxed), 1000);
    // again: current, nothing rebuilt (the files keep their modification time)
    let mt = std::fs::metadata(storage.join("crota_abyss/packages/one.pkg.delta")).unwrap().modified().unwrap();
    let o = prepare_recipe(&storage, &iso, "crota_abyss", &bytes, &st, &mut |_| {});
    assert_eq!(o, Outcome::Current { build_id: "test-1".into() });
    assert_eq!(std::fs::metadata(storage.join("crota_abyss/packages/one.pkg.delta")).unwrap().modified().unwrap(), mt);
    // an older build (one file different, one extra delta): replaced as a whole
    std::fs::write(storage.join("crota_abyss/packages/one.pkg.delta"), b"old").unwrap();
    std::fs::write(storage.join("crota_abyss/packages/old.pkg.delta"), b"old").unwrap();
    assert!(!is_current(&storage.join("crota_abyss"), &r));
    let o = prepare_recipe(&storage, &iso, "crota_abyss", &bytes, &st, &mut |_| {});
    assert!(matches!(o, Outcome::Built { .. }), "{o:?}");
    assert!(is_current(&storage.join("crota_abyss"), &r) && !storage.join("crota_abyss/packages/old.pkg.delta").exists());
    // files that do not match the recipe are never swapped in: the old directory stays as it was
    std::fs::write(storage.join("crota_abyss/packages/one.pkg.delta"), b"previous").unwrap();
    let mut wrong = want.clone();
    wrong[0].1[0] ^= 1;
    let e = install(&storage, &r, &wrong).unwrap_err();
    assert!(e.contains("nothing was changed"), "{e}");
    assert_eq!(std::fs::read(storage.join("crota_abyss/packages/one.pkg.delta")).unwrap(), b"previous");
    assert!(!storage.join(".crota_abyss.new").exists());
    // a directory holding someone else's files is left alone
    std::fs::write(storage.join("crota_abyss/README"), b"mine").unwrap();
    let o = prepare_recipe(&storage, &iso, "crota_abyss", &bytes, &st, &mut |_| {});
    assert!(matches!(&o, Outcome::Failed(e) if e.contains("did not make")), "{o:?}");
    assert_eq!(std::fs::read(storage.join("crota_abyss/README")).unwrap(), b"mine");
    // a recipe for another directory than the session names
    let o = prepare_recipe(&storage, &iso, "other_dir", &bytes, &st, &mut |_| {});
    assert!(matches!(o, Outcome::Failed(_)));
    // a disc without the source files: failed, and the installed directory untouched
    std::fs::remove_file(storage.join("crota_abyss/README")).unwrap();
    let other = d.join("other.iso");
    std::fs::write(&other, vec![0u8; 1 << 20]).unwrap();
    let o = prepare_recipe(&storage, &other, "crota_abyss", &bytes, &st, &mut |_| {});
    assert!(matches!(o, Outcome::Failed(_)), "{o:?}");
    assert_eq!(std::fs::read(storage.join("crota_abyss/packages/one.pkg.delta")).unwrap(), b"previous");
    assert!(lines.iter().any(|l| l.contains("built and installed")), "{lines:?}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn manifest_hook() {
    let mut m = Manifest { schema: SCHEMA.into(), ..Default::default() };
    assert!(requested(&m).is_none());
    m.env.insert(ENV_DIR.into(), "crota_abyss".into());
    // an overlay without a recipe (today's manifests): left to Xenia as before
    assert!(requested(&m).is_none());
    let body = br#"{"schema":"x"}"#;
    m.aux_files.push(PatchFile { name: RECIPE_FILE.into(), sha256: hex_sha256(body), role: "overlay recipe".into() });
    m.inline(RECIPE_FILE, body);
    let (dir, b) = requested(&m).unwrap().unwrap();
    assert_eq!((dir.as_str(), b.as_slice()), ("crota_abyss", &body[..]));
    assert_eq!(m.validate(), Ok(()));
    // a recipe whose bytes do not match the manifest's sha256 is an error (the session then plays stock)
    m.inline(RECIPE_FILE, b"{}");
    assert!(requested(&m).unwrap().is_err());
    let st = Status::default();
    assert!(matches!(prepare(Path::new("/nonexistent"), Path::new("/nonexistent"), &m, &st, &mut |_| {}), Outcome::Failed(_)));
    // a recipe that does not parse
    m.inline(RECIPE_FILE, body);
    assert!(matches!(prepare(Path::new("/nonexistent"), Path::new("/nonexistent"), &m, &st, &mut |_| {}), Outcome::Failed(_)));
}

/// The real thing, when the disc and a recipe are given (XDR_TEST_DISC=<iso> XDR_TEST_RECIPE=<recipe.json>, optionally
/// XDR_TEST_REFERENCE=<dir with the reference *.pkg.delta>): every decode job with the game's own decoder from the disc's own
/// default.xex, every file rebuilt and its sha256 checked, then compared with the reference bytes.
#[test]
fn real_disc_recipe_when_available() {
    let (Some(iso), Some(rp)) = (std::env::var_os("XDR_TEST_DISC"), std::env::var_os("XDR_TEST_RECIPE")) else { return };
    let r = Recipe::parse(&std::fs::read(&rp).unwrap()).unwrap();
    let t = Instant::now();
    let got = recipe::build(&r, Path::new(&iso), &no_progress).unwrap();
    eprintln!("real recipe {}: {} files, {} decode jobs, built in {:.1} s", r.build_id, got.len(), r.decode.len(), t.elapsed().as_secs_f32());
    assert_eq!(got.len(), r.files.len());
    if let Some(refdir) = std::env::var_os("XDR_TEST_REFERENCE") {
        for (n, data) in &got {
            assert_eq!(&std::fs::read(Path::new(&refdir).join(n)).unwrap(), data, "{n}");
        }
    }
}

/// The manifest path end to end, when a make_manifest.py output with the recipe is given (XDR_TEST_MANIFEST_DIR=<dir> from
/// `make_manifest.py --out <dir> --compose XDR_ABYSS_OVERLAY=on`): the gateway's own ManifestStore inlines the files, the welcome's
/// JSON round trip keeps them, the Play flow's hook finds the recipe; with XDR_TEST_DISC the step builds the overlay into a fresh
/// storage directory and a second run finds it current.
#[test]
fn gateway_manifest_to_overlay_when_available() {
    let Some(dir) = std::env::var_os("XDR_TEST_MANIFEST_DIR") else { return };
    let store = frontier_gateway::manifest_store::ManifestStore::new(PathBuf::from(dir));
    let m = store.load().expect("the gateway loads the manifest");
    let back: Manifest = serde_json::from_slice(&serde_json::to_vec(&*m).unwrap()).unwrap();
    assert_eq!(back.validate(), Ok(()));
    let (d, bytes) = requested(&back).expect("the manifest asks for the overlay").expect("the recipe is intact");
    assert_eq!(d, "crota_abyss");
    let r = Recipe::parse(&bytes).unwrap();
    let Some(iso) = std::env::var_os("XDR_TEST_DISC") else { return };
    let t = tmp("e2e");
    let st = Status::default();
    let o = prepare(&t.join("storage"), Path::new(&iso), &back, &st, &mut |l| eprintln!("{l}"));
    assert!(matches!(o, Outcome::Built { .. }), "{o:?}");
    assert!(is_current(&t.join("storage").join(&r.dir), &r));
    assert_eq!(prepare(&t.join("storage"), Path::new(&iso), &back, &st, &mut |_| {}), Outcome::Current { build_id: r.build_id.clone() });
    let _ = std::fs::remove_dir_all(&t);
}

/// Read only: an existing install (XDR_TEST_INSTALLED=<storage>/crota_abyss, e.g. one made by install_abyss_overlay.sh) is what the
/// recipe builds, so the launcher leaves it alone (no rebuild on machines that already have it).
#[test]
fn existing_install_is_current_when_given() {
    let (Some(dir), Some(rp)) = (std::env::var_os("XDR_TEST_INSTALLED"), std::env::var_os("XDR_TEST_RECIPE")) else { return };
    let r = Recipe::parse(&std::fs::read(&rp).unwrap()).unwrap();
    for d in std::env::split_paths(&dir) {
        assert!(is_current(&d, &r), "{} is not the recipe's build", d.display());
    }
}
