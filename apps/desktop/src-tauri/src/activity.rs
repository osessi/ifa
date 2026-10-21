//! Activity tracking in the core: the platform tracker runs while `activity.enabled` is not
//! `false` (started once the brain is ready); closed sessions pass the core's own filter
//! (the never-tracked floor, `activity-filter.json`, Legba's denied apps) and go to the brain as
//! `activity.sessions`. While it runs, a 60 s tick ends the session after 5 min without input
//! and flushes the open one every 5 min. Session content is never logged.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use ifa_platform::{
    ActivitySessionOut, ActivityTracker, FocusChange, SessionAggregator, TitleGate, TrackFilter,
    TrackerGuard,
};
use ifa_screen::{
    browser_title_allowed, PrivacyRules, ALWAYS_DENIED_BUNDLES, ALWAYS_PRIVATE_BROWSER_BUNDLES,
    DEFAULT_PRIVATE_TITLE_MARKERS,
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
/// No input this long ends the session at the last input.
const IDLE_CUTOFF_S: f64 = 300.0;
const TICK: std::time::Duration = std::time::Duration::from_secs(60);
/// Every 5th tick the open session is cut and sent.
const CUT_EVERY: u32 = 5;

/// The part of the filter the owner edits. The floor (see [`ActivityFilter::floor`]) always
/// applies too: removing an entry here never re-enables it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActivityFilter {
    pub never_bundle_ids: Vec<String>,
    pub never_title_patterns: Vec<String>,
}

impl ActivityFilter {
    /// Owner additions: none at first.
    pub fn defaults() -> Self {
        Self {
            never_bundle_ids: Vec::new(),
            never_title_patterns: Vec::new(),
        }
    }

