//! Activity tracking in the core: the platform tracker runs while `activity.enabled` is not
//! `false` (started once the brain is ready); closed sessions pass the core's own filter
//! (`activity-filter.json`, plus Legba's denied apps) and go to the brain as
//! `activity.sessions`. Session content is never logged.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use ifa_platform::{
    ActivitySessionOut, ActivityTracker, FocusChange, SessionAggregator, TrackFilter, TrackerGuard,
    DEFAULT_NEVER_BUNDLE_IDS, DEFAULT_NEVER_TITLE_PATTERNS,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};

use crate::brain::{RpcError, Supervisor};
use crate::core_api::CoreApi;
use crate::denied_apps::is_bundle_id;

/// File in the app data dir, written only by the core.
pub const FILE_NAME: &str = "activity-filter.json";
/// Setting written only through `activity_set_enabled`.
pub const ENABLED_KEY: &str = "activity.enabled";
/// Sessions kept while the brain is away; the oldest go first.
const MAX_BUFFERED: usize = 500;
/// Protocol limit of one `activity.sessions` notification.
const CHUNK: usize = 100;
const MAX_ENTRIES: usize = 200;
const MAX_ENTRY_CHARS: usize = 128;

/// The part of the filter the owner edits. The built-in never-list (password managers, private
/// browsing, bank titles) always applies too: removing an entry here never re-enables it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActivityFilter {
    pub never_bundle_ids: Vec<String>,
    pub never_title_patterns: Vec<String>,
}

impl ActivityFilter {
    pub fn defaults() -> Self {
        Self {
            never_bundle_ids: DEFAULT_NEVER_BUNDLE_IDS.map(String::from).to_vec(),
            never_title_patterns: DEFAULT_NEVER_TITLE_PATTERNS.map(String::from).to_vec(),
        }
    }

    /// Entries trimmed; at most 200 per list, each 1..128 characters; bundle ids well formed.
    pub fn validated(self) -> Result<Self, String> {
        let list = |items: Vec<String>, bundle: bool| -> Result<Vec<String>, String> {
            if items.len() > MAX_ENTRIES {
                return Err(format!("at most {MAX_ENTRIES} entries"));
            }
            items
                .into_iter()
                .map(|s| {
                    let s = s.trim().to_string();
                    let n = s.chars().count();
                    if n == 0 || n > MAX_ENTRY_CHARS {
                        return Err(format!("each entry: 1 to {MAX_ENTRY_CHARS} characters"));
                    }
                    if bundle && !is_bundle_id(&s) {
                        return Err("invalid bundle id".into());
                    }
                    Ok(s)
                })
                .collect()
        };
        Ok(Self {
            never_bundle_ids: list(self.never_bundle_ids, true)?,
            never_title_patterns: list(self.never_title_patterns, false)?,
        })
    }
}

/// Absent: defaults. Unreadable or invalid: `None` (nothing is kept until it is rewritten).
pub fn load(path: &Path) -> Option<ActivityFilter> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Some(ActivityFilter::defaults())
        }
        Err(e) => {
            log::error!("activity filter unreadable: {e}");
            return None;
        }
    };
    let filter = serde_json::from_str::<ActivityFilter>(&text)
        .map_err(|e| e.to_string())
        .and_then(ActivityFilter::validated);
    if filter.is_err() {
        log::error!("activity filter invalid");
    }
    filter.ok()
}

/// Atomic write (sibling temporary file, then rename).
pub fn save(path: &Path, filter: &ActivityFilter) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string(filter).map_err(std::io::Error::other)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// Legba's denied apps as the core applies them (`None`: list unavailable).
pub type DeniedApps = Arc<dyn Fn() -> Option<Vec<String>> + Send + Sync>;
/// Called after a session is queued (sends the queue to the brain).
pub type OnSession = Arc<dyn Fn() + Send + Sync>;

struct Tracking {
    filter: Option<ActivityFilter>,
    aggregator: SessionAggregator,
    outbox: VecDeque<ActivitySessionOut>,
    guard: Option<Box<dyn TrackerGuard>>,
}

