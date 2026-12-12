//! The content manifest and the Engine Configuration that points the client at it (destiny_re/server/sre_server/
//! content_manifest.py) and the GET that serves it (handlers/manifest.py).
//!
//! ```text
//! manifest: 3: repeated {1: u32 content id, 2: string package file, 3: u32 package id, 4: u64 group id}
//!           5: string GUID (<= 36 chars; must equal the Engine Configuration's, else client error 0x7E)
//! sign-on reply field 4 = {1: varint config id, 2: varint version, 3: bytes Engine Configuration}
//! Engine Configuration: 1: {2: manifest URL (<= 255), 3: GUID (<= 36)}, 5: {7, 8, 9: time-outs in ms}
//! ```
//! The 360 world serves XeniaDestiny/server/manifest/manifest_en_x360.pb (settings_x360.txt `content-manifest.manifest_file`);
//! frontier-server reads the file once (and on change) into a [`ManifestFile`].

use crate::note::{opt, Note};
use crate::pb;
use serde_json::{json, Value};

use super::HttpResponse;

/// content_manifest.py FALLBACK_GUID (the sign-on GUID when the manifest file has none or does not load).
pub const FALLBACK_GUID: &str = "00000000-0000-4000-8000-000000000001";
pub const MAX_GUID: usize = 36;
pub const MAX_URL: usize = 255;
/// the client's download buffer
pub const MAX_BODY: usize = 0x4E440;
pub const MAX_ENTRIES: usize = 800;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestEntry {
    pub content_id: Option<u64>,
    pub name: String,
    pub package_id: Option<u64>,
    pub group_id: Option<u64>,
}

/// content_manifest.py `parse`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedManifest {
    pub guid: Option<String>,
    pub entries: Vec<ManifestEntry>,
    /// top-level fields other than 3 and 5: (number, count)
    pub other_fields: Vec<(u64, usize)>,
}

fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

fn latin1_bytes(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| if (c as u32) < 256 { c as u8 } else { b'?' })
        .collect()
}

pub fn parse(body: &[u8]) -> Result<ParsedManifest, String> {
    let mut out = ParsedManifest {
        guid: None,
        entries: Vec::new(),
        other_fields: Vec::new(),
    };
    for f in pb::top_level(body)? {
        match (f.number, &f.value) {
            (3, pb::FieldValue::Bytes(v)) => {
                let mut e = ManifestEntry {
                    content_id: None,
                    name: String::new(),
                    package_id: None,
                    group_id: None,
                };
                for g in pb::top_level(v)? {
                    let int = match &g.value {
                        pb::FieldValue::Varint(x) | pb::FieldValue::Fixed64(x) => Some(*x),
                        pb::FieldValue::Fixed32(x) => Some(*x as u64),
                        pb::FieldValue::Bytes(_) => None,
                    };
                    match g.number {
                        1 => e.content_id = int,
                        2 => {
                            e.name = if let pb::FieldValue::Bytes(b) = &g.value {
                                latin1(b)
                            } else {
                                String::new()
                            }
                        }
                        3 => e.package_id = int,
                        4 => e.group_id = int,
                        _ => {}
                    }
                }
                out.entries.push(e);
            }
            (5, pb::FieldValue::Bytes(v)) => out.guid = Some(latin1(v)),
            (n, _) => match out.other_fields.iter_mut().find(|(k, _)| *k == n) {
                Some(e) => e.1 += 1,
                None => out.other_fields.push((n, 1)),
            },
        }
    }
    Ok(out)
}

/// A loaded manifest file (content_manifest.py `load`): its bytes, GUID and the problems the log reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestFile {
    pub path: String,
    pub body: Vec<u8>,
    pub guid: Option<String>,
    pub count: usize,
    pub content_ids: Vec<u64>,
    pub sha1: String,
    pub problems: Vec<String>,
}

