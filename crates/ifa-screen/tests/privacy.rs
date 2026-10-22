//! Filtres de confidentialité : logique pure, sans OS.

use std::time::{Duration, Instant};

use std::cell::Cell;

use ifa_screen::{
    find_web_areas, host_matches, is_known_browser_on, privacy_verdict, AppAccess, AppInfo,
    AxElement, AxUnreadable, NoWebAreaKey, PrivacyReason, PrivacyRules, PrivacyVerdict, Rect,
    SensitiveAccess, SensitiveRule, TargetOs, WalkBudget, WebTreeRequests, WebUrl,
    WindowFingerprint, WindowInfo, DEFAULT_PRIVATE_TITLE_MARKERS, TABLE_FILTER_WALK_MAX,
};

#[cfg(target_os = "macos")] // for the macOS-id tests only
use ifa_screen::ALWAYS_DENIED_BUNDLES;

/// Verdict avec une URL lue (`Some`) ou aucune zone web (`None`).
fn verdict(
    windows: &[WindowInfo],
    front: Option<&AppInfo>,
    url: Option<&str>,
    rules: &PrivacyRules,
    region: Rect,
) -> PrivacyVerdict {
    let web = match url {
        Some(u) => WebUrl::Url(u.to_string()),
        None => WebUrl::NoWebArea,
    };
    privacy_verdict(windows, front, &web, rules, region)
}

const OWN_PID: i32 = 900;
const SCREEN: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: 1440.0,
    h: 900.0,
};

fn app(pid: i32, bundle: Option<&str>, name: &str) -> AppInfo {
    AppInfo {
        pid,
        bundle_id: bundle.map(str::to_string),
        name: name.into(),
    }
}

fn window(id: u32, owner: &AppInfo, bounds: Rect, title: Option<&str>) -> WindowInfo {
    WindowInfo {
        id,
        owner: owner.clone(),
        bounds,
        layer: 0,
        title: title.map(str::to_string),
        on_screen: true,
    }
}

fn editor() -> AppInfo {
    app(100, Some("org.exemple.editeur"), "Éditeur")
}

fn browser() -> AppInfo {
    app(200, Some("com.apple.Safari"), "Safari")
}

fn rules() -> PrivacyRules {
    PrivacyRules::new(OWN_PID)
}

fn allow(mask: Vec<Rect>, exclude_pids: Vec<i32>) -> PrivacyVerdict {
    PrivacyVerdict::Allow {
        mask,
        exclude_pids,
        source: None,
        local_only: false,
    }
}

/// Fenêtres d'un éditeur au premier plan, seul à l'écran.
fn editor_front() -> Vec<WindowInfo> {
    vec![window(
        1,
        &editor(),
        Rect::new(0.0, 0.0, 800.0, 600.0),
        Some("notes.txt"),
    )]
}

fn browser_front(title: Option<&str>) -> Vec<WindowInfo> {
    vec![window(
        2,
        &browser(),
        Rect::new(0.0, 0.0, 1200.0, 800.0),
        title,
    )]
}

