//! Folder classification and arrival rules, on temporary folders with a fake home: no real
//! protected folder is ever touched, no prompt.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use ifa_platform::folders::{ignored_name, Arrivals, Probe, FOLDER_EVENTS_PER_MINUTE, SETTLE};
use ifa_platform::{
    classify_folder_on, DefaultFolders, FakeFolderWatcher, FileAdded, FolderClass, FolderEvent,
    FolderRefusal, FolderWatcher, GuardedFolder, TargetOs,
};

/// These homes have the macOS layout (`Library`, iCloud Drive): the macOS rules, on every OS
/// (the Windows and Linux layouts are in `os_lists.rs`).
fn classify_folder(
    path: &Path,
    home: &Path,
    denied: &[PathBuf],
) -> Result<(PathBuf, FolderClass), FolderRefusal> {
    classify_folder_on(TargetOs::Macos, &DefaultFolders, path, home, denied)
}

struct Home {
    _dir: tempfile::TempDir,
    home: PathBuf,
}

fn home() -> Home {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap().join("me");
    for sub in [
        "Desktop",
        "Documents",
        "Downloads",
        "Library/Mobile Documents/com~apple~CloudDocs",
        "Library/CloudStorage",
        "Library/Containers/com.example.app",
        "Library/Group Containers",
        "Library/Mail",
        "Library/Application Support/Google/Chrome",
        "Pictures/Photos Library.photoslibrary",
        "Factures",
        ".ssh",
    ] {
        std::fs::create_dir_all(home.join(sub)).unwrap();
    }
    Home { _dir: dir, home }
}

fn classify(h: &Home, rel: &str) -> Result<(PathBuf, FolderClass), FolderRefusal> {
    classify_folder(&h.home.join(rel), &h.home, &[h.home.join(".ssh")])
}

#[cfg(unix)]
fn link(target: &Path, at: &Path) {
    std::os::unix::fs::symlink(target, at).unwrap();
}

#[test]
fn desktop_documents_downloads_icloud_need_grant() {
    let h = home();
    for (rel, g) in [
        ("Desktop", GuardedFolder::Desktop),
        ("Documents", GuardedFolder::Documents),
        ("Downloads", GuardedFolder::Downloads),
        // Inside a guarded folder: never looked at, so it need not exist yet.
        ("Downloads/Factures/2026", GuardedFolder::Downloads),
        (
            "Library/Mobile Documents/com~apple~CloudDocs",
            GuardedFolder::ICloudDrive,
        ),
        ("Library/CloudStorage", GuardedFolder::CloudStorage),
    ] {
        let got = classify(&h, rel);
        assert_eq!(got.map(|r| r.1), Ok(FolderClass::NeedsGrant(g)), "{rel}");
    }
    // Case does not hide a guarded folder (macOS volumes ignore case).
    #[cfg(target_os = "macos")]
    assert_eq!(
        classify(&h, "downloads").map(|r| r.1),
        Ok(FolderClass::NeedsGrant(GuardedFolder::Downloads))
    );
    let (path, _) = classify(&h, "Downloads/Factures").unwrap();
    assert_eq!(path, h.home.join("Downloads/Factures"));
    // `..` after an unchecked component could be a link: refused.
    assert_eq!(
        classify(&h, "Downloads/x/../../Library/Mail"),
        Err(FolderRefusal::Missing)
    );
}

#[test]
fn containers_and_app_data_refused() {
    let h = home();
    for rel in [
        "Library",
        "Library/Containers/com.example.app",
        "Library/Group Containers",
        "Library/Mail",
        "Library/Application Support/Google/Chrome",
        "Pictures/Photos Library.photoslibrary",
    ] {
        assert_eq!(
            classify(&h, rel),
            Err(FolderRefusal::OtherAppsData),
            "{rel}"
        );
    }
    #[cfg(target_os = "macos")]
    assert_eq!(
        classify(&h, "library/mail"),
        Err(FolderRefusal::OtherAppsData)
    );
}

#[test]
fn volumes_refused() {
    let h = home();
    if Path::new("/Volumes").is_dir() {
        assert_eq!(
            classify_folder(Path::new("/Volumes"), &h.home, &[]),
            Err(FolderRefusal::ExternalVolume)
        );
    }
    // A link that leads to the volumes is followed.
    #[cfg(unix)]
    if Path::new("/Volumes").is_dir() {
        link(Path::new("/Volumes"), &h.home.join("Drives"));
        assert_eq!(classify(&h, "Drives"), Err(FolderRefusal::ExternalVolume));
    }
}

#[cfg(unix)]
#[test]
fn symlink_into_refused_place_refused() {
    let h = home();
    link(&h.home.join("Library/Mail"), &h.home.join("Courrier"));
    assert_eq!(classify(&h, "Courrier"), Err(FolderRefusal::OtherAppsData));
    // Relative link, and a link to a link.
    link(Path::new("Library/Containers"), &h.home.join("Boites"));
    link(&h.home.join("Boites"), &h.home.join("Boites2"));
    assert_eq!(classify(&h, "Boites2"), Err(FolderRefusal::OtherAppsData));
    // A loop is missing, not followed forever.
    link(&h.home.join("loop2"), &h.home.join("loop1"));
    link(&h.home.join("loop1"), &h.home.join("loop2"));
    assert_eq!(classify(&h, "loop1"), Err(FolderRefusal::Missing));
}

