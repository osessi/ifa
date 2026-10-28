//! Whether a paste may go into the focused element, from what the OS reads gave (pure; the macOS
//! reads live in `macos/secure.rs`). Chromium and Electron apps often give no readable focus even
//! after their accessibility tree was asked for: there, and only there, an unreadable focus may
//! take a paste, when Secure Input is off (Chromium turns it on for a password input), the app is
//! not a password manager, and the app and its focused window stand in for the focus re-check.

use crate::paste::{FieldCheck, FocusGuard, FocusTarget};

/// Chromium browsers (bundle ids): they build their tree on request too, and are the only apps
/// asked for `AXEnhancedUserInterface` when `AXManualAccessibility` is unsupported.
pub const CHROMIUM_BROWSERS: [&str; 7] = [
    "com.brave.Browser",
    "com.google.Chrome",
    "com.microsoft.edgemac",
    "company.thebrowser.Browser",
    "com.vivaldi.Vivaldi",
    "com.operasoftware.Opera",
    "org.chromium.Chromium",
];

/// Password managers (several are Electron apps): an unreadable focus there is always refused.
pub const PASSWORD_MANAGERS: [&str; 12] = [
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "com.bitwarden.desktop",
    "com.dashlane.dashlanephonefinal",
    "org.keepassxc.keepassxc",
    "com.lastpass.LastPass",
    "in.sinew.Enpass-Desktop",
    "me.proton.pass.electron",
    "com.apple.keychainaccess",
    "com.apple.Passwords",
    "com.nordsec.nordpass",
    "com.keepersecurity.passwordmanager",
];

pub fn is_chromium_browser(bundle: Option<&str>) -> bool {
    bundle.is_some_and(|b| CHROMIUM_BROWSERS.iter().any(|c| c.eq_ignore_ascii_case(b)))
}

pub fn is_password_manager(bundle: Option<&str>) -> bool {
    bundle.is_some_and(|b| PASSWORD_MANAGERS.iter().any(|p| p.eq_ignore_ascii_case(b)))
}

/// What reading the focus gave (the system-wide read, else the front app's own).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusRead {
    /// An element whose role was read.
    Element {
        /// `AXSecureTextField` (role or subrole).
        secure: bool,
        takes_text: Option<bool>,
        target: FocusTarget,
    },
    /// Nothing has the focus.
    Nothing,
    /// The focus or its role could not be read.
    Unreadable,
}

/// Everything [`decide`] needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusFacts<'a> {
    pub secure_input: bool,
    pub read: FocusRead,
    /// Bundle id of the app in front.
    pub app: Option<&'a str>,
    /// A Chromium browser or an Electron app.
    pub chromium_like: bool,
    /// The app in front and its focused window, when both are known.
    pub substitute: Option<FocusTarget>,
}

/// The guard a paste checks. A secure field is never pasted into; an unreadable focus is refused
/// (`Unknown`) except in the narrow Chromium/Electron case above.
pub fn decide(f: &FocusFacts<'_>) -> FocusGuard {
    if f.secure_input {
        return FocusGuard {
            secure_input: true,
            ..FocusGuard::default()
        };
    }
    let unknown = FocusGuard::default();
    let allowed_blind = f.chromium_like && !is_password_manager(f.app) && f.substitute.is_some();
    match f.read {
        FocusRead::Element {
            secure,
            takes_text,
            target,
        } => FocusGuard {
            secure_input: false,
            field: if secure {
                FieldCheck::Secure
            } else {
                FieldCheck::NotSecure
            },
            takes_text,
            target: Some(target),
            blind: false,
        },
        // Chromium may say « nothing » or fail before its tree is built: the window stands in.
        FocusRead::Nothing | FocusRead::Unreadable if allowed_blind => FocusGuard {
            secure_input: false,
            field: FieldCheck::NotSecure,
            takes_text: None,
            target: f.substitute,
            blind: true,
        },
        FocusRead::Nothing => FocusGuard {
            field: FieldCheck::NotSecure,
            takes_text: Some(false),
            ..unknown
        },
        FocusRead::Unreadable => unknown,
    }
}
