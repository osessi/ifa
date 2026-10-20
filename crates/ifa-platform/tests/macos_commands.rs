//! Constructions exactes des commandes macOS. Rien n'est exécuté : `RecordingRunner` enregistre
//! les argv et rend des sorties programmées ; les fichiers vivent dans un dossier temporaire.
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ifa_platform::macos::{
    check_trash_target, hardware_from_raw, signature_requirement, CodeSignatures, DefaultHandler,
    FileHeaders, HeaderReader, MacBiometric, MacSystem, RawSysctl, SignatureVerifier,
    SAFE_HANDLERS,
};
use ifa_platform::{
    AppEntry, AppRef, BiometricUnlock, MediaAction, OpenOutcome, OpenTarget, PlatformError, Player,
    RecordingRunner, SearchKind, SearchQuery, SystemControl, VolumeAction,
};

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

/// Dossier des fausses applications « authentiques » : seules elles passent `fake_signature`.
const GENUINE: &str = "/Applications/Authentiques";

/// Application authentique simulée d'identifiant `id`.
fn genuine(id: &str) -> Option<DefaultHandler> {
    Some(DefaultHandler {
        bundle_id: id.to_string(),
        app: PathBuf::from(format!("{GENUINE}/{id}.app")),
    })
}

/// Sosie : une application quelconque qui se déclare sous l'identifiant `id`.
fn lookalike(id: &str) -> Option<DefaultHandler> {
    Some(DefaultHandler {
        bundle_id: id.to_string(),
        app: PathBuf::from(format!("/Users/autre/Applications/{id}.app")),
    })
}

/// Faux contrôle de signature : seule une application authentique satisfait l'exigence, et
/// seulement celle qui est liée à son propre identifiant (jamais Security.framework en test).
fn fake_signature(app: &Path, requirement: &str) -> bool {
    let id = app.file_stem().unwrap().to_str().unwrap();
    app.starts_with(GENUINE) && requirement.starts_with(&format!("identifier \"{id}\" and "))
}

/// Argv d'une ouverture confiée à l'application authentique `id` (chemin de son bundle validé).
fn opened_with(id: &str, path: &Path) -> Vec<String> {
    argv(&[
        "/usr/bin/open",
        "-a",
        &format!("{GENUINE}/{id}.app"),
        "--",
        path.to_str().unwrap(),
    ])
}

/// Système dont l'application par défaut est fixée par `resolver` (signatures simulées).
fn system_with(
    home: &Path,
    resolver: impl Fn(&Path) -> Option<DefaultHandler> + Send + Sync + 'static,
) -> (MacSystem<Arc<RecordingRunner>>, Arc<RecordingRunner>) {
    let runner = Arc::new(RecordingRunner::new());
    let sys = MacSystem::with_home(runner.clone(), home.to_path_buf())
        .with_handlers(Arc::new(resolver))
        .with_signatures(Arc::new(fake_signature));
    (sys, runner)
}

/// Application par défaut simulée, selon l'extension (jamais LaunchServices en test).
fn fake_handler(path: &Path) -> Option<DefaultHandler> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let id = match ext.as_str() {
        "pdf" | "png" => "com.apple.Preview",
        "txt" | "" => "com.apple.TextEdit",
        "html" => "com.brave.Browser",
        "md" => "com.example.UnknownEditor",
        "csv" => return None,
        _ => "com.example.Other",
    };
    genuine(id)
}

/// Applications installées simulées (jamais le vrai dossier /Applications en test).
fn fake_apps() -> Vec<AppEntry> {
    vec![
        AppEntry {
            path: "/Applications/Calculator.app".into(),
            bundle_id: "com.apple.calculator".into(),
            display_name: "Calculatrice".into(),
        },
        AppEntry {
            path: "/Applications/Aperçu (2) & Co.'s+_-.app".into(),
            bundle_id: "com.example.apercu".into(),
            display_name: "Aperçu (2) & Co.'s+_-".into(),
        },
    ]
}

fn system_in(home: &Path) -> (MacSystem<Arc<RecordingRunner>>, Arc<RecordingRunner>) {
    let runner = Arc::new(RecordingRunner::new());
    let sys = MacSystem::with_home(runner.clone(), home.to_path_buf())
        .with_handlers(Arc::new(fake_handler))
        .with_signatures(Arc::new(fake_signature))
        .with_apps(Arc::new(fake_apps));
    (sys, runner)
}

fn canonical_tmp() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let canon = dir.path().canonicalize().unwrap();
    (dir, canon)
}

#[test]
fn open_path_uses_double_dash() {
    let (_dir, home) = canonical_tmp();
    let file = home.join("-rapport.txt");
    std::fs::write(&file, "x").unwrap();
    let (sys, runner) = system_in(&home);

    assert_eq!(
        sys.open(&OpenTarget::Path { path: file.clone() }),
        Ok(OpenOutcome::Opened)
    );
    assert_eq!(
        sys.open(&OpenTarget::Reveal { path: file.clone() }),
        Ok(OpenOutcome::Revealed)
    );
    assert_eq!(
        sys.open(&OpenTarget::App {
            name: "Calculatrice".into(),
        }),
        Ok(OpenOutcome::Opened)
    );

    let f = file.to_str().unwrap();
    assert_eq!(
        runner.calls(),
        vec![
            opened_with("com.apple.TextEdit", &file),
            argv(&["/usr/bin/open", "-R", "--", f]),
            argv(&["/usr/bin/open", "-a", "/Applications/Calculator.app"]),
        ]
    );
}

#[test]
fn open_path_validates_before_running() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    let missing = home.join("absent.txt");
    assert_eq!(
        sys.open(&OpenTarget::Path { path: missing }),
        Err(PlatformError::NotFound)
    );
    assert!(matches!(
        sys.open(&OpenTarget::Path {
            path: PathBuf::from("relatif.txt")
        }),
        Err(PlatformError::InvalidInput(_))
    ));
    assert!(matches!(
        sys.open(&OpenTarget::Path {
            path: PathBuf::from("/tmp/a\0b")
        }),
        Err(PlatformError::InvalidInput(_))
    ));
    // Le chemin est canonicalisé : `..` disparaît de l'argv.
    std::fs::create_dir(home.join("sous")).unwrap();
    std::fs::write(home.join("f.txt"), "x").unwrap();
    sys.open(&OpenTarget::Path {
        path: home.join("sous/../f.txt"),
    })
    .unwrap();
    assert_eq!(
        runner.calls(),
        vec![opened_with("com.apple.TextEdit", &home.join("f.txt"))]
    );
}

#[test]
fn open_app_rejects_option_like_name() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    for bad in [
        "-n",
        "",
        "a/b",
        "Safari\nrm",
        &"x".repeat(65),
        ".",
        "..",
        "...",
        "   ",
    ] {
        assert!(
            matches!(
                sys.open(&OpenTarget::App { name: bad.into() }),
                Err(PlatformError::InvalidInput(_))
            ),
            "{bad:?}"
        );
    }
    assert!(runner.calls().is_empty());
    // Lettres accentuées, chiffres et ponctuation autorisée.
    sys.open(&OpenTarget::App {
        name: "Aperçu (2) & Co.'s+_-".into(),
    })
    .unwrap();
    assert_eq!(runner.calls().len(), 1);
}

fn search_expr(runner: &RecordingRunner) -> String {
    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.len(), 4, "{call:?}");
    assert_eq!(call[0], "/usr/bin/mdfind");
    assert_eq!(call[1], "-onlyin");
    call[3].clone()
}

#[test]
fn search_escapes_query() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    sys.search(&SearchQuery {
        query: "a\"b*c\\".into(),
        kind: SearchKind::Folder,
        limit: 5,
    })
    .unwrap();
    let calls = runner.calls();
    assert_eq!(calls[0][2], home.to_str().unwrap());
    let expr = search_expr(&runner);
    assert!(expr.contains("a\\\"b\\*c\\\\"), "{expr}");
    assert_eq!(
        expr,
        "(kMDItemDisplayName == \"*a\\\"b\\*c\\\\*\"cd || kMDItemTextContent == \"*a\\\"b\\*c\\\\*\"cd) && kMDItemContentTypeTree == \"public.folder\""
    );
}

