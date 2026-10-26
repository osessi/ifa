//! Memory window: the owner's unlock (Touch ID or password), the `memory.*` relay to the brain
//! and the plain-text export. The lock lives in the core: a window can only read the memory
//! through these commands, each refused while locked.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use ifa_platform::BiometricUnlock;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::time::Instant;

use crate::agent::{check_window, open_configured, open_configured_at, SETTINGS_LABEL};
use crate::brain::Supervisor;
pub use crate::graph_cmd::GRAPH_LABEL;
use crate::window::ORB_LABEL;

pub const MEMORY_LABEL: &str = "memory";
/// Windows that show the memory: they share the lock and its events.
pub const MEMORY_WINDOWS: [&str; 2] = [MEMORY_LABEL, GRAPH_LABEL];
/// Windows behind the memory's lock: the memory windows and the meeting notes.
pub const LOCKED_WINDOWS: [&str; 3] = [MEMORY_LABEL, GRAPH_LABEL, crate::meeting::MEETINGS_LABEL];
/// Idle time after which the memory relocks; each memory command extends it.
pub const UNLOCK_WINDOW: Duration = Duration::from_secs(5 * 60);
/// Written only by `memory_lock_set` (turning it off asks the owner first).
pub const VIEW_UNLOCK_KEY: &str = "memory.view_requires_unlock";

const LOCKED: &str = "locked";
const REFUSED: &str = "refused";
// Reasons shown by the system prompt: fixed by the core, never built from brain text.
const OPEN_REASON: &str = "Ifa veut afficher votre mémoire";
const EXPORT_REASON: &str = "Ifa veut exporter votre mémoire en clair";
const LOCK_OFF_REASON: &str = "Ifa veut désactiver le verrou de votre mémoire";

/// The brain as the memory commands see it (a fake in tests).
#[async_trait]
pub trait MemoryBrain: Send + Sync {
    async fn call(&self, method: &str, params: Value) -> Result<Value, String>;
}

#[async_trait]
impl MemoryBrain for Supervisor {
    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        Supervisor::call(self, method, params)
            .await
            .map_err(|e| e.to_string())
    }
}

type OnLocked = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct LockState {
    unlocked_until: Option<Instant>,
    /// A task waits for the expiry.
    watching: bool,
}

/// Unlock state of the memory view, shared by the memory and graph windows.
pub struct MemoryLock {
    state: Arc<Mutex<LockState>>,
    /// Tells the windows the memory relocked (`memory-locked`), once per relock.
    on_locked: Arc<OnceLock<OnLocked>>,
    biometric: Arc<dyn BiometricUnlock>,
    /// One system prompt at a time.
    prompt: tokio::sync::Mutex<()>,
}

/// Was unlocked and is no longer: relocks and says so (the caller notifies, out of the mutex).
fn expire(s: &mut LockState, now: Instant) -> bool {
    match s.unlocked_until {
        Some(t) if now >= t => {
            s.unlocked_until = None;
            true
        }
        _ => false,
    }
}

impl MemoryLock {
    pub fn new(biometric: Arc<dyn BiometricUnlock>) -> Self {
        Self {
            state: Arc::default(),
            on_locked: Arc::default(),
            biometric,
            prompt: tokio::sync::Mutex::new(()),
        }
    }

    /// Plugs the `memory-locked` notification (once).
    pub fn on_locked(&self, notify: OnLocked) {
        if self.on_locked.set(notify).is_err() {
            log::warn!("memory lock notification already set");
        }
    }

    fn notify(on_locked: &OnceLock<OnLocked>) {
        if let Some(notify) = on_locked.get() {
            notify();
        }
    }

    /// `Err("locked")` unless unlocked; extends the unlock window.
    pub fn touch(&self) -> Result<(), String> {
        let mut s = self.state.lock().map_err(|_| LOCKED)?;
        let now = Instant::now();
        if expire(&mut s, now) {
            drop(s);
            Self::notify(&self.on_locked);
            return Err(LOCKED.into());
        }
        match s.unlocked_until {
            Some(_) => {
                s.unlocked_until = Some(now + UNLOCK_WINDOW);
                Ok(())
            }
            None => Err(LOCKED.into()),
        }
    }

