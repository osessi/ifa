//! Per-OS app and shortcut lists (data only: additions need no code change elsewhere). App ids
//! are lower case, as `ifa_platform::normalize_app_id` gives them; an entry also covers its
//! variants (`<entry>.…`). The macOS lists are the crate's existing constants.

use ifa_platform::TargetOs;

use crate::input::{parse_shortcut, Shortcut};
use crate::privacy::{
    ALWAYS_DENIED_BUNDLES, ALWAYS_PRIVATE_BROWSER_BUNDLES, BROWSER_PRIVATE_MARKERS,
    KNOWN_BROWSER_BUNDLES,
};
use crate::risk::HARMLESS_CMD_SHORTCUTS;

/// A browser's own private-window markers, searched as whole words in a window title.
pub type PrivateMarkers = &'static [(&'static str, &'static [&'static str])];

/// Password managers and the system's credential and consent dialogs: always denied.
pub fn always_denied_apps(os: TargetOs) -> &'static [&'static str] {
    match os {
        TargetOs::Macos => &ALWAYS_DENIED_BUNDLES,
        TargetOs::Windows => &[
            "1password.exe",
            "bitwarden.exe",
            "keepassxc.exe",
            "keepass.exe",
            "dashlane.exe",
            "enpass.exe",
            "nordpass.exe",
            "proton pass.exe",
            // Credential prompts, UAC consent and the sign-in screen.
            "credentialuibroker.exe",
            "consent.exe",
            "logonui.exe",
        ],
        TargetOs::Linux => &[
            "com.bitwarden.desktop",
            "bitwarden",
            "org.keepassxc.keepassxc",
            "keepassxc",
            "1password",
            "me.proton.pass",
            "enpass",
            "nordpass",
            "org.gnome.world.secrets",
            "org.gnome.seahorse.application",
            "org.kde.kwalletmanager5",
            "org.kde.kwalletmanager",
        ],
    }
}

/// Known browsers: their front window is private until its title proves otherwise.
pub fn known_browsers(os: TargetOs) -> &'static [&'static str] {
    match os {
        TargetOs::Macos => &KNOWN_BROWSER_BUNDLES,
        TargetOs::Windows => &[
            "msedge.exe",
            "chrome.exe",
            "chromium.exe",
            "firefox.exe",
            "brave.exe",
            "opera.exe",
            "vivaldi.exe",
            "arc.exe",
            "librewolf.exe",
            "waterfox.exe",
            "floorp.exe",
            "zen.exe",
            "tor.exe",
            "mullvadbrowser.exe",
        ],
        TargetOs::Linux => &[
            "firefox",
            "firefox-esr",
            "org.mozilla.firefox",
            "google-chrome",
            "com.google.chrome",
            "chromium",
            "chromium-browser",
            "org.chromium.chromium",
            "com.brave.browser",
            "brave-browser",
            "microsoft-edge",
            "com.microsoft.edge",
            "opera",
            "vivaldi-stable",
            "com.vivaldi.vivaldi",
            "librewolf",
            "io.gitlab.librewolf-community",
            "app.zen_browser.zen",
            "one.ablaze.floorp",
            "org.gnome.epiphany",
            "torbrowser",
            "org.torproject.torbrowser-launcher",
            "com.github.micahflee.torbrowser-launcher",
            "mullvad-browser",
            "net.mullvad.mullvadbrowser",
        ],
    }
}

/// Browsers whose every window is private, whatever the title.
pub fn always_private_browsers(os: TargetOs) -> &'static [&'static str] {
    match os {
        TargetOs::Macos => &ALWAYS_PRIVATE_BROWSER_BUNDLES,
        TargetOs::Windows => &["tor.exe", "mullvadbrowser.exe"],
        TargetOs::Linux => &[
            "torbrowser",
            "org.torproject.torbrowser-launcher",
            "com.github.micahflee.torbrowser-launcher",
            "mullvad-browser",
            "net.mullvad.mullvadbrowser",
        ],
    }
}

// Tor and Mullvad Browser run as `firefox.exe` / `firefox` from their own folder: their window
// titles end with the browser's name, which marks them private.
const FIREFOX_MARKERS: &[&str] = &[
    "private browsing",
    "navigation privée",
    "tor browser",
    "mullvad browser",
];
const CHROME_MARKERS: &[&str] = &["incognito", "navigation privée"];
const BRAVE_MARKERS: &[&str] = &["private", "privé", "navigation privée"];
const EDGE_MARKERS: &[&str] = &["inprivate"];

