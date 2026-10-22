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

/// Volume serial and file index of `p`, from a handle that asks for no access right (reading
/// the identity needs none) and opens folders too (backup semantics).
/// shortcut: ReFS 128-bit ids are folded to 64 bits here, upgrade to
/// `GetFileInformationByHandleEx(FileIdInfo)` if ReFS volumes must be told apart.
pub(crate) fn file_id(p: &std::path::Path) -> std::io::Result<crate::os::FileId> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
    };
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(p)?;
    // SAFETY: an all-zero BY_HANDLE_FILE_INFORMATION is valid; the handle is open for the call.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(crate::os::FileId {
        volume: info.dwVolumeSerialNumber.into(),
        index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    })
}

/// Creates the file with the right to change its DACL, then leaves the current user as the
/// only one allowed (protected: nothing inherited from the folder). Removed if that fails.
pub(crate) fn open_owner_only(
    options: &mut std::fs::OpenOptions,
    p: &std::path::Path,
) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::GENERIC_WRITE;
    use windows_sys::Win32::Storage::FileSystem::{READ_CONTROL, WRITE_DAC};
    let file = options
        .access_mode(GENERIC_WRITE | WRITE_DAC | READ_CONTROL)
        .open(p)?;
    if let Err(e) = restrict_to_current_user(&file) {
        drop(file);
        let _ = std::fs::remove_file(p);
        return Err(e);
    }
    Ok(file)
}

/// The current user's SID, in the token buffer that holds it.
pub(crate) struct CurrentUser(Vec<u64>);

impl CurrentUser {
    pub(crate) fn get() -> std::io::Result<Self> {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY};
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: the pseudo-handle of this process needs no closing; `token` is closed below.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut len = 0u32;
        // SAFETY: a size query (null buffer), then a buffer of that size, u64-aligned for
        // TOKEN_USER's pointer.
        unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len) };
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let ok = unsafe {
            GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len)
        };
        let err = std::io::Error::last_os_error();
        // SAFETY: `token` came from OpenProcessToken.
        unsafe { CloseHandle(token) };
        if ok == 0 {
            return Err(err);
        }
        Ok(Self(buf))
    }

    pub(crate) fn sid(&self) -> windows_sys::Win32::Security::PSID {
        // SAFETY: the buffer holds a TOKEN_USER filled by GetTokenInformation.
        unsafe {
            (*self
                .0
                .as_ptr()
                .cast::<windows_sys::Win32::Security::TOKEN_USER>())
            .User
            .Sid
        }
    }
}

fn restrict_to_current_user(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::Security::Authorization::{SetSecurityInfo, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        AddAccessAllowedAce, GetLengthSid, InitializeAcl, ACCESS_ALLOWED_ACE, ACL, ACL_REVISION,
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
    let user = CurrentUser::get()?;
    let sid = user.sid();
    // SAFETY: `sid` points into `user`, alive for the whole function.
    let sid_len = unsafe { GetLengthSid(sid) } as usize;
    let acl_len = std::mem::size_of::<ACL>() + std::mem::size_of::<ACCESS_ALLOWED_ACE>()
        - std::mem::size_of::<u32>()
        + sid_len;
    let mut acl = vec![0u64; acl_len.div_ceil(8)];
    let acl_ptr = acl.as_mut_ptr().cast::<ACL>();
    // SAFETY: `acl` is a zeroed, aligned buffer of at least `acl_len` bytes; `sid` is valid.
    unsafe {
        if InitializeAcl(acl_ptr, acl_len as u32, ACL_REVISION) == 0
            || AddAccessAllowedAce(acl_ptr, ACL_REVISION, FILE_ALL_ACCESS, sid) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    // SAFETY: the handle has WRITE_DAC; `acl_ptr` is a valid ACL; owner and group untouched.
    let rc = unsafe {
        SetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            acl_ptr,
            std::ptr::null(),
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(std::io::Error::from_raw_os_error(rc as i32));
    }
    Ok(())
}
