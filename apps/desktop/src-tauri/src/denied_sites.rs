//! Sites the owner forbids Ifa to look at or act on, held by the core in its own file and
//! written only by the core when the settings window saves them. Never taken from the brain.
//! Same model as `denied_apps`: until the file is read, or if it is unreadable, no screen
//! session starts.

use std::path::Path;

/// File name in the application data folder.
pub const FILE_NAME: &str = "denied-sites.json";

/// Longest host name (RFC 1035).
const HOST_MAX_LEN: usize = 253;

/// State of the list: only `Loaded` lets a screen session start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeniedSites {
    /// No file configured.
    NotLoaded,
    /// Unreadable or invalid file.
    Unavailable,
    /// Host names, lower-case ASCII (subdomains are denied too).
    Loaded(Vec<String>),
}

/// Stored form of a host: `[a-z0-9.-]{1,253}`, no empty label, no leading or trailing `-` in
/// a label.
pub fn is_host(s: &str) -> bool {
    (1..=HOST_MAX_LEN).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        && s.split('.')
            .all(|label| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-'))
}

/// Host typed by the owner, normalised: trimmed, without `*.` / leading `.` / trailing `.`,
/// lower-case, internationalised names in their ASCII form (`banque-é.fr` →
/// `xn--banque--hya.fr`). `None` if it is not a host name.
pub fn normalize(entry: &str) -> Option<String> {
    let entry = entry.trim();
    let entry = entry.strip_prefix("*.").unwrap_or(entry);
    let entry = entry.trim_start_matches('.').trim_end_matches('.');
    if entry.is_empty() || entry.contains(['/', ':', '@', ' ', '\\', '?', '#']) {
        return None;
    }
    let host = match url::Host::parse(entry).ok()? {
        // UTS-46 maps `。`, `．` and `｡` to `.`: trim a trailing one after parsing too.
        url::Host::Domain(d) => d.trim_end_matches('.').to_string(),
        url::Host::Ipv4(ip) => ip.to_string(),
        url::Host::Ipv6(_) => return None,
    };
    is_host(&host).then_some(host)
}

/// Missing file: empty list (first launch). Unreadable, invalid JSON or an entry that is not
/// a stored host: `Unavailable`.
pub fn load(path: &Path) -> DeniedSites {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return DeniedSites::Loaded(Vec::new())
        }
        Err(e) => {
            log::error!("denied sites list unreadable: {e}");
            return DeniedSites::Unavailable;
        }
    };
    match serde_json::from_str::<Vec<String>>(&text) {
        Ok(hosts) if hosts.iter().all(|h| is_host(h)) => DeniedSites::Loaded(hosts),
        _ => {
            log::error!("denied sites list invalid");
            DeniedSites::Unavailable
        }
    }
}

/// Atomic write (sibling temporary file, then rename).
pub fn save(path: &Path, hosts: &[String]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string(hosts).map_err(std::io::Error::other)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_are_normalised_or_refused() {
        assert_eq!(normalize(" Banque.EXAMPLE "), Some("banque.example".into()));
        assert_eq!(normalize("*.example.org"), Some("example.org".into()));
        assert_eq!(normalize(".example.org."), Some("example.org".into()));
        assert_eq!(normalize("banque-é.fr"), Some("xn--banque--hya.fr".into()));
        assert_eq!(normalize("10.0.0.1"), Some("10.0.0.1".into()));
        assert_eq!(normalize("2130706433"), Some("127.0.0.1".into()));
        assert_eq!(normalize("example.org\u{3002}"), Some("example.org".into()));
        for bad in [
            "",
            "https://example.org",
            "example.org/path",
            "a..b",
            "user@example.org",
            "example.org:443",
            "-a.org",
            "[::1]",
            &"a".repeat(254),
        ] {
            assert_eq!(normalize(bad), None, "{bad}");
        }
    }

    #[test]
    fn save_then_load_roundtrip_and_invalid_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub").join(FILE_NAME);
        save(&file, &["banque.example".to_string()]).unwrap();
        assert_eq!(
            load(&file),
            DeniedSites::Loaded(vec!["banque.example".into()])
        );
        assert_eq!(
            load(&dir.path().join("absent.json")),
            DeniedSites::Loaded(vec![])
        );
        std::fs::write(&file, r#"["Not A Host"]"#).unwrap();
        assert_eq!(load(&file), DeniedSites::Unavailable);
        std::fs::write(&file, "{").unwrap();
        assert_eq!(load(&file), DeniedSites::Unavailable);
    }
}
