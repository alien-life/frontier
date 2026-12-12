//! Launcher versions and the version gate's rule (research/playtest/pt_20261020/NOTES_VG.md).
//!
//! A launcher reports its version in `Hello.launcher_version` and `VersionCheck.launcher_version`. Versions follow SemVer 2.0
//! precedence: `0.1.0-alpha.4 < 0.1.0-alpha.5 < 0.1.0-alpha.10 < 0.1.0-beta < 0.1.0 < 0.1.1`; build metadata (`+...`) is ignored.
//!
//! Every launcher built before the gate reports the bare Cargo version [`LEGACY`] ("0.1.0", whatever release the website called
//! it: 0.1.0-alpha.1 .. alpha.4 and every staging build). Under SemVer "0.1.0" sorts ABOVE "0.1.0-alpha.5", so the gate treats that
//! exact string as older than any minimum; no release may therefore be named "0.1.0" (the launcher's own test checks it).

use std::cmp::Ordering;

/// The version every pre-gate launcher reports (the workspace's Cargo version, unchanged since the first build).
pub const LEGACY: &str = "0.1.0";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Ident {
    Num(u64),
    Alnum(String),
}

/// A parsed version: major.minor.patch and the pre-release identifiers (empty = a release).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pre: Vec<Ident>,
}

fn num(s: &str) -> Option<u64> {
    // digits only, no leading zero (SemVer 2.0 item 2)
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) || (s.len() > 1 && s.starts_with('0')) {
        return None;
    }
    s.parse().ok()
}

impl Version {
    /// Parses `MAJOR.MINOR.PATCH[-PRE][+BUILD]` (an optional leading `v`). None for anything else.
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim();
        let s = s.strip_prefix('v').unwrap_or(s);
        if s.len() > 64 {
            return None;
        }
        let s = match s.split_once('+') {
            Some((v, build)) => {
                if build.is_empty() || !build.split('.').all(|i| !i.is_empty() && i.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')) {
                    return None;
                }
                v
            }
            None => s,
        };
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let mut it = core.split('.');
        let (major, minor, patch) = (num(it.next()?)?, num(it.next()?)?, num(it.next()?)?);
        if it.next().is_some() {
            return None;
        }
        let mut ids = Vec::new();
        if let Some(p) = pre {
            for id in p.split('.') {
                if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return None;
                }
                ids.push(if id.bytes().all(|b| b.is_ascii_digit()) { Ident::Num(num(id)?) } else { Ident::Alnum(id.to_string()) });
            }
        }
        Some(Version { major, minor, patch, pre: ids })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }
}