impl ManifestFile {
    /// content_manifest.py `load` from the file's bytes. `Err` = "manifest file is not a decodable manifest: ...".
    pub fn from_bytes(path: &str, body: Vec<u8>) -> Result<ManifestFile, String> {
        let parsed =
            parse(&body).map_err(|e| format!("manifest file is not a decodable manifest: {e}"))?;
        let mut problems = Vec::new();
        match &parsed.guid {
            None => problems.push("no field 5 (GUID): the client would raise 0x7E unless the sign-on GUID is empty too".to_string()),
            Some(g) if g.chars().count() > MAX_GUID => problems.push(format!("GUID longer than {MAX_GUID} characters")),
            _ => {}
        }
        if body.len() > MAX_BODY {
            problems.push(format!(
                "{} bytes exceed the client's download buffer ({MAX_BODY})",
                body.len()
            ));
        }
        if parsed.entries.len() > MAX_ENTRIES {
            problems.push(format!(
                "{} list-3 entries exceed the client's {MAX_ENTRIES}",
                parsed.entries.len()
            ));
        }
        let mut ids: Vec<u64> = parsed.entries.iter().filter_map(|e| e.content_id).collect();
        ids.sort_unstable();
        ids.dedup();
        use sha1::{Digest, Sha1};
        let sha1 = crate::hex(&Sha1::digest(&body));
        Ok(ManifestFile {
            path: path.to_string(),
            count: parsed.entries.len(),
            guid: parsed.guid,
            content_ids: ids,
            sha1,
            problems,
            body,
        })
    }
}

/// content_manifest.py `render`: the bytes to serve, with field 5 replaced by `guid` and / or list-3 field 1 of every entry
/// replaced by `content_id`. -> (bytes, changed?)
pub fn render(
    body: &[u8],
    guid: Option<&str>,
    content_id: Option<u64>,
) -> Result<(Vec<u8>, bool), String> {
    let current = parse(body)?;
    let need_guid = guid.is_some_and(|g| Some(g) != current.guid.as_deref());
    let need_ids =
        content_id.is_some_and(|c| current.entries.iter().any(|e| e.content_id != Some(c)));
    if !need_guid && !need_ids {
        return Ok((body.to_vec(), false));
    }
    let mut out = Vec::with_capacity(body.len() + 64);
    for f in pb::top_level(body)? {
        match (f.number, f.wire, &f.value) {
            (5, 2, _) if need_guid => {}
            (3, 2, pb::FieldValue::Bytes(v)) if need_ids => {
                let cid = content_id.unwrap_or(0);
                let inner = pb::top_level(v)?;
                let mut entry: Vec<u8> = Vec::new();
                for g in &inner {
                    if g.number == 1 && g.wire == 0 {
                        entry.extend(pb::varint_field(1, cid));
                    } else {
                        entry.extend_from_slice(&g.raw);
                    }
                }
                if !inner.iter().any(|g| g.number == 1) {
                    entry = [pb::varint_field(1, cid), entry].concat();
                }
                out.extend(pb::bytes_field(3, &entry));
            }
            _ => out.extend_from_slice(&f.raw),
        }
    }
    if need_guid {
        out.extend(pb::bytes_field(5, &latin1_bytes(guid.unwrap_or(""))));
    }
    Ok((out, true))
}

/// content_manifest.py `engine_configuration`: the Engine Configuration bytes for sign-on reply field 4.3.
pub fn engine_configuration(url: &str, guid: &str, timeouts_ms: Option<&[u64]>) -> Vec<u8> {
    let inner = [
        pb::bytes_field(2, &latin1_bytes(url)),
        pb::bytes_field(3, &latin1_bytes(guid)),
    ]
    .concat();
    let mut blob = pb::bytes_field(1, &inner);
    if let Some(t) = timeouts_ms.filter(|t| !t.is_empty()) {
        let fields: Vec<u8> = [7u64, 8, 9]
            .iter()
            .zip(t)
            .flat_map(|(n, ms)| pb::varint_field(*n, *ms))
            .collect();
        blob.extend(pb::bytes_field(5, &fields));
    }
    blob
}