    /// Never tracked, whatever the owner's file says: password managers and always-private
    /// browsers (with their helpers), private-browsing and bank titles.
    pub fn floor() -> Self {
        let mut titles = TrackFilter::defaults().never_title_patterns;
        for marker in DEFAULT_PRIVATE_TITLE_MARKERS {
            if !titles.iter().any(|t| t == marker) {
                titles.push(marker.to_string());
            }
        }
        Self {
            never_bundle_ids: ALWAYS_DENIED_BUNDLES
                .iter()
                .chain(&ALWAYS_PRIVATE_BROWSER_BUNDLES)
                .map(|s| s.to_string())
                .collect(),
            never_title_patterns: titles,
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

/// What the owner denied, as the core applies it (`None`: list unavailable).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Denied {
    /// Legba's denied apps (bundle ids): without them nothing is kept.
    pub apps: Option<Vec<String>>,
    /// Denied sites: without them no browser title is kept.
    pub hosts: Option<Vec<String>>,
}
pub type DeniedLists = Arc<dyn Fn() -> Denied + Send + Sync>;
/// Called after a session is queued (sends the queue to the brain).
pub type OnSession = Arc<dyn Fn() + Send + Sync>;

struct Tracking {
    filter: Option<ActivityFilter>,
    aggregator: SessionAggregator,
    /// Denied sites the queued sessions were last checked against.
    hosts: Option<Vec<String>>,
    outbox: VecDeque<ActivitySessionOut>,
    guard: Option<Box<dyn TrackerGuard>>,
    /// Bumped at each start: a tick of an earlier run stops.
    run: u64,
    ticks: u32,
    /// An `InputIdle` was sent and no `Resume` yet.
    input_idle: bool,
}

/// Owner-side rules that apply now; `None` when nothing may be kept.
struct Rules {
    filter: TrackFilter,
    hosts: Option<Vec<String>>,
}

impl Rules {
    fn of(owner: Option<&ActivityFilter>, denied: Denied) -> Option<Self> {
        let (owner, apps) = (owner?, denied.apps?);
        let floor = ActivityFilter::floor();
        let mut filter = TrackFilter::defaults();
        filter.never_bundle_ids = floor.never_bundle_ids;
        filter
            .never_bundle_ids
            .extend(owner.never_bundle_ids.iter().cloned());
        filter.never_title_patterns = floor.never_title_patterns;
        filter
            .never_title_patterns
            .extend(owner.never_title_patterns.iter().cloned());
        filter.denied_bundle_ids = apps;
        Some(Self {
            filter,
            hosts: denied.hosts,
        })
    }

    /// A browser's title is kept only when it proves the window is not private.
    fn title_kept(&self, bundle_id: &str, title: Option<&str>) -> bool {
        let mut rules = PrivacyRules::new(0);
        match &self.hosts {
            Some(hosts) => {
                rules.denied_hosts = hosts.clone();
                browser_title_allowed(bundle_id, title, &rules)
            }
            // Denied sites unknown: no browser title at all.
            None => browser_title_allowed(bundle_id, None, &rules),
        }
    }

    fn sanitize(&self, mut s: ActivitySessionOut) -> ActivitySessionOut {
        if !self.title_kept(&s.bundle_id, s.title.as_deref()) {
            s.title = None;
        }
        s
    }
}

pub struct Activity {
    tracker: Arc<dyn ActivityTracker>,
    file: PathBuf,
    denied: DeniedLists,
    state: Mutex<Tracking>,
    /// Serialises "read or write the setting, then start or stop".
    change: tokio::sync::Mutex<()>,
}

impl Activity {
    pub fn new(tracker: Arc<dyn ActivityTracker>, file: PathBuf, denied: DeniedLists) -> Self {
        Self {
            tracker,
            state: Mutex::new(Tracking {
                filter: load(&file),
                aggregator: SessionAggregator::new(TrackFilter::defaults()),
                hosts: None,
                outbox: VecDeque::new(),
                guard: None,
                run: 0,
                ticks: 0,
                input_idle: false,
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

    /// Starts the tracker (no-op when running); returns the run id when it started.
    pub fn start(self: &Arc<Self>, on_session: OnSession) -> Result<Option<u64>, String> {
        if self.is_running() {
            return Ok(None);
        }
        let me: Weak<Self> = Arc::downgrade(self);
        let sink = Arc::new(move |change: FocusChange| {
            if let Some(me) = me.upgrade() {
                if me.on_change(change) {
                    on_session();
                }
            }
        });
        let me: Weak<Self> = Arc::downgrade(self);
        let gate: TitleGate = Arc::new(move |bundle_id: &str| {
            me.upgrade().is_some_and(|me| me.may_read_title(bundle_id))
        });
        // Started outside the lock: a tracker may report the front app at once.
        let guard = self
            .tracker
            .start(sink, gate)
            .map_err(|e| format!("activity tracking unavailable: {e}"))?;
        let mut state = self.state();
        if state.guard.is_some() {
            return Ok(None);
        }
        state.guard = Some(guard);
        state.run += 1;
        state.ticks = 0;
        state.input_idle = false;
        Ok(Some(state.run))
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

    /// Window titles are never read for apps that are not tracked (or while nothing is).
    fn may_read_title(&self, bundle_id: &str) -> bool {
        let denied = (self.denied)();
        let state = self.state();
        Rules::of(state.filter.as_ref(), denied).is_some_and(|r| !r.filter.blocks_app(bundle_id))
    }

    /// Applies the current rules; queued sessions they now block are dropped (and browser
    /// titles they no longer allow cleared). `None`: nothing may be kept.
    fn apply_rules(&self, state: &mut Tracking, denied: Denied) -> Option<Rules> {
        let rules = Rules::of(state.filter.as_ref(), denied)?;
        if state.aggregator.filter != rules.filter || state.hosts != rules.hosts {
            let queued = std::mem::take(&mut state.outbox);
            state.outbox = queued
                .into_iter()
                .filter(|s| !rules.filter.blocks_session(s))
                .map(|s| rules.sanitize(s))
                .collect();
            state.aggregator.filter = rules.filter.clone();
            state.hosts = rules.hosts.clone();
        }
        Some(rules)
    }

    /// Runs `step` on the aggregator under the current rules; true when a session was queued.
    /// Without a usable filter or denied list nothing is kept (closed by default), not even a
    /// session opened meanwhile.
    fn feed(
        &self,
        step: impl FnOnce(&mut SessionAggregator) -> Option<ActivitySessionOut>,
    ) -> bool {
        let denied = (self.denied)();
        let mut state = self.state();
        let rules = self.apply_rules(&mut state, denied);
        let closed = step(&mut state.aggregator);
        let Some(rules) = rules else {
            state.aggregator.discard();
            return false;
        };
        match closed {
            Some(session) => {
                if state.outbox.len() >= MAX_BUFFERED {
                    state.outbox.pop_front();
                }
                state.outbox.push_back(rules.sanitize(session));
                true
            }
            None => false,
        }
    }

    fn on_change(&self, change: FocusChange) -> bool {
        self.feed(|a| a.push(change))
    }

    /// One idle check at `now_ms`: input idle ends the session at the last input, input coming
    /// back reopens it, and every [`CUT_EVERY`] ticks the open session is cut. True when a
    /// session was queued.
    pub fn tick(&self, now_ms: u64) -> bool {
        let idle = self.tracker.idle_seconds();
        let (change, cut) = {
            let mut state = self.state();
            state.ticks = state.ticks.wrapping_add(1);
            let cut = state.ticks.is_multiple_of(CUT_EVERY);
            let change = idle.and_then(|idle| {
                let at_ms = now_ms.saturating_sub((idle * 1000.0) as u64);
                if idle >= IDLE_CUTOFF_S && !state.input_idle {
                    state.input_idle = true;
                    Some(FocusChange::InputIdle { at_ms })
                } else if idle < IDLE_CUTOFF_S && state.input_idle {
                    state.input_idle = false;
                    Some(FocusChange::Resume { at_ms })
                } else {
                    None
                }
            });
            (change, cut)
        };
        let mut queued = change.is_some_and(|c| self.on_change(c));
        if cut {
            queued |= self.feed(|a| a.cut(now_ms));
        }
        queued
    }

    /// True while run `run` is the current one.
    fn is_run(&self, run: u64) -> bool {
        let state = self.state();
        state.guard.is_some() && state.run == run
    }

    /// Up to one notification's worth of the oldest queued sessions, removed from the queue,
    /// checked against the rules of now (none while the rules are unusable).
    fn take_chunk(&self) -> Vec<ActivitySessionOut> {
        let denied = (self.denied)();
        let mut state = self.state();
        if self.apply_rules(&mut state, denied).is_none() {
            return Vec::new();
        }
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
        let denied = (self.denied)();
        let mut state = self.state();
        state.filter = Some(filter.clone());
        self.apply_rules(&mut state, denied);
        Ok(filter)
    }
}

/// Starts tracking and, for that run only, the idle tick.
fn start_tracking(app: &AppHandle, activity: &Arc<Activity>) -> Result<(), String> {
    let on_session = on_session(app);
    let Some(run) = activity.start(on_session.clone())? else {
        return Ok(());
    };
    let activity = Arc::downgrade(activity);
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(TICK).await;
            let Some(activity) = activity.upgrade().filter(|a| a.is_run(run)) else {
                return;
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            if activity.tick(now) {
                on_session();
            }
        }
    });
    Ok(())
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
                    if let Err(e) = start_tracking(&app, &activity) {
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
        start_tracking(&app, activity.inner())
    } else {
        activity.stop();
        Ok(())
    }
}

/// What `activity_filter_get` shows: the owner's part, and the floor (shown locked).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilterView {
    /// `None`: file unreadable, nothing is tracked.
    pub filter: Option<ActivityFilter>,
    pub floor: ActivityFilter,
}

#[tauri::command]
pub fn activity_filter_get(
    window: tauri::Window,
    activity: State<'_, Arc<Activity>>,
) -> Result<FilterView, String> {
    check_settings_window(window.label())?;
    Ok(FilterView {
        filter: activity.filter(),
        floor: ActivityFilter::floor(),
    })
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

/// Legba's denied apps and the denied sites, read from the core at each change.
pub fn denied_from(core: Arc<CoreApi>) -> DeniedLists {
    Arc::new(move || Denied {
        apps: core.denied_apps(),
        hosts: core.screen().denied_sites(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type Sink = Arc<dyn Fn(FocusChange) + Send + Sync>;

    /// Keeps the sink so tests can play OS events; a Focus asks the title gate first, as the
    /// real tracker does, and drops the title when refused (`title_reads` records the asks).
    #[derive(Default)]
    struct FakeTracker {
        sink: Mutex<Option<Sink>>,
        gate: Mutex<Option<TitleGate>>,
        title_reads: Mutex<Vec<(String, bool)>>,
        idle: Mutex<Option<f64>>,
    }

    struct FakeGuard;
    impl TrackerGuard for FakeGuard {}

    impl ActivityTracker for FakeTracker {
        fn start(
            &self,
            sink: Sink,
            gate: TitleGate,
        ) -> ifa_platform::Result<Box<dyn TrackerGuard>> {
            *self.sink.lock().unwrap() = Some(sink);
            *self.gate.lock().unwrap() = Some(gate);
            Ok(Box::new(FakeGuard))
        }

        fn idle_seconds(&self) -> Option<f64> {
            *self.idle.lock().unwrap()
        }
    }

    impl FakeTracker {
        fn play(&self, c: FocusChange) {
            let c = match c {
                FocusChange::Focus {
                    at_ms,
                    app,
                    bundle_id,
                    title,
                } => {
                    let gate = self.gate.lock().unwrap().clone().unwrap();
                    let allowed = gate(&bundle_id);
                    self.title_reads
                        .lock()
                        .unwrap()
                        .push((bundle_id.clone(), allowed));
                    FocusChange::Focus {
                        at_ms,
                        app,
                        bundle_id,
                        title: title.filter(|_| allowed),
                    }
                }
                c => c,
            };
            let sink = self.sink.lock().unwrap().clone().unwrap();
            sink(c);
        }

        fn focus(&self, at_ms: u64, bundle: &str, title: Option<&str>) {
            self.play(FocusChange::Focus {
                at_ms,
                app: "App".into(),
                bundle_id: bundle.into(),
                title: title.map(String::from),
            });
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

    fn lists(apps: Option<Vec<String>>) -> Denied {
        Denied {
            apps,
            hosts: Some(vec![]),
        }
    }

    fn setup(
        file: PathBuf,
        denied: Option<Vec<String>>,
    ) -> (Arc<Activity>, Arc<FakeTracker>, Arc<AtomicUsize>) {
        setup_with(file, Arc::new(Mutex::new(lists(denied))))
    }

    /// `denied` can change during the test.
    fn setup_with(
        file: PathBuf,
        denied: Arc<Mutex<Denied>>,
    ) -> (Arc<Activity>, Arc<FakeTracker>, Arc<AtomicUsize>) {
        let tracker = Arc::new(FakeTracker::default());
        let activity = Arc::new(Activity::new(
            tracker.clone(),
            file,
            Arc::new(move || denied.lock().unwrap().clone()),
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
        // Step 4's password managers and their helpers, and the always-private browsers.
        for (i, bundle) in [
            "com.dashlane.Dashlane",
            "com.1password.1password.helper",
            "me.proton.pass.electron",
            "org.torproject.torbrowser",
            "net.mullvad.mullvadbrowser",
        ]
        .iter()
        .enumerate()
        {
            tracker.session(100_000 + i as u64 * 20_000, bundle);
        }
        assert!(activity.take_chunk().is_empty());
        // Other apps are still tracked.
        tracker.session(300_000, "com.apple.Notes");
        assert_eq!(activity.take_chunk().len(), 1);
    }

    #[test]
    fn floor_is_step_4_list_plus_private_browsers() {
        let floor = ActivityFilter::floor();
        for id in ALWAYS_DENIED_BUNDLES
            .iter()
            .chain(&ALWAYS_PRIVATE_BROWSER_BUNDLES)
        {
            assert!(floor.never_bundle_ids.iter().any(|f| f == id), "{id}");
        }
        for marker in DEFAULT_PRIVATE_TITLE_MARKERS {
            assert!(floor.never_title_patterns.iter().any(|t| t == marker));
        }
        // The owner's part starts empty: the floor is never stored in the file.
        assert_eq!(ActivityFilter::defaults().never_bundle_ids.len(), 0);
    }

    #[tokio::test]
    async fn filter_change_drops_queued_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let denied = Arc::new(Mutex::new(lists(Some(vec![]))));
        let (activity, tracker, _) = setup_with(dir.path().join(FILE_NAME), denied.clone());
        tracker.session(0, "com.apple.Notes");
        tracker.session(20_000, "com.apple.Terminal");
        tracker.session(40_000, "com.apple.Mail");
        activity
            .set_filter(ActivityFilter {
                never_bundle_ids: vec!["com.apple.notes".into()],
                never_title_patterns: vec![],
            })
            .await
            .unwrap();
        // Legba's denied list changes too: read at the next event or send.
        *denied.lock().unwrap() = lists(Some(vec!["com.apple.terminal".into()]));
        let left: Vec<_> = activity
            .take_chunk()
            .into_iter()
            .map(|s| s.bundle_id)
            .collect();
        assert_eq!(left, ["com.apple.Mail"]);
    }

    #[test]
    fn nothing_sent_while_rules_unusable() {
        let dir = tempfile::tempdir().unwrap();
        let denied = Arc::new(Mutex::new(lists(Some(vec![]))));
        let (activity, tracker, _) = setup_with(dir.path().join(FILE_NAME), denied.clone());
        tracker.session(0, "com.apple.Notes");
        *denied.lock().unwrap() = lists(None);
        assert!(activity.take_chunk().is_empty());
        *denied.lock().unwrap() = lists(Some(vec![]));
        assert_eq!(activity.take_chunk().len(), 1);
    }

    #[tokio::test]
    async fn no_title_read_for_denied_app() {
        let dir = tempfile::tempdir().unwrap();
        let denied = Arc::new(Mutex::new(lists(Some(vec!["com.apple.terminal".into()]))));
        let (activity, tracker, _) = setup_with(dir.path().join(FILE_NAME), denied.clone());
        activity
            .set_filter(ActivityFilter {
                never_bundle_ids: vec!["com.example.secret".into()],
                never_title_patterns: vec![],
            })
            .await
            .unwrap();
        for bundle in [
            "com.apple.Terminal",
            "com.example.secret.helper",
            "com.bitwarden.desktop",
            "org.torproject.torbrowser",
            "com.apple.Notes",
        ] {
            tracker.focus(0, bundle, Some("x"));
        }
        // Nothing is read while the rules are unusable either.
        *denied.lock().unwrap() = lists(None);
        tracker.focus(0, "com.apple.Mail", Some("x"));
        let reads = tracker.title_reads.lock().unwrap().clone();
        let allowed: Vec<_> = reads
            .iter()
            .filter(|(_, ok)| *ok)
            .map(|(b, _)| b.as_str())
            .collect();
        assert_eq!(allowed, ["com.apple.Notes"]);
    }

    #[test]
    fn browser_titles_dropped_unless_provably_not_private() {
        let dir = tempfile::tempdir().unwrap();
        let denied = Arc::new(Mutex::new(Denied {
            apps: Some(vec![]),
            hosts: Some(vec!["example-shop.com".into()]),
        }));
        let (activity, tracker, _) = setup_with(dir.path().join(FILE_NAME), denied.clone());
        let titled = |at: u64, bundle: &str, title: &str| {
            tracker.focus(at, bundle, Some(title));
            tracker.play(FocusChange::Idle { at_ms: at + 10_000 });
        };
        titled(0, "com.apple.Safari", "Wikipédia");
        titled(20_000, "com.apple.Safari", "Panier — example-shop.com");
        titled(40_000, "com.brave.Browser", "Brave Private");
        titled(60_000, "com.apple.Notes", "Courses");
        let titles: Vec<_> = activity
            .take_chunk()
            .into_iter()
            .map(|s| (s.bundle_id, s.title))
            .collect();
        assert_eq!(
            titles,
            [
                (
                    "com.apple.Safari".to_string(),
                    Some("Wikipédia".to_string())
                ),
                ("com.apple.Safari".to_string(), None),
                ("com.brave.Browser".to_string(), None),
                ("com.apple.Notes".to_string(), Some("Courses".to_string())),
            ]
        );
        // Denied sites unknown: no browser title is kept (app time still is).
        denied.lock().unwrap().hosts = None;
        titled(80_000, "com.apple.Safari", "Wikipédia");
        titled(100_000, "com.apple.Notes", "Courses");
        let titles: Vec<_> = activity.take_chunk().into_iter().map(|s| s.title).collect();
        assert_eq!(titles, [None, Some("Courses".to_string())]);
    }

    #[test]
    fn idle_tick_ends_at_last_input_and_resumes() {
        let dir = tempfile::tempdir().unwrap();
        let (activity, tracker, _) = setup(dir.path().join(FILE_NAME), Some(vec![]));
        tracker.focus(0, "com.apple.Notes", None);
        *tracker.idle.lock().unwrap() = Some(400.0);
        assert!(activity.tick(500_000));
        let s = activity.take_chunk();
        assert_eq!((s[0].start, s[0].end), (0, 100_000));
        // Still idle: nothing more.
        assert!(!activity.tick(560_000));
        // Input again 10 s ago: the same app reopens there.
        *tracker.idle.lock().unwrap() = Some(10.0);
        assert!(!activity.tick(620_000));
        tracker.play(FocusChange::Idle { at_ms: 700_000 });
        let s = activity.take_chunk();
        assert_eq!(
            (s[0].bundle_id.as_str(), s[0].start, s[0].end),
            ("com.apple.Notes", 610_000, 700_000)
        );
    }

    #[test]
    fn every_fifth_tick_cuts_the_open_session() {
        let dir = tempfile::tempdir().unwrap();
        let (activity, tracker, _) = setup(dir.path().join(FILE_NAME), Some(vec![]));
        *tracker.idle.lock().unwrap() = Some(1.0);
        tracker.focus(0, "com.apple.Notes", None);
        for i in 1..=4 {
            assert!(!activity.tick(i * 60_000));
        }
        assert!(activity.tick(300_000));
        let s = activity.take_chunk();
        assert_eq!((s[0].start, s[0].end), (0, 300_000));
        tracker.play(FocusChange::Idle { at_ms: 330_000 });
        let s = activity.take_chunk();
        assert_eq!((s[0].start, s[0].end), (300_000, 330_000));
        // Without idle support the cut still runs; no idle change is made up.
        *tracker.idle.lock().unwrap() = None;
        tracker.focus(400_000, "com.apple.Notes", None);
        for i in 6..=10 {
            activity.tick(400_000 + i * 60_000);
        }
        assert_eq!(activity.take_chunk().len(), 1);
    }

    #[test]
    fn restart_gives_a_new_run() {
        let dir = tempfile::tempdir().unwrap();
        let (activity, _, _) = setup(dir.path().join(FILE_NAME), Some(vec![]));
        assert!(activity.is_run(1));
        assert_eq!(activity.start(Arc::new(|| {})).unwrap(), None);
        activity.stop();
        assert!(!activity.is_run(1));
        assert_eq!(activity.start(Arc::new(|| {})).unwrap(), Some(2));
        assert!(activity.is_run(2) && !activity.is_run(1));
    }

    #[test]
    fn session_opened_while_unusable_is_never_kept() {
        let dir = tempfile::tempdir().unwrap();
        let denied = Arc::new(Mutex::new(lists(None)));
        let (activity, tracker, _) = setup_with(dir.path().join(FILE_NAME), denied.clone());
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
        *denied.lock().unwrap() = lists(Some(vec![]));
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
