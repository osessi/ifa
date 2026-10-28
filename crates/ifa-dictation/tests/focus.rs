//! The paste decision over what the focus reads gave (no OS call).
use ifa_dictation::focus::{decide, is_chromium_browser, FocusFacts, FocusRead};
use ifa_dictation::paste::{FieldCheck, FocusTarget};

const WINDOW: FocusTarget = FocusTarget {
    app: 42,
    element: 7,
};
const FIELD: FocusTarget = FocusTarget {
    app: 42,
    element: 9,
};

fn facts(read: FocusRead, app: &str, chromium_like: bool) -> FocusFacts<'_> {
    FocusFacts {
        secure_input: false,
        read,
        app: Some(app),
        chromium_like,
        substitute: Some(WINDOW),
    }
}

#[test]
fn a_secure_field_is_never_pasted_into() {
    let read = FocusRead::Element {
        secure: true,
        takes_text: Some(true),
        target: FIELD,
    };
    for like in [false, true] {
        assert_eq!(
            decide(&facts(read, "com.brave.Browser", like)).field,
            FieldCheck::Secure
        );
    }
}

#[test]
fn secure_input_wins_over_everything() {
    let mut f = facts(FocusRead::Unreadable, "com.brave.Browser", true);
    f.secure_input = true;
    assert!(decide(&f).secure_input);
}

#[test]
fn a_readable_field_keeps_its_own_target() {
    let read = FocusRead::Element {
        secure: false,
        takes_text: Some(true),
        target: FIELD,
    };
    let g = decide(&facts(read, "com.apple.TextEdit", false));
    assert_eq!(
        (g.field, g.takes_text, g.target),
        (FieldCheck::NotSecure, Some(true), Some(FIELD))
    );
    assert!(!g.blind);
}

#[test]
fn unreadable_focus_in_chromium_uses_its_window() {
    for read in [FocusRead::Unreadable, FocusRead::Nothing] {
        let g = decide(&facts(read, "com.brave.Browser", true));
        assert_eq!(g.field, FieldCheck::NotSecure);
        assert_eq!(g.takes_text, None);
        assert!(g.blind, "only ⌘V may run");
        assert_eq!(g.target, Some(WINDOW));
    }
}

#[test]
fn unreadable_focus_is_refused_everywhere_else() {
    // Not Chromium or Electron.
    let g = decide(&facts(FocusRead::Unreadable, "com.apple.TextEdit", false));
    assert_eq!(g.field, FieldCheck::Unknown);
    // A password manager, even an Electron one.
    let g = decide(&facts(
        FocusRead::Unreadable,
        "com.1password.1password",
        true,
    ));
    assert_eq!(g.field, FieldCheck::Unknown);
    // No window to stand in for the focus re-check.
    let mut f = facts(FocusRead::Unreadable, "com.brave.Browser", true);
    f.substitute = None;
    assert_eq!(decide(&f).field, FieldCheck::Unknown);
    // Nothing focused outside Chromium: nowhere to paste.
    let g = decide(&facts(FocusRead::Nothing, "com.apple.TextEdit", false));
    assert_eq!(g.takes_text, Some(false));
}

#[test]
fn chromium_browsers_are_known_by_bundle_id() {
    assert!(is_chromium_browser(Some("com.brave.Browser")));
    assert!(is_chromium_browser(Some("COM.GOOGLE.CHROME")));
    assert!(!is_chromium_browser(Some("com.apple.Safari")));
    assert!(!is_chromium_browser(None));
}