pub struct Activity {
    tracker: Arc<dyn ActivityTracker>,
    file: PathBuf,
    denied: DeniedApps,
    state: Mutex<Tracking>,
    /// Serialises "read or write the setting, then start or stop".
    change: tokio::sync::Mutex<()>,
}

impl Activity {
    pub fn new(tracker: Arc<dyn ActivityTracker>, file: PathBuf, denied: DeniedApps) -> Self {
        Self {
            tracker,
            state: Mutex::new(Tracking {
                filter: load(&file),
                aggregator: SessionAggregator::new(TrackFilter::defaults()),
                outbox: VecDeque::new(),
                guard: None,
            }),
            file,
            denied,
            change: tokio::sync::Mutex::new(()),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, Tracking> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_running(&self) -> bool {
        self.state().guard.is_some()
    }

    /// Starts the tracker (no-op when running).
    pub fn start(self: &Arc<Self>, on_session: OnSession) -> Result<(), String> {
        if self.is_running() {
            return Ok(());
        }
        let me: Weak<Self> = Arc::downgrade(self);
        let sink = Arc::new(move |change: FocusChange| {
            if let Some(me) = me.upgrade() {
                if me.on_change(change) {
                    on_session();
                }
            }
        });
        // Started outside the lock: a tracker may report the front app at once.
        let guard = self
            .tracker
            .start(sink)
            .map_err(|e| format!("activity tracking unavailable: {e}"))?;
        let mut state = self.state();
        if state.guard.is_none() {
            state.guard = Some(guard);
        }
        Ok(())
    }

    /// Stops the tracker; the open session is dropped, queued ones are still sent.
    pub fn stop(&self) {
        let guard = {
            let mut state = self.state();
            state.aggregator.discard();
            state.guard.take()
        };
        drop(guard);
    }

    /// Feeds one change; true when a session was queued. Without a usable filter or denied
    /// list nothing is kept (closed by default), not even a session opened meanwhile.
    fn on_change(&self, change: FocusChange) -> bool {
        let denied = (self.denied)();
        let mut state = self.state();
        let usable = match (&state.filter, denied) {
            (Some(f), Some(denied)) => {
                // The built-in never-list is a floor: the owner's file only adds to it.
                let mut filter = TrackFilter::defaults();
                filter
                    .never_bundle_ids
                    .extend(f.never_bundle_ids.iter().cloned());
                filter
                    .never_title_patterns
                    .extend(f.never_title_patterns.iter().cloned());
                filter.denied_bundle_ids = denied;
                state.aggregator.filter = filter;
                true
            }
            _ => false,
        };
        let closed = state.aggregator.push(change);
        if !usable {
            state.aggregator.discard();
            return false;
        }
        match closed {
            Some(session) => {
                if state.outbox.len() >= MAX_BUFFERED {
                    state.outbox.pop_front();
                }
                state.outbox.push_back(session);
                true
            }
            None => false,
        }
    }

    /// Up to one notification's worth of the oldest queued sessions, removed from the queue.
    fn take_chunk(&self) -> Vec<ActivitySessionOut> {
        let mut state = self.state();
        let n = state.outbox.len().min(CHUNK);
        state.outbox.drain(..n).collect()
    }

    /// Puts back a chunk that was never sent.
    fn requeue(&self, chunk: Vec<ActivitySessionOut>) {
        let mut state = self.state();
        for session in chunk.into_iter().rev() {
            state.outbox.push_front(session);
        }
        while state.outbox.len() > MAX_BUFFERED {
            state.outbox.pop_front();
        }
    }

    pub fn filter(&self) -> Option<ActivityFilter> {
        self.state().filter.clone()
    }

    pub async fn set_filter(&self, filter: ActivityFilter) -> Result<ActivityFilter, String> {
        let filter = filter.validated()?;
        let (path, to_write) = (self.file.clone(), filter.clone());
        tokio::task::spawn_blocking(move || save(&path, &to_write))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("activity filter not saved: {e}"))?;
        self.state().filter = Some(filter.clone());
        Ok(filter)
    }
}

/// Sends queued sessions in chunks; a chunk that may have reached the brain is never re-sent.
pub async fn flush(app: AppHandle) {
    let (activity, supervisor) = (app.state::<Arc<Activity>>(), app.state::<Supervisor>());
    loop {
        let chunk = activity.take_chunk();
        if chunk.is_empty() {
            return;
        }
        match supervisor
            .notify("activity.sessions", json!({ "sessions": chunk }))
            .await
        {
            Ok(()) => {}
            Err(RpcError::NotReady) => return activity.requeue(chunk),
            Err(e) => {
                log::warn!("activity sessions not sent: {e}");
                return;
            }
        }
    }
}

fn on_session(app: &AppHandle) -> OnSession {
    let app = app.clone();
    Arc::new(move || {
        tauri::async_runtime::spawn(flush(app.clone()));
    })
}

/// Each time the brain is ready: start tracking unless `activity.enabled` is `false`, then
/// send what was queued meanwhile.
pub async fn sync_on_ready(app: AppHandle) {
    let activity = app.state::<Arc<Activity>>().inner().clone();
    {
        let _change = activity.change.lock().await;
        if !activity.is_running() {
            let stored = app
                .state::<Supervisor>()
                .call("settings.get", json!({ "key": ENABLED_KEY }))
                .await;
            match stored {
                Ok(r) if r.get("value") == Some(&Value::Bool(false)) => {}
                Ok(_) => {
                    if let Err(e) = activity.start(on_session(&app)) {
                        log::warn!("{e}");
                    }
                }
                Err(e) => log::error!("activity setting unreadable: {e}"),
            }
        }
    }
    flush(app).await;
}

fn check_settings_window(label: &str) -> Result<(), String> {
    crate::agent::check_window(label, &[crate::agent::SETTINGS_LABEL])
}

#[tauri::command]
pub async fn activity_set_enabled(
    app: AppHandle,
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    activity: State<'_, Arc<Activity>>,
    enabled: bool,
) -> Result<(), String> {
    check_settings_window(window.label())?;
    let _change = activity.change.lock().await;
    supervisor
        .call(
            "settings.set",
            json!({ "key": ENABLED_KEY, "value": enabled }),
        )
        .await
        .map_err(|e| e.to_string())?;
    if enabled {
        activity.start(on_session(&app))
    } else {
        activity.stop();
        Ok(())
    }
}

/// The filter the core applies (`None`: file unreadable, nothing is tracked).
#[tauri::command]
pub fn activity_filter_get(
    window: tauri::Window,
    activity: State<'_, Arc<Activity>>,
) -> Result<Option<ActivityFilter>, String> {
    check_settings_window(window.label())?;
    Ok(activity.filter())
}

#[tauri::command]
pub async fn activity_filter_set(
    window: tauri::Window,
    activity: State<'_, Arc<Activity>>,
    filter: ActivityFilter,
) -> Result<ActivityFilter, String> {
    check_settings_window(window.label())?;
    activity.set_filter(filter).await
}

/// Legba's denied apps, read from the core at each change.
pub fn denied_from(core: Arc<CoreApi>) -> DeniedApps {
    Arc::new(move || core.denied_apps())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type Sink = Arc<dyn Fn(FocusChange) + Send + Sync>;

    /// Keeps the sink so tests can play OS events.
    #[derive(Default)]
    struct FakeTracker {
        sink: Mutex<Option<Sink>>,
    }

    struct FakeGuard;
    impl TrackerGuard for FakeGuard {}

    impl ActivityTracker for FakeTracker {
        fn start(&self, sink: Sink) -> ifa_platform::Result<Box<dyn TrackerGuard>> {
            *self.sink.lock().unwrap() = Some(sink);
            Ok(Box::new(FakeGuard))
        }
    }

    impl FakeTracker {
        fn play(&self, c: FocusChange) {
            let sink = self.sink.lock().unwrap().clone().unwrap();
            sink(c);
        }

        /// One kept 10 s session of `bundle`, starting at `at`.
        fn session(&self, at: u64, bundle: &str) {
            self.play(FocusChange::Focus {
                at_ms: at,
                app: "App".into(),
                bundle_id: bundle.into(),
                title: None,
            });
            self.play(FocusChange::Idle { at_ms: at + 10_000 });
        }
    }

    fn setup(
        file: PathBuf,
        denied: Option<Vec<String>>,
    ) -> (Arc<Activity>, Arc<FakeTracker>, Arc<AtomicUsize>) {
        let tracker = Arc::new(FakeTracker::default());
        let activity = Arc::new(Activity::new(
            tracker.clone(),
            file,
            Arc::new(move || denied.clone()),
        ));
        let woken = Arc::new(AtomicUsize::new(0));
        let w = woken.clone();
        activity
            .start(Arc::new(move || {
                w.fetch_add(1, Ordering::SeqCst);
            }))
            .unwrap();
        (activity, tracker, woken)
    }

    #[test]
    fn filter_validation() {
        let many = |n: usize| (0..n).map(|i| format!("com.example.a{i}")).collect();
        let f = |ids: Vec<String>, titles: Vec<String>| ActivityFilter {
            never_bundle_ids: ids,
            never_title_patterns: titles,
        };
        assert!(f(many(201), vec![]).validated().is_err());
        assert!(f(vec![], vec!["x".into(); 201]).validated().is_err());
        assert!(f(many(200), vec!["x".into(); 200]).validated().is_ok());
        assert!(f(vec![], vec!["  ".into()]).validated().is_err());
        assert!(f(vec![], vec!["x".repeat(129)]).validated().is_err());
        assert!(f(vec!["Bitwarden".into()], vec![]).validated().is_err());
        assert_eq!(
            f(vec![" com.a.b ".into()], vec![" bank ".into()])
                .validated()
                .unwrap(),
            f(vec!["com.a.b".into()], vec!["bank".into()])
        );
        assert!(ActivityFilter::defaults().validated().is_ok());
    }

    #[test]
    fn filter_file_defaults_roundtrip_and_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub").join(FILE_NAME);
        assert_eq!(load(&file), Some(ActivityFilter::defaults()));
        let custom = ActivityFilter {
            never_bundle_ids: vec!["com.example.x".into()],
            never_title_patterns: vec![],
        };
        save(&file, &custom).unwrap();
        assert_eq!(load(&file), Some(custom));
        std::fs::write(
            &file,
            r#"{"neverBundleIds":["bad id"],"neverTitlePatterns":[]}"#,
        )
        .unwrap();
        assert_eq!(load(&file), None);
        std::fs::write(&file, "{").unwrap();
        assert_eq!(load(&file), None);
    }

