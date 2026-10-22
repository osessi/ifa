//! New-file observer: which folders may be watched, and when a file counts as arrived.
//!
//! Nothing here reads a folder's contents. [`classify_folder`] resolves a path without ever
//! looking inside Desktop, Documents, Downloads or iCloud Drive (a look inside may show the
//! macOS Files & Folders prompt, which only the owner's pick may cause). The OS watcher lives in
//! `macos/folders.rs`; the settling and rate rules are in [`Arrivals`], tested with a fake clock.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;

use crate::{Result, SignalsGuard};

/// Folders macOS guards with the Files & Folders permission (relative to the home folder).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardedFolder {
    Desktop,
    Documents,
    Downloads,
    ICloudDrive,
    CloudStorage,
}

pub const GUARDED_FOLDERS: [(&str, GuardedFolder); 5] = [
    ("Desktop", GuardedFolder::Desktop),
    ("Documents", GuardedFolder::Documents),
    ("Downloads", GuardedFolder::Downloads),
    ("Library/Mobile Documents", GuardedFolder::ICloudDrive),
    ("Library/CloudStorage", GuardedFolder::CloudStorage),
];

/// Other apps' data (relative to the home folder): the whole `~/Library` (containers, group
/// containers, Mail, Messages, Safari, browser profiles…) except the guarded cloud folders above,
/// and the Photos library.
pub const REFUSED_FOLDERS: [&str; 2] = ["Library", "Pictures/Photos Library.photoslibrary"];

/// External and network drives.
pub const VOLUMES: &str = "/Volumes";

pub const MAX_WATCHED_FOLDERS: usize = 8;
/// New files reported per folder and per minute at most; the rest are dropped and counted.
pub const FOLDER_EVENTS_PER_MINUTE: u32 = 20;
/// A file counts once its size has not changed for this long (downloads and copies finish first).
pub const SETTLE: Duration = Duration::from_secs(2);
/// Longest file name reported (characters).
pub const FILE_NAME_MAX: usize = 255;
const RATE_WINDOW: Duration = Duration::from_secs(60);
/// The same name is reported once in this window (FSEvents may repeat a creation flag).
const REPEAT_WINDOW: Duration = Duration::from_secs(60);
const MAX_LINKS: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderClass {
    Free,
    NeedsGrant(GuardedFolder),
}

/// Why a folder can never be watched (names as the protocol's `events.watch` reasons).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderRefusal {
    OtherAppsData,
    ExternalVolume,
    DeniedPath,
    Missing,
    NotFolder,
    /// Contains a guarded folder (`/`, `/Users`, the home folder): watching it would reach inside.
    TooBroad,
}

impl FolderRefusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OtherAppsData => "other_apps_data",
            Self::ExternalVolume => "external_volume",
            Self::DeniedPath => "denied_path",
            Self::Missing => "missing",
            Self::NotFolder => "not_folder",
            Self::TooBroad => "too_broad",
        }
    }
}

fn lower(c: &std::ffi::OsStr) -> String {
    c.to_string_lossy().to_lowercase()
}

/// `path` is `base` or below it, compared case-insensitively (macOS volumes usually are).
pub fn at_or_under(path: &Path, base: &Path) -> bool {
    let mut p = path.components();
    base.components().all(|b| {
        p.next()
            .is_some_and(|c| lower(c.as_os_str()) == lower(b.as_os_str()))
    })
}

/// A folder's identity: the same folder under another spelling (case, `/System/Volumes/Data`
/// firmlinks) has the same one.
type Ident = (u64, u64);

#[cfg(unix)]
fn ident(path: &Path) -> Option<Ident> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn ident(_path: &Path) -> Option<Ident> {
    None
}

/// The guarded and refused folders of a home, known by identity. Building it looks at each
/// folder itself (like a listing of its parent would), never inside one.
struct Places {
    home: PathBuf,
    guarded: Vec<(Ident, GuardedFolder)>,
    refused: Vec<Ident>,
}