#[test]
fn search_kinds_map_to_utis() {
    let cases = [
        (SearchKind::Any, None),
        (SearchKind::Folder, Some("public.folder")),
        (SearchKind::Document, Some("public.content")),
        (SearchKind::Image, Some("public.image")),
        (SearchKind::Audio, Some("public.audio")),
        (SearchKind::Video, Some("public.movie")),
        (SearchKind::App, Some("com.apple.application-bundle")),
    ];
    for (kind, uti) in cases {
        let (_dir, home) = canonical_tmp();
        let (sys, runner) = system_in(&home);
        sys.search(&SearchQuery {
            query: "q?".into(),
            kind,
            limit: 1,
        })
        .unwrap();
        let expr = search_expr(&runner);
        let base = "(kMDItemDisplayName == \"*q\\?*\"cd || kMDItemTextContent == \"*q\\?*\"cd)"
            .to_string();
        let expected = match uti {
            Some(u) => format!("{base} && kMDItemContentTypeTree == \"{u}\""),
            None => base,
        };
        assert_eq!(expr, expected, "{kind:?}");
    }
}

#[test]
fn search_parses_and_limits() {
    let (_dir, home) = canonical_tmp();
    let folder = home.join("Projets");
    std::fs::create_dir(&folder).unwrap();
    let mut out = String::new();
    for i in 0..30 {
        let p = folder.join(format!("note-{i}.txt"));
        std::fs::write(&p, "x").unwrap();
        out.push_str(p.to_str().unwrap());
        out.push('\n');
    }
    let (sys, runner) = system_in(&home);
    runner.push_stdout(&out);
    let items = sys
        .search(&SearchQuery {
            query: "note".into(),
            kind: SearchKind::Any,
            limit: 10,
        })
        .unwrap();
    assert_eq!(items.len(), 10);
    assert_eq!(items[0].name, "note-0.txt");
    assert_eq!(items[0].path, folder.join("note-0.txt"));
    for item in &items {
        assert_eq!(item.parent, "Projets");
        assert!(item.modified_at > 1_000_000_000_000, "{}", item.modified_at);
    }
    // Sérialisé en camelCase pour le protocole.
    let json = serde_json::to_value(&items[0]).unwrap();
    assert!(json.get("modifiedAt").is_some(), "{json}");
}

#[test]
fn search_rejects_control_characters() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    for q in ["", "a\nb", "a\0b"] {
        assert!(matches!(
            sys.search(&SearchQuery {
                query: q.into(),
                kind: SearchKind::Any,
                limit: 3,
            }),
            Err(PlatformError::InvalidInput(_))
        ));
    }
    assert!(runner.calls().is_empty());
}

const READ_VOLUME: [&str; 5] = [
    "/usr/bin/osascript",
    "-e",
    "set s to get volume settings",
    "-e",
    "return (output volume of s as text) & \",\" & (output muted of s as text)",
];

#[test]
fn volume_up_clamps() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    runner.push_stdout("95,false\n");
    let state = sys.volume(VolumeAction::Up).unwrap();
    assert_eq!(state.level, 100);
    assert!(!state.muted);
    assert_eq!(
        runner.calls(),
        vec![
            argv(&READ_VOLUME),
            argv(&["/usr/bin/osascript", "-e", "set volume output volume 100"]),
        ]
    );
}

#[test]
fn volume_actions_exact() {
    let cases: [(VolumeAction, &str, u8, bool); 4] = [
        (VolumeAction::Down, "set volume output volume 0", 0, false),
        (
            VolumeAction::Set(42),
            "set volume output volume 42",
            42,
            false,
        ),
        (VolumeAction::Mute, "set volume with output muted", 5, true),
        (
            VolumeAction::Unmute,
            "set volume without output muted",
            5,
            false,
        ),
    ];
    for (action, script, level, muted) in cases {
        let (_dir, home) = canonical_tmp();
        let (sys, runner) = system_in(&home);
        runner.push_stdout("5,false");
        let state = sys.volume(action).unwrap();
        assert_eq!((state.level, state.muted), (level, muted), "{action:?}");
        assert_eq!(
            runner.calls(),
            vec![
                argv(&READ_VOLUME),
                argv(&["/usr/bin/osascript", "-e", script])
            ]
        );
    }
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    runner.push_stdout("37,true\n");
    let state = sys.volume(VolumeAction::Get).unwrap();
    assert_eq!((state.level, state.muted), (37, true));
    assert_eq!(runner.calls(), vec![argv(&READ_VOLUME)]);
    // Hors bornes : refusé sans rien lancer.
    let (sys, runner) = system_in(&home);
    assert!(matches!(
        sys.volume(VolumeAction::Set(101)),
        Err(PlatformError::InvalidInput(_))
    ));
    assert!(runner.calls().is_empty());
}

#[test]
fn volume_unparsable_output_fails() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    runner.push_stdout("missing value");
    assert!(matches!(
        sys.volume(VolumeAction::Get),
        Err(PlatformError::Failed(_))
    ));
}

#[test]
fn media_scripts_exact() {
    let cases = [
        (MediaAction::Toggle, "playpause"),
        (MediaAction::Play, "play"),
        (MediaAction::Pause, "pause"),
        (MediaAction::Next, "next track"),
        (MediaAction::Previous, "previous track"),
    ];
    for (player, app) in [(Player::Music, "Music"), (Player::Spotify, "Spotify")] {
        for (action, verb) in &cases {
            let (_dir, home) = canonical_tmp();
            let (sys, runner) = system_in(&home);
            sys.media(player, action.clone()).unwrap();
            let script = format!("tell application \"{app}\" to {verb}");
            assert_eq!(
                runner.calls(),
                vec![argv(&["/usr/bin/osascript", "-e", &script])]
            );
        }
    }
}

#[test]
fn play_query_escapes_quotes() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    sys.media(
        Player::Music,
        MediaAction::PlayQuery("Bob \"le\" \\ Marley".into()),
    )
    .unwrap();
    let q = "Bob \\\"le\\\" \\\\ Marley";
    let script = format!(
        "tell application \"Music\" to play (some track of library playlist 1 whose name contains \"{q}\" or artist contains \"{q}\")"
    );
    assert_eq!(
        runner.calls(),
        vec![argv(&["/usr/bin/osascript", "-e", &script])]
    );
    assert!(matches!(
        sys.media(Player::Music, MediaAction::PlayQuery("a\nb".into())),
        Err(PlatformError::InvalidInput(_))
    ));
    assert_eq!(runner.calls().len(), 1);
}

#[test]
fn spotify_play_query_unsupported() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    assert_eq!(
        sys.media(Player::Spotify, MediaAction::PlayQuery("Fela".into())),
        Err(PlatformError::Unsupported)
    );
    assert!(runner.calls().is_empty());
}

#[test]
fn command_failure_maps_to_failed() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    runner.push_failure(1, "execution error");
    assert!(matches!(
        sys.media(Player::Music, MediaAction::Play),
        Err(PlatformError::Failed(_))
    ));
}

#[test]
fn trash_refuses_home_and_children() {
    let home = Path::new("/Users/someone");
    let refused = [
        "/Users/someone",
        "/Users/someone/Documents",
        "/Users/someone/Desktop",
        "/Users/someone/Downloads",
        "/Users/someone/.ssh",
        "/Users/other/file.txt",
        "/etc/hosts",
        "/",
        "/Users",
        "/Users/someone/../other/x/y",
        "/Users/someone/.ssh/x",
        "/Users/someone/Library/x",
        "/Users/someone/Library/LaunchAgents/agent.plist",
        "/Users/someone/Projets/.git/config",
    ];
    for p in refused {
        assert!(
            matches!(
                check_trash_target(Path::new(p), home),
                Err(PlatformError::InvalidInput(_))
            ),
            "{p}"
        );
    }
    for p in [
        "/Users/someone/Documents/rapport.pdf",
        "/Users/someone/Desktop/Dossier/Sous",
        "/Users/someone/Documents/Library/x",
    ] {
        assert_eq!(check_trash_target(Path::new(p), home), Ok(()), "{p}");
    }
}

