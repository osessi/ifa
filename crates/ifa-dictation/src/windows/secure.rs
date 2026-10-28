//! What has the keyboard focus on Windows, before a paste. Windows has no Secure Input: UI
//! Automation's `IsPassword` of the focused element is read instead (spike S2), on its own
//! worker thread with a timeout (a UIA call from a busy UI thread can hang). Any error or a
//! timeout counts as a possible password field (`FieldCheck::Unknown`).

use std::sync::mpsc;
use std::time::Duration;

use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, GUITHREADINFO,
};

use crate::paste::{FieldCheck, FocusGuard, FocusProbe, FocusTarget};

const UIA_TIMEOUT: Duration = Duration::from_millis(500);

fn query_password() -> FieldCheck {
    // SAFETY: COM initialised for this call on this thread and released after (not when the
    // thread was already in another apartment: RPC_E_CHANGED_MODE, COM still usable); only a
    // flag is read.
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED);
        let password = (|| {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let el = uia.GetFocusedElement().ok()?;
            el.CurrentIsPassword().ok().map(|b| b.as_bool())
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        match password {
            Some(true) => FieldCheck::Secure,
            Some(false) => FieldCheck::NotSecure,
            None => FieldCheck::Unknown,
        }
    }
}

/// Is the focused element a password field? On a worker thread; a timeout gives `Unknown`
/// (the stuck thread ends with its UIA call).
pub(crate) fn password_check() -> FieldCheck {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("ifa-dictation-uia".into())
        .spawn(move || {
            let _ = tx.send(query_password());
        });
    if spawned.is_err() {
        return FieldCheck::Unknown;
    }
    rx.recv_timeout(UIA_TIMEOUT).unwrap_or(FieldCheck::Unknown)
}

/// The foreground window and the window with the keyboard focus in its thread.
fn target() -> Option<FocusTarget> {
    // SAFETY: plain state reads into a sized struct.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return None;
        }
        let thread = GetWindowThreadProcessId(fg, None);
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        GetGUIThreadInfo(thread, &mut info).ok()?;
        Some(FocusTarget {
            app: fg.0 as u64,
            element: info.hwndFocus.0 as u64,
        })
    }
}

pub(crate) struct WinFocus;

impl FocusProbe for WinFocus {
    fn check(&self) -> FocusGuard {
        let target = target();
        FocusGuard {
            secure_input: false,
            // Without a target the field cannot be told apart either.
            field: if target.is_some() {
                password_check()
            } else {
                FieldCheck::Unknown
            },
            takes_text: None,
            target,
            blind: false,
        }
    }

    fn unchanged(&self, before: &FocusGuard) -> bool {
        before.target.is_some() && target() == before.target
    }
}