#[cfg(unix)]
#[test]
fn symlink_into_guarded_needs_grant() {
    let h = home();
    // The link's target lies inside Downloads, which is never looked into (it does not exist).
    link(&h.home.join("Downloads/Recus"), &h.home.join("Recus"));
    let (path, class) = classify(&h, "Recus").unwrap();
    assert_eq!(class, FolderClass::NeedsGrant(GuardedFolder::Downloads));
    assert_eq!(path, h.home.join("Downloads/Recus"));
}

#[test]
fn denied_path_refused() {
    let h = home();
    assert_eq!(classify(&h, ".ssh"), Err(FolderRefusal::DeniedPath));
    let denied = [h.home.join("Factures")];
    assert_eq!(
        classify_folder(&h.home.join("Factures"), &h.home, &denied),
        Err(FolderRefusal::DeniedPath)
    );
    // A denied place inside a guarded folder, compared without looking inside.
    let denied = [h.home.join("Documents/Secret")];
    assert_eq!(
        classify_folder(&h.home.join("Documents/Secret/x"), &h.home, &denied),
        Err(FolderRefusal::DeniedPath)
    );
}

#[test]
fn plain_home_subfolder_free() {
    let h = home();
    assert_eq!(
        classify(&h, "Factures"),
        Ok((h.home.join("Factures"), FolderClass::Free))
    );
    // The real case of the name is kept.
    #[cfg(target_os = "macos")]
    assert_eq!(classify(&h, "factures").unwrap().0, h.home.join("Factures"));
}

#[test]
fn missing_and_file_refused() {
    let h = home();
    assert_eq!(classify(&h, "Nulle-part"), Err(FolderRefusal::Missing));
    std::fs::write(h.home.join("note.txt"), "x").unwrap();
    assert_eq!(classify(&h, "note.txt"), Err(FolderRefusal::NotFolder));
    assert_eq!(
        classify_folder(Path::new("relative"), &h.home, &[]),
        Err(FolderRefusal::Missing)
    );
}

#[test]
fn temp_and_hidden_names_ignored() {
    for name in [
        ".DS_Store",
        "film.mp4.crdownload",
        "x.PART",
        "y.download",
        "~$rapport.docx",
        "z.tmp",
    ] {
        assert!(ignored_name(name), "{name}");
    }
    assert!(!ignored_name("facture.pdf"));
    let folder = PathBuf::from("/f");
    let mut a = Arrivals::new(std::slice::from_ref(&folder));
    let t0 = Instant::now();
    a.changed(&folder.join(".hidden"), true, Probe::File(1), t0);
    a.changed(&folder.join("a.part"), true, Probe::File(1), t0);
    // Below the top level: not this folder's.
    a.changed(&folder.join("sub/b.pdf"), true, Probe::File(1), t0);
    assert_eq!(a.next_check(), None);
}

#[test]
fn only_watched_top_level_names_are_probed() {
    let folder = PathBuf::from("/f");
    let a = Arrivals::new(std::slice::from_ref(&folder));
    assert!(a.accepts(&folder.join("facture.pdf")));
    for p in ["/f/.hidden", "/f/a.part", "/f/sub/b.pdf", "/g/c.pdf", "/f"] {
        assert!(!a.accepts(Path::new(p)), "{p}");
    }
}

#[test]
fn folders_containing_guarded_ones_refused() {
    let h = home();
    for p in [
        h.home.clone(),
        h.home.parent().unwrap().to_path_buf(),
        PathBuf::from("/"),
    ] {
        assert_eq!(
            classify_folder(&p, &h.home, &[]),
            Err(FolderRefusal::TooBroad),
            "{}",
            p.display()
        );
    }
}

/// The same folder under the Data volume's own spelling is still known (compared by identity).
#[cfg(target_os = "macos")]
#[test]
fn another_spelling_of_a_guarded_folder_still_needs_grant() {
    let h = home();
    let data = Path::new("/System/Volumes/Data").join(h.home.strip_prefix("/").unwrap());
    if !data.is_dir() {
        return;
    }
    let got = classify_folder(&data.join("Downloads/Factures"), &h.home, &[]);
    assert_eq!(
        got.map(|r| r.1),
        Ok(FolderClass::NeedsGrant(GuardedFolder::Downloads))
    );
    assert_eq!(
        classify_folder(&data.join("Library/Mail"), &h.home, &[]),
        Err(FolderRefusal::OtherAppsData)
    );
    assert_eq!(
        classify_folder(&data, &h.home, &[]),
        Err(FolderRefusal::TooBroad)
    );
}