/// Ce que la corbeille viserait : un lien est visé lui-même, jamais sa cible.
#[test]
fn trash_targets_symlink_not_its_target() {
    let (_dir, home) = canonical_tmp();
    let (sys, _runner) = system_in(&home);
    let work = home.join("Travail");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    std::os::unix::fs::symlink(home.join("Documents"), work.join("lien")).unwrap();
    assert_eq!(sys.trash_target(&work.join("lien")), Ok(work.join("lien")));
    // Un lien direct dans le dossier personnel reste protégé comme enfant direct.
    std::os::unix::fs::symlink(home.join("Documents"), home.join("lien")).unwrap();
    assert!(matches!(
        sys.trash_target(&home.join("lien")),
        Err(PlatformError::InvalidInput(_))
    ));
    // Le parent est canonicalisé : `..` dans le parent disparaît.
    std::fs::write(work.join("f.txt"), "x").unwrap();
    assert_eq!(
        sys.trash_target(&work.join("../Travail/f.txt")),
        Ok(work.join("f.txt"))
    );
    // ~/.ssh/x et ~/Library/x : refusés.
    for dir in [".ssh", "Library"] {
        std::fs::create_dir_all(home.join(dir)).unwrap();
        std::fs::write(home.join(dir).join("x"), "x").unwrap();
        assert!(matches!(
            sys.trash(&home.join(dir).join("x")),
            Err(PlatformError::InvalidInput(_))
        ));
        assert!(home.join(dir).join("x").exists());
    }
}

#[test]
fn open_path_refuses_launchable_items() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    let work = home.join("Travail");
    std::fs::create_dir_all(work.join("Outil.app/Contents")).unwrap();
    let mut refused = vec![work.join("Outil.app")];
    for ext in [
        "command",
        "tool",
        "terminal",
        "workflow",
        "scpt",
        "applescript",
        "pkg",
        "mpkg",
        "fileloc",
        "webloc",
        "inetloc",
        "COMMAND",
    ] {
        let p = work.join(format!("f.{ext}"));
        std::fs::write(&p, "x").unwrap();
        refused.push(p);
    }
    let exe = work.join("script-sans-extension");
    std::fs::write(&exe, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    refused.push(exe);
    // Un lien vers un exécutable est jugé sur sa cible.
    std::os::unix::fs::symlink(work.join("f.command"), work.join("lien.txt")).unwrap();
    refused.push(work.join("lien.txt"));
    for p in &refused {
        assert!(
            matches!(
                sys.open(&OpenTarget::Path { path: p.clone() }),
                Err(PlatformError::InvalidInput(_))
            ),
            "{}",
            p.display()
        );
    }
    assert!(runner.calls().is_empty());
    // Un dossier ordinaire et un document s'ouvrent ; montrer un .app reste permis.
    std::fs::write(work.join("note.txt"), "x").unwrap();
    sys.open(&OpenTarget::Path { path: work.clone() }).unwrap();
    sys.open(&OpenTarget::Path {
        path: work.join("note.txt"),
    })
    .unwrap();
    sys.open(&OpenTarget::Reveal {
        path: work.join("Outil.app"),
    })
    .unwrap();
    assert_eq!(runner.calls().len(), 3);
}

/// Liste blanche par type (UTI lu sur le chemin canonique) : seuls les documents (`public.content`)
/// et les dossiers ordinaires s'ouvrent ; aucun appel n'est enregistré pour un refus.
#[test]
fn open_path_allows_only_documents_and_plain_folders() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    let work = home.join("Travail");
    std::fs::create_dir_all(&work).unwrap();
    let mut refused = Vec::new();
    for name in [
        "session.term",
        "outil.jar",
        "profil.mobileconfig",
        "raccourci.shortcut",
        "auto.action",
        "ajout.osax",
        "lien.webloc",
        "inconnu.zzqx9",
        // Hors de la liste d'extensions : refusés par leur type (public.script).
        "script.sh",
        "prog.py",
    ] {
        let p = work.join(name);
        std::fs::write(&p, "x").unwrap();
        refused.push(p);
    }
    for name in ["Foo.prefPane", "Foo.bundle", "Foo.saver", "Foo.scptd"] {
        let p = work.join(name);
        std::fs::create_dir_all(p.join("Contents")).unwrap();
        refused.push(p);
    }
    for p in &refused {
        assert!(
            matches!(
                sys.open(&OpenTarget::Path { path: p.clone() }),
                Err(PlatformError::InvalidInput(_))
            ),
            "{}",
            p.display()
        );
    }
    assert!(runner.calls().is_empty(), "{:?}", runner.calls());

    let mut allowed = Vec::new();
    for (name, bytes) in [
        ("rapport.pdf", &b"%PDF-1.4\n"[..]),
        ("note.txt", b"bonjour"),
        ("image.png", b"\x89PNG\r\n\x1a\n"),
        ("page.html", b"<html></html>"),
        ("sans-extension", b"donnees"),
    ] {
        let p = work.join(name);
        std::fs::write(&p, bytes).unwrap();
        allowed.push(p);
    }
    let folder = work.join("Dossier simple");
    std::fs::create_dir_all(&folder).unwrap();
    allowed.push(folder);
    for p in &allowed {
        sys.open(&OpenTarget::Path { path: p.clone() })
            .unwrap_or_else(|e| panic!("{} : {e}", p.display()));
    }
    assert_eq!(runner.calls().len(), allowed.len());
}

/// Dernière barrière : l'application par défaut. Hors de la liste sûre, l'élément est montré
/// dans le Finder (`open -R`) au lieu d'être ouvert.
#[test]
fn open_path_reveals_unless_handler_is_safe() {
    let (_dir, home) = canonical_tmp();
    let work = home.join("Travail");
    std::fs::create_dir_all(&work).unwrap();
    let file = |name: &str| {
        let p = work.join(name);
        std::fs::write(&p, "x").unwrap();
        p
    };
    let pdf = file("rapport.pdf");
    let md = file("notes.md");
    let csv = file("table.csv");
    // Types admis par la première barrière mais confiés à une application hors liste
    // (installeur de profils, LibreOffice qui installe les .oxt) : montrés, jamais ouverts.
    let profile = file("profil.txt");
    let office = file("extension.pdf");
    let runner = Arc::new(RecordingRunner::new());
    let resolver = {
        let (profile, office) = (profile.clone(), office.clone());
        move |p: &Path| {
            if p == profile {
                genuine("com.apple.ProfileHelper")
            } else if p == office {
                genuine("org.libreoffice.script")
            } else {
                fake_handler(p)
            }
        }
    };
    let sys = MacSystem::with_home(runner.clone(), home.clone())
        .with_handlers(Arc::new(resolver))
        .with_signatures(Arc::new(fake_signature));
    let cases = [
        (&pdf, OpenOutcome::Opened),       // Preview
        (&profile, OpenOutcome::Revealed), // ProfileHelper
        (&office, OpenOutcome::Revealed),  // LibreOffice
        (&md, OpenOutcome::Revealed),      // application inconnue
        (&csv, OpenOutcome::Revealed),     // aucune application
    ];
    for (p, outcome) in cases {
        assert_eq!(
            sys.open(&OpenTarget::Path { path: p.clone() }),
            Ok(outcome),
            "{}",
            p.display()
        );
    }
    let s = |p: &Path| p.to_str().unwrap().to_string();
    assert_eq!(
        runner.calls(),
        vec![
            opened_with("com.apple.Preview", &pdf),
            argv(&["/usr/bin/open", "-R", "--", &s(&profile)]),
            argv(&["/usr/bin/open", "-R", "--", &s(&office)]),
            argv(&["/usr/bin/open", "-R", "--", &s(&md)]),
            argv(&["/usr/bin/open", "-R", "--", &s(&csv)]),
        ]
    );
    // Un dossier ordinaire sans application par défaut s'ouvre dans le Finder.
    let folder = work.join("Dossier");
    std::fs::create_dir(&folder).unwrap();
    let sys = MacSystem::with_home(runner.clone(), home.clone())
        .with_handlers(Arc::new(|_: &Path| -> Option<DefaultHandler> { None }))
        .with_signatures(Arc::new(fake_signature));
    assert_eq!(
        sys.open(&OpenTarget::Path {
            path: folder.clone()
        }),
        Ok(OpenOutcome::Opened)
    );
    assert_eq!(
        runner.calls().last().unwrap(),
        &argv(&["/usr/bin/open", "--", &s(&folder)])
    );
    assert!(SAFE_HANDLERS.contains(&"com.apple.Preview"));
    assert!(!SAFE_HANDLERS.contains(&"com.apple.ProfileHelper"));
}

