//! Windows implementations. No tests here: the logic they feed is tested on every OS, the OS
//! calls on the Windows CI runner.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows_sys::core::{GUID, PWSTR};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
    FOLDERID_Videos, SHGetKnownFolderPath, KF_FLAG_DONT_VERIFY,
};

use crate::folders::{GuardedFolder, KnownFolders};

/// The user's Known Folders where they really are (OneDrive or Group Policy redirection).
pub struct WinKnownFolders {
    pub home: PathBuf,
}

impl KnownFolders for WinKnownFolders {
    fn folder(&self, f: GuardedFolder) -> Option<PathBuf> {
        let id: &GUID = match f {
            GuardedFolder::Desktop => &FOLDERID_Desktop,
            GuardedFolder::Documents => &FOLDERID_Documents,
            GuardedFolder::Downloads => &FOLDERID_Downloads,
            GuardedFolder::Pictures => &FOLDERID_Pictures,
            GuardedFolder::Music => &FOLDERID_Music,
            GuardedFolder::Videos => &FOLDERID_Videos,
            GuardedFolder::ICloudDrive | GuardedFolder::CloudStorage => return None,
        };
        let mut out: PWSTR = std::ptr::null_mut();
        // SAFETY: `id` is a valid GUID, a null token means the current user, and `out` receives
        // a CoTaskMem string freed below whatever the result.
        let hr = unsafe {
            SHGetKnownFolderPath(
                id,
                KF_FLAG_DONT_VERIFY as u32,
                std::ptr::null_mut(),
                &mut out,
            )
        };
        let path = (hr >= 0 && !out.is_null()).then(|| {
            // SAFETY: on success `out` is a NUL-terminated UTF-16 string.
            let len = (0..).take_while(|&i| unsafe { *out.add(i) } != 0).count();
            let wide = unsafe { std::slice::from_raw_parts(out, len) };
            PathBuf::from(OsString::from_wide(wide))
        });
        // SAFETY: `out` came from SHGetKnownFolderPath (null is allowed).
        unsafe { CoTaskMemFree(out as *const _) };
        path
    }

    fn cloud_folders(&self) -> Vec<PathBuf> {
        // Listing the home folder itself shows no prompt on Windows.
        let Ok(entries) = std::fs::read_dir(&self.home) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .to_lowercase()
                    .starts_with("onedrive")
                    && e.file_type().is_ok_and(|t| t.is_dir())
            })
            .map(|e| e.path())
            .collect()
    }
}
