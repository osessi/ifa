//! Windows apps are named by their executable. The common password managers, browsers and every
//! catalog sensitive app carry their macOS bundle id, so the same privacy rules apply to them;
//! any other app keeps its lower-case executable name (and sensitive rules then match it by
//! name, see `PrivacyRules::app_access`). Pure logic, tested by `tests/exe.rs`.

use crate::privacy::WebUrl;

/// Lower-case executable name → macOS bundle id.
const KNOWN_EXES: [(&str, &str); 22] = [
    // Password managers (always denied).
    ("1password.exe", "com.1password.1password"),
    ("bitwarden.exe", "com.bitwarden.desktop"),
    ("keepassxc.exe", "org.keepassxc.keepassxc"),
    ("dashlane.exe", "com.dashlane"),
    ("proton pass.exe", "me.proton.pass"),
    ("enpass.exe", "in.sinew.enpass-desktop"),
    ("nordpass.exe", "com.nordsec.nordpass"),
    ("lastpass.exe", "com.lastpass.lastpass"),
    // Browsers (private-window markers, page checks).
    ("chrome.exe", "com.google.chrome"),
    ("msedge.exe", "com.microsoft.edgemac"),
    ("firefox.exe", "org.mozilla.firefox"),
    ("brave.exe", "com.brave.browser"),
    ("opera.exe", "com.operasoftware.opera"),
    ("vivaldi.exe", "com.vivaldi.vivaldi"),
    // Catalog sensitive apps: WhatsApp, mail (`mail` source), text messages (`messages`).
    ("whatsapp.exe", "net.whatsapp.WhatsApp"),
    ("whatsapp.root.exe", "net.whatsapp.WhatsApp"),
    ("whatsappdesktop.exe", "net.whatsapp.WhatsApp"),
    ("olk.exe", "com.apple.mail"),
    ("hxoutlook.exe", "com.apple.mail"),
    ("outlook.exe", "com.apple.mail"),
    ("thunderbird.exe", "com.apple.mail"),
    ("phoneexperiencehost.exe", "com.apple.MobileSMS"),
];

/// Apps positively known to show no web content (everything else may: Electron apps, web
/// views, unlisted browsers).
const NO_WEB_EXES: [&str; 12] = [
    "explorer.exe",
    "notepad.exe",
    "calc.exe",
    "calculatorapp.exe",
    "mspaint.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "windowsterminal.exe",
    "taskmgr.exe",
    "snippingtool.exe",
    "photos.exe",
];

/// The bundle id the privacy rules know for `exe`, else its lower-case name.
pub fn bundle_for_exe(exe: &str) -> String {
    let lower = exe.to_lowercase();
    KNOWN_EXES
        .iter()
        .find(|(k, _)| *k == lower)
        .map_or(lower.clone(), |(_, b)| (*b).to_string())
}

/// What is known of the page of `exe`'s front window: Ifa reads no address on Windows, so an
/// app's page is unknown (`Unreadable`: refused when sites are denied, local-only when local
/// sites are configured) unless the app is known to show no web content.
pub fn exe_web_url(exe: Option<&str>) -> WebUrl {
    match exe.map(str::to_lowercase) {
        Some(e) if NO_WEB_EXES.contains(&e.as_str()) => WebUrl::NoWebArea,
        _ => WebUrl::Unreadable,
    }
}