/// content_manifest.py `signon_field4`: sign-on reply top-level field 4 (key 0x22), complete.
pub fn signon_field4(config_id: u64, config_version: u64, engine_blob: &[u8]) -> Vec<u8> {
    let inner = [
        pb::varint_field(1, config_id),
        pb::varint_field(2, config_version),
        pb::bytes_field(3, engine_blob),
    ]
    .concat();
    pb::bytes_field(4, &inner)
}

/// Which GUID the GET serves (handlers/manifest.py setting `guid`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum GuidMode {
    /// the GUID of the newest sign-on reply (else the file's own)
    #[default]
    Signon,
    /// always the file's
    File,
    /// this GUID
    Fixed(String),
}

/// The `content-manifest` rule settings (handlers/manifest.py DEFAULTS).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestConfig {
    pub guid: GuidMode,
    pub content_id: Option<u64>,
    /// what the real CDN sent (F153)
    pub content_type: String,
    pub status: u16,
    pub error_status: u16,
}

impl Default for ManifestConfig {
    fn default() -> Self {
        Self {
            guid: GuidMode::Signon,
            content_id: None,
            content_type: "text/plain".into(),
            status: 200,
            error_status: 503,
        }
    }
}

/// The GET's request facts the `manifest_request` note carries.
#[derive(Debug, Clone, Default)]
pub struct ManifestRequest<'a> {
    pub host: &'a str,
    pub path: &'a str,
    pub query: &'a str,
    pub user_agent: Option<&'a str>,
    pub transaction_id: Option<&'a str>,
}