    /// Relocks (both memory windows closed, a refused export, or the owner turned the lock on).
    pub fn clear(&self) {
        let was = self
            .state
            .lock()
            .map(|mut s| s.unlocked_until.take().is_some())
            .unwrap_or(false);
        if was {
            Self::notify(&self.on_locked);
        }
    }

    fn unlock(&self) {
        let Ok(mut s) = self.state.lock() else {
            return;
        };
        s.unlocked_until = Some(Instant::now() + UNLOCK_WINDOW);
        // Outside a runtime (never in the app) nothing watches: the next command sees the expiry.
        if s.watching || tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        s.watching = true;
        let (state, on_locked) = (self.state.clone(), self.on_locked.clone());
        tokio::spawn(async move {
            loop {
                let deadline = {
                    let Ok(mut s) = state.lock() else { return };
                    match s.unlocked_until {
                        Some(t) => t,
                        None => {
                            s.watching = false;
                            return;
                        }
                    }
                };
                tokio::time::sleep_until(deadline).await;
                let Ok(mut s) = state.lock() else { return };
                let expired = expire(&mut s, Instant::now());
                if expired || s.unlocked_until.is_none() {
                    s.watching = false;
                    drop(s);
                    if expired {
                        Self::notify(&on_locked);
                    }
                    return;
                }
            }
        });
    }

    /// Asks the owner now (Touch ID blocks its thread). `Err(())`: no biometric on this machine;
    /// any other failure is a refusal.
    async fn prompt_owner(&self, reason: &'static str) -> Result<bool, ()> {
        let _one = self.prompt.lock().await;
        let biometric = self.biometric.clone();
        match tokio::task::spawn_blocking(move || biometric.authenticate(reason)).await {
            Ok(Ok(ok)) => Ok(ok),
            Ok(Err(ifa_platform::PlatformError::Unsupported)) => Err(()),
            _ => Ok(false),
        }
    }

    async fn ask(&self, reason: &'static str) -> bool {
        self.prompt_owner(reason).await.unwrap_or(false)
    }

    /// Unlocks the view: asks the owner unless `memory.view_requires_unlock` is `false`. An
    /// unreadable setting counts as "required". `Err("refused")`: the owner said no;
    /// `Err("locked")`: no biometric to ask with.
    pub async fn open(&self, brain: &dyn MemoryBrain) -> Result<(), String> {
        if self.touch().is_ok() {
            return Ok(());
        }
        let required = brain
            .call("settings.get", json!({ "key": VIEW_UNLOCK_KEY }))
            .await
            .map(|r| r.get("value") != Some(&Value::Bool(false)))
            .unwrap_or(true);
        if required {
            match self.prompt_owner(OPEN_REASON).await {
                Ok(true) => {}
                Ok(false) => return Err(REFUSED.into()),
                Err(()) => return Err(LOCKED.into()),
            }
        }
        self.unlock();
        Ok(())
    }
}

/// `memory_keepalive`: the owner is using an open memory window; extends the unlock, never unlocks.
pub fn keepalive(lock: &MemoryLock) -> Result<(), String> {
    lock.touch()
}

/// A window closed: the memory relocks once no window behind its lock is left (`still_open` by label).
pub fn window_closed(lock: &MemoryLock, closed: &str, still_open: impl Fn(&str) -> bool) {
    if LOCKED_WINDOWS.contains(&closed)
        && !LOCKED_WINDOWS.iter().any(|w| *w != closed && still_open(w))
    {
        lock.clear();
    }
}

/// Forwards one memory method while unlocked.
pub async fn relay(
    lock: &MemoryLock,
    brain: &dyn MemoryBrain,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    lock.touch()?;
    if !params.is_object() {
        return Err("invalid params".into());
    }
    brain.call(method, params).await
}