impl Ord for Version {
    fn cmp(&self, o: &Version) -> Ordering {
        (self.major, self.minor, self.patch).cmp(&(o.major, o.minor, o.patch)).then_with(|| match (self.pre.is_empty(), o.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                for (a, b) in self.pre.iter().zip(&o.pre) {
                    let c = match (a, b) {
                        (Ident::Num(x), Ident::Num(y)) => x.cmp(y),
                        (Ident::Num(_), Ident::Alnum(_)) => Ordering::Less,
                        (Ident::Alnum(_), Ident::Num(_)) => Ordering::Greater,
                        (Ident::Alnum(x), Ident::Alnum(y)) => x.cmp(y),
                    };
                    if c != Ordering::Equal {
                        return c;
                    }
                }
                self.pre.len().cmp(&o.pre.len())
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Version) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

/// The gate's rule: may a launcher that reports `reported` connect when the minimum is `min`? The pre-gate [`LEGACY`] version,
/// an empty or unparseable report are all refused; otherwise SemVer precedence decides.
pub fn allowed(reported: &str, min: &Version) -> bool {
    if reported.trim() == LEGACY {
        return false;
    }
    Version::parse(reported).is_some_and(|v| v >= *min)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap_or_else(|| panic!("{s} parses"))
    }

    #[test]
    fn semver_precedence() {
        // SemVer 2.0 item 11's own example, then the launcher's release names
        let chain = ["1.0.0-alpha", "1.0.0-alpha.1", "1.0.0-alpha.beta", "1.0.0-beta", "1.0.0-beta.2", "1.0.0-beta.11", "1.0.0-rc.1", "1.0.0"];
        for w in chain.windows(2) {
            assert!(v(w[0]) < v(w[1]), "{} < {}", w[0], w[1]);
        }
        let ours = ["0.1.0-alpha.4", "0.1.0-alpha.5", "0.1.0-alpha.5.stg.1", "0.1.0-alpha.5.stg.2", "0.1.0-alpha.10", "0.1.0-beta.1", "0.1.0", "0.1.1", "0.2.0", "1.0.0"];
        for w in ours.windows(2) {
            assert!(v(w[0]) < v(w[1]), "{} < {}", w[0], w[1]);
        }
        assert_eq!(v("0.1.0-alpha.5+linux.4a169a06").cmp(&v("0.1.0-alpha.5")), Ordering::Equal);
        assert_eq!(v("v0.1.0-alpha.5"), v("0.1.0-alpha.5"));
        assert!(v("0.1.0-alpha.5").is_prerelease() && !v("0.1.0").is_prerelease());
    }

    #[test]
    fn parse_refuses_junk() {
        for bad in ["", "0.1", "0.1.0.0", "01.1.0", "0.1.0-", "0.1.0-alpha..5", "0.1.0-al pha", "0.1.0+", "x.y.z", "0.1.0-alpha.05", "dev", &"9".repeat(70)] {
            assert!(Version::parse(bad).is_none(), "{bad:?} must not parse");
        }
    }

    #[test]
    fn gate_rule() {
        let min = v("0.1.0-alpha.5");
        assert!(!allowed(LEGACY, &min), "every pre-gate launcher reports 0.1.0 and is older than any minimum");
        assert!(!allowed(" 0.1.0 ", &min));
        assert!(!allowed("0.1.0-alpha.4", &min));
        assert!(allowed("0.1.0-alpha.5", &min));
        assert!(allowed("0.1.0-alpha.5+win", &min));
        assert!(allowed("0.1.0-alpha.6", &min));
        assert!(allowed("0.1.0-alpha.10", &min));
        assert!(allowed("0.1.1", &min));
        assert!(!allowed("", &min), "a missing version is refused");
        assert!(!allowed("garbage", &min));
        // a later minimum refuses the legacy launchers too
        assert!(!allowed(LEGACY, &v("0.2.0")) && allowed("0.2.0", &v("0.2.0")));
    }

    /// The control frames as the launchers and gateways already deployed know them (frames.rs at 21de073: prod 0.1.0-alpha.4,
    /// every staging build, the prod and staging gateways).
    mod deployed {
        use serde::Deserialize;
        #[derive(Deserialize, Debug, PartialEq)]
        #[serde(tag = "t", rename_all = "snake_case")]
        pub enum Control {
            Hello { proto: u32, launcher_version: String, ticket: String },
            Welcome(Box<serde_json::Value>),
            Error { code: String, message: String },
            Notice { text: String },
            Invite { xinvite_hex: String, #[serde(default)] host: Option<String> },
            InviteAck { ok: bool, detail: String },
            Ping { n: u64 },
            Pong { n: u64 },
            Bye { reason: String },
        }
    }

    fn wire(c: &crate::frames::Control) -> Vec<u8> {
        serde_json::to_vec(c).unwrap()
    }

    #[test]
    fn deployed_launchers_read_the_refusal_as_text() {
        use crate::frames::{Control, LAUNCHER_OUTDATED};
        let msg = "This launcher is out of date. Download the new one at https://frontier.nexus/download";
        let new = Control::Error { code: LAUNCHER_OUTDATED.into(), message: msg.into() };
        let old: deployed::Control = serde_json::from_slice(&wire(&new)).unwrap();
        assert_eq!(old, deployed::Control::Error { code: LAUNCHER_OUTDATED.into(), message: msg.into() });
    }

    #[test]
    fn deployed_gateways_refuse_a_version_check_frame() {
        // the deployed gateway's read_control fails on the unknown tag; conn.rs then refuses with code "proto", which the new
        // launcher reads as "no gate known" (version_gate.rs)
        let f = wire(&crate::frames::Control::VersionCheck { launcher_version: "0.1.0-alpha.5".into() });
        assert!(serde_json::from_slice::<deployed::Control>(&f).is_err());
        // and the new launcher's Hello is the deployed shape exactly
        let h = wire(&crate::frames::Control::Hello { proto: 1, launcher_version: "0.1.0-alpha.5".into(), ticket: "t".into() });
        assert_eq!(serde_json::from_slice::<deployed::Control>(&h).unwrap(),
            deployed::Control::Hello { proto: 1, launcher_version: "0.1.0-alpha.5".into(), ticket: "t".into() });
    }

    #[test]
    fn version_status_round_trips_with_optional_fields() {
        use crate::frames::Control;
        let full = Control::VersionStatus { ok: false, min: Some("0.1.0-alpha.5".into()), url: Some("https://frontier.nexus/download".into()), message: "m".into() };
        assert_eq!(serde_json::from_slice::<Control>(&wire(&full)).unwrap(), full);
        let bare: Control = serde_json::from_slice(br#"{"t":"version_status","ok":true}"#).unwrap();
        assert_eq!(bare, Control::VersionStatus { ok: true, min: None, url: None, message: String::new() });
        assert_eq!(String::from_utf8(wire(&bare)).unwrap(), r#"{"t":"version_status","ok":true,"message":""}"#);
    }
}
