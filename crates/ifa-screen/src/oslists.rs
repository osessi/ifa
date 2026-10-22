//! Per-OS app and shortcut lists (data only: additions need no code change elsewhere). App ids
//! are lower case, as `ifa_platform::normalize_app_id` gives them; an entry also covers its
//! variants (`<entry>.…`). The macOS lists are the crate's existing constants.

use std::path::Path;

use ifa_platform::{normalize_app_id, TargetOs};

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
            "keeperpasswordmanager.exe",
            "roboform.exe",
            "lastpass.exe",
            // Credential prompts, UAC consent, the sign-in and the lock screens.
            "credentialuibroker.exe",
            "consent.exe",
            "logonui.exe",
            "lockapp.exe",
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
            // Authentication dialogs: polkit agents, keyring and GPG/SSH passphrase prompts,
            // the KWallet daemon. The GNOME Shell polkit dialog belongs to the shell itself.
            "polkit-gnome-authentication-agent-1",
            "org.kde.polkit-kde-authentication-agent-1",
            "polkit-kde-authentication-agent-1",
            "lxpolkit",
            "lxqt-policykit-agent",
            "polkit-mate-authentication-agent-1",
            "mate-polkit",
            "xfce-polkit",
            "gcr-prompter",
            "org.gnome.keyring.systemprompter",
            "pinentry-gnome3",
            "pinentry-gtk-2",
            "pinentry-gtk",
            "pinentry-qt",
            "pinentry-qt5",
            "pinentry-fltk",
            "ksshaskpass",
            "org.kde.ksshaskpass",
            "ssh-askpass",
            "kwalletd5",
            "kwalletd6",
            "org.kde.kwalletd5",
            "org.kde.kwalletd6",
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
        TargetOs::Linux => &[
            "org.gnome.nautilus",
            "org.kde.dolphin",
            "nemo",
            "thunar",
            "org.xfce.thunar",
            "caja",
            "pcmanfm",
            "pcmanfm-qt",
        ],
    }
}

/// Terminals, and editors with a built-in terminal: there every Ctrl key may reach a running
/// program (Ctrl+C interrupts it).
pub fn terminals(os: TargetOs) -> &'static [&'static str] {
    match os {
        TargetOs::Macos => &["com.apple.terminal", "com.googlecode.iterm2"],
        TargetOs::Windows => &[
            "windowsterminal.exe",
            "microsoft.windowsterminal_8wekyb3d8bbwe",
            "openconsole.exe",
            "conhost.exe",
            "cmd.exe",
            "powershell.exe",
            "pwsh.exe",
            "mintty.exe",
            "alacritty.exe",
            "wezterm-gui.exe",
            "tabby.exe",
            "hyper.exe",
            "putty.exe",
            "mobaxterm.exe",
            // Editors with a built-in terminal.
            "code.exe",
            "code - insiders.exe",
            "cursor.exe",
            "zed.exe",
            "idea64.exe",
            "pycharm64.exe",
            "webstorm64.exe",
            "clion64.exe",
            "goland64.exe",
            "rider64.exe",
            "phpstorm64.exe",
            "rubymine64.exe",
            "datagrip64.exe",
            "studio64.exe",
        ],
        TargetOs::Linux => &[
            "org.gnome.terminal",
            "gnome-terminal-server",
            "org.gnome.console",
            "kgx",
            "org.gnome.ptyxis",
            "org.kde.konsole",
            "konsole",
            "xterm",
            "alacritty",
            "kitty",
            "org.wezfurlong.wezterm",
            "com.gexperts.tilix",
            "xfce4-terminal",
            "org.xfce.terminal",
            "terminator",
            "foot",
            "com.mitchellh.ghostty",
            "ghostty",
            "org.tabby",
            "tabby",
            "hyper",
            "guake",
            "yakuake",
            "org.kde.yakuake",
            "mate-terminal",
            "lxterminal",
            "qterminal",
            "urxvt",
            "rxvt-unicode",
            "terminology",
            // Editors with a built-in terminal.
            "code",
            "code-oss",
            "com.visualstudio.code",
            "cursor",
            "zed",
            "dev.zed.zed",
            "jetbrains-idea",
            "jetbrains-idea-ce",
            "jetbrains-pycharm",
            "jetbrains-pycharm-ce",
            "jetbrains-webstorm",
            "jetbrains-clion",
            "jetbrains-goland",
            "jetbrains-rider",
            "jetbrains-studio",
            "com.jetbrains.intellij-idea-community",
            "com.jetbrains.intellij-idea-ultimate",
            "com.jetbrains.pycharm-community",
        ],
    }
}

/// Ifa's own app ids: its banners and grants never cover it. Its windows are masked by pid
/// (`PrivacyRules::own_pid`) wherever the window list gives one. On the running OS, the
/// running executable's id is added (a renamed or development binary).
pub fn ifa_app_ids(os: TargetOs) -> Vec<String> {
    let exe = (os == TargetOs::current())
        .then(std::env::current_exe)
        .and_then(Result::ok);
    ifa_app_ids_with(os, exe.as_deref())
}

/// [`ifa_app_ids`] with `exe` as the running executable. macOS: the bundle id only (an
/// executable name is not an app id there).
pub fn ifa_app_ids_with(os: TargetOs, exe: Option<&Path>) -> Vec<String> {
    let known: &[&str] = match os {
        TargetOs::Macos => &["app.ifa.desktop"],
        // The bundled binary is named after the product, a development build after the crate.
        TargetOs::Windows => &["ifa.exe", "ifa-desktop.exe"],
        // Desktop-file id (the bundle identifier), binary and window class names.
        TargetOs::Linux => &["app.ifa.desktop", "ifa", "ifa-desktop"],
    };
    let mut ids: Vec<String> = known.iter().map(|s| s.to_string()).collect();
    if os != TargetOs::Macos {
        let own = exe.map(|p| normalize_app_id(os, &p.to_string_lossy()));
        if let Some(own) = own.filter(|o| !o.is_empty() && !ids.contains(o)) {
            ids.push(own);
        }
    }
    ids
}
