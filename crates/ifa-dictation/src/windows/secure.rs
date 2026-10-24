//! Is the focused element a password field? Windows has no Secure Input: UI Automation's
//! `IsPassword` of the focused element is read instead (spike S2). Unknown counts as "no".

use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};

use crate::paste::FocusGuard;

pub(crate) fn focused_is_password() -> bool {
    // SAFETY: COM initialised for this call on this thread and released after; only a flag is read.
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED);
        let password = (|| {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let el = uia.GetFocusedElement().ok()?;
            el.CurrentIsPassword().ok().map(|b| b.as_bool())
        })()
        .unwrap_or(false);
        if init.is_ok() {
            CoUninitialize();
        }
        password
    }
}

pub(crate) fn focus_guard() -> FocusGuard {
    FocusGuard {
        secure_input: false,
        secure_field: focused_is_password(),
        takes_text: None,
    }
}
