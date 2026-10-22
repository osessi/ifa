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
