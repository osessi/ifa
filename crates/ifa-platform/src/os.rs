//! The target OS and its identity rules (app ids, path spellings), as pure functions of
//! [`TargetOs`] so the Windows and Linux rules are tested on any machine.

use std::path::Path;

/// The OS a list or rule is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TargetOs {
    Macos,
    Windows,
    Linux,
}

impl TargetOs {
    /// The OS this build runs on (other Unixes follow the Linux rules).
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// How an OS compares path spellings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PathRules {
    pub case_insensitive: bool,
}

impl PathRules {
    pub const fn of(os: TargetOs) -> Self {
        Self {
            case_insensitive: !matches!(os, TargetOs::Linux),
        }
    }
}

/// The app id carried in `bundleId` fields, lower case. macOS: the bundle id. Windows: the
/// executable's file name (`C:\…\Chrome.exe` → `chrome.exe`) or the package family name
/// (an AUMID's `!App` part dropped). Linux: the desktop-file id; `.desktop` is dropped only from
/// a desktop file's path, since some ids end with it (`com.bitwarden.desktop`). A leftover
/// suffix stays safe: lists match an entry's variants (`firefox.desktop` is `firefox`'s). A
/// snap's `<name>_<name>` id is its name (`firefox_firefox` → `firefox`).
pub fn normalize_app_id(os: TargetOs, raw: &str) -> String {
    let id = raw.trim().to_lowercase();
    match os {
        TargetOs::Macos => id,
        TargetOs::Windows => {
            let name = id.rsplit(['\\', '/']).next().unwrap_or_default();
            name.split('!').next().unwrap_or_default().to_string()
        }
        TargetOs::Linux => {
            let id = match id.rsplit_once('/') {
                Some((_, file)) => file.strip_suffix(".desktop").unwrap_or(file).to_string(),
                None => id,
            };
            // A snap's desktop id usually keeps `.desktop` (`firefox_firefox.desktop`).
            let stem = id.strip_suffix(".desktop").unwrap_or(&id);
            match stem.split_once('_') {
                Some((snap, app)) if snap == app => snap.to_string(),
                _ => id,
            }
        }
    }
}

/// One key for every spelling of a path, for comparisons (never for opening the file).
/// macOS: lower case (as `at_or_under` compares). Linux: unchanged. Windows: `\\?\` and
/// `\\?\UNC\` prefixes dropped, `/` read as `\`, repeated separators collapsed, the trailing dots
/// and spaces Windows ignores dropped from each component, a stream suffix dropped
/// (`x::$DATA`, `dir::$INDEX_ALLOCATION` and `x:name` all name `x`), lower case. 8.3 names are not
/// expanded here: compare canonical paths (`std::fs::canonicalize` returns long names).
pub fn path_key(os: TargetOs, p: &Path) -> String {
    let s = p.to_string_lossy();
    let s = match os {
        TargetOs::Linux => return s.into_owned(),
        TargetOs::Macos => return s.to_lowercase(),
        TargetOs::Windows => s.replace('/', "\\"),
    };
    let (unc, rest) = if let Some(r) = s.strip_prefix(r"\\?\UNC\") {
        (true, r)
    } else if let Some(r) = s.strip_prefix(r"\\?\") {
        (false, r)
    } else if let Some(r) = s.strip_prefix(r"\\") {
        (true, r)
    } else {
        (false, s.as_str())
    };
    let parts: Vec<&str> = rest
        .split('\\')
        .enumerate()
        // `:` is only legal as the drive's, in the first component of a drive path.
        .map(|(i, c)| match c.find(':') {
            Some(at) if i > 0 || unc => &c[..at],
            _ => c,
        })
        .map(|c| match c {
            "." | ".." => c,
            c => c.trim_end_matches(['.', ' ']),
        })
        .filter(|c| !c.is_empty())
        .collect();
    let mut key = if unc {
        String::from(r"\\")
    } else {
        String::new()
    };
    key.push_str(&parts.join("\\"));
    // A drive root keeps its separator (`c:\`).
    if parts.len() == 1 && !unc && key.ends_with(':') {
        key.push('\\');
    }
    if PathRules::of(os).case_insensitive {
        key = key.to_lowercase();
    }
    key
}