/// Export: unlocked view, then a fresh biometric, then the native save panel (`pick`); the brain
/// is called only with the path the owner chose there. `Ok(None)`: the owner cancelled the panel.
pub async fn export<F, Fut>(
    lock: &MemoryLock,
    brain: &dyn MemoryBrain,
    include_activity: bool,
    pick: F,
) -> Result<Option<Value>, String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Option<PathBuf>>,
{
    lock.touch()?;
    if !lock.ask(EXPORT_REASON).await {
        log::info!("memory export refused at the biometric prompt");
        // Someone at the screen failed the prompt: the view relocks too.
        lock.clear();
        return Err(REFUSED.into());
    }
    let Some(path) = pick().await else {
        return Ok(None);
    };
    let path = path.to_str().ok_or("invalid path")?.to_owned();
    // Never the path in the log.
    log::info!("memory export authorised by a fresh biometric (activity: {include_activity})");
    brain
        .call(
            "memory.export",
            json!({ "path": path, "includeActivity": include_activity, "authorization": "biometric" }),
        )
        .await
        .map(Some)
}

/// Turns the view lock on or off; off asks the owner first. On relocks at once.
pub async fn lock_set(
    lock: &MemoryLock,
    brain: &dyn MemoryBrain,
    required: bool,
) -> Result<(), String> {
    if !required && !lock.ask(LOCK_OFF_REASON).await {
        return Err(REFUSED.into());
    }
    brain
        .call(
            "settings.set",
            json!({ "key": VIEW_UNLOCK_KEY, "value": required }),
        )
        .await?;
    if required {
        lock.clear();
    }
    Ok(())
}

/// Default name offered by the save panel; `day` (the window's local date) must be `YYYY-MM-DD`.
fn export_file_name(day: &str) -> Result<String, String> {
    let b = day.as_bytes();
    let ok = b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        });
    if !ok {
        return Err("invalid date".into());
    }
    Ok(format!("memoire-ifa-{day}.json"))
}

pub(crate) fn check_memory_window(label: &str) -> Result<(), String> {
    check_window(label, &MEMORY_WINDOWS)
}

fn check_export_window(label: &str) -> Result<(), String> {
    check_window(label, &[MEMORY_LABEL])
}

fn check_screen_time_window(label: &str) -> Result<(), String> {
    check_window(label, &[MEMORY_LABEL])
}

/// Tells the open memory windows the core relocked, so they drop what they show (no payload).
pub fn notify_locked(app: &AppHandle) {
    for w in LOCKED_WINDOWS {
        let _ = app.emit_to(w, "memory-locked", ());
    }
}

// --- Tauri commands ----------------------------------------------------------------------

/// The memory window's tabs (`memory.tabs` in fr.json).
const MEMORY_TABS: [&str; 6] = [
    "journal",
    "facts",
    "entities",
    "activity",
    "summaries",
    "legba",
];

/// The address a new memory window opens at for a known `tab`; `None` keeps the configured one.
fn memory_url(tab: Option<&str>) -> Option<String> {
    let tab = tab.filter(|t| MEMORY_TABS.contains(t))?;
    Some(format!("index.html?view=memory&tab={tab}"))
}

