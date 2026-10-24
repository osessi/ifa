//! Top-level windows by `EnumWindows` (front to back), the foreground app, and bringing an app
//! back to the front. No permission on Windows. An app is named by its executable; the common
//! password managers, browsers and WhatsApp carry their macOS bundle id so the same privacy
//! rules apply to them (denied, private-window markers, local-only sources).

use ::windows::core::{BOOL, PWSTR};
use ::windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use ::windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use ::windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, SetForegroundWindow, GWL_EXSTYLE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

use crate::privacy::{WebUrl, WindowSource};
use crate::types::{AppInfo, Rect, WindowInfo};
use crate::{Result, ScreenError};

/// Executables known under their macOS bundle id (lowercase executable name → bundle id).
const KNOWN_EXES: [(&str, &str); 14] = [
    ("1password.exe", "com.1password.1password"),
    ("bitwarden.exe", "com.bitwarden.desktop"),
    ("keepassxc.exe", "org.keepassxc.keepassxc"),
    ("dashlane.exe", "com.dashlane"),
    ("proton pass.exe", "me.proton.pass"),
    ("enpass.exe", "in.sinew.enpass-desktop"),
    ("nordpass.exe", "com.nordsec.nordpass"),
    ("chrome.exe", "com.google.chrome"),
    ("msedge.exe", "com.microsoft.edgemac"),
    ("firefox.exe", "org.mozilla.firefox"),
    ("brave.exe", "com.brave.browser"),
    ("opera.exe", "com.operasoftware.opera"),
    ("vivaldi.exe", "com.vivaldi.vivaldi"),
    ("whatsapp.exe", "net.whatsapp.WhatsApp"),
];

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct WinWindows;

fn exe_name(pid: u32) -> Option<String> {
    // SAFETY: a query-only handle, closed here; the buffer is sized and its length updated.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok =
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        ok.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().map(str::to_string)
    }
}

fn app_of(pid: u32) -> AppInfo {
    let exe = exe_name(pid);
    let bundle = exe.as_deref().map(|e| {
        let lower = e.to_lowercase();
        KNOWN_EXES
            .iter()
            .find(|(k, _)| *k == lower)
            .map_or(lower.clone(), |(_, b)| (*b).to_string())
    });
    AppInfo {
        pid: pid as i32,
        name: exe
            .as_deref()
            .map(|e| e.trim_end_matches(".exe").to_string())
            .unwrap_or_default(),
        bundle_id: bundle,
    }
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: a window handle from the system; `pid` is written.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

fn title_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: sized buffer.
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Shown, not minimised, not cloaked (another virtual desktop, a suspended UWP app).
fn on_screen(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: a window handle and a sized out value.
    unsafe {
        IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
            && DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                &mut cloaked as *mut _ as *mut _,
                std::mem::size_of::<u32>() as u32,
            )
            .map_or(true, |_| cloaked == 0)
    }
}

fn bounds_of(hwnd: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: a window handle and a sized out value.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut _ as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .ok()?;
    }
    Some(crate::windows::displays::rect(&r))
}

unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the `Vec` passed by `windows`, alive for the whole enumeration.
    let list = unsafe { &mut *(data.0 as *mut Vec<HWND>) };
    list.push(hwnd);
    true.into()
}

impl WindowSource for WinWindows {
    fn windows(&self) -> Result<Vec<WindowInfo>> {
        let mut handles: Vec<HWND> = Vec::new();
        // SAFETY: the callback only pushes into `handles`, which outlives the call.
        unsafe { EnumWindows(Some(collect), LPARAM(&mut handles as *mut _ as isize)) }
            .map_err(|_| ScreenError::Failed("liste des fenêtres indisponible".into()))?;
        let mut out = Vec::new();
        for hwnd in handles {
            if !on_screen(hwnd) {
                continue;
            }
            let Some(bounds) = bounds_of(hwnd).filter(|b| b.w > 0.0 && b.h > 0.0) else {
                continue;
            };
            // SAFETY: a window handle from the enumeration.
            let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
            let topmost = ex & WS_EX_TOPMOST.0 != 0 || ex & WS_EX_TOOLWINDOW.0 != 0;
            let title = title_of(hwnd);
            out.push(WindowInfo {
                id: hwnd.0 as usize as u32,
                owner: app_of(pid_of(hwnd)),
                bounds,
                layer: i32::from(topmost),
                title: Some(title),
                on_screen: true,
            });
        }
        Ok(out)
    }

    fn frontmost(&self) -> Result<Option<AppInfo>> {
        // SAFETY: no arguments.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_invalid() {
            return Ok(None);
        }
        Ok(Some(app_of(pid_of(hwnd))))
    }

    fn focused_window_url(&self, pid: i32) -> WebUrl {
        // Browser addresses are not read on Windows yet: a browser's page is unknown (refused
        // when sites are denied), anything else has no web area.
        let is_browser = app_of(pid as u32).bundle_id.is_some_and(|b| {
            crate::privacy::KNOWN_BROWSER_BUNDLES
                .iter()
                .any(|k| b.eq_ignore_ascii_case(k))
        });
        if is_browser {
            WebUrl::Unreadable
        } else {
            WebUrl::NoWebArea
        }
    }

    fn activate(&self, pid: i32) -> Result<()> {
        let windows = self.windows()?;
        let Some(w) = windows.iter().find(|w| w.owner.pid == pid && w.layer == 0) else {
            return Err(ScreenError::Failed("application introuvable".into()));
        };
        // SAFETY: a handle read just above (it may have closed since: the call then fails).
        let ok = unsafe { SetForegroundWindow(HWND(w.id as usize as *mut _)) };
        if ok.as_bool() {
            Ok(())
        } else {
            Err(ScreenError::Failed("premier plan refusé".into()))
        }
    }
}
