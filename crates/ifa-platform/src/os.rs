//! The target OS and its identity rules (app ids, path spellings), as pure functions of
//! [`TargetOs`] so the Windows and Linux rules are tested on any machine.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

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

/// The user's home folder: `HOME` on Unix (else the password database), the profile folder on
/// Windows (`USERPROFILE`, else the OS's). Empty: none.
pub fn home_dir() -> Option<PathBuf> {
    std::env::home_dir().filter(|p| !p.as_os_str().is_empty())
}

/// What a file or folder is, whatever its spelling: the same item through another case, link,
/// junction or short name has the same id.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FileId {
    /// Unix `st_dev`; Windows volume serial number.
    pub volume: u64,
    /// Unix `st_ino`; Windows file index.
    pub index: u64,
}

/// The id of the item at `p` (links followed). Reads its metadata only, never its content.
pub fn file_id(p: &Path) -> io::Result<FileId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(p)?;
        Ok(FileId {
            volume: m.dev(),
            index: m.ino(),
        })
    }
    #[cfg(windows)]
    {
        crate::win::file_id(p)
    }
}

/// Creates the file `p` (it must not exist yet) readable and writable by the current user
/// only, from creation: Unix mode `0o600`; Windows a protected DACL with one entry, the current
/// user (set before anything is written; the file is removed if that fails).
pub fn create_owner_only(p: &Path) -> io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        options.open(p)
    }
    #[cfg(windows)]
    {
        crate::win::open_owner_only(&mut options, p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_id_same_for_hard_link_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        std::fs::write(&a, "x").unwrap();
        let b = dir.path().join("b.txt");
        std::fs::hard_link(&a, &b).unwrap();
        assert_eq!(file_id(&a).unwrap(), file_id(&b).unwrap());
        // A folder has an id too (Windows opens it with backup semantics).
        assert_eq!(
            file_id(dir.path()).unwrap(),
            file_id(&dir.path().join("..").join(dir.path().file_name().unwrap())).unwrap()
        );
    }

    #[test]
    fn file_id_differs_for_copies() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        std::fs::write(&a, "x").unwrap();
        let b = dir.path().join("b.txt");
        std::fs::copy(&a, &b).unwrap();
        let (ia, ib) = (file_id(&a).unwrap(), file_id(&b).unwrap());
        assert_ne!(ia, ib);
        assert_eq!(ia.volume, ib.volume);
        assert!(file_id(&dir.path().join("missing")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn owner_only_file_not_world_readable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("secret.json");
        std::io::Write::write_all(&mut create_owner_only(&p).unwrap(), b"{}").unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // Never over an existing file (its permissions would be kept).
        assert!(create_owner_only(&p).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn owner_only_file_not_world_readable() {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS};
        use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
        use windows_sys::Win32::Security::{
            EqualSid, GetAce, ACCESS_ALLOWED_ACE, ACL, DACL_SECURITY_INFORMATION,
            PSECURITY_DESCRIPTOR,
        };
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("secret.json");
        std::io::Write::write_all(&mut create_owner_only(&p).unwrap(), b"{}").unwrap();
        assert!(create_owner_only(&p).is_err());
        let file = std::fs::File::open(&p).unwrap();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: valid handle and out-pointers; `sd` is freed with LocalFree below.
        let rc = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        assert_eq!(rc, ERROR_SUCCESS);
        // SAFETY: `dacl` points into `sd`, alive until LocalFree.
        let (count, same) = unsafe {
            let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
            assert_ne!(GetAce(dacl, 0, &mut ace), 0);
            let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
            let sid = std::ptr::addr_of_mut!((*ace).SidStart).cast();
            let user = crate::win::CurrentUser::get().unwrap();
            ((*dacl).AceCount, EqualSid(sid, user.sid()) != 0)
        };
        // SAFETY: `sd` came from GetSecurityInfo.
        unsafe { LocalFree(sd) };
        assert_eq!(count, 1, "exactly one entry");
        assert!(same, "for the current user");
    }
}
