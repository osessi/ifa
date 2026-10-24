//! In-app updates (owner choice Q7-A): Ifa looks once a day, never in the first ten minutes after
//! launch, and installs only on the owner's click (the band's « Installer » or « À propos »).
//! Off until the owner fills `plugins.updater` in `tauri.conf.json` (public key and an `https`
//! endpoint, see `docs/release.md`): while off, no request ever leaves. `tauri-plugin-updater`
//! checks the minisign signature (and the signed version) before anything is installed; Ifa also
//! refuses a download address that is not `https`.
//!
//! After a version change, « Quoi de neuf » opens once with the notes of every version since the
//! last one seen (`src/updates/`).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Listener, Manager, State};
use tauri_plugin_updater::UpdaterExt;

use crate::agent::{check_window, SETTINGS_LABEL};
use crate::protected::MIN_APPROVE_DELAY;

/// No check in the first minutes after launch: the launch stays quiet.
pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(10 * 60);
/// Then once a day.
pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// The schedule wakes at least this often to follow the wall clock across sleep.
const WAKE_AT_MOST: Duration = Duration::from_secs(60 * 60);
/// ... and at most this often, whatever happens.
const WAKE_AT_LEAST: Duration = Duration::from_secs(60);
/// While a meeting records or a dictation runs, the install waits and looks again this often.
const BUSY_RETRY: Duration = Duration::from_secs(5);
/// A check that hangs ends as « offline ».
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);

/// Event the settings page listens to.
pub const UPDATES_EVENT: &str = "updates-state";
/// The « Quoi de neuf » window (`tauri.conf.json`).
pub const WHATS_NEW_LABEL: &str = "whatsnew";
/// Its size, placed clear of the orb like the setup window.
pub const WHATS_NEW_SIZE: (f64, f64) = (440.0, 520.0);
/// Saved next to the database: last check and last version whose notes were shown.
const STATE_FILE: &str = "updates.json";

/// Why an attempt failed, as the owner can act on it (never the raw error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Failure {
    /// No connection, or the server did not answer.
    Offline,
    /// The download does not carry Ifa's signature: never installed.
    Signature,
    /// An address that is not `https`: never contacted.
    Insecure,
    Other,
}

/// What the updater is doing.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "phase",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Phase {
    /// Not configured in this build (or demo mode): nothing is ever checked.
    Off,
    Idle,
    Checking,
    UpToDate,
    Available {
        version: String,
    },
    Installing {
        version: String,
        percent: Option<u8>,
    },
    Failed {
        error: Failure,
    },
}

/// Answer of `updates_status`, payload of [`UPDATES_EVENT`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    #[serde(flatten)]
    pub phase: Phase,
    /// Last check, ms since the epoch.
    pub last_check: Option<u64>,
}

/// Why updates are off, or `None` when they may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffReason {
    Demo,
    NoKey,
    NoEndpoint,
    Insecure,
}