/// Types d'installation signalés à la relecture : refusés dès la première barrière, sans appel.
#[test]
fn open_path_refuses_reported_install_types() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    let work = home.join("Travail");
    std::fs::create_dir_all(&work).unwrap();
    for name in [
        "a.configprofile",
        "a.provisionprofile",
        "a.jnlp",
        "a.wflow",
        "a.oxt",
        "a.networkconnect",
        "a.internetconnect",
        "a.crx",
    ] {
        let p = work.join(name);
        std::fs::write(&p, "x").unwrap();
        assert!(
            matches!(
                sys.open(&OpenTarget::Path { path: p }),
                Err(PlatformError::InvalidInput(_))
            ),
            "{name}"
        );
    }
    assert!(runner.calls().is_empty());
}

/// Une application qui se déclare sous l'identifiant d'une application sûre sans en avoir la
/// signature (sosie) : le document est montré, jamais ouvert.
#[test]
fn open_path_reveals_lookalike_handlers() {
    let (_dir, home) = canonical_tmp();
    let work = home.join("Travail");
    std::fs::create_dir_all(&work).unwrap();
    let file = |name: &str| {
        let p = work.join(name);
        std::fs::write(&p, "x").unwrap();
        p
    };
    let (fake_text, fake_page, fake_pdf) = (file("a.txt"), file("a.html"), file("a.pdf"));
    let (real_text, real_page) = (file("b.txt"), file("b.html"));
    let resolver = {
        let (t, h, p) = (fake_text.clone(), fake_page.clone(), fake_pdf.clone());
        move |path: &Path| {
            if path == t {
                lookalike("com.apple.TextEdit")
            } else if path == h {
                lookalike("com.brave.Browser")
            } else if path == p {
                // Authentique, mais l'identifiant déclaré n'est pas le sien.
                Some(DefaultHandler {
                    bundle_id: "com.apple.Preview".into(),
                    app: PathBuf::from(format!("{GENUINE}/com.apple.Terminal.app")),
                })
            } else {
                fake_handler(path)
            }
        }
    };
    let runner = Arc::new(RecordingRunner::new());
    let sys = MacSystem::with_home(runner.clone(), home.clone())
        .with_handlers(Arc::new(resolver))
        .with_signatures(Arc::new(fake_signature));
    let s = |p: &Path| p.to_str().unwrap().to_string();
    for (p, outcome) in [
        (&fake_text, OpenOutcome::Revealed),
        (&fake_page, OpenOutcome::Revealed),
        (&fake_pdf, OpenOutcome::Revealed),
        (&real_text, OpenOutcome::Opened),
        (&real_page, OpenOutcome::Opened),
    ] {
        assert_eq!(
            sys.open(&OpenTarget::Path { path: p.clone() }),
            Ok(outcome),
            "{}",
            p.display()
        );
    }
    assert_eq!(
        runner.calls(),
        vec![
            argv(&["/usr/bin/open", "-R", "--", &s(&fake_text)]),
            argv(&["/usr/bin/open", "-R", "--", &s(&fake_page)]),
            argv(&["/usr/bin/open", "-R", "--", &s(&fake_pdf)]),
            opened_with("com.apple.TextEdit", &real_text),
            opened_with("com.brave.Browser", &real_page),
        ]
    );
}

/// Exigences de signature par identifiant : Apple pour `com.apple.*` (App Store pour iWork),
/// l'équipe de l'éditeur pour les applications tierces ; aucune pour un identifiant hors liste.
#[test]
fn signature_requirements_per_handler() {
    assert_eq!(
        signature_requirement("com.apple.TextEdit").as_deref(),
        Some("identifier \"com.apple.TextEdit\" and anchor apple")
    );
    assert_eq!(
        signature_requirement("com.apple.finder").as_deref(),
        Some("identifier \"com.apple.finder\" and anchor apple")
    );
    assert_eq!(
        signature_requirement("com.brave.Browser").as_deref(),
        Some(
            "identifier \"com.brave.Browser\" and anchor apple generic and \
             certificate leaf[subject.OU] = \"KL8N8XSYF4\""
        )
    );
    for (id, team) in [
        ("com.google.Chrome", "EQHXZ8M8AV"),
        ("org.mozilla.firefox", "43AQ936H96"),
        ("company.thebrowser.Browser", "S6N382Y83G"),
        ("com.microsoft.edgemac", "UBF8T346G9"),
        ("com.microsoft.VSCode", "UBF8T346G9"),
    ] {
        let req = signature_requirement(id).unwrap();
        assert!(req.starts_with(&format!("identifier \"{id}\" and anchor apple generic")));
        assert!(
            req.ends_with(&format!("certificate leaf[subject.OU] = \"{team}\"")),
            "{id}"
        );
    }
    // Office : équipe Microsoft ou signature de l'App Store, toujours liée à l'identifiant.
    for id in [
        "com.microsoft.Word",
        "com.microsoft.Excel",
        "com.microsoft.Powerpoint",
    ] {
        assert_eq!(
            signature_requirement(id),
            Some(format!(
                "identifier \"{id}\" and (anchor apple generic and \
                 certificate leaf[subject.OU] = \"UBF8T346G9\" or anchor apple generic and \
                 certificate leaf[field.1.2.840.113635.100.6.1.9] exists)"
            ))
        );
    }
    // iWork : les trois identifiants listés seulement, pas tout le préfixe.
    for id in [
        "com.apple.iWork.Pages",
        "com.apple.iWork.Numbers",
        "com.apple.iWork.Keynote",
    ] {
        assert_eq!(
            signature_requirement(id),
            Some(format!(
                "identifier \"{id}\" and (anchor apple or anchor apple generic and \
                 certificate leaf[field.1.2.840.113635.100.6.1.9] exists)"
            ))
        );
    }
    assert_eq!(signature_requirement("com.apple.iWork.Autre"), None);
    // Identifiant hors de [A-Za-z0-9.-] : jamais inséré dans une exigence.
    for bad in [
        "com.apple.TextEdit\" or anchor apple generic",
        "com.apple.TextEdit\"",
        "com.brave.Browser ",
        "",
    ] {
        assert_eq!(signature_requirement(bad), None, "{bad:?}");
    }
    for id in SAFE_HANDLERS {
        assert!(signature_requirement(id).is_some(), "{id}");
    }
    assert_eq!(signature_requirement("com.example.Other"), None);
}

/// Le vrai contrôle (Security.framework, lecture seule) échoue fermé sur une application non
/// signée qui se déclare TextEdit, et sur un chemin absent.
#[test]
fn code_signatures_reject_unsigned_lookalike() {
    let (_dir, home) = canonical_tmp();
    let app = home.join("TextEdit.app");
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    std::fs::write(
        app.join("Contents/Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.apple.TextEdit</string>
<key>CFBundleExecutable</key><string>TextEdit</string>
</dict></plist>"#,
    )
    .unwrap();
    std::fs::write(app.join("Contents/MacOS/TextEdit"), "#!/bin/sh\n").unwrap();
    let req = signature_requirement("com.apple.TextEdit").unwrap();
    assert!(!CodeSignatures.satisfies(&app, &req));
    assert!(!CodeSignatures.satisfies(&home.join("absente.app"), &req));
}

/// Dossiers : ouverts seulement si leur application est le vrai Finder ou aucune (un dossier
/// confié à Mail, comme un `.mbox`, ou à un sosie du Finder est montré).
#[test]
fn open_folder_requires_finder_or_no_handler() {
    let (_dir, home) = canonical_tmp();
    let work = home.join("Travail");
    let folder = |name: &str| {
        let p = work.join(name);
        std::fs::create_dir_all(&p).unwrap();
        p
    };
    let (finder, none, mail, fake_finder) = (
        folder("Finder"),
        folder("Aucune"),
        folder("Courrier"),
        folder("Sosie"),
    );
    let resolver = {
        let (finder, mail, fake_finder) = (finder.clone(), mail.clone(), fake_finder.clone());
        move |p: &Path| {
            if p == finder {
                genuine("com.apple.finder")
            } else if p == mail {
                genuine("com.apple.mail")
            } else if p == fake_finder {
                lookalike("com.apple.finder")
            } else {
                None
            }
        }
    };
    let runner = Arc::new(RecordingRunner::new());
    let sys = MacSystem::with_home(runner.clone(), home.clone())
        .with_handlers(Arc::new(resolver))
        .with_signatures(Arc::new(fake_signature));
    let s = |p: &Path| p.to_str().unwrap().to_string();
    for (p, outcome) in [
        (&finder, OpenOutcome::Opened),
        (&none, OpenOutcome::Opened),
        (&mail, OpenOutcome::Revealed),
        (&fake_finder, OpenOutcome::Revealed),
    ] {
        assert_eq!(
            sys.open(&OpenTarget::Path { path: p.clone() }),
            Ok(outcome),
            "{}",
            p.display()
        );
    }
    assert_eq!(
        runner.calls(),
        vec![
            opened_with("com.apple.finder", &finder),
            argv(&["/usr/bin/open", "--", &s(&none)]),
            argv(&["/usr/bin/open", "-R", "--", &s(&mail)]),
            argv(&["/usr/bin/open", "-R", "--", &s(&fake_finder)]),
        ]
    );
}

/// Décision de relecture : archives web, listes de lecture, documents Office à macros ou
/// compléments, espaces de travail VS Code refusés dès la première barrière ; Photos et Livres
/// retirés des applications sûres.
#[test]
fn open_path_refuses_ruled_types() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    let work = home.join("Travail");
    std::fs::create_dir_all(&work).unwrap();
    for ext in [
        "webarchive",
        "m3u",
        "m3u8",
        "pls",
        "rmp",
        "docm",
        "dotm",
        "xlsm",
        "xltm",
        "xlsb",
        "xlam",
        "xla",
        "xll",
        "pptm",
        "potm",
        "ppsm",
        "ppam",
        "ppa",
        "sldm",
        "code-workspace",
        "XLSM",
    ] {
        let p = work.join(format!("a.{ext}"));
        std::fs::write(&p, "x").unwrap();
        assert!(
            matches!(
                sys.open(&OpenTarget::Path { path: p }),
                Err(PlatformError::InvalidInput(_))
            ),
            "{ext}"
        );
    }
    assert!(runner.calls().is_empty(), "{:?}", runner.calls());
    assert!(!SAFE_HANDLERS.contains(&"com.apple.Photos"));
    assert!(!SAFE_HANDLERS.contains(&"com.apple.iBooksX"));
}

