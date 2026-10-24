//! Files dragged toward Ifa: while a file is dragged anywhere, the band (top centre) and the orb
//! become drop zones; a drop on either hands the files to the brain (`files.dropped`).
//!
//! macOS: a global monitor of left-button drags and releases (no permission, no prompt) notices a
//! drag whose drag pasteboard just changed and holds file URLs; only its types are read, never its
//! contents. It costs nothing without a mouse drag. Windows: no global watch; a file entering the
//! orb's or the band's window starts the drop zones. The drop itself is the owner's grant for
//! those files. Drag choreography after Coucou `FileDropView.swift` (MIT, © 2026 Louis Raillé).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, DragDropEvent, Emitter, Manager, Window};

use crate::band::{self, BAND_LABEL};
use crate::brain::Supervisor;
use crate::window::ORB_LABEL;

/// At most this many files in one drop, each at most `MAX_BYTES`.
pub const MAX_FILES: usize = 20;
pub const MAX_BYTES: u64 = 200 * 1024 * 1024;
/// A path longer than this is not one Ifa takes.
const MAX_PATH: usize = 4096;
/// The band's drop zone folds on its own after this long if no release was seen.
const DROP_ZONE_MAX_MS: u64 = 60_000;
/// Windows: grace for the band's drop zone after a file leaves the orb (no global drag watch).
#[cfg(not(target_os = "macos"))]
const LEAVE_GRACE_MS: u64 = 5_000;

/// Why (part of) a drop was refused, worded by the band (`band/fsm.ts` notice keys).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Refusal {
    FolderRefused,
    TooMany,
    TooLarge,
    NotFile,
}

/// What Ifa takes from a drop: regular files only, canonical paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub accepted: Vec<PathBuf>,
    /// The most telling refusal, if anything was left out.
    pub refused: Option<Refusal>,
}

fn check(path: &Path) -> Result<PathBuf, Refusal> {
    if path.as_os_str().len() > MAX_PATH || path.to_str().is_none() {
        return Err(Refusal::NotFile);
    }
    // The link itself, not its target: a symlink never leads Ifa elsewhere.
    let meta = std::fs::symlink_metadata(path).map_err(|_| Refusal::NotFile)?;
    let kind = meta.file_type();
    if kind.is_symlink() {
        return Err(Refusal::NotFile);
    }
    if kind.is_dir() {
        return Err(Refusal::FolderRefused);
    }
    if !kind.is_file() {
        return Err(Refusal::NotFile);
    }
    if meta.len() > MAX_BYTES {
        return Err(Refusal::TooLarge);
    }
    let real = std::fs::canonicalize(path).map_err(|_| Refusal::NotFile)?;
    if real.to_str().is_none_or(|s| s.len() > MAX_PATH) {
        return Err(Refusal::NotFile);
    }
    Ok(real)
}

/// Sorts a drop into what Ifa takes and why the rest was left (more than `MAX_FILES`: nothing).
pub fn validate_drop(paths: &[PathBuf]) -> Verdict {
    if paths.len() > MAX_FILES {
        return Verdict {
            accepted: Vec::new(),
            refused: Some(Refusal::TooMany),
        };
    }
    let mut accepted = Vec::new();
    let mut refused: Option<Refusal> = None;
    for p in paths {
        match check(p) {
            Ok(real) if !accepted.contains(&real) => accepted.push(real),
            Ok(_) => {}
            Err(r) => refused = Some(refused.map_or(r, |old| old.min(r))),
        }
    }
    Verdict { accepted, refused }
}

/// A file drag started or ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragPhase {
    Started,
    Ended,
}

/// Tells a file drag from any other mouse drag, from the drag pasteboard's change count.
#[derive(Debug, Default)]
pub struct DragWatch {
    count: Option<isize>,
    file_drag: bool,
}

impl DragWatch {
    /// Starts from the pasteboard as it is: an earlier drag's files never count again.
    pub fn new(count: isize) -> Self {
        Self {
            count: Some(count),
            file_drag: false,
        }
    }

    /// A drag event: `has_files` is asked only when the pasteboard changed since the last look.
    pub fn on_drag(&mut self, count: isize, has_files: impl FnOnce() -> bool) -> Option<DragPhase> {
        if self.count == Some(count) {
            return None;
        }
        self.count = Some(count);
        if self.file_drag {
            return None;
        }
        self.file_drag = has_files();
        self.file_drag.then_some(DragPhase::Started)
    }

    /// The button went up (or the files were dropped on Ifa).
    pub fn on_up(&mut self) -> Option<DragPhase> {
        std::mem::take(&mut self.file_drag).then_some(DragPhase::Ended)
    }
}

/// The drag watch's state (managed by Tauri).
#[derive(Default)]
pub struct Drops(Mutex<DragWatch>);