/// Reads `plugins.updater` of the app config: on only with a public key and at least one
/// endpoint, every endpoint `https`, and never in demo mode.
pub fn off_reason(updater: Option<&Value>, demo: bool) -> Option<OffReason> {
    if demo {
        return Some(OffReason::Demo);
    }
    let cfg = updater.unwrap_or(&Value::Null);
    if cfg["pubkey"].as_str().is_none_or(|k| k.trim().is_empty()) {
        return Some(OffReason::NoKey);
    }
    let endpoints = cfg["endpoints"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if endpoints.is_empty() {
        return Some(OffReason::NoEndpoint);
    }
    let https = |e: &Value| {
        e.as_str()
            .and_then(|s| url::Url::parse(s).ok())
            .is_some_and(|u| u.scheme() == "https")
    };
    if !endpoints.iter().all(https) {
        return Some(OffReason::Insecure);
    }
    None
}

/// How long until the next check: never before `FIRST_CHECK_DELAY` after launch, then
/// `CHECK_EVERY` after the last one (saved, so a restart does not check again).
pub fn check_delay(since_launch: Duration, last_check: Option<u64>, now_ms: u64) -> Duration {
    let after_launch = FIRST_CHECK_DELAY.saturating_sub(since_launch);
    let after_last = last_check.map_or(Duration::ZERO, |last| {
        // A last check in the future (clock moved back) counts as now.
        let ago = Duration::from_millis(now_ms.saturating_sub(last.min(now_ms)));
        CHECK_EVERY.saturating_sub(ago)
    });
    after_launch.max(after_last)
}

/// The version whose notes were seen last when « Quoi de neuf » must open (it is older than
/// `current`); `None` on a first install, the same version, a downgrade or an unreadable one.
pub fn whats_new_since(seen: Option<&str>, current: &str) -> Option<String> {
    let seen = semver::Version::parse(seen?).ok()?;
    let current = semver::Version::parse(current).ok()?;
    (seen < current).then(|| seen.to_string())
}

/// The plugin's error as the owner sees it.
pub fn failure_of(e: &tauri_plugin_updater::Error) -> Failure {
    use tauri_plugin_updater::Error as E;
    match e {
        E::Minisign(_)
        | E::Base64(_)
        | E::SignatureUtf8(_)
        | E::SignedVersionMismatch { .. }
        | E::MissingSignedVersion => Failure::Signature,
        E::Reqwest(_) | E::Network(_) => Failure::Offline,
        E::InsecureTransportProtocol => Failure::Insecure,
        _ => Failure::Other,
    }
}

/// Where updates come from (the plugin in the app, a fake in tests).
#[async_trait]
pub trait Source: Send + Sync {
    /// The version on offer, if newer than this one.
    async fn check(&self) -> Result<Option<String>, Failure>;
    /// Downloads, verifies and installs what `check` found, only if it is still `version` (the
    /// one the owner was shown); `progress` gets 0..=100.
    async fn install(
        &self,
        version: &str,
        progress: &(dyn Fn(u8) + Send + Sync),
    ) -> Result<(), Failure>;
}

/// What the updates touch outside themselves (the app in production, a recorder in tests).
pub trait Host: Send + Sync {
    /// The settings page follows the status.
    fn changed(&self, status: &Status);
    /// A band event (`band/fsm.ts`).
    fn band(&self, ev: Value);
    /// Installed: Ifa restarts into the new version.
    fn installed(&self);
    /// A meeting records or a dictation runs: no restart now.
    fn busy(&self) -> bool;
}

/// Saved state (`updates.json`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    pub last_check: Option<u64>,
    pub seen_version: Option<String>,
}

/// The saved state and its file (`None`: nothing is written, as in demo mode and tests).
pub struct Store {
    path: Option<PathBuf>,
    saved: Mutex<Saved>,
}

impl Store {
    pub fn load(path: Option<PathBuf>) -> Self {
        let saved = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Store {
            path,
            saved: Mutex::new(saved),
        }
    }

    pub fn in_memory(saved: Saved) -> Self {
        Store {
            path: None,
            saved: Mutex::new(saved),
        }
    }

    pub fn get(&self) -> Saved {
        self.saved.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn update(&self, f: impl FnOnce(&mut Saved)) {
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut saved);
        let Some(path) = &self.path else { return };
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|_| std::fs::write(path, serde_json::to_vec(&*saved).unwrap_or_default()));
        if let Err(e) = written {
            log::warn!("update state not saved: {:?}", e.kind());
        }
    }

    /// At launch: the version to show notes since (see [`whats_new_since`]); `current` is
    /// then the version seen, so the notes show once.
    pub fn take_whats_new(&self, current: &str) -> Option<String> {
        let saved = self.get();
        if saved.seen_version.as_deref() == Some(current) {
            return None;
        }
        let since = whats_new_since(saved.seen_version.as_deref(), current);
        self.update(|s| s.seen_version = Some(current.to_string()));
        since
    }
}

/// The updater: its status, its source (`None`: off) and what it may touch.
pub struct Updates {
    source: Option<Arc<dyn Source>>,
    store: Store,
    host: Box<dyn Host>,
    phase: Mutex<Phase>,
    /// When the band's card was offered (its « Installer » counts only after `MIN_APPROVE_DELAY`).
    offered_at: Mutex<Option<Instant>>,
}

