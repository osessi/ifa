//! Retention sweep over a meetings folder.

use std::path::Path;
use std::time::{Duration, SystemTime};

use ifa_meeting::{sweep, Retention};

fn meeting(root: &Path, id: &str) {
    let d = root.join(id);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("mic.wav"), b"RIFF").unwrap();
}

fn setup() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    for id in ["a", "b", "c"] {
        meeting(tmp.path(), id);
    }
    std::fs::write(tmp.path().join("pending.json"), b"[\"b\"]").unwrap();
    tmp
}

fn left(root: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    v.sort();
    v
}

#[test]
fn retention_sweeps_orphans() {
    let tmp = setup();
    let pending = vec!["b".to_string()];
    let n = sweep(
        tmp.path(),
        Retention::DeleteAfterTranscript,
        SystemTime::now(),
        &pending,
    )
    .unwrap();
    assert_eq!(n, 2);
    assert_eq!(left(tmp.path()), ["b", "pending.json"]);
}

#[test]
fn days_policy_keeps_young_folders() {
    let tmp = setup();
    let pending = vec!["b".to_string()];
    let in_ten_days = SystemTime::now() + Duration::from_secs(10 * 86_400);
    assert_eq!(
        sweep(tmp.path(), Retention::Days(30), in_ten_days, &pending).unwrap(),
        0
    );
    assert_eq!(left(tmp.path()).len(), 4);
    assert_eq!(
        sweep(tmp.path(), Retention::Days(7), in_ten_days, &pending).unwrap(),
        2
    );
    assert_eq!(left(tmp.path()), ["b", "pending.json"]);
}

#[test]
fn keep_policy_removes_nothing() {
    let tmp = setup();
    let later = SystemTime::now() + Duration::from_secs(1000 * 86_400);
    assert_eq!(sweep(tmp.path(), Retention::Keep, later, &[]).unwrap(), 0);
    assert_eq!(left(tmp.path()).len(), 4);
}

#[test]
fn missing_root_is_nothing_to_sweep() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("meetings");
    assert_eq!(
        sweep(
            &root,
            Retention::DeleteAfterTranscript,
            SystemTime::now(),
            &[]
        )
        .unwrap(),
        0
    );
}

#[cfg(unix)]
#[test]
fn symlinks_are_never_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    meeting(outside.path(), "precious");
    std::os::unix::fs::symlink(outside.path().join("precious"), tmp.path().join("link")).unwrap();
    assert_eq!(
        sweep(
            tmp.path(),
            Retention::DeleteAfterTranscript,
            SystemTime::now(),
            &[]
        )
        .unwrap(),
        0
    );
    assert!(outside.path().join("precious/mic.wav").exists());
}

#[cfg(unix)]
#[test]
fn one_bad_folder_does_not_stop_the_sweep() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = setup();
    // "a" holds a read-only subfolder: its file cannot be removed.
    let locked = tmp.path().join("a/locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("x"), b"x").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
    let r = sweep(
        tmp.path(),
        Retention::DeleteAfterTranscript,
        SystemTime::now(),
        &[],
    );
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(r.is_err());
    assert_eq!(left(tmp.path()), ["a", "pending.json"]);
}
