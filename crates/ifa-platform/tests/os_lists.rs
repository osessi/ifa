//! Per-OS identity, lists and path rules, tested on any OS with fakes and temporary folders.

use std::path::{Path, PathBuf};

use ifa_platform::{
    classify_folder_on, default_quiet_apps, normalize_app_id, path_key, FolderClass, GuardedFolder,
    KnownFolders, TargetOs, XdgUserDirs, DEFAULT_QUIET_APPS,
};

const ALL: [TargetOs; 3] = [TargetOs::Macos, TargetOs::Windows, TargetOs::Linux];

#[test]
fn windows_exe_path_normalized() {
    let w = |s| normalize_app_id(TargetOs::Windows, s);
    assert_eq!(
        w(r"C:\Program Files\Google\Chrome\Application\Chrome.exe"),
        "chrome.exe"
    );
    assert_eq!(w("C:/Tools/KeePassXC.exe"), "keepassxc.exe");
    assert_eq!(w("MSEDGE.EXE"), "msedge.exe");
    assert_eq!(
        w("Microsoft.WindowsCalculator_8wekyb3d8bbwe"),
        "microsoft.windowscalculator_8wekyb3d8bbwe"
    );
    assert_eq!(
        w("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
        "microsoft.windowscalculator_8wekyb3d8bbwe"
    );
    // macOS ids are only lower-cased.
    assert_eq!(
        normalize_app_id(TargetOs::Macos, " com.apple.Safari "),
        "com.apple.safari"
    );
}

#[test]
fn linux_desktop_id_normalized() {
    let l = |s| normalize_app_id(TargetOs::Linux, s);
    assert_eq!(l("org.mozilla.firefox"), "org.mozilla.firefox");
    assert_eq!(l("/usr/share/applications/firefox.desktop"), "firefox");
    assert_eq!(
        l("/var/lib/flatpak/exports/share/applications/com.bitwarden.desktop.desktop"),
        "com.bitwarden.desktop"
    );
    // An id that ends with `.desktop` keeps it: the password manager stays recognized.
    assert_eq!(l("com.Bitwarden.Desktop"), "com.bitwarden.desktop");
}

#[test]
fn windows_path_variants_denied() {
    let k = |s: &str| path_key(TargetOs::Windows, Path::new(s));
    let want = k(r"C:\Users\X\.ssh");
    assert_eq!(want, r"c:\users\x\.ssh");
    for spelling in [
        r"\\?\C:\Users\X\.ssh",
        r"c:\users\x\.SSH",
        "C:/Users/X/.ssh",
        r"C:\Users\\X\.ssh\",
        r"C:\Users\X\.ssh. ",
    ] {
        assert_eq!(k(spelling), want, "{spelling}");
    }
    assert_eq!(k(r"\\?\UNC\Server\Share\x"), k(r"\\server\share\X"));
    assert_eq!(k(r"\\?\C:\"), r"c:\");
    // macOS compares without case, Linux keeps it.
    assert_eq!(
        path_key(TargetOs::Macos, Path::new("/Users/X/.SSH")),
        "/users/x/.ssh"
    );
    assert_eq!(
        path_key(TargetOs::Linux, Path::new("/home/X/.SSH")),
        "/home/X/.SSH"
    );
}

struct FakeKnown(Vec<(GuardedFolder, PathBuf)>, Vec<PathBuf>);

impl KnownFolders for FakeKnown {
    fn folder(&self, f: GuardedFolder) -> Option<PathBuf> {
        self.0.iter().find(|(g, _)| *g == f).map(|(_, p)| p.clone())
    }
    fn cloud_folders(&self) -> Vec<PathBuf> {
        self.1.clone()
    }
}

fn temp_home(subs: &[&str]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap().join("me");
    for s in subs {
        std::fs::create_dir_all(home.join(s)).unwrap();
    }
    (dir, home)
}

#[test]
fn onedrive_redirected_documents_guarded() {
    let (_d, home) = temp_home(&["OneDrive - Contoso/Documents", "OneDrive/Bureau", "Projets"]);
    let known = FakeKnown(
        vec![
            (
                GuardedFolder::Documents,
                home.join("OneDrive - Contoso/Documents"),
            ),
            (GuardedFolder::Desktop, home.join("OneDrive/Bureau")),
        ],
        vec![home.join("OneDrive - Contoso"), home.join("OneDrive")],
    );
    let class = |rel: &str| {
        classify_folder_on(TargetOs::Windows, &known, &home.join(rel), &home, &[]).map(|(_, c)| c)
    };
    assert_eq!(
        class("OneDrive - Contoso/Documents"),
        Ok(FolderClass::NeedsGrant(GuardedFolder::CloudStorage))
    );
    // Inside the redirected Documents: never looked at, so it need not exist.
    assert_eq!(
        class("OneDrive/Bureau/Factures"),
        Ok(FolderClass::NeedsGrant(GuardedFolder::CloudStorage))
    );
    assert_eq!(class("Projets"), Ok(FolderClass::Free));
    // Without a OneDrive folder in the home, the redirected place is still guarded by itself.
    let (_d2, home2) = temp_home(&["Projets"]);
    let elsewhere = home2.parent().unwrap().join("Redirected/Documents");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let known = FakeKnown(
        vec![(GuardedFolder::Documents, elsewhere.clone())],
        Vec::new(),
    );
    assert_eq!(
        classify_folder_on(TargetOs::Windows, &known, &elsewhere, &home2, &[]).map(|(_, c)| c),
        Ok(FolderClass::NeedsGrant(GuardedFolder::Documents))
    );
}

#[test]
fn xdg_localized_desktop_guarded() {
    let (_d, home) = temp_home(&["Bureau", "Téléchargements", "Projets", ".config"]);
    let fixture = "# This file is written by xdg-user-dirs-update\n\
        XDG_DESKTOP_DIR=\"$HOME/Bureau\"\n\
        XDG_DOWNLOAD_DIR=\"$HOME/Téléchargements\"\n\
        XDG_TEMPLATES_DIR=\"$HOME/\"\n\
        XDG_MUSIC_DIR=\"$HOME\"\n\
        XDG_VIDEOS_DIR=\"relative\"\n";
    let dirs = XdgUserDirs::parse(fixture, &home);
    assert_eq!(
        dirs.folder(GuardedFolder::Desktop),
        Some(home.join("Bureau"))
    );
    assert_eq!(dirs.folder(GuardedFolder::Videos), None);
    let class = |rel: &str| {
        classify_folder_on(TargetOs::Linux, &dirs, &home.join(rel), &home, &[]).map(|(_, c)| c)
    };
    assert_eq!(
        class("Bureau"),
        Ok(FolderClass::NeedsGrant(GuardedFolder::Desktop))
    );
    assert_eq!(
        class("Téléchargements/x"),
        Ok(FolderClass::NeedsGrant(GuardedFolder::Downloads))
    );
    assert_eq!(class("Projets"), Ok(FolderClass::Free));
    // `$HOME` as a user dir means disabled: the home folder stays « too broad », not guarded.
    assert!(class("").is_err());
    // Other apps' data.
    assert!(class(".config").is_err());
}

#[test]
fn quiet_lists_per_os_nonempty() {
    assert_eq!(default_quiet_apps(TargetOs::Macos), &DEFAULT_QUIET_APPS[..]);
    for os in ALL {
        let list = default_quiet_apps(os);
        assert!(!list.is_empty(), "{os:?}");
        for id in list {
            assert_eq!(
                normalize_app_id(os, id),
                *id,
                "{os:?}: {id} is not normalized"
            );
        }
    }
    assert!(default_quiet_apps(TargetOs::Windows).contains(&"zoom.exe"));
    assert!(default_quiet_apps(TargetOs::Linux).contains(&"com.obsproject.studio"));
}

#[test]
fn linux_dot_folders_and_windows_credentials_refused() {
    use ifa_platform::{DefaultFolders, FolderRefusal};
    let (_d, home) = temp_home(&[
        ".ssh",
        ".cache/thumbnails",
        ".mozilla",
        "Projets/.git",
        ".aws",
        "AppData/Local",
    ]);
    let linux = |rel: &str| {
        classify_folder_on(
            TargetOs::Linux,
            &XdgUserDirs::default(),
            &home.join(rel),
            &home,
            &[],
        )
        .map(|(_, c)| c)
    };
    for rel in [".ssh", ".cache/thumbnails", ".mozilla", ".aws"] {
        assert_eq!(linux(rel), Err(FolderRefusal::OtherAppsData), "{rel}");
    }
    // Only folders directly under the home folder: a project's `.git` is the owner's.
    assert_eq!(linux("Projets/.git"), Ok(FolderClass::Free));
    let windows = |rel: &str| {
        classify_folder_on(
            TargetOs::Windows,
            &DefaultFolders,
            &home.join(rel),
            &home,
            &[],
        )
        .map(|(_, c)| c)
    };
    for rel in [".ssh", ".aws", "AppData/Local"] {
        assert_eq!(windows(rel), Err(FolderRefusal::OtherAppsData), "{rel}");
    }
    assert_eq!(windows("Projets"), Ok(FolderClass::Free));
}

#[test]
fn macos_folder_rules_unchanged() {
    use ifa_platform::folders::{
        refused_folders, volume_roots, GUARDED_FOLDERS, REFUSED_FOLDERS, VOLUMES,
    };
    use ifa_platform::{protected_folders, DefaultFolders};
    let home = Path::new("/Users/x");
    let want: Vec<_> = GUARDED_FOLDERS
        .iter()
        .map(|(rel, g)| (*g, home.join(rel)))
        .collect();
    assert_eq!(
        protected_folders(TargetOs::Macos, home, &DefaultFolders),
        want
    );
    assert_eq!(refused_folders(TargetOs::Macos), &REFUSED_FOLDERS[..]);
    assert_eq!(volume_roots(TargetOs::Macos), &[VOLUMES]);
    // A dot-folder of the home folder is not refused on macOS (the owner's denied paths are).
    let (_d, home) = temp_home(&[".ssh"]);
    assert_eq!(
        classify_folder_on(
            TargetOs::Macos,
            &DefaultFolders,
            &home.join(".ssh"),
            &home,
            &[]
        )
        .map(|(_, c)| c),
        Ok(FolderClass::Free)
    );
}

#[cfg(unix)]
#[test]
fn user_dir_at_or_above_home_never_guards_it() {
    use ifa_platform::FolderRefusal;
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().canonicalize().unwrap().join("var/home/me");
    for s in [".ssh", ".config", "Documents", "Projets"] {
        std::fs::create_dir_all(real.join(s)).unwrap();
    }
    // A symlinked home (`/home -> /var/home`), as on Fedora Silverblue.
    let home = dir.path().canonicalize().unwrap().join("home");
    std::os::unix::fs::symlink(real.parent().unwrap(), &home).unwrap();
    let home = home.join("me");
    let fixture = format!(
        "XDG_DESKTOP_DIR=\"$HOME\"\nXDG_MUSIC_DIR=\"$HOME/\"\nXDG_VIDEOS_DIR=\"/\"\nXDG_PICTURES_DIR=\"{}\"\n",
        home.parent().unwrap().display()
    );
    let dirs = XdgUserDirs::parse(&fixture, &home);
    let class = |rel: &str| {
        classify_folder_on(TargetOs::Linux, &dirs, &home.join(rel), &home, &[]).map(|(_, c)| c)
    };
    assert_eq!(class(".ssh"), Err(FolderRefusal::OtherAppsData));
    assert_eq!(class(".config"), Err(FolderRefusal::OtherAppsData));
    assert_eq!(class(""), Err(FolderRefusal::TooBroad));
    assert_eq!(
        class("Documents"),
        Ok(FolderClass::NeedsGrant(GuardedFolder::Documents))
    );
    assert_eq!(class("Projets"), Ok(FolderClass::Free));
    // Refusals come first: a user dir set to a refused folder does not open it.
    let dirs = XdgUserDirs::parse("XDG_DESKTOP_DIR=\"$HOME/.config\"\n", &home);
    assert_eq!(
        classify_folder_on(TargetOs::Linux, &dirs, &home.join(".config"), &home, &[]),
        Err(FolderRefusal::OtherAppsData)
    );
}

#[test]
fn windows_known_folder_spelled_as_home_is_dropped() {
    use ifa_platform::protected_folders;
    let home = Path::new(r"C:\Users\X");
    let known = FakeKnown(
        vec![
            (GuardedFolder::Desktop, PathBuf::from(r"\\?\C:\Users\x")),
            (GuardedFolder::Documents, PathBuf::from(r"c:\users")),
            (GuardedFolder::Downloads, PathBuf::from(r"C:\")),
            (GuardedFolder::Music, PathBuf::from(r"D:\Musique")),
        ],
        Vec::new(),
    );
    let got = protected_folders(TargetOs::Windows, home, &known);
    let key = |p: &Path| path_key(TargetOs::Windows, p);
    let home_key = key(home);
    for (g, p) in &got {
        let k = key(p);
        assert!(
            k != home_key && !home_key.starts_with(&format!("{k}\\")) && k != r"c:\",
            "{g:?} {p:?}"
        );
    }
    assert!(got.contains(&(GuardedFolder::Music, PathBuf::from(r"D:\Musique"))));
}

#[test]
fn windows_stream_spellings_name_the_file() {
    let k = |s: &str| path_key(TargetOs::Windows, Path::new(s));
    assert_eq!(
        k(r"C:\Users\X\.ssh::$INDEX_ALLOCATION\authorized_keys"),
        r"c:\users\x\.ssh\authorized_keys"
    );
    assert_eq!(
        k(r"C:\Users\X\.ssh\id_ed25519::$DATA"),
        r"c:\users\x\.ssh\id_ed25519"
    );
    assert_eq!(k(r"C:\Users\X\.ssh:hidden"), r"c:\users\x\.ssh");
    assert_eq!(k(r"\\?\C:\Users\X\.ssh::$DATA"), r"c:\users\x\.ssh");
}

#[test]
fn windows_folder_rules_refuse_streams_dot_folders_and_remote_links() {
    use ifa_platform::{DefaultFolders, FolderRefusal};
    let (_d, home) = temp_home(&[".azure", "Projets:flux", "Projets"]);
    let class = |rel: &str| {
        classify_folder_on(
            TargetOs::Windows,
            &DefaultFolders,
            &home.join(rel),
            &home,
            &[],
        )
        .map(|(_, c)| c)
    };
    assert_eq!(class(".azure"), Err(FolderRefusal::OtherAppsData));
    assert_eq!(class("Projets:flux"), Err(FolderRefusal::DeniedPath));
    #[cfg(unix)]
    {
        // A link whose target is a share is refused without being followed.
        std::os::unix::fs::symlink(r"\\evil\share\x", home.join("partage")).unwrap();
        assert_eq!(class("partage"), Err(FolderRefusal::ExternalVolume));
        std::os::unix::fs::symlink(r"\\?\UNC\evil\share", home.join("partage2")).unwrap();
        assert_eq!(class("partage2"), Err(FolderRefusal::ExternalVolume));
    }
    assert_eq!(class("Projets"), Ok(FolderClass::Free));
}

#[test]
fn linux_snap_app_ids_normalized() {
    let l = |s| normalize_app_id(TargetOs::Linux, s);
    assert_eq!(l("firefox_firefox"), "firefox");
    assert_eq!(l("Bitwarden_Bitwarden"), "bitwarden");
    assert_eq!(l("foo_bar"), "foo_bar");
    assert_eq!(
        l("com.github.ismaelmartinez.teams_for_linux"),
        "com.github.ismaelmartinez.teams_for_linux"
    );
}

#[test]
fn linux_snap_desktop_ids_normalized() {
    let l = |s| normalize_app_id(TargetOs::Linux, s);
    assert_eq!(l("firefox_firefox.desktop"), "firefox");
    assert_eq!(l("bitwarden_bitwarden.desktop"), "bitwarden");
    assert_eq!(
        l("/var/lib/snapd/desktop/applications/brave_brave.desktop"),
        "brave"
    );
    // Not a snap: the id stays whole (with its suffix).
    assert_eq!(l("foo_bar.desktop"), "foo_bar.desktop");
}

#[test]
fn windows_other_drives_and_link_streams_refused_before_lookup() {
    use ifa_platform::{DefaultFolders, FolderRefusal};
    let (_d, home) = temp_home(&["Projets"]);
    let class = |p: &Path| {
        classify_folder_on(TargetOs::Windows, &DefaultFolders, p, &home, &[]).map(|(_, c)| c)
    };
    // A drive other than the home's (a mapped share) is never looked at.
    assert_eq!(
        class(Path::new(r"Z:\partage")),
        Err(FolderRefusal::ExternalVolume)
    );
    assert_eq!(
        class(Path::new(r"\\?\Z:\partage")),
        Err(FolderRefusal::ExternalVolume)
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(r"Z:\partage", home.join("lecteur")).unwrap();
        assert_eq!(
            class(&home.join("lecteur")),
            Err(FolderRefusal::ExternalVolume)
        );
        std::os::unix::fs::symlink("AppData::$INDEX_ALLOCATION", home.join("flux")).unwrap();
        assert_eq!(class(&home.join("flux")), Err(FolderRefusal::DeniedPath));
    }
    assert_eq!(class(&home.join("Projets")), Ok(FolderClass::Free));
}