impl Places {
    fn of(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            guarded: GUARDED_FOLDERS
                .iter()
                .filter_map(|(rel, g)| Some((ident(&home.join(rel))?, *g)))
                .collect(),
            refused: REFUSED_FOLDERS
                .iter()
                .filter_map(|rel| ident(&home.join(rel)))
                .collect(),
        }
    }

    /// `path` is itself a guarded folder (one look at `path`, which must not lie inside one).
    fn guarded(&self, path: &Path) -> Option<GuardedFolder> {
        let id = ident(path)?;
        self.guarded.iter().find(|(g, _)| *g == id).map(|(_, g)| *g)
    }

    /// The guarded folder `resolved` lies in, or whether it lies in a refused place: its
    /// ancestors are looked at from the root down, stopping at the first guarded one.
    fn place_of(&self, resolved: &Path) -> (Option<GuardedFolder>, bool) {
        let mut refused = false;
        let mut cur = PathBuf::new();
        for c in resolved.components() {
            cur.push(c);
            if let Some(g) = self.guarded(&cur) {
                return (Some(g), false);
            }
            refused |= ident(&cur).is_some_and(|id| self.refused.contains(&id));
        }
        (None, refused)
    }

    /// `resolved` is an ancestor of a guarded folder (the home folder, `/Users`, `/`).
    fn contains_guarded(&self, resolved: &Path) -> bool {
        let Some(id) = ident(resolved) else {
            return false;
        };
        GUARDED_FOLDERS.iter().any(|(rel, _)| {
            self.home
                .join(rel)
                .ancestors()
                .skip(1)
                .any(|a| ident(a) == Some(id))
        })
    }
}

/// Resolves `path` component by component, following links, but appends what lies inside a
/// guarded folder without touching it. Returns the path and whether some of it was appended
/// unchecked; `None` if it is relative, missing or a link loop.
fn resolve(path: &Path, places: &Places) -> Option<(PathBuf, bool)> {
    if !path.is_absolute() {
        return None;
    }
    let mut todo: VecDeque<OsString> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_os_string()),
            Component::ParentDir => Some("..".into()),
            _ => None,
        })
        .collect();
    let mut cur = PathBuf::from("/");
    let mut unchecked = false;
    let mut links = 0;
    while let Some(c) = todo.pop_front() {
        if c == ".." {
            // An unchecked component may be a link: its parent is unknown.
            if unchecked {
                return None;
            }
            cur.pop();
            continue;
        }
        // Once inside a guarded folder nothing more is looked at.
        if unchecked || places.guarded(&cur).is_some() {
            cur.push(&c);
            unchecked = true;
            continue;
        }
        let next = cur.join(&c);
        let meta = std::fs::symlink_metadata(&next).ok()?;
        if meta.file_type().is_symlink() {
            links += 1;
            if links > MAX_LINKS {
                return None;
            }
            let target = std::fs::read_link(&next).ok()?;
            if target.is_absolute() {
                cur = PathBuf::from("/");
            }
            for part in target.components().rev() {
                match part {
                    Component::Normal(n) => todo.push_front(n.to_os_string()),
                    Component::ParentDir => todo.push_front("..".into()),
                    _ => {}
                }
            }
        } else {
            // Not a link: `canonicalize` gives the name's real case without following anything.
            cur = std::fs::canonicalize(&next).ok()?;
        }
    }
    Some((cur, unchecked))
}

#[cfg(unix)]
fn device(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| m.dev())
}

#[cfg(not(unix))]
fn device(_path: &Path) -> Option<u64> {
    None
}

/// Classifies a folder the owner wants watched: its resolved path and whether it needs the
/// owner's pick first, or why it is refused. Links are followed (a link cannot launder a refused
/// place), but nothing inside a guarded folder is touched, so this never shows a prompt.
pub fn classify_folder(
    path: &Path,
    home: &Path,
    denied: &[PathBuf],
) -> std::result::Result<(PathBuf, FolderClass), FolderRefusal> {
    let home = std::fs::canonicalize(home).map_err(|_| FolderRefusal::Missing)?;
    let places = Places::of(&home);
    let (resolved, unchecked) = resolve(path, &places).ok_or(FolderRefusal::Missing)?;
    if !unchecked {
        let meta = std::fs::metadata(&resolved).map_err(|_| FolderRefusal::Missing)?;
        if !meta.is_dir() {
            return Err(FolderRefusal::NotFolder);
        }
    }
    if at_or_under(&resolved, Path::new(VOLUMES))
        || (!unchecked && device(&resolved) != device(&home))
    {
        return Err(FolderRefusal::ExternalVolume);
    }
    // Compared by identity, so another spelling of a guarded or refused folder is caught too.
    let (guarded, refused) = places.place_of(&resolved);
    if guarded.is_none() && refused {
        return Err(FolderRefusal::OtherAppsData);
    }
    if guarded.is_none() && places.contains_guarded(&resolved) {
        return Err(FolderRefusal::TooBroad);
    }
    let is_denied = denied.iter().any(|d| {
        let d = resolve(d, &places).map_or_else(|| d.clone(), |(r, _)| r);
        at_or_under(&resolved, &d)
    });
    if is_denied {
        return Err(FolderRefusal::DeniedPath);
    }
    Ok((
        resolved,
        guarded.map_or(FolderClass::Free, FolderClass::NeedsGrant),
    ))
}

