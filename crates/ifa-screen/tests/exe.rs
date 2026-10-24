//! Windows apps named by their executable: the bundle ids the privacy rules know, and the web
//! content an app may show (fail closed). Pure logic, runs everywhere.

use std::sync::Arc;

use ifa_screen::fakes::{model_capture, FakeCapture, FakeWindows};
use ifa_screen::{
    bundle_for_exe, exe_web_url, AppAccess, AppInfo, PrivacyReason, PrivacyRules, RawFrame, Rect,
    ScreenError, SensitiveAccess, SensitiveRule, WebUrl, WindowInfo,
};

const SCREEN: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: 800.0,
    h: 600.0,
};

fn exe_app(pid: i32, exe: &str) -> AppInfo {
    AppInfo {
        pid,
        bundle_id: Some(bundle_for_exe(exe)),
        name: exe.trim_end_matches(".exe").into(),
    }
}

fn whatsapp_rule(access: SensitiveAccess) -> SensitiveRule {
    SensitiveRule {
        source: "whatsapp".into(),
        bundles: vec!["net.whatsapp.WhatsApp".into(), "desktop.WhatsApp".into()],
        hosts: vec!["web.whatsapp.com".into()],
        names: vec!["WhatsApp".into()],
        access,
    }
}

#[test]
fn unknown_apps_may_show_web_content() {
    // Electron apps, unlisted browsers, web views: unknown page, never « no web area ».
    for exe in [
        Some("Slack.exe"),
        Some("Code.exe"),
        Some("arc.exe"),
        Some("WhatsApp.exe"),
        None,
    ] {
        assert_eq!(exe_web_url(exe), WebUrl::Unreadable, "{exe:?}");
    }
    // Only apps positively known to have no web content.
    for exe in ["notepad.exe", "EXPLORER.EXE", "calc.exe", "cmd.exe"] {
        assert_eq!(exe_web_url(Some(exe)), WebUrl::NoWebArea, "{exe}");
    }
}

#[test]
fn catalog_sensitive_apps_map_to_their_bundle() {
    for (exe, bundle) in [
        ("WhatsApp.exe", "net.whatsapp.WhatsApp"),
        ("WhatsApp.Root.exe", "net.whatsapp.WhatsApp"),
        ("olk.exe", "com.apple.mail"),
        ("HxOutlook.exe", "com.apple.mail"),
        ("PhoneExperienceHost.exe", "com.apple.MobileSMS"),
        ("1Password.exe", "com.1password.1password"),
        ("chrome.exe", "com.google.chrome"),
    ] {
        assert_eq!(bundle_for_exe(exe), bundle, "{exe}");
    }
    assert_eq!(bundle_for_exe("Some App.EXE"), "some app.exe");
}

#[test]
fn sensitive_rules_match_the_executable_name() {
    let mut rules = PrivacyRules::new(900);
    rules.sensitive = vec![whatsapp_rule(SensitiveAccess::Refuse)];
    // An unlisted build of the app, named by its executable.
    let beta = AppInfo {
        pid: 1,
        bundle_id: Some("whatsapp.exe".into()),
        name: "WhatsApp".into(),
    };
    assert_eq!(rules.app_access(&beta), AppAccess::Denied);
    rules.sensitive = vec![whatsapp_rule(SensitiveAccess::Local)];
    assert_eq!(rules.app_access(&beta), AppAccess::LocalOnly);
    // A macOS bundle id is never matched by name.
    let mac = AppInfo {
        pid: 2,
        bundle_id: Some("org.exemple.whatsapp-notes".into()),
        name: "WhatsApp".into(),
    };
    assert_eq!(rules.app_access(&mac), AppAccess::Allowed);
}

fn shot(front: &AppInfo, rules: &PrivacyRules) -> ifa_screen::Result<ifa_screen::ZoneShot> {
    let windows = FakeWindows::new(
        vec![WindowInfo {
            id: 1,
            owner: front.clone(),
            bounds: SCREEN,
            layer: 0,
            title: Some("Sans titre".into()),
            on_screen: true,
        }],
        Some(front.clone()),
        exe_web_url(Some(&format!("{}.exe", front.name))),
    );
    let frame = RawFrame::new(800, 600, vec![255; 800 * 600 * 4], SCREEN, 1.0).unwrap();
    model_capture(Arc::new(FakeCapture::new(frame))).capture_zone(&windows, rules, 1)
}

#[test]
fn unreadable_page_follows_the_strictest_policy() {
    let electron = exe_app(10, "Slack.exe");
    // A local web source configured: an app whose page is unknown is local-only.
    let mut rules = PrivacyRules::new(900);
    rules.sensitive = vec![whatsapp_rule(SensitiveAccess::Local)];
    assert!(shot(&electron, &rules).unwrap().local_only);
    // A refused site configured: an unknown page is refused, nothing captured.
    rules.sensitive = vec![whatsapp_rule(SensitiveAccess::Refuse)];
    assert_eq!(
        shot(&electron, &rules).map(|_| ()),
        Err(ScreenError::PrivacyRefused(PrivacyReason::UnknownSite))
    );
    // A known native app with no web content stays as it is.
    let notepad = exe_app(11, "notepad.exe");
    assert!(!shot(&notepad, &rules).unwrap().local_only);
}