/// handlers/manifest.py `handle`: the response and the notes. `file` = the loaded manifest or the load error;
/// `signon_guid` = the GUID of the newest sign-on reply (registry "manifest"/"current"); `n` = this process's request count.
pub fn manifest_reply(
    req: &ManifestRequest<'_>,
    file: Result<&ManifestFile, (&str, &str)>,
    signon_guid: Option<&str>,
    cfg: &ManifestConfig,
    n: u64,
) -> (HttpResponse, Vec<Note>) {
    let mut notes = vec![Note::new("manifest_request")
        .with("n", n)
        .with("host", req.host)
        .with("path", req.path)
        .with("query", req.query)
        .with("user_agent", opt(req.user_agent))
        .with("transaction_id", opt(req.transaction_id))];
    let fail = |error: String, manifest_file: &str, notes: &mut Vec<Note>| {
        notes.push(
            Note::new("manifest_error")
                .with("error", error.clone())
                .with("status", cfg.error_status)
                .with(
                    "hint",
                    "the client turns this into a content-manifest error (0x7B) right after the lobby; the body comes \
                     from game/manifest/manifest_en.pb (game-modding: tools/make_manifest.py) or the rule's manifest_file",
                )
                .with("manifest_file", manifest_file),
        );
        HttpResponse::new(
            cfg.error_status,
            "text/plain",
            format!("content manifest unavailable: {error}\n").into_bytes(),
            true,
        )
    };
    let info = match file {
        Ok(f) => f,
        Err((path, error)) => {
            let r = fail(error.to_string(), path, &mut notes);
            return (r, notes);
        }
    };
    let (guid, guid_source): (Option<String>, &str) = match &cfg.guid {
        GuidMode::File => (info.guid.clone(), "file"),
        GuidMode::Signon => match signon_guid {
            Some(g) => (Some(g.to_string()), "newest sign-on reply"),
            None => (
                info.guid.clone(),
                "file (no sign-on reply sent by this server process yet)",
            ),
        },
        GuidMode::Fixed(g) => (Some(g.clone()), "rule setting"),
    };
    let rendered = render(&info.body, guid.as_deref(), cfg.content_id)
        .and_then(|(b, c)| parse(&b).map(|p| (b, c, p)));
    let (body, changed, served) = match rendered {
        Ok(v) => v,
        Err(e) => {
            let r = fail(
                format!("could not prepare the manifest: {e}"),
                &info.path,
                &mut notes,
            );
            return (r, notes);
        }
    };
    if body.len() > MAX_BODY {
        let r = fail(
            format!("{} bytes exceed the client's download buffer", body.len()),
            &info.path,
            &mut notes,
        );
        return (r, notes);
    }
    let mut ids: Vec<u64> = served.entries.iter().filter_map(|e| e.content_id).collect();
    ids.sort_unstable();
    ids.dedup();
    notes.push(
        Note::new("manifest_served")
            .with("size", body.len())
            .with("guid", opt(served.guid.clone()))
            .with("guid_source", guid_source)
            .with(
                "guid_matches_signon",
                opt(signon_guid.map(|g| served.guid.as_deref() == Some(g))),
            )
            .with("entries", served.entries.len())
            .with(
                "content_ids",
                Value::from(ids.iter().map(|c| format!("0x{c:08X}")).collect::<Vec<_>>()),
            )
            .with("manifest_file", info.path.clone())
            .with("file_sha1", info.sha1.clone())
            .with("rewritten", changed)
            .with(
                "file_guid",
                if changed {
                    opt(info.guid.clone())
                } else {
                    Value::Null
                },
            )
            .with(
                "problems",
                if info.problems.is_empty() {
                    Value::Null
                } else {
                    json!(info.problems)
                },
            )
            .with(
                "needs",
                "client signature check off (byte 0x179D5F4 = 0): the body has no signature header",
            ),
    );
    (
        HttpResponse::new(cfg.status, &cfg.content_type, body, true),
        notes,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let e1 = [
            pb::varint_field(1, 0xA000_0001),
            pb::bytes_field(2, b"pkg_a"),
            pb::varint_field(3, 10),
        ]
        .concat();
        let e2 = [pb::bytes_field(2, b"pkg_b"), pb::varint_field(3, 11)].concat();
        [
            pb::bytes_field(3, &e1),
            pb::bytes_field(3, &e2),
            pb::bytes_field(5, b"G1"),
        ]
        .concat()
    }

    #[test]
    fn parse_and_render() {
        let body = sample();
        let p = parse(&body).unwrap();
        assert_eq!((p.guid.as_deref(), p.entries.len()), (Some("G1"), 2));
        assert_eq!(
            render(&body, Some("G1"), None).unwrap(),
            (body.clone(), false)
        );
        let (out, changed) = render(&body, Some("G2"), Some(0xD000_00BB)).unwrap();
        assert!(changed);
        let q = parse(&out).unwrap();
        assert_eq!(q.guid.as_deref(), Some("G2"));
        assert!(q.entries.iter().all(|e| e.content_id == Some(0xD000_00BB)));
        assert!(parse(&[0x1A, 0x05, 0x01]).is_err());
    }

    #[test]
    fn engine_configuration_bytes() {
        // the prod reply's field 4.3 (prod_20261027T0300Z signon_reply): URL, GUID, time-outs 10000 / 30000 / 60000
        let url = "http://www6.signon.gravityshavings.net/content_manifest/manifest_en.pb";
        let blob = engine_configuration(url, FALLBACK_GUID, Some(&[10000, 30000, 60000]));
        assert!(crate::hex(&blob).ends_with("2a0b38904e40b0ea0148e0d403"));
        assert_eq!(
            &crate::hex(&signon_field4(1, 1, &blob))[..12],
            "228301080110"
        );
    }

    #[test]
    fn served_and_failures() {
        let f = ManifestFile::from_bytes("/m.pb", sample()).unwrap();
        let req = ManifestRequest {
            host: "h",
            path: "/content_manifest/manifest_en.pb",
            ..Default::default()
        };
        let (r, notes) = manifest_reply(
            &req,
            Ok(&f),
            Some(FALLBACK_GUID),
            &ManifestConfig::default(),
            1,
        );
        assert_eq!((r.status, r.close), (200, true));
        assert_eq!(parse(&r.body).unwrap().guid.as_deref(), Some(FALLBACK_GUID));
        assert_eq!(notes[1].get("guid_matches_signon"), Some(&json!(true)));
        let (r, notes) = manifest_reply(
            &req,
            Err((
                "/x.pb",
                "cannot read the manifest file: No such file or directory",
            )),
            None,
            &ManifestConfig::default(),
            2,
        );
        assert_eq!(r.status, 503);
        assert_eq!(notes[1].name, "manifest_error");
    }
}
