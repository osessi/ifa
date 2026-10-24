//! Folders the event automations wait on: the owner's grants, held by the core in its own file,
//! the `events.watch` answer and `system.file_added` to the brain.
//!
//! macOS's Files & Folders prompt may only follow the owner's pick in the settings
//! (`folder_pick`). `events.watch` decides from the folder's class and the grants file alone: a
//! guarded folder (Desktop, Documents, Downloads, iCloud Drive) not picked yet is `needs_pick`
//! and is not watched.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use ifa_platform::folders::at_or_under;
use ifa_platform::{
    classify_folder, FolderClass, FolderEvent, FolderRefusal, FolderWatcher, SignalsGuard,
    MAX_WATCHED_FOLDERS,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};

use crate::agent::{check_window, SETTINGS_LABEL};
use crate::brain::Supervisor;
use crate::core_api::CoreApi;
use crate::screen_api::BrainNotifier;

/// File name in the application data folder.
pub const FILE_NAME: &str = "folder_grants.json";
/// Brain setting with Legba's denied paths (`~` allowed), refused as watched folders too.
pub const DENIED_PATHS_KEY: &str = "legba.denied_paths";
/// Legba's default (`DEFAULT_DENIED_PATHS` of the brain's policy).
const DEFAULT_DENIED_PATHS: [&str; 3] = ["~/.ssh", "~/.gnupg", "~/Library/Keychains"];
const MAX_GRANTS: usize = 8;
/// A file Ifa moved into a folder within this long is its own action.
const OWN_ACTION: Duration = Duration::from_secs(10);
const OWN_KEPT: usize = 32;

/// One folder the owner picked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    pub path: PathBuf,
    /// `free`, or the guarded folder (`downloads`, `icloud_drive`…).
    pub class: String,
    pub granted: bool,
    pub checked_at: u64,
}

/// Answer of `folder_pick` (`reason`: a refusal, `access_denied` or `cancelled`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FolderPickResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
}

fn refused(reason: &'static str) -> FolderPickResult {
    FolderPickResult {
        ok: false,
        path: None,
        reason: Some(reason),
    }
}

fn class_name(class: FolderClass) -> String {
    match class {
        FolderClass::Free => "free".into(),
        FolderClass::NeedsGrant(g) => serde_json::to_value(g)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default(),
    }
}

/// Missing file: no grant. Unreadable or invalid: no grant either (logged), so nothing guarded
/// is watched.
pub fn load(path: &Path) -> Vec<Grant> {
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Vec<Grant>>(&text) {
            Ok(g) if g.len() <= MAX_GRANTS => g,
            _ => {
                log::error!("folder grants invalid");
                Vec::new()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            log::error!("folder grants unreadable: {e}");
            Vec::new()
        }
    }
}

