//! Per-OS app and shortcut lists, and the rules that read them, tested on any OS.

use ifa_screen::oslists::{
    always_denied_apps, always_private_browsers, browser_chrome_shortcuts, browser_private_markers,
    file_managers, harmless_shortcuts, ifa_app_ids, ifa_app_ids_with, is_browser_chrome_shortcut,
    known_browsers,
};
use ifa_screen::{
    classify_action_on, is_known_browser_on, parse_shortcut, title_is_private_on, ActionRisk,
    AppInfo, AxNode, PrivacyRules, Rect, ScreenAction, TargetOs, ALWAYS_DENIED_BUNDLES,
    ALWAYS_PRIVATE_BROWSER_BUNDLES, HARMLESS_CMD_SHORTCUTS, KNOWN_BROWSER_BUNDLES,
};

const ALL: [TargetOs; 3] = [TargetOs::Macos, TargetOs::Windows, TargetOs::Linux];

#[test]
fn macos_lists_equal_existing_consts() {
    let m = TargetOs::Macos;
    assert_eq!(always_denied_apps(m), &ALWAYS_DENIED_BUNDLES[..]);
    assert_eq!(known_browsers(m), &KNOWN_BROWSER_BUNDLES[..]);
    assert_eq!(
        always_private_browsers(m),
        &ALWAYS_PRIVATE_BROWSER_BUNDLES[..]
    );
    assert_eq!(harmless_shortcuts(m), HARMLESS_CMD_SHORTCUTS);
    assert_eq!(browser_chrome_shortcuts(m), &["cmd+l", "cmd+t", "cmd+n"]);
    assert_eq!(file_managers(m), &["com.apple.finder"]);
    assert_eq!(ifa_app_ids(m), ["app.ifa.desktop"]);
    let markers: Vec<_> = browser_private_markers(m).iter().map(|(b, _)| *b).collect();
    assert_eq!(
        markers,
        [
            "com.brave.browser",
            "com.google.chrome",
            "org.mozilla.firefox",
            "com.microsoft.edgemac",
            "com.apple.safari"
        ]
    );
}

#[test]
fn lists_are_lower_case_and_shortcuts_parse() {
    for os in ALL {
        let ids = [
            always_denied_apps(os),
            known_browsers(os),
            always_private_browsers(os),
            file_managers(os),
        ];
        for id in ids.iter().flat_map(|l| l.iter()) {
            assert_eq!(id.to_lowercase(), *id, "{os:?}");
        }
        for p in always_private_browsers(os) {
            assert!(is_known_browser_on(os, p), "{os:?}: {p}");
        }
        for s in harmless_shortcuts(os)
            .iter()
            .chain(browser_chrome_shortcuts(os))
        {
            assert!(parse_shortcut(s).is_ok(), "{os:?}: {s}");
        }
    }
    let w = TargetOs::Windows;
    for id in [
        "1password.exe",
        "bitwarden.exe",
        "keepassxc.exe",
        "credentialuibroker.exe",
        "consent.exe",
        "logonui.exe",
    ] {
        assert!(always_denied_apps(w).contains(&id), "{id}");
    }
    for id in [
        "msedge.exe",
        "chrome.exe",
        "firefox.exe",
        "brave.exe",
        "opera.exe",
        "vivaldi.exe",
    ] {
        assert!(known_browsers(w).contains(&id), "{id}");
    }
    let l = TargetOs::Linux;
    for id in [
        "com.bitwarden.desktop",
        "org.keepassxc.keepassxc",
        "1password",
        "org.gnome.seahorse.application",
        "org.kde.kwalletmanager5",
    ] {
        assert!(always_denied_apps(l).contains(&id), "{id}");
    }
    for id in [
        "firefox",
        "org.mozilla.firefox",
        "google-chrome",
        "chromium",
        "com.brave.browser",
    ] {
        assert!(known_browsers(l).contains(&id), "{id}");
    }
    assert!(always_private_browsers(l).contains(&"torbrowser"));
    assert!(always_private_browsers(l).contains(&"org.torproject.torbrowser-launcher"));
}