/// Hidden files and the temporary names of downloads and editors.
pub fn ignored_name(name: &str) -> bool {
    let l = name.to_lowercase();
    name.starts_with('.')
        || name.starts_with("~$")
        || [".crdownload", ".part", ".download", ".tmp"]
            .iter()
            .any(|s| l.ends_with(s))
}

/// The name as reported: control and invisible characters removed, at most 255 characters.
pub fn clean_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control() && !crate::calendar::invisible(*c))
        .take(FILE_NAME_MAX)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileAdded {
    pub folder: PathBuf,
    pub name: String,
    pub at: SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderEvent {
    Added(FileAdded),
    /// The folder cannot be read any more (access revoked in System Settings): no longer watched.
    Denied(PathBuf),
}

/// What a look at one file found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    File(u64),
    /// Missing, a folder or a link.
    Gone,
    Denied,
}

/// One `lstat` of a file in a watched folder (never a listing).
pub fn probe_file(path: &Path) -> Probe {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Probe::File(m.len()),
        Ok(_) => Probe::Gone,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Probe::Denied,
        Err(_) => Probe::Gone,
    }
}

struct Watched {
    path: PathBuf,
    window: Option<(Instant, u32)>,
    dead: bool,
}

struct Pending {
    folder: usize,
    name: String,
    size: u64,
    check_at: Instant,
}

/// New files of the watched folders, from raw change notices to reported arrivals: top level
/// only, temporary and hidden names ignored, size stable for [`SETTLE`], at most
/// [`FOLDER_EVENTS_PER_MINUTE`] per folder.
pub struct Arrivals {
    folders: Vec<Watched>,
    pending: Vec<Pending>,
    recent: VecDeque<(usize, String, Instant)>,
    /// Arrivals dropped by the rate cap.
    pub dropped: u64,
}

impl Arrivals {
    pub fn new(folders: &[PathBuf]) -> Self {
        Self {
            folders: folders
                .iter()
                .map(|p| Watched {
                    path: p.clone(),
                    window: None,
                    dead: false,
                })
                .collect(),
            pending: Vec::new(),
            recent: VecDeque::new(),
            dropped: 0,
        }
    }

    fn deny(&mut self, folder: usize) -> FolderEvent {
        self.folders[folder].dead = true;
        self.pending.retain(|p| p.folder != folder);
        FolderEvent::Denied(self.folders[folder].path.clone())
    }

    /// The live watched folder `path` sits in directly, when its name is not ignored.
    fn folder_of(&self, path: &Path) -> Option<usize> {
        let parent = path.parent()?;
        let name = path.file_name()?.to_str()?;
        if ignored_name(name) {
            return None;
        }
        self.folders
            .iter()
            .position(|f| !f.dead && f.path == parent)
    }

    /// Whether a change at `path` concerns a watched folder at all: checked before the file is
    /// looked at, so nothing outside the watched folders' top level is ever probed.
    pub fn accepts(&self, path: &Path) -> bool {
        self.folder_of(path).is_some()
    }

    /// A path changed (`created`: created or renamed there). Only a revoked access is reported
    /// at once; arrivals come from [`Arrivals::due`].
    pub fn changed(
        &mut self,
        path: &Path,
        created: bool,
        probe: Probe,
        now: Instant,
    ) -> Option<FolderEvent> {
        let folder = self.folder_of(path)?;
        let name = path.file_name()?.to_str()?;
        let at = self
            .pending
            .iter()
            .position(|p| p.folder == folder && p.name == name);
        match (probe, at) {
            (Probe::Denied, _) => return Some(self.deny(folder)),
            (Probe::Gone, Some(i)) => {
                self.pending.remove(i);
            }
            (Probe::File(size), Some(i)) => {
                self.pending[i].size = size;
                self.pending[i].check_at = now + SETTLE;
            }
            (Probe::File(size), None) if created => self.pending.push(Pending {
                folder,
                name: name.to_string(),
                size,
                check_at: now + SETTLE,
            }),
            _ => {}
        }
        None
    }