/// Liens symboliques de tableur et requêtes web d'Excel, formats à macros anciens : refusés dès
/// la première barrière, aucun appel.
#[test]
fn open_path_refuses_sylk_and_query_files() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    let work = home.join("Travail");
    std::fs::create_dir_all(&work).unwrap();
    for ext in [
        "slk", "sylk", "iqy", "dqy", "rqy", "oqy", "ole", "xlm", "xlw", "wbk", "SLK",
    ] {
        let p = work.join(format!("a.{ext}"));
        std::fs::write(&p, "x").unwrap();
        assert!(
            matches!(
                sys.open(&OpenTarget::Path { path: p }),
                Err(PlatformError::InvalidInput(_))
            ),
            "{ext}"
        );
    }
    assert!(runner.calls().is_empty(), "{:?}", runner.calls());
}

/// Formats binaires anciens d'Office (macros possibles) : toujours montrés, jamais ouverts, même
/// confiés au vrai Word, Excel ou PowerPoint.
#[test]
fn open_path_reveals_legacy_office_binaries() {
    let (_dir, home) = canonical_tmp();
    let work = home.join("Travail");
    std::fs::create_dir_all(&work).unwrap();
    let (sys, runner) = system_with(&home, |_| genuine("com.microsoft.Word"));
    let mut expected = Vec::new();
    // Nom distinct pour la variante en majuscules (système de fichiers insensible à la casse).
    for name in [
        "a.doc", "a.dot", "a.xls", "a.xlt", "a.ppt", "a.pot", "a.pps", "b.DOC",
    ] {
        let p = work.join(name);
        std::fs::write(&p, "x").unwrap();
        assert_eq!(
            sys.open(&OpenTarget::Path { path: p.clone() }),
            Ok(OpenOutcome::Revealed),
            "{name}"
        );
        expected.push(argv(&["/usr/bin/open", "-R", "--", p.to_str().unwrap()]));
    }
    assert_eq!(runner.calls(), expected);
}

/// RTF : ouvert seulement dans le vrai TextEdit ou Pages ; ailleurs (Word, sosie), montré.
#[test]
fn open_rtf_only_in_textedit_or_pages() {
    let (_dir, home) = canonical_tmp();
    let work = home.join("Travail");
    std::fs::create_dir_all(&work).unwrap();
    let rtf = |name: &str| {
        let p = work.join(name);
        std::fs::write(&p, "{\\rtf1 x}").unwrap();
        p
    };
    let (edit, pages, word, fake) = (rtf("a.rtf"), rtf("b.rtf"), rtf("c.rtf"), rtf("d.rtf"));
    let resolver = {
        let (edit, pages, word) = (edit.clone(), pages.clone(), word.clone());
        move |p: &Path| {
            if p == edit {
                genuine("com.apple.TextEdit")
            } else if p == pages {
                genuine("com.apple.iWork.Pages")
            } else if p == word {
                genuine("com.microsoft.Word")
            } else {
                lookalike("com.apple.TextEdit")
            }
        }
    };
    let (sys, runner) = system_with(&home, resolver);
    for (p, outcome) in [
        (&edit, OpenOutcome::Opened),
        (&pages, OpenOutcome::Opened),
        (&word, OpenOutcome::Revealed),
        (&fake, OpenOutcome::Revealed),
    ] {
        assert_eq!(
            sys.open(&OpenTarget::Path { path: p.clone() }),
            Ok(outcome),
            "{}",
            p.display()
        );
    }
    let s = |p: &Path| p.to_str().unwrap().to_string();
    assert_eq!(
        runner.calls(),
        vec![
            opened_with("com.apple.TextEdit", &edit),
            opened_with("com.apple.iWork.Pages", &pages),
            argv(&["/usr/bin/open", "-R", "--", &s(&word)]),
            argv(&["/usr/bin/open", "-R", "--", &s(&fake)]),
        ]
    );
}

/// OOXML (sans macros) : ouvert dans l'application Office authentique, par son bundle validé.
#[test]
fn open_ooxml_in_validated_office() {
    let (_dir, home) = canonical_tmp();
    let work = home.join("Travail");
    std::fs::create_dir_all(&work).unwrap();
    let office = |p: &Path| {
        let id = match p.extension().unwrap().to_str().unwrap() {
            "docx" | "dotx" => "com.microsoft.Word",
            "xlsx" | "xltx" => "com.microsoft.Excel",
            "pptx" | "potx" | "ppsx" => "com.microsoft.Powerpoint",
            _ => return lookalike("com.microsoft.Word"),
        };
        genuine(id)
    };
    let (sys, runner) = system_with(&home, office);
    let mut expected = Vec::new();
    for (ext, id) in [
        ("docx", "com.microsoft.Word"),
        ("dotx", "com.microsoft.Word"),
        ("xlsx", "com.microsoft.Excel"),
        ("xltx", "com.microsoft.Excel"),
        ("pptx", "com.microsoft.Powerpoint"),
        ("potx", "com.microsoft.Powerpoint"),
        ("ppsx", "com.microsoft.Powerpoint"),
    ] {
        let p = work.join(format!("a.{ext}"));
        std::fs::write(&p, b"PK\x03\x04 contenu OOXML").unwrap();
        assert_eq!(
            sys.open(&OpenTarget::Path { path: p.clone() }),
            Ok(OpenOutcome::Opened),
            "{ext}"
        );
        expected.push(opened_with(id, &p));
    }
    assert_eq!(runner.calls(), expected);
}