    #[test]
    fn closed_sessions_are_queued_and_filtered() {
        let dir = tempfile::tempdir().unwrap();
        let (activity, tracker, woken) = setup(
            dir.path().join(FILE_NAME),
            Some(vec!["com.apple.terminal".into()]),
        );
        tracker.session(0, "com.apple.Notes");
        tracker.session(20_000, "com.apple.Terminal");
        tracker.session(40_000, "com.bitwarden.desktop");
        assert_eq!(woken.load(Ordering::SeqCst), 1);
        let chunk = activity.take_chunk();
        assert_eq!(chunk.len(), 1);
        assert_eq!(chunk[0].bundle_id, "com.apple.Notes");
    }

    #[tokio::test]
    async fn owner_filter_applies_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let (activity, tracker, _) = setup(dir.path().join(FILE_NAME), Some(vec![]));
        activity
            .set_filter(ActivityFilter {
                never_bundle_ids: vec!["com.apple.notes".into()],
                never_title_patterns: vec![],
            })
            .await
            .unwrap();
        tracker.session(0, "com.apple.Notes");
        assert!(activity.take_chunk().is_empty());
        // Saved where the next launch reads it.
        assert_eq!(load(&dir.path().join(FILE_NAME)), activity.filter());
    }

    #[test]
    fn nothing_kept_without_denied_list_or_filter() {
        let dir = tempfile::tempdir().unwrap();
        let (activity, tracker, _) = setup(dir.path().join(FILE_NAME), None);
        tracker.session(0, "com.apple.Notes");
        assert!(activity.take_chunk().is_empty());

        let file = dir.path().join("broken.json");
        std::fs::write(&file, "nope").unwrap();
        let (activity, tracker, _) = setup(file, Some(vec![]));
        assert_eq!(activity.filter(), None);
        tracker.session(0, "com.apple.Notes");
        assert!(activity.take_chunk().is_empty());
    }

    #[tokio::test]
    async fn built_in_never_list_is_a_floor() {
        let dir = tempfile::tempdir().unwrap();
        let (activity, tracker, _) = setup(dir.path().join(FILE_NAME), Some(vec![]));
        activity
            .set_filter(ActivityFilter {
                never_bundle_ids: vec![],
                never_title_patterns: vec![],
            })
            .await
            .unwrap();
        tracker.session(0, "com.bitwarden.desktop");
        tracker.play(FocusChange::Focus {
            at_ms: 20_000,
            app: "Brave".into(),
            bundle_id: "com.brave.Browser".into(),
            title: Some("Incognito".into()),
        });
        tracker.play(FocusChange::Idle { at_ms: 60_000 });
        assert!(activity.take_chunk().is_empty());
        // Other apps are still tracked.
        tracker.session(80_000, "com.apple.Notes");
        assert_eq!(activity.take_chunk().len(), 1);
    }

    #[test]
    fn session_opened_while_unusable_is_never_kept() {
        let dir = tempfile::tempdir().unwrap();
        let denied: Arc<Mutex<Option<Vec<String>>>> = Arc::new(Mutex::new(None));
        let d = denied.clone();
        let tracker = Arc::new(FakeTracker::default());
        let activity = Arc::new(Activity::new(
            tracker.clone(),
            dir.path().join(FILE_NAME),
            Arc::new(move || d.lock().unwrap().clone()),
        ));
        activity.start(Arc::new(|| {})).unwrap();
        tracker.play(FocusChange::Focus {
            at_ms: 0,
            app: "Safari".into(),
            bundle_id: "com.apple.Safari".into(),
            title: Some("Navigation privée".into()),
        });
        tracker.play(FocusChange::Title {
            at_ms: 30_000,
            title: Some("Recherche".into()),
        });
        *denied.lock().unwrap() = Some(vec![]);
        tracker.play(FocusChange::Idle { at_ms: 60_000 });
        assert!(activity.take_chunk().is_empty());
        // Once usable, new sessions are kept again.
        tracker.session(70_000, "com.apple.Notes");
        assert_eq!(activity.take_chunk().len(), 1);
    }

    #[test]
    fn queue_is_bounded_and_sent_in_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let (activity, tracker, _) = setup(dir.path().join(FILE_NAME), Some(vec![]));
        for i in 0..(MAX_BUFFERED as u64 + 20) {
            tracker.session(i * 20_000, &format!("com.example.a{i}"));
        }
        let first = activity.take_chunk();
        assert_eq!(first.len(), CHUNK);
        // The 20 oldest were dropped.
        assert_eq!(first[0].bundle_id, "com.example.a20");
        // A chunk never sent goes back in front, in order.
        activity.requeue(first.clone());
        assert_eq!(activity.take_chunk(), first);
        let rest: usize = std::iter::from_fn(|| Some(activity.take_chunk()))
            .take_while(|c| !c.is_empty())
            .map(|c| c.len())
            .sum();
        assert_eq!(rest, MAX_BUFFERED - CHUNK);
    }

    #[test]
    fn stop_drops_the_open_session_and_restart_is_clean() {
        let dir = tempfile::tempdir().unwrap();
        let (activity, tracker, _) = setup(dir.path().join(FILE_NAME), Some(vec![]));
        tracker.play(FocusChange::Focus {
            at_ms: 0,
            app: "Notes".into(),
            bundle_id: "com.apple.Notes".into(),
            title: None,
        });
        activity.stop();
        assert!(!activity.is_running());
        activity.start(Arc::new(|| {})).unwrap();
        tracker.play(FocusChange::Idle { at_ms: 60_000 });
        assert!(activity.take_chunk().is_empty());
    }

    #[test]
    fn activity_commands_only_from_settings_window() {
        assert!(check_settings_window("settings").is_ok());
        for label in ["orb", "bubble", "ask", "enroll", "memory", ""] {
            assert!(check_settings_window(label).is_err(), "{label}");
        }
    }
}
