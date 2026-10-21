//! Owner-only: real FSEvents on a temporary folder under the real home (no protected folder,
//! no prompt). Run by hand:
//! `cargo test -p ifa-platform --test owner_folders -- --ignored --nocapture`.
//! The real Downloads pick (prompt, a file appears, deny → trigger off) is checked in the app.

#![cfg(target_os = "macos")]

use std::sync::mpsc;
use std::time::Duration;

use ifa_platform::macos::MacFolderWatcher;
use ifa_platform::{FolderEvent, FolderWatcher};

#[test]
#[ignore = "real FSEvents under the home folder; owner only"]
fn owner_fsevents_prints() {
    let home = std::env::var_os("HOME").expect("HOME");
    let dir = tempfile::tempdir_in(home).unwrap();
    let folder = dir.path().canonicalize().unwrap();
    let (tx, rx) = mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _guard = MacFolderWatcher
        .watch(
            std::slice::from_ref(&folder),
            Box::new(move |ev| {
                let _ = tx.lock().unwrap().send(ev);
            }),
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    std::fs::write(folder.join(".hidden"), "x").unwrap();
    std::fs::write(folder.join("partial.crdownload"), "x").unwrap();
    std::fs::create_dir(folder.join("sub")).unwrap();
    std::fs::write(folder.join("sub/deep.pdf"), "x").unwrap();
    std::fs::write(folder.join("facture.pdf"), "x").unwrap();
    let ev = rx.recv_timeout(Duration::from_secs(10)).expect("no event");
    println!("{ev:?}");
    match ev {
        FolderEvent::Added(f) => assert_eq!(f.name, "facture.pdf"),
        other => panic!("{other:?}"),
    }
    assert!(
        rx.recv_timeout(Duration::from_secs(5)).is_err(),
        "one event only"
    );
}
