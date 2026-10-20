//! Constructions exactes des commandes macOS. Rien n'est exécuté : `RecordingRunner` enregistre
//! les argv et rend des sorties programmées ; les fichiers vivent dans un dossier temporaire.
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ifa_platform::macos::{
    check_trash_target, hardware_from_raw, MacBiometric, MacSystem, RawSysctl, SAFE_HANDLERS,
};
use ifa_platform::{
    BiometricUnlock, MediaAction, OpenOutcome, OpenTarget, PlatformError, Player, RecordingRunner,
    SearchKind, SearchQuery, SystemControl, VolumeAction,
};

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

/// Application par défaut simulée, selon l'extension (jamais LaunchServices en test).
fn fake_handler(path: &Path) -> Option<String> {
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
    Some(id.to_string())
}

fn system_in(home: &Path) -> (MacSystem<Arc<RecordingRunner>>, Arc<RecordingRunner>) {
    let runner = Arc::new(RecordingRunner::new());
    let sys = MacSystem::with_home(runner.clone(), home.to_path_buf())
        .with_handlers(Arc::new(fake_handler));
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
            argv(&["/usr/bin/open", "--", f]),
            argv(&["/usr/bin/open", "-R", "--", f]),
            argv(&["/usr/bin/open", "-a", "Calculatrice"]),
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
        vec![argv(&[
            "/usr/bin/open",
            "--",
            home.join("f.txt").to_str().unwrap()
        ])]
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
                Some("com.apple.ProfileHelper".to_string())
            } else if p == office {
                Some("org.libreoffice.script".to_string())
            } else {
                fake_handler(p)
            }
        }
    };
    let sys = MacSystem::with_home(runner.clone(), home.clone()).with_handlers(Arc::new(resolver));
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
            argv(&["/usr/bin/open", "--", &s(&pdf)]),
            argv(&["/usr/bin/open", "-R", "--", &s(&profile)]),
            argv(&["/usr/bin/open", "-R", "--", &s(&office)]),
            argv(&["/usr/bin/open", "-R", "--", &s(&md)]),
            argv(&["/usr/bin/open", "-R", "--", &s(&csv)]),
        ]
    );
    // Un dossier ordinaire s'ouvre dans le Finder sans consulter l'application par défaut.
    let folder = work.join("Dossier");
    std::fs::create_dir(&folder).unwrap();
    let sys =
        MacSystem::with_home(runner.clone(), home.clone()).with_handlers(Arc::new(|_: &Path| None));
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
    let id = LaunchServicesHandlers.default_handler(&file);
    println!("application par défaut : {id:?}");
    assert!(id.is_some());
}