/// Atomic write (sibling temporary file, then rename).
pub fn save(path: &Path, grants: &[Grant]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string(grants).map_err(std::io::Error::other)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

fn expand(path: &str, home: &Path) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if path == "~" => home.to_path_buf(),
        None => PathBuf::from(path),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Grants, denied paths and the live watch.
pub struct Folders {
    home: Option<PathBuf>,
    file: Option<PathBuf>,
    grants: Mutex<Vec<Grant>>,
    /// Denied paths as stored (`~` not expanded).
    denied: RwLock<Vec<String>>,
    watcher: Arc<dyn FolderWatcher>,
    watch: Mutex<Option<SignalsGuard>>,
    notifier: OnceLock<BrainNotifier>,
    /// Where `system.move` put items lately (resolved paths).
    own: Mutex<VecDeque<(PathBuf, Instant)>>,
}

impl Folders {
    pub fn new(
        file: Option<PathBuf>,
        watcher: Arc<dyn FolderWatcher>,
        home: Option<PathBuf>,
    ) -> Self {
        let grants = file.as_deref().map(load).unwrap_or_default();
        Self {
            home,
            file,
            grants: Mutex::new(grants),
            denied: RwLock::new(DEFAULT_DENIED_PATHS.map(String::from).to_vec()),
            watcher,
            watch: Mutex::new(None),
            notifier: OnceLock::new(),
            own: Mutex::default(),
        }
    }

    /// No folder, nothing watched (the default of a core without them).
    pub fn unsupported() -> Self {
        Self::new(None, Arc::new(ifa_platform::UnsupportedFolderWatcher), None)
    }

    pub fn set_brain_notifier(&self, notifier: BrainNotifier) {
        if self.notifier.set(notifier).is_err() {
            log::warn!("brain notifier already set for the folders");
        }
    }

    /// From the brain setting (`null` or invalid: Legba's default).
    pub fn set_denied_paths(&self, value: &Value) {
        let list = serde_json::from_value::<Vec<String>>(value.clone())
            .unwrap_or_else(|_| DEFAULT_DENIED_PATHS.map(String::from).to_vec());
        *self.denied.write().unwrap_or_else(|e| e.into_inner()) = list;
    }

    /// Legba's denied paths cover `path` (each denied folder canonicalised when it exists, case
    /// ignored). `system.move` asks at move time, on the canonical source and destination.
    pub fn denies(&self, path: &Path) -> bool {
        let Some(home) = self.home.as_deref() else {
            return false;
        };
        self.denied
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|d| expand(d, home))
            .any(|d| {
                let real = d.canonicalize().unwrap_or_else(|_| d.clone());
                at_or_under(path, &real) || at_or_under(path, &d)
            })
    }

    pub fn grants(&self) -> Vec<Grant> {
        self.grants
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn classify(&self, path: &Path) -> Result<(PathBuf, FolderClass), FolderRefusal> {
        let home = self.home.as_deref().ok_or(FolderRefusal::Missing)?;
        let denied: Vec<PathBuf> = self
            .denied
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|d| expand(d, home))
            .collect();
        classify_folder(path, home, &denied)
    }

    fn grant_of(&self, path: &Path) -> Option<Grant> {
        self.grants()
            .into_iter()
            .find(|g| at_or_under(path, &g.path) && at_or_under(&g.path, path))
    }

    fn record(&self, grant: Grant) -> Result<(), String> {
        let mut grants = self.grants.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = grants.clone();
        next.retain(|g| g.path != grant.path);
        if next.len() == MAX_GRANTS {
            // The oldest pick makes room.
            if let Some(i) = (0..next.len()).min_by_key(|&i| next[i].checked_at) {
                next.remove(i);
            }
        }
        next.push(grant);
        if let Some(file) = &self.file {
            save(file, &next).map_err(|e| format!("folder grants not saved: {e}"))?;
        }
        *grants = next;
        Ok(())
    }

    /// The owner picked `picked` in the settings. A guarded folder is opened once by `probe`
    /// (macOS may ask then); the answer is recorded.
    pub fn pick(&self, picked: &Path, probe: impl FnOnce(&Path) -> bool) -> FolderPickResult {
        let class = match self.classify(picked) {
            Ok((_, class)) => class,
            Err(r) => return refused(r.as_str()),
        };
        let granted = match class {
            FolderClass::Free => true,
            FolderClass::NeedsGrant(_) => probe(picked),
        };
        // Once readable, the folder is resolved fully (a link inside cannot lead elsewhere).
        let path = match granted.then(|| std::fs::canonicalize(picked)) {
            Some(Ok(full)) => match self.classify(&full) {
                Ok((path, _)) => path,
                Err(r) => return refused(r.as_str()),
            },
            Some(Err(_)) => return refused(FolderRefusal::Missing.as_str()),
            None => match self.classify(picked) {
                Ok((path, _)) => path,
                Err(r) => return refused(r.as_str()),
            },
        };
        let grant = Grant {
            path: path.clone(),
            class: class_name(class),
            granted,
            checked_at: now_ms(),
        };
        if let Err(e) = self.record(grant) {
            log::error!("{e}");
            return refused("unsaved");
        }
        FolderPickResult {
            ok: granted,
            path: Some(path),
            reason: (!granted).then_some("access_denied"),
        }
    }

    /// `events.watch` for the folders: answered from the class and the grants alone (never a
    /// probe); the accepted ones replace the live watch.
    pub fn watch(self: &Arc<Self>, folders: &[String]) -> Value {
        let mut answers = Vec::new();
        let mut accepted: Vec<PathBuf> = Vec::new();
        for folder in folders.iter().take(MAX_WATCHED_FOLDERS) {
            // The brain may pass the owner's `~/…` form as the model wrote it.
            let path = match self.home.as_deref() {
                Some(home) => expand(folder, home),
                None => PathBuf::from(folder),
            };
            let answer = match self.classify(&path) {
                Err(r) => Err(r.as_str()),
                Ok((path, FolderClass::Free)) => Ok(path),
                Ok((path, FolderClass::NeedsGrant(_))) => match self.grant_of(&path) {
                    None => Err("needs_pick"),
                    Some(g) if !g.granted => Err("access_denied"),
                    // Granted: looking at it cannot prompt any more.
                    Some(g) if !g.path.is_dir() => Err(FolderRefusal::Missing.as_str()),
                    Some(g) => Ok(g.path),
                },
            };
            answers.push(match answer {
                Ok(path) => {
                    if !accepted.contains(&path) {
                        accepted.push(path.clone());
                    }
                    json!({ "path": path, "ok": true })
                }
                Err(reason) => json!({ "path": folder, "ok": false, "reason": reason }),
            });
        }
        self.restart(accepted);
        json!({ "ok": true, "folders": answers })
    }

    fn restart(self: &Arc<Self>, folders: Vec<PathBuf>) {
        let mut live = self.watch.lock().unwrap_or_else(|e| e.into_inner());
        // The old watch stops before the new one starts.
        *live = None;
        if folders.is_empty() {
            return;
        }
        let me = Arc::downgrade(self);
        match self.watcher.watch(
            &folders,
            Box::new(move |ev| {
                if let Some(me) = me.upgrade() {
                    me.on_event(ev);
                }
            }),
        ) {
            Ok(guard) => *live = Some(guard),
            Err(e) => log::warn!("folders not watched: {e}"),
        }
    }

    fn notify(&self, method: &'static str, params: Value) {
        match self.notifier.get() {
            Some(n) => n(method, params),
            None => log::debug!("{method} without a brain notifier"),
        }
    }

    fn on_event(&self, ev: FolderEvent) {
        match ev {
            FolderEvent::Added(f) => {
                let at =
                    f.at.duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0);
                let own = self.is_own(&f.folder.join(&f.name));
                self.notify(
                    "system.file_added",
                    json!({ "folder": f.folder, "name": f.name, "at": at, "ownAction": own }),
                );
            }
            FolderEvent::Denied(folder) => {
                // macOS does not ask again after a denial, and Ifa never retries on its own.
                if let Some(mut g) = self.grant_of(&folder) {
                    g.granted = false;
                    g.checked_at = now_ms();
                    if let Err(e) = self.record(g) {
                        log::error!("{e}");
                    }
                }
                self.notify(
                    "system.folder_denied",
                    json!({ "folder": folder, "reason": "access_denied" }),
                );
            }
        }
    }

    /// `system.move` put an item at `landed`.
    pub fn note_own(&self, landed: &Path) {
        let resolved = match (landed.parent(), landed.file_name()) {
            (Some(dir), Some(name)) => dir
                .canonicalize()
                .map(|d| d.join(name))
                .unwrap_or_else(|_| landed.to_path_buf()),
            _ => return,
        };
        let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        if own.len() == OWN_KEPT {
            own.pop_front();
        }
        own.push_back((resolved, Instant::now()));
    }

    fn is_own(&self, path: &Path) -> bool {
        let now = Instant::now();
        self.own
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|(p, at)| {
                now.saturating_duration_since(*at) <= OWN_ACTION
                    && at_or_under(p, path)
                    && at_or_under(path, p)
            })
    }
}