impl Updates {
    pub fn new(source: Option<Arc<dyn Source>>, store: Store, host: Box<dyn Host>) -> Self {
        let phase = if source.is_some() {
            Phase::Idle
        } else {
            Phase::Off
        };
        Updates {
            source,
            store,
            host,
            phase: Mutex::new(phase),
            offered_at: Mutex::new(None),
        }
    }

    fn offered(&self, at: Option<Instant>) {
        *self.offered_at.lock().unwrap_or_else(|e| e.into_inner()) = at;
    }

    pub fn status(&self) -> Status {
        Status {
            phase: self.phase.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            last_check: self.store.get().last_check,
        }
    }

    pub fn last_check(&self) -> Option<u64> {
        self.store.get().last_check
    }

    /// Sets the phase and tells the settings page.
    fn set(&self, phase: Phase) {
        *self.phase.lock().unwrap_or_else(|e| e.into_inner()) = phase;
        self.host.changed(&self.status());
    }

    /// Looks for a newer version (scheduled, or the owner's « Rechercher »). Never installs:
    /// a find shows in the band and waits for the owner's click.
    pub async fn check(&self, now_ms: u64) {
        let Some(source) = &self.source else { return };
        {
            let mut phase = self.phase.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*phase, Phase::Checking | Phase::Installing { .. }) {
                return;
            }
            *phase = Phase::Checking;
        }
        self.host.changed(&self.status());
        let found = tokio::time::timeout(CHECK_TIMEOUT, source.check())
            .await
            .unwrap_or(Err(Failure::Offline));
        self.store.update(|s| s.last_check = Some(now_ms));
        match found {
            Ok(Some(version)) => {
                self.host.band(json!({
                    "type": "start",
                    "kind": "update",
                    "data": { "version": version },
                }));
                self.offered(Some(Instant::now()));
                self.set(Phase::Available { version });
            }
            found => {
                // Nothing (or nothing sure) on offer any more: an older card would fail silently.
                self.host.band(json!({ "type": "end", "kind": "update" }));
                self.offered(None);
                match found {
                    Err(error) => {
                        log::warn!("update check failed: {error:?}");
                        self.set(Phase::Failed { error });
                    }
                    _ => self.set(Phase::UpToDate),
                }
            }
        }
    }

    /// The band's « Installer »: counts only once the card was on screen `MIN_APPROVE_DELAY`
    /// (a click already on its way when the card appeared is not the owner's choice).
    pub async fn install_from_band(&self, now: Instant) -> Result<(), String> {
        let at = *self.offered_at.lock().unwrap_or_else(|e| e.into_inner());
        if at.is_none_or(|at| now.saturating_duration_since(at) < MIN_APPROVE_DELAY) {
            return Err("trop tôt".into());
        }
        self.install().await
    }

    /// Waits while a meeting records or a dictation runs, saying so once in the band.
    async fn until_free(&self) {
        if !self.host.busy() {
            return;
        }
        self.host.band(json!({
            "type": "start",
            "kind": "notice",
            "data": { "notice": "updateDeferred" },
        }));
        while self.host.busy() {
            tokio::time::sleep(BUSY_RETRY).await;
        }
    }

    /// Installs the version on offer, on the owner's click only; Ifa then restarts.
    pub async fn install(&self) -> Result<(), String> {
        let Some(source) = &self.source else {
            return Err("mises à jour désactivées".into());
        };
        let version = {
            let mut phase = self.phase.lock().unwrap_or_else(|e| e.into_inner());
            let Phase::Available { version } = &*phase else {
                return Err("aucune mise à jour à installer".into());
            };
            let version = version.clone();
            *phase = Phase::Installing {
                version: version.clone(),
                percent: None,
            };
            version
        };
        self.host.changed(&self.status());
        self.host.band(json!({ "type": "end", "kind": "update" }));
        self.offered(None);
        // Windows: installing closes Ifa at once; never under a meeting or a dictation.
        self.until_free().await;
        let progress = |p: u8| {
            let next = Phase::Installing {
                version: version.clone(),
                percent: Some(p.min(100)),
            };
            let changed = {
                let mut phase = self.phase.lock().unwrap_or_else(|e| e.into_inner());
                let changed = *phase != next;
                *phase = next;
                changed
            };
            if changed {
                self.host.changed(&self.status());
            }
        };
        match source.install(&version, &progress).await {
            Ok(()) => {
                // macOS: the restart waits too, for a recording started during the download.
                self.until_free().await;
                self.host.installed();
                Ok(())
            }
            Err(error) => {
                log::warn!("update not installed: {error:?}");
                self.set(Phase::Failed { error });
                self.host.band(json!({
                    "type": "start",
                    "kind": "notice",
                    "data": { "notice": "updateFailed" },
                }));
                Err("mise à jour non installée".into())
            }
        }
    }
}