#[test]
fn windows_private_browser_marker() {
    let rules = PrivacyRules::new(1);
    let private =
        |b: &str, t: &str| title_is_private_on(TargetOs::Windows, Some(b), Some(t), &rules);
    // Tor Browser runs as firefox.exe: its title names it.
    assert!(private("firefox.exe", "Accueil — Tor Browser"));
    assert!(private("firefox.exe", "Mozilla Firefox Private Browsing"));
    assert!(private("msedge.exe", "Nouvel onglet - InPrivate"));
    assert!(private("tor.exe", "Anything"));
    assert!(!private("firefox.exe", "Accueil — Mozilla Firefox"));
    // A browser window with no known title stays private; another app's does not.
    assert!(title_is_private_on(
        TargetOs::Windows,
        Some("chrome.exe"),
        None,
        &rules
    ));
    assert!(!title_is_private_on(
        TargetOs::Windows,
        Some("notepad.exe"),
        None,
        &rules
    ));
    // Linux ids follow the Linux lists.
    assert!(title_is_private_on(
        TargetOs::Linux,
        Some("torbrowser"),
        Some("x"),
        &rules
    ));
    assert!(!title_is_private_on(
        TargetOs::Linux,
        Some("firefox"),
        Some("Accueil"),
        &rules
    ));
}

fn key(keys: &str) -> ScreenAction {
    ScreenAction::Key {
        keys: keys.to_string(),
    }
}

fn field() -> AxNode {
    AxNode {
        id: 1,
        role: "AXTextField".to_string(),
        label: "Nom".to_string(),
        value: None,
        secure: false,
        frame: Rect::new(10.0, 10.0, 80.0, 24.0),
        enabled: true,
        focused: true,
        pressable: false,
        depth: 3,
        in_web_area: true,
        ancestor_labels: Vec::new(),
        ancestors_truncated: false,
        alt_labels: Vec::new(),
        web_area_url: None,
        masked: false,
    }
}

fn risk(os: TargetOs, keys: &str, focus: Option<&AxNode>, app: Option<&AppInfo>) -> ActionRisk {
    classify_action_on(os, &key(keys), None, focus, app, None).0
}

#[test]
fn super_key_shortcut_is_consequential() {
    let f = field();
    for os in [TargetOs::Windows, TargetOs::Linux] {
        for keys in ["win+r", "super+l", "cmd+c", "win+up", "cmd+tab"] {
            assert_eq!(
                risk(os, keys, Some(&f), None),
                ActionRisk::Consequential,
                "{os:?} {keys}"
            );
        }
        // Ctrl takes ⌘'s place (in a known app that is not a terminal).
        let editor = AppInfo {
            pid: 5,
            bundle_id: Some("notepad.exe".to_string()),
            name: "Bloc-notes".to_string(),
        };
        for keys in [
            "ctrl+c",
            "ctrl+f",
            "ctrl+t",
            "alt+tab",
            "ctrl+left",
            "ctrl+shift+right",
        ] {
            assert_eq!(
                risk(os, keys, Some(&f), Some(&editor)),
                ActionRisk::Navigate,
                "{os:?} {keys}"
            );
        }
        assert_eq!(risk(os, "ctrl+v", Some(&f), None), ActionRisk::Input);
        assert_eq!(risk(os, "ctrl+v", None, None), ActionRisk::Consequential);
        assert_eq!(
            risk(os, "ctrl+w", Some(&f), None),
            ActionRisk::Consequential
        );
        // Alt+Left is the browser's Back (as ⌘[ on macOS), even in a field.
        assert_eq!(risk(os, "alt+left", Some(&f), None), ActionRisk::Navigate);
        // ⇧Delete outside a field deletes without the trash.
        assert_eq!(risk(os, "shift+delete", None, None), ActionRisk::Financial);
    }
    // macOS keeps its rules: ⌘C is harmless, Ctrl+C is a shortcut of unknown effect.
    let m = TargetOs::Macos;
    assert_eq!(risk(m, "cmd+c", Some(&f), None), ActionRisk::Navigate);
    assert_eq!(risk(m, "ctrl+c", Some(&f), None), ActionRisk::Consequential);
    assert_eq!(
        risk(m, "shift+delete", None, None),
        ActionRisk::Consequential
    );
    // The file manager's Delete moves to the trash.
    let explorer = AppInfo {
        pid: 2,
        bundle_id: Some("explorer.exe".to_string()),
        name: "Explorateur".to_string(),
    };
    let (_, reason) = classify_action_on(
        TargetOs::Windows,
        &key("delete"),
        None,
        None,
        Some(&explorer),
        None,
    );
    assert_eq!(reason.code, "trash_shortcut");
}

