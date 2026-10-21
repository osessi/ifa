//! Notification banners: layout, one-time codes, watch list matching, fake observer.

use ifa_screen::fakes::FakeBannerWatch;
use ifa_screen::{
    banner_from_texts, banner_has_code, looks_like_code, match_banner, Banner, BannerWatch,
    BannerWatchRule, ScreenError,
};

fn texts(t: &[&str]) -> Vec<String> {
    t.iter().map(|s| s.to_string()).collect()
}

fn rules() -> Vec<BannerWatchRule> {
    vec![
        BannerWatchRule {
            source: "gmail".into(),
            names: vec!["Gmail".into()],
            hosts: vec!["mail.google.com".into()],
        },
        BannerWatchRule {
            source: "whatsapp".into(),
            names: vec!["WhatsApp".into()],
            hosts: vec!["web.whatsapp.com".into()],
        },
    ]
}

fn banner(app: &str, title: &str, subtitle: Option<&str>, body: Option<&str>) -> Banner {
    Banner {
        app_name: app.into(),
        title: Some(title.into()),
        subtitle: subtitle.map(Into::into),
        body: body.map(Into::into),
    }
}

#[test]
fn banner_texts_parsed() {
    assert_eq!(
        banner_from_texts(&texts(&["WhatsApp", " Awa ", "J'arrive à 15 h"])),
        Some(banner("WhatsApp", "Awa", None, Some("J'arrive à 15 h")))
    );
    assert_eq!(
        banner_from_texts(&texts(&[
            "Google Chrome",
            "Koffi",
            "mail.google.com",
            "Réunion demain",
            "à 10 h"
        ])),
        Some(banner(
            "Google Chrome",
            "Koffi",
            Some("mail.google.com"),
            Some("Réunion demain\nà 10 h")
        ))
    );
    assert_eq!(
        banner_from_texts(&texts(&["WhatsApp", "", "Zinsou"])),
        Some(banner("WhatsApp", "Zinsou", None, None))
    );
    assert_eq!(banner_from_texts(&texts(&["WhatsApp", "  "])), None);
    assert_eq!(banner_from_texts(&[]), None);
}

#[test]
fn code_banners_dropped() {
    assert!(looks_like_code("Votre code : 482913"));
    assert!(looks_like_code("G-123456 est votre code"));
    assert!(looks_like_code("Your verification number is 4829"));
    assert!(looks_like_code("OTP 12345678"));
    assert!(looks_like_code("Mot de passe à usage unique : 7731"));
    assert!(!looks_like_code("Réunion à 15 h, salle 12"));
    assert!(!looks_like_code("Le code de la route"), "no digits");
    assert!(!looks_like_code("code 123"), "3 digits");
    assert!(!looks_like_code("code 123456789"), "9 digits");
    assert!(!looks_like_code("Facture 482913 payée"), "no code word");
    // Title and body together.
    assert!(banner_has_code(&banner(
        "Google Chrome",
        "Code de vérification",
        Some("mail.google.com"),
        Some("482913")
    )));
    assert!(!banner_has_code(&banner(
        "WhatsApp",
        "Awa",
        None,
        Some("J'arrive")
    )));
}

#[test]
fn denied_app_banner_never_matches() {
    let b = banner("WhatsApp", "Awa", None, Some("Salut"));
    assert_eq!(
        match_banner(&b, &rules(), &[], false),
        Some("whatsapp".into())
    );
    assert_eq!(
        match_banner(&b, &rules(), &["whatsapp".into()], false),
        None
    );
    // A denied browser never yields a host match either.
    let g = banner(
        "Google Chrome",
        "Koffi",
        Some("mail.google.com"),
        Some("Bonjour"),
    );
    assert_eq!(
        match_banner(&g, &rules(), &["Google Chrome".into()], true),
        None
    );
    // Ifa's own banners never match, even under a rule name.
    let mut r = rules();
    r[0].names.push("Ifa".into());
    assert_eq!(
        match_banner(&banner("Ifa", "Rappel", None, None), &r, &[], false),
        None
    );
}

#[test]
fn browser_banner_matched_by_host() {
    let g = banner(
        "Google Chrome",
        "Koffi",
        Some("mail.google.com"),
        Some("Bonjour"),
    );
    assert_eq!(match_banner(&g, &rules(), &[], true), Some("gmail".into()));
    let https = banner("Safari", "Koffi", Some("https://mail.google.com/"), None);
    assert_eq!(
        match_banner(&https, &rules(), &[], true),
        Some("gmail".into())
    );
    let other = banner(
        "Google Chrome",
        "Koffi",
        Some("mail.google.com.example.com"),
        None,
    );
    assert_eq!(match_banner(&other, &rules(), &[], true), None);
}

#[test]
fn unknown_app_ignored() {
    let b = banner("Messages", "Awa", None, Some("WhatsApp ce soir ?"));
    assert_eq!(match_banner(&b, &rules(), &[], false), None);
    assert_eq!(
        match_banner(&banner("WhatsApp", "Awa", None, None), &[], &[], false),
        None
    );
}

#[test]
fn fake_watch_untrusted_creates_nothing() {
    let w = FakeBannerWatch::untrusted();
    assert!(matches!(
        w.start(Box::new(|_| {})),
        Err(ScreenError::PermissionMissing(_))
    ));
    assert!(!w.is_watching());
    let w = FakeBannerWatch::new();
    let guard = w.start(Box::new(|_| {})).unwrap();
    assert!(w.is_watching());
    drop(guard);
    assert!(!w.is_watching());
}

#[test]
fn host_never_read_from_body_or_non_browser() {
    // A WhatsApp Web banner whose message mentions Gmail stays WhatsApp.
    let wa_web = banner(
        "Google Chrome",
        "Awa",
        Some("web.whatsapp.com"),
        Some("mail.google.com\nregarde ce lien"),
    );
    assert_eq!(
        match_banner(&wa_web, &rules(), &[], true),
        Some("whatsapp".into())
    );
    // A host only in the body is never an origin.
    let body_only = banner("Safari", "Koffi", None, Some("mail.google.com\nBonjour"));
    assert_eq!(match_banner(&body_only, &rules(), &[], true), None);
    // A non-browser app cannot claim a site by its subtitle.
    let forged = banner("Notes", "Koffi", Some("mail.google.com"), Some("Bonjour"));
    assert_eq!(match_banner(&forged, &rules(), &[], false), None);
    // A browser is never matched by a rule name.
    let mut r = rules();
    r[0].names.push("Google Chrome".into());
    let no_origin = banner("Google Chrome", "Koffi", None, Some("Bonjour"));
    assert_eq!(match_banner(&no_origin, &r, &[], true), None);
}

#[test]
fn browser_banner_without_origin_dropped() {
    let b = banner(
        "Google Chrome",
        "Koffi",
        Some("Nouveau message"),
        Some("Bonjour"),
    );
    assert_eq!(match_banner(&b, &rules(), &[], true), None);
}

#[test]
fn first_rule_wins_when_several_match() {
    // The brain sends the rules strictest first (refuse > local > online).
    let r = vec![
        BannerWatchRule {
            source: "whatsapp".into(),
            names: vec![],
            hosts: vec!["google.com".into()],
        },
        BannerWatchRule {
            source: "gmail".into(),
            names: vec![],
            hosts: vec!["mail.google.com".into()],
        },
    ];
    let g = banner("Google Chrome", "Koffi", Some("mail.google.com"), None);
    assert_eq!(match_banner(&g, &r, &[], true), Some("whatsapp".into()));
}
