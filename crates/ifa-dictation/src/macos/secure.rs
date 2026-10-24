//! What has the keyboard focus on macOS, before a paste. Secure Input detection ported from
//! Handy `src-tauri/src/secure_input.rs` (detection only; MIT, (c) 2025 CJ Pais); the focus
//! check (`takes_text`) from Coucou `NotchBuddy/Sources/App/FlowDictation.swift` (MIT, (c) 2026
//! Louis Raillé), through spike S2. Only roles and settable flags are read, never a value. An
//! unreadable focus counts as a possible password field (`FieldCheck::Unknown`).

use std::ptr::NonNull;

use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFHash, CFRetained, CFString, CFType};

use super::accessibility_trusted;
use crate::paste::{FieldCheck, FocusGuard, FocusProbe, FocusTarget};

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

fn copy_attr(el: &AXUIElement, name: &str) -> Result<CFRetained<CFType>, AXError> {
    let mut raw: *const CFType = std::ptr::null();
    // SAFETY: valid out pointer; the value is returned +1.
    let err =
        unsafe { el.copy_attribute_value(&CFString::from_str(name), NonNull::from(&mut raw)) };
    match NonNull::new(raw as *mut CFType) {
        // SAFETY: a +1 value from the call above.
        Some(p) if err == AXError::Success => Ok(unsafe { CFRetained::from_raw(p) }),
        Some(p) => {
            // SAFETY: as above; released.
            drop(unsafe { CFRetained::from_raw(p) });
            Err(err)
        }
        None if err == AXError::Success => Err(AXError::NoValue),
        None => Err(err),
    }
}

fn str_attr(el: &AXUIElement, name: &str) -> Result<Option<String>, AXError> {
    match copy_attr(el, name) {
        Ok(v) => Ok(v.downcast::<CFString>().ok().map(|s| s.to_string())),
        Err(AXError::NoValue) => Ok(None),
        Err(e) => Err(e),
    }
}

fn settable(el: &AXUIElement, name: &str) -> bool {
    let mut b: u8 = 0;
    // SAFETY: valid out pointer.
    let err = unsafe {
        el.is_attribute_settable(&CFString::from_str(name), NonNull::from(&mut b).cast())
    };
    err == AXError::Success && b != 0
}

struct Focused {
    el: CFRetained<AXUIElement>,
    target: FocusTarget,
}

/// The focused element; `Ok(None)` when nothing has the focus, `Err` when it cannot be read.
fn focused() -> Result<Option<Focused>, AXError> {
    // SAFETY: system-wide element, read only, with a short messaging timeout.
    let sys = unsafe { AXUIElement::new_system_wide() };
    // SAFETY: as above.
    let _ = unsafe { sys.set_messaging_timeout(AX_TIMEOUT_S) };
    let raw = match copy_attr(&sys, "AXFocusedUIElement") {
        Ok(v) => v,
        Err(AXError::NoValue) => return Ok(None),
        Err(e) => return Err(e),
    };
    let element = CFHash(Some(&raw)) as u64;
    // SAFETY: AXFocusedUIElement is an AXUIElement.
    let el: CFRetained<AXUIElement> = unsafe { CFRetained::cast_unchecked(raw) };
    let mut pid: libc::pid_t = 0;
    // SAFETY: valid out pointer.
    let err = unsafe { el.pid(NonNull::from(&mut pid)) };
    if err != AXError::Success {
        return Err(err);
    }
    Ok(Some(Focused {
        el,
        target: FocusTarget {
            app: pid as u64,
            element,
        },
    }))
}

/// The full check of the focused element.
fn check_focus() -> FocusGuard {
    let unknown = FocusGuard {
        secure_input: false,
        field: FieldCheck::Unknown,
        takes_text: None,
        target: None,
    };
    let f = match focused() {
        Ok(Some(f)) => f,
        // Nothing focused: nowhere to paste.
        Ok(None) => {
            return FocusGuard {
                field: FieldCheck::NotSecure,
                takes_text: Some(false),
                ..unknown
            }
        }
        Err(_) => return unknown,
    };
    let (Ok(Some(role)), Ok(subrole)) = (str_attr(&f.el, "AXRole"), str_attr(&f.el, "AXSubrole"))
    else {
        return unknown;
    };
    let secure = role == "AXSecureTextField" || subrole.as_deref() == Some("AXSecureTextField");
    let takes_text = if TEXT_ROLES.contains(&role.as_str())
        || settable(&f.el, "AXValue")
        || copy_attr(&f.el, "AXSelectedTextRange").is_ok()
    {
        Some(true)
    } else if NOT_TEXT_ROLES.contains(&role.as_str()) {
        Some(false)
    } else {
        None
    };
    FocusGuard {
        secure_input: false,
        field: if secure {
            FieldCheck::Secure
        } else {
            FieldCheck::NotSecure
        },
        takes_text,
        target: Some(f.target),
    }
}

pub(crate) struct MacFocus;

impl FocusProbe for MacFocus {
    fn check(&self) -> FocusGuard {
        if secure_input_enabled() {
            return FocusGuard {
                secure_input: true,
                ..FocusGuard::default()
            };
        }
        // Without Accessibility nothing can be read, and the poster refuses the chord and the
        // typing anyway (never a prompt): let it fail there.
        if !accessibility_trusted() {
            return FocusGuard {
                secure_input: false,
                field: FieldCheck::NotSecure,
                takes_text: None,
                target: None,
            };
        }
        check_focus()
    }

    fn unchanged(&self, before: &FocusGuard) -> bool {
        if secure_input_enabled() {
            return false;
        }
        match before.target {
            Some(t) => matches!(focused(), Ok(Some(f)) if f.target == t),
            // Untrusted: nothing to compare, and nothing can be posted.
            None => !accessibility_trusted(),
        }
    }
}