#[test]
fn ctrl_l_is_browser_chrome_on_windows_and_linux() {
    for os in [TargetOs::Windows, TargetOs::Linux] {
        for keys in [
            "ctrl+l",
            "ctrl+t",
            "ctrl+n",
            "ctrl+shift+t",
            "Ctrl+L",
            "not a shortcut+",
        ] {
            assert!(is_browser_chrome_shortcut(os, keys), "{os:?} {keys}");
        }
        for keys in ["cmd+l", "ctrl+c", "l"] {
            assert!(!is_browser_chrome_shortcut(os, keys), "{os:?} {keys}");
        }
    }
    assert!(is_browser_chrome_shortcut(TargetOs::Macos, "cmd+shift+n"));
    assert!(!is_browser_chrome_shortcut(TargetOs::Macos, "ctrl+l"));
}

#[test]
fn ifa_own_ids_cover_every_form() {
    use std::path::Path;
    let w = ifa_app_ids_with(TargetOs::Windows, None);
    for id in ["ifa.exe", "ifa-desktop.exe"] {
        assert!(w.iter().any(|i| i == id), "{id}");
    }
    let l = ifa_app_ids_with(TargetOs::Linux, None);
    for id in ["app.ifa.desktop", "ifa", "ifa-desktop"] {
        assert!(l.iter().any(|i| i == id), "{id}");
    }
    // The running executable's id is added, normalized; a known one is not repeated.
    let w = ifa_app_ids_with(
        TargetOs::Windows,
        Some(Path::new(r"C:\Users\X\AppData\Local\Ifa Beta\Ifa-Beta.EXE")),
    );
    assert!(w.iter().any(|i| i == "ifa-beta.exe"), "{w:?}");
    let w = ifa_app_ids_with(
        TargetOs::Windows,
        Some(Path::new(r"C:\Program Files\Ifa\Ifa.exe")),
    );
    assert_eq!(w.iter().filter(|i| *i == "ifa.exe").count(), 1);
    let l = ifa_app_ids_with(
        TargetOs::Linux,
        Some(Path::new("/tmp/.mount_x/usr/bin/ifa-nightly")),
    );
    assert!(l.iter().any(|i| i == "ifa-nightly"), "{l:?}");
    // macOS: the bundle id only, whatever the executable.
    assert_eq!(
        ifa_app_ids_with(
            TargetOs::Macos,
            Some(Path::new("/Applications/Ifa.app/Contents/Resources/ifa"))
        ),
        ["app.ifa.desktop"]
    );
    for os in ALL {
        for id in ifa_app_ids(os) {
            assert_eq!(id.to_lowercase(), id, "{os:?}");
        }
    }
}

#[test]
fn system_credential_dialogs_always_denied() {
    let l = always_denied_apps(TargetOs::Linux);
    for id in [
        "polkit-gnome-authentication-agent-1",
        "org.kde.polkit-kde-authentication-agent-1",
        "polkit-kde-authentication-agent-1",
        "lxpolkit",
        "polkit-mate-authentication-agent-1",
        "gcr-prompter",
        "org.gnome.keyring.systemprompter",
        "pinentry-gnome3",
        "pinentry-qt",
        "pinentry-gtk-2",
        "ksshaskpass",
        "ssh-askpass",
        "kwalletd5",
        "kwalletd6",
    ] {
        assert!(l.contains(&id), "{id}");
    }
    let w = always_denied_apps(TargetOs::Windows);
    for id in [
        "lockapp.exe",
        "keeperpasswordmanager.exe",
        "roboform.exe",
        "lastpass.exe",
    ] {
        assert!(w.contains(&id), "{id}");
    }
    let f = file_managers(TargetOs::Linux);
    for id in ["caja", "pcmanfm", "pcmanfm-qt", "org.xfce.thunar"] {
        assert!(f.contains(&id), "{id}");
    }
}

