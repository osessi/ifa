//! Constructions exactes des commandes macOS. Rien n'est exécuté : `RecordingRunner` enregistre
//! les argv et rend des sorties programmées ; les fichiers vivent dans un dossier temporaire.
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ifa_platform::macos::{
    check_trash_target, hardware_from_raw, MacBiometric, MacSystem, RawSysctl,
};
use ifa_platform::{
    BiometricUnlock, MediaAction, OpenTarget, PlatformError, Player, RecordingRunner, SearchKind,
    SearchQuery, SystemControl, VolumeAction,
};

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

fn system_in(home: &Path) -> (MacSystem<Arc<RecordingRunner>>, Arc<RecordingRunner>) {
    let runner = Arc::new(RecordingRunner::new());
    (
        MacSystem::with_home(runner.clone(), home.to_path_buf()),
        runner,
    )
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

    sys.open(&OpenTarget::Path { path: file.clone() }).unwrap();
    sys.open(&OpenTarget::Reveal { path: file.clone() })
        .unwrap();
    sys.open(&OpenTarget::App {
        name: "Calculatrice".into(),
    })
    .unwrap();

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
    for bad in ["-n", "", "a/b", "Safari\nrm", &"x".repeat(65)] {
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
    ] {
        assert_eq!(check_trash_target(Path::new(p), home), Ok(()), "{p}");
    }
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
    let src = home.join("a.txt");
    std::fs::write(&src, "a").unwrap();
    std::fs::create_dir(home.join("Rangement")).unwrap();
    sys.move_item(&src, &home.join("Rangement")).unwrap();
    assert!(home.join("Rangement/a.txt").exists());
    assert!(!src.exists());

    std::fs::write(home.join("b.txt"), "b").unwrap();
    assert!(matches!(
        sys.move_item(&home.join("b.txt"), &home.join("Rangement/a.txt")),
        Err(PlatformError::InvalidInput(_))
    ));
    sys.move_item(&home.join("b.txt"), &home.join("c.txt"))
        .unwrap();
    assert_eq!(std::fs::read_to_string(home.join("c.txt")).unwrap(), "b");
    assert_eq!(
        sys.move_item(&home.join("absent"), &home.join("d")),
        Err(PlatformError::NotFound)
    );
    assert!(runner.calls().is_empty());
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
    let dir = home.join(".ifa-owner-check");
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