/// The plugin, holding the update its last check found until the owner installs it.
struct PluginSource {
    app: AppHandle,
    found: tokio::sync::Mutex<Option<tauri_plugin_updater::Update>>,
}

#[async_trait]
impl Source for PluginSource {
    async fn check(&self) -> Result<Option<String>, Failure> {
        let updater = self.app.updater().map_err(|e| failure_of(&e))?;
        let update = updater.check().await.map_err(|e| failure_of(&e))?;
        let version = update.as_ref().map(|u| u.version.clone());
        *self.found.lock().await = update;
        Ok(version)
    }

    async fn install(
        &self,
        version: &str,
        progress: &(dyn Fn(u8) + Send + Sync),
    ) -> Result<(), Failure> {
        let found = self.found.lock().await;
        let update = found.as_ref().ok_or(Failure::Other)?;
        // Only the version the owner was shown (the signature is bound to it as well).
        if update.version != version {
            return Err(Failure::Other);
        }
        // The plugin only warns about a plain-http download; Ifa never fetches one.
        if update.download_url.scheme() != "https" {
            return Err(Failure::Insecure);
        }
        let mut got: u64 = 0;
        update
            .download_and_install(
                |chunk, total| {
                    got += chunk as u64;
                    if let Some(total) = total.filter(|t| *t > 0) {
                        progress((got.saturating_mul(100) / total).min(100) as u8);
                    }
                },
                || {},
            )
            .await
            .map_err(|e| failure_of(&e))
    }
}

struct AppHost(AppHandle);

impl Host for AppHost {
    fn changed(&self, status: &Status) {
        let _ = self.0.emit_to(SETTINGS_LABEL, UPDATES_EVENT, status);
    }

    fn band(&self, ev: Value) {
        crate::band::band_show(&self.0, ev);
    }

    fn installed(&self) {
        // Windows: the installer has already closed Ifa and reopens it itself.
        self.0.request_restart();
    }

    fn busy(&self) -> bool {
        crate::band::dictating()
            || self
                .0
                .try_state::<crate::meeting::MeetingService>()
                .is_some_and(|m| m.status().recording)
    }
}

/// Demo mode (`IFA_DEMO=1`): no check, no file written.
fn demo() -> bool {
    std::env::var("IFA_DEMO").is_ok_and(|v| v == "1")
}

/// At setup: « Quoi de neuf » after a version change, then the daily check when configured.
pub fn install(app: &AppHandle) {
    let demo = demo();
    let path = (!demo)
        .then(|| app.path().app_data_dir().ok())
        .flatten()
        .map(|d| d.join(STATE_FILE));
    let store = Store::load(path);
    if !demo {
        let current = app.package_info().version.to_string();
        if let Some(since) = store.take_whats_new(&current) {
            // `since` is a parsed version: digits, letters, `.`, `-` and `+` only.
            let url = format!("index.html?view={WHATS_NEW_LABEL}&since={since}");
            if let Err(e) = crate::agent::open_configured_at(app, WHATS_NEW_LABEL, Some(url)) {
                log::warn!("what's new not shown: {e}");
            }
        }
    }

    let off = off_reason(app.config().plugins.0.get("updater"), demo);
    if let Some(reason) = off {
        log::info!("updates off: {reason:?}");
    }
    let source = off.is_none().then(|| {
        Arc::new(PluginSource {
            app: app.clone(),
            found: tokio::sync::Mutex::new(None),
        }) as Arc<dyn Source>
    });
    let updates = Arc::new(Updates::new(source, store, Box::new(AppHost(app.clone()))));
    app.manage(updates.clone());
    if off.is_some() {
        return;
    }

    // The band's « Installer ».
    {
        let updates = updates.clone();
        app.listen_any(crate::band::BAND_ACTION_EVENT, move |e| {
            let Ok(v) = serde_json::from_str::<Value>(e.payload()) else {
                return;
            };
            if v["kind"] == "update" && v["action"] == "install" {
                let updates = updates.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = updates.install_from_band(Instant::now()).await;
                });
            }
        });
    }

    tauri::async_runtime::spawn(async move {
        let launched = Instant::now();
        loop {
            let now = crate::system_events::now_ms();
            let wait = check_delay(launched.elapsed(), updates.last_check(), now);
            if wait.is_zero() {
                updates.check(now).await;
            }
            tokio::time::sleep(wait.clamp(WAKE_AT_LEAST, WAKE_AT_MOST)).await;
        }
    });
}