#[test]
fn ctrl_keys_in_a_terminal_are_consequential() {
    use ifa_screen::oslists::terminals;
    let app = |id: &str| AppInfo {
        pid: 3,
        bundle_id: Some(id.to_string()),
        name: "Terminal".to_string(),
    };
    for (os, term) in [
        (TargetOs::Windows, "windowsterminal.exe"),
        (TargetOs::Windows, "pwsh.exe"),
        (TargetOs::Linux, "org.gnome.terminal"),
        (TargetOs::Linux, "org.kde.konsole"),
    ] {
        assert!(terminals(os).contains(&term), "{term}");
        let t = app(term);
        // Ctrl+C interrupts the running command, Ctrl+A/F/L are line-editing keys.
        for keys in ["ctrl+c", "ctrl+a", "ctrl+f", "ctrl+l"] {
            assert_eq!(
                risk(os, keys, None, Some(&t)),
                ActionRisk::Consequential,
                "{term} {keys}"
            );
        }
        // Switching apps stays harmless.
        assert_eq!(
            risk(os, "alt+tab", None, Some(&t)),
            ActionRisk::Navigate,
            "{term}"
        );
        // Elsewhere Ctrl+C copies.
        let editor = app("notepad.exe");
        assert_eq!(
            risk(os, "ctrl+c", None, Some(&editor)),
            ActionRisk::Navigate
        );
    }
    // macOS: ⌘C in Terminal copies, as before.
    let mac_term = app("com.apple.Terminal");
    assert_eq!(
        risk(TargetOs::Macos, "cmd+c", None, Some(&mac_term)),
        ActionRisk::Navigate
    );
}

#[test]
fn ctrl_c_in_ide_terminals_and_unknown_apps_is_consequential() {
    use ifa_screen::oslists::terminals;
    for (os, ids) in [
        (
            TargetOs::Windows,
            &[
                "code.exe",
                "cursor.exe",
                "idea64.exe",
                "pycharm64.exe",
                "zed.exe",
                "tabby.exe",
            ][..],
        ),
        (
            TargetOs::Linux,
            &[
                "code",
                "cursor",
                "jetbrains-idea",
                "dev.zed.zed",
                "com.mitchellh.ghostty",
                "guake",
                "org.kde.yakuake",
                "com.gexperts.tilix",
                "terminator",
                "org.wezfurlong.wezterm",
                "alacritty",
                "kitty",
            ][..],
        ),
    ] {
        for id in ids {
            assert!(terminals(os).contains(id), "{os:?} {id}");
            let app = AppInfo {
                pid: 3,
                bundle_id: Some(id.to_string()),
                name: "x".to_string(),
            };
            assert_eq!(
                risk(os, "ctrl+c", None, Some(&app)),
                ActionRisk::Consequential,
                "{id}"
            );
        }
        // No app, or an app without an id: Ctrl+C may interrupt a program.
        let anon = AppInfo {
            pid: 4,
            bundle_id: None,
            name: "x".to_string(),
        };
        assert_eq!(
            risk(os, "ctrl+c", None, None),
            ActionRisk::Consequential,
            "{os:?}"
        );
        assert_eq!(
            risk(os, "ctrl+c", None, Some(&anon)),
            ActionRisk::Consequential,
            "{os:?}"
        );
        // Other Ctrl shortcuts of an unknown app keep their rule.
        assert_eq!(
            risk(os, "ctrl+f", None, None),
            ActionRisk::Navigate,
            "{os:?}"
        );
    }
    // macOS unchanged: ⌘C with no app is harmless.
    assert_eq!(
        risk(TargetOs::Macos, "cmd+c", None, None),
        ActionRisk::Navigate
    );
}