/// Per-browser private-window markers, in addition to the owner's rules.
pub fn browser_private_markers(os: TargetOs) -> PrivateMarkers {
    match os {
        TargetOs::Macos => &BROWSER_PRIVATE_MARKERS,
        TargetOs::Windows => &[
            ("brave.exe", BRAVE_MARKERS),
            ("chrome.exe", CHROME_MARKERS),
            ("chromium.exe", CHROME_MARKERS),
            ("firefox.exe", FIREFOX_MARKERS),
            ("msedge.exe", EDGE_MARKERS),
        ],
        TargetOs::Linux => &[
            ("com.brave.browser", BRAVE_MARKERS),
            ("brave-browser", BRAVE_MARKERS),
            ("google-chrome", CHROME_MARKERS),
            ("com.google.chrome", CHROME_MARKERS),
            ("chromium", CHROME_MARKERS),
            ("chromium-browser", CHROME_MARKERS),
            ("org.chromium.chromium", CHROME_MARKERS),
            ("firefox", FIREFOX_MARKERS),
            ("firefox-esr", FIREFOX_MARKERS),
            ("org.mozilla.firefox", FIREFOX_MARKERS),
            ("microsoft-edge", EDGE_MARKERS),
            ("com.microsoft.edge", EDGE_MARKERS),
        ],
    }
}

/// Shortcuts with no effect on content (copy, find, tabs, zoom, app switch), in the format of
/// [`parse_shortcut`]. macOS: [`HARMLESS_CMD_SHORTCUTS`].
pub fn harmless_shortcuts(os: TargetOs) -> &'static [&'static str] {
    match os {
        TargetOs::Macos => HARMLESS_CMD_SHORTCUTS,
        TargetOs::Windows | TargetOs::Linux => &[
            "ctrl+c",
            "ctrl+f",
            "ctrl+g",
            "ctrl+shift+g",
            "ctrl+t",
            "ctrl+l",
            "ctrl+a",
            "ctrl+tab",
            "ctrl+shift+tab",
            "alt+tab",
            "alt+shift+tab",
            "alt+left",
            "alt+right",
            "ctrl+plus",
            "ctrl+=",
            "ctrl+-",
            "ctrl+0",
        ],
    }
}

/// Shortcuts that act on the browser itself (address bar, new tab, new window).
pub fn browser_chrome_shortcuts(os: TargetOs) -> &'static [&'static str] {
    match os {
        TargetOs::Macos => &["cmd+l", "cmd+t", "cmd+n"],
        TargetOs::Windows | TargetOs::Linux => &["ctrl+l", "ctrl+t", "ctrl+n"],
    }
}

/// `keys` is one of the [`browser_chrome_shortcuts`], possibly with more modifiers (⌘⇧T reopens
/// a tab), or unreadable (in doubt, it acts on the browser).
pub fn is_browser_chrome_shortcut(os: TargetOs, keys: &str) -> bool {
    let Ok(s) = parse_shortcut(keys) else {
        return true;
    };
    browser_chrome_shortcuts(os).iter().any(|h| {
        parse_shortcut(h).is_ok_and(|h: Shortcut| {
            h.key == s.key && (!h.mods.cmd || s.mods.cmd) && (!h.mods.ctrl || s.mods.ctrl)
        })
    })
}

/// File managers, where Delete moves the selection to the trash.
pub fn file_managers(os: TargetOs) -> &'static [&'static str] {
    match os {
        TargetOs::Macos => &["com.apple.finder"],
        TargetOs::Windows => &["explorer.exe"],
        TargetOs::Linux => &["org.gnome.nautilus", "org.kde.dolphin", "nemo", "thunar"],
    }
}

/// Ifa's own app id: its windows are always masked and never targeted.
pub fn ifa_app_ids(os: TargetOs) -> &'static [&'static str] {
    match os {
        TargetOs::Macos | TargetOs::Linux => &["app.ifa.desktop"],
        TargetOs::Windows => &["ifa.exe"],
    }
}