fn emit_phase(app: &AppHandle, phase: DragPhase) {
    let name = match phase {
        DragPhase::Started => "started",
        DragPhase::Ended => "ended",
    };
    let _ = app.emit_to(ORB_LABEL, "drag-file", json!({ "phase": name }));
    band::band_show(
        app,
        match phase {
            DragPhase::Started => {
                json!({ "type": "start", "kind": "drop", "ttlMs": DROP_ZONE_MAX_MS })
            }
            DragPhase::Ended => json!({ "type": "end", "kind": "drop" }),
        },
    );
}

fn watch(app: &AppHandle, f: impl FnOnce(&mut DragWatch) -> Option<DragPhase>) {
    let phase = app
        .try_state::<Drops>()
        .and_then(|d| f(&mut d.0.lock().unwrap_or_else(|e| e.into_inner())));
    if let Some(phase) = phase {
        emit_phase(app, phase);
    }
}

/// Starts the drag watch (macOS); elsewhere the windows' own drag events stand in.
pub fn install(app: &AppHandle) {
    app.manage(Drops::default());
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || native::start(handle));
}

fn notice(app: &AppHandle, key: impl Serialize, count: usize) {
    band::band_show(
        app,
        json!({ "type": "start", "kind": "notice", "data": { "notice": key, "count": count } }),
    );
}

/// A drag over the orb's or the band's window (`WindowEvent::DragDrop`).
pub fn on_drag_drop(window: &Window, event: &DragDropEvent) {
    let label = window.label();
    if label != ORB_LABEL && label != BAND_LABEL {
        return;
    }
    let app = window.app_handle();
    let zone = |phase: &str| {
        let _ = app.emit_to(label, "drop-zone", json!({ "phase": phase }));
    };
    match event {
        DragDropEvent::Enter { paths, .. } if !paths.is_empty() => {
            zone("hover");
            // No global watch outside macOS: a file reaching Ifa starts the drop zones.
            #[cfg(not(target_os = "macos"))]
            watch(app, |w| {
                w.file_drag = true;
                Some(DragPhase::Started)
            });
        }
        DragDropEvent::Leave => {
            zone("leave");
            // Toward the band from the orb: it stays a few seconds to be reached.
            #[cfg(not(target_os = "macos"))]
            if label == ORB_LABEL {
                band::band_show(
                    app,
                    json!({ "type": "start", "kind": "drop", "ttlMs": LEAVE_GRACE_MS }),
                );
            }
        }
        DragDropEvent::Drop { paths, position } => {
            let scale = window.scale_factor().unwrap_or(1.0);
            take(app, label, paths, (position.x / scale, position.y / scale));
        }
        _ => {}
    }
}

/// The owner dropped `paths` on `via` (`orb` or `band`) at `at` (logical px in that window): the
/// regular files go to the brain; the orb is told where the file was let go and shown its icon.
fn take(app: &AppHandle, via: &str, paths: &[PathBuf], at: (f64, f64)) {
    // The drag is over, whether or not a release reaches the watch.
    watch(app, |w| w.on_up().or(Some(DragPhase::Ended)));
    let verdict = validate_drop(paths);
    log::info!(
        "drop on {via}: {} taken, {} offered",
        verdict.accepted.len(),
        paths.len()
    );
    let zone = |phase: &str, count: usize| {
        let _ = app.emit_to(via, "drop-zone", json!({ "phase": phase, "count": count }));
    };
    if verdict.accepted.is_empty() {
        zone("refused", 0);
        notice(app, verdict.refused.unwrap_or(Refusal::NotFile), 0);
        return;
    }
    let files: Vec<String> = verdict
        .accepted
        .iter()
        .filter_map(|p| p.to_str().map(String::from))
        .collect();
    let icon = verdict
        .accepted
        .first()
        .and_then(|p| crate::icons::file_icon(p));
    let (app, via) = (app.clone(), via.to_owned());
    tauri::async_runtime::spawn(async move {
        let count = files.len();
        let sent = app
            .state::<Supervisor>()
            .notify("files.dropped", json!({ "paths": files, "via": via }))
            .await;
        let zone = |phase: &str| {
            let _ = app.emit_to(&via, "drop-zone", json!({ "phase": phase, "count": count }));
        };
        if let Err(e) = sent {
            log::warn!("dropped files not handed to the brain: {e}");
            zone("refused");
            return notice(&app, "unavailable", 0);
        }
        let _ = app.emit_to(
            &via,
            "drop-zone",
            json!({ "phase": "accepted", "count": count, "icon": icon, "x": at.0, "y": at.1 }),
        );
        band::play(&app, band::Chime::Drop);
        match verdict.refused {
            Some(r) => notice(&app, r, 0),
            // On the band the drop zone folds: it says what it took (the orb shows it itself).
            None if via == BAND_LABEL => notice(&app, "filesReceived", count),
            None => {}
        }
    });
}

#[cfg(target_os = "macos")]
mod native {
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2_app_kit::{
        NSEvent, NSEventMask, NSEventType, NSPasteboard, NSPasteboardNameDrag,
        NSPasteboardTypeFileURL,
    };
    use tauri::{AppHandle, Manager};

    use super::{watch, DragWatch, Drops};