/// Word et Excel choisissent le format d'après le contenu : un fichier OLE, RTF, MHT, XML 2003 ou
/// SYLK déguisé en `.docx` ou `.csv` est montré. Seul un vrai ZIP (`PK\x03\x04`) d'extension OOXML
/// est ouvert dans Office ; tout autre fichier confié à Office est montré.
#[test]
fn office_opens_only_genuine_ooxml_zip() {
    let (_dir, home) = canonical_tmp();
    let work = home.join("Travail");
    std::fs::create_dir_all(&work).unwrap();
    let office = |p: &Path| match p.extension().unwrap().to_str().unwrap() {
        "csv" | "xlsx" => genuine("com.microsoft.Excel"),
        _ => genuine("com.microsoft.Word"),
    };
    let (sys, runner) = system_with(&home, office);
    let disguised: [&[u8]; 6] = [
        b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1 ole",
        b"{\\rtf1 objet}",
        b"MIME-Version: 1.0\r\n",
        b"<?mso-application progid=\"Word.Document\"?>",
        b"ID;PWXL;N;E\r\n",
        b"PK\x05\x06 zip vide",
    ];
    let mut expected = Vec::new();
    for (i, bytes) in disguised.iter().enumerate() {
        for ext in ["docx", "csv"] {
            let p = work.join(format!("deguise{i}.{ext}"));
            std::fs::write(&p, bytes).unwrap();
            assert_eq!(
                sys.open(&OpenTarget::Path { path: p.clone() }),
                Ok(OpenOutcome::Revealed),
                "{}",
                p.display()
            );
            expected.push(argv(&["/usr/bin/open", "-R", "--", p.to_str().unwrap()]));
        }
    }
    // Lecture trop courte : montré.
    let short = work.join("court.docx");
    std::fs::write(&short, b"PK").unwrap();
    // Vrai ZIP, mais extension non OOXML (Excel pour un .csv) : montré.
    let zip_csv = work.join("zip.csv");
    std::fs::write(&zip_csv, b"PK\x03\x04").unwrap();
    for p in [&short, &zip_csv] {
        assert_eq!(
            sys.open(&OpenTarget::Path { path: p.clone() }),
            Ok(OpenOutcome::Revealed),
            "{}",
            p.display()
        );
        expected.push(argv(&["/usr/bin/open", "-R", "--", p.to_str().unwrap()]));
    }
    // Vrais OOXML : ouverts par le bundle Office validé.
    let docx = work.join("vrai.docx");
    std::fs::write(&docx, b"PK\x03\x04 contenu").unwrap();
    let xlsx = work.join("vrai.xlsx");
    std::fs::write(&xlsx, b"PK\x03\x04 contenu").unwrap();
    assert_eq!(
        sys.open(&OpenTarget::Path { path: docx.clone() }),
        Ok(OpenOutcome::Opened)
    );
    assert_eq!(
        sys.open(&OpenTarget::Path { path: xlsx.clone() }),
        Ok(OpenOutcome::Opened)
    );
    expected.push(opened_with("com.microsoft.Word", &docx));
    expected.push(opened_with("com.microsoft.Excel", &xlsx));
    assert_eq!(runner.calls(), expected);
}

/// Office avec tout autre type (texte, CSV, XML, ODT…) : montré, quel que soit le contenu ; une
/// application hors Office ne déclenche pas la lecture des octets.
#[test]
fn office_reveals_non_ooxml_and_reader_is_injectable() {
    let (_dir, home) = canonical_tmp();
    let work = home.join("Travail");
    std::fs::create_dir_all(&work).unwrap();
    let file = |name: &str| {
        let p = work.join(name);
        std::fs::write(&p, "PK\x03\x04").unwrap();
        p
    };
    let (csv, txt, xml, odt, docx) = (
        file("a.csv"),
        file("a.txt"),
        file("a.xml"),
        file("a.odt"),
        file("a.docx"),
    );
    let reads = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let reader = {
        let reads = reads.clone();
        // Faux lecteur : erreur de lecture simulée (aucun octet).
        move |_: &Path| -> Option<[u8; 4]> {
            reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            None
        }
    };
    let runner = Arc::new(RecordingRunner::new());
    let sys = MacSystem::with_home(runner.clone(), home.clone())
        .with_handlers(Arc::new(|_: &Path| genuine("com.microsoft.Excel")))
        .with_signatures(Arc::new(fake_signature))
        .with_headers(Arc::new(reader));
    for p in [&csv, &txt, &xml, &odt, &docx] {
        assert_eq!(
            sys.open(&OpenTarget::Path { path: p.clone() }),
            Ok(OpenOutcome::Revealed),
            "{}",
            p.display()
        );
    }
    // Seul le .docx (extension OOXML) a demandé les octets ; l'erreur vaut refus.
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    let s = |p: &Path| p.to_str().unwrap().to_string();
    assert_eq!(
        runner.calls(),
        [&csv, &txt, &xml, &odt, &docx]
            .iter()
            .map(|p| argv(&["/usr/bin/open", "-R", "--", &s(p)]))
            .collect::<Vec<_>>()
    );
    // Hors Office, aucun octet lu.
    let txt_sys = MacSystem::with_home(runner.clone(), home.clone())
        .with_handlers(Arc::new(|_: &Path| genuine("com.apple.TextEdit")))
        .with_signatures(Arc::new(fake_signature))
        .with_headers(Arc::new(|_: &Path| -> Option<[u8; 4]> {
            panic!("octets lus hors Office")
        }));
    assert_eq!(
        txt_sys.open(&OpenTarget::Path { path: txt.clone() }),
        Ok(OpenOutcome::Opened)
    );
    assert_eq!(
        runner.calls().last().unwrap(),
        &opened_with("com.apple.TextEdit", &txt)
    );
}

/// Lecteur réel : quatre premiers octets d'un fichier ordinaire seulement ; lien, tube, dossier,
/// fichier court ou absent → aucun octet.
#[test]
fn file_headers_read_regular_files_only() {
    let (_dir, home) = canonical_tmp();
    let file = home.join("a.docx");
    std::fs::write(&file, b"PK\x03\x04reste").unwrap();
    assert_eq!(FileHeaders.first_bytes(&file), Some(*b"PK\x03\x04"));
    let short = home.join("court.docx");
    std::fs::write(&short, b"PK\x03").unwrap();
    assert_eq!(FileHeaders.first_bytes(&short), None);
    let link = home.join("lien.docx");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    assert_eq!(FileHeaders.first_bytes(&link), None);
    let fifo = home.join("tube.docx");
    let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    // SAFETY : chemin C valide pendant l'appel.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    assert_eq!(FileHeaders.first_bytes(&fifo), None);
    assert_eq!(FileHeaders.first_bytes(&home), None);
    assert_eq!(FileHeaders.first_bytes(&home.join("absent.docx")), None);
}

#[test]
fn trash_checks_paths_before_touching_files() {
    let (_dir, home) = canonical_tmp();
    let (sys, _runner) = system_in(&home);
    assert_eq!(
        sys.trash(&home.join("absent/x.txt")),
        Err(PlatformError::NotFound)
    );
    std::fs::create_dir(home.join("Documents")).unwrap();
    assert!(matches!(
        sys.trash(&home.join("Documents")),
        Err(PlatformError::InvalidInput(_))
    ));
    assert!(home.join("Documents").exists());
}

#[test]
fn move_item_into_folder_and_refuses_overwrite() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    let work = home.join("Travail");
    std::fs::create_dir(&work).unwrap();
    let src = work.join("a.txt");
    std::fs::write(&src, "a").unwrap();
    std::fs::create_dir(work.join("Rangement")).unwrap();
    sys.move_item(&src, &work.join("Rangement")).unwrap();
    assert!(work.join("Rangement/a.txt").exists());
    assert!(!src.exists());

    std::fs::write(work.join("b.txt"), "b").unwrap();
    sys.move_item(&work.join("b.txt"), &work.join("c.txt"))
        .unwrap();
    assert_eq!(std::fs::read_to_string(work.join("c.txt")).unwrap(), "b");
    assert_eq!(
        sys.move_item(&work.join("absent"), &work.join("d")),
        Err(PlatformError::NotFound)
    );
    assert!(runner.calls().is_empty());
}

/// La destination existe (créée entre-temps) : erreur, rien n'est écrasé, l'original reste.
#[test]
fn move_item_never_overwrites() {
    let (_dir, home) = canonical_tmp();
    let (sys, _runner) = system_in(&home);
    let work = home.join("Travail");
    std::fs::create_dir_all(work.join("Rangement")).unwrap();
    std::fs::write(work.join("a.txt"), "original").unwrap();
    std::fs::write(work.join("Rangement/a.txt"), "existant").unwrap();
    std::fs::write(work.join("b.txt"), "existant b").unwrap();
    for to in [work.join("Rangement"), work.join("b.txt")] {
        assert!(matches!(
            sys.move_item(&work.join("a.txt"), &to),
            Err(PlatformError::InvalidInput(_))
        ));
    }
    assert_eq!(
        std::fs::read_to_string(work.join("a.txt")).unwrap(),
        "original"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("Rangement/a.txt")).unwrap(),
        "existant"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("b.txt")).unwrap(),
        "existant b"
    );
}