/// Reads `legba.denied_paths` into the core's cache (on each ready brain).
pub async fn sync_denied_paths(app: AppHandle) {
    let supervisor = app.state::<Supervisor>();
    match supervisor
        .call("settings.get", json!({ "key": DENIED_PATHS_KEY }))
        .await
    {
        Ok(r) => app
            .state::<Arc<CoreApi>>()
            .folders()
            .set_denied_paths(r.get("value").unwrap_or(&Value::Null)),
        Err(e) => log::warn!("denied paths not read: {e}"),
    }
}

/// Settings button « Choisir un dossier »: the system folder picker, then, for a guarded folder,
/// the one look inside that may show macOS's prompt, as the result of that pick.
#[tauri::command]
pub async fn folder_pick(
    app: AppHandle,
    window: tauri::Window,
    core: State<'_, Arc<CoreApi>>,
) -> Result<FolderPickResult, String> {
    use tauri_plugin_dialog::DialogExt;
    check_window(window.label(), &[SETTINGS_LABEL])?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut panel = app.dialog().file();
    if let Some(parent) = app.get_webview_window(SETTINGS_LABEL) {
        panel = panel.set_parent(&parent);
    }
    panel.pick_folder(move |p| {
        let _ = tx.send(p.and_then(|p| p.into_path().ok()));
    });
    let Some(picked) = rx.await.ok().flatten() else {
        return Ok(refused("cancelled"));
    };
    let folders = core.folders().clone();
    tauri::async_runtime::spawn_blocking(move || {
        folders.pick(&picked, |p| {
            #[cfg(target_os = "macos")]
            return ifa_platform::macos::request::probe_folder_access(p);
            #[cfg(not(target_os = "macos"))]
            return std::fs::read_dir(p).is_ok();
        })
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ifa_platform::{FakeFolderWatcher, FileAdded};
    use std::time::SystemTime;

    struct Env {
        _dir: tempfile::TempDir,
        home: PathBuf,
        file: PathBuf,
        fake: Arc<FakeFolderWatcher>,
        folders: Arc<Folders>,
        sent: Arc<Mutex<Vec<(&'static str, Value)>>>,
    }

    fn env() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap().join("me");
        for sub in ["Downloads/Factures", "Projets", "Library/Mail", ".ssh"] {
            std::fs::create_dir_all(home.join(sub)).unwrap();
        }
        let file = dir.path().join("data").join(FILE_NAME);
        let fake = Arc::new(FakeFolderWatcher::default());
        let folders = Arc::new(Folders::new(
            Some(file.clone()),
            fake.clone(),
            Some(home.clone()),
        ));
        let sent = Arc::new(Mutex::new(Vec::new()));
        let sink = sent.clone();
        folders.set_brain_notifier(Box::new(move |m, p| sink.lock().unwrap().push((m, p))));
        Env {
            _dir: dir,
            home,
            file,
            fake,
            folders,
            sent,
        }
    }

    fn watch(e: &Env, folders: &[PathBuf]) -> Value {
        let list: Vec<String> = folders.iter().map(|p| p.to_string_lossy().into()).collect();
        e.folders.watch(&list)
    }

    #[test]
    fn watch_skips_guarded_without_grant() {
        let e = env();
        let downloads = e.home.join("Downloads/Factures");
        let projets = e.home.join("Projets");
        let r = watch(
            &e,
            &[
                downloads.clone(),
                projets.clone(),
                e.home.join("Library/Mail"),
            ],
        );
        assert_eq!(r["folders"][0]["ok"], false);
        assert_eq!(r["folders"][0]["reason"], "needs_pick");
        assert_eq!(r["folders"][1], json!({ "path": projets, "ok": true }));
        assert_eq!(r["folders"][2]["reason"], "other_apps_data");
        assert_eq!(e.fake.watched(), Some(vec![projets.clone()]));

        // A pick that macOS refuses: recorded, still not watched.
        let picked = e.folders.pick(&downloads, |_| false);
        assert_eq!(picked.reason, Some("access_denied"));
        let r = watch(&e, std::slice::from_ref(&downloads));
        assert_eq!(r["folders"][0]["reason"], "access_denied");
        assert_eq!(e.fake.watched(), None);

        // Granted by the owner's pick: watched, and kept in the core's file.
        let mut probed = None;
        let picked = e.folders.pick(&downloads, |p| {
            probed = Some(p.to_path_buf());
            true
        });
        assert!(picked.ok);
        assert_eq!(probed, Some(downloads.clone()));
        let r = watch(&e, std::slice::from_ref(&downloads));
        assert_eq!(r["folders"][0], json!({ "path": downloads, "ok": true }));
        assert_eq!(e.fake.watched(), Some(vec![downloads.clone()]));
        assert_eq!(load(&e.file).len(), 1);
    }

    #[test]
    fn pick_free_never_probes_and_refused_is_not_recorded() {
        let e = env();
        let r = e.folders.pick(&e.home.join("Projets"), |_| {
            panic!("free folders are not probed")
        });
        assert!(r.ok);
        let r = e.folders.pick(&e.home.join(".ssh"), |_| panic!("refused"));
        assert_eq!(r.reason, Some("denied_path"));
        let r = e
            .folders
            .pick(&e.home.join("Library/Mail"), |_| panic!("refused"));
        assert_eq!(r.reason, Some("other_apps_data"));
        assert_eq!(e.folders.grants().len(), 1);
        assert_eq!(e.folders.grants()[0].class, "free");
    }

    #[test]
    fn tilde_folders_are_expanded() {
        let e = env();
        let r = e
            .folders
            .watch(&["~/Projets".to_string(), "~/Downloads".to_string()]);
        assert_eq!(
            r["folders"][0],
            json!({ "path": e.home.join("Projets"), "ok": true })
        );
        assert_eq!(r["folders"][1]["reason"], "needs_pick");
        assert_eq!(e.fake.watched(), Some(vec![e.home.join("Projets")]));
    }

    #[test]
    fn denied_paths_follow_the_brain_setting() {
        let e = env();
        e.folders.set_denied_paths(&json!(["~/Projets"]));
        let r = watch(&e, &[e.home.join("Projets")]);
        assert_eq!(r["folders"][0]["reason"], "denied_path");
        e.folders.set_denied_paths(&Value::Null);
        let r = watch(&e, &[e.home.join(".ssh")]);
        assert_eq!(r["folders"][0]["reason"], "denied_path");
    }

    #[test]
    fn revoked_access_stops_watch() {
        let e = env();
        let downloads = e.home.join("Downloads/Factures");
        assert!(e.folders.pick(&downloads, |_| true).ok);
        watch(&e, std::slice::from_ref(&downloads));
        e.fake.emit(FolderEvent::Denied(downloads.clone()));
        assert_eq!(
            e.sent.lock().unwrap().last().unwrap(),
            &(
                "system.folder_denied",
                json!({ "folder": downloads, "reason": "access_denied" })
            )
        );
        assert!(!e.folders.grants()[0].granted);
        assert!(!load(&e.file)[0].granted);
        // The brain asks again: no longer watched, and nothing probes.
        let r = watch(&e, std::slice::from_ref(&downloads));
        assert_eq!(r["folders"][0]["reason"], "access_denied");
        assert_eq!(e.fake.watched(), None);
    }

    #[test]
    fn file_added_marks_own_moves() {
        let e = env();
        let projets = e.home.join("Projets");
        watch(&e, std::slice::from_ref(&projets));
        e.folders.note_own(&projets.join("mine.pdf"));
        for name in ["mine.pdf", "theirs.pdf"] {
            e.fake.emit(FolderEvent::Added(FileAdded {
                folder: projets.clone(),
                name: name.into(),
                at: SystemTime::UNIX_EPOCH + Duration::from_millis(5),
            }));
        }
        let sent = e.sent.lock().unwrap();
        assert_eq!(sent[0].0, "system.file_added");
        assert_eq!(
            sent[0].1,
            json!({ "folder": projets, "name": "mine.pdf", "at": 5, "ownAction": true })
        );
        assert_eq!(sent[1].1["ownAction"], false);
    }

    #[tokio::test]
    async fn events_watch_goes_through_the_core() {
        use crate::brain::InboundHandler;
        let e = env();
        let api = CoreApi::new(Arc::new(ifa_vault::MemoryVault::new())).with_folders(Folders::new(
            Some(e.file.clone()),
            e.fake.clone(),
            Some(e.home.clone()),
        ));
        let projets = e.home.join("Projets");
        let r = api
            .request(
                "events.watch",
                json!({ "apps": [], "folders": [projets, e.home.join("Downloads")] }),
            )
            .await
            .unwrap();
        assert_eq!(r["folders"][0]["ok"], true);
        assert_eq!(r["folders"][1]["reason"], "needs_pick");
        assert_eq!(e.fake.watched(), Some(vec![projets]));
    }

    #[tokio::test]
    async fn folders_granted_lists_only_readable_picks() {
        use crate::brain::InboundHandler;
        let e = env();
        let projets = e.home.join("Projets");
        assert!(e.folders.pick(&projets, |_| true).ok);
        assert!(!e.folders.pick(&e.home.join("Downloads"), |_| false).ok);
        let api = CoreApi::new(Arc::new(ifa_vault::MemoryVault::new())).with_folders(Folders::new(
            Some(e.file.clone()),
            e.fake.clone(),
            Some(e.home.clone()),
        ));
        let r = api.request("folders.granted", json!({})).await.unwrap();
        assert_eq!(r, json!({ "folders": [projets] }));
    }

    #[test]
    fn denied_paths_cover_their_contents_whatever_the_case() {
        let e = env();
        e.folders.set_denied_paths(&json!(["~/Projets"]));
        assert!(e.folders.denies(&e.home.join("Projets")));
        assert!(e.folders.denies(&e.home.join("projets").join("x.pdf")));
        assert!(!e.folders.denies(&e.home.join("Downloads").join("Factures")));
        // The default list stays in force.
        e.folders.set_denied_paths(&Value::Null);
        assert!(e.folders.denies(&e.home.join(".ssh").join("id")));
    }

    #[test]
    fn grants_are_capped() {
        let e = env();
        for i in 0..10 {
            let dir = e.home.join(format!("d{i}"));
            std::fs::create_dir_all(&dir).unwrap();
            assert!(e.folders.pick(&dir, |_| true).ok);
        }
        assert_eq!(load(&e.file).len(), MAX_GRANTS);
        std::fs::write(&e.file, "{").unwrap();
        assert!(load(&e.file).is_empty(), "invalid file: no grant");
    }
}