#[tauri::command]
pub fn updates_status(
    window: tauri::Window,
    updates: State<'_, Arc<Updates>>,
) -> Result<Status, String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    Ok(updates.status())
}

/// « Rechercher des mises à jour » (owner click).
#[tauri::command]
pub async fn updates_check(
    window: tauri::Window,
    updates: State<'_, Arc<Updates>>,
) -> Result<Status, String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    updates.check(crate::system_events::now_ms()).await;
    Ok(updates.status())
}

/// « Installer » in « À propos » (owner click).
#[tauri::command]
pub async fn updates_install(
    window: tauri::Window,
    updates: State<'_, Arc<Updates>>,
) -> Result<(), String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    updates.install().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const MIN: Duration = Duration::from_secs(60);
    const HOUR: u64 = 60 * 60 * 1000;

    #[derive(Default)]
    struct FakeSource {
        offer: Mutex<Option<Result<Option<String>, Failure>>>,
        install_result: Mutex<Option<Failure>>,
        checks: AtomicUsize,
        installs: AtomicUsize,
    }

    #[async_trait]
    impl Source for FakeSource {
        async fn check(&self) -> Result<Option<String>, Failure> {
            self.checks.fetch_add(1, Ordering::SeqCst);
            self.offer.lock().unwrap().clone().unwrap_or(Ok(None))
        }
        async fn install(
            &self,
            version: &str,
            progress: &(dyn Fn(u8) + Send + Sync),
        ) -> Result<(), Failure> {
            self.installs.fetch_add(1, Ordering::SeqCst);
            // As the plugin source: only the version found is installed.
            if *self.offer.lock().unwrap() != Some(Ok(Some(version.to_string()))) {
                return Err(Failure::Other);
            }
            if let Some(e) = *self.install_result.lock().unwrap() {
                return Err(e);
            }
            progress(40);
            progress(100);
            Ok(())
        }
    }

    #[derive(Default)]
    struct Recorder {
        statuses: Mutex<Vec<Status>>,
        band: Mutex<Vec<Value>>,
        installed: AtomicUsize,
        /// `busy()` answers true this many more times.
        busy_for: AtomicUsize,
        /// What `busy()` answered, in order.
        busy_seen: Mutex<Vec<bool>>,
    }

    impl Host for Arc<Recorder> {
        fn changed(&self, status: &Status) {
            self.statuses.lock().unwrap().push(status.clone());
        }
        fn band(&self, ev: Value) {
            self.band.lock().unwrap().push(ev);
        }
        fn installed(&self) {
            self.installed.fetch_add(1, Ordering::SeqCst);
        }
        fn busy(&self) -> bool {
            let left = self.busy_for.load(Ordering::SeqCst);
            let busy = left > 0;
            if busy {
                self.busy_for.store(left - 1, Ordering::SeqCst);
            }
            self.busy_seen.lock().unwrap().push(busy);
            busy
        }
    }

    fn updater(source: Option<Arc<FakeSource>>) -> (Updates, Arc<Recorder>) {
        let rec = Arc::new(Recorder::default());
        let source = source.map(|s| s as Arc<dyn Source>);
        let u = Updates::new(
            source,
            Store::in_memory(Saved::default()),
            Box::new(rec.clone()),
        );
        (u, rec)
    }

    fn offering(v: &str) -> Arc<FakeSource> {
        let s = FakeSource::default();
        *s.offer.lock().unwrap() = Some(Ok(Some(v.into())));
        Arc::new(s)
    }

    fn block<F: std::future::Future>(f: F) -> F::Output {
        // Paused clock: the busy waits pass at once.
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn checks_once_a_day_not_at_launch_burst() {
        let now = 1_000 * HOUR;
        // Fresh install: the first check waits ten minutes after launch.
        assert_eq!(check_delay(Duration::ZERO, None, now), FIRST_CHECK_DELAY);
        assert_eq!(check_delay(4 * MIN, None, now), 6 * MIN);
        assert_eq!(check_delay(10 * MIN, None, now), Duration::ZERO);
        // A check two hours ago (before a restart): the next one is 22 h later, not at launch.
        assert_eq!(
            check_delay(Duration::ZERO, Some(now - 2 * HOUR), now),
            Duration::from_secs(22 * 3600)
        );
        assert_eq!(
            check_delay(Duration::from_secs(3 * 3600), Some(now - 2 * HOUR), now),
            Duration::from_secs(22 * 3600)
        );
        // A day ago or more: due, but still never in the first ten minutes.
        assert_eq!(
            check_delay(Duration::ZERO, Some(now - 30 * HOUR), now),
            FIRST_CHECK_DELAY
        );
        assert_eq!(
            check_delay(11 * MIN, Some(now - 30 * HOUR), now),
            Duration::ZERO
        );
        // A clock moved back: the saved check counts as now, never as a check far in the past.
        assert_eq!(
            check_delay(11 * MIN, Some(now + 5 * HOUR), now),
            CHECK_EVERY
        );
    }

    #[test]
    fn off_without_key_or_https_endpoint_and_in_demo_mode() {
        let on = json!({ "pubkey": "dW50cnVzdGVkIGNvbW1lbnQ=", "endpoints": ["https://example.invalid/latest.json"] });
        assert_eq!(off_reason(Some(&on), false), None);
        assert_eq!(off_reason(Some(&on), true), Some(OffReason::Demo));
        assert_eq!(off_reason(None, false), Some(OffReason::NoKey));
        assert_eq!(
            off_reason(
                Some(&json!({ "pubkey": " ", "endpoints": ["https://a.invalid/x"] })),
                false
            ),
            Some(OffReason::NoKey)
        );
        assert_eq!(
            off_reason(Some(&json!({ "pubkey": "k", "endpoints": [] })), false),
            Some(OffReason::NoEndpoint)
        );
        for bad in [
            "http://example.invalid/latest.json",
            "file:///tmp/latest.json",
            "nonsense",
        ] {
            let cfg = json!({ "pubkey": "k", "endpoints": ["https://a.invalid/x", bad] });
            assert_eq!(
                off_reason(Some(&cfg), false),
                Some(OffReason::Insecure),
                "{bad}"
            );
        }
    }

    #[test]
    fn shipped_config_is_off_and_safe() {
        // The repository's config: updates off until the owner adds a key and an endpoint,
        // signed version required, no insecure transport, never a dangerous TLS switch.
        let conf: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let cfg = &conf["plugins"]["updater"];
        assert_eq!(off_reason(Some(cfg), false), Some(OffReason::NoKey));
        assert_eq!(cfg["requireSignedVersion"], true);
        for k in [
            "dangerousInsecureTransportProtocol",
            "dangerousAcceptInvalidCerts",
            "dangerousAcceptInvalidHostnames",
            "allowDowngrades",
        ] {
            assert!(cfg.get(k).is_none_or(|v| v == false), "{k}");
        }
        // Once a key is set, the bundle must produce the signed update archives.
        if off_reason(Some(cfg), false).is_none() {
            assert_eq!(conf["bundle"]["createUpdaterArtifacts"], true);
        }
    }

    #[test]
    fn no_check_in_demo_mode() {
        // Demo or unconfigured: no source at all, so nothing can reach the network.
        let (u, rec) = updater(None);
        assert_eq!(u.status().phase, Phase::Off);
        block(u.check(1));
        assert!(block(u.install()).is_err());
        assert_eq!(u.status().phase, Phase::Off);
        assert!(rec.statuses.lock().unwrap().is_empty());
        assert!(rec.band.lock().unwrap().is_empty());
        assert_eq!(u.last_check(), None);
    }

    #[test]
    fn install_only_on_click() {
        let src = offering("0.2.0");
        let (u, rec) = updater(Some(src.clone()));
        block(u.check(42));
        assert_eq!(
            u.status(),
            Status {
                phase: Phase::Available {
                    version: "0.2.0".into()
                },
                last_check: Some(42)
            }
        );
        // The band offers it; nothing is downloaded until the click.
        assert_eq!(
            rec.band.lock().unwrap()[0],
            json!({ "type": "start", "kind": "update", "data": { "version": "0.2.0" } })
        );
        assert_eq!(src.installs.load(Ordering::SeqCst), 0);
        // A second scheduled check does not install either.
        block(u.check(43));
        assert_eq!(src.installs.load(Ordering::SeqCst), 0);

        assert!(block(u.install()).is_ok());
        assert_eq!(src.installs.load(Ordering::SeqCst), 1);
        assert_eq!(rec.installed.load(Ordering::SeqCst), 1);
        let phases: Vec<Phase> = rec
            .statuses
            .lock()
            .unwrap()
            .iter()
            .map(|s| s.phase.clone())
            .collect();
        assert!(phases.contains(&Phase::Installing {
            version: "0.2.0".into(),
            percent: Some(40)
        }));
        // Nothing on offer any more: a second click does nothing.
        assert!(block(u.install()).is_err());
        assert_eq!(src.installs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn band_install_waits_for_the_click_delay() {
        let src = offering("0.2.0");
        let (u, _rec) = updater(Some(src.clone()));
        // No card offered yet: the band's click does nothing.
        assert!(block(u.install_from_band(Instant::now())).is_err());
        block(u.check(1));
        let shown = u.offered_at.lock().unwrap().unwrap();
        assert!(block(u.install_from_band(shown + MIN_APPROVE_DELAY / 2)).is_err());
        assert_eq!(src.installs.load(Ordering::SeqCst), 0);
        assert!(matches!(u.status().phase, Phase::Available { .. }));
        assert!(block(u.install_from_band(shown + MIN_APPROVE_DELAY)).is_ok());
        assert_eq!(src.installs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn never_restarts_during_a_meeting_or_a_dictation() {
        let src = offering("0.2.0");
        let (u, rec) = updater(Some(src.clone()));
        block(u.check(1));
        rec.busy_for.store(3, Ordering::SeqCst);
        assert!(block(u.install()).is_ok());
        // Said once in the band, then waited until free before installing and restarting.
        let deferred =
            json!({ "type": "start", "kind": "notice", "data": { "notice": "updateDeferred" } });
        assert_eq!(
            rec.band
                .lock()
                .unwrap()
                .iter()
                .filter(|e| **e == deferred)
                .count(),
            1
        );
        assert_eq!(
            *rec.busy_seen.lock().unwrap(),
            [true, true, true, false, false]
        );
        assert_eq!(rec.installed.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn installs_only_the_version_shown() {
        let src = offering("0.2.0");
        let (u, rec) = updater(Some(src.clone()));
        block(u.check(1));
        // The source now holds another version than the one the owner saw.
        *src.offer.lock().unwrap() = Some(Ok(Some("0.3.0".into())));
        assert!(block(u.install()).is_err());
        assert_eq!(rec.installed.load(Ordering::SeqCst), 0);
        assert_eq!(
            u.status().phase,
            Phase::Failed {
                error: Failure::Other
            }
        );
    }

    #[test]
    fn failed_recheck_clears_the_band_card() {
        let src = offering("0.2.0");
        let (u, rec) = updater(Some(src.clone()));
        block(u.check(1));
        *src.offer.lock().unwrap() = Some(Err(Failure::Offline));
        block(u.check(2));
        assert_eq!(
            rec.band.lock().unwrap().last().unwrap(),
            &json!({ "type": "end", "kind": "update" })
        );
        assert!(u.offered_at.lock().unwrap().is_none());
        assert!(block(u.install_from_band(Instant::now() + MIN)).is_err());
        assert_eq!(src.installs.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn signature_failure_shows_error_never_installs() {
        let src = offering("0.2.0");
        *src.install_result.lock().unwrap() = Some(Failure::Signature);
        let (u, rec) = updater(Some(src.clone()));
        block(u.check(1));
        assert!(block(u.install()).is_err());
        assert_eq!(
            u.status().phase,
            Phase::Failed {
                error: Failure::Signature
            }
        );
        assert_eq!(rec.installed.load(Ordering::SeqCst), 0);
        assert_eq!(
            rec.band.lock().unwrap().last().unwrap(),
            &json!({ "type": "start", "kind": "notice", "data": { "notice": "updateFailed" } })
        );

        // The plugin's signature errors map to `Signature`, never to a retryable network error.
        use tauri_plugin_updater::Error as E;
        for e in [
            E::SignatureUtf8("x".into()),
            E::MissingSignedVersion,
            E::SignedVersionMismatch {
                signed: "0.1.0".into(),
                announced: "9.0.0".into(),
            },
            E::Base64(base64::DecodeError::InvalidLength(3)),
        ] {
            assert_eq!(failure_of(&e), Failure::Signature, "{e}");
        }
        assert_eq!(failure_of(&E::Network("x".into())), Failure::Offline);
        assert_eq!(failure_of(&E::InsecureTransportProtocol), Failure::Insecure);
        assert_eq!(failure_of(&E::ReleaseNotFound), Failure::Other);
    }

    #[test]
    fn offline_check_fails_quietly_and_waits_a_day() {
        let src = Arc::new(FakeSource::default());
        *src.offer.lock().unwrap() = Some(Err(Failure::Offline));
        let (u, rec) = updater(Some(src.clone()));
        block(u.check(7 * HOUR));
        assert_eq!(
            u.status().phase,
            Phase::Failed {
                error: Failure::Offline
            }
        );
        // No band card for a failed background check; the next one is a day later.
        assert!(rec.band.lock().unwrap().iter().all(|e| e["type"] == "end"));
        assert_eq!(check_delay(11 * MIN, u.last_check(), 7 * HOUR), CHECK_EVERY);
        // Up to date.
        *src.offer.lock().unwrap() = Some(Ok(None));
        block(u.check(8 * HOUR));
        assert_eq!(u.status().phase, Phase::UpToDate);
        assert_eq!(src.checks.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn status_serialises_for_the_page() {
        let s = Status {
            phase: Phase::Installing {
                version: "0.2.0".into(),
                percent: Some(5),
            },
            last_check: Some(9),
        };
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            json!({ "phase": "installing", "version": "0.2.0", "percent": 5, "lastCheck": 9 })
        );
        let f = Status {
            phase: Phase::Failed {
                error: Failure::Signature,
            },
            last_check: None,
        };
        assert_eq!(
            serde_json::to_value(&f).unwrap(),
            json!({ "phase": "failed", "error": "signature", "lastCheck": null })
        );
        assert_eq!(
            serde_json::to_value(Status {
                phase: Phase::UpToDate,
                last_check: None
            })
            .unwrap()["phase"],
            "upToDate"
        );
    }

    #[test]
    fn whats_new_shown_once_per_version() {
        assert_eq!(
            whats_new_since(Some("0.1.0"), "0.2.0").as_deref(),
            Some("0.1.0")
        );
        assert_eq!(
            whats_new_since(Some("0.9.0"), "0.10.0").as_deref(),
            Some("0.9.0")
        );
        assert_eq!(whats_new_since(Some("0.2.0"), "0.2.0"), None);
        assert_eq!(whats_new_since(Some("0.3.0"), "0.2.0"), None);
        assert_eq!(whats_new_since(None, "0.2.0"), None);
        assert_eq!(whats_new_since(Some("garbage&x=1"), "0.2.0"), None);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join(STATE_FILE);
        // First install: nothing to show, the version is remembered.
        let store = Store::load(Some(path.clone()));
        assert_eq!(store.take_whats_new("0.1.0"), None);
        // After an update: once, then never again for that version.
        let store = Store::load(Some(path.clone()));
        assert_eq!(store.take_whats_new("0.2.0").as_deref(), Some("0.1.0"));
        let store = Store::load(Some(path.clone()));
        assert_eq!(store.take_whats_new("0.2.0"), None);
        assert_eq!(store.get().seen_version.as_deref(), Some("0.2.0"));
        // An unreadable file starts afresh instead of failing.
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(Store::load(Some(path)).get(), Saved::default());
    }
}
