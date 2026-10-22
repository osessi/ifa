//! Notification banners: layout, one-time codes, watch list matching, fake observer.

use ifa_screen::fakes::FakeBannerWatch;
use ifa_screen::{
    banner_from_texts, banner_has_code, banners_from_window, looks_like_code, match_banner, Banner,
    BannerWatch, BannerWatchRule, ScreenError,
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
    // Empty slots stay positional: an empty title never shifts the origin line.
    assert_eq!(
        banner_from_texts(&texts(&["WhatsApp", "", "Zinsou"])),
        Some(Banner {
            app_name: "WhatsApp".into(),
            title: None,
            subtitle: None,
            body: Some("Zinsou".into()),
        })
    );
    assert_eq!(
        banner_from_texts(&texts(&["Google Chrome", " ", "evil.example", "Salut"])),
        Some(Banner {
            app_name: "Google Chrome".into(),
            title: None,
            subtitle: Some("evil.example".into()),
            body: Some("Salut".into()),
        })
    );
    assert_eq!(banner_from_texts(&texts(&["", "Awa", "Salut"])), None);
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
    assert!(!looks_like_code("Facture 482 payée"), "3 digits");
    // Separators, invisible characters and non-ASCII digits or letters.
    for s in [
        "Votre code WhatsApp : 123-456",
        "Your code is 482 913",
        "code 48·29·13",
        "code 48.29.13",
        "code : 482\u{a0}913",
        "code : 482\u{200B}913",
        "co\u{200B}de 482913",
        "c\u{00AD}ode : 482913",
        "ｃｏｄｅ ４８２９１３",
        "Votre code : ٤٨٢٩١٣",
        "Votre code : ۴۸۲۹۱۳",
        "𝐜𝐨𝐝𝐞 482913",
        "PIN : 4821",
        "Connexion : 482913",
        "Login 4829",
        "Your passcode 4829",
        "Mot de passe à usage unique : 77 31",
        "Authentification 482913",
        "2FA 482913",
    ] {
        assert!(looks_like_code(s), "{s:?}");
    }
    assert!(!looks_like_code("code 1-2-3"), "3 digits");
    // A code word anywhere and 4 digits or more in total, however they are split.
    for s in [
        "code : 1 2 3 4 5 6",
        "code 12 -- 34 -- 56",
        "Votre code est 1.2.3.4",
        "code 1 - 2 - 3 - 4",
        "code 123456789",
        "Your code: 12, then 34",
        "Le code 48 arrive, 29 aussi",
    ] {
        assert!(looks_like_code(s), "{s:?}");
    }
    assert!(looks_like_code("code 1234"));
    // The code word in other common languages: a lone year-like code is not benign then.
    for s in [
        "Tu código es 1987",
        "Seu codigo: 2024",
        "Il tuo codice è 1999",
        "Dein Code lautet 2001",
        "Twój kod to 2010",
        "Ваш код: 2015",
        "Ο κωδικός σας είναι 2020",
        "認証コード 2021",
        "验证码 2022",
        "인증 코드 2023",
    ] {
        assert!(looks_like_code(s), "{s:?}");
    }
    // No code word: any chain of 4 digits or more, any joiners and group sizes, unless it is
    // a full date, a time, a lone year or an amount.
    for s in [
        "1 2 3 4 5 6",
        "12 34 56",
        "482913",
        "4829",
        "Facture 4829 payée",
        "Facture 482 913 payée",
        "482-913",
        "12 -- 34 -- 56",
        "1.2.3.4",
        "48·29·13",
        "48•29",
        "48:29:13:00",
        "G-123456",
        "réf AB482913",
        "Appelle le 01 23 45 67 89",
        "en 2100",
        "15.10.20266",
        "€ 12 34 56",
        "4000 eurostar",
    ] {
        assert!(looks_like_code(s), "{s:?}");
    }
    for s in [
        "on se voit en 2026",
        "en 1999",
        "15.10.2026",
        "le 15/10/2026",
        "15-10-2026",
        "2026-10-15",
        "à 15:30",
        "15:30:00",
        "12,50 €",
        "1 234 567.50",
        "25 000 FCFA",
        "25 000 CFA",
        "1500 XOF",
        "$1,250",
        "£ 1 250",
        "4000 EUR",
        "1 500 euros",
        "USD 4000",
        "Réunion à 15 h, salle 12",
        "Facture 482 payée",
    ] {
        assert!(!looks_like_code(s), "{s:?}");
    }
    // The code word may be in the app name.
    assert!(banner_has_code(&banner(
        "Authenticator",
        "Koffi",
        None,
        Some("48 h, 29 min")
    )));
    // Fields split by the layout still count together.
    assert!(banner_has_code(&banner(
        "WhatsApp",
        "Awa",
        Some("Votre code"),
        Some("482\n913")
    )));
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
        w.start(Box::new(|_| {}), Box::new(|| {})),
        Err(ScreenError::PermissionMissing(_))
    ));
    assert!(!w.is_watching());
    w.set_trusted(true);
    let guard = w.start(Box::new(|_| {}), Box::new(|| {})).unwrap();
    assert!(w.is_watching());
    drop(guard);
    assert!(!w.is_watching());
    // Notification Center ends: the observer reports it once and stops observing.
    let ended = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let e = ended.clone();
    let _guard = w
        .start(
            Box::new(|_| {}),
            Box::new(move || {
                e.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
        )
        .unwrap();
    w.die();
    assert!(!w.is_watching());
    assert_eq!(ended.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn host_never_read_from_body_or_non_browser() {
    // A WhatsApp Web banner whose message mentions a host, even in a sentence, is dropped.
    let wa_web = banner(
        "Google Chrome",
        "Awa",
        Some("web.whatsapp.com"),
        Some("regarde mail.google.com stp"),
    );
    assert_eq!(match_banner(&wa_web, &rules(), &[], true), None);
    // Any other line that is a host makes the origin ambiguous: dropped.
    for (title, body) in [
        ("Awa", "mail.google.com\nregarde ce lien"),
        ("Awa", "Salut\nevil.example"),
        ("https://mail.google.com/", "Salut"),
        ("Awa", "WEB.WHATSAPP.COM"),
    ] {
        let b = banner("Google Chrome", title, Some("web.whatsapp.com"), Some(body));
        assert_eq!(
            match_banner(&b, &rules(), &[], true),
            None,
            "{title:?} {body:?}"
        );
    }
    // Anything URL- or host-like in another text makes the origin ambiguous: dropped.
    for (title, body) in [
        ("Awa", "voir https://evil.example/x"),
        ("Awa", "voir evil://x"),
        ("Awa", "voir www.evil"),
        ("Awa", "voir WWW.EVIL"),
        ("Awa", "voir x.com stp"),
        ("Awa", "voir (x.com)"),
        ("Awa", "voir x．com"),
        ("Awa", "évite mail.google.com:443/inbox"),
        ("Awa", "évite user@evil.example"),
        ("Awa", "évite koffi:secret@evil.example"),
        ("Awa", "sur localhost:8080"),
        ("Awa", "sur LOCALHOST"),
        ("Awa", "sur 10.0.0.1"),
        ("Awa", "sur 10.0.0.1:8080/x"),
        ("Awa", "sur [::1]:80"),
        ("Awa", "sur fe80::1"),
        ("Awa", "sur 2001:db8:0:0:0:0:0:1"),
        ("evil.example", "Salut"),
    ] {
        let b = banner("Google Chrome", title, Some("web.whatsapp.com"), Some(body));
        assert_eq!(
            match_banner(&b, &rules(), &[], true),
            None,
            "{title:?} {body:?}"
        );
    }
    // Plain text, times, dates and amounts are not hosts.
    let plain = banner(
        "Google Chrome",
        "Awa",
        Some("web.whatsapp.com"),
        Some("À 15:30, ok. Merci ! 12.50 le 15.10.2026"),
    );
    assert_eq!(
        match_banner(&plain, &rules(), &[], true),
        Some("whatsapp".into())
    );
    // The origin line itself is a bare host (scheme, port and trailing slash allowed).
    let port = banner(
        "Safari",
        "Koffi",
        Some("https://mail.google.com:443/"),
        None,
    );
    assert_eq!(
        match_banner(&port, &rules(), &[], true),
        Some("gmail".into())
    );
    let mut r = rules();
    r[0].hosts.push("google.com".into());
    for origin in [
        "https://evil.example@mail.google.com/",
        "evil.example@mail.google.com",
        "https://mail.google.com/inbox",
        "mail.google.com/x",
        "mail.google.com?x",
    ] {
        let b = banner("Safari", "Koffi", Some(origin), None);
        assert_eq!(match_banner(&b, &r, &[], true), None, "{origin:?}");
    }
    // The forged layout: an empty title and a host as the first body line.
    let forged = banner_from_texts(&texts(&[
        "Google Chrome",
        " ",
        "evil.example",
        "mail.google.com\nVotre facture",
    ]))
    .unwrap();
    assert_eq!(match_banner(&forged, &rules(), &[], true), None);
    // Dates and amounts are not hosts.
    let dated = banner(
        "Google Chrome",
        "Koffi",
        Some("mail.google.com"),
        Some("Le 15.10.2026\n12.50"),
    );
    assert_eq!(
        match_banner(&dated, &rules(), &[], true),
        Some("gmail".into())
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

#[test]
fn rule_name_inside_another_banner_drops_it() {
    // A second app name among the texts: the window may hold another app's notification.
    let b = banner("WhatsApp", "Awa", None, Some("Salut\nGmail\nKoffi"));
    assert_eq!(match_banner(&b, &rules(), &[], false), None);
    let b = banner("WhatsApp", "gmail", None, Some("Salut"));
    assert_eq!(match_banner(&b, &rules(), &[], false), None);
}

#[test]
fn window_split_per_notification() {
    // One group per notification, each attributed on its own; loose texts are dropped.
    let groups = vec![
        texts(&["WhatsApp", "Awa", "Salut"]),
        texts(&["Messages", "Koffi", "Votre code : 482913"]),
    ];
    assert_eq!(
        banners_from_window(&texts(&["Centre de notifications"]), &groups),
        vec![
            banner("WhatsApp", "Awa", None, Some("Salut")),
            banner("Messages", "Koffi", None, Some("Votre code : 482913")),
        ]
    );
    // No group: the whole window is one banner, when it can be one.
    assert_eq!(
        banners_from_window(&texts(&["WhatsApp", "Awa", "Salut"]), &[]),
        vec![banner("WhatsApp", "Awa", None, Some("Salut"))]
    );
    // Several notifications merged in one window with no group: unattributable, dropped.
    let merged = texts(&[
        "WhatsApp",
        "Awa",
        "Salut",
        "Messages",
        "Koffi",
        "Votre code",
        "482913",
    ]);
    assert!(banners_from_window(&merged, &[]).is_empty());
    let big_group = vec![merged];
    assert!(banners_from_window(&[], &big_group).is_empty());
}
