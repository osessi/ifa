//! What has the keyboard focus on macOS, before a paste. Secure Input detection ported from
//! Handy `src-tauri/src/secure_input.rs` (detection only; MIT, (c) 2025 CJ Pais); the focus
//! check (`takes_text`) from Coucou `NotchBuddy/Sources/App/FlowDictation.swift` (MIT, (c) 2026
//! Louis Raillé), through spike S2. Only roles and settable flags are read, never a value.

use std::ptr::NonNull;

use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFRetained, CFString, CFType};

use super::accessibility_trusted;
use crate::paste::FocusGuard;

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

/// Some process holds Secure Event Input (a password field, Terminal's Secure Keyboard Entry).
pub(crate) fn secure_input_enabled() -> bool {
    // SAFETY: no arguments, state read.
    unsafe { IsSecureEventInputEnabled() != 0 }
}

/// Never blocks long: AX messages time out after this.
const AX_TIMEOUT_S: f32 = 0.5;

const TEXT_ROLES: [&str; 5] = [
    "AXTextField",
    "AXTextArea",
    "AXComboBox",
    "AXSearchField",
    "AXWebArea",
];
const NOT_TEXT_ROLES: [&str; 17] = [
    "AXList",
    "AXOutline",
    "AXTable",
    "AXRow",
    "AXCell",
    "AXBrowser",
    "AXImage",
    "AXButton",
    "AXCheckBox",
    "AXRadioButton",
    "AXSlider",
    "AXPopUpButton",
    "AXMenu",
    "AXMenuItem",
    "AXMenuBar",
    "AXMenuBarItem",
    "AXDockItem",
];

fn copy_attr(el: &AXUIElement, name: &str) -> Option<CFRetained<CFType>> {
    let mut raw: *const CFType = std::ptr::null();
    // SAFETY: valid out pointer; the value is returned +1.
    let err =
        unsafe { el.copy_attribute_value(&CFString::from_str(name), NonNull::from(&mut raw)) };
    match NonNull::new(raw as *mut CFType) {
        // SAFETY: a +1 value from the call above.
        Some(p) if err == AXError::Success => Some(unsafe { CFRetained::from_raw(p) }),
        _ => None,
    }
}

fn str_attr(el: &AXUIElement, name: &str) -> Option<String> {
    copy_attr(el, name)?
        .downcast::<CFString>()
        .ok()
        .map(|s| s.to_string())
}

fn settable(el: &AXUIElement, name: &str) -> bool {
    let mut b: u8 = 0;
    // SAFETY: valid out pointer.
    let err = unsafe {
        el.is_attribute_settable(&CFString::from_str(name), NonNull::from(&mut b).cast())
    };
    err == AXError::Success && b != 0
}

/// Secure field and `takes_text` of the focused element; (false, None) when unreadable.
fn focus() -> (bool, Option<bool>) {
    // SAFETY: system-wide element, read only, with a short messaging timeout.
    let sys = unsafe { AXUIElement::new_system_wide() };
    // SAFETY: as above.
    let _ = unsafe { sys.set_messaging_timeout(AX_TIMEOUT_S) };
    let Some(el) = copy_attr(&sys, "AXFocusedUIElement") else {
        return (false, None);
    };
    // SAFETY: AXFocusedUIElement is an AXUIElement.
    let el: CFRetained<AXUIElement> = unsafe { CFRetained::cast_unchecked(el) };
    let role = str_attr(&el, "AXRole").unwrap_or_default();
    let subrole = str_attr(&el, "AXSubrole");
    let secure = role == "AXSecureTextField" || subrole.as_deref() == Some("AXSecureTextField");
    let takes_text = if TEXT_ROLES.contains(&role.as_str())
        || settable(&el, "AXValue")
        || copy_attr(&el, "AXSelectedTextRange").is_some()
    {
        Some(true)
    } else if NOT_TEXT_ROLES.contains(&role.as_str()) {
        Some(false)
    } else {
        None
    };
    (secure, takes_text)
}

pub(crate) fn focus_guard() -> FocusGuard {
    let secure_input = secure_input_enabled();
    // Without Accessibility nothing can be read (and the poster refuses the paste anyway).
    let (secure_field, takes_text) = if !secure_input && accessibility_trusted() {
        focus()
    } else {
        (false, None)
    };
    FocusGuard {
        secure_input,
        secure_field,
        takes_text,
    }
}
