//! Memory window: the owner's unlock (Touch ID or password), the `memory.*` relay to the brain
//! and the plain-text export. The lock lives in the core: a window can only read the memory
//! through these commands, each refused while locked.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ifa_platform::BiometricUnlock;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::time::Instant;

use crate::agent::{check_window, open_configured, open_configured_at, SETTINGS_LABEL};
use crate::brain::Supervisor;
use crate::window::ORB_LABEL;

pub const MEMORY_LABEL: &str = "memory";
/// Idle time after which the memory relocks; each memory command extends it.
pub const UNLOCK_WINDOW: Duration = Duration::from_secs(5 * 60);
/// Written only by `memory_lock_set` (turning it off asks the owner first).
pub const VIEW_UNLOCK_KEY: &str = "memory.view_requires_unlock";

const LOCKED: &str = "locked";
const REFUSED: &str = "refused";
// Reasons shown by the system prompt: fixed by the core, never built from brain text.
const OPEN_REASON: &str = "Ifa veut afficher ta mémoire";
const EXPORT_REASON: &str = "Ifa veut exporter ta mémoire en clair";
const LOCK_OFF_REASON: &str = "Ifa veut désactiver le verrou de ta mémoire";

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

/// Unlock state of the memory view.
pub struct MemoryLock {
    unlocked_until: Mutex<Option<Instant>>,
    biometric: Arc<dyn BiometricUnlock>,
    /// One system prompt at a time.
    prompt: tokio::sync::Mutex<()>,
}

impl MemoryLock {
    pub fn new(biometric: Arc<dyn BiometricUnlock>) -> Self {
        Self {
            unlocked_until: Mutex::new(None),
            biometric,
            prompt: tokio::sync::Mutex::new(()),
        }
    }

    /// `Err("locked")` unless unlocked; extends the unlock window.
    pub fn touch(&self) -> Result<(), String> {
        let mut until = self.unlocked_until.lock().map_err(|_| LOCKED)?;
        let now = Instant::now();
        match *until {
            Some(t) if now < t => {
                *until = Some(now + UNLOCK_WINDOW);
                Ok(())
            }
            _ => {
                *until = None;
                Err(LOCKED.into())
            }
        }
    }

    /// Relocks (the memory window closed, or the owner turned the lock on).
    pub fn clear(&self) {
        if let Ok(mut until) = self.unlocked_until.lock() {
            *until = None;
        }
    }

    fn unlock(&self) {
        if let Ok(mut until) = self.unlocked_until.lock() {
            *until = Some(Instant::now() + UNLOCK_WINDOW);
        }
    }

    /// Asks the owner now (Touch ID blocks its thread); any failure is a refusal.
    async fn ask(&self, reason: &'static str) -> bool {
        let _one = self.prompt.lock().await;
        let biometric = self.biometric.clone();
        tokio::task::spawn_blocking(move || biometric.authenticate(reason))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false)
    }

    /// Unlocks the view: asks the owner unless `memory.view_requires_unlock` is `false`. An
    /// unreadable setting counts as "required".
    pub async fn open(&self, brain: &dyn MemoryBrain) -> Result<(), String> {
        if self.touch().is_ok() {
            return Ok(());
        }
        let required = brain
            .call("settings.get", json!({ "key": VIEW_UNLOCK_KEY }))
            .await
            .map(|r| r.get("value") != Some(&Value::Bool(false)))
            .unwrap_or(true);
        if required && !self.ask(OPEN_REASON).await {
            return Err(REFUSED.into());
        }
        self.unlock();
        Ok(())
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

fn check_memory_window(label: &str) -> Result<(), String> {
    check_window(label, &[MEMORY_LABEL])
}

/// Tells an open memory window the core relocked, so it drops what it shows (no payload).
fn notify_locked(app: &AppHandle) {
    let _ = app.emit_to(MEMORY_LABEL, "memory-locked", ());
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
    memory_screen_time => "memory.screen_time",
    // Legba's journal (spec §9): codes only, no payload; behind the same unlock.
    memory_audit_list => "audit.list",
    memory_audit_verify => "audit.verify",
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
    check_window(window.label(), &[MEMORY_LABEL, SETTINGS_LABEL])?;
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
    check_memory_window(window.label())?;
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
    app: AppHandle,
    window: tauri::Window,
    lock: State<'_, Arc<MemoryLock>>,
    supervisor: State<'_, Supervisor>,
    required: bool,
) -> Result<(), String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    lock_set(&lock, supervisor.inner(), required).await?;
    if required {
        notify_locked(&app);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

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

    #[test]
    fn memory_commands_only_from_their_windows() {
        assert!(check_memory_window("memory").is_ok());
        for label in ["settings", "orb", "bubble", "ask", "enroll", ""] {
            assert!(check_memory_window(label).is_err(), "{label}");
        }
    }
}
