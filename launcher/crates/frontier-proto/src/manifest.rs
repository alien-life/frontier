//! The session manifest (tools/release/make_manifest.py writes `manifest.json`; the gateway inlines the files and sends it in
//! `welcome`). It is server data: the launcher never stores it beyond the session.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const SCHEMA: &str = "frontier-manifest/1";

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Manifest {
    pub schema: String,
    #[serde(default)]
    pub built_utc: String,
    #[serde(default)]
    pub source_commit: String,
    #[serde(default)]
    pub server_name: String,
    #[serde(default)]
    pub motd: String,
    #[serde(default)]
    pub xenia_args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub patch_files: Vec<PatchFile>,
    /// Files the launcher writes into the session directory but does NOT hand to Xenia as patch files (pipeline hints, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aux_files: Vec<PatchFile>,
    /// Name of the pipeline-hint file (an entry of `files`, normally also listed in `aux_files`); Xenia `--vulkan_pipeline_hints`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline_hints: Option<String>,
    /// The same hints in the Windows build's description layout (60 bytes; MSVC lays the description out with 2 more bytes than
    /// clang - NOTES_SC_C). Windows launchers use it when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline_hints_win: Option<String>,
    /// Spec for Xenia `--xdr_shader_hook`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shader_hook: Option<String>,
    #[serde(default)]
    pub fov: Fov,
    #[serde(default)]
    pub requires: Requires,
    #[serde(default)]
    pub notes: Vec<String>,
    /// File contents by name (patch files and FOV files), base64; filled by the gateway, absent on disk.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct PatchFile {
    pub name: String,
    pub sha256: String,
    #[serde(default)]
    pub role: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Fov {
    pub default: u32,
    #[serde(default)]
    pub choices: Vec<FovChoice>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct FovChoice {
    pub deg: u32,
    /// None = stock (no patch file).
    pub file: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Requires {
    #[serde(default)]
    pub overlay: bool,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ManifestError {
    #[error("unknown manifest schema {0:?}")]
    Schema(String),
    #[error("file {0} is missing from the manifest")]
    Missing(String),
    #[error("file {0} does not match its sha256")]
    Hash(String),
    #[error("file {0} is not valid base64")]
    Encoding(String),
    #[error("file name {0:?} is not allowed")]
    Name(String),
}

/// A file name the launcher may write into its session directory: one plain path component.
pub fn safe_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 80
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        && !n.starts_with('.')
}

impl Manifest {
    /// Decoded, hash-checked contents of `name`.
    pub fn file(&self, name: &str) -> Result<Vec<u8>, ManifestError> {
        use base64::Engine as _;
        if !safe_name(name) {
            return Err(ManifestError::Name(name.into()));
        }
        let b = self.files.get(name).ok_or_else(|| ManifestError::Missing(name.into()))?;
        let data = base64::engine::general_purpose::STANDARD.decode(b).map_err(|_| ManifestError::Encoding(name.into()))?;
        if let Some(pf) = self.patch_files.iter().chain(self.aux_files.iter()).find(|p| p.name == name) {
            if hex_sha256(&data) != pf.sha256.to_ascii_lowercase() {
                return Err(ManifestError::Hash(name.into()));
            }
        }
        Ok(data)
    }

    /// Checks the schema and every listed file (presence, name, hash).
    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.schema != SCHEMA {
            return Err(ManifestError::Schema(self.schema.clone()));
        }
        for p in &self.patch_files {
            self.file(&p.name)?;
        }
        for p in &self.aux_files {
            self.file(&p.name)?;
        }
        for h in self.pipeline_hints.iter().chain(self.pipeline_hints_win.iter()) {
            self.file(h)?;
        }
        for c in &self.fov.choices {
            if let Some(f) = &c.file {
                self.file(f)?;
            }
        }
        Ok(())
    }

    /// The FOV file for `deg` (None = stock or unknown degree).
    pub fn fov_file(&self, deg: u32) -> Option<&str> {
        self.fov.choices.iter().find(|c| c.deg == deg).and_then(|c| c.file.as_deref())
    }

    /// The hint file for this platform (the Windows layout on Windows when the manifest has one).
    pub fn hints_for_this_platform(&self) -> Option<&str> {
        if cfg!(windows) {
            self.pipeline_hints_win.as_deref().or(self.pipeline_hints.as_deref())
        } else {
            self.pipeline_hints.as_deref()
        }
    }

    /// Every file name the gateway must inline: patch files, aux files, the hint file and the FOV files (sorted, unique).
    pub fn file_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.patch_files.iter().chain(self.aux_files.iter()).map(|p| p.name.clone()).collect();
        names.extend(self.pipeline_hints.iter().cloned());
        names.extend(self.pipeline_hints_win.iter().cloned());
        names.extend(self.fov.choices.iter().filter_map(|c| c.file.clone()));
        names.sort();
        names.dedup();
        names
    }

    /// Adds `name` with `data` to the inline files (the gateway's side).
    pub fn inline(&mut self, name: &str, data: &[u8]) {
        use base64::Engine as _;
        self.files.insert(name.to_string(), base64::engine::general_purpose::STANDARD.encode(data));
    }
}

pub fn hex_sha256(data: &[u8]) -> String {
    let d = Sha256::digest(data);
    d.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Manifest {
        let mut m = Manifest {
            schema: SCHEMA.into(),
            patch_files: vec![PatchFile { name: "a.json".into(), sha256: hex_sha256(b"{}"), role: String::new() }],
            fov: Fov { default: 105, choices: vec![FovChoice { deg: 72, file: None }, FovChoice { deg: 105, file: Some("fov_105.json".into()) }] },
            ..Default::default()
        };
        m.inline("a.json", b"{}");
        m.inline("fov_105.json", b"[]");
        m
    }

    #[test]
    fn validate_and_files() {
        let m = sample();
        assert_eq!(m.validate(), Ok(()));
        assert_eq!(m.file("a.json").unwrap(), b"{}");
        assert_eq!(m.fov_file(105), Some("fov_105.json"));
        assert_eq!(m.fov_file(72), None);
        let mut bad = m.clone();
        bad.inline("a.json", b"{ }");
        assert_eq!(bad.validate(), Err(ManifestError::Hash("a.json".into())));
        assert!(matches!(m.file("../x"), Err(ManifestError::Name(_))));
    }

    #[test]
    fn aux_files_and_hints() {
        let mut m = sample();
        m.aux_files = vec![PatchFile { name: "pipeline_hints.xpso".into(), sha256: hex_sha256(b"XEPS"), role: "pipeline_hints".into() }];
        m.pipeline_hints = Some("pipeline_hints.xpso".into());
        m.shader_hook = Some("0x82000000:vs".into());
        assert_eq!(m.validate(), Err(ManifestError::Missing("pipeline_hints.xpso".into())));
        m.inline("pipeline_hints.xpso", b"XEPS");
        assert_eq!(m.validate(), Ok(()));
        assert_eq!(m.file("pipeline_hints.xpso").unwrap(), b"XEPS");
        assert_eq!(m.file_names(), ["a.json", "fov_105.json", "pipeline_hints.xpso"]);
        let mut bad = m.clone();
        bad.inline("pipeline_hints.xpso", b"XEPX");
        assert_eq!(bad.validate(), Err(ManifestError::Hash("pipeline_hints.xpso".into())));
        // an unsafe aux name is refused
        let mut bad = m.clone();
        bad.aux_files.push(PatchFile { name: "../x".into(), sha256: String::new(), role: String::new() });
        assert!(matches!(bad.validate(), Err(ManifestError::Name(_))));
        // a hint name that is not in aux_files still has to be present
        let mut nohash = m.clone();
        nohash.aux_files.clear();
        nohash.pipeline_hints = Some("other.xpso".into());
        assert_eq!(nohash.validate(), Err(ManifestError::Missing("other.xpso".into())));
        // optional fields stay out of the JSON when unset, and an old manifest parses
        let plain = serde_json::to_string(&sample()).unwrap();
        assert!(!plain.contains("aux_files") && !plain.contains("pipeline_hints") && !plain.contains("shader_hook"));
        let back: Manifest = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn json_round_trip() {
        let m = sample();
        let s = serde_json::to_string(&m).unwrap();
        let back: Manifest = serde_json::from_str(&s).unwrap();
        assert_eq!(back, m);
    }
}
