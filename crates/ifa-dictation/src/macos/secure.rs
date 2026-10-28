//! What has the keyboard focus on macOS, before a paste. Secure Input detection ported from
//! Handy `src-tauri/src/secure_input.rs` (detection only; MIT, (c) 2025 CJ Pais); the focus
//! check (`takes_text`) from Coucou `NotchBuddy/Sources/App/FlowDictation.swift` (MIT, (c) 2026
//! Louis Raillé), through spike S2. Only roles and settable flags are read, never a value. An
//! unreadable focus counts as a possible password field (`FieldCheck::Unknown`).

use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::Mutex;
use std::time::Duration;

use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFBoolean, CFHash, CFRetained, CFString, CFType};

use super::accessibility_trusted;
use crate::focus::{decide, is_chromium_browser, is_password_manager, FocusFacts, FocusRead};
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

/// The focused element of `of` (system-wide, or one app); `Ok(None)` when nothing has the
/// focus, `Err` when it cannot be read.
fn focused_of(of: &AXUIElement) -> Result<Option<Focused>, AXError> {
    let raw = match copy_attr(of, "AXFocusedUIElement") {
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

fn system_wide() -> CFRetained<AXUIElement> {
    // SAFETY: system-wide element, read only, with a short messaging timeout (global).
    let sys = unsafe { AXUIElement::new_system_wide() };
    // SAFETY: as above.
    let _ = unsafe { sys.set_messaging_timeout(AX_TIMEOUT_S) };
    sys
}

/// The app `pid`'s element, with the short messaging timeout from its first message on.
fn app_element(pid: i32) -> CFRetained<AXUIElement> {
    // SAFETY: a reference to the app `pid`.
    let app = unsafe { AXUIElement::new_application(pid) };
    // SAFETY: as above.
    let _ = unsafe { app.set_messaging_timeout(AX_TIMEOUT_S) };
    app
}

/// The focused element: system-wide, else the front app's own (Chromium answers that one more
/// reliably).
fn focused(front: Option<i32>) -> Result<Option<Focused>, AXError> {
    match focused_of(&system_wide()) {
        Err(e) => match front {
            Some(pid) => focused_of(&app_element(pid)).map_err(|_| e),
            None => Err(e),
        },
        ok => ok,
    }
}

/// What the focused element is, from its role and settable flags (never its value).
fn read_focus(front: Option<i32>) -> FocusRead {
    let f = match focused(front) {
        Ok(Some(f)) => f,
        Ok(None) => return FocusRead::Nothing,
        Err(_) => return FocusRead::Unreadable,
    };
    let (Ok(Some(role)), Ok(subrole)) = (str_attr(&f.el, "AXRole"), str_attr(&f.el, "AXSubrole"))
    else {
        return FocusRead::Unreadable;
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
    FocusRead::Element {
        secure,
        takes_text,
        target: f.target,
    }
}

/// The front app and its focused window: the focus re-check's stand-in where the focused element
/// cannot be read.
fn substitute(pid: i32) -> Option<FocusTarget> {
    let window = copy_attr(&app_element(pid), "AXFocusedWindow").ok()?;
    Some(FocusTarget {
        app: pid as u64,
        element: CFHash(Some(&window)) as u64,
    })
}

/// The app in front: pid and bundle id.
fn front_app() -> Option<(i32, Option<String>)> {
    let app = ifa_screen::default_windows().frontmost().ok()??;
    Some((app.pid, app.bundle_id))
}

/// An Electron app ships the Electron framework inside its bundle.
fn is_electron(pid: i32) -> bool {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer and its length go together.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    let Ok(n) = usize::try_from(n) else {
        return false;
    };
    let exe = PathBuf::from(String::from_utf8_lossy(&buf[..n.min(buf.len())]).into_owned());
    exe.ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .is_some_and(|app| {
            app.join("Contents/Frameworks/Electron Framework.framework")
                .exists()
        })
}

/// Apps already looked at (pid, bundle id, Chromium-like), kept small: a reused pid with another
/// bundle id is looked at again.
static ASKED: Mutex<Vec<(i32, Option<String>, bool)>> = Mutex::new(Vec::new());
const ASKED_MAX: usize = 64;

/// Whether the app is Chromium-like (never a password manager), asking it once to build its
/// accessibility tree: `AXManualAccessibility` (Electron, current Chromium; the tree then stays
/// built while the app runs), and only for a known Chromium browser that does not take it,
/// `AXEnhancedUserInterface` (never reset; it can slow window animations).
fn chromium_like(pid: i32, bundle: Option<&str>) -> bool {
    if is_password_manager(bundle) {
        return false;
    }
    let seen = |asked: &Vec<(i32, Option<String>, bool)>| {
        asked
            .iter()
            .find(|(p, b, _)| *p == pid && b.as_deref() == bundle)
            .map(|e| e.2)
    };
    if let Some(like) = seen(&ASKED.lock().unwrap_or_else(|e| e.into_inner())) {
        return like;
    }
    // Looked at without the lock: a slow app never holds up another dictation's check.
    let like = is_chromium_browser(bundle) || is_electron(pid);
    if like {
        let app = app_element(pid);
        let set = |name: &str| {
            // SAFETY: a boolean attribute on the app element.
            unsafe { app.set_attribute_value(&CFString::from_str(name), CFBoolean::new(true)) }
        };
        if set("AXManualAccessibility") != AXError::Success && is_chromium_browser(bundle) {
            let _ = set("AXEnhancedUserInterface");
        }
    }
    let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    if seen(&asked).is_none() {
        if asked.len() >= ASKED_MAX {
            asked.remove(0);
        }
        asked.push((pid, bundle.map(str::to_owned), like));
    }
    like
}

/// Chromium builds its tree a little after the request: the focus is read again this often.
const RETRIES: u32 = 3;
const RETRY_EVERY: Duration = Duration::from_millis(50);

/// The full check of the focused element.
fn check_focus() -> FocusGuard {
    let front = front_app();
    let pid = front.as_ref().map(|f| f.0);
    let bundle = front.as_ref().and_then(|f| f.1.as_deref());
    let like = pid.is_some_and(|p| chromium_like(p, bundle));
    let mut read = read_focus(pid);
    for _ in 0..if like { RETRIES } else { 0 } {
        if matches!(read, FocusRead::Element { .. }) {
            break;
        }
        std::thread::sleep(RETRY_EVERY);
        read = read_focus(pid);
    }
    decide(&FocusFacts {
        secure_input: secure_input_enabled(),
        read,
        app: bundle,
        chromium_like: like,
        substitute: if like { pid.and_then(substitute) } else { None },
    })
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
                blind: false,
            };
        }
        check_focus()
    }

    fn unchanged(&self, before: &FocusGuard) -> bool {
        if secure_input_enabled() {
            return false;
        }
        match before.target {
            Some(t) => {
                let pid = i32::try_from(t.app).ok();
                // A blind guard's target is the app and its window, never an element.
                if before.blind {
                    pid.and_then(substitute) == Some(t)
                } else {
                    matches!(focused(pid), Ok(Some(f)) if f.target == t)
                }
            }
            // Untrusted: nothing to compare, and nothing can be posted.
            None => !accessibility_trusted(),
        }
    }
}
