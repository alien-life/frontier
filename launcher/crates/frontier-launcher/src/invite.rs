//! The fireteam invite file (PLAN_LAUNCHER M2): the gateway pushes the 0x54-byte XINVITE_INFO as hex; the launcher writes it to
//! `<session dir>/invite.bin` (XDR_INVITE_FILE). Xenia takes the file once (XLiveBase 0x58023: the 84 bytes are read, the file is
//! renamed to invite.bin.done; a file of any other size is renamed .bad and ignored). The write is atomic: the bytes go to
//! invite.bin.tmp first, then the rename, so Xenia's watcher never sees a half-written file.

use std::path::{Path, PathBuf};

/// The XINVITE_INFO size (xdr_mp.cc TakeInviteFrom).
pub const INVITE_LEN: usize = 0x54;
/// The file name in the session directory.
pub const FILE_NAME: &str = "invite.bin";

/// Decodes a hex string (either case, no separators) of exactly the invite's size.
pub fn decode_invite_hex(s: &str) -> Result<Vec<u8>, String> {
    let s = s.trim();
    if s.len() % 2 != 0 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("the invite is not hex".into());
    }
    let bytes: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
    if bytes.len() != INVITE_LEN {
        return Err(format!("the invite is {} bytes, not {INVITE_LEN}", bytes.len()));
    }
    Ok(bytes)
}

/// Writes `data` to `path` atomically: `<path>.tmp`, then rename over `path`.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, data).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })
}

/// Validates the invite and writes it for Xenia at `path`.
pub fn take(xinvite_hex: &str, path: &Path) -> Result<(), String> {
    let bytes = decode_invite_hex(xinvite_hex)?;
    write_atomic(path, &bytes)
}

/// The Play screen's line for an invite (the inviter's gamertag when the gateway named it).
pub fn status_line(host: Option<&str>) -> String {
    match host.map(str::trim).filter(|h| !h.is_empty()) {
        Some(h) => format!("Joining {h}'s fireteam"),
        None => "Joining a fireteam".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_of(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn decodes_exactly_the_invite_size() {
        let b: Vec<u8> = (0..INVITE_LEN as u8).collect();
        assert_eq!(decode_invite_hex(&hex_of(&b)).unwrap(), b);
        assert_eq!(decode_invite_hex(&hex_of(&b).to_ascii_uppercase()).unwrap(), b);
        assert!(decode_invite_hex(&hex_of(&b[..83])).is_err());
        assert!(decode_invite_hex(&format!("{}00", hex_of(&b))).is_err());
        assert!(decode_invite_hex("zz").is_err());
        assert!(decode_invite_hex("abc").is_err());
    }

    #[test]
    fn writes_the_file_atomically() {
        let dir = std::env::temp_dir().join(format!("frontier_invite_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        let b = vec![0x5au8; INVITE_LEN];
        take(&hex_of(&b), &path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b);
        assert!(!dir.join("invite.bin.tmp").exists(), "no temp file left behind");
        // a bad invite leaves an existing file alone and writes nothing
        assert!(take("00", &path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b);
        // a second invite replaces the first
        take(&hex_of(&[1u8; INVITE_LEN]), &path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), vec![1u8; INVITE_LEN]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_text() {
        assert_eq!(status_line(Some("Guardian")), "Joining Guardian's fireteam");
        assert_eq!(status_line(Some("  ")), "Joining a fireteam");
        assert_eq!(status_line(None), "Joining a fireteam");
    }
}