    /// When [`Arrivals::due`] should run next (`None`: nothing pending).
    pub fn next_check(&self) -> Option<Instant> {
        self.pending.iter().map(|p| p.check_at).min()
    }

    /// Looks again at the files whose settle time is over; reports those whose size held.
    pub fn due(
        &mut self,
        now: Instant,
        wall: SystemTime,
        probe: impl Fn(&Path) -> Probe,
    ) -> Vec<FolderEvent> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].check_at > now {
                i += 1;
                continue;
            }
            let folder = self.pending[i].folder;
            let path = self.folders[folder].path.join(&self.pending[i].name);
            match probe(&path) {
                Probe::Denied => {
                    out.push(self.deny(folder));
                    i = 0;
                }
                Probe::Gone => {
                    self.pending.remove(i);
                }
                Probe::File(size) if size != self.pending[i].size => {
                    self.pending[i].size = size;
                    self.pending[i].check_at = now + SETTLE;
                    i += 1;
                }
                Probe::File(_) => {
                    let p = self.pending.remove(i);
                    if let Some(ev) = self.report(p, now, wall) {
                        out.push(ev);
                    }
                }
            }
        }
        out
    }

    fn report(&mut self, p: Pending, now: Instant, wall: SystemTime) -> Option<FolderEvent> {
        while self
            .recent
            .front()
            .is_some_and(|r| now.saturating_duration_since(r.2) > REPEAT_WINDOW)
        {
            self.recent.pop_front();
        }
        if self.recent.iter().any(|r| r.0 == p.folder && r.1 == p.name) {
            return None;
        }
        let f = &mut self.folders[p.folder];
        let (start, count) = match f.window {
            Some((start, count)) if now.saturating_duration_since(start) < RATE_WINDOW => {
                (start, count)
            }
            _ => (now, 0),
        };
        if count >= FOLDER_EVENTS_PER_MINUTE {
            self.dropped += 1;
            return None;
        }
        f.window = Some((start, count + 1));
        let name = clean_name(&p.name);
        if name.is_empty() {
            return None;
        }
        let folder = f.path.clone();
        self.recent.push_back((p.folder, p.name, now));
        Some(FolderEvent::Added(FileAdded {
            folder,
            name,
            at: wall,
        }))
    }
}

pub type FolderCallback = Box<dyn Fn(FolderEvent) + Send + Sync>;

pub trait FolderWatcher: Send + Sync {
    /// Reports new files of `folders` (resolved paths, at most [`MAX_WATCHED_FOLDERS`]) until the
    /// guard is dropped. Event-driven; never lists a folder.
    fn watch(&self, folders: &[PathBuf], on_event: FolderCallback) -> Result<SignalsGuard>;
}

/// Never reports anything.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnsupportedFolderWatcher;

impl FolderWatcher for UnsupportedFolderWatcher {
    fn watch(&self, _folders: &[PathBuf], _on_event: FolderCallback) -> Result<SignalsGuard> {
        Ok(SignalsGuard::new(|| {}))
    }
}

type Live = Arc<Mutex<Option<(u64, Vec<PathBuf>, Arc<dyn Fn(FolderEvent) + Send + Sync>)>>>;

/// Test double: remembers the folders of the live watch; `emit` calls its callback.
#[derive(Default)]
pub struct FakeFolderWatcher {
    live: Live,
    next: std::sync::atomic::AtomicU64,
}

impl FakeFolderWatcher {
    /// Folders of the live watch (`None`: no watch).
    pub fn watched(&self) -> Option<Vec<PathBuf>> {
        self.live
            .lock()
            .unwrap()
            .as_ref()
            .map(|(_, f, _)| f.clone())
    }

    pub fn emit(&self, ev: FolderEvent) {
        let cb = self
            .live
            .lock()
            .unwrap()
            .as_ref()
            .map(|(_, _, cb)| cb.clone());
        if let Some(cb) = cb {
            cb(ev);
        }
    }
}

impl FolderWatcher for FakeFolderWatcher {
    fn watch(&self, folders: &[PathBuf], on_event: FolderCallback) -> Result<SignalsGuard> {
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *self.live.lock().unwrap() = Some((id, folders.to_vec(), on_event.into()));
        let live = self.live.clone();
        Ok(SignalsGuard::new(move || {
            let mut live = live.lock().unwrap();
            if live.as_ref().is_some_and(|l| l.0 == id) {
                *live = None;
            }
        }))
    }
}