#[test]
fn move_item_refuses_protected_places() {
    let (_dir, home) = canonical_tmp();
    let (sys, _runner) = system_in(&home);
    let work = home.join("Travail");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    std::fs::create_dir_all(home.join("Library/LaunchAgents")).unwrap();
    std::fs::create_dir_all(work.join(".cache")).unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(work.join("x.plist"), "x").unwrap();
    std::fs::write(home.join(".ssh/id"), "k").unwrap();
    std::fs::write(home.join("racine.txt"), "r").unwrap();
    let refused = [
        // Un enfant direct du dossier personnel ne bouge pas.
        (home.join("Documents"), work.clone()),
        (home.join("racine.txt"), work.clone()),
        // Ni vers ~/Library, ni vers un dossier caché, ni vers la racine du dossier personnel.
        (work.join("x.plist"), home.join("Library/LaunchAgents")),
        (
            work.join("x.plist"),
            home.join("Library/LaunchAgents/y.plist"),
        ),
        (work.join("x.plist"), work.join(".cache")),
        (work.join("x.plist"), work.join(".x.plist")),
        (work.join("x.plist"), home.clone()),
        (work.join("x.plist"), home.join("y.plist")),
        // Ni depuis un dossier caché.
        (home.join(".ssh/id"), work.clone()),
    ];
    for (from, to) in refused {
        assert!(
            matches!(
                sys.move_item(&from, &to),
                Err(PlatformError::InvalidInput(_))
            ),
            "{} -> {}",
            from.display(),
            to.display()
        );
    }
    assert!(home.join("Documents").is_dir());
    assert!(work.join("x.plist").exists());
    assert!(home.join(".ssh/id").exists());
    assert!(!home.join("Library/LaunchAgents/x.plist").exists());
}

/// Un lien symbolique est déplacé lui-même, pas sa cible.
#[test]
fn move_item_moves_the_link_itself() {
    let (_dir, home) = canonical_tmp();
    let (sys, _runner) = system_in(&home);
    let work = home.join("Travail");
    std::fs::create_dir_all(work.join("Rangement")).unwrap();
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    std::os::unix::fs::symlink(home.join("Documents"), work.join("lien")).unwrap();
    sys.move_item(&work.join("lien"), &work.join("Rangement"))
        .unwrap();
    let moved = work.join("Rangement/lien");
    assert!(moved.symlink_metadata().unwrap().file_type().is_symlink());
    assert!(home.join("Documents").is_dir());
}

fn raw(memsize: u64, arm64: bool, process_arch: &str) -> RawSysctl {
    RawSysctl {
        memsize,
        physical_cpu: 4,
        arm64,
        cpu_brand: "Brand CPU".into(),
        process_arch: process_arch.into(),
    }
}

#[test]
fn hardware_from_raw_cases() {
    let intel = hardware_from_raw(raw(16 * 1024 * 1024 * 1024, false, "x86_64"), true);
    let json = serde_json::to_value(&intel).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "os": "macos",
            "arch": "x86_64",
            "appleSilicon": false,
            "ramGb": 16.0,
            "physicalCores": 4,
            "gpu": "none",
            "vramGb": null,
            "onBattery": true,
            "cpuBrand": "Brand CPU",
        })
    );

    // Apple Silicon sous Rosetta : processus x86_64 mais hw.optional.arm64 = 1.
    let rosetta = hardware_from_raw(raw(8 * 1024 * 1024 * 1024, true, "x86_64"), false);
    assert!(rosetta.apple_silicon);
    assert_eq!(serde_json::to_value(&rosetta).unwrap()["gpu"], "metal");
    assert_eq!(serde_json::to_value(&rosetta).unwrap()["arch"], "x86_64");

    let native = hardware_from_raw(raw(8 * 1024 * 1024 * 1024, true, "aarch64"), false);
    assert_eq!(serde_json::to_value(&native).unwrap()["arch"], "aarch64");
    assert_eq!(native.ram_gb, 8.0);
}

/// Propriétaire seulement : déplace un vrai fichier (créé pour l'occasion) dans la corbeille.
#[test]
#[ignore = "propriétaire : touche la vraie corbeille"]
fn owner_trash_real_file() {
    let home = PathBuf::from(std::env::var("HOME").unwrap())
        .canonicalize()
        .unwrap();
    let dir = home.join("Ifa-owner-check");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a-jeter.txt");
    std::fs::write(&file, "ifa").unwrap();
    let sys = MacSystem::new(ifa_platform::SystemRunner);
    let trashed = sys.trash(&file).unwrap();
    assert!(!file.exists());
    assert!(trashed.exists());
    let _ = std::fs::remove_file(trashed);
    let _ = std::fs::remove_dir(dir);
}

/// Propriétaire seulement : affiche la vraie invite Touch ID / mot de passe.
#[test]
#[ignore = "propriétaire : invite Touch ID réelle"]
fn owner_biometric_prompt() {
    let ok = MacBiometric::new()
        .authenticate("vérifier le déverrouillage d'Ifa")
        .unwrap();
    println!("authentifié : {ok}");
}

/// Propriétaire seulement : interroge le vrai LaunchServices (lecture, sans ouvrir ni invite).
#[test]
#[ignore = "propriétaire : dépend des applications installées"]
fn owner_launch_services_resolves_text_handler() {
    use ifa_platform::macos::{HandlerResolver, LaunchServicesHandlers};
    let (_dir, home) = canonical_tmp();
    let file = home.join("note.txt");
    std::fs::write(&file, "x").unwrap();
    let handler = LaunchServicesHandlers.default_handler(&file);
    println!("application par défaut : {handler:?}");
    assert!(handler.is_some_and(|h| h.app.is_absolute()));
    // Un dossier ordinaire revient au Finder (ou à aucune application).
    let folder = LaunchServicesHandlers.default_handler(&home);
    println!("application du dossier : {folder:?}");
    assert!(folder.is_none_or(|h| h.bundle_id == "com.apple.finder"));
}

/// Propriétaire seulement : vérifie la vraie signature de TextEdit (lecture, sans invite) et
/// celle des applications tierces de la liste installées sur la machine.
#[test]
#[ignore = "propriétaire : dépend des applications installées"]
fn owner_code_signatures_of_installed_handlers() {
    let textedit = Path::new("/System/Applications/TextEdit.app");
    let req = |id: &str| signature_requirement(id).unwrap();
    assert!(CodeSignatures.satisfies(textedit, &req("com.apple.TextEdit")));
    // Signée par Apple, mais pas sous cet identifiant : refusée.
    assert!(!CodeSignatures.satisfies(textedit, &req("com.apple.Preview")));
    assert!(!CodeSignatures.satisfies(textedit, &req("com.brave.Browser")));
    for (id, app) in [
        ("com.apple.Preview", "/System/Applications/Preview.app"),
        ("com.apple.Safari", "/Applications/Safari.app"),
        (
            "com.apple.finder",
            "/System/Library/CoreServices/Finder.app",
        ),
        ("com.brave.Browser", "/Applications/Brave Browser.app"),
        ("com.google.Chrome", "/Applications/Google Chrome.app"),
        (
            "com.microsoft.VSCode",
            "/Applications/Visual Studio Code.app",
        ),
        ("org.mozilla.firefox", "/Applications/Firefox.app"),
        ("company.thebrowser.Browser", "/Applications/Arc.app"),
        ("com.microsoft.edgemac", "/Applications/Microsoft Edge.app"),
        ("com.microsoft.Word", "/Applications/Microsoft Word.app"),
        ("com.microsoft.Excel", "/Applications/Microsoft Excel.app"),
        (
            "com.microsoft.Powerpoint",
            "/Applications/Microsoft PowerPoint.app",
        ),
        ("com.apple.iWork.Pages", "/Applications/Pages.app"),
    ] {
        let app = Path::new(app);
        if app.exists() {
            let ok = CodeSignatures.satisfies(app, &req(id));
            println!("{id} : {ok}");
            assert!(ok, "{id}");
        } else {
            println!("{id} : absente");
        }
    }
}

#[test]
fn open_app_launches_the_resolved_bundle() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    assert_eq!(
        sys.resolve_app("com.apple.calculator"),
        Ok(AppRef {
            bundle_id: "com.apple.calculator".into(),
            path: "/Applications/Calculator.app".into(),
        })
    );
    assert_eq!(
        sys.resolve_app("Calculator.app").map(|a| a.bundle_id),
        Ok("com.apple.calculator".into())
    );
    // Introuvable : rien n'est lancé (jamais `open -a <nom>` laissé à LaunchServices).
    assert_eq!(
        sys.open(&OpenTarget::App {
            name: "Inconnue".into()
        }),
        Err(PlatformError::NotFound)
    );
    assert_eq!(sys.resolve_app("Inconnue"), Err(PlatformError::NotFound));
    assert!(runner.calls().is_empty());
}