    fn drag_pasteboard() -> objc2::rc::Retained<NSPasteboard> {
        // SAFETY: an AppKit constant string, valid for the process.
        NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag })
    }

    /// The drag carries file URLs (types only: no content is read, no paste alert).
    fn has_files(pb: &NSPasteboard) -> bool {
        // SAFETY: an AppKit constant string, valid for the process.
        let file_url = unsafe { NSPasteboardTypeFileURL };
        pb.types()
            .is_some_and(|types| types.iter().any(|t| t.isEqualToString(file_url)))
    }

    /// Main thread: the monitor lives for the whole run (one token, never removed).
    pub fn start(app: AppHandle) {
        let pb = drag_pasteboard();
        if let Some(d) = app.try_state::<Drops>() {
            *d.0.lock().unwrap_or_else(|e| e.into_inner()) = DragWatch::new(pb.changeCount());
        }
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| {
            // SAFETY: AppKit hands the handler a live event.
            let event = unsafe { event.as_ref() };
            if event.r#type() == NSEventType::LeftMouseUp {
                return watch(&app, DragWatch::on_up);
            }
            let pb = drag_pasteboard();
            watch(&app, |w| w.on_drag(pb.changeCount(), || has_files(&pb)));
        });
        let mask = NSEventMask::LeftMouseDragged | NSEventMask::LeftMouseUp;
        if let Some(token) = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &handler)
        {
            // Kept for the app's lifetime.
            std::mem::forget(token);
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod native {
    use tauri::AppHandle;

    pub fn start(_app: AppHandle) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_watch_idle_costs_nothing() {
        let mut w = DragWatch::new(7);
        let mut asked = 0;
        // A plain drag (a window, a selection): the pasteboard never changes, its types are never read.
        for _ in 0..100 {
            assert_eq!(
                w.on_drag(7, || {
                    asked += 1;
                    true
                }),
                None
            );
        }
        assert_eq!(asked, 0);
        assert_eq!(w.on_up(), None);
        // A text drag changes it once: one look, no zones.
        assert_eq!(w.on_drag(8, || false), None);
        assert_eq!(w.on_drag(8, || unreachable!()), None);
        assert_eq!(w.on_up(), None);
        // A file drag: started once, ended once.
        assert_eq!(w.on_drag(9, || true), Some(DragPhase::Started));
        assert_eq!(w.on_drag(10, || unreachable!()), None);
        assert_eq!(w.on_up(), Some(DragPhase::Ended));
        assert_eq!(w.on_up(), None);
        // The same files left on the pasteboard do not start a new drag.
        assert_eq!(w.on_drag(10, || true), None);
    }

    fn file(dir: &Path, name: &str, len: u64) -> PathBuf {
        let p = dir.join(name);
        std::fs::File::create(&p).unwrap().set_len(len).unwrap();
        p
    }

    #[test]
    fn drop_paths_validated() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let a = file(&root, "devis-awa.pdf", 10);
        let b = file(&root, "notes.txt", 0);
        let ok = validate_drop(&[a.clone(), b.clone(), a.clone()]);
        assert_eq!(ok.accepted, vec![a.clone(), b.clone()]);
        assert_eq!(ok.refused, None);
        // A folder is refused (the band says so), the files beside it still go.
        let folder = root.join("Projets");
        std::fs::create_dir(&folder).unwrap();
        let mixed = validate_drop(&[folder.clone(), a.clone()]);
        assert_eq!(mixed.accepted, vec![a.clone()]);
        assert_eq!(mixed.refused, Some(Refusal::FolderRefused));
        // Too large, missing.
        let big = file(&root, "film.mov", MAX_BYTES + 1);
        assert_eq!(validate_drop(&[big]).refused, Some(Refusal::TooLarge));
        let gone = validate_drop(&[root.join("absent.txt")]);
        assert!(gone.accepted.is_empty() && gone.refused == Some(Refusal::NotFile));
        // No symlink escapes: a link to a file elsewhere is not followed.
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            let secret = file(outside.path(), "secret.txt", 3);
            let link = root.join("raccourci.txt");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            let v = validate_drop(&[link]);
            assert!(v.accepted.is_empty() && v.refused == Some(Refusal::NotFile));
        }
        // More than twenty files: nothing is taken.
        let many: Vec<PathBuf> = (0..=MAX_FILES)
            .map(|i| file(&root, &format!("f{i}.txt"), 1))
            .collect();
        assert_eq!(validate_drop(&many[..MAX_FILES]).accepted.len(), MAX_FILES);
        let v = validate_drop(&many);
        assert!(v.accepted.is_empty() && v.refused == Some(Refusal::TooMany));
    }

    #[test]
    fn refusals_are_band_notice_keys() {
        assert_eq!(
            serde_json::to_value([
                Refusal::FolderRefused,
                Refusal::TooMany,
                Refusal::TooLarge,
                Refusal::NotFile
            ])
            .unwrap(),
            json!(["folderRefused", "tooMany", "tooLarge", "notFile"])
        );
    }
}