#[test]
fn frontmost_denied_app_refused() {
    let bank = app(300, Some("org.exemple.banque"), "Banque");
    let mut r = rules();
    r.denied_bundles.push("org.exemple.banque".into());
    let wins = vec![window(3, &bank, Rect::new(0.0, 0.0, 500.0, 500.0), None)];
    assert_eq!(
        verdict(&wins, Some(&bank), None, &r, SCREEN),
        PrivacyVerdict::Refuse(PrivacyReason::DeniedApp)
    );
    // Casse ignorée côté règle comme côté application.
    let mut r = rules();
    r.denied_bundles.push("ORG.Exemple.Banque".into());
    assert_eq!(
        verdict(&wins, Some(&bank), None, &r, SCREEN),
        PrivacyVerdict::Refuse(PrivacyReason::DeniedApp)
    );
    assert_eq!(r.app_access(&bank), AppAccess::Denied);
    assert_eq!(r.app_access(&editor()), AppAccess::Allowed);
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn always_denied_password_manager_refused_even_if_not_listed() {
    let r = rules();
    assert!(r.denied_bundles.is_empty());
    for (i, bundle) in ALWAYS_DENIED_BUNDLES.iter().enumerate() {
        // Identifiants réels en casse mixte (com.apple.Passwords…).
        for id in [bundle.to_string(), bundle.to_uppercase()] {
            let pm = app(400 + i as i32, Some(&id), "Coffre");
            let wins = vec![window(4, &pm, Rect::new(0.0, 0.0, 400.0, 300.0), None)];
            assert_eq!(
                verdict(&wins, Some(&pm), None, &r, SCREEN),
                PrivacyVerdict::Refuse(PrivacyReason::DeniedApp),
                "{id}"
            );
        }
    }
    // Processus auxiliaire d'un gestionnaire (identifiant prolongé) : interdit aussi.
    let helper = app(450, Some("com.1password.1password.helper"), "Aide");
    assert_eq!(r.app_access(&helper), AppAccess::Denied);
    // Mais pas un identifiant qui ne fait que commencer pareil.
    let other = app(451, Some("com.1password.1passwordx"), "Autre");
    assert_eq!(r.app_access(&other), AppAccess::Allowed);
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn third_party_password_managers_always_denied() {
    let r = rules();
    for id in [
        "org.keepassxc.keepassxc",
        "com.dashlane.Dashlane",
        "com.dashlane.dashlanephonefinal",
        "me.proton.pass.electron",
        "in.sinew.Enpass-Desktop",
        "in.sinew.Enpass-Desktop.App",
        "com.nordsec.nordpass",
        "com.nordsec.nordpass.helper",
    ] {
        let pm = app(460, Some(id), "Vault");
        assert_eq!(r.app_access(&pm), AppAccess::Denied, "{id}");
    }
}

#[test]
fn background_denied_window_masked() {
    let pm = app(500, Some("com.bitwarden.desktop"), "Bitwarden");
    let mut wins = editor_front();
    // À cheval sur le bord droit de la région.
    wins.push(window(5, &pm, Rect::new(1300.0, 100.0, 400.0, 300.0), None));
    // Entièrement hors de la région : rien à masquer, pid tout de même exclu.
    wins.push(window(6, &pm, Rect::new(2000.0, 0.0, 100.0, 100.0), None));
    assert_eq!(
        verdict(&wins, Some(&editor()), None, &rules(), SCREEN),
        allow(
            vec![Rect::new(1300.0, 100.0, 140.0, 300.0)],
            vec![500, OWN_PID]
        )
    );
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn denied_app_unidentified_windows_masked() {
    // Une fenêtre du gestionnaire est identifiée ; une autre du même pid ne
    // l'est pas (identifiant inconnu) : masquée quand même.
    let pm = app(510, Some("com.lastpass.LastPass"), "LastPass");
    let anonymous = app(510, None, "");
    let mut wins = editor_front();
    wins.push(window(7, &pm, Rect::new(900.0, 0.0, 100.0, 100.0), None));
    wins.push(window(
        8,
        &anonymous,
        Rect::new(900.0, 500.0, 100.0, 100.0),
        None,
    ));
    let mut popup = window(9, &anonymous, Rect::new(10.0, 10.0, 50.0, 20.0), None);
    popup.layer = 101; // menu, bulle : tous les niveaux comptent
    wins.insert(0, popup);
    assert_eq!(
        verdict(&wins, Some(&editor()), None, &rules(), SCREEN),
        allow(
            vec![
                Rect::new(10.0, 10.0, 50.0, 20.0),
                Rect::new(900.0, 0.0, 100.0, 100.0),
                Rect::new(900.0, 500.0, 100.0, 100.0),
            ],
            vec![510, OWN_PID]
        )
    );
    // Application active sans identifiant mais du pid interdit : refusée.
    assert_eq!(
        verdict(&wins, Some(&anonymous), None, &rules(), SCREEN),
        PrivacyVerdict::Refuse(PrivacyReason::DeniedApp)
    );
}

#[test]
fn ifa_own_windows_always_masked() {
    let ifa = app(OWN_PID, Some("org.ifa.desktop"), "Ifa");
    let mut wins = editor_front();
    let mut orb = window(10, &ifa, Rect::new(1380.0, 840.0, 48.0, 48.0), None);
    orb.layer = 25;
    wins.insert(0, orb);
    wins.push(window(
        11,
        &ifa,
        Rect::new(1000.0, 600.0, 300.0, 120.0),
        Some("Ifa"),
    ));
    assert_eq!(
        verdict(&wins, Some(&editor()), None, &rules(), SCREEN),
        allow(
            vec![
                Rect::new(1380.0, 840.0, 48.0, 48.0),
                Rect::new(1000.0, 600.0, 300.0, 120.0),
            ],
            vec![OWN_PID]
        )
    );
    // Sans fenêtre d'Ifa à l'écran : le pid propre reste exclu de la capture.
    assert_eq!(
        verdict(&editor_front(), Some(&editor()), None, &rules(), SCREEN),
        allow(vec![], vec![OWN_PID])
    );
}

#[test]
fn denied_host_by_url_and_subdomain() {
    let mut r = rules();
    r.denied_hosts.push("example-bank.com".into());
    let wins = browser_front(Some("Compte"));
    let check = |url: &str| verdict(&wins, Some(&browser()), Some(url), &r, SCREEN);
    for url in [
        "https://compte.example-bank.com/x",
        "https://example-bank.com",
        "HTTPS://Example-Bank.COM:443/login?x=1",
        "https://user:pw@example-bank.com./",
        "https://a.b.example-bank.com#frag",
    ] {
        assert_eq!(
            check(url),
            PrivacyVerdict::Refuse(PrivacyReason::DeniedSite),
            "{url}"
        );
    }
    for url in [
        "https://notexample-bank.com/",
        "https://example-bank.com.evil.org/",
        "https://exemple.org/?next=example-bank.com",
        "about:blank",
    ] {
        assert_eq!(check(url), allow(vec![], vec![OWN_PID]), "{url}");
    }
}

#[test]
fn host_matches_rules() {
    assert!(host_matches("example-bank.com", "example-bank.com"));
    assert!(host_matches("compte.example-bank.com", "example-bank.com"));
    assert!(host_matches(
        "Compte.Example-Bank.com:8443",
        "EXAMPLE-BANK.COM"
    ));
    assert!(host_matches("example-bank.com.", "example-bank.com"));
    // A trailing ideographic or full-width dot is a trailing dot after UTS-46.
    assert!(host_matches("example-bank.com\u{3002}", "example-bank.com"));
    assert!(host_matches(
        "www.example-bank.com\u{FF0E}",
        "example-bank.com"
    ));
    assert!(host_matches("example-bank.com", "example-bank.com\u{FF61}"));
    assert!(host_matches(
        "compte.example-bank.com",
        "*.example-bank.com"
    ));
    assert!(host_matches("compte.example-bank.com", ".example-bank.com"));
    // IDN : comparé en minuscules.
    assert!(host_matches("www.BANQUE-É.fr", "banque-é.fr"));
    assert!(!host_matches("notexample-bank.com", "example-bank.com"));
    assert!(!host_matches("example-bank.co", "example-bank.com"));
    // Règle ou hôte vide : jamais de correspondance.
    assert!(!host_matches("example-bank.com", ""));
    assert!(!host_matches("", ""));
    assert!(!host_matches("", "example-bank.com"));
}

#[test]
fn denied_host_in_title() {
    let mut r = rules();
    r.denied_hosts.push("example-bank.com".into());
    for title in [
        "Ma banque — example-bank.com",
        "compte.EXAMPLE-BANK.com : relevé",
        "(example-bank.com)",
    ] {
        let wins = browser_front(Some(title));
        assert_eq!(
            verdict(&wins, Some(&browser()), None, &r, SCREEN),
            PrivacyVerdict::Refuse(PrivacyReason::DeniedSite),
            "{title}"
        );
    }
    let wins = browser_front(Some("Article sur notexample-bank.com"));
    let url = Some("https://journal.exemple.org/article");
    assert_eq!(
        verdict(&wins, Some(&browser()), url, &r, SCREEN),
        allow(vec![], vec![OWN_PID])
    );
    // Hors navigateur aussi : le titre de la fenêtre active compte.
    let wins = vec![window(
        12,
        &editor(),
        Rect::new(0.0, 0.0, 800.0, 600.0),
        Some("relevé example-bank.com.pdf"),
    )];
    assert_eq!(
        verdict(&wins, Some(&editor()), None, &r, SCREEN),
        PrivacyVerdict::Refuse(PrivacyReason::DeniedSite)
    );
}

#[test]
fn private_window_refused() {
    assert_eq!(
        DEFAULT_PRIVATE_TITLE_MARKERS,
        [
            "navigation privée",
            "private browsing",
            "incognito",
            "inprivate"
        ]
    );
    for title in [
        "Navigation privée",
        "Accueil — Navigation privée",
        "NAVIGATION PRIVEE",
        // Forme décomposée (e + accent combinant).
        "navigation prive\u{301}e",
        "Nouvel onglet - Google Chrome (Incognito)",
        "Page — Mozilla Firefox Private Browsing",
        "Nouvel onglet - [InPrivate] - Microsoft Edge",
    ] {
        let wins = browser_front(Some(title));
        assert_eq!(
            verdict(&wins, Some(&browser()), None, &rules(), SCREEN),
            PrivacyVerdict::Refuse(PrivacyReason::PrivateWindow),
            "{title}"
        );
    }
    // Une fenêtre privée à l'arrière ne refuse pas, mais elle est masquée
    // (sans exclure le navigateur de la capture).
    let mut wins = browser_front(Some("Actualités"));
    wins.push(window(
        13,
        &browser(),
        Rect::new(100.0, 100.0, 500.0, 500.0),
        Some("Navigation privée"),
    ));
    assert_eq!(
        verdict(&wins, Some(&browser()), None, &rules(), SCREEN),
        allow(vec![Rect::new(100.0, 100.0, 500.0, 500.0)], vec![OWN_PID])
    );
}

#[test]
fn background_sensitive_windows_masked() {
    let mut r = rules();
    r.denied_hosts.push("example-bank.com".into());
    let chrome = app(210, Some("com.google.Chrome"), "Chrome");
    let mut wins = editor_front();
    // Fenêtre d'un site interdit à l'arrière (titre).
    wins.push(window(
        20,
        &chrome,
        Rect::new(1000.0, 0.0, 600.0, 400.0),
        Some("Compte — example-bank.com"),
    ));
    // Fenêtre de navigateur au titre inconnu ou vide : peut-être privée.
    wins.push(window(
        21,
        &chrome,
        Rect::new(0.0, 700.0, 300.0, 100.0),
        None,
    ));
    wins.push(window(
        22,
        &chrome,
        Rect::new(0.0, 800.0, 300.0, 50.0),
        Some(" "),
    ));
    // Fenêtre ordinaire du navigateur : masquée aussi, des sites étant
    // interdits (son adresse n'est pas vérifiée).
    wins.push(window(
        23,
        &chrome,
        Rect::new(500.0, 500.0, 100.0, 100.0),
        Some("Actualités"),
    ));
    // Titre inconnu hors navigateur : laissé visible.
    wins.push(window(
        24,
        &editor(),
        Rect::new(600.0, 600.0, 10.0, 10.0),
        None,
    ));
    assert_eq!(
        verdict(&wins, Some(&editor()), None, &r, SCREEN),
        allow(
            vec![
                Rect::new(1000.0, 0.0, 440.0, 400.0),
                Rect::new(0.0, 700.0, 300.0, 100.0),
                Rect::new(0.0, 800.0, 300.0, 50.0),
                Rect::new(500.0, 500.0, 100.0, 100.0),
            ],
            vec![OWN_PID]
        )
    );
    // Sans site interdit : la fenêtre ordinaire reste visible, celles au
    // titre inconnu restent masquées.
    assert_eq!(
        verdict(&wins, Some(&editor()), None, &rules(), SCREEN),
        allow(
            vec![
                Rect::new(0.0, 700.0, 300.0, 100.0),
                Rect::new(0.0, 800.0, 300.0, 50.0),
            ],
            vec![OWN_PID]
        )
    );
}

#[test]
fn browser_windows_masked_when_sites_denied_except_focused() {
    let mut r = rules();
    r.denied_hosts.push("example-bank.com".into());
    let chrome = app(240, Some("com.google.Chrome"), "Chrome");
    // Titre réaliste d'une page de banque, sans nom d'hôte.
    let bank_page = "Mon espace client – Relevés de compte";
    let mut wins = vec![window(
        30,
        &chrome,
        Rect::new(0.0, 0.0, 900.0, 700.0),
        Some("Actualités du jour"),
    )];
    // Autre fenêtre du même navigateur, et sa liste déroulante.
    wins.push(window(
        31,
        &chrome,
        Rect::new(950.0, 0.0, 400.0, 400.0),
        Some(bank_page),
    ));
    let mut popup = window(32, &chrome, Rect::new(10.0, 40.0, 300.0, 200.0), Some("x"));
    popup.layer = 101;
    wins.insert(0, popup);
    let front_url = Some("https://journal.exemple.org/");
    assert_eq!(
        verdict(&wins, Some(&chrome), front_url, &r, SCREEN),
        allow(
            vec![
                Rect::new(10.0, 40.0, 300.0, 200.0),
                Rect::new(950.0, 0.0, 400.0, 400.0),
            ],
            vec![OWN_PID]
        )
    );
    // Hors navigateur au premier plan : toutes les fenêtres du navigateur.
    let mut wins = editor_front();
    wins.push(window(
        33,
        &chrome,
        Rect::new(900.0, 0.0, 400.0, 400.0),
        Some(bank_page),
    ));
    assert_eq!(
        verdict(&wins, Some(&editor()), None, &r, SCREEN),
        allow(vec![Rect::new(900.0, 0.0, 400.0, 400.0)], vec![OWN_PID])
    );
    // Sans site interdit : visible.
    assert_eq!(
        verdict(&wins, Some(&editor()), None, &rules(), SCREEN),
        allow(vec![], vec![OWN_PID])
    );
}

#[test]
fn about_pages_exact_allowlist() {
    let mut r = rules();
    r.denied_hosts.push("example-bank.com".into());
    let wins = browser_front(Some("Accueil"));
    let check = |url: &str| verdict(&wins, Some(&browser()), Some(url), &r, SCREEN);
    for url in [
        "about:blank",
        "about:newtab",
        "about:home",
        "about:preferences",
        "about:settings",
        "ABOUT:Blank",
        "about:reader?url=https%3A%2F%2Fjournal.exemple.org%2Farticle",
    ] {
        assert_eq!(check(url), allow(vec![], vec![OWN_PID]), "{url}");
    }
    for url in [
        "about:reader?url=https%3A%2F%2Fcompte.example-bank.com%2Fx",
        "about:reader?url=https://example-bank.com/",
        "about:reader?foo=1&url=https%3A%2F%2FEXAMPLE-BANK.com%3A443%2F",
    ] {
        assert_eq!(
            check(url),
            PrivacyVerdict::Refuse(PrivacyReason::DeniedSite),
            "{url}"
        );
    }
    for url in [
        "about:blank?x=1",
        "about:preferences#privacy",
        "about:config",
        "about:reader",
        "about:reader?url=%ZZ",
        "about:reader?url=%FF%FE",
        "about:reader?url=",
        "about:reader?url=example-bank.com",
    ] {
        assert_eq!(
            check(url),
            PrivacyVerdict::Refuse(PrivacyReason::UnknownSite),
            "{url}"
        );
    }
    // Sans site interdit, toute page about: est permise.
    assert_eq!(
        verdict(
            &wins,
            Some(&browser()),
            Some("about:config"),
            &rules(),
            SCREEN
        ),
        allow(vec![], vec![OWN_PID])
    );
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn web_areas_checked_in_any_app() {
    let mut r = rules();
    r.denied_hosts.push("example-bank.com".into());
    let wins = editor_front();
    let ed = editor();
    let web = |w: WebUrl, r: &PrivacyRules| privacy_verdict(&wins, Some(&ed), &w, r, SCREEN);
    assert_eq!(
        web(WebUrl::Url("https://compte.example-bank.com/".into()), &r),
        PrivacyVerdict::Refuse(PrivacyReason::DeniedSite)
    );
    assert_eq!(
        web(WebUrl::Unreadable, &r),
        PrivacyVerdict::Refuse(PrivacyReason::UnknownSite)
    );
    assert_eq!(
        web(WebUrl::Url("app://local/index.html".into()), &r),
        PrivacyVerdict::Refuse(PrivacyReason::UnknownSite)
    );
    assert_eq!(
        web(WebUrl::Url("about:srcdoc".into()), &r),
        PrivacyVerdict::Refuse(PrivacyReason::UnknownSite)
    );
    assert_eq!(web(WebUrl::NoWebArea, &r), allow(vec![], vec![OWN_PID]));
    // Sans site interdit : rien à vérifier.
    assert_eq!(
        web(WebUrl::Unreadable, &rules()),
        allow(vec![], vec![OWN_PID])
    );
    // Navigateur sans zone web lisible, sites interdits : invérifiable.
    let wins = browser_front(Some("Compte"));
    assert_eq!(
        privacy_verdict(&wins, Some(&browser()), &WebUrl::NoWebArea, &r, SCREEN),
        PrivacyVerdict::Refuse(PrivacyReason::UnknownSite)
    );
    assert_eq!(
        privacy_verdict(&wins, Some(&browser()), &WebUrl::Unreadable, &r, SCREEN),
        PrivacyVerdict::Refuse(PrivacyReason::UnknownSite)
    );
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn unreadable_url_refused_when_sites_denied() {
    let mut r = rules();
    r.denied_hosts.push("example-bank.com".into());
    let wins = browser_front(Some("Compte"));
    // URL illisible ou sans hôte : on ne peut pas prouver que le site est permis.
    for url in [
        None,
        Some(""),
        Some("example-bank.com/compte"),
        Some("data:text/html,<p>x</p>"),
        Some("https:///"),
    ] {
        assert_eq!(
            verdict(&wins, Some(&browser()), url, &r, SCREEN),
            PrivacyVerdict::Refuse(PrivacyReason::UnknownSite),
            "{url:?}"
        );
    }
    // about: : page interne du navigateur, jamais un site (décision explicite).
    assert_eq!(
        verdict(&wins, Some(&browser()), Some("about:blank"), &r, SCREEN),
        allow(vec![], vec![OWN_PID])
    );
    // Sans site interdit, une URL illisible ne refuse pas.
    assert_eq!(
        verdict(&wins, Some(&browser()), None, &rules(), SCREEN),
        allow(vec![], vec![OWN_PID])
    );
    // Hors navigateur, pas d'URL attendue.
    assert_eq!(
        verdict(&editor_front(), Some(&editor()), None, &r, SCREEN),
        allow(vec![], vec![OWN_PID])
    );
    assert_eq!(
        PrivacyReason::UnknownSite.label_fr(),
        "site impossible à vérifier"
    );
}

#[test]
fn idn_rules_and_hosts_compared_in_ascii() {
    // « banque-é.fr » en ASCII (UTS-46).
    let ascii = "xn--banque--hya.fr";
    assert!(host_matches(ascii, "banque-é.fr"));
    assert!(host_matches(&format!("www.{ascii}"), "BANQUE-É.fr"));
    assert!(host_matches("compte.banque-é.fr", ascii));
    assert!(!host_matches("xn--banque-hya.fr", "banque-é.fr"));
    // Titre en Unicode, règle en ASCII : compte comme site interdit.
    let mut r = rules();
    r.denied_hosts.push(ascii.into());
    assert_eq!(
        verdict(
            &browser_front(Some("Ma banque — banque-é.fr")),
            Some(&browser()),
            Some("https://banque-é.fr/"),
            &r,
            SCREEN
        ),
        PrivacyVerdict::Refuse(PrivacyReason::DeniedSite)
    );
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn always_private_browsers_refused_regardless_of_title() {
    for bundle in ["org.torproject.torbrowser", "net.mullvad.mullvadbrowser"] {
        let b = app(220, Some(bundle), "Navigateur privé");
        let wins = vec![window(
            25,
            &b,
            Rect::new(0.0, 0.0, 800.0, 600.0),
            Some("Actualités"),
        )];
        assert_eq!(
            verdict(
                &wins,
                Some(&b),
                Some("https://exemple.org/"),
                &rules(),
                SCREEN
            ),
            PrivacyVerdict::Refuse(PrivacyReason::PrivateWindow),
            "{bundle}"
        );
        // À l'arrière : masqué et exclu de la capture.
        let mut wins = editor_front();
        wins.push(window(
            26,
            &b,
            Rect::new(0.0, 0.0, 100.0, 100.0),
            Some("Actualités"),
        ));
        assert_eq!(
            verdict(&wins, Some(&editor()), None, &rules(), SCREEN),
            allow(vec![Rect::new(0.0, 0.0, 100.0, 100.0)], vec![220, OWN_PID]),
            "{bundle}"
        );
    }
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn browser_specific_private_markers() {
    for (bundle, title) in [
        ("com.brave.Browser", "Nouvel onglet - Brave (Private)"),
        ("com.brave.Browser", "Nouvel onglet – Brave – Privé"),
        ("com.apple.Safari", "Accueil — Private"),
        ("com.apple.Safari", "Accueil — Navigation privée"),
        (
            "com.google.Chrome",
            "Nouvel onglet - Google Chrome (Navigation privée)",
        ),
        (
            "org.mozilla.firefox",
            "Accueil — Mozilla Firefox — Navigation privée",
        ),
        ("com.microsoft.edgemac", "Nouvel onglet - [InPrivate]"),
    ] {
        let b = app(230, Some(bundle), "Navigateur");
        let wins = vec![window(
            27,
            &b,
            Rect::new(0.0, 0.0, 800.0, 600.0),
            Some(title),
        )];
        assert_eq!(
            verdict(&wins, Some(&b), None, &rules(), SCREEN),
            PrivacyVerdict::Refuse(PrivacyReason::PrivateWindow),
            "{bundle} : {title}"
        );
    }
    // « Private » ne vaut que pour les navigateurs qui l'affichent, et comme mot.
    let wins = vec![window(
        28,
        &editor(),
        Rect::new(0.0, 0.0, 800.0, 600.0),
        Some("Private"),
    )];
    assert_eq!(
        verdict(&wins, Some(&editor()), None, &rules(), SCREEN),
        allow(vec![], vec![OWN_PID])
    );
    let brave = app(231, Some("com.brave.Browser"), "Brave");
    let wins = vec![window(
        29,
        &brave,
        Rect::new(0.0, 0.0, 800.0, 600.0),
        Some("Privateer - Brave"),
    )];
    assert_eq!(
        verdict(&wins, Some(&brave), None, &rules(), SCREEN),
        allow(vec![], vec![OWN_PID])
    );
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn browser_window_of_unknown_privacy_treated_as_private() {
    // Titre inconnu (sans Enregistrement de l'écran) : privée par défaut.
    for wins in [browser_front(None), browser_front(Some("")), vec![]] {
        assert_eq!(
            verdict(&wins, Some(&browser()), None, &rules(), SCREEN),
            PrivacyVerdict::Refuse(PrivacyReason::PrivateWindow),
            "{wins:?}"
        );
    }
    // Fenêtre du navigateur seulement sur un autre niveau (menu) : pas de
    // fenêtre active connue, privée par défaut.
    let mut menu = window(14, &browser(), Rect::new(0.0, 0.0, 200.0, 300.0), Some("x"));
    menu.layer = 101;
    assert_eq!(
        verdict(&[menu], Some(&browser()), None, &rules(), SCREEN),
        PrivacyVerdict::Refuse(PrivacyReason::PrivateWindow)
    );
    // Autres navigateurs reconnus, variantes comprises.
    for bundle in [
        "com.google.Chrome.canary",
        "org.mozilla.firefox",
        "com.brave.Browser",
    ] {
        let b = app(201, Some(bundle), "Navigateur");
        let wins = vec![window(15, &b, Rect::new(0.0, 0.0, 800.0, 600.0), None)];
        assert_eq!(
            verdict(&wins, Some(&b), None, &rules(), SCREEN),
            PrivacyVerdict::Refuse(PrivacyReason::PrivateWindow),
            "{bundle}"
        );
    }
    // Titre connu sans marqueur : autorisé.
    assert_eq!(
        verdict(
            &browser_front(Some("Actualités")),
            Some(&browser()),
            None,
            &rules(),
            SCREEN
        ),
        allow(vec![], vec![OWN_PID])
    );
    // Hors navigateur, un titre inconnu n'est pas une fenêtre privée.
    let wins = vec![window(
        16,
        &editor(),
        Rect::new(0.0, 0.0, 800.0, 600.0),
        None,
    )];
    assert_eq!(
        verdict(&wins, Some(&editor()), None, &rules(), SCREEN),
        allow(vec![], vec![OWN_PID])
    );
}

#[test]
fn unknown_frontmost_refused() {
    assert_eq!(
        verdict(&editor_front(), None, None, &rules(), SCREEN),
        PrivacyVerdict::Refuse(PrivacyReason::DeniedApp)
    );
}

#[test]
fn custom_private_markers_replace_defaults() {
    let mut r = rules();
    r.private_title_markers = vec!["Fenêtre Secrète".into()];
    let wins = browser_front(Some("accueil (fenetre secrete)"));
    assert_eq!(
        verdict(&wins, Some(&browser()), None, &r, SCREEN),
        PrivacyVerdict::Refuse(PrivacyReason::PrivateWindow)
    );
    // Marqueur vide ignoré (il correspondrait à tout).
    r.private_title_markers = vec![String::new()];
    assert_eq!(
        verdict(
            &browser_front(Some("Actualités")),
            Some(&browser()),
            None,
            &r,
            SCREEN
        ),
        allow(vec![], vec![OWN_PID])
    );
}

#[test]
fn window_info_serializes_camel_case() {
    let w = window(1, &editor(), Rect::new(0.0, 0.0, 1.0, 2.0), Some("t"));
    assert_eq!(
        serde_json::to_string(&w).unwrap(),
        r#"{"id":1,"owner":{"pid":100,"bundleId":"org.exemple.editeur","name":"Éditeur"},"bounds":{"x":0.0,"y":0.0,"w":1.0,"h":2.0},"layer":0,"title":"t","onScreen":true}"#
    );
}

#[test]
fn web_tree_request_grace_and_launch_date() {
    let t0 = Instant::now();
    let sec = Duration::from_secs;
    let mut req = WebTreeRequests::new();
    assert!(req.should_request(10, Some(1)));
    req.record(10, Some(1), t0);
    assert!(!req.should_request(10, Some(1)));
    // Pid réutilisé par un autre processus (autre date de lancement).
    assert!(req.should_request(10, Some(2)));
    // Pendant la construction de l'arbre (≈ 2 s), « aucune zone web » n'est
    // pas fiable.
    assert_eq!(
        req.settle(
            10,
            Some(1),
            t0 + Duration::from_millis(1_500),
            WebUrl::NoWebArea
        ),
        WebUrl::Unreadable
    );
    assert_eq!(
        req.settle(10, Some(1), t0 + sec(2), WebUrl::NoWebArea),
        WebUrl::NoWebArea
    );
    let url = WebUrl::Url("https://exemple.org/".into());
    assert_eq!(req.settle(10, Some(1), t0, url.clone()), url);
    // Date de lancement inconnue : jamais retenu, toujours redemandé, et
    // « aucune zone web » jamais fiable.
    req.record(11, None, t0);
    assert!(req.should_request(11, None));
    assert_eq!(
        req.settle(11, None, t0 + sec(60), WebUrl::NoWebArea),
        WebUrl::Unreadable
    );
    // Processus jamais demandé : pas fiable non plus.
    assert_eq!(
        req.settle(12, Some(1), t0 + sec(60), WebUrl::NoWebArea),
        WebUrl::Unreadable
    );
    // Une application Electron lue pendant le délai, sites interdits :
    // invérifiable.
    let mut r = rules();
    r.denied_hosts.push("example-bank.com".into());
    let early = req.settle(10, Some(1), t0, WebUrl::NoWebArea);
    assert_eq!(
        privacy_verdict(&editor_front(), Some(&editor()), &early, &r, SCREEN),
        PrivacyVerdict::Refuse(PrivacyReason::UnknownSite)
    );
}

/// Clé d'une fenêtre d'application ordinaire.
fn key(pid: i32, window: u64, title: &str, children: usize) -> NoWebAreaKey {
    NoWebAreaKey::new(
        pid,
        Some(1),
        Some("org.exemple.editeur"),
        window,
        Some(WindowFingerprint::new(title, children)),
    )
    .unwrap()
}

#[test]
fn no_web_area_cached_five_seconds_per_window() {
    let t0 = Instant::now();
    let mut req = WebTreeRequests::new();
    assert!(!req.cached_no_web_area(&key(10, 77, "Doc", 3), t0));
    req.cache_no_web_area(key(10, 77, "Doc", 3), t0);
    assert!(req.cached_no_web_area(&key(10, 77, "Doc", 3), t0 + Duration::from_millis(4_900)));
    assert!(!req.cached_no_web_area(&key(10, 77, "Doc", 3), t0 + Duration::from_secs(5)));
    assert!(!req.cached_no_web_area(&key(10, 78, "Doc", 3), t0));
    assert!(!req.cached_no_web_area(&key(11, 77, "Doc", 3), t0));
}

#[test]
fn no_web_area_cache_invalidated_when_window_changes() {
    let t0 = Instant::now();
    let mut req = WebTreeRequests::new();
    req.cache_no_web_area(key(10, 77, "Doc", 3), t0);
    // Titre changé (navigation) ou enfant ajouté (vue web chargée) :
    // reparcours.
    assert!(!req.cached_no_web_area(&key(10, 77, "Banque", 3), t0));
    assert!(!req.cached_no_web_area(&key(10, 77, "Doc", 4), t0));
    // Autre processus au même pid (autre date de lancement).
    let relaunched = NoWebAreaKey::new(
        10,
        Some(2),
        Some("org.exemple.editeur"),
        77,
        Some(WindowFingerprint::new("Doc", 3)),
    )
    .unwrap();
    assert!(!req.cached_no_web_area(&relaunched, t0));
    // La nouvelle empreinte remplace l'ancienne pour cette fenêtre.
    req.cache_no_web_area(key(10, 77, "Doc", 4), t0);
    assert!(req.cached_no_web_area(&key(10, 77, "Doc", 4), t0));
    assert!(!req.cached_no_web_area(&key(10, 77, "Doc", 3), t0));
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn no_web_area_never_cached_when_in_doubt() {
    let fp = || Some(WindowFingerprint::new("Doc", 3));
    let ed = Some("org.exemple.editeur");
    assert!(NoWebAreaKey::new(10, Some(1), ed, 77, fp()).is_some());
    // Date de lancement, identifiant ou empreinte inconnus.
    assert!(NoWebAreaKey::new(10, None, ed, 77, fp()).is_none());
    assert!(NoWebAreaKey::new(10, Some(1), None, 77, fp()).is_none());
    assert!(NoWebAreaKey::new(10, Some(1), Some(" "), 77, fp()).is_none());
    assert!(NoWebAreaKey::new(10, Some(1), ed, 77, None).is_none());
    // Navigateurs reconnus et leurs variantes : toujours reparcourus.
    for bundle in [
        "com.apple.Safari",
        "com.google.Chrome",
        "com.google.Chrome.canary",
        "com.brave.Browser",
        "company.thebrowser.Browser",
        "org.mozilla.firefox",
    ] {
        assert!(
            NoWebAreaKey::new(10, Some(1), Some(bundle), 77, fp()).is_none(),
            "{bundle}"
        );
    }
}

#[test]
fn web_tree_requests_bounded() {
    let t0 = Instant::now();
    let mut req = WebTreeRequests::new();
    for pid in 0..10_000 {
        req.record(pid, Some(1), t0);
        req.cache_no_web_area(key(pid, 1, "Doc", 1), t0);
    }
    assert!(req.len() <= WebTreeRequests::CAPACITY);
    // Le plus récent est retenu.
    assert!(!req.should_request(9_999, Some(1)));
    assert!(req.cached_no_web_area(&key(9_999, 1, "Doc", 1), t0));
    assert!(!req.cached_no_web_area(&key(0, 1, "Doc", 1), t0));
}

#[test]
fn web_walk_skips_only_leaf_subtrees() {
    for role in [
        "AXStaticText",
        "AXImage",
        "AXMenu",
        "AXMenuBar",
        "AXMenuItem",
        "AXMenuButton",
        "AXScrollBar",
        "AXValueIndicator",
        "AXSlider",
    ] {
        assert!(WebTreeRequests::skips_subtree(role), "{role}");
    }
    // Conteneurs qui peuvent héberger une vue web : parcourus.
    for role in [
        "AXRow",
        "AXCell",
        "AXTable",
        "AXOutline",
        "AXList",
        "AXGrid",
        "AXColumn",
        "AXGroup",
        "AXScrollArea",
        "AXSplitGroup",
        "AXTabGroup",
        "AXWebArea",
        "AXWindow",
        "",
    ] {
        assert!(!WebTreeRequests::skips_subtree(role), "{role}");
    }
}

#[test]
fn web_walk_prefers_visible_children_of_tables_and_lists() {
    assert_eq!(
        WebTreeRequests::child_attributes("AXTable"),
        ["AXVisibleRows", "AXChildren"]
    );
    assert_eq!(
        WebTreeRequests::child_attributes("AXOutline"),
        ["AXVisibleRows", "AXChildren"]
    );
    assert_eq!(
        WebTreeRequests::child_attributes("AXList"),
        ["AXVisibleChildren", "AXChildren"]
    );
    assert_eq!(WebTreeRequests::child_attributes("AXRow"), ["AXChildren"]);
    assert_eq!(WebTreeRequests::child_attributes("AXGroup"), ["AXChildren"]);
}

/// Arbre d'accessibilité simulé.
#[derive(Clone, Default)]
struct Node {
    role: Option<&'static str>,
    url: Option<&'static str>,
    /// `(attribut, enfants)` ; un attribut absent vaut « non fourni ».
    attrs: Vec<(&'static str, Vec<Node>)>,
    /// Lecture du rôle en erreur.
    broken: bool,
    /// Attributs qu'il est interdit de lire (le test échoue s'ils le sont).
    forbidden: Vec<&'static str>,
    /// Lecture par plage en erreur.
    range_broken: bool,
}

fn node(role: &'static str, children: Vec<Node>) -> Node {
    Node {
        role: Some(role),
        attrs: vec![("AXChildren", children)],
        ..Node::default()
    }
}

fn web(url: Option<&'static str>) -> Node {
    Node {
        role: Some("AXWebArea"),
        url,
        ..Node::default()
    }
}

impl AxElement for Node {
    fn role(&self) -> Result<Option<String>, AxUnreadable> {
        if self.broken {
            return Err(AxUnreadable);
        }
        Ok(self.role.map(str::to_string))
    }

    fn url(&self) -> Option<String> {
        self.url.map(str::to_string)
    }

    fn children(&self, attribute: &'static str) -> Result<Option<Vec<Self>>, AxUnreadable> {
        assert!(
            !self.forbidden.contains(&attribute),
            "{attribute} lu sur {:?}",
            self.role
        );
        Ok(self
            .attrs
            .iter()
            .find(|(a, _)| *a == attribute)
            .map(|(_, c)| c.clone()))
    }

    fn children_range(
        &self,
        attribute: &'static str,
        index: usize,
        max: usize,
    ) -> Result<Option<Vec<Self>>, AxUnreadable> {
        if self.range_broken {
            return Err(AxUnreadable);
        }
        Ok(self
            .attrs
            .iter()
            .find(|(a, _)| *a == attribute)
            .map(|(_, c)| c.iter().skip(index).take(max).cloned().collect()))
    }

    fn count(&self, attribute: &'static str) -> Result<Option<usize>, AxUnreadable> {
        Ok(self
            .attrs
            .iter()
            .find(|(a, _)| *a == attribute)
            .map(|(_, c)| c.len()))
    }
}

fn walk(root: Node) -> WebUrl {
    find_web_areas(root, WalkBudget::DEFAULT, Instant::now)
}

#[test]
fn web_walk_finds_web_areas_inside_rows_cells_and_lists() {
    let bank = Some("https://compte.example-bank.com/");
    // Vue web dans une cellule de tableau (aperçu de courriel…).
    let table = node(
        "AXWindow",
        vec![node(
            "AXScrollArea",
            vec![node(
                "AXTable",
                vec![node("AXRow", vec![node("AXCell", vec![web(bank)])])],
            )],
        )],
    );
    assert_eq!(
        walk(table),
        WebUrl::Url("https://compte.example-bank.com/".into())
    );
    let list = node("AXWindow", vec![node("AXList", vec![web(bank)])]);
    assert_eq!(
        walk(list),
        WebUrl::Url("https://compte.example-bank.com/".into())
    );
    // Les textes, images et menus ne sont pas parcourus.
    let leaves = node(
        "AXWindow",
        vec![
            node("AXStaticText", vec![web(bank)]),
            node("AXImage", vec![web(bank)]),
            node("AXMenuBar", vec![web(bank)]),
        ],
    );
    assert_eq!(walk(leaves), WebUrl::NoWebArea);
    // Zone web sans adresse : invérifiable.
    assert_eq!(walk(node("AXWindow", vec![web(None)])), WebUrl::Unreadable);
}

#[test]
fn web_walk_uses_visible_rows_when_available() {
    let bank = Some("https://compte.example-bank.com/");
    let offscreen = node("AXRow", vec![web(bank)]);
    let visible = node("AXRow", vec![web(Some("https://exemple.org/"))]);
    let table = Node {
        role: Some("AXTable"),
        attrs: vec![
            ("AXChildren", vec![visible.clone(), offscreen]),
            ("AXVisibleRows", vec![visible.clone()]),
        ],
        ..Node::default()
    };
    assert_eq!(
        walk(node("AXWindow", vec![table])),
        WebUrl::Url("https://exemple.org/".into())
    );
    // Sans `AXVisibleRows` : tous les enfants.
    let table = node("AXTable", vec![visible, node("AXRow", vec![web(bank)])]);
    assert_eq!(
        walk(node("AXWindow", vec![table])),
        WebUrl::Urls(vec![
            "https://exemple.org/".into(),
            "https://compte.example-bank.com/".into()
        ])
    );
}

#[test]
fn web_walk_ignores_empty_visible_lists() {
    let bank = Some("https://compte.example-bank.com/");
    let found = || WebUrl::Url("https://compte.example-bank.com/".into());
    // Lignes visibles annoncées vides : tous les enfants sont parcourus.
    let table = Node {
        role: Some("AXTable"),
        attrs: vec![
            ("AXVisibleRows", vec![]),
            ("AXChildren", vec![node("AXRow", vec![web(bank)])]),
        ],
        ..Node::default()
    };
    assert_eq!(walk(node("AXWindow", vec![table])), found());
    let list = Node {
        role: Some("AXList"),
        attrs: vec![
            ("AXVisibleChildren", vec![]),
            ("AXChildren", vec![web(bank)]),
        ],
        ..Node::default()
    };
    assert_eq!(walk(node("AXWindow", vec![list])), found());
}

#[test]
fn web_walk_visits_table_children_that_are_not_rows() {
    let bank = Some("https://compte.example-bank.com/");
    let visible = node("AXRow", vec![node("AXCell", vec![])]);
    let offscreen = node("AXRow", vec![web(Some("https://exemple.org/"))]);
    // Vue web dans un en-tête du tableau, hors des lignes.
    let header = node("AXGroup", vec![web(bank)]);
    let table = Node {
        role: Some("AXOutline"),
        attrs: vec![
            ("AXVisibleRows", vec![visible.clone()]),
            ("AXChildren", vec![visible, offscreen, header]),
        ],
        ..Node::default()
    };
    assert_eq!(
        walk(node("AXWindow", vec![table])),
        WebUrl::Url("https://compte.example-bank.com/".into())
    );
    // Les lignes écartées ne comptent pas dans le budget d'éléments.
    let rows = vec![node("AXRow", vec![]); 50];
    let table = Node {
        role: Some("AXTable"),
        attrs: vec![
            ("AXVisibleRows", vec![node("AXRow", vec![])]),
            ("AXChildren", rows),
        ],
        ..Node::default()
    };
    let tight = WalkBudget {
        max_nodes: 3,
        ..WalkBudget::DEFAULT
    };
    assert_eq!(
        find_web_areas(node("AXWindow", vec![table]), tight, Instant::now),
        WebUrl::NoWebArea
    );
}

/// Grand tableau à la AppKit : `rows` lignes, puis `tail` autres enfants.
fn large_table(rows: usize, tail: Vec<Node>) -> Node {
    let row = || node("AXRow", vec![]);
    let mut children = vec![row(); rows];
    children.extend(tail);
    Node {
        role: Some("AXTable"),
        attrs: vec![
            ("AXVisibleRows", vec![row()]),
            ("AXChildren", children),
            ("AXRows", vec![row(); rows]),
        ],
        // Tout lire serait trop coûteux : seule la lecture par plage est
        // permise.
        forbidden: vec!["AXChildren"],
        ..Node::default()
    }
}

#[test]
fn web_walk_large_table_reads_only_trailing_children() {
    let bank = Some("https://compte.example-bank.com/");
    let n = TABLE_FILTER_WALK_MAX + 500;
    // Une liste du Finder : des milliers de lignes, rien d'autre.
    assert_eq!(
        walk(node("AXWindow", vec![large_table(n, vec![])])),
        WebUrl::NoWebArea
    );
    // Colonne : seul son en-tête est parcouru (pas ses cellules).
    let column = Node {
        role: Some("AXColumn"),
        attrs: vec![
            ("AXHeader", vec![web(Some("https://exemple.org/"))]),
            ("AXChildren", vec![web(bank)]),
        ],
        forbidden: vec!["AXChildren"],
        ..Node::default()
    };
    let mut table = large_table(n, vec![column.clone()]);
    table.attrs.push(("AXColumns", vec![column]));
    assert_eq!(
        walk(node("AXWindow", vec![table])),
        WebUrl::Url("https://exemple.org/".into())
    );
    // L'en-tête n'est pas un enfant du tableau, mais un groupe avec une vue
    // web l'est : il est parcouru, la vue web trouvée.
    let table = large_table(n, vec![node("AXGroup", vec![web(bank)])]);
    let mut table = table;
    table
        .attrs
        .push(("AXHeader", vec![node("AXGroup", vec![])]));
    assert_eq!(
        walk(node("AXWindow", vec![table])),
        WebUrl::Url("https://compte.example-bank.com/".into())
    );
}

#[test]
fn web_walk_large_table_walks_header_and_checks_bounds() {
    let bank = Some("https://compte.example-bank.com/");
    let n = TABLE_FILTER_WALK_MAX + 500;
    // En-tête hors des enfants du tableau, avec une vue web : parcouru.
    let mut table = large_table(n, vec![]);
    table
        .attrs
        .push(("AXHeader", vec![node("AXGroup", vec![web(bank)])]));
    assert_eq!(
        walk(node("AXWindow", vec![table])),
        WebUrl::Url("https://compte.example-bank.com/".into())
    );
    // Premier enfant qui n'est pas une ligne : invérifiable.
    let mut table = large_table(n, vec![]);
    if let Some((_, children)) = table.attrs.iter_mut().find(|(a, _)| *a == "AXChildren") {
        children[0] = node("AXGroup", vec![web(bank)]);
    }
    assert_eq!(walk(node("AXWindow", vec![table])), WebUrl::Unreadable);
    // Dernière ligne du début qui n'en est pas une : invérifiable.
    let mut table = large_table(n, vec![]);
    if let Some((_, children)) = table.attrs.iter_mut().find(|(a, _)| *a == "AXChildren") {
        children[n - 1] = node("AXGroup", vec![]);
    }
    assert_eq!(walk(node("AXWindow", vec![table])), WebUrl::Unreadable);
    // Colonnes lues ≠ AXColumns : invérifiable.
    let column = || Node {
        role: Some("AXColumn"),
        attrs: vec![("AXHeader", vec![])],
        ..Node::default()
    };
    let mut table = large_table(n, vec![column()]);
    table.attrs.push(("AXColumns", vec![column(), column()]));
    assert_eq!(walk(node("AXWindow", vec![table])), WebUrl::Unreadable);
    let mut table = large_table(n, vec![column(), column()]);
    table.attrs.push(("AXColumns", vec![column(), column()]));
    assert_eq!(walk(node("AXWindow", vec![table])), WebUrl::NoWebArea);
}

#[test]
fn web_walk_large_table_with_unexpected_children_is_unreadable() {
    let n = TABLE_FILTER_WALK_MAX + 500;
    let row = || node("AXRow", vec![]);
    // Une ligne après les autres enfants : l'ordre attendu ne tient pas.
    let table = large_table(n - 1, vec![node("AXGroup", vec![]), row()]);
    assert_eq!(walk(node("AXWindow", vec![table])), WebUrl::Unreadable);
    // Trop d'enfants hors lignes.
    let table = large_table(n, vec![node("AXGroup", vec![]); TABLE_FILTER_WALK_MAX + 1]);
    assert_eq!(walk(node("AXWindow", vec![table])), WebUrl::Unreadable);
    // Lecture par plage en erreur.
    let mut table = large_table(n, vec![node("AXGroup", vec![])]);
    table.range_broken = true;
    assert_eq!(walk(node("AXWindow", vec![table])), WebUrl::Unreadable);
    // Nombre de lignes inconnu.
    let mut table = large_table(n, vec![]);
    table.attrs.retain(|(a, _)| *a != "AXRows");
    assert_eq!(walk(node("AXWindow", vec![table])), WebUrl::Unreadable);
    // Plus de lignes que d'enfants : incohérent.
    let mut table = large_table(n, vec![]);
    table.attrs.push(("AXRows", vec![row(); n + 1]));
    table
        .attrs
        .retain(|(a, c)| *a != "AXRows" || c.len() == n + 1);
    assert_eq!(walk(node("AXWindow", vec![table])), WebUrl::Unreadable);
}

#[test]
fn web_walk_incomplete_is_unreadable() {
    // Erreur de lecture.
    let broken = Node {
        broken: true,
        ..Node::default()
    };
    assert_eq!(walk(node("AXWindow", vec![broken])), WebUrl::Unreadable);
    // Trop d'éléments.
    let wide = node("AXWindow", vec![node("AXGroup", vec![]); 2_000]);
    assert_eq!(walk(wide.clone()), WebUrl::Unreadable);
    let roomy = WalkBudget {
        max_nodes: 2_001,
        ..WalkBudget::DEFAULT
    };
    assert_eq!(find_web_areas(wide, roomy, Instant::now), WebUrl::NoWebArea);
    // Trop long : chaque lecture d'horloge avance de 100 ms.
    let t0 = Instant::now();
    let ticks = Cell::new(0u32);
    let clock = || {
        ticks.set(ticks.get() + 1);
        t0 + Duration::from_millis(100) * ticks.get()
    };
    let small = node("AXWindow", vec![node("AXGroup", vec![]); 5]);
    assert_eq!(
        find_web_areas(small.clone(), WalkBudget::DEFAULT, clock),
        WebUrl::Unreadable
    );
    assert_eq!(walk(small), WebUrl::NoWebArea);
}

#[test]
fn every_web_area_counts() {
    let a = || Some("https://exemple.org/".to_string());
    let b = || Some("https://compte.example-bank.com/".to_string());
    assert_eq!(WebUrl::from_web_areas(vec![], true), WebUrl::NoWebArea);
    assert_eq!(WebUrl::from_web_areas(vec![], false), WebUrl::Unreadable);
    assert_eq!(
        WebUrl::from_web_areas(vec![a()], true),
        WebUrl::Url("https://exemple.org/".into())
    );
    assert_eq!(
        WebUrl::from_web_areas(vec![a(), b()], true),
        WebUrl::Urls(vec![
            "https://exemple.org/".into(),
            "https://compte.example-bank.com/".into()
        ])
    );
    // Une zone web sans adresse lisible, ou un arbre lu en partie.
    assert_eq!(
        WebUrl::from_web_areas(vec![a(), None], true),
        WebUrl::Unreadable
    );
    assert_eq!(WebUrl::from_web_areas(vec![a()], false), WebUrl::Unreadable);

    let mut r = rules();
    r.denied_hosts.push("example-bank.com".into());
    let wins = editor_front();
    let ed = editor();
    let check = |w: WebUrl| privacy_verdict(&wins, Some(&ed), &w, &r, SCREEN);
    assert_eq!(
        check(WebUrl::from_web_areas(vec![a(), b()], true)),
        PrivacyVerdict::Refuse(PrivacyReason::DeniedSite)
    );
    assert_eq!(
        check(WebUrl::Urls(vec![
            "https://exemple.org/".into(),
            "file:///x".into()
        ])),
        PrivacyVerdict::Refuse(PrivacyReason::UnknownSite)
    );
    assert_eq!(
        check(WebUrl::Urls(vec![
            "https://exemple.org/".into(),
            "https://journal.exemple.org/".into()
        ])),
        allow(vec![], vec![OWN_PID])
    );
    assert_eq!(
        check(WebUrl::Urls(vec![])),
        PrivacyVerdict::Refuse(PrivacyReason::UnknownSite)
    );
}

#[test]
fn only_web_schemes_accepted_when_sites_denied() {
    let mut r = rules();
    r.denied_hosts.push("example-bank.com".into());
    let wins = browser_front(Some("Page"));
    let check = |url: &str| verdict(&wins, Some(&browser()), Some(url), &r, SCREEN);
    for url in [
        "https://exemple.org/",
        "HTTP://exemple.org/",
        "blob:https://exemple.org/0f0f",
        "view-source:https://exemple.org/",
        "view-source:blob:https://exemple.org/0f0f",
        "chrome-distiller://abc/?url=https%3A%2F%2Fexemple.org%2F",
        "read://https_exemple.org/?url=https%3A%2F%2Fexemple.org%2Fa",
    ] {
        assert_eq!(check(url), allow(vec![], vec![OWN_PID]), "{url}");
    }
    for url in [
        "blob:https://example-bank.com/0f0f",
        "view-source:https://compte.example-bank.com/",
        "read://https_exemple.org/?url=https%3A%2F%2Fexample-bank.com%2F",
        "chrome-distiller://abc/?url=https%3A%2F%2Fexample-bank.com%2F",
    ] {
        assert_eq!(
            check(url),
            PrivacyVerdict::Refuse(PrivacyReason::DeniedSite),
            "{url}"
        );
    }
    for url in [
        "ftp://exemple.org/",
        "file:///Users/x/page.html",
        "chrome://settings",
        "ws://exemple.org/",
        "blob:file:///x",
        "view-source:file:///x",
        "javascript:alert(1)",
        "read://https_exemple.org/",
        "chrome-distiller://abc/?url=file%3A%2F%2F%2Fx",
        "https:exemple.org",
    ] {
        assert_eq!(
            check(url),
            PrivacyVerdict::Refuse(PrivacyReason::UnknownSite),
            "{url}"
        );
    }
    // Sans site interdit, les autres schémas sont permis.
    assert_eq!(
        verdict(
            &wins,
            Some(&browser()),
            Some("ftp://exemple.org/"),
            &rules(),
            SCREEN
        ),
        allow(vec![], vec![OWN_PID])
    );
}

#[test]
fn credential_and_history_pages_always_refused() {
    assert_eq!(
        PrivacyReason::SensitivePage.label_fr(),
        "page de mots de passe, d'historique ou de compte"
    );
    let wins = browser_front(Some("Page"));
    for url in [
        "chrome://password-manager/passwords",
        "brave://password-manager",
        "edge://password-manager/passwords",
        "CHROME://History",
        "brave://history/",
        "edge://history/all",
        "edge://wallet/passwords",
        "chrome://settings/passwords",
        "about:logins",
        "about:logins?filter=x",
        "chrome-extension://abcdefghijklmnop/popup.html",
        "moz-extension://0f0f-1234/popup.html",
        "safari-web-extension://0F0F-1234/popup.html",
        "Safari-Extension://com.exemple.ext-0000/popup.html",
        "edge-extension://abc/popup.html",
        "ms-browser-extension://abc/popup.html",
        "extension://abc/popup.html",
        "view-source:chrome://history",
        "view-source:safari-web-extension://0f0f/popup.html",
        "chrome://settings/payments",
        "chrome://settings/addresses",
        "chrome://settings/passkeys",
        "brave://settings/payments",
        "brave://settings/addresses",
        "edge://settings/payments",
        "edge://settings/profiles/passwords",
        "edge://settings/personalinfo",
        "vivaldi://settings/autofill",
        "arc://password-manager/passwords",
        "arc://history",
        "arc://settings/payments?x=1",
    ] {
        // Même sans aucun site interdit.
        assert_eq!(
            verdict(&wins, Some(&browser()), Some(url), &rules(), SCREEN),
            PrivacyVerdict::Refuse(PrivacyReason::SensitivePage),
            "{url}"
        );
    }
    // Dans une application quelconque aussi, et parmi plusieurs zones web.
    let ed = editor();
    assert_eq!(
        privacy_verdict(
            &editor_front(),
            Some(&ed),
            &WebUrl::Urls(vec!["https://exemple.org/".into(), "about:logins".into()]),
            &rules(),
            SCREEN
        ),
        PrivacyVerdict::Refuse(PrivacyReason::SensitivePage)
    );
    // Les autres pages internes, et les sites qui ressemblent, ne sont pas
    // sensibles.
    for url in [
        "chrome://settings/appearance",
        "arc://settings/appearance",
        "edge://settings/profiles",
        "https://exemple.org/settings/payments",
        "https://extension.exemple.org/popup.html",
        "https://exemple.org/?u=chrome-extension://abc",
    ] {
        assert_eq!(
            verdict(&wins, Some(&browser()), Some(url), &rules(), SCREEN),
            allow(vec![], vec![OWN_PID]),
            "{url}"
        );
    }
}

#[test]
fn account_pages_refused() {
    let wins = browser_front(Some("Page"));
    for url in [
        "https://myaccount.google.com/security",
        "https://myaccount.google.com/",
        "https://MyAccount.Google.com.:443/permissions",
        "https://mail.google.com/mail/u/0/#settings/fwdandpop",
        "https://mail.google.com/mail/u/0/#settings",
        "https://mail.google.com/mail/u/1/?ui=2#Settings/filters",
        "https://mail.google.com/mail/u/0/#%73ettings/accounts",
        "view-source:https://myaccount.google.com/security",
        "https://passwords.google.com/",
        "https://passwords.google.com/options?ep=1",
        "https://accounts.google.com/o/oauth2/v2/auth?client_id=x",
        "https://accounts.google.com/signin/oauth/consent?authuser=0",
        "https://accounts.google.com/%73ignin/oauth/id",
    ] {
        assert_eq!(
            verdict(&wins, Some(&browser()), Some(url), &rules(), SCREEN),
            PrivacyVerdict::Refuse(PrivacyReason::SensitivePage),
            "{url}"
        );
    }
    for url in [
        "https://mail.google.com/mail/u/0/#inbox",
        "https://mail.google.com/mail/u/0/#search/settings",
        "https://www.google.com/search?q=myaccount.google.com",
        "https://exemple.org/#settings",
        "https://accounts.google.com/ServiceLogin",
        "https://example.org/o/oauth2/auth",
    ] {
        assert_eq!(
            verdict(&wins, Some(&browser()), Some(url), &rules(), SCREEN),
            allow(vec![], vec![OWN_PID]),
            "{url}"
        );
    }
}

fn whatsapp() -> AppInfo {
    app(400, Some("net.whatsapp.WhatsApp"), "WhatsApp")
}

fn whatsapp_rule(access: SensitiveAccess) -> SensitiveRule {
    SensitiveRule {
        source: "whatsapp".into(),
        bundles: vec!["net.whatsapp.WhatsApp".into()],
        hosts: vec!["web.whatsapp.com".into()],
        names: vec!["WhatsApp".into()],
        access,
    }
}

fn with_rule(access: SensitiveAccess) -> PrivacyRules {
    let mut r = rules();
    r.sensitive.push(whatsapp_rule(access));
    r
}

fn local(mask: Vec<Rect>, exclude_pids: Vec<i32>, source: Option<&str>) -> PrivacyVerdict {
    PrivacyVerdict::Allow {
        mask,
        exclude_pids,
        source: source.map(str::to_string),
        local_only: true,
    }
}

#[test]
fn refuse_rule_refuses_front_app() {
    let r = with_rule(SensitiveAccess::Refuse);
    let wins = vec![window(
        4,
        &whatsapp(),
        Rect::new(0.0, 0.0, 800.0, 600.0),
        Some("Discussions"),
    )];
    assert_eq!(
        verdict(&wins, Some(&whatsapp()), None, &r, SCREEN),
        PrivacyVerdict::Refuse(PrivacyReason::DeniedApp)
    );
    assert_eq!(r.app_access(&whatsapp()), AppAccess::Denied);
    // Behind another app: masked and excluded like a denied app.
    let mut wins = editor_front();
    wins.push(window(
        4,
        &whatsapp(),
        Rect::new(900.0, 0.0, 400.0, 400.0),
        None,
    ));
    assert_eq!(
        verdict(&wins, Some(&editor()), None, &r, SCREEN),
        allow(
            vec![Rect::new(900.0, 0.0, 400.0, 400.0)],
            vec![400, OWN_PID]
        )
    );
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn refuse_rule_by_host_and_subdomain() {
    let r = with_rule(SensitiveAccess::Refuse);
    let wins = browser_front(Some("Discussions"));
    for url in ["https://web.whatsapp.com/", "https://a.web.whatsapp.com/x"] {
        assert_eq!(
            verdict(&wins, Some(&browser()), Some(url), &r, SCREEN),
            PrivacyVerdict::Refuse(PrivacyReason::DeniedSite),
            "{url}"
        );
    }
    // The front title naming the app refuses too; an unverifiable page as well.
    let titled = browser_front(Some("(3) WhatsApp"));
    let url = Some("https://exemple.org/");
    assert_eq!(
        verdict(&titled, Some(&browser()), url, &r, SCREEN),
        PrivacyVerdict::Refuse(PrivacyReason::DeniedSite)
    );
    assert_eq!(
        verdict(&wins, Some(&browser()), None, &r, SCREEN),
        PrivacyVerdict::Refuse(PrivacyReason::UnknownSite)
    );
    assert_eq!(
        verdict(
            &wins,
            Some(&browser()),
            Some("https://whatsapp.com.evil.org/"),
            &r,
            SCREEN
        ),
        allow(vec![], vec![OWN_PID])
    );
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn local_rule_tags_observation() {
    let r = with_rule(SensitiveAccess::Local);
    let wins = vec![window(
        4,
        &whatsapp(),
        Rect::new(0.0, 0.0, 800.0, 600.0),
        Some("Discussions"),
    )];
    assert_eq!(
        verdict(&wins, Some(&whatsapp()), None, &r, SCREEN),
        local(vec![], vec![OWN_PID], Some("whatsapp"))
    );
    assert_eq!(r.app_access(&whatsapp()), AppAccess::LocalOnly);
    // WhatsApp Web in a browser, by host (subdomain included) or by the front title.
    let wins = browser_front(Some("Discussions"));
    assert_eq!(
        verdict(
            &wins,
            Some(&browser()),
            Some("https://web.whatsapp.com/"),
            &r,
            SCREEN
        ),
        local(vec![], vec![OWN_PID], Some("whatsapp"))
    );
    let titled = browser_front(Some("(2) Whatsapp"));
    assert_eq!(
        verdict(
            &titled,
            Some(&browser()),
            Some("https://exemple.org/"),
            &r,
            SCREEN
        ),
        local(vec![], vec![OWN_PID], Some("whatsapp"))
    );
    // Unverifiable page while a local site is configured: local-only, source unknown.
    assert_eq!(
        verdict(&wins, Some(&browser()), None, &r, SCREEN),
        local(vec![], vec![OWN_PID], None)
    );
    // Another site: untagged.
    assert_eq!(
        verdict(
            &wins,
            Some(&browser()),
            Some("https://exemple.org/"),
            &r,
            SCREEN
        ),
        allow(vec![], vec![OWN_PID])
    );
}

#[test]
fn local_window_in_background_masked() {
    let r = with_rule(SensitiveAccess::Local);
    let mut wins = browser_front(Some("Exemple"));
    wins.push(window(
        4,
        &whatsapp(),
        Rect::new(1000.0, 100.0, 300.0, 300.0),
        None,
    ));
    assert_eq!(
        verdict(
            &wins,
            Some(&browser()),
            Some("https://exemple.org/"),
            &r,
            SCREEN
        ),
        allow(
            vec![Rect::new(1000.0, 100.0, 300.0, 300.0)],
            vec![400, OWN_PID]
        )
    );
    // WhatsApp in front: its own other windows are never excluded from the capture.
    let mut wins = vec![window(
        4,
        &whatsapp(),
        Rect::new(0.0, 0.0, 800.0, 600.0),
        Some("Discussions"),
    )];
    wins.push(window(
        5,
        &whatsapp(),
        Rect::new(900.0, 0.0, 300.0, 300.0),
        Some("Réglages"),
    ));
    assert_eq!(
        verdict(&wins, Some(&whatsapp()), None, &r, SCREEN),
        local(vec![], vec![OWN_PID], Some("whatsapp"))
    );
}

#[test]
fn title_mention_of_local_host_masked() {
    let r = with_rule(SensitiveAccess::Local);
    let other = app(210, Some("org.mozilla.firefox"), "Firefox");
    for title in ["WhatsApp", "web.whatsapp.com — Firefox", "(1) WHATSAPP"] {
        let mut wins = editor_front();
        wins.push(window(
            7,
            &other,
            Rect::new(900.0, 0.0, 300.0, 300.0),
            Some(title),
        ));
        assert_eq!(
            verdict(&wins, Some(&editor()), None, &r, SCREEN),
            // Masked only: the browser's other windows stay capturable. A background
            // browser window under a local site makes the observation local-only.
            local(
                vec![Rect::new(900.0, 0.0, 300.0, 300.0)],
                vec![OWN_PID],
                None
            ),
            "{title}"
        );
    }
    // Whole words only.
    let mut wins = editor_front();
    wins.push(window(
        7,
        &other,
        Rect::new(900.0, 0.0, 300.0, 300.0),
        Some("WhatsAppish"),
    ));
    assert_eq!(
        verdict(&wins, Some(&editor()), None, &r, SCREEN),
        local(vec![], vec![OWN_PID], None)
    );
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn session_rules_only_add() {
    // A local or refuse entry for a denied app or site never makes it reachable.
    let bank = app(300, Some("org.exemple.banque"), "Banque");
    let mut r = rules();
    r.denied_bundles.push("org.exemple.banque".into());
    r.denied_hosts.push("example-bank.com".into());
    r.sensitive.push(SensitiveRule {
        source: "bank".into(),
        bundles: vec![
            "org.exemple.banque".into(),
            "com.1password.1password".into(),
        ],
        hosts: vec!["example-bank.com".into()],
        names: vec![],
        access: SensitiveAccess::Local,
    });
    assert_eq!(r.app_access(&bank), AppAccess::Denied);
    let wins = vec![window(3, &bank, Rect::new(0.0, 0.0, 500.0, 500.0), None)];
    assert_eq!(
        verdict(&wins, Some(&bank), None, &r, SCREEN),
        PrivacyVerdict::Refuse(PrivacyReason::DeniedApp)
    );
    let pm = app(500, Some("com.1password.1password"), "1Password");
    assert_eq!(r.app_access(&pm), AppAccess::Denied);
    assert_eq!(
        verdict(
            &browser_front(Some("Compte")),
            Some(&browser()),
            Some("https://example-bank.com/"),
            &r,
            SCREEN
        ),
        PrivacyVerdict::Refuse(PrivacyReason::DeniedSite)
    );
}

#[test]
fn background_browser_window_makes_local_only() {
    // A background browser window may show the local site under any title.
    let firefox = app(210, Some("org.mozilla.firefox"), "Firefox");
    let behind = |bounds| {
        let mut wins = editor_front();
        wins.push(window(7, &firefox, bounds, Some("Exemple")));
        wins
    };
    let inside = behind(Rect::new(900.0, 0.0, 300.0, 300.0));
    let r = with_rule(SensitiveAccess::Local);
    assert_eq!(
        verdict(&inside, Some(&editor()), None, &r, SCREEN),
        local(vec![], vec![OWN_PID], None)
    );
    // Outside the captured region: untagged.
    let outside = behind(Rect::new(1500.0, 0.0, 300.0, 300.0));
    assert_eq!(
        verdict(&outside, Some(&editor()), None, &r, SCREEN),
        allow(vec![], vec![OWN_PID])
    );
    // A local rule without hosts: untagged.
    let mut r = rules();
    r.sensitive.push(SensitiveRule {
        hosts: vec![],
        ..whatsapp_rule(SensitiveAccess::Local)
    });
    assert_eq!(
        verdict(&inside, Some(&editor()), None, &r, SCREEN),
        allow(vec![], vec![OWN_PID])
    );
    // The front browser window itself does not count (its page is checked).
    let r = with_rule(SensitiveAccess::Local);
    assert_eq!(
        verdict(
            &browser_front(Some("Exemple")),
            Some(&browser()),
            Some("https://exemple.org/"),
            &r,
            SCREEN
        ),
        allow(vec![], vec![OWN_PID])
    );
}

#[test]
fn known_browsers_and_their_variants() {
    for bundle in [
        "com.apple.Safari",
        "com.google.Chrome.canary",
        "com.brave.Browser",
        "com.microsoft.edgemac.Beta",
        "org.chromium.Chromium",
        "com.vivaldi.Vivaldi",
        "company.thebrowser.Browser",
        "company.thebrowser.dia",
        "app.zen-browser.zen",
        "com.duckduckgo.macos.browser",
        "com.kagi.kagimacOS",
        "com.kagi.kagimacOS.RC",
        "com.operasoftware.Opera",
        "com.operasoftware.OperaGX",
        "io.gitlab.librewolf-community",
        "net.waterfox.waterfox",
        "one.ablaze.floorp",
        "ru.yandex.desktop.yandex-browser",
        "org.torproject.torbrowser",
    ] {
        assert!(is_known_browser_on(TargetOs::Macos, bundle), "{bundle}");
    }
    for bundle in [
        "com.apple.Notes",
        "com.operasoftwarefake",
        "com.kagi.search",
    ] {
        assert!(!is_known_browser_on(TargetOs::Macos, bundle), "{bundle}");
    }
}