/// Opens the memory window after the unlock, on `tab` when given (« Journal de Legba » from
/// the settings): an open window gets `memory-tab`, a new one reads it from its address.
#[tauri::command]
pub async fn memory_open(
    app: AppHandle,
    window: tauri::Window,
    lock: State<'_, Arc<MemoryLock>>,
    supervisor: State<'_, Supervisor>,
    tab: Option<String>,
) -> Result<(), String> {
    check_window(window.label(), &[ORB_LABEL, SETTINGS_LABEL, MEMORY_LABEL])?;
    if let Err(e) = lock.open(supervisor.inner()).await {
        notify_locked(&app);
        return Err(e);
    }
    let url = memory_url(tab.as_deref());
    if app.get_webview_window(MEMORY_LABEL).is_none() {
        return open_configured_at(&app, MEMORY_LABEL, url);
    }
    open_configured(&app, MEMORY_LABEL)?;
    if let Some(tab) = tab.filter(|_| url.is_some()) {
        app.emit_to(MEMORY_LABEL, "memory-tab", tab)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

macro_rules! relay_commands {
    ($($name:ident => $method:literal),* $(,)?) => {$(
        #[tauri::command]
        pub async fn $name(
            window: tauri::Window,
            lock: State<'_, Arc<MemoryLock>>,
            supervisor: State<'_, Supervisor>,
            params: Value,
        ) -> Result<Value, String> {
            check_memory_window(window.label())?;
            relay(&lock, supervisor.inner(), $method, params).await
        }
    )*};
}

relay_commands! {
    memory_search => "memory.search",
    memory_list => "memory.list",
    memory_get => "memory.get",
    memory_update => "memory.update",
    memory_forget => "memory.forget",
    memory_pin => "memory.pin",
    memory_merge => "memory.merge",
    memory_graph => "memory.graph",
    // Legba's journal (spec §9): codes only, no payload; behind the same unlock.
    memory_audit_list => "audit.list",
    memory_audit_verify => "audit.verify",
}

/// Screen time stays in the memory window: the graph does not show it.
#[tauri::command]
pub async fn memory_screen_time(
    window: tauri::Window,
    lock: State<'_, Arc<MemoryLock>>,
    supervisor: State<'_, Supervisor>,
    params: Value,
) -> Result<Value, String> {
    check_screen_time_window(window.label())?;
    relay(&lock, supervisor.inner(), "memory.screen_time", params).await
}

#[tauri::command]
pub async fn memory_merges(
    window: tauri::Window,
    lock: State<'_, Arc<MemoryLock>>,
    supervisor: State<'_, Supervisor>,
) -> Result<Value, String> {
    check_memory_window(window.label())?;
    relay(&lock, supervisor.inner(), "memory.merges", json!({})).await
}

/// Counts and sizes only (no memory content): also shown, without unlock, in the settings.
#[tauri::command]
pub async fn memory_stats(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
) -> Result<Value, String> {
    check_window(window.label(), &[MEMORY_LABEL, GRAPH_LABEL, SETTINGS_LABEL])?;
    MemoryBrain::call(supervisor.inner(), "memory.stats", json!({})).await
}

#[tauri::command]
pub async fn memory_export(
    app: AppHandle,
    window: tauri::Window,
    lock: State<'_, Arc<MemoryLock>>,
    supervisor: State<'_, Supervisor>,
    include_activity: bool,
    day: String,
) -> Result<Option<Value>, String> {
    use tauri_plugin_dialog::DialogExt;
    check_export_window(window.label())?;
    let name = export_file_name(&day)?;
    let pick = || async move {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut panel = app
            .dialog()
            .file()
            .set_file_name(name)
            .add_filter("JSON", &["json"]);
        if let Some(parent) = app.get_webview_window(MEMORY_LABEL) {
            panel = panel.set_parent(&parent);
        }
        panel.save_file(move |p| {
            let _ = tx.send(p.and_then(|p| p.into_path().ok()));
        });
        rx.await.ok().flatten()
    };
    export(&lock, supervisor.inner(), include_activity, pick).await
}

#[tauri::command]
pub async fn memory_lock_set(
    window: tauri::Window,
    lock: State<'_, Arc<MemoryLock>>,
    supervisor: State<'_, Supervisor>,
    required: bool,
) -> Result<(), String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    // Turning it on relocks, which notifies the windows (`MemoryLock::on_locked`).
    lock_set(&lock, supervisor.inner(), required).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    /// The Touch ID prompts say « vous » like the rest of Ifa (owner rule).
    #[test]
    fn touch_id_reasons_say_vous() {
        for reason in [OPEN_REASON, EXPORT_REASON, LOCK_OFF_REASON] {
            assert!(reason.contains("votre mémoire"), "{reason}");
            assert!(!reason.contains(" ta "), "{reason}");
        }
    }

    /// Answers `answer` (changeable) and counts the prompts.
    struct Bio {
        answer: AtomicBool,
        calls: AtomicU32,
    }
    impl Bio {
        fn new(answer: bool) -> Arc<Self> {
            Arc::new(Self {
                answer: AtomicBool::new(answer),
                calls: AtomicU32::new(0),
            })
        }
        fn calls(&self) -> u32 {
            self.calls.load(Ordering::SeqCst)
        }
    }
    impl BiometricUnlock for Bio {
        fn authenticate(&self, _reason: &str) -> ifa_platform::Result<bool> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.answer.load(Ordering::SeqCst))
        }
    }

    /// Records every call; `settings.get` answers `view_unlock`.
    #[derive(Default)]
    struct Brain {
        calls: Mutex<Vec<(String, Value)>>,
        view_unlock: Option<bool>,
    }
    #[async_trait]
    impl MemoryBrain for Brain {
        async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            self.calls
                .lock()
                .unwrap()
                .push((method.to_string(), params));
            match method {
                "settings.get" => Ok(json!({ "value": self.view_unlock })),
                _ => Ok(json!({ "ok": true })),
            }
        }
    }
    impl Brain {
        fn methods(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .map(|(m, _)| m.clone())
                .collect()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn memory_commands_locked_by_default() {
        let brain = Brain::default();
        let refused = MemoryLock::new(Bio::new(false));
        assert_eq!(refused.open(&brain).await, Err("refused".into()));
        assert_eq!(
            relay(&refused, &brain, "memory.list", json!({ "kind": "fact" })).await,
            Err("locked".into())
        );
        assert!(!brain.methods().contains(&"memory.list".to_string()));

        let bio = Bio::new(true);
        let lock = MemoryLock::new(bio.clone());
        lock.open(&brain).await.unwrap();
        assert_eq!(bio.calls(), 1);
        tokio::time::advance(UNLOCK_WINDOW - Duration::from_secs(1)).await;
        // Each command extends the window.
        relay(&lock, &brain, "memory.list", json!({ "kind": "fact" }))
            .await
            .unwrap();
        tokio::time::advance(UNLOCK_WINDOW - Duration::from_secs(1)).await;
        assert!(lock.touch().is_ok());
        // Already unlocked: no new prompt.
        lock.open(&brain).await.unwrap();
        assert_eq!(bio.calls(), 1);
        tokio::time::advance(UNLOCK_WINDOW).await;
        assert_eq!(
            relay(&lock, &brain, "memory.list", json!({})).await,
            Err("locked".into())
        );
        // Closing the window relocks at once.
        lock.open(&brain).await.unwrap();
        lock.clear();
        assert_eq!(lock.touch(), Err("locked".into()));
    }

    #[tokio::test(start_paused = true)]
    async fn audit_commands_locked_by_default() {
        let brain = Brain::default();
        let lock = MemoryLock::new(Bio::new(false));
        assert_eq!(lock.open(&brain).await, Err("refused".into()));
        for method in ["audit.list", "audit.verify"] {
            assert_eq!(
                relay(&lock, &brain, method, json!({})).await,
                Err("locked".into())
            );
        }
        assert!(!brain.methods().iter().any(|m| m.starts_with("audit.")));
    }

    #[test]
    fn memory_tab_only_known() {
        assert_eq!(
            memory_url(Some("legba")),
            Some("index.html?view=memory&tab=legba".into())
        );
        for bad in ["", "Legba", "legba&x=1", "../x", "settings"] {
            assert_eq!(memory_url(Some(bad)), None, "{bad}");
        }
        assert_eq!(memory_url(None), None);
    }

    #[tokio::test]
    async fn view_lock_off_opens_without_prompt_and_unreadable_setting_asks() {
        let bio = Bio::new(true);
        let off = Brain {
            view_unlock: Some(false),
            ..Brain::default()
        };
        let lock = MemoryLock::new(bio.clone());
        lock.open(&off).await.unwrap();
        assert_eq!(bio.calls(), 0);
        assert!(lock.touch().is_ok());

        struct Down;
        #[async_trait]
        impl MemoryBrain for Down {
            async fn call(&self, _: &str, _: Value) -> Result<Value, String> {
                Err("brain unavailable".into())
            }
        }
        let lock = MemoryLock::new(bio.clone());
        lock.open(&Down).await.unwrap();
        assert_eq!(bio.calls(), 1);

        // Anything but an explicit `false` (absent, a string, a number) asks.
        struct Odd(Value);
        #[async_trait]
        impl MemoryBrain for Odd {
            async fn call(&self, _: &str, _: Value) -> Result<Value, String> {
                Ok(json!({ "value": self.0 }))
            }
        }
        for v in [Value::Null, json!("false"), json!(0)] {
            let lock = MemoryLock::new(bio.clone());
            let before = bio.calls();
            lock.open(&Odd(v.clone())).await.unwrap();
            assert_eq!(bio.calls(), before + 1, "{v}");
        }
    }

    #[tokio::test]
    async fn export_needs_fresh_biometric() {
        let bio = Bio::new(true);
        let brain = Brain::default();
        let lock = MemoryLock::new(bio.clone());
        lock.open(&brain).await.unwrap();
        bio.answer.store(false, Ordering::SeqCst);
        let picked = AtomicBool::new(false);
        let res = export(&lock, &brain, true, || async {
            picked.store(true, Ordering::SeqCst);
            Some(PathBuf::from("/tmp/x.json"))
        })
        .await;
        assert_eq!(res, Err("refused".into()));
        assert!(!picked.load(Ordering::SeqCst), "no save panel");
        assert!(!brain.methods().contains(&"memory.export".to_string()));
        assert_eq!(bio.calls(), 2, "asked again at export");
        // A refused prompt relocks the view.
        assert_eq!(lock.touch(), Err("locked".into()));

        // Accepted: the brain gets the panel's path and the authorisation, once.
        bio.answer.store(true, Ordering::SeqCst);
        lock.open(&brain).await.unwrap();
        export(&lock, &brain, false, || async {
            Some(PathBuf::from("/Users/x/memoire.json"))
        })
        .await
        .unwrap();
        let calls = brain.calls.lock().unwrap();
        let (m, p) = calls.last().unwrap();
        assert_eq!(m, "memory.export");
        assert_eq!(
            p,
            &json!({ "path": "/Users/x/memoire.json", "includeActivity": false, "authorization": "biometric" })
        );
    }

    #[tokio::test]
    async fn export_locked_or_cancelled_never_reaches_the_brain() {
        let bio = Bio::new(true);
        let brain = Brain::default();
        let lock = MemoryLock::new(bio.clone());
        assert_eq!(
            export(&lock, &brain, false, || async {
                Some(PathBuf::from("/a.json"))
            })
            .await,
            Err("locked".into())
        );
        assert_eq!(bio.calls(), 0);
        lock.open(&brain).await.unwrap();
        assert_eq!(
            export(&lock, &brain, false, || async { None }).await,
            Ok(None)
        );
        assert!(!brain.methods().contains(&"memory.export".to_string()));
    }

    #[tokio::test]
    async fn lock_off_asks_first_and_on_relocks() {
        let bio = Bio::new(false);
        let brain = Brain::default();
        let lock = MemoryLock::new(bio.clone());
        assert_eq!(lock_set(&lock, &brain, false).await, Err("refused".into()));
        assert!(!brain.methods().contains(&"settings.set".to_string()));
        bio.answer.store(true, Ordering::SeqCst);
        lock_set(&lock, &brain, false).await.unwrap();
        assert_eq!(
            brain.calls.lock().unwrap().last().unwrap().1,
            json!({ "key": VIEW_UNLOCK_KEY, "value": false })
        );
        lock.open(&brain).await.unwrap();
        let before = bio.calls();
        lock_set(&lock, &brain, true).await.unwrap();
        assert_eq!(bio.calls(), before, "turning it on asks nothing");
        assert_eq!(lock.touch(), Err("locked".into()));
    }

    #[tokio::test]
    async fn relay_refuses_non_object_params() {
        let brain = Brain {
            view_unlock: Some(false),
            ..Brain::default()
        };
        let lock = MemoryLock::new(Bio::new(true));
        lock.open(&brain).await.unwrap();
        assert!(relay(&lock, &brain, "memory.get", json!("x"))
            .await
            .is_err());
    }

    #[test]
    fn export_name_from_a_strict_date() {
        assert_eq!(
            export_file_name("2026-10-21").unwrap(),
            "memoire-ifa-2026-10-21.json"
        );
        for bad in ["2026-1-21", "../../x", "2026-10-21/", "abcd-ef-gh", ""] {
            assert!(export_file_name(bad).is_err(), "{bad}");
        }
    }

    /// Counts `memory-locked` notifications.
    fn counted(lock: &MemoryLock) -> Arc<AtomicU32> {
        let n = Arc::new(AtomicU32::new(0));
        let seen = n.clone();
        lock.on_locked(Box::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }));
        n
    }

    #[tokio::test(start_paused = true)]
    async fn keepalive_extends_and_expiry_relocks() {
        let brain = Brain {
            view_unlock: Some(false),
            ..Brain::default()
        };
        let lock = MemoryLock::new(Bio::new(true));
        let locked = counted(&lock);
        lock.open(&brain).await.unwrap();
        tokio::time::advance(Duration::from_secs(4 * 60)).await;
        keepalive(&lock).unwrap();
        tokio::time::advance(Duration::from_secs(4 * 60 + 59)).await;
        tokio::task::yield_now().await;
        // 8 min 59 s (checked without a command, which would extend it): still unlocked.
        assert_eq!(locked.load(Ordering::SeqCst), 0);
        // 9 min 1 s, no further command: the lock expired on its own and said so.
        tokio::time::advance(Duration::from_secs(2)).await;
        tokio::task::yield_now().await;
        assert_eq!(locked.load(Ordering::SeqCst), 1);
        assert_eq!(
            relay(&lock, &brain, "memory.list", json!({})).await,
            Err("locked".into())
        );
        assert_eq!(keepalive(&lock), Err("locked".into()));
        lock.clear();
        assert_eq!(
            locked.load(Ordering::SeqCst),
            1,
            "exactly one memory-locked"
        );
        assert_eq!(MEMORY_WINDOWS, [MEMORY_LABEL, GRAPH_LABEL]);
    }

    #[tokio::test(start_paused = true)]
    async fn expiry_seen_by_a_command_first_notifies_once() {
        let brain = Brain {
            view_unlock: Some(false),
            ..Brain::default()
        };
        let lock = MemoryLock::new(Bio::new(true));
        let locked = counted(&lock);
        lock.open(&brain).await.unwrap();
        tokio::time::advance(UNLOCK_WINDOW + Duration::from_secs(1)).await;
        assert_eq!(lock.touch(), Err("locked".into()));
        tokio::task::yield_now().await;
        assert_eq!(locked.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn lock_kept_while_one_window_open() {
        let brain = Brain {
            view_unlock: Some(false),
            ..Brain::default()
        };
        let lock = MemoryLock::new(Bio::new(true));
        let locked = counted(&lock);
        lock.open(&brain).await.unwrap();
        // The memory window closes while the graph stays open.
        window_closed(&lock, MEMORY_LABEL, |l| l == GRAPH_LABEL);
        assert!(lock.touch().is_ok());
        assert_eq!(locked.load(Ordering::SeqCst), 0);
        // Then the graph closes: none left.
        window_closed(&lock, GRAPH_LABEL, |_| false);
        assert_eq!(lock.touch(), Err("locked".into()));
        assert_eq!(locked.load(Ordering::SeqCst), 1);
        // Any other window closing changes nothing.
        lock.open(&brain).await.unwrap();
        window_closed(&lock, "settings", |_| false);
        assert!(lock.touch().is_ok());
        // The meeting notes share the lock: open, they keep it; their closing relocks.
        window_closed(&lock, MEMORY_LABEL, |l| l == crate::meeting::MEETINGS_LABEL);
        assert!(lock.touch().is_ok());
        window_closed(&lock, crate::meeting::MEETINGS_LABEL, |_| false);
        assert_eq!(lock.touch(), Err("locked".into()));
    }

    #[tokio::test]
    async fn no_biometric_available_keeps_it_locked() {
        let brain = Brain::default();
        let lock = MemoryLock::new(Arc::new(ifa_platform::UnsupportedBiometric));
        assert_eq!(lock.open(&brain).await, Err("locked".into()));
        assert_eq!(lock.touch(), Err("locked".into()));
    }

    #[test]
    fn memory_commands_allow_graph_window() {
        assert!(check_memory_window(GRAPH_LABEL).is_ok());
        for label in ["orb", "bubble", "ask"] {
            assert!(check_memory_window(label).is_err(), "{label}");
        }
        // Export stays in the memory window (fresh Touch ID there).
        assert!(check_export_window(MEMORY_LABEL).is_ok());
        assert!(check_export_window(GRAPH_LABEL).is_err());
        // Screen time too: the graph never reads it.
        assert!(check_screen_time_window(MEMORY_LABEL).is_ok());
        assert!(check_screen_time_window(GRAPH_LABEL).is_err());
    }

    #[test]
    fn memory_commands_only_from_their_windows() {
        assert!(check_memory_window("memory").is_ok());
        for label in ["settings", "orb", "bubble", "ask", "enroll", ""] {
            assert!(check_memory_window(label).is_err(), "{label}");
        }
    }
}