fn added(ev: &FolderEvent) -> &FileAdded {
    match ev {
        FolderEvent::Added(f) => f,
        other => panic!("{other:?}"),
    }
}

#[test]
fn fake_emits_after_stable_size() {
    let folder = PathBuf::from("/f");
    let file = folder.join("facture.pdf");
    let mut a = Arrivals::new(std::slice::from_ref(&folder));
    let t0 = Instant::now();
    let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(10);
    assert_eq!(a.changed(&file, true, Probe::File(10), t0), None);
    assert_eq!(a.next_check(), Some(t0 + SETTLE));
    // Still growing at the check: waits again.
    assert!(a.due(t0 + SETTLE, wall, |_| Probe::File(20)).is_empty());
    assert_eq!(a.next_check(), Some(t0 + SETTLE * 2));
    let out = a.due(t0 + SETTLE * 2, wall, |_| Probe::File(20));
    assert_eq!(out.len(), 1);
    assert_eq!(
        added(&out[0]),
        &FileAdded {
            folder: folder.clone(),
            name: "facture.pdf".into(),
            at: wall
        }
    );
    // A repeated creation notice for the same name is reported once.
    a.changed(&file, true, Probe::File(20), t0 + SETTLE * 3);
    assert!(a.due(t0 + SETTLE * 5, wall, |_| Probe::File(20)).is_empty());
    // Gone before its time: nothing.
    a.changed(&folder.join("b.pdf"), true, Probe::File(1), t0);
    assert!(a.due(t0 + SETTLE, wall, |_| Probe::Gone).is_empty());
    // A modification alone is not an arrival.
    a.changed(&folder.join("old.pdf"), false, Probe::File(1), t0);
    assert_eq!(a.next_check(), None);
    // Control and bidi characters are removed from the name.
    a.changed(
        &folder.join("a\u{202E}b\u{7}.pdf"),
        true,
        Probe::File(1),
        t0,
    );
    let out = a.due(t0 + SETTLE, wall, |_| Probe::File(1));
    assert_eq!(added(&out[0]).name, "ab.pdf");
}

#[test]
fn rate_cap_per_folder() {
    let (f1, f2) = (PathBuf::from("/f1"), PathBuf::from("/f2"));
    let mut a = Arrivals::new(&[f1.clone(), f2.clone()]);
    let t0 = Instant::now();
    let wall = SystemTime::UNIX_EPOCH;
    for i in 0..30 {
        a.changed(&f1.join(format!("{i}.pdf")), true, Probe::File(1), t0);
    }
    a.changed(&f2.join("other.pdf"), true, Probe::File(1), t0);
    let out = a.due(t0 + SETTLE, wall, |_| Probe::File(1));
    let in_f1 = out.iter().filter(|e| added(e).folder == f1).count();
    assert_eq!(in_f1, FOLDER_EVENTS_PER_MINUTE as usize);
    assert_eq!(out.len(), in_f1 + 1, "the other folder has its own budget");
    assert_eq!(a.dropped, 10);
    // A minute later the budget is back.
    a.changed(
        &f1.join("late.pdf"),
        true,
        Probe::File(1),
        t0 + Duration::from_secs(61),
    );
    let out = a.due(t0 + Duration::from_secs(64), wall, |_| Probe::File(1));
    assert_eq!(out.len(), 1);
}

#[test]
fn revoked_access_stops_the_folder() {
    let folder = PathBuf::from("/f");
    let mut a = Arrivals::new(std::slice::from_ref(&folder));
    let t0 = Instant::now();
    a.changed(&folder.join("a.pdf"), true, Probe::File(1), t0);
    let out = a.due(t0 + SETTLE, SystemTime::UNIX_EPOCH, |_| Probe::Denied);
    assert_eq!(out, vec![FolderEvent::Denied(folder.clone())]);
    // The folder is no longer followed.
    a.changed(&folder.join("b.pdf"), true, Probe::File(1), t0);
    assert_eq!(a.next_check(), None);
    // Reported at once on a change notice too.
    let mut a = Arrivals::new(std::slice::from_ref(&folder));
    assert_eq!(
        a.changed(&folder.join("c.pdf"), true, Probe::Denied, t0),
        Some(FolderEvent::Denied(folder))
    );
}

#[test]
fn fake_watcher_reports_to_the_live_watch() {
    let fake = FakeFolderWatcher::default();
    let got = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = got.clone();
    let old = fake
        .watch(&[PathBuf::from("/a")], Box::new(|_| panic!("old watch")))
        .unwrap();
    let guard = fake
        .watch(
            &[PathBuf::from("/b")],
            Box::new(move |e| sink.lock().unwrap().push(e)),
        )
        .unwrap();
    drop(old);
    assert_eq!(fake.watched(), Some(vec![PathBuf::from("/b")]));
    fake.emit(FolderEvent::Denied(PathBuf::from("/b")));
    assert_eq!(got.lock().unwrap().len(), 1);
    drop(guard);
    assert_eq!(fake.watched(), None);
}