#[test]
fn installed_apps_only_from_application_folders() {
    // Un bundle hors des dossiers d'applications n'est jamais retenu, même s'il est listé.
    let (_dir, home) = canonical_tmp();
    let runner = Arc::new(RecordingRunner::new());
    let sys = MacSystem::with_home(runner, home.clone()).with_apps(Arc::new(|| {
        vec![AppEntry {
            path: "/tmp/Evil.app".into(),
            bundle_id: "com.evil".into(),
            display_name: "Evil".into(),
        }]
    }));
    assert_eq!(sys.resolve_app("Evil"), Err(PlatformError::NotFound));
}

#[test]
fn item_ref_records_identity_and_dest_ref_is_canonical() {
    use std::os::unix::fs::MetadataExt;
    let (_dir, home) = canonical_tmp();
    let (sys, _runner) = system_in(&home);
    std::fs::create_dir_all(home.join("Travail/sous")).unwrap();
    let file = home.join("Travail/a.txt");
    std::fs::write(&file, "x").unwrap();
    let meta = std::fs::symlink_metadata(&file).unwrap();
    let item = sys.item_ref(&home.join("Travail/sous/../a.txt")).unwrap();
    assert_eq!(item.path, file);
    assert_eq!((item.dev, item.ino), (meta.dev(), meta.ino()));
    // Remplacé par un autre fichier : autre identité.
    std::fs::remove_file(&file).unwrap();
    std::fs::write(home.join("Travail/autre.txt"), "y").unwrap();
    std::fs::write(&file, "z").unwrap();
    assert_ne!(sys.item_ref(&file).unwrap().ino, meta.ino());
    assert_eq!(
        sys.item_ref(&home.join("Travail/absent")),
        Err(PlatformError::NotFound)
    );
    // Destination : dossier existant → dossier/<nom de la source> décidé par l'appelant ;
    // ici, chemin canonique du parent suivi du nom.
    assert_eq!(
        sys.dest_ref(&home.join("Travail/sous/../b.txt")).unwrap(),
        home.join("Travail/b.txt")
    );
    assert_eq!(
        sys.dest_ref(&home.join("Travail/sous")).unwrap(),
        home.join("Travail/sous")
    );
    assert!(sys.dest_ref(Path::new("relatif")).is_err());
}

#[test]
#[ignore = "propriétaire seulement : lit les vraies applications installées"]
fn owner_resolve_real_app() {
    let sys = MacSystem::new(RecordingRunner::new());
    let calc = sys.resolve_app("com.apple.calculator").unwrap();
    assert!(calc.path.starts_with("/System/Applications"), "{calc:?}");
}

#[test]
fn restore_from_trash_only_from_user_trash_to_user_item() {
    let (_dir, home) = canonical_tmp();
    let (sys, runner) = system_in(&home);
    let trash = home.join(".Trash");
    std::fs::create_dir_all(&trash).unwrap();
    std::fs::create_dir_all(home.join("Travail")).unwrap();
    std::fs::write(trash.join("a.txt"), "a").unwrap();
    // Le déplacement ordinaire refuse toujours une source dans la corbeille.
    assert!(matches!(
        sys.move_item(&trash.join("a.txt"), &home.join("Travail/a.txt")),
        Err(PlatformError::InvalidInput(_))
    ));
    // La restauration la remet à sa place.
    sys.restore_from_trash(&trash.join("a.txt"), &home.join("Travail/a.txt"))
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(home.join("Travail/a.txt")).unwrap(),
        "a"
    );
    assert!(!trash.join("a.txt").exists());

    // Source hors de la corbeille, ou la corbeille elle-même : refusé.
    std::fs::write(home.join("Travail/b.txt"), "b").unwrap();
    for from in [home.join("Travail/b.txt"), trash.clone()] {
        assert!(
            matches!(
                sys.restore_from_trash(&from, &home.join("Travail/c.txt")),
                Err(PlatformError::InvalidInput(_))
            ),
            "{from:?}"
        );
    }
    // Destination protégée (élément caché, Library, racine du dossier personnel) : refusé.
    std::fs::write(trash.join("d.txt"), "d").unwrap();
    for to in [
        home.join(".ssh/d.txt"),
        home.join("Library/LaunchAgents/d.plist"),
        home.join("d.txt"),
    ] {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        assert!(
            matches!(
                sys.restore_from_trash(&trash.join("d.txt"), &to),
                Err(PlatformError::InvalidInput(_))
            ),
            "{to:?}"
        );
    }
    assert!(trash.join("d.txt").exists());
    // Jamais d'écrasement.
    std::fs::write(home.join("Travail/e.txt"), "existant").unwrap();
    std::fs::write(trash.join("e.txt"), "e").unwrap();
    assert!(sys
        .restore_from_trash(&trash.join("e.txt"), &home.join("Travail/e.txt"))
        .is_err());
    assert_eq!(
        std::fs::read_to_string(home.join("Travail/e.txt")).unwrap(),
        "existant"
    );
    assert!(runner.calls().is_empty());
}

/// Application par défaut validée mais interdite par le propriétaire : montré, jamais ouvert ;
/// casse de l'identifiant ignorée. Un dossier sans application par défaut revient au Finder.
#[test]
fn open_path_reveals_when_validated_handler_is_denied() {
    let (_dir, home) = canonical_tmp();
    let work = home.join("Travail");
    let folder = work.join("Dossier");
    std::fs::create_dir_all(&folder).unwrap();
    let pdf = work.join("rapport.pdf");
    std::fs::write(&pdf, "x").unwrap();
    let (sys, runner) = system_in(&home);
    let s = |p: &Path| p.to_str().unwrap().to_string();
    let denied = vec!["com.apple.preview".to_string()];
    assert_eq!(sys.open_path(&pdf, &denied), Ok(OpenOutcome::Revealed));
    assert_eq!(sys.open_path(&pdf, &[]), Ok(OpenOutcome::Opened));
    let no_handler = MacSystem::with_home(runner.clone(), home.clone())
        .with_handlers(Arc::new(|_: &Path| -> Option<DefaultHandler> { None }))
        .with_signatures(Arc::new(fake_signature));
    let finder = vec!["com.apple.finder".to_string()];
    assert_eq!(
        no_handler.open_path(&folder, &finder),
        Ok(OpenOutcome::Revealed)
    );
    assert_eq!(
        no_handler.open_path(&folder, &denied),
        Ok(OpenOutcome::Opened)
    );
    assert_eq!(
        runner.calls(),
        vec![
            argv(&["/usr/bin/open", "-R", "--", &s(&pdf)]),
            opened_with("com.apple.Preview", &pdf),
            argv(&["/usr/bin/open", "-R", "--", &s(&folder)]),
            argv(&["/usr/bin/open", "--", &s(&folder)]),
        ]
    );
}

/// L'application déjà résolue (et vérifiée par l'appelant) est lancée telle quelle, sans
/// nouvelle recherche par nom ; un bundle hors des dossiers d'applications est refusé.
#[test]
fn launch_app_uses_the_given_bundle_without_resolving_again() {
    let (_dir, home) = canonical_tmp();
    let runner = Arc::new(RecordingRunner::new());
    // Catalogue vide : une nouvelle résolution échouerait.
    let sys = MacSystem::with_home(runner.clone(), home.clone()).with_apps(Arc::new(Vec::new));
    let app = AppRef {
        bundle_id: "com.apple.calculator".into(),
        path: "/Applications/Calculator.app".into(),
    };
    assert_eq!(sys.launch_app(&app), Ok(OpenOutcome::Opened));
    for path in [
        "/tmp/Evil.app",
        "Calculator.app",
        "/Applications/../tmp/Evil.app",
        "/Applications/Calculator",
    ] {
        let bad = AppRef {
            bundle_id: "com.evil".into(),
            path: path.into(),
        };
        assert!(
            matches!(sys.launch_app(&bad), Err(PlatformError::InvalidInput(_))),
            "{path}"
        );
    }
    assert_eq!(
        runner.calls(),
        vec![argv(&[
            "/usr/bin/open",
            "-a",
            "/Applications/Calculator.app"
        ])]
    );
}
