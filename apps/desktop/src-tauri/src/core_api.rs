//! Ce que le cœur offre au cerveau (`secrets.get`, `system.*`, `auth.biometric`,
//! `hardware.probe`) et gestion des clés d'API des fournisseurs.
//!
//! Les clés vivent uniquement dans le coffre système. Rien ici ne les journalise ni ne les renvoie
//! à l'interface : celle-ci ne connaît que « présente / absente ».

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ifa_platform::{
    BiometricUnlock, CalendarReader, HardwareProbe, MediaAction, OpenOutcome, OpenTarget,
    PlatformError, Player, PowerEvent, QuietSignals, SearchKind, SearchQuery, SystemControl,
    SystemSignals, VolumeAction, DEFAULT_QUIET_APPS,
};
use ifa_vault::{custom_provider_key_entry, provider_key_entry, Vault, PROVIDERS};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::Zeroize;

use crate::approvals::{Accept, Approvals, Kind, APPROVAL_TTL, UNDO_TTL};
use crate::banners::{resolver, BannerWatch, Banners, BrainNotifier};
use crate::brain::{InboundError, InboundHandler};
use crate::custom_providers::{self, CustomProvider, CustomProviders};
use crate::denied_apps::{self, DeniedApps};
use crate::endpoints::{self, Dashscope};
use crate::folders::Folders;
use crate::modules_registry::{self, ModuleEntry, Modules};
use crate::protected::{self, Confirms, CONFIRM_WINDOW};
use crate::screen_api::ScreenApi;
use crate::system_events::{self, AppWatch, ListenGate};

/// Code JSON-RPC : le cerveau demande un secret hors de la liste blanche.
pub const SECRET_NOT_ALLOWED: i64 = -32010;

const KEY_MIN_LEN: usize = 8;
const KEY_MAX_LEN: usize = 512;

/// Codes JSON-RPC des échecs du système (`PlatformError`).
pub const PLATFORM_INVALID: i64 = -32020;
pub const PLATFORM_NOT_FOUND: i64 = -32021;
pub const PLATFORM_UNSUPPORTED: i64 = -32022;
pub const PLATFORM_FAILED: i64 = -32023;
/// Code JSON-RPC : opération protégée sans jeton d'approbation valide pour cette action.
pub const APPROVAL_REQUIRED: i64 = -32024;
/// Code JSON-RPC : application interdite par la liste tenue par le cœur.
pub const APP_DENIED: i64 = -32025;

/// Requêtes du cerveau vers le cœur.
pub struct CoreApi {
    pub(crate) vault: Arc<dyn Vault>,
    system: Arc<dyn SystemControl>,
    biometric: Arc<dyn BiometricUnlock>,
    hardware: Arc<dyn HardwareProbe>,
    /// Status and event reads only: no request here can show the permission prompt.
    calendar: Arc<dyn CalendarReader>,
    pub(crate) approvals: Approvals,
    confirms: Confirms,
    /// Setting `tasks.voice_confirm`: off (also until the stored setting is read), every card
    /// is click-only.
    voice_confirm: std::sync::atomic::AtomicBool,
    /// Applications interdites, tenues par le cœur dans son propre fichier.
    denied_apps: RwLock<DeniedApps>,
    denied_apps_file: Option<PathBuf>,
    /// Fournisseurs personnalisés enregistrés par l'interface, tenus par le cœur.
    custom_providers: RwLock<CustomProviders>,
    custom_providers_file: Option<PathBuf>,
    /// Sérialise les modifications des fournisseurs personnalisés et de leurs clés : une clé ne
    /// peut pas être écrite pour un fournisseur retiré au même moment (clé orpheline).
    custom_lock: tokio::sync::Mutex<()>,
    /// Point d'accès DashScope choisi dans l'interface, lié à la clé DashScope.
    dashscope: RwLock<Dashscope>,
    dashscope_file: Option<PathBuf>,
    /// Sérialise les choix du point d'accès DashScope : fichier et mémoire restent d'accord.
    dashscope_lock: tokio::sync::Mutex<()>,
    /// Modules registered from the settings window, kept by the core.
    modules: RwLock<Modules>,
    modules_file: Option<PathBuf>,
    /// Serialises registry and module-secret changes: no secret is written for a module being
    /// removed at the same moment (orphan secret).
    pub(crate) modules_lock: tokio::sync::Mutex<()>,
    /// HTTPS client of the OAuth sign-ins (Task 16), and the pending sign-in of each module.
    pub(crate) oauth_http: Arc<dyn crate::oauth::OAuthHttp>,
    pub(crate) oauth_flows: Mutex<HashMap<String, tokio::task::AbortHandle>>,
    /// Dossier personnel, pour afficher les chemins en `~/…`.
    home: Option<PathBuf>,
    /// Relais des événements de l'agent vers l'interface.
    ui: Arc<OnceLock<UiSink>>,
    /// Voix d'Ifa : lit à voix haute les réponses `voice.reply` du cerveau.
    voice: OnceLock<VoiceSink>,
    /// Restarts the voice once the brain has the voice pack (`voice.models_ready`).
    models_ready: OnceLock<Box<dyn Fn() + Send + Sync>>,
    /// Builtin trigger actions the brain asks of the core (`voice.listen`, `ui.panel_open`…).
    actions: OnceLock<ActionSink>,
    /// The agent's running turn, tracked from its events ("Fa, stop" cancels it).
    turns: Mutex<Turns>,
    /// An automation's turn (`agent.background`): it may run screen sessions, nothing else of
    /// the owner's (cards, codes, grants, listening), and nothing of it reaches any window.
    background: Mutex<Option<String>>,
    /// Seconds since the owner's last input (`system.presence`); unset: unknown.
    idle: OnceLock<Arc<dyn ifa_platform::ActivityTracker>>,
    /// Quiet-moment probe (`system.quiet`) and the bundle ids that make a moment quiet.
    signals: Arc<dyn SystemSignals>,
    quiet_apps: RwLock<Vec<String>>,
    /// Whether a `voice.reply {listenAfter}` may open the microphone.
    listen: Mutex<ListenGate>,
    /// Screen sessions (`screen.*`).
    screen: Arc<ScreenApi>,
    /// Watched folders and the owner's folder grants (`events.watch`).
    folders: Arc<Folders>,
    /// Watched apps (`events.watch`) and Ifa's own last `system.open`.
    app_watch: Mutex<AppWatch>,
    /// Notification banner watch (`banners.watch`).
    banners: Arc<Banners>,
    /// Memory windows for `ui.show_memory` (absent: `unavailable`).
    memory_ui: OnceLock<Arc<dyn crate::graph_cmd::MemoryUi>>,
}

/// Turns remembered in start order: enough to recognise a late event from a recent turn.
const TRACKED_TURNS: usize = 32;
/// The owner has not typed or moved for this long: an automation may use the screen (the
/// brain's `UNATTENDED_READ_IDLE_MS`).
const UNATTENDED_IDLE_SECS: f64 = 60.0;

/// Tracks the agent's running turn. Turns are ordered by the first event seen for each (the
/// brain runs them one after another): an event from a turn older than the last-started one
/// is ignored, so a late event can never make an old turn look running.
#[derive(Default)]
struct Turns {
    /// Recently started turns, oldest first; the last one is the current turn.
    started: std::collections::VecDeque<String>,
    /// The current turn has not ended yet.
    running: bool,
}

impl Turns {
    /// Notes the event; returns (turn, first event of a new turn, turn ends).
    fn observe(&mut self, ev: &serde_json::Map<String, Value>) -> Option<(String, bool, bool)> {
        let turn = ev.get("turnId").and_then(Value::as_str)?;
        let kind = ev.get("kind").and_then(Value::as_str);
        let state = ev.get("state").and_then(Value::as_str);
        let ends = matches!(kind, Some("done" | "error")) || state == Some("done");
        let position = self.started.iter().position(|t| t == turn);
        match position {
            // A newer turn has started since: this one is over as far as we are concerned.
            Some(i) if i + 1 < self.started.len() => {}
            Some(_) => {
                if ends {
                    self.running = false;
                }
            }
            None => {
                if self.started.len() == TRACKED_TURNS {
                    self.started.pop_front();
                }
                self.started.push_back(turn.to_string());
                self.running = !ends;
            }
        }
        Some((turn.to_string(), position.is_none(), ends))
    }

    fn running(&self) -> Option<String> {
        self.running.then(|| self.started.back().cloned()).flatten()
    }

    /// The brain is no longer ready (restart, failure): no turn of it survives.
    fn reset(&mut self) {
        self.running = false;
    }
}

/// Événements relayés du cerveau vers l'interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiEvent {
    /// `agent.event` (après traitement des confirmations par le cœur).
    Agent,
    /// `models.local.progress` : téléchargement d'un modèle local.
    LocalModelProgress,
    /// `daily.event`: reminder alerts, panel changes, do-not-disturb, recap readiness.
    Daily,
    /// `memory.pressure`: storage is short (numbers only; the text comes from i18n).
    MemoryPressure,
    /// `memory.changed`: ids of changed memory items, for the memory windows only.
    MemoryChanged,
    /// Preview of a screen action confirmation (`confirm_preview`): for the bubble only.
    AgentPreview,
    /// Code asked to the owner (`fill_request`): for the bubble only.
    FillRequest,
    /// Standing send grant card (`grant_request`, `grant_closed`): for the bubble only.
    GrantRequest,
    /// Synthetic input started or stopped (`screen_input`): for the bubble only.
    ScreenInput,
    /// `orb.chip`: what Ifa did with a dropped file, for the orb only (plain text).
    OrbChip,
}

impl UiEvent {
    /// Nom de l'événement Tauri émis vers les fenêtres.
    pub fn event_name(self) -> &'static str {
        match self {
            UiEvent::Agent
            | UiEvent::AgentPreview
            | UiEvent::FillRequest
            | UiEvent::GrantRequest
            | UiEvent::ScreenInput => "agent-event",
            UiEvent::LocalModelProgress => "models-local-progress",
            UiEvent::Daily => "daily-event",
            UiEvent::MemoryPressure => "memory-pressure",
            UiEvent::MemoryChanged => "memory-changed",
            UiEvent::OrbChip => "orb-chip",
        }
    }

    /// The only windows that receive it, if not all of them. Webviews listen on their own
    /// window (`getCurrentWebviewWindow().listen`): a global listener would hear every target.
    pub fn windows(self) -> Option<&'static [&'static str]> {
        match self {
            // The orb gets `DAILY_BADGE_EVENT` instead, without the payload.
            UiEvent::Daily => Some(&[crate::window::PANEL_LABEL, crate::window::ALERTS_LABEL]),
            UiEvent::AgentPreview
            | UiEvent::FillRequest
            | UiEvent::GrantRequest
            | UiEvent::ScreenInput => Some(&[crate::agent::BUBBLE_LABEL]),
            UiEvent::MemoryChanged => Some(&crate::memory_cmd::MEMORY_WINDOWS),
            UiEvent::OrbChip => Some(&[crate::window::ORB_LABEL]),
            _ => None,
        }
    }
}

/// Sent to the orb, with no payload, on each daily event: it re-reads its badge count.
pub const DAILY_BADGE_EVENT: &str = "daily-badge";
/// Longest chip text under the orb (the brain's protocol bound).
const ORB_CHIP_MAX_CHARS: usize = 80;

/// Reçoit chaque événement destiné à l'interface, charge utile telle quelle.
pub type UiSink = Box<dyn Fn(UiEvent, Value) + Send + Sync>;

/// Reçoit chaque texte que le cerveau demande de lire à voix haute (`voice.reply`), and
/// whether the core allows listening after it (the quiet probe is still to run). Appelé
/// depuis la tâche de lecture du client : ne doit pas bloquer.
pub type VoiceSink = Box<dyn Fn(&str, bool) + Send + Sync>;

/// A builtin trigger action run by the core (a tap or hotkey bound to it, through the brain).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrainAction {
    /// `voice.listen`: listen as after « Ifa » alone.
    Listen,
    /// `voice.stop`: the « Fa, stop » path (speech cut, running turn cancelled, screen stopped).
    Stop,
    /// `ui.ask_open`: the text-input shortcut's handler.
    AskOpen,
    /// `ui.panel_open`: the daily panel.
    PanelOpen,
    /// `meeting.propose`: a calendar meeting starts; the band may propose to record (never starts).
    MeetingPropose,
}

/// Runs a [`BrainAction`]; called from the brain client's task: must not block.
pub type ActionSink = Box<dyn Fn(BrainAction) + Send + Sync>;

const RECORDING_APP_MAX: usize = 120;

fn probe_quiet(signals: &dyn SystemSignals, apps: &[String]) -> QuietSignals {
    let mut q = ifa_platform::quiet_verdict(&signals.quiet(), apps);
    // `recordingApp` is at most 120 characters in the protocol (bundle ids are ASCII).
    if let Some(app) = &mut q.recording_app {
        app.truncate(RECORDING_APP_MAX);
    }
    q
}

/// A `notify.quiet_apps` value: an array of bundle ids (`^[A-Za-z0-9.-]{1,255}$`, at most 64).
pub fn parse_quiet_apps(value: &Value) -> Option<Vec<String>> {
    let items = value.as_array()?;
    (items.len() <= 64).then_some(())?;
    items
        .iter()
        .map(|v| {
            v.as_str()
                .filter(|s| {
                    (1..=255).contains(&s.len())
                        && s.chars()
                            .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))
                })
                .map(String::from)
        })
        .collect()
}

fn default_quiet_apps() -> Vec<String> {
    DEFAULT_QUIET_APPS.iter().map(|s| s.to_string()).collect()
}

pub(crate) fn invalid_params() -> InboundError {
    InboundError {
        code: -32602,
        message: "Invalid params".into(),
        data: None,
    }
}

pub(crate) fn parse<T: DeserializeOwned>(params: Value) -> Result<T, InboundError> {
    serde_json::from_value(params).map_err(|_| invalid_params())
}

pub(crate) fn platform_error(e: PlatformError) -> InboundError {
    let code = match e {
        PlatformError::InvalidInput(_) => PLATFORM_INVALID,
        PlatformError::NotFound => PLATFORM_NOT_FOUND,
        PlatformError::Unsupported => PLATFORM_UNSUPPORTED,
        PlatformError::Timeout | PlatformError::Failed(_) => PLATFORM_FAILED,
    };
    InboundError {
        code,
        message: e.to_string(),
        data: None,
    }
}

/// Les appels au système bloquent le fil (commandes, invite Touch ID) : hors du runtime.
async fn blocking<T: Serialize + Send + 'static>(
    f: impl FnOnce() -> Result<T, PlatformError> + Send + 'static,
) -> Result<Value, InboundError> {
    let value = tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| InboundError::internal())?
        .map_err(platform_error)?;
    serde_json::to_value(value).map_err(|_| InboundError::internal())
}

fn ok() -> Value {
    json!({ "ok": true })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum VolumeParam {
    Get,
    Set,
    Up,
    Down,
    Mute,
    Unmute,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum MediaParam {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    PlayQuery,
}

impl CoreApi {
    /// Coffre fourni ; système, biométrie et matériel de la plateforme courante.
    #[cfg(not(test))]
    pub fn new(vault: Arc<dyn Vault>) -> Self {
        Self::with_platform(
            vault,
            Arc::from(ifa_platform::default_system()),
            Arc::from(ifa_platform::default_biometric()),
            Arc::from(ifa_platform::default_hardware()),
        )
    }

    /// En test, jamais le vrai système : aucun test ne peut lancer `open`, `osascript` ni
    /// afficher Touch ID par cette voie.
    #[cfg(test)]
    pub fn new(vault: Arc<dyn Vault>) -> Self {
        Self::with_platform(
            vault,
            Arc::new(ifa_platform::UnsupportedSystem),
            Arc::new(ifa_platform::UnsupportedBiometric),
            Arc::new(ifa_platform::BasicHardware),
        )
    }

    pub fn with_platform(
        vault: Arc<dyn Vault>,
        system: Arc<dyn SystemControl>,
        biometric: Arc<dyn BiometricUnlock>,
        hardware: Arc<dyn HardwareProbe>,
    ) -> Self {
        Self {
            banners: Arc::new(Banners::unsupported(&system)),
            vault,
            system,
            biometric,
            hardware,
            calendar: Arc::new(ifa_platform::UnsupportedCalendar),
            approvals: Approvals::new(),
            confirms: Confirms::default(),
            voice_confirm: std::sync::atomic::AtomicBool::new(false),
            denied_apps: RwLock::new(DeniedApps::NotLoaded),
            denied_apps_file: None,
            custom_providers: RwLock::new(CustomProviders::NotLoaded),
            custom_providers_file: None,
            custom_lock: tokio::sync::Mutex::new(()),
            dashscope: RwLock::new(Dashscope::NotLoaded),
            dashscope_file: None,
            dashscope_lock: tokio::sync::Mutex::new(()),
            modules: RwLock::new(Modules::NotLoaded),
            modules_file: None,
            modules_lock: tokio::sync::Mutex::new(()),
            oauth_http: Arc::new(crate::oauth::ReqwestHttp::default()),
            oauth_flows: Mutex::default(),
            home: std::env::var_os("HOME").map(PathBuf::from),
            ui: Arc::default(),
            voice: OnceLock::new(),
            models_ready: OnceLock::new(),
            actions: OnceLock::new(),
            turns: Mutex::new(Turns::default()),
            signals: Arc::new(ifa_platform::UnsupportedSignals),
            background: Mutex::new(None),
            idle: OnceLock::new(),
            quiet_apps: RwLock::new(default_quiet_apps()),
            listen: Mutex::new(ListenGate::default()),
            screen: Arc::new(ScreenApi::unsupported()),
            folders: Arc::new(Folders::unsupported()),
            app_watch: Mutex::new(AppWatch::default()),
            memory_ui: OnceLock::new(),
        }
    }

    /// Screen sessions of this core (by default: no machine control).
    /// Zone capture: backends and privacy rules for a capture now (`zone.rs`); `brain_apps`:
    /// the brain's sensitive apps, required.
    pub fn zone_setup(
        &self,
        brain_apps: Value,
    ) -> Result<(ifa_screen::ScreenBackends, ifa_screen::PrivacyRules), InboundError> {
        let apps = self
            .denied_apps
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        self.screen.zone_setup(&apps, brain_apps)
    }

    pub fn with_screen(mut self, mut screen: ScreenApi) -> Self {
        screen.vault = Some(self.vault.clone());
        let ui = self.ui.clone();
        let input_events = Box::new(move |ev| {
            if let Some(sink) = ui.get() {
                sink(UiEvent::ScreenInput, ev);
            }
        });
        if screen.shared.input_events.set(input_events).is_err() {
            log::warn!("screen input relay already set");
        }
        self.screen = Arc::new(screen);
        self
    }

    /// Banner watch (by default: none); matched banners go to the brain through `notify`.
    pub fn with_banners(mut self, watch: Arc<dyn BannerWatch>, notify: BrainNotifier) -> Self {
        self.banners = Arc::new(Banners::new(watch, resolver(&self.system)).with_notifier(notify));
        self
    }

    pub fn screen(&self) -> &Arc<ScreenApi> {
        &self.screen
    }

    /// Folder grants and watch of this core (by default: none).
    pub fn with_folders(mut self, folders: Folders) -> Self {
        self.folders = Arc::new(folders);
        self
    }

    pub fn folders(&self) -> &Arc<Folders> {
        &self.folders
    }

    /// Quiet-moment probe of the platform (default: unsupported, all false).
    pub fn with_signals(mut self, signals: Arc<dyn SystemSignals>) -> Self {
        self.signals = signals;
        self
    }

    /// Calendar reader of the platform (default: unsupported).
    pub fn with_calendar(mut self, calendar: Arc<dyn CalendarReader>) -> Self {
        self.calendar = calendar;
        self
    }

    /// Authorization status only; never prompts.
    pub fn calendar_status(&self) -> ifa_platform::CalendarAuth {
        self.calendar.status()
    }

    async fn calendar_events(&self, params: Value) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        struct P {
            from: i64,
            to: i64,
            limit: usize,
        }
        let P { from, to, limit } = parse(params)?;
        let cal = self.calendar.clone();
        let events =
            blocking(move || ifa_platform::read_events(cal.as_ref(), from, to, limit)).await?;
        Ok(json!({ "events": events }))
    }

    /// Cache of the `notify.quiet_apps` setting (see `parse_quiet_apps`); anything else → the defaults.
    pub fn set_quiet_apps(&self, value: &Value) {
        *self.quiet_apps.write().unwrap_or_else(|e| e.into_inner()) =
            parse_quiet_apps(value).unwrap_or_else(default_quiet_apps);
    }

    /// Quiet-moment signals now. Blocks briefly: never on the async runtime.
    pub fn quiet_now(&self) -> QuietSignals {
        probe_quiet(self.signals.as_ref(), &self.quiet_apps_now())
    }

    fn quiet_apps_now(&self) -> Vec<String> {
        self.quiet_apps
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    async fn quiet(&self) -> Result<QuietSignals, InboundError> {
        let (signals, apps) = (self.signals.clone(), self.quiet_apps_now());
        tokio::task::spawn_blocking(move || probe_quiet(signals.as_ref(), &apps))
            .await
            .map_err(|_| InboundError::internal())
    }

    /// Camera, recording app or another app's microphone: keep the microphone closed after a
    /// reply (blocking probe, run by the voice engine when the window would open).
    pub fn quiet_blocks_listening_now(&self) -> bool {
        system_events::quiet_blocks_listening(&self.quiet_now())
    }

    /// Locked or asleep, from the lock and sleep events, else read now; `None`: unknown.
    pub fn locked_now(&self) -> Option<bool> {
        let seen = self.listen_gate().locked();
        seen.or_else(|| self.signals.screen_locked())
    }

    /// The notification banner watch (notices and incoming calls).
    pub fn banners(&self) -> &Arc<Banners> {
        &self.banners
    }

    /// Lock, sleep, wake and unlock, for the listen gate.
    pub fn note_power(&self, event: PowerEvent) {
        self.listen_gate().power(event, Instant::now());
        // Synthetic input must never reach the login window: lock and sleep end the session.
        if matches!(event, PowerEvent::Lock | PowerEvent::Sleep) {
            self.screen.end_current();
        }
    }

    /// The owner asked something (verified voice command, push-to-talk or a typed request):
    /// the turn it starts may listen after its replies.
    pub fn note_owner_input(&self) {
        self.listen_gate().owner_input(Instant::now());
    }

    /// The brain's turn id for the owner's typed request.
    pub fn bind_owner_turn(&self, turn_id: &str) {
        self.listen_gate().bind_owner_turn(turn_id);
    }

    /// The owner's typed request failed: no turn inherits its windows.
    pub fn drop_owner_input(&self) {
        self.listen_gate().drop_unbound_owner_input();
    }

    /// Last check when a reply's window would open: quiet moment or do-not-disturb keeps the
    /// microphone closed (blocking probe, run on the voice engine thread).
    pub fn may_open_listen_window(&self) -> bool {
        !self.listen_gate().dnd_on(system_events::now_ms()) && !self.quiet_blocks_listening_now()
    }

    /// `system.app_activated` params when `bundle_id` is watched (Ifa's own when a screen
    /// session runs or Ifa just opened something).
    pub fn app_activated(&self, bundle_id: &str) -> Option<Value> {
        let in_session = self.screen.in_session();
        self.app_watch
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .activation(
                bundle_id,
                Instant::now(),
                system_events::now_ms(),
                in_session,
            )
    }

    pub fn note_session(&self) {
        self.listen_gate().session(Instant::now());
    }

    fn listen_gate(&self) -> std::sync::MutexGuard<'_, ListenGate> {
        self.listen.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `daily.event`: noted for the listen gate (alerts, do-not-disturb), relayed verbatim.
    fn on_daily_event(&self, ev: Value) {
        if !ev.is_object() {
            return;
        }
        match ev.get("kind").and_then(Value::as_str) {
            Some("alert") => self.listen_gate().alert(Instant::now()),
            Some("dnd") => self.listen_gate().dnd(&ev["dnd"]),
            _ => {}
        }
        self.forward(UiEvent::Daily, ev);
    }

    /// Dossier personnel utilisé pour l'affichage des chemins.
    pub fn with_home(mut self, home: Option<PathBuf>) -> Self {
        self.home = home;
        self
    }

    /// Branche le relais vers l'interface (une seule fois).
    pub fn set_ui_sink(&self, sink: UiSink) {
        if self.ui.set(sink).is_err() {
            log::warn!("relais de l'interface déjà branché");
        }
    }

    /// Id of the agent's running turn (`None`: none).
    pub fn running_turn(&self) -> Option<String> {
        self.turns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .running()
    }

    /// The brain is not ready (starting, restarting, failed): its running turn is forgotten.
    pub fn reset_turns(&self) {
        self.turns.lock().unwrap_or_else(|e| e.into_inner()).reset();
        *self.background.lock().unwrap_or_else(|e| e.into_inner()) = None;
        // No turn survives, so neither does its screen session.
        self.screen.end_current();
    }

    /// The turn a screen session may start for: the owner's running turn, else an automation's.
    fn screen_turn(&self) -> Option<String> {
        self.running_turn().or_else(|| {
            self.background
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        })
    }

    /// `agent.background {turnId, active}`: an automation's turn starts or ends; its end ends its
    /// screen session. Never relayed.
    fn on_background_turn(&self, params: &Value) {
        let (Some(turn), Some(active)) = (
            params.get("turnId").and_then(Value::as_str),
            params.get("active").and_then(Value::as_bool),
        ) else {
            return;
        };
        let mut background = self.background.lock().unwrap_or_else(|e| e.into_inner());
        if active {
            *background = Some(turn.to_string());
        } else if background.as_deref() == Some(turn) {
            *background = None;
            drop(background);
            self.screen.end_turn(turn);
        }
    }

    /// Where the owner's idle time comes from (no permission needed); set once.
    pub fn set_idle_source(&self, tracker: Arc<dyn ifa_platform::ActivityTracker>) {
        if self.idle.set(tracker).is_err() {
            log::warn!("idle source already set");
        }
    }

    /// The owner's idle seconds and whether the Mac is locked or asleep. Lock state unknown
    /// (no event since launch): read from the session now, and locked if that fails too.
    fn owner_presence(&self) -> Option<(f64, bool)> {
        let idle = self
            .idle
            .get()
            .and_then(|t| t.idle_seconds())
            .filter(|s| s.is_finite() && *s >= 0.0)?;
        Some((idle, self.mac_locked()))
    }

    /// Locked or asleep. Unknown (no event since launch): read from the session now, and
    /// locked if that fails too.
    fn mac_locked(&self) -> bool {
        let known = self.listen_gate().locked();
        match known {
            Some(locked) => locked,
            None => match self.signals.screen_locked() {
                Some(locked) => {
                    self.listen_gate().seed_locked(locked);
                    locked
                }
                None => true,
            },
        }
    }

    /// `system.presence`: the owner's idle time and whether the Mac is locked or asleep, for
    /// unattended screen reads. Unknown idle time: refused (the brain then does not read).
    fn presence(&self) -> Result<Value, InboundError> {
        let (idle, locked) = self
            .owner_presence()
            .ok_or_else(|| InboundError::new(PLATFORM_UNSUPPORTED, "idle time unknown"))?;
        Ok(json!({ "idleMs": (idle * 1000.0) as u64, "locked": locked }))
    }

    /// An automation's screen session may start: the owner is away from an unlocked Mac (the
    /// brain's `unattendedReadVerdict`, enforced here). Unknown: no.
    fn owner_away(&self) -> bool {
        self.owner_presence()
            .is_some_and(|(idle, locked)| !locked && idle >= UNATTENDED_IDLE_SECS)
    }

    /// Plugs the memory windows opened by `ui.show_memory` (once).
    pub fn set_memory_ui(&self, ui: Arc<dyn crate::graph_cmd::MemoryUi>) {
        if self.memory_ui.set(ui).is_err() {
            log::warn!("memory windows already plugged");
        }
    }

    /// Branche la voix (une seule fois).
    pub fn set_action_sink(&self, sink: ActionSink) {
        if self.actions.set(sink).is_err() {
            log::warn!("trigger actions already wired");
        }
    }

    pub fn set_voice_sink(&self, sink: VoiceSink) {
        if self.voice.set(sink).is_err() {
            log::warn!("voix déjà branchée");
        }
    }

    /// Called when the brain reports the voice pack complete (set once).
    pub fn set_models_ready_sink(&self, sink: Box<dyn Fn() + Send + Sync>) {
        if self.models_ready.set(sink).is_err() {
            log::warn!("models_ready sink already set");
        }
    }

    /// Fichier de la liste des applications interdites, chargé tout de suite. Avant cet appel,
    /// ou si le fichier est illisible ou invalide, aucune application n'est ouverte.
    pub fn with_denied_apps_file(mut self, path: PathBuf) -> Self {
        *self
            .denied_apps
            .get_mut()
            .unwrap_or_else(|e| e.into_inner()) = denied_apps::load(&path);
        self.denied_apps_file = Some(path);
        self
    }

    /// Fichier des fournisseurs personnalisés, chargé tout de suite. Avant cet appel, ou si le
    /// fichier est illisible ou invalide, aucune clé personnalisée n'est servie.
    pub fn with_custom_providers_file(mut self, path: PathBuf) -> Self {
        *self
            .custom_providers
            .get_mut()
            .unwrap_or_else(|e| e.into_inner()) = custom_providers::load(&path);
        self.custom_providers_file = Some(path);
        self
    }

    /// Fournisseurs personnalisés enregistrés, si la liste est chargée.
    pub fn custom_providers(&self) -> Option<Vec<CustomProvider>> {
        match &*self
            .custom_providers
            .read()
            .unwrap_or_else(|e| e.into_inner())
        {
            CustomProviders::Loaded(entries) => Some(entries.clone()),
            _ => None,
        }
    }

    /// Origine liée à un fournisseur personnalisé enregistré.
    fn custom_origin(&self, slug: &str) -> Option<String> {
        self.custom_providers()?
            .into_iter()
            .find(|e| e.slug == slug)
            .map(|e| e.origin)
    }

    /// Enregistre la liste choisie dans l'interface (jamais depuis le cerveau) et efface la clé
    /// des fournisseurs retirés ou dont l'origine change (la clé était liée à l'ancienne).
    /// Les clés sont effacées AVANT que la nouvelle liste ne soit adoptée : une ancienne clé
    /// n'est jamais servie avec une nouvelle origine ; un effacement qui échoue laisse la liste
    /// précédente en place. Rend la liste enregistrée et les entrées effacées.
    pub async fn save_custom_providers(
        &self,
        entries: Vec<CustomProvider>,
    ) -> Result<(Vec<CustomProvider>, Vec<String>), String> {
        let _guard = self.custom_lock.lock().await;
        let path = self
            .custom_providers_file
            .clone()
            .ok_or_else(|| "liste des fournisseurs personnalisés indisponible".to_string())?;
        let entries = custom_providers::validate(entries)?;
        let previous = self.custom_providers().unwrap_or_default();
        let removed: Vec<String> = previous
            .iter()
            .filter(|old| !entries.contains(old))
            .filter_map(|old| custom_provider_key_entry(&old.slug))
            .collect();
        let vault = self.vault.clone();
        let to_delete = removed.clone();
        tokio::task::spawn_blocking(move || {
            to_delete.iter().try_for_each(|entry| vault.delete(entry))
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| {
            log::error!("effacement d'une clé personnalisée impossible : {e}");
            format!("effacement de l'ancienne clé impossible : {e}")
        })?;
        let to_write = entries.clone();
        tokio::task::spawn_blocking(move || custom_providers::save(&path, &to_write))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("enregistrement impossible : {e}"))?;
        *self
            .custom_providers
            .write()
            .unwrap_or_else(|e| e.into_inner()) = CustomProviders::Loaded(entries.clone());
        Ok((entries, removed))
    }

    /// Enregistre la clé d'un fournisseur personnalisé enregistré ; rend le nom de l'entrée.
    pub async fn set_custom_provider_key(&self, slug: &str, key: &str) -> Result<String, String> {
        let _guard = self.custom_lock.lock().await;
        if self.custom_origin(slug).is_none() {
            return Err("fournisseur personnalisé inconnu".into());
        }
        let entry = custom_provider_key_entry(slug)
            .ok_or_else(|| "fournisseur personnalisé inconnu".to_string())?;
        let key = zeroize::Zeroizing::new(validate_provider_key(key)?);
        let vault = self.vault.clone();
        let name = entry.clone();
        tokio::task::spawn_blocking(move || vault.set(&name, key.as_bytes()))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        Ok(entry)
    }

    /// Supprime la clé d'un fournisseur personnalisé (absente = succès) ; rend le nom de l'entrée.
    pub async fn delete_custom_provider_key(&self, slug: &str) -> Result<String, String> {
        let _guard = self.custom_lock.lock().await;
        let entry = custom_provider_key_entry(slug)
            .ok_or_else(|| "fournisseur personnalisé inconnu".to_string())?;
        let vault = self.vault.clone();
        let name = entry.clone();
        tokio::task::spawn_blocking(move || vault.delete(&name))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        Ok(entry)
    }

    /// Présence de la clé de chaque fournisseur personnalisé enregistré, sans sa valeur.
    /// Bloquant (trousseau) : à appeler hors du runtime asynchrone.
    pub fn custom_provider_keys_status(&self) -> HashMap<String, bool> {
        self.custom_providers()
            .unwrap_or_default()
            .into_iter()
            .map(|e| {
                let present = custom_provider_key_entry(&e.slug)
                    .map(|entry| match self.vault.get(&entry) {
                        Ok(Some(mut bytes)) => {
                            bytes.zeroize();
                            true
                        }
                        _ => false,
                    })
                    .unwrap_or(false);
                (e.slug, present)
            })
            .collect()
    }

    /// Module registry file, loaded at once. Before this call, or if the file is unreadable or
    /// invalid, no module secret is served.
    pub fn with_modules_file(mut self, path: PathBuf) -> Self {
        *self.modules.get_mut().unwrap_or_else(|e| e.into_inner()) = modules_registry::load(&path);
        self.modules_file = Some(path);
        self
    }

    /// HTTPS client of the OAuth sign-ins (a fake authorization server in tests).
    pub fn with_oauth_http(mut self, http: Arc<dyn crate::oauth::OAuthHttp>) -> Self {
        self.oauth_http = http;
        self
    }

    pub(crate) fn module_entry(&self, slug: &str) -> Option<ModuleEntry> {
        match &*self.modules.read().unwrap_or_else(|e| e.into_inner()) {
            Modules::Loaded(reg) => reg.get(slug).cloned(),
            _ => None,
        }
    }

    /// `secrets.get` binding of `<slug>:<NAME>`: `Some(origin)` when the slug is registered
    /// and lists the name (`origin` is `None` for a local module), else `None`.
    fn module_secret_binding(&self, rest: &str) -> Option<Option<String>> {
        let (slug, name) = rest.split_once(':')?;
        // Both parts well-formed (neither may contain ':').
        ifa_vault::module_secret_entry(slug, name)?;
        let entry = self.module_entry(slug)?;
        entry
            .secrets
            .iter()
            .any(|n| n == name)
            .then_some(entry.origin)
    }

    /// Writes the registry (with `slug` set to `entry`, or removed when `None`), after
    /// deleting the vault entries in `delete`. A failed deletion keeps the previous registry.
    pub(crate) async fn modules_commit(
        &self,
        slug: &str,
        entry: Option<ModuleEntry>,
        delete: Vec<String>,
    ) -> Result<(), String> {
        let path = self
            .modules_file
            .clone()
            .ok_or_else(|| "module registry unavailable".to_string())?;
        let Modules::Loaded(mut reg) = self
            .modules
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return Err("module registry unavailable".into());
        };
        let vault = self.vault.clone();
        tokio::task::spawn_blocking(move || delete.iter().try_for_each(|e| vault.delete(e)))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| {
                log::error!("module secret deletion failed: {e}");
                format!("could not delete the module's secrets: {e}")
            })?;
        match entry {
            Some(entry) => reg.insert(slug.to_string(), entry),
            None => reg.remove(slug),
        };
        let to_write = reg.clone();
        tokio::task::spawn_blocking(move || modules_registry::save(&path, &to_write))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("could not save the module registry: {e}"))?;
        *self.modules.write().unwrap_or_else(|e| e.into_inner()) = Modules::Loaded(reg);
        Ok(())
    }

    /// Registers (or updates) a module from the settings window, never from the brain. Secrets
    /// of names no longer listed are deleted; a new origin deletes every secret and OAuth
    /// token of the module (they were bound to the old one). Returns the vault entries to
    /// signal to the brain (`secrets.changed`).
    pub async fn module_register(
        &self,
        slug: &str,
        secrets: Vec<String>,
        origin: Option<String>,
    ) -> Result<Vec<String>, String> {
        let _guard = self.modules_lock.lock().await;
        let mut entry = modules_registry::validate(slug, secrets, origin)?;
        let old = self.module_entry(slug);
        // The OAuth client stays while the origin does (its tokens are deleted with it).
        entry.oauth = old
            .as_ref()
            .filter(|o| o.origin == entry.origin)
            .and_then(|o| o.oauth.clone());
        let mut changed = modules_registry::vault_entries(slug, &entry);
        let delete: Vec<String> = match &old {
            Some(old) if old.origin != entry.origin => modules_registry::vault_entries(slug, old),
            Some(old) => old
                .secrets
                .iter()
                .filter(|n| !entry.secrets.contains(n))
                .filter_map(|n| ifa_vault::module_secret_entry(slug, n))
                .collect(),
            None => Vec::new(),
        };
        changed.extend(
            delete
                .iter()
                .filter(|e| !changed.contains(e))
                .cloned()
                .collect::<Vec<_>>(),
        );
        self.modules_commit(slug, Some(entry), delete).await?;
        Ok(changed)
    }

    /// Stores a secret typed in the settings window for a registered module and listed name;
    /// returns the vault entry name. The value is never echoed back.
    pub async fn module_secret_set(
        &self,
        slug: &str,
        name: &str,
        value: &str,
    ) -> Result<String, String> {
        let _guard = self.modules_lock.lock().await;
        let listed = self
            .module_entry(slug)
            .is_some_and(|e| e.secrets.iter().any(|n| n == name));
        let entry = ifa_vault::module_secret_entry(slug, name)
            .filter(|_| listed)
            .ok_or_else(|| "unknown module secret".to_string())?;
        let value = zeroize::Zeroizing::new(validate_module_secret(value)?);
        let vault = self.vault.clone();
        let target = entry.clone();
        tokio::task::spawn_blocking(move || vault.set(&target, value.as_bytes()))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        Ok(entry)
    }

    /// Presence of each listed secret of a registered module, never its value.
    /// Blocking (keychain): call it off the async runtime.
    pub fn module_secret_status(&self, slug: &str) -> Result<HashMap<String, bool>, String> {
        let entry = self
            .module_entry(slug)
            .ok_or_else(|| "unknown module".to_string())?;
        Ok(entry
            .secrets
            .into_iter()
            .map(|name| {
                let present =
                    ifa_vault::module_secret_entry(slug, &name).is_some_and(|e| {
                        match self.vault.get(&e) {
                            Ok(Some(mut bytes)) => {
                                bytes.zeroize();
                                true
                            }
                            _ => false,
                        }
                    });
                (name, present)
            })
            .collect())
    }

    /// Removes a module: deletes every secret and OAuth token of the slug, then its entry.
    /// Returns the deleted vault entries (an unknown slug: nothing to delete).
    pub async fn module_unregister(&self, slug: &str) -> Result<Vec<String>, String> {
        // A pending sign-in of the module ends now (it would store nothing anyway).
        if let Some(flow) = self
            .oauth_flows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(slug)
        {
            flow.abort();
        }
        let _guard = self.modules_lock.lock().await;
        let Some(old) = self.module_entry(slug) else {
            return Ok(Vec::new());
        };
        let delete = modules_registry::vault_entries(slug, &old);
        self.modules_commit(slug, None, delete.clone()).await?;
        Ok(delete)
    }

    /// A removed module (the brain already stopped it and deleted its folder and row): signed out
    /// at its server when it has an OAuth client (revocation is best effort), then unregistered,
    /// which deletes every secret and token of it. Returns the vault entries to announce.
    pub async fn module_remove(&self, slug: &str) -> Result<Vec<String>, String> {
        let mut entries = Vec::new();
        if self.module_entry(slug).is_some_and(|m| m.oauth.is_some()) {
            match self.oauth_sign_out(slug).await {
                Ok(e) => entries.extend(e),
                Err(e) => log::warn!("module {slug}: sign-out before removal failed: {e}"),
            }
        }
        entries.extend(self.module_unregister(slug).await?);
        entries.sort();
        entries.dedup();
        Ok(entries)
    }

    /// Fichier du point d'accès DashScope, chargé tout de suite. Illisible ou non officiel :
    /// la clé DashScope n'est plus servie.
    pub fn with_dashscope_file(mut self, path: PathBuf) -> Self {
        *self.dashscope.get_mut().unwrap_or_else(|e| e.into_inner()) =
            endpoints::load_dashscope(&path);
        self.dashscope_file = Some(path);
        self
    }

    /// Origine du point d'accès DashScope liée à la clé, si elle est connue.
    pub fn dashscope_origin(&self) -> Option<String> {
        self.dashscope
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .origin()
    }

    /// Choisit le point d'accès DashScope (interface seulement) parmi les points d'accès
    /// officiels ; rend l'origine enregistrée.
    pub async fn save_dashscope_endpoint(&self, url: String) -> Result<String, String> {
        let _guard = self.dashscope_lock.lock().await;
        let origin = endpoints::dashscope_origin(&url)?;
        let path = self
            .dashscope_file
            .clone()
            .ok_or_else(|| "point d'accès DashScope non réglable".to_string())?;
        let to_write = origin.clone();
        tokio::task::spawn_blocking(move || endpoints::save_json(&path, &to_write))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("enregistrement impossible : {e}"))?;
        *self.dashscope.write().unwrap_or_else(|e| e.into_inner()) =
            Dashscope::Loaded(origin.clone());
        Ok(origin)
    }

    #[cfg(test)]
    fn with_loaded_denylist(mut self, ids: Vec<String>) -> Self {
        *self.denied_apps.get_mut().unwrap() = DeniedApps::Loaded(ids);
        self
    }

    /// Liste actuelle, si elle est chargée.
    pub fn denied_apps(&self) -> Option<Vec<String>> {
        match &*self.denied_apps.read().unwrap_or_else(|e| e.into_inner()) {
            DeniedApps::Loaded(ids) => Some(ids.clone()),
            _ => None,
        }
    }

    /// Enregistre la liste choisie dans l'interface : chaque entrée est résolue en identifiant de
    /// bundle (nom d'application installée, ou identifiant bien formé) ; une seule entrée
    /// inconnue fait échouer l'enregistrement. Rend la liste enregistrée.
    pub async fn save_denied_apps(&self, entries: Vec<String>) -> Result<Vec<String>, String> {
        let path = self
            .denied_apps_file
            .clone()
            .ok_or_else(|| "liste des applications interdites indisponible".to_string())?;
        let mut ids: Vec<String> = Vec::new();
        for entry in entries {
            let entry = entry.trim().to_string();
            let id = match self.resolve_app(entry.clone()).await {
                Ok(app) => app.bundle_id,
                Err(_) if denied_apps::is_bundle_id(&entry) => entry.clone(),
                Err(_) => return Err(format!("application inconnue : {entry}")),
            }
            .to_lowercase();
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        let to_write = ids.clone();
        tokio::task::spawn_blocking(move || denied_apps::save(&path, &to_write))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("enregistrement impossible : {e}"))?;
        *self.denied_apps.write().unwrap_or_else(|e| e.into_inner()) =
            DeniedApps::Loaded(ids.clone());
        // The running screen session was built with the previous list.
        self.screen.rules_changed();
        self.banners.denied_changed(Some(ids.clone()));
        Ok(ids)
    }

    /// Refus si l'application est interdite, ou si la liste n'est pas chargée (fermé par défaut).
    fn check_app_allowed(&self, bundle_id: &str) -> Result<(), InboundError> {
        let denied = |message: &str| InboundError {
            code: APP_DENIED,
            message: message.into(),
            data: None,
        };
        match &*self.denied_apps.read().unwrap_or_else(|e| e.into_inner()) {
            DeniedApps::Loaded(ids) if ids.contains(&bundle_id.to_lowercase()) => {
                Err(denied("application interdite"))
            }
            DeniedApps::Loaded(_) => Ok(()),
            _ => Err(denied("liste des applications interdites indisponible")),
        }
    }

    /// Kind of `token` if it approves exactly `digest` (consumed).
    #[cfg(test)]
    pub(crate) fn consume_approval(
        &self,
        token: &str,
        digest: crate::approvals::ActionDigest,
    ) -> Option<Kind> {
        self.approvals
            .consume_kind(token, digest, Accept::AnyApproval)
    }

    #[cfg(test)]
    fn approvals_len(&self) -> usize {
        self.approvals.len()
    }

    fn forward(&self, kind: UiEvent, ev: Value) {
        if let Some(sink) = self.ui.get() {
            sink(kind, ev);
        }
    }

    /// Événement de l'agent venu du cerveau. Une demande de confirmation portant une action
    /// protégée est décrite par le cœur (son texte remplace celui du cerveau, l'action brute
    /// n'est pas relayée) et enregistrée pour le clic ; doublon ou action indescriptible :
    /// rien n'est relayé (la demande expire côté cerveau, donc refusée).
    fn on_agent_event(&self, ev: Value) {
        let Value::Object(mut ev) = ev else {
            return;
        };
        let seen = self
            .turns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .observe(&ev);
        if let Some((turn, new, ends)) = seen {
            self.listen_gate()
                .turn_event(&turn, new, ends, Instant::now());
            // The owner comes first: an automation's screen session ends when an owner turn starts.
            if new {
                let background = self
                    .background
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(background) = background.filter(|b| *b != turn) {
                    self.screen.end_turn(&background);
                }
            }
        }
        // A turn that ends ends its screen session.
        let kind = ev.get("kind").and_then(Value::as_str);
        match kind {
            Some("done") => log::info!(
                "agent: turn done ({} chars)",
                ev.get("text")
                    .and_then(Value::as_str)
                    .map_or(0, |t| t.chars().count())
            ),
            Some("error") => log::info!(
                "agent: turn error {}",
                ev.get("code").and_then(Value::as_str).unwrap_or("?")
            ),
            _ => {}
        }
        if matches!(kind, Some("done" | "error"))
            || ev.get("state").and_then(Value::as_str) == Some("done")
        {
            if let Some(turn) = ev.get("turnId").and_then(Value::as_str) {
                self.screen.end_turn(turn);
            }
        }
        // The preview of a screen action is the core's alone.
        ev.remove("preview");
        let mut preview = None;
        // A brain-written card and the card of an address to open are shown whole.
        let mut summary_max = protected::TEXT_MAX_CHARS;
        // Place, recipients and typed texts of a send card: the core's alone, in their own fields.
        ev.remove("place");
        ev.remove("typed");
        ev.remove("recipients");
        ev.remove("subject");
        // The brain may only raise click-only (never lower it); stored with the approval.
        let brain_click_only = ev.remove("clickOnly") == Some(Value::Bool(true));
        // Whether a spoken answer may close the card: the core's alone.
        ev.remove("voice");
        let mut send = None;
        let mut act_risk = None;
        match ev.get("kind").and_then(Value::as_str) {
            // Core-only events: never relayed from the brain.
            Some(
                "confirm_preview" | "fill_request" | "fill_closed" | "screen_input"
                | "grant_request" | "grant_closed",
            ) => return,
            Some("confirm") => {
                let Some(request_id) = ev
                    .get("requestId")
                    .and_then(Value::as_str)
                    .map(String::from)
                else {
                    return;
                };
                let digest = match ev.remove("action") {
                    None => {
                        summary_max = protected::CARD_TEXT_MAX_CHARS;
                        None
                    }
                    Some(action) => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct Action {
                            tool: String,
                            params: Value,
                        }
                        // Lecture des métadonnées d'un élément local : brève, faite sur place
                        // pour garder l'ordre des événements. A screen action is described
                        // from the current snapshot, unless an action holds the session.
                        let described = parse::<Action>(action).and_then(|a| {
                            if a.tool == "screen.open_url" {
                                summary_max = protected::CARD_TEXT_MAX_CHARS;
                                // The core's risk, not the brain's: the page may receive data.
                                ev.insert("risk".into(), json!("external"));
                                self.screen.describe_open_url(a.params)
                            } else if a.tool == "screen.act" {
                                let d = self.screen.describe_act(a.params, false)?;
                                preview = d.preview;
                                send = d.send;
                                act_risk = Some(d.risk);
                                // The core's risk, not the brain's.
                                ev.insert("risk".into(), json!(confirm_risk(d.risk)));
                                Ok(d.described)
                            } else {
                                // Trash and move (the only protected actions): local, undoable.
                                ev.insert("risk".into(), json!("local_write"));
                                protected::describe(
                                    self.system.as_ref(),
                                    self.home.as_deref(),
                                    &a.tool,
                                    a.params,
                                )
                            }
                        });
                        match described {
                            Ok(d) => {
                                ev.insert("summary".into(), Value::String(d.text));
                                Some(d.digest)
                            }
                            Err(e) => {
                                log::warn!(
                                    "confirmation ignorée : action indescriptible ({})",
                                    e.message
                                );
                                return;
                            }
                        }
                    }
                };
                // Tout texte affiché (résumé du cerveau ou du cœur, nom de l'outil) : sans
                // caractère invisible ni de contrôle bidirectionnel, et de longueur bornée.
                for (key, max) in [
                    ("summary", summary_max),
                    ("tool", protected::TEXT_MAX_CHARS),
                ] {
                    let text = ev.get(key).and_then(Value::as_str).unwrap_or_default();
                    let clean = protected::display_text(text, max);
                    ev.insert(key.into(), Value::String(clean));
                }
                let click_only = brain_click_only
                    || send
                        .as_ref()
                        .is_some_and(|c: &crate::screen_api::SendCard| !c.complete);
                // A spoken « oui » only for a whole send card (send, post, submit, Enter in a
                // field) whose risk is not financial: Touch ID stays required there.
                let voice_ok = !click_only
                    && send.is_some()
                    && act_risk == Some(ifa_screen::ActionRisk::Consequential)
                    && self.voice_confirm_enabled();
                ev.insert("voice".into(), json!(voice_ok));
                if let Some(Value::Object(fields)) = send.map(|c| c.fields) {
                    ev.extend(fields);
                }
                if !self.confirms.register(
                    &request_id,
                    digest,
                    click_only,
                    voice_ok,
                    Instant::now(),
                ) {
                    log::warn!("confirmation ignorée : identifiant déjà en attente");
                    return;
                }
                let cap = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| (d + CONFIRM_WINDOW).as_millis() as u64)
                    .unwrap_or(0);
                let expires = ev
                    .get("expiresAt")
                    .and_then(Value::as_u64)
                    .map_or(cap, |e| e.min(cap));
                ev.insert("expiresAt".into(), json!(expires));
            }
            Some("confirm_closed") => {
                if let Some(id) = ev.get("requestId").and_then(Value::as_str) {
                    self.confirms.close(id);
                }
            }
            // Brain text shown in the bubble: no invisible or bidi control, bounded.
            Some("screen") => {
                // A suspicious-content pause: no standing send grant applies to that session.
                if ev.get("state").and_then(Value::as_str) == Some("paused") {
                    if let Some(turn) = ev.get("turnId").and_then(Value::as_str) {
                        self.screen.mark_paused(turn);
                    }
                }
                if let Some(summary) = ev.get("summary").and_then(Value::as_str) {
                    let clean = protected::display_text(summary, protected::TEXT_MAX_CHARS);
                    ev.insert("summary".into(), Value::String(clean));
                }
            }
            _ => {}
        }
        let ids = (ev.get("turnId").cloned(), ev.get("requestId").cloned());
        self.forward(UiEvent::Agent, Value::Object(ev));
        // The preview follows the card, rendered off the reader task, to the bubble only.
        if let (Some(src), (Some(turn), Some(request))) = (preview, ids) {
            let ui = self.ui.clone();
            self.screen.spawn_preview(src, move |preview| {
                if let Some(sink) = ui.get() {
                    sink(
                        UiEvent::AgentPreview,
                        json!({ "kind": "confirm_preview", "turnId": turn, "requestId": request, "preview": preview }),
                    );
                }
            });
        }
    }

    /// A confirm card is shown (the alert cards are held meanwhile).
    pub fn confirm_pending(&self) -> bool {
        self.confirms.any_pending(Instant::now())
    }

    /// Clic de l'utilisateur sur une demande relayée : rend les paramètres d'`agent.confirm`
    /// pour le cerveau. Seul le cœur émet le jeton, et seulement pour l'action qu'il a décrite.
    pub fn answer_confirm(&self, request_id: &str, approved: bool) -> Result<Value, String> {
        self.answer_confirm_at(request_id, approved, Instant::now())
    }

    /// Pending confirmations (for the voice approval and tests).
    pub fn confirms(&self) -> &Confirms {
        &self.confirms
    }

    pub fn answer_confirm_at(
        &self,
        request_id: &str,
        approved: bool,
        now: Instant,
    ) -> Result<Value, String> {
        self.answer_confirm_as(request_id, approved, now, Kind::Click)
    }

    /// Setting `tasks.voice_confirm`, set by the interface.
    pub fn set_voice_confirm(&self, on: bool) {
        self.voice_confirm
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn voice_confirm_enabled(&self) -> bool {
        self.voice_confirm
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Like a click, for the owner's verified spoken answer (`crate::voice_confirm::route`
    /// checks the card first): token `Kind::Voice`, `via: 'voice'` for the brain.
    pub(crate) fn answer_confirm_voice(
        &self,
        request_id: &str,
        approved: bool,
        now: Instant,
    ) -> Result<Value, String> {
        let mut answer = self.answer_confirm_as(request_id, approved, now, Kind::Voice)?;
        answer["via"] = json!("voice");
        Ok(answer)
    }

    fn answer_confirm_as(
        &self,
        request_id: &str,
        approved: bool,
        now: Instant,
        kind: Kind,
    ) -> Result<Value, String> {
        // Voice approvals off: the card is the click's alone.
        if kind == Kind::Voice && !self.voice_confirm_enabled() {
            return Err("confirmation par clic seulement".into());
        }
        // Synthetic events could reach the bubble: only a refusal goes through meanwhile
        // (the card stays).
        if approved && !self.screen.input_quiet(now) {
            return Err(crate::screen_api::SYNTHETIC_INPUT_ERROR.into());
        }
        let digest = self
            .confirms
            .take_as(request_id, approved, kind == Kind::Voice, now)
            .map_err(|e| match e {
                protected::AnswerError::Unknown => "demande inconnue".to_string(),
                protected::AnswerError::Expired => "demande expirée".to_string(),
                // Texte reconnu par la bulle (`CONFIRM_TOO_FAST_ERROR`) : la carte reste.
                protected::AnswerError::TooFast => "réponse trop rapide".to_string(),
                protected::AnswerError::NotVoice => "confirmation par clic seulement".to_string(),
            })?;
        let mut answer = json!({ "requestId": request_id, "approved": approved });
        if let (true, Some(digest)) = (approved, digest) {
            answer["approval"] = json!(self.approvals.issue(digest, kind, APPROVAL_TTL));
        }
        Ok(answer)
    }

    /// Consomme le jeton ; rend sa sorte. Erreur s'il manque ou ne couvre pas exactement
    /// `digest`.
    fn require_approval(
        &self,
        approval: Option<String>,
        digest: crate::approvals::ActionDigest,
    ) -> Result<Kind, InboundError> {
        match approval.and_then(|t| self.approvals.consume_kind(&t, digest, Accept::AnyApproval)) {
            Some(kind) => Ok(kind),
            None => Err(InboundError {
                code: APPROVAL_REQUIRED,
                message: "approbation requise".into(),
                data: None,
            }),
        }
    }

    async fn resolve_app(&self, name: String) -> Result<ifa_platform::AppRef, InboundError> {
        let sys = self.system.clone();
        tokio::task::spawn_blocking(move || sys.resolve_app(&name))
            .await
            .map_err(|_| InboundError::internal())?
            .map_err(platform_error)
    }

    async fn system_call(&self, method: &str, params: Value) -> Result<Value, InboundError> {
        let sys = self.system.clone();
        match method {
            "system.open" => {
                #[derive(Deserialize)]
                struct P {
                    target: OpenTarget,
                }
                let P { target } = parse(params)?;
                // Before the launch: the app may come to the front before the call returns.
                self.app_watch
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .note_open(Instant::now());
                let was_revealed = |o: OpenOutcome| o == OpenOutcome::Revealed;
                // An automation's granted session opens only the apps its grant names.
                let outside_grant = || InboundError {
                    code: crate::screen_api::SCREEN_PRIVACY,
                    message: "application hors de l'envoi automatique".into(),
                    data: Some(json!({ "reason": "outside_grant_app" })),
                };
                let revealed = match target {
                    // Le cœur revérifie l'application résolue contre sa propre liste d'interdits,
                    // puis lance ce bundle-là : le nom n'est pas résolu une seconde fois.
                    OpenTarget::App { name } => {
                        // Liste non chargée : refus avant même de chercher l'application.
                        self.check_app_allowed("")?;
                        let app = self.resolve_app(name).await?;
                        self.check_app_allowed(&app.bundle_id)?;
                        if self.screen.open_outside_grant(Some(&app.bundle_id)) {
                            return Err(outside_grant());
                        }
                        blocking(move || sys.launch_app(&app).map(was_revealed)).await?
                    }
                    // L'application validée qui ouvrirait le fichier est elle aussi soumise à la
                    // liste ; liste indisponible : montré seulement.
                    OpenTarget::Path { path } => {
                        if self.screen.open_outside_grant(None) {
                            return Err(outside_grant());
                        }
                        let denied = self.denied_apps();
                        blocking(move || {
                            match denied {
                                Some(denied) => sys.open_path(&path, &denied),
                                None => sys.open(&OpenTarget::Reveal { path }),
                            }
                            .map(was_revealed)
                        })
                        .await?
                    }
                    target @ OpenTarget::Reveal { .. } => {
                        if self.screen.open_outside_grant(None) {
                            return Err(outside_grant());
                        }
                        blocking(move || sys.open(&target).map(was_revealed)).await?
                    }
                };
                Ok(json!({ "ok": true, "revealed": revealed }))
            }
            "system.search" => {
                #[derive(Deserialize)]
                struct P {
                    query: String,
                    kind: SearchKind,
                    limit: usize,
                }
                let P { query, kind, limit } = parse(params)?;
                let q = SearchQuery { query, kind, limit };
                let items = blocking(move || sys.search(&q)).await?;
                Ok(json!({ "items": items }))
            }
            "system.volume" => {
                #[derive(Deserialize)]
                struct P {
                    action: VolumeParam,
                    level: Option<u8>,
                }
                let P { action, level } = parse(params)?;
                let action = match action {
                    VolumeParam::Get => VolumeAction::Get,
                    VolumeParam::Set => VolumeAction::Set(level.ok_or_else(|| {
                        platform_error(PlatformError::InvalidInput("niveau manquant".into()))
                    })?),
                    VolumeParam::Up => VolumeAction::Up,
                    VolumeParam::Down => VolumeAction::Down,
                    VolumeParam::Mute => VolumeAction::Mute,
                    VolumeParam::Unmute => VolumeAction::Unmute,
                };
                blocking(move || sys.volume(action)).await
            }
            "system.media" => {
                #[derive(Deserialize)]
                struct P {
                    player: Player,
                    action: MediaParam,
                    query: Option<String>,
                }
                let P {
                    player,
                    action,
                    query,
                } = parse(params)?;
                let action = match action {
                    MediaParam::Play => MediaAction::Play,
                    MediaParam::Pause => MediaAction::Pause,
                    MediaParam::Toggle => MediaAction::Toggle,
                    MediaParam::Next => MediaAction::Next,
                    MediaParam::Previous => MediaAction::Previous,
                    MediaParam::PlayQuery => MediaAction::PlayQuery(query.ok_or_else(|| {
                        platform_error(PlatformError::InvalidInput("recherche manquante".into()))
                    })?),
                };
                blocking(move || sys.media(player, action)).await?;
                Ok(ok())
            }
            "system.trash" => {
                #[derive(Deserialize)]
                struct P {
                    path: PathBuf,
                    approval: Option<String>,
                }
                let P { path, approval } = parse(params)?;
                // Empreinte calculée sur l'élément canonique et son identité ; jeton consommé
                // avant tout appel au système, même si la corbeille échoue ensuite.
                let item = {
                    let sys = sys.clone();
                    tokio::task::spawn_blocking(move || sys.item_ref(&path))
                        .await
                        .map_err(|_| InboundError::internal())?
                        .map_err(platform_error)?
                };
                self.require_approval(approval, protected::trash_digest(&item)?)?;
                let (trashed, back) = tokio::task::spawn_blocking(move || {
                    let trashed = sys.trash(&item.path)?;
                    Ok::<_, PlatformError>((
                        trashed.clone(),
                        sys.item_ref(&trashed).ok().map(|r| (r, item.path)),
                    ))
                })
                .await
                .map_err(|_| InboundError::internal())?
                .map_err(platform_error)?;
                let mut result = json!({ "trashedPath": trashed });
                // Jeton du déplacement inverse, pour l'annulation (clic déjà donné).
                if let Some((from, original)) = back {
                    if let Ok(digest) = protected::move_digest(&from, &original) {
                        result["undoToken"] =
                            json!(self.approvals.issue(digest, Kind::Undo, UNDO_TTL));
                    }
                }
                Ok(result)
            }
            "system.move" => {
                #[derive(Deserialize)]
                struct P {
                    from: PathBuf,
                    to: PathBuf,
                    approval: Option<String>,
                }
                let P { from, to, approval } = parse(params)?;
                let (item, dest) = {
                    let sys = sys.clone();
                    let (from, to) = (from.clone(), to.clone());
                    tokio::task::spawn_blocking(move || {
                        Ok::<_, PlatformError>((sys.item_ref(&from)?, sys.dest_ref(&to)?))
                    })
                    .await
                    .map_err(|_| InboundError::internal())?
                    .map_err(platform_error)?
                };
                let kind =
                    self.require_approval(approval, protected::move_digest(&item, &dest)?)?;
                match kind {
                    // Seul le jeton d'annulation d'une mise à la corbeille permet de sortir un
                    // élément de la corbeille.
                    Kind::Undo => {
                        let dest = to.clone();
                        blocking(move || sys.restore_from_trash(&from, &to)).await?;
                        self.folders.note_own(&dest);
                        Ok(ok())
                    }
                    // Annulation d'un déplacement : déplacement ordinaire, sans nouveau jeton.
                    Kind::UndoMove => {
                        let dest = to.clone();
                        blocking(move || sys.move_item(&from, &to)).await?;
                        self.folders.note_own(&dest);
                        Ok(ok())
                    }
                    // Voice and grant tokens only cover send cards: never a move.
                    Kind::Voice | Kind::Grant => {
                        Err(InboundError::new(APPROVAL_REQUIRED, "approbation requise"))
                    }
                    Kind::Click | Kind::Biometric => {
                        let identity = (item.dev, item.ino);
                        let folders = self.folders.clone();
                        // Emplacement final, calculé avant le déplacement comme `move_item` le
                        // fait : dans un dossier existant, l'élément garde son nom.
                        let landed = tokio::task::spawn_blocking(move || {
                            // Resolved again at move time: a link swapped in since the card
                            // cannot lead into one of Legba's denied folders.
                            let now = sys.dest_ref(&to)?;
                            if now != dest || folders.denies(&now) || folders.denies(&item.path) {
                                return Err(PlatformError::InvalidInput("dossier interdit".into()));
                            }
                            let landed = match (dest.is_dir(), item.path.file_name()) {
                                (true, Some(name)) => dest.join(name),
                                _ => dest,
                            };
                            sys.move_item(&from, &to)?;
                            Ok::<_, PlatformError>((sys.item_ref(&landed).ok(), item.path, landed))
                        })
                        .await
                        .map_err(|_| InboundError::internal())?
                        .map_err(platform_error)?;
                        let (moved, original, landed) = landed;
                        self.folders.note_own(&landed);
                        let mut result = ok();
                        // Jeton du déplacement inverse, lié à l'élément déplacé (identité
                        // comprise) et à son emplacement d'origine, pour l'annulation ; émis
                        // seulement si l'élément arrivé est bien celui qui a été déplacé.
                        if let Some(moved) = moved {
                            result["movedPath"] = json!(landed);
                            if (moved.dev, moved.ino) == identity {
                                if let Ok(digest) = protected::move_digest(&moved, &original) {
                                    result["undoToken"] = json!(self.approvals.issue(
                                        digest,
                                        Kind::UndoMove,
                                        UNDO_TTL
                                    ));
                                }
                            }
                        }
                        Ok(result)
                    }
                }
            }
            _ => Err(InboundError::method_not_found()),
        }
    }

    /// Le cœur rédige l'invite à partir de l'action structurée et, si l'utilisateur accepte,
    /// rend un jeton lié à elle. Jamais de texte libre venu du cerveau.
    async fn auth_biometric(&self, params: Value) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Action {
            tool: String,
            params: Value,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct P {
            action: Action,
        }
        let P {
            action: Action { tool, params },
        } = parse(params)?;
        let sys = self.system.clone();
        let home = self.home.clone();
        let screen = self.screen.clone();
        let described = tokio::task::spawn_blocking(move || {
            if tool == "screen.act" {
                screen.describe_act(params, true).map(|d| d.described)
            } else if tool == "screen.fill_credential" {
                screen.describe_credential(params)
            } else {
                protected::describe(sys.as_ref(), home.as_deref(), &tool, params)
            }
        })
        .await
        .map_err(|_| InboundError::internal())??;
        let biometric = self.biometric.clone();
        let reason = described.text;
        let ok = blocking(move || biometric.authenticate(&reason))
            .await?
            .as_bool()
            .unwrap_or(false);
        if ok {
            let token = self
                .approvals
                .issue(described.digest, Kind::Biometric, APPROVAL_TTL);
            Ok(json!({ "ok": true, "token": token }))
        } else {
            Ok(json!({ "ok": false }))
        }
    }

    async fn hardware_probe(&self) -> Result<Value, InboundError> {
        let hardware = self.hardware.clone();
        blocking(move || Ok(hardware.probe())).await
    }

    async fn secrets_get(&self, params: Value) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        struct Params {
            name: String,
        }
        let Params { name } = parse(params)?;
        // A module's OAuth access token, refreshed by the core; its other OAuth entries
        // (refresh token, client secret) are never served.
        if let Some(slug) = name
            .strip_prefix("module-oauth:")
            .and_then(|r| r.strip_suffix(":access"))
        {
            let Some((value, origin)) = self
                .oauth_access(slug)
                .await
                .map_err(|_| InboundError::internal())?
            else {
                return Err(InboundError::new(SECRET_NOT_ALLOWED, "secret non autorisé"));
            };
            return Ok(json!({ "value": value.as_deref().map(String::as_str), "origin": origin }));
        }
        // `Some(origin)`: served, bound to `origin` if any (the brain refuses to send it
        // elsewhere). A custom or DashScope key with no known origin is not served; a module
        // secret only for a registered slug that lists the name.
        let served: Option<Option<String>> =
            if let Some(slug) = name.strip_prefix("provider-key:custom:") {
                self.custom_origin(slug).map(Some)
            } else if provider_key_entry("dashscope").as_deref() == Some(name.as_str()) {
                self.dashscope_origin().map(Some)
            } else if let Some(rest) = name.strip_prefix("module-secret:") {
                self.module_secret_binding(rest)
            } else {
                is_provider_entry(&name).then_some(None)
            };
        let Some(origin) = served else {
            return Err(InboundError {
                code: SECRET_NOT_ALLOWED,
                message: "secret non autorisé".into(),
                data: None,
            });
        };
        // Le trousseau système bloque le fil : hors du runtime asynchrone.
        let vault = self.vault.clone();
        let stored = tokio::task::spawn_blocking(move || vault.get(&name))
            .await
            .map_err(|_| InboundError::internal())?
            .map_err(|e| {
                log::error!("lecture d'un secret impossible : {e}");
                InboundError::internal()
            })?;
        let value = match stored {
            // Les octets passent dans la chaîne sans copie ; en cas d'échec ils sont effacés.
            Some(mut bytes) => match String::from_utf8(std::mem::take(&mut bytes)) {
                Ok(text) => Value::String(text),
                Err(e) => {
                    e.into_bytes().zeroize();
                    return Err(InboundError::internal());
                }
            },
            None => Value::Null,
        };
        Ok(match origin {
            Some(origin) => json!({ "value": value, "origin": origin }),
            None => json!({ "value": value }),
        })
    }
}

/// Risk shown on a screen action's confirmation card, from the core's classification.
fn confirm_risk(r: ifa_screen::ActionRisk) -> &'static str {
    match r {
        ifa_screen::ActionRisk::Navigate => "read",
        ifa_screen::ActionRisk::Input => "local_write",
        ifa_screen::ActionRisk::Consequential => "external",
        ifa_screen::ActionRisk::Financial => "irreversible",
    }
}

/// Seuls les noms d'entrée rendus par `provider_key_entry` sont servis.
fn is_provider_entry(name: &str) -> bool {
    PROVIDERS
        .iter()
        .any(|p| provider_key_entry(p).as_deref() == Some(name))
}

#[async_trait]
impl InboundHandler for CoreApi {
    async fn request(&self, method: &str, params: Value) -> Result<Value, InboundError> {
        match method {
            "secrets.get" => self.secrets_get(params).await,
            "auth.biometric" => self.auth_biometric(params).await,
            "hardware.probe" => self.hardware_probe().await,
            "oauth.status" => {
                #[derive(Deserialize)]
                struct P {
                    slug: String,
                }
                let P { slug } = parse(params)?;
                let status = self
                    .oauth_status(&slug)
                    .await
                    .map_err(|_| invalid_params())?;
                serde_json::to_value(status).map_err(|_| InboundError::internal())
            }
            "system.presence" => self.presence(),
            "system.quiet" => {
                serde_json::to_value(self.quiet().await?).map_err(|_| InboundError::internal())
            }
            "calendar.status" => Ok(json!({ "status": self.calendar_status() })),
            "calendar.events" => self.calendar_events(params).await,
            "events.watch" => {
                #[derive(Deserialize)]
                struct P {
                    apps: Vec<String>,
                    folders: Vec<String>,
                }
                let P { apps, folders } = parse(params)?;
                self.app_watch
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .set_apps(&apps);
                let me = self.folders.clone();
                blocking(move || Ok(me.watch(&folders))).await
            }
            // The owner's picks macOS let Ifa read: where a dropped file may be filed.
            "folders.granted" => {
                let folders: Vec<String> = self
                    .folders
                    .grants()
                    .into_iter()
                    .filter(|g| g.granted)
                    .filter_map(|g| g.path.to_str().map(String::from))
                    .collect();
                Ok(json!({ "folders": folders }))
            }
            "apps.resolve" => {
                #[derive(Deserialize)]
                struct P {
                    name: String,
                }
                let P { name } = parse(params)?;
                let app = self.resolve_app(name).await?;
                serde_json::to_value(app).map_err(|_| InboundError::internal())
            }
            "voice.listen" | "voice.stop" | "ui.ask_open" | "ui.panel_open" => {
                let action = match method {
                    "voice.listen" => BrainAction::Listen,
                    "voice.stop" => BrainAction::Stop,
                    "ui.ask_open" => BrainAction::AskOpen,
                    _ => BrainAction::PanelOpen,
                };
                match self.actions.get() {
                    Some(run) => run(action),
                    None => log::debug!("{method} with no action wired"),
                }
                Ok(json!({ "ok": true }))
            }
            m if m.starts_with("system.") => self.system_call(m, params).await,
            "banners.watch" => self.banners.watch(params, self.denied_apps()),
            "grants.create" => {
                let denied = self
                    .denied_apps
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                self.screen
                    .grant_create(
                        params,
                        self.system.clone(),
                        self.biometric.clone(),
                        denied,
                        self.running_turn(),
                        |ev| self.forward(UiEvent::GrantRequest, ev),
                    )
                    .await
            }
            "grants.standing" => self.screen.grant_standing(params, &self.approvals).await,
            m @ ("grants.revoke" | "grants.sync" | "grants.list") => {
                self.screen.grants_request(m, params).await
            }
            // Opens only (Touch ID in the core when the lock is on): the brain learns nothing more.
            "ui.show_memory" => {
                let req = crate::graph_cmd::parse_show(params).map_err(|_| invalid_params())?;
                Ok(match self.memory_ui.get() {
                    Some(ui) => ui.show(req).await,
                    None => json!({ "opened": false, "reason": "unavailable" }),
                })
            }
            "screen.fill_from_user" => {
                self.screen
                    .fill_from_user(params, self.running_turn(), |ev| {
                        self.forward(UiEvent::FillRequest, ev)
                    })
                    .await
            }
            m if m.starts_with("screen.") || m == "credentials.list" => {
                // No session at all while the Mac is locked or asleep (or that is unknown): a
                // deferred read would act for no one.
                if m == "screen.session.start" && self.mac_locked() {
                    log::info!("screen session refused: Mac locked or asleep");
                    return Err(InboundError {
                        code: crate::screen_api::SCREEN_PRIVACY,
                        message: "Mac verrouillé ou en veille".into(),
                        data: Some(json!({ "reason": "locked" })),
                    });
                }
                // A standing grant is an automation's only: never in the owner's turn.
                if m == "screen.session.start"
                    && self.running_turn().is_some()
                    && params.get("automation").is_some()
                {
                    return Err(invalid_params());
                }
                // An automation's session never starts while the owner is at the Mac.
                if m == "screen.session.start"
                    && self.running_turn().is_none()
                    && self.screen_turn().is_some()
                    && !self.owner_away()
                {
                    log::info!("automation screen session refused: owner present or Mac locked");
                    return Err(InboundError {
                        code: crate::screen_api::SCREEN_PRIVACY,
                        message: "propriétaire présent ou Mac verrouillé".into(),
                        data: Some(json!({ "reason": "owner_absent" })),
                    });
                }
                self.screen
                    .request(
                        m,
                        params,
                        &self.denied_apps,
                        self.screen_turn(),
                        &self.approvals,
                    )
                    .await
            }
            _ => Err(InboundError::method_not_found()),
        }
    }

    fn notify(&self, method: &str, params: Value) {
        match method {
            "agent.event" => self.on_agent_event(params),
            "agent.background" => self.on_background_turn(&params),
            "meeting.propose" => match self.actions.get() {
                Some(run) => run(BrainAction::MeetingPropose),
                None => log::debug!("meeting.propose with no action wired"),
            },
            // Progression d'un téléchargement : aucune donnée sensible, relayée telle quelle.
            "models.local.progress" if params.is_object() => {
                self.forward(UiEvent::LocalModelProgress, params)
            }
            "daily.event" => self.on_daily_event(params),
            // Numbers only (checked by the brain's protocol): relayed as is.
            "memory.pressure" if params.is_object() => {
                self.forward(UiEvent::MemoryPressure, params)
            }
            // Ids only (checked by the brain's protocol).
            "memory.changed" if params.is_object() => self.forward(UiEvent::MemoryChanged, params),
            // A folder or file name may be in it: cleaned and bounded again, never logged.
            "orb.chip" => match params.get("text").and_then(Value::as_str) {
                Some(text) if !text.trim().is_empty() => self.forward(
                    UiEvent::OrbChip,
                    json!({ "text": crate::protected::display_text(text.trim(), ORB_CHIP_MAX_CHARS) }),
                ),
                _ => log::warn!("invalid orb.chip ignored"),
            },
            // No payload: the voice re-verifies every file itself before loading it.
            "voice.models_ready" => {
                if let Some(ready) = self.models_ready.get() {
                    ready();
                }
            }
            // Jamais le texte dans le journal.
            "voice.reply" => match crate::voice::reply_text(&params) {
                Some(text) => match self.voice.get() {
                    Some(say) => {
                        log::info!("brain reply to speak: {} chars", text.chars().count());
                        let listen = params.get("listenAfter") == Some(&Value::Bool(true))
                            && self
                                .listen_gate()
                                .allow(Instant::now(), system_events::now_ms());
                        say(text, listen)
                    }
                    None => log::debug!("voice.reply reçu sans voix branchée"),
                },
                None => log::warn!("voice.reply invalide ignoré"),
            },
            _ => log::debug!("notification du cerveau ignorée : {method}"),
        }
    }
}

/// Clé rognée, 8 à 512 caractères, ASCII imprimable sans espace, ni `"` ni `\\`
/// (la valeur reste ainsi identique une fois sérialisée en JSON, donc masquable telle quelle).
/// Les messages d'erreur ne citent jamais la clé.
pub fn validate_provider_key(key: &str) -> Result<String, String> {
    let key = key.trim();
    if key.len() < KEY_MIN_LEN || key.len() > KEY_MAX_LEN {
        return Err(format!(
            "la clé doit faire entre {KEY_MIN_LEN} et {KEY_MAX_LEN} caractères"
        ));
    }
    if !key
        .bytes()
        .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
    {
        return Err("la clé contient des caractères non autorisés".into());
    }
    Ok(key.to_owned())
}

/// A module secret as typed in the settings: trimmed, 1..=4096 printable ASCII characters
/// (it goes into an environment variable or one HTTP header: no control character).
pub fn validate_module_secret(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value.len() > 4096 {
        return Err("the secret must be 1 to 4096 characters".into());
    }
    if !value.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return Err("the secret contains characters that are not allowed".into());
    }
    Ok(value.to_owned())
}

fn entry_for(provider: &str) -> Result<String, String> {
    provider_key_entry(provider).ok_or_else(|| "fournisseur inconnu".to_string())
}

/// Enregistre la clé ; rend le nom de l'entrée (à signaler au cerveau).
pub fn set_provider_key(vault: &dyn Vault, provider: &str, key: &str) -> Result<String, String> {
    let entry = entry_for(provider)?;
    let mut key = validate_provider_key(key)?;
    let res = vault.set(&entry, key.as_bytes());
    key.zeroize();
    res.map_err(|e| e.to_string())?;
    Ok(entry)
}

/// Supprime la clé (absente = succès) ; rend le nom de l'entrée.
pub fn delete_provider_key(vault: &dyn Vault, provider: &str) -> Result<String, String> {
    let entry = entry_for(provider)?;
    vault.delete(&entry).map_err(|e| e.to_string())?;
    Ok(entry)
}

/// Présence de chaque clé, sans jamais en exposer la valeur.
pub fn provider_keys_status(vault: &dyn Vault) -> HashMap<String, bool> {
    PROVIDERS
        .iter()
        .map(|p| {
            let present = provider_key_entry(p)
                .map(|entry| match vault.get(&entry) {
                    Ok(Some(mut bytes)) => {
                        bytes.zeroize();
                        true
                    }
                    _ => false,
                })
                .unwrap_or(false);
            (p.to_string(), present)
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ifa_platform::{
        FakeBiometric, FoundItem, HardwareInfo, MediaAction, OpenTarget, Player, SearchQuery,
        VolumeAction, VolumeState,
    };
    use ifa_vault::MemoryVault;
    use serde_json::json;

    fn api_with(vault: Arc<MemoryVault>) -> CoreApi {
        CoreApi::new(vault)
    }

    #[tokio::test]
    async fn secrets_get_refuses_db_key() {
        let vault = Arc::new(MemoryVault::new());
        vault.set("db-key", b"super-secret-db-key").unwrap();
        let api = api_with(vault);
        let err = api
            .request("secrets.get", json!({ "name": "db-key" }))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32010);
        assert_eq!(err.message, "secret non autorisé");
        let err = api
            .request("secrets.get", json!({ "name": "voiceprint" }))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32010);
    }

    fn cp(slug: &str, origin: &str) -> CustomProvider {
        CustomProvider {
            slug: slug.into(),
            origin: origin.into(),
        }
    }

    #[tokio::test]
    async fn secrets_get_serves_only_registered_custom_slugs_with_origin() {
        let vault = Arc::new(MemoryVault::new());
        vault
            .set("provider-key:custom:groq", b"gsk-test-00000000")
            .unwrap();
        vault
            .set("provider-key:custom:other", b"oth-test-00000000")
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(crate::custom_providers::FILE_NAME);
        let api = CoreApi::new(vault.clone()).with_custom_providers_file(file.clone());
        let get = |name: &'static str| {
            let api = &api;
            async move { api.request("secrets.get", json!({ "name": name })).await }
        };
        // Non enregistré : refusé, même si la clé existe.
        assert_eq!(
            get("provider-key:custom:groq").await.unwrap_err().code,
            SECRET_NOT_ALLOWED
        );
        api.save_custom_providers(vec![cp("groq", "https://api.groq.example/openai/v1")])
            .await
            .unwrap();
        // Servie avec l'origine à laquelle l'interface l'a liée.
        assert_eq!(
            get("provider-key:custom:groq").await.unwrap(),
            json!({ "value": "gsk-test-00000000", "origin": "https://api.groq.example" })
        );
        assert_eq!(
            get("provider-key:custom:other").await.unwrap_err().code,
            SECRET_NOT_ALLOWED
        );
        assert_eq!(
            get("provider-key:custom:../db-key").await.unwrap_err().code,
            SECRET_NOT_ALLOWED
        );
        // Persistée par le cœur : relue au lancement suivant.
        let again = CoreApi::new(vault.clone()).with_custom_providers_file(file.clone());
        assert_eq!(
            again.custom_providers(),
            Some(vec![cp("groq", "https://api.groq.example")])
        );
        // Fichier invalide : fermé par défaut.
        std::fs::write(&file, "{").unwrap();
        let broken = CoreApi::new(vault.clone()).with_custom_providers_file(file);
        assert_eq!(broken.custom_providers(), None);
        assert_eq!(
            broken
                .request("secrets.get", json!({ "name": "provider-key:custom:groq" }))
                .await
                .unwrap_err()
                .code,
            SECRET_NOT_ALLOWED
        );
        // Sans fichier configuré : rien n'est enregistrable ni servi.
        let none = CoreApi::new(vault);
        assert!(none
            .save_custom_providers(vec![cp("groq", "https://api.groq.example")])
            .await
            .is_err());
        assert_eq!(
            none.request("secrets.get", json!({ "name": "provider-key:custom:groq" }))
                .await
                .unwrap_err()
                .code,
            SECRET_NOT_ALLOWED
        );
    }

    fn modules_api(vault: Arc<MemoryVault>) -> (CoreApi, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let api = CoreApi::new(vault)
            .with_modules_file(dir.path().join(crate::modules_registry::FILE_NAME));
        (api, dir)
    }

    async fn get_secret(api: &CoreApi, name: &str) -> Result<Value, InboundError> {
        api.request("secrets.get", json!({ "name": name })).await
    }

    #[tokio::test]
    async fn module_secret_served_only_when_registered() {
        let vault = Arc::new(MemoryVault::new());
        vault
            .set("module-secret:mail:API_KEY", b"zq9-module-secret")
            .unwrap();
        let (api, dir) = modules_api(vault.clone());
        // In the vault but not registered: refused.
        assert_eq!(
            get_secret(&api, "module-secret:mail:API_KEY")
                .await
                .unwrap_err()
                .code,
            SECRET_NOT_ALLOWED
        );
        api.module_register("mail", vec!["API_KEY".into()], None)
            .await
            .unwrap();
        // A stdio module: no origin.
        assert_eq!(
            get_secret(&api, "module-secret:mail:API_KEY")
                .await
                .unwrap(),
            json!({ "value": "zq9-module-secret" })
        );
        // Another slug, malformed names: refused.
        for name in [
            "module-secret:other:API_KEY",
            "module-secret:mail:api_key",
            "module-secret:mail:API_KEY:x",
            "module-secret:mail",
            "module-secret:../db-key:API_KEY",
        ] {
            assert_eq!(
                get_secret(&api, name).await.unwrap_err().code,
                SECRET_NOT_ALLOWED,
                "{name}"
            );
        }
        // Kept by the core across launches; an unreadable file serves nothing.
        let file = dir.path().join(crate::modules_registry::FILE_NAME);
        let again = CoreApi::new(vault.clone()).with_modules_file(file.clone());
        assert!(get_secret(&again, "module-secret:mail:API_KEY")
            .await
            .is_ok());
        std::fs::write(&file, "{").unwrap();
        let broken = CoreApi::new(vault.clone()).with_modules_file(file);
        assert_eq!(
            get_secret(&broken, "module-secret:mail:API_KEY")
                .await
                .unwrap_err()
                .code,
            SECRET_NOT_ALLOWED
        );
        // No file configured: nothing registrable, nothing served.
        let none = CoreApi::new(vault);
        assert!(none.module_register("mail", vec![], None).await.is_err());
        assert_eq!(
            get_secret(&none, "module-secret:mail:API_KEY")
                .await
                .unwrap_err()
                .code,
            SECRET_NOT_ALLOWED
        );
        // The brain has no method to register a module or write a secret.
        for method in [
            "module.register",
            "module_register",
            "module_secret_set",
            "secrets.set",
        ] {
            assert_eq!(
                api.request(method, json!({ "slug": "mail" }))
                    .await
                    .unwrap_err()
                    .code,
                -32601,
                "{method}"
            );
        }
    }

    #[tokio::test]
    async fn unlisted_name_refused() {
        let vault = Arc::new(MemoryVault::new());
        vault
            .set("module-secret:mail:OTHER", b"zq9-other-secret")
            .unwrap();
        let (api, _dir) = modules_api(vault.clone());
        api.module_register("mail", vec!["API_KEY".into()], None)
            .await
            .unwrap();
        assert_eq!(
            get_secret(&api, "module-secret:mail:OTHER")
                .await
                .unwrap_err()
                .code,
            SECRET_NOT_ALLOWED
        );
        // Nor can one be written for an unlisted name or an unknown slug.
        assert!(api
            .module_secret_set("mail", "OTHER", "zq9-new-value")
            .await
            .is_err());
        assert!(api
            .module_secret_set("nope", "API_KEY", "zq9-new-value")
            .await
            .is_err());
        assert_eq!(
            vault.get("module-secret:mail:OTHER").unwrap().as_deref(),
            Some(&b"zq9-other-secret"[..])
        );
        // Listed: stored, status shows presence only, never the value.
        let entry = api
            .module_secret_set("mail", "API_KEY", " zq9-typed-value ")
            .await
            .unwrap();
        assert_eq!(entry, "module-secret:mail:API_KEY");
        assert_eq!(
            vault.get(&entry).unwrap().as_deref(),
            Some(&b"zq9-typed-value"[..])
        );
        let status = api.module_secret_status("mail").unwrap();
        assert_eq!(status, HashMap::from([("API_KEY".to_string(), true)]));
        assert!(api.module_secret_status("nope").is_err());
        // Values with control characters (header splitting) or empty: refused.
        for bad in ["", "   ", "a\r\nX-Evil: 1", "tab\there", &"x".repeat(4097)] {
            assert!(
                api.module_secret_set("mail", "API_KEY", bad).await.is_err(),
                "{bad:?}"
            );
        }
        // Too many names, duplicate or malformed names, bad slug: registration refused.
        let nine: Vec<String> = (0..9).map(|i| format!("K{i}")).collect();
        assert!(api.module_register("mail", nine, None).await.is_err());
        assert!(api
            .module_register("mail", vec!["A".into(), "A".into()], None)
            .await
            .is_err());
        assert!(api
            .module_register("mail", vec!["api".into()], None)
            .await
            .is_err());
        assert!(api.module_register("Mail", vec![], None).await.is_err());
        assert!(api
            .module_register("mail", vec![], Some("http://evil.example".into()))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn unregister_deletes_secrets() {
        let vault = Arc::new(MemoryVault::new());
        let (api, _dir) = modules_api(vault.clone());
        api.module_register("mail", vec!["API_KEY".into(), "TOKEN".into()], None)
            .await
            .unwrap();
        api.module_register("todo", vec!["API_KEY".into()], None)
            .await
            .unwrap();
        api.module_secret_set("mail", "API_KEY", "zq9-mail-key")
            .await
            .unwrap();
        api.module_secret_set("mail", "TOKEN", "zq9-mail-token")
            .await
            .unwrap();
        api.module_secret_set("todo", "API_KEY", "zq9-todo-key")
            .await
            .unwrap();
        vault
            .set("module-oauth:mail:refresh", b"zq9-refresh")
            .unwrap();
        // Dropping a name from the list deletes that secret.
        let changed = api
            .module_register("mail", vec!["API_KEY".into()], None)
            .await
            .unwrap();
        assert!(changed.contains(&"module-secret:mail:TOKEN".to_string()));
        assert_eq!(vault.get("module-secret:mail:TOKEN").unwrap(), None);
        assert!(vault.get("module-secret:mail:API_KEY").unwrap().is_some());
        // Unregistering deletes every secret and OAuth token of the slug, and only of it.
        let deleted = api.module_unregister("mail").await.unwrap();
        assert!(deleted.contains(&"module-secret:mail:API_KEY".to_string()));
        assert!(deleted.contains(&"module-oauth:mail:refresh".to_string()));
        assert_eq!(vault.get("module-secret:mail:API_KEY").unwrap(), None);
        assert_eq!(vault.get("module-oauth:mail:refresh").unwrap(), None);
        assert!(vault.get("module-secret:todo:API_KEY").unwrap().is_some());
        assert_eq!(
            get_secret(&api, "module-secret:mail:API_KEY")
                .await
                .unwrap_err()
                .code,
            SECRET_NOT_ALLOWED
        );
        assert!(api.module_secret_status("mail").is_err());
    }

    #[tokio::test]
    async fn secrets_get_returns_origin_for_http_module() {
        let vault = Arc::new(MemoryVault::new());
        let (api, _dir) = modules_api(vault.clone());
        api.module_register(
            "notes",
            vec!["API_KEY".into()],
            Some("https://MCP.Notes.example/mcp".into()),
        )
        .await
        .unwrap();
        api.module_secret_set("notes", "API_KEY", "zq9-http-key")
            .await
            .unwrap();
        assert_eq!(
            get_secret(&api, "module-secret:notes:API_KEY")
                .await
                .unwrap(),
            json!({ "value": "zq9-http-key", "origin": "https://mcp.notes.example" })
        );
        // A new origin: the secret bound to the old one is deleted.
        let changed = api
            .module_register(
                "notes",
                vec!["API_KEY".into()],
                Some("https://other.example".into()),
            )
            .await
            .unwrap();
        assert!(changed.contains(&"module-secret:notes:API_KEY".to_string()));
        assert_eq!(vault.get("module-secret:notes:API_KEY").unwrap(), None);
        assert_eq!(
            get_secret(&api, "module-secret:notes:API_KEY")
                .await
                .unwrap(),
            json!({ "value": null, "origin": "https://other.example" })
        );
    }

    #[tokio::test]
    async fn brain_cannot_register_custom_providers() {
        let dir = tempfile::tempdir().unwrap();
        let api = CoreApi::new(Arc::new(MemoryVault::new()))
            .with_custom_providers_file(dir.path().join(crate::custom_providers::FILE_NAME));
        for method in [
            "custom_providers.set",
            "custom_providers_set",
            "secrets.set",
            "providers.register",
            "dashscope.endpoint",
        ] {
            assert_eq!(
                api.request(method, json!({ "slugs": ["groq"] }))
                    .await
                    .unwrap_err()
                    .code,
                -32601,
                "{method}"
            );
        }
        assert_eq!(api.custom_providers(), Some(vec![]));
    }

    #[tokio::test]
    async fn custom_provider_keys_set_status_delete() {
        let vault = Arc::new(MemoryVault::new());
        let dir = tempfile::tempdir().unwrap();
        let api = CoreApi::new(vault.clone())
            .with_custom_providers_file(dir.path().join(crate::custom_providers::FILE_NAME));
        let key = "gsk-secret-value-123";
        // Identifiant non enregistré : refusé, sans citer la clé.
        let err = api.set_custom_provider_key("groq", key).await.unwrap_err();
        assert!(!err.contains(key), "{err}");
        api.save_custom_providers(vec![
            cp("groq", "https://api.groq.example"),
            cp("lm", "http://127.0.0.1:1234"),
        ])
        .await
        .unwrap();
        let entry = api
            .set_custom_provider_key("groq", &format!(" {key} "))
            .await
            .unwrap();
        assert_eq!(entry, "provider-key:custom:groq");
        assert_eq!(
            vault.get("provider-key:custom:groq").unwrap().as_deref(),
            Some(key.as_bytes())
        );
        let err = api
            .set_custom_provider_key("groq", "bad key with spaces")
            .await
            .unwrap_err();
        assert!(!err.contains("bad key"), "{err}");
        let status = api.custom_provider_keys_status();
        assert_eq!(status.len(), 2);
        assert!(status["groq"]);
        assert!(!status["lm"]);
        api.delete_custom_provider_key("groq").await.unwrap();
        assert!(!api.custom_provider_keys_status()["groq"]);
        // Retirer un fournisseur, ou changer son origine, efface sa clé.
        api.set_custom_provider_key("lm", key).await.unwrap();
        api.set_custom_provider_key("groq", key).await.unwrap();
        let (entries, removed) = api
            .save_custom_providers(vec![cp("groq", "https://other.groq.example")])
            .await
            .unwrap();
        assert_eq!(entries, vec![cp("groq", "https://other.groq.example")]);
        assert_eq!(
            removed,
            vec![
                "provider-key:custom:groq".to_string(),
                "provider-key:custom:lm".to_string()
            ]
        );
        assert_eq!(vault.get("provider-key:custom:lm").unwrap(), None);
        assert_eq!(vault.get("provider-key:custom:groq").unwrap(), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_custom_saves_leave_no_orphan_key() {
        for _ in 0..20 {
            let vault = Arc::new(MemoryVault::new());
            let dir = tempfile::tempdir().unwrap();
            let api =
                Arc::new(CoreApi::new(vault.clone()).with_custom_providers_file(
                    dir.path().join(crate::custom_providers::FILE_NAME),
                ));
            api.save_custom_providers(vec![cp("a", "https://a.test")])
                .await
                .unwrap();
            // Retrait de « a » pendant qu'on écrit sa clé : jamais de clé sans fournisseur.
            let (remove, set) = {
                let (r, w) = (api.clone(), api.clone());
                tokio::join!(
                    tokio::spawn(async move { r.save_custom_providers(vec![]).await }),
                    tokio::spawn(
                        async move { w.set_custom_provider_key("a", "key-aaaaaaaa").await }
                    )
                )
            };
            remove.unwrap().unwrap();
            let _ = set.unwrap();
            let registered = api.custom_providers().unwrap();
            let has_key = vault.get("provider-key:custom:a").unwrap().is_some();
            assert!(registered.is_empty());
            assert!(!has_key, "clé orpheline");
        }
    }

    /// Coffre dont l'effacement s'arrête jusqu'au feu vert du test (ou échoue).
    struct GateVault {
        inner: MemoryVault,
        entered: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
        release: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        fail_delete: bool,
    }

    impl Vault for GateVault {
        fn get(&self, name: &str) -> Result<Option<Vec<u8>>, ifa_vault::VaultError> {
            self.inner.get(name)
        }
        fn set(&self, name: &str, value: &[u8]) -> Result<(), ifa_vault::VaultError> {
            self.inner.set(name, value)
        }
        fn delete(&self, name: &str) -> Result<(), ifa_vault::VaultError> {
            if self.fail_delete {
                return Err(ifa_vault::VaultError::AccessDenied);
            }
            if let Some(tx) = self.entered.lock().unwrap().take() {
                tx.send(()).unwrap();
                self.release.lock().unwrap().take().unwrap().recv().unwrap();
            }
            self.inner.delete(name)
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rebound_custom_key_never_served_with_new_origin() {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let vault = Arc::new(GateVault {
            inner: MemoryVault::new(),
            entered: std::sync::Mutex::new(None),
            release: std::sync::Mutex::new(Some(release_rx)),
            fail_delete: false,
        });
        let dir = tempfile::tempdir().unwrap();
        let api = Arc::new(
            CoreApi::new(vault.clone())
                .with_custom_providers_file(dir.path().join(crate::custom_providers::FILE_NAME)),
        );
        api.save_custom_providers(vec![cp("groq", "https://old.groq.example")])
            .await
            .unwrap();
        api.set_custom_provider_key("groq", "old-key-00000000")
            .await
            .unwrap();
        *vault.entered.lock().unwrap() = Some(entered_tx);
        let saver = api.clone();
        let save = tokio::spawn(async move {
            saver
                .save_custom_providers(vec![cp("groq", "https://new.groq.example")])
                .await
        });
        // Pendant l'effacement de l'ancienne clé : jamais servie avec la nouvelle origine.
        tokio::task::spawn_blocking(move || entered_rx.recv().unwrap())
            .await
            .unwrap();
        let during = api
            .request("secrets.get", json!({ "name": "provider-key:custom:groq" }))
            .await
            .unwrap();
        assert_ne!(
            during,
            json!({ "value": "old-key-00000000", "origin": "https://new.groq.example" })
        );
        release_tx.send(()).unwrap();
        save.await.unwrap().unwrap();
        assert_eq!(
            api.request("secrets.get", json!({ "name": "provider-key:custom:groq" }))
                .await
                .unwrap(),
            json!({ "value": null, "origin": "https://new.groq.example" })
        );
    }

    #[tokio::test]
    async fn failed_key_deletion_keeps_previous_custom_list() {
        let vault = Arc::new(GateVault {
            inner: MemoryVault::new(),
            entered: std::sync::Mutex::new(None),
            release: std::sync::Mutex::new(None),
            fail_delete: true,
        });
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(crate::custom_providers::FILE_NAME);
        let api = CoreApi::new(vault.clone()).with_custom_providers_file(file.clone());
        api.save_custom_providers(vec![cp("groq", "https://old.groq.example")])
            .await
            .unwrap();
        api.set_custom_provider_key("groq", "old-key-00000000")
            .await
            .unwrap();
        // L'ancienne clé ne peut pas être effacée : la nouvelle origine n'est pas adoptée.
        assert!(api
            .save_custom_providers(vec![cp("groq", "https://new.groq.example")])
            .await
            .is_err());
        assert_eq!(
            api.custom_providers(),
            Some(vec![cp("groq", "https://old.groq.example")])
        );
        let reloaded = CoreApi::new(vault).with_custom_providers_file(file);
        assert_eq!(
            reloaded.custom_providers(),
            Some(vec![cp("groq", "https://old.groq.example")])
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_dashscope_saves_keep_file_and_memory_in_step() {
        let urls = [
            "https://ws1.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1",
            "https://ws2.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1",
        ];
        for _ in 0..30 {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join(crate::endpoints::DASHSCOPE_FILE_NAME);
            let api = Arc::new(
                CoreApi::new(Arc::new(MemoryVault::new())).with_dashscope_file(file.clone()),
            );
            let tasks: Vec<_> = (0..4)
                .map(|i| {
                    let api = api.clone();
                    let url = urls[i % 2].to_string();
                    tokio::spawn(async move { api.save_dashscope_endpoint(url).await })
                })
                .collect();
            for t in tasks {
                t.await.unwrap().unwrap();
            }
            let reloaded = CoreApi::new(Arc::new(MemoryVault::new())).with_dashscope_file(file);
            assert_eq!(api.dashscope_origin(), reloaded.dashscope_origin());
        }
    }

    #[tokio::test]
    async fn dashscope_key_served_with_core_held_origin() {
        let vault = Arc::new(MemoryVault::new());
        vault
            .set("provider.dashscope.api_key", b"sk-dash-00000000")
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(crate::endpoints::DASHSCOPE_FILE_NAME);
        let api = CoreApi::new(vault.clone()).with_dashscope_file(file.clone());
        let get = || {
            api.request(
                "secrets.get",
                json!({ "name": "provider.dashscope.api_key" }),
            )
        };
        assert_eq!(
            get().await.unwrap(),
            json!({ "value": "sk-dash-00000000", "origin": "https://dashscope-intl.aliyuncs.com" })
        );
        // Seulement un point d'accès officiel.
        assert!(api
            .save_dashscope_endpoint("https://attacker.example/compatible-mode/v1".into())
            .await
            .is_err());
        api.save_dashscope_endpoint(
            "https://ws1.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1".into(),
        )
        .await
        .unwrap();
        assert_eq!(
            get().await.unwrap()["origin"],
            json!("https://ws1.ap-southeast-1.maas.aliyuncs.com")
        );
        // Fichier altéré : la clé DashScope n'est plus servie.
        std::fs::write(&file, r#""https://attacker.example""#).unwrap();
        let tampered = CoreApi::new(vault).with_dashscope_file(file);
        assert_eq!(
            tampered
                .request(
                    "secrets.get",
                    json!({ "name": "provider.dashscope.api_key" })
                )
                .await
                .unwrap_err()
                .code,
            SECRET_NOT_ALLOWED
        );
        // Les autres clés intégrées n'ont pas d'origine.
        assert_eq!(
            api.request("secrets.get", json!({ "name": "provider.openai.api_key" }))
                .await
                .unwrap(),
            json!({ "value": null })
        );
    }

    #[tokio::test]
    async fn secrets_get_returns_provider_key_or_null() {
        let vault = Arc::new(MemoryVault::new());
        vault
            .set("provider.anthropic.api_key", b"sk-ant-xyz")
            .unwrap();
        let api = api_with(vault);
        let got = api
            .request(
                "secrets.get",
                json!({ "name": "provider.anthropic.api_key" }),
            )
            .await
            .unwrap();
        assert_eq!(got, json!({ "value": "sk-ant-xyz" }));
        let none = api
            .request("secrets.get", json!({ "name": "provider.openai.api_key" }))
            .await
            .unwrap();
        assert_eq!(none, json!({ "value": null }));
    }

    #[tokio::test]
    async fn unknown_method_and_bad_params() {
        let api = api_with(Arc::new(MemoryVault::new()));
        assert_eq!(
            api.request("system.nope", json!({}))
                .await
                .unwrap_err()
                .code,
            -32601
        );
        assert_eq!(
            api.request("system.open", json!({}))
                .await
                .unwrap_err()
                .code,
            -32602
        );
        assert_eq!(
            api.request("secrets.get", json!({ "name": 3 }))
                .await
                .unwrap_err()
                .code,
            -32602
        );
    }

    #[test]
    fn key_validation() {
        assert_eq!(
            validate_provider_key("  sk-abcdefgh \n").unwrap(),
            "sk-abcdefgh"
        );
        assert!(validate_provider_key("short").is_err());
        assert!(validate_provider_key(&"a".repeat(513)).is_err());
        assert!(validate_provider_key(&"a".repeat(512)).is_ok());
        assert!(validate_provider_key("abcd efgh").is_err());
        assert!(validate_provider_key("clé-abcdefgh").is_err());
        // Ni guillemet ni barre oblique inverse : la valeur reste identique une fois en JSON.
        assert!(validate_provider_key("sk-abc\"defgh").is_err());
        assert!(validate_provider_key("sk-abc\\defgh").is_err());
    }

    #[test]
    fn errors_never_quote_the_key() {
        let vault = MemoryVault::new();
        let key = "sk-abc\"defgh-very-secret";
        for err in [
            set_provider_key(&vault, "openai", key).unwrap_err(),
            set_provider_key(&vault, "nope", key).unwrap_err(),
            set_provider_key(&vault, "openai", &"x".repeat(600)).unwrap_err(),
        ] {
            assert!(!err.contains("very-secret"), "{err}");
            assert!(!err.contains("xxxxxxxx"), "{err}");
        }
    }

    #[tokio::test]
    async fn secrets_get_invalid_utf8_is_internal_error() {
        let vault = Arc::new(MemoryVault::new());
        vault
            .set("provider.openai.api_key", &[0xff, 0xfe, 0x00])
            .unwrap();
        let err = api_with(vault)
            .request("secrets.get", json!({ "name": "provider.openai.api_key" }))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32603);
    }

    /// Coffre dont la lecture bloque le fil (comme le trousseau système).
    struct SlowVault;

    impl Vault for SlowVault {
        fn get(&self, _name: &str) -> Result<Option<Vec<u8>>, ifa_vault::VaultError> {
            std::thread::sleep(std::time::Duration::from_millis(300));
            Ok(Some(b"sk-slow-abcdefgh".to_vec()))
        }
        fn set(&self, _name: &str, _value: &[u8]) -> Result<(), ifa_vault::VaultError> {
            Ok(())
        }
        fn delete(&self, _name: &str) -> Result<(), ifa_vault::VaultError> {
            Ok(())
        }
    }

    /// Runtime à un seul fil : une lecture bloquante en ligne figerait le minuteur.
    #[tokio::test]
    async fn secrets_get_does_not_block_the_runtime() {
        let api = Arc::new(CoreApi::new(Arc::new(SlowVault)));
        let pending = tokio::spawn({
            let api = api.clone();
            async move {
                api.request("secrets.get", json!({ "name": "provider.openai.api_key" }))
                    .await
            }
        });
        let start = std::time::Instant::now();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(
            start.elapsed() < std::time::Duration::from_millis(150),
            "runtime bloqué {:?}",
            start.elapsed()
        );
        let got = pending.await.unwrap().unwrap();
        assert_eq!(got, json!({ "value": "sk-slow-abcdefgh" }));
    }

    #[test]
    fn set_status_delete_roundtrip() {
        let vault = MemoryVault::new();
        assert!(!provider_keys_status(&vault)["anthropic"]);
        let entry = set_provider_key(&vault, "anthropic", " sk-ant-abcdefgh ").unwrap();
        assert_eq!(entry, "provider.anthropic.api_key");
        assert!(provider_keys_status(&vault)["anthropic"]);
        assert_eq!(provider_keys_status(&vault).len(), 7);
        delete_provider_key(&vault, "anthropic").unwrap();
        assert!(!provider_keys_status(&vault)["anthropic"]);
    }

    /// Faux système : rend l'erreur programmée, ou enregistre l'appel et réussit.
    #[derive(Default)]
    pub(crate) struct FakeSystem {
        fail: Option<PlatformError>,
        calls: std::sync::Mutex<Vec<String>>,
        /// Numéro d'inode simulé par chemin (1 par défaut).
        inos: std::sync::Mutex<HashMap<String, u64>>,
        /// Inodes appliqués par `move_item` (autre élément arrivé entre-temps à l'arrivée).
        inos_after_move: std::sync::Mutex<HashMap<String, u64>>,
        /// Nombre de résolutions d'application par nom.
        resolves: std::sync::atomic::AtomicUsize,
    }

    impl FakeSystem {
        fn record(&self, what: String) -> Result<(), PlatformError> {
            self.calls.lock().unwrap().push(what);
            match &self.fail {
                Some(e) => Err(e.clone()),
                None => Ok(()),
            }
        }
    }

    impl SystemControl for FakeSystem {
        fn open(&self, t: &OpenTarget) -> Result<OpenOutcome, PlatformError> {
            self.record(format!("open {t:?}"))?;
            Ok(match t {
                OpenTarget::Reveal { .. } => OpenOutcome::Revealed,
                _ => OpenOutcome::Opened,
            })
        }
        /// Tout fichier simulé revient à Aperçu.
        fn open_path(
            &self,
            path: &std::path::Path,
            denied: &[String],
        ) -> Result<OpenOutcome, PlatformError> {
            self.record(format!("open_path {} {denied:?}", path.display()))?;
            Ok(if denied.iter().any(|d| d == "com.apple.preview") {
                OpenOutcome::Revealed
            } else {
                OpenOutcome::Opened
            })
        }
        fn launch_app(&self, app: &ifa_platform::AppRef) -> Result<OpenOutcome, PlatformError> {
            self.record(format!("launch {} {}", app.bundle_id, app.path.display()))?;
            Ok(OpenOutcome::Opened)
        }
        fn search(&self, q: &SearchQuery) -> Result<Vec<FoundItem>, PlatformError> {
            self.record(format!("search {q:?}"))?;
            Ok(vec![FoundItem {
                path: "/h/a.txt".into(),
                name: "a.txt".into(),
                kind: "document".into(),
                parent: "h".into(),
                modified_at: 7,
            }])
        }
        fn volume(&self, a: VolumeAction) -> Result<VolumeState, PlatformError> {
            self.record(format!("volume {a:?}"))?;
            Ok(VolumeState {
                level: 30,
                muted: false,
            })
        }
        fn media(&self, player: Player, a: MediaAction) -> Result<(), PlatformError> {
            self.record(format!("media {player:?} {a:?}"))
        }
        fn trash(&self, path: &std::path::Path) -> Result<std::path::PathBuf, PlatformError> {
            self.record(format!("trash {}", path.display()))?;
            Ok("/h/.Trash/a.txt".into())
        }
        fn move_item(
            &self,
            from: &std::path::Path,
            to: &std::path::Path,
        ) -> Result<(), PlatformError> {
            self.record(format!("move {} {}", from.display(), to.display()))?;
            let after = std::mem::take(&mut *self.inos_after_move.lock().unwrap());
            self.inos.lock().unwrap().extend(after);
            Ok(())
        }
        fn restore_from_trash(
            &self,
            from: &std::path::Path,
            to: &std::path::Path,
        ) -> Result<(), PlatformError> {
            self.record(format!("restore {} {}", from.display(), to.display()))
        }
        fn resolve_app(&self, name: &str) -> Result<ifa_platform::AppRef, PlatformError> {
            self.resolves
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let (id, path) = match name.to_lowercase().trim_end_matches(".app") {
                "notes" | "com.apple.notes" => {
                    ("com.apple.Notes", "/System/Applications/Notes.app")
                }
                "terminal" | "com.apple.terminal" => (
                    "com.apple.Terminal",
                    "/System/Applications/Utilities/Terminal.app",
                ),
                "éditeur" | "org.exemple.editeur" => {
                    ("org.exemple.editeur", "/Applications/Éditeur.app")
                }
                _ => return Err(PlatformError::NotFound),
            };
            Ok(ifa_platform::AppRef {
                bundle_id: id.into(),
                path: path.into(),
            })
        }
        fn app_display_name(&self, bundle_id: &str) -> Result<String, PlatformError> {
            match bundle_id.to_lowercase().as_str() {
                "com.apple.notes" => Ok("Notes".into()),
                "com.apple.terminal" => Ok("Terminal".into()),
                "org.exemple.editeur" => Ok("Éditeur".into()),
                "net.whatsapp.whatsapp" => Ok("WhatsApp".into()),
                _ => Err(PlatformError::NotFound),
            }
        }
        fn item_ref(&self, path: &std::path::Path) -> Result<ifa_platform::ItemRef, PlatformError> {
            if !path.is_absolute() {
                return Err(PlatformError::InvalidInput("chemin non absolu".into()));
            }
            let key = path.to_string_lossy().into_owned();
            let ino = *self.inos.lock().unwrap().get(&key).unwrap_or(&1);
            Ok(ifa_platform::ItemRef {
                path: path.to_path_buf(),
                dev: 1,
                ino,
            })
        }
        fn dest_ref(&self, to: &std::path::Path) -> Result<std::path::PathBuf, PlatformError> {
            Ok(to.to_path_buf())
        }
    }

    struct FakeHardware;

    impl HardwareProbe for FakeHardware {
        fn probe(&self) -> HardwareInfo {
            HardwareInfo {
                os: "macos".into(),
                arch: "x86_64".into(),
                apple_silicon: false,
                ram_gb: 16.0,
                physical_cores: 4,
                gpu: "none".into(),
                vram_gb: None,
                on_battery: false,
                cpu_brand: "Test CPU".into(),
            }
        }
    }

    fn platform_api(system: Arc<FakeSystem>, biometric: Arc<FakeBiometric>) -> CoreApi {
        CoreApi::with_platform(
            Arc::new(MemoryVault::new()),
            system,
            biometric,
            Arc::new(FakeHardware),
        )
        .with_loaded_denylist(Vec::new())
    }

    /// En test, `CoreApi::new` ne branche jamais le vrai système : rien ne peut lancer
    /// `open`/`osascript` ni afficher Touch ID.
    #[tokio::test]
    async fn new_is_unsupported_under_test() {
        let api = api_with(Arc::new(MemoryVault::new())).with_loaded_denylist(Vec::new());
        for (method, params) in [
            ("system.volume", json!({ "action": "get" })),
            (
                "system.open",
                json!({ "target": { "kind": "app", "name": "Notes" } }),
            ),
            (
                "system.open",
                json!({ "target": { "kind": "path", "path": "/h/a.txt" } }),
            ),
            ("auth.biometric", trash_action("/h/a.txt")),
        ] {
            assert_eq!(
                api.request(method, params).await.unwrap_err().code,
                -32022,
                "{method}"
            );
        }
        let hw = api.request("hardware.probe", json!({})).await.unwrap();
        assert_eq!(hw["gpu"], json!("none"));
    }

    #[tokio::test]
    async fn core_api_biometric_uses_fake() {
        let bio = Arc::new(FakeBiometric::new(false));
        let api = platform_api(Arc::new(FakeSystem::default()), bio.clone());
        let got = api
            .request("auth.biometric", trash_action("/h/a.txt"))
            .await
            .unwrap();
        assert_eq!(got, json!({ "ok": false }));
        assert_eq!(bio.calls(), 1);
    }

    #[tokio::test]
    async fn core_api_routes_system_methods() {
        let sys = Arc::new(FakeSystem::default());
        let api = platform_api(sys.clone(), Arc::new(FakeBiometric::new(true)));
        let cases = [
            (
                "system.open",
                json!({ "target": { "kind": "reveal", "path": "/h/a.txt" } }),
                json!({ "ok": true, "revealed": true }),
            ),
            (
                "system.open",
                json!({ "target": { "kind": "app", "name": "Notes" } }),
                json!({ "ok": true, "revealed": false }),
            ),
            (
                "system.search",
                json!({ "query": "a", "kind": "document", "limit": 3 }),
                json!({ "items": [{ "path": "/h/a.txt", "name": "a.txt", "kind": "document", "parent": "h", "modifiedAt": 7 }] }),
            ),
            (
                "system.volume",
                json!({ "action": "set", "level": 30 }),
                json!({ "level": 30, "muted": false }),
            ),
            (
                "system.media",
                json!({ "player": "music", "action": "playQuery", "query": "Fela" }),
                json!({ "ok": true }),
            ),
        ];
        for (method, params, expected) in cases {
            assert_eq!(
                api.request(method, params).await.unwrap(),
                expected,
                "{method}"
            );
        }
        assert_eq!(
            *sys.calls.lock().unwrap(),
            vec![
                "open Reveal { path: \"/h/a.txt\" }".to_string(),
                "launch com.apple.Notes /System/Applications/Notes.app".to_string(),
                "search SearchQuery { query: \"a\", kind: Document, limit: 3 }".to_string(),
                "volume Set(30)".to_string(),
                "media Music PlayQuery(\"Fela\")".to_string(),
            ]
        );
        let hw = api.request("hardware.probe", json!({})).await.unwrap();
        assert_eq!(hw["appleSilicon"], json!(false));
        assert_eq!(hw["cpuBrand"], json!("Test CPU"));
    }

    #[tokio::test]
    async fn core_api_maps_platform_errors() {
        let cases = [
            (PlatformError::InvalidInput("x".into()), -32020),
            (PlatformError::NotFound, -32021),
            (PlatformError::Unsupported, -32022),
            (PlatformError::Timeout, -32023),
            (PlatformError::Failed("x".into()), -32023),
        ];
        for (fail, code) in cases {
            let sys = Arc::new(FakeSystem {
                fail: Some(fail.clone()),
                ..FakeSystem::default()
            });
            let api = platform_api(sys, Arc::new(FakeBiometric::new(true)));
            let err = api
                .request("system.volume", json!({ "action": "get" }))
                .await
                .unwrap_err();
            assert_eq!(err.code, code, "{fail:?}");
        }
        // Paramètres sémantiquement incomplets : invalides côté plateforme.
        let api = platform_api(
            Arc::new(FakeSystem::default()),
            Arc::new(FakeBiometric::new(true)),
        );
        for (method, params) in [
            ("system.volume", json!({ "action": "set" })),
            (
                "system.media",
                json!({ "player": "music", "action": "playQuery" }),
            ),
        ] {
            assert_eq!(
                api.request(method, params).await.unwrap_err().code,
                -32020,
                "{method}"
            );
        }
        assert_eq!(
            api.request(
                "system.search",
                json!({ "query": "a", "kind": "nope", "limit": 3 })
            )
            .await
            .unwrap_err()
            .code,
            -32602
        );
    }

    /// Faux déverrouillage qui garde le texte de chaque invite.
    struct RecordingBiometric {
        answer: bool,
        reasons: std::sync::Mutex<Vec<String>>,
    }

    impl RecordingBiometric {
        fn new(answer: bool) -> Arc<Self> {
            Arc::new(Self {
                answer,
                reasons: std::sync::Mutex::new(Vec::new()),
            })
        }
        fn reasons(&self) -> Vec<String> {
            self.reasons.lock().unwrap().clone()
        }
    }

    impl BiometricUnlock for RecordingBiometric {
        fn authenticate(&self, reason: &str) -> Result<bool, PlatformError> {
            self.reasons.lock().unwrap().push(reason.to_string());
            Ok(self.answer)
        }
    }

    fn approval_api(sys: Arc<FakeSystem>, bio: Arc<RecordingBiometric>) -> CoreApi {
        CoreApi::with_platform(
            Arc::new(MemoryVault::new()),
            sys,
            bio,
            Arc::new(FakeHardware),
        )
        .with_home(Some("/h".into()))
    }

    /// Événements relayés à l'interface.
    fn ui_events(api: &CoreApi) -> Arc<std::sync::Mutex<Vec<Value>>> {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        api.set_ui_sink(Box::new(move |kind, ev| {
            if kind == UiEvent::Agent {
                sink.lock().unwrap().push(ev)
            }
        }));
        seen
    }

    fn confirm_event(request_id: &str, action: Option<Value>) -> Value {
        let mut ev = json!({
            "kind": "confirm",
            "turnId": "t1",
            "requestId": request_id,
            "tool": "files_trash",
            "summary": "texte du cerveau",
            "risk": "local_write",
            "untrusted": true,
            "expiresAt": 9_999_999_999_999u64,
        });
        if let Some(a) = action {
            ev["action"] = a;
        }
        ev
    }

    fn trash_of(path: &str) -> Value {
        json!({ "tool": "system.trash", "params": { "path": path } })
    }

    fn trash_action(path: &str) -> Value {
        json!({ "action": trash_of(path) })
    }

    /// Clic simulé : la demande relayée est approuvée ; rend le jeton émis par le cœur.
    /// Instant d'un clic humain : après le délai minimal d'approbation.
    fn later() -> Instant {
        Instant::now() + protected::MIN_APPROVE_DELAY + std::time::Duration::from_millis(100)
    }

    fn click(api: &CoreApi, request_id: &str, action: Value) -> String {
        api.notify("agent.event", confirm_event(request_id, Some(action)));
        let answer = api.answer_confirm_at(request_id, true, later()).unwrap();
        answer["approval"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn biometric_reason_is_built_by_core_from_action() {
        let bio = RecordingBiometric::new(true);
        let api = approval_api(Arc::new(FakeSystem::default()), bio.clone());
        let got = api
            .request("auth.biometric", trash_action("/h/Factures/a.txt"))
            .await
            .unwrap();
        assert_eq!(got["ok"], json!(true));
        let token = got["token"].as_str().unwrap();
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(
            bio.reasons(),
            vec!["Ifa veut mettre à la corbeille « a.txt » (~/Factures)".to_string()]
        );
    }

    #[tokio::test]
    async fn module_call_biometric_names_module_tool_and_arguments() {
        let bio = RecordingBiometric::new(true);
        let api = approval_api(Arc::new(FakeSystem::default()), bio.clone());
        let digest = "a".repeat(64);
        let action = |module: &str, shown: &str, d: &str| {
            json!({ "action": { "tool": "module.call", "params": {
                "module": module, "tool": "purge", "argsDigest": d, "shown": shown
            } } })
        };
        let got = api
            .request("auth.biometric", action("Mail", "box: inbox", &digest))
            .await
            .unwrap();
        assert_eq!(got["ok"], json!(true));
        let hidden = api
            .request("auth.biometric", action("Ma\u{202E}il", "", &digest))
            .await
            .unwrap();
        assert_eq!(hidden["ok"], json!(true));
        assert_eq!(
            bio.reasons(),
            vec![
                "Ifa veut utiliser « purge » du module « Mail » : box: inbox".to_string(),
                "Ifa veut utiliser « purge » du module « Mail »".to_string()
            ]
        );
        // The token is bound to the arguments: a digest is required, and nothing else is accepted.
        assert!(api
            .request("auth.biometric", action("Mail", "", "not-a-digest"))
            .await
            .is_err());
        assert!(api
            .request(
                "auth.biometric",
                json!({ "action": { "tool": "module.call", "params": { "module": "Mail", "tool": "purge", "shown": "", "argsDigest": digest, "x": 1 } } })
            )
            .await
            .is_err());
    }

    #[tokio::test]
    async fn biometric_reason_is_sanitized_and_bounded() {
        let bio = RecordingBiometric::new(true);
        let api = approval_api(Arc::new(FakeSystem::default()), bio.clone());
        let long = format!("/h/Dossier\u{202E}\u{7}/{}.pdf", "é".repeat(300));
        api.request("auth.biometric", trash_action(&long))
            .await
            .unwrap();
        let reason = &bio.reasons()[0];
        assert!(reason.chars().count() <= 200, "{reason}");
        assert!(
            !reason.chars().any(|c| c.is_control() || c == '\u{202E}'),
            "{reason}"
        );
        assert!(reason.starts_with("Ifa veut mettre à la corbeille « éé"));
        assert!(
            reason.contains('…') && reason.contains(".pdf »"),
            "{reason}"
        );
        assert!(reason.ends_with("(~/Dossier)"), "{reason}");
    }

    #[tokio::test]
    async fn move_text_fits_without_cutting_destination_tail() {
        let bio = RecordingBiometric::new(true);
        let api = approval_api(Arc::new(FakeSystem::default()), bio.clone());
        let from = format!("/h/{}/{}.txt", "d".repeat(120), "n".repeat(120));
        let to = format!("/h/{}/fin-de-destination", "x".repeat(150));
        api.request(
            "auth.biometric",
            json!({ "action": { "tool": "system.move", "params": { "from": from, "to": to } } }),
        )
        .await
        .unwrap();
        let text = &bio.reasons()[0];
        assert!(text.chars().count() <= 200, "{text}");
        assert!(text.ends_with("fin-de-destination"), "{text}");
        assert!(text.starts_with("Ifa veut déplacer « nnn"), "{text}");
        assert!(text.contains(".txt » (~/ddd"), "{text}");
        assert_eq!(text.matches('…').count(), 3, "{text}");
    }

    #[tokio::test]
    async fn biometric_declined_issues_no_token() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(false),
        );
        let got = api
            .request("auth.biometric", trash_action("/h/a.txt"))
            .await
            .unwrap();
        assert_eq!(got, json!({ "ok": false }));
    }

    #[tokio::test]
    async fn biometric_free_reason_is_refused() {
        let bio = RecordingBiometric::new(true);
        let api = approval_api(Arc::new(FakeSystem::default()), bio.clone());
        let err = api
            .request("auth.biometric", json!({ "reason": "texte libre" }))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32602);
        assert!(bio.reasons().is_empty());
    }

    #[tokio::test]
    async fn biometric_action_must_be_known_and_exact() {
        let bio = RecordingBiometric::new(true);
        let api = approval_api(Arc::new(FakeSystem::default()), bio.clone());
        let cases = [
            (
                json!({ "action": { "tool": "system.open", "params": { "path": "/h/a" } } }),
                -32020,
            ),
            (
                json!({ "action": { "tool": "system.trash", "params": { "path": "/h/a", "approval": "x" } } }),
                -32602,
            ),
            (
                json!({ "action": { "tool": "system.trash", "params": { "path": 3 } } }),
                -32602,
            ),
            (trash_action("relatif"), -32020),
            (json!({ "reason": "x", "action": trash_of("/h/a") }), -32602),
            (json!({}), -32602),
        ];
        for (params, code) in cases {
            assert_eq!(
                api.request("auth.biometric", params.clone())
                    .await
                    .unwrap_err()
                    .code,
                code,
                "{params}"
            );
        }
        assert!(bio.reasons().is_empty());
    }

    #[tokio::test]
    async fn trash_and_move_require_matching_unused_token() {
        let sys = Arc::new(FakeSystem::default());
        let api = approval_api(sys.clone(), RecordingBiometric::new(true));
        let token = |v: Value| v["token"].as_str().unwrap().to_string();

        // Sans jeton, ou jeton inventé : refusé avant tout appel au système.
        for (method, params) in [
            ("system.trash", json!({ "path": "/h/a.txt" })),
            (
                "system.trash",
                json!({ "path": "/h/a.txt", "approval": "f".repeat(64) }),
            ),
            ("system.move", json!({ "from": "/h/a.txt", "to": "/h/b" })),
            (
                "system.move",
                json!({ "from": "/h/a.txt", "to": "/h/b", "approval": "f".repeat(64) }),
            ),
        ] {
            assert_eq!(
                api.request(method, params).await.unwrap_err().code,
                APPROVAL_REQUIRED,
                "{method}"
            );
        }
        // Jeton d'une autre action.
        let other = token(
            api.request("auth.biometric", trash_action("/h/b.txt"))
                .await
                .unwrap(),
        );
        assert_eq!(
            api.request(
                "system.trash",
                json!({ "path": "/h/a.txt", "approval": other })
            )
            .await
            .unwrap_err()
            .code,
            APPROVAL_REQUIRED
        );
        assert!(sys.calls.lock().unwrap().is_empty());

        // Bon jeton : une seule fois ; la corbeille rend le jeton d'annulation.
        let t = token(
            api.request("auth.biometric", trash_action("/h/a.txt"))
                .await
                .unwrap(),
        );
        let params = json!({ "path": "/h/a.txt", "approval": t });
        let trashed = api.request("system.trash", params.clone()).await.unwrap();
        assert_eq!(trashed["trashedPath"], json!("/h/.Trash/a.txt"));
        assert_eq!(
            api.request("system.trash", params).await.unwrap_err().code,
            APPROVAL_REQUIRED
        );
        let undo = trashed["undoToken"].as_str().unwrap().to_string();
        let back = json!({ "from": "/h/.Trash/a.txt", "to": "/h/a.txt", "approval": undo });
        assert_eq!(
            api.request("system.move", back.clone()).await.unwrap(),
            json!({ "ok": true })
        );
        assert_eq!(
            api.request("system.move", back).await.unwrap_err().code,
            APPROVAL_REQUIRED
        );
        assert_eq!(
            *sys.calls.lock().unwrap(),
            vec![
                "trash /h/a.txt".to_string(),
                "restore /h/.Trash/a.txt /h/a.txt".to_string()
            ]
        );
    }

    #[tokio::test]
    async fn token_is_bound_to_file_identity() {
        let sys = Arc::new(FakeSystem::default());
        let api = approval_api(sys.clone(), RecordingBiometric::new(true));
        let got = api
            .request("auth.biometric", trash_action("/h/a.txt"))
            .await
            .unwrap();
        // L'élément a été remplacé par un autre sous le même nom.
        sys.inos.lock().unwrap().insert("/h/a.txt".into(), 2);
        let err = api
            .request(
                "system.trash",
                json!({ "path": "/h/a.txt", "approval": got["token"] }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, APPROVAL_REQUIRED);
        assert!(sys.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn click_mints_token_bound_to_core_described_action() {
        let sys = Arc::new(FakeSystem::default());
        let api = approval_api(sys.clone(), RecordingBiometric::new(true));
        let seen = ui_events(&api);
        api.notify(
            "agent.event",
            confirm_event("r1", Some(trash_of("/h/Factures/a.txt"))),
        );
        // L'interface reçoit le texte du cœur, jamais l'action brute ni le texte du cerveau.
        let ev = seen.lock().unwrap()[0].clone();
        assert_eq!(
            ev["summary"],
            json!("Ifa veut mettre à la corbeille « a.txt » (~/Factures)")
        );
        assert!(ev.get("action").is_none());
        assert_eq!(ev["requestId"], json!("r1"));
        assert!(ev["expiresAt"].as_u64().unwrap() < 9_999_999_999_999);

        let answer = api.answer_confirm_at("r1", true, later()).unwrap();
        assert_eq!(answer["requestId"], json!("r1"));
        assert_eq!(answer["approved"], json!(true));
        let t = answer["approval"].as_str().unwrap().to_string();
        // Une seule réponse par demande.
        assert!(api.answer_confirm_at("r1", true, later()).is_err());
        api.request(
            "system.trash",
            json!({ "path": "/h/Factures/a.txt", "approval": t }),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn only_undo_token_restores_from_trash() {
        let sys = Arc::new(FakeSystem::default());
        let api = approval_api(sys.clone(), RecordingBiometric::new(true));
        // Un clic ordinaire sur un déplacement depuis la corbeille passe par `move_item` (que la
        // plateforme refuse pour une source dans la corbeille), jamais par la restauration.
        let t = click(
            &api,
            "r1",
            json!({ "tool": "system.move", "params": { "from": "/h/.Trash/a.txt", "to": "/h/a.txt" } }),
        );
        api.request(
            "system.move",
            json!({ "from": "/h/.Trash/a.txt", "to": "/h/a.txt", "approval": t }),
        )
        .await
        .unwrap();
        assert_eq!(
            *sys.calls.lock().unwrap(),
            vec!["move /h/.Trash/a.txt /h/a.txt".to_string()]
        );
    }

    #[tokio::test]
    async fn move_returns_single_use_undo_token_for_reverse_move() {
        let sys = Arc::new(FakeSystem::default());
        let api = approval_api(sys.clone(), RecordingBiometric::new(true));
        let t = click(
            &api,
            "r1",
            json!({ "tool": "system.move", "params": { "from": "/h/a.txt", "to": "/h/b.txt" } }),
        );
        let moved = api
            .request(
                "system.move",
                json!({ "from": "/h/a.txt", "to": "/h/b.txt", "approval": t }),
            )
            .await
            .unwrap();
        assert_eq!(moved["movedPath"], json!("/h/b.txt"));
        let undo = moved["undoToken"].as_str().unwrap().to_string();

        // Le déplacement inverse exige ce jeton-là.
        assert_eq!(
            api.request(
                "system.move",
                json!({ "from": "/h/b.txt", "to": "/h/a.txt" })
            )
            .await
            .unwrap_err()
            .code,
            APPROVAL_REQUIRED
        );
        let back = json!({ "from": "/h/b.txt", "to": "/h/a.txt", "approval": undo });
        // L'annulation ne rend pas de nouveau jeton d'annulation.
        assert_eq!(
            api.request("system.move", back.clone()).await.unwrap(),
            json!({ "ok": true })
        );
        assert_eq!(
            api.request("system.move", back).await.unwrap_err().code,
            APPROVAL_REQUIRED
        );
        // Déplacement ordinaire dans les deux sens, jamais la restauration depuis la corbeille.
        assert_eq!(
            *sys.calls.lock().unwrap(),
            vec![
                "move /h/a.txt /h/b.txt".to_string(),
                "move /h/b.txt /h/a.txt".to_string()
            ]
        );
    }

    #[tokio::test]
    async fn move_undo_token_bound_to_moved_item_and_original_place() {
        let sys = Arc::new(FakeSystem::default());
        let api = approval_api(sys.clone(), RecordingBiometric::new(true));
        let mv = |api: &CoreApi, id: &str| {
            let t = click(
                api,
                id,
                json!({ "tool": "system.move", "params": { "from": "/h/a.txt", "to": "/h/b.txt" } }),
            );
            json!({ "from": "/h/a.txt", "to": "/h/b.txt", "approval": t })
        };
        let undo = api.request("system.move", mv(&api, "r1")).await.unwrap()["undoToken"].clone();
        // Vers un autre endroit que l'emplacement d'origine : refusé.
        assert_eq!(
            api.request(
                "system.move",
                json!({ "from": "/h/b.txt", "to": "/h/c.txt", "approval": undo })
            )
            .await
            .unwrap_err()
            .code,
            APPROVAL_REQUIRED
        );
        // L'élément déplacé a été remplacé par un autre sous le même nom : refusé.
        let undo = api.request("system.move", mv(&api, "r2")).await.unwrap()["undoToken"].clone();
        sys.inos.lock().unwrap().insert("/h/b.txt".into(), 2);
        assert_eq!(
            api.request(
                "system.move",
                json!({ "from": "/h/b.txt", "to": "/h/a.txt", "approval": undo })
            )
            .await
            .unwrap_err()
            .code,
            APPROVAL_REQUIRED
        );
    }

    #[tokio::test]
    async fn move_undo_token_only_if_landed_item_is_the_moved_one() {
        let sys = Arc::new(FakeSystem::default());
        let api = approval_api(sys.clone(), RecordingBiometric::new(true));
        let t = click(
            &api,
            "r1",
            json!({ "tool": "system.move", "params": { "from": "/h/a.txt", "to": "/h/b.txt" } }),
        );
        // Un autre élément occupe l'arrivée après le déplacement (course) : pas de jeton.
        sys.inos_after_move
            .lock()
            .unwrap()
            .insert("/h/b.txt".into(), 2);
        let moved = api
            .request(
                "system.move",
                json!({ "from": "/h/a.txt", "to": "/h/b.txt", "approval": t }),
            )
            .await
            .unwrap();
        assert_eq!(moved["movedPath"], json!("/h/b.txt"));
        assert!(moved.get("undoToken").is_none(), "{moved}");
    }

    #[tokio::test]
    async fn move_into_folder_reports_landed_path() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().to_str().unwrap().to_string();
        let t = click(
            &api,
            "r1",
            json!({ "tool": "system.move", "params": { "from": "/h/a.txt", "to": to } }),
        );
        let moved = api
            .request(
                "system.move",
                json!({ "from": "/h/a.txt", "to": to, "approval": t }),
            )
            .await
            .unwrap();
        assert_eq!(
            moved["movedPath"],
            json!(dir.path().join("a.txt").to_str().unwrap())
        );
    }

    #[tokio::test]
    async fn move_into_a_denied_folder_refused_at_move_time() {
        let sys = Arc::new(FakeSystem::default());
        let home = tempfile::tempdir().unwrap();
        let home_path = home.path().canonicalize().unwrap();
        std::fs::create_dir_all(home_path.join("Secret")).unwrap();
        let folders = Folders::new(
            None,
            Arc::new(ifa_platform::UnsupportedFolderWatcher),
            Some(home_path.clone()),
        );
        folders.set_denied_paths(&json!(["~/Secret"]));
        let api = approval_api(sys.clone(), RecordingBiometric::new(true)).with_folders(folders);
        let to = home_path.join("secret").to_str().unwrap().to_string();
        let t = click(
            &api,
            "r1",
            json!({ "tool": "system.move", "params": { "from": "/h/a.txt", "to": to } }),
        );
        let err = api
            .request(
                "system.move",
                json!({ "from": "/h/a.txt", "to": to, "approval": t }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, -32020);
        assert!(!sys
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("move")));
    }

    #[tokio::test]
    async fn click_token_for_move_refused_for_trash() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let t = click(
            &api,
            "r1",
            json!({ "tool": "system.move", "params": { "from": "/h/a.txt", "to": "/h/b" } }),
        );
        assert_eq!(
            api.request("system.trash", json!({ "path": "/h/a.txt", "approval": t }))
                .await
                .unwrap_err()
                .code,
            APPROVAL_REQUIRED
        );
    }

    #[tokio::test]
    async fn click_refused_late_unknown_or_unprotected_mints_nothing() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let seen = ui_events(&api);
        // Refus : pas de jeton.
        api.notify(
            "agent.event",
            confirm_event("r1", Some(trash_of("/h/a.txt"))),
        );
        assert_eq!(
            api.answer_confirm("r1", false).unwrap(),
            json!({ "requestId": "r1", "approved": false })
        );
        // Trop tard (au-delà des 60 s fixées par le cœur).
        api.notify(
            "agent.event",
            confirm_event("r2", Some(trash_of("/h/a.txt"))),
        );
        assert!(api
            .answer_confirm_at(
                "r2",
                true,
                std::time::Instant::now() + std::time::Duration::from_secs(61)
            )
            .is_err());
        // Close par le cerveau, puis cliquée.
        api.notify(
            "agent.event",
            confirm_event("r3", Some(trash_of("/h/a.txt"))),
        );
        api.notify(
            "agent.event",
            json!({ "kind": "confirm_closed", "turnId": "t1", "requestId": "r3", "outcome": "timeout" }),
        );
        assert!(api.answer_confirm_at("r3", true, later()).is_err());
        // Inconnue.
        assert!(api.answer_confirm_at("inconnue", true, later()).is_err());
        // Sans action protégée : approuvée, mais sans jeton.
        api.notify("agent.event", confirm_event("r4", None));
        assert_eq!(
            api.answer_confirm_at("r4", true, later()).unwrap(),
            json!({ "requestId": "r4", "approved": true })
        );
        assert_eq!(api.approvals_len(), 0);
        // Le texte du cerveau reste affiché quand aucune action protégée n'est en jeu.
        let last = seen
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|e| e["requestId"] == json!("r4"))
            .cloned();
        assert_eq!(last.unwrap()["summary"], json!("texte du cerveau"));
    }

    #[tokio::test]
    async fn confirm_texts_are_cleaned_and_bounded() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let seen = ui_events(&api);
        let mut ev = confirm_event("r1", None);
        // Bidi control, zero width, line break, then a brain card of 2200 characters in all.
        let tail = "x".repeat(protected::CARD_TEXT_MAX_CHARS - "Ouvrir fdp.exe".chars().count());
        ev["summary"] = json!(format!("Ouvrir \u{202E}fdp.exe\u{202C}\u{200B}\n{tail}"));
        ev["tool"] = json!("files\u{200B}_open\u{2066}");
        api.notify("agent.event", ev);
        let got = seen.lock().unwrap()[0].clone();
        let summary = got["summary"].as_str().unwrap();
        assert!(summary.starts_with("Ouvrir fdp.exe"));
        assert!(!summary
            .chars()
            .any(|c| c.is_control()
                || matches!(c as u32, 0x200B | 0x202A..=0x202E | 0x2066..=0x2069)));
        // A brain-written card is shown whole up to the card limit, never cut.
        assert_eq!(summary, format!("Ouvrir fdp.exe{tail}"));
        assert_eq!(got["tool"], json!("files_open"));
        // Longer than the card limit: bounded.
        let mut ev = confirm_event("r2", None);
        ev["summary"] = json!("y".repeat(protected::CARD_TEXT_MAX_CHARS + 50));
        api.notify("agent.event", ev);
        let got = seen.lock().unwrap()[1].clone();
        assert_eq!(
            got["summary"].as_str().unwrap().chars().count(),
            protected::CARD_TEXT_MAX_CHARS
        );
    }

    #[tokio::test]
    async fn brain_click_only_is_stored_and_never_lowered() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let seen = ui_events(&api);
        let mut ev = confirm_event("r1", None);
        ev["clickOnly"] = json!(true);
        api.notify("agent.event", ev);
        assert!(api.confirms().is_click_only("r1"));
        // The flag is the core's once stored: not relayed to the interface.
        assert!(seen.lock().unwrap()[0].get("clickOnly").is_none());
        // Anything but `true` leaves the card as the core decides (not click-only here).
        for (id, flag) in [("r2", json!(false)), ("r3", json!("true"))] {
            let mut ev = confirm_event(id, None);
            ev["clickOnly"] = flag;
            api.notify("agent.event", ev);
            assert!(!api.confirms().is_click_only(id));
        }
    }

    #[tokio::test]
    async fn duplicate_or_undescribable_confirm_is_dropped() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let seen = ui_events(&api);
        api.notify(
            "agent.event",
            confirm_event("r1", Some(trash_of("/h/a.txt"))),
        );
        // Même identifiant, autre action : ignorée, la première demande reste.
        api.notify(
            "agent.event",
            confirm_event("r1", Some(trash_of("/h/b.txt"))),
        );
        api.notify(
            "agent.event",
            confirm_event(
                "r2",
                Some(json!({ "tool": "system.open", "params": { "path": "/h/a" } })),
            ),
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
        let t = api.answer_confirm_at("r1", true, later()).unwrap()["approval"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            api.request("system.trash", json!({ "path": "/h/b.txt", "approval": t }))
                .await
                .unwrap_err()
                .code,
            APPROVAL_REQUIRED
        );
        assert!(api.answer_confirm_at("r2", true, later()).is_err());
    }

    #[tokio::test]
    async fn brain_cannot_mint_tokens() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        api.notify(
            "agent.event",
            confirm_event("r1", Some(trash_of("/h/a.txt"))),
        );
        // Le cerveau ne peut pas répondre lui-même à une confirmation.
        assert_eq!(
            api.request(
                "agent.confirm",
                json!({ "requestId": "r1", "approved": true })
            )
            .await
            .unwrap_err()
            .code,
            -32601
        );
        assert_eq!(api.approvals_len(), 0);
    }

    #[tokio::test]
    async fn other_agent_events_are_forwarded_untouched() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let seen = ui_events(&api);
        let ev = json!({ "kind": "text", "turnId": "t1", "delta": "bonjour" });
        api.notify("agent.event", ev.clone());
        assert_eq!(*seen.lock().unwrap(), vec![ev]);
    }

    /// Faux émetteur : chaque événement destiné à l'interface, avec son nom d'événement Tauri.
    fn emitted(api: &CoreApi) -> Arc<std::sync::Mutex<Vec<(&'static str, Value)>>> {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        api.set_ui_sink(Box::new(move |kind, ev| {
            sink.lock().unwrap().push((kind.event_name(), ev))
        }));
        seen
    }

    #[tokio::test]
    async fn approval_too_soon_after_display_is_refused_and_stays_pending() {
        use std::time::Duration;
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let t0 = Instant::now();
        api.notify(
            "agent.event",
            confirm_event("r1", Some(trash_of("/h/a.txt"))),
        );
        assert_eq!(
            api.answer_confirm_at("r1", true, t0 + Duration::from_millis(100)),
            Err("réponse trop rapide".to_string())
        );
        assert_eq!(api.approvals_len(), 0);
        // Toujours en attente : le clic d'après le délai émet le jeton.
        let answer = api
            .answer_confirm_at("r1", true, t0 + Duration::from_millis(800))
            .unwrap();
        assert!(answer["approval"].is_string());
        assert_eq!(api.approvals_len(), 1);
        // Un refus passe tout de suite, sans jeton.
        api.notify(
            "agent.event",
            confirm_event("r2", Some(trash_of("/h/b.txt"))),
        );
        let refused = api
            .answer_confirm_at("r2", false, Instant::now() + Duration::from_millis(50))
            .unwrap();
        assert_eq!(refused, json!({ "requestId": "r2", "approved": false }));
    }

    #[tokio::test]
    async fn agent_event_forwarded_verbatim() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let seen = emitted(&api);
        let events = [
            json!({ "kind": "state", "turnId": "t1", "state": "thinking" }),
            json!({ "kind": "route", "turnId": "t1", "role": "general", "provider": "deepseek",
                    "model": "m", "online": true, "reason": "classified" }),
            json!({ "kind": "done", "turnId": "t1", "text": "fini", "conversationId": "c",
                    "show": true, "speak": false }),
        ];
        for ev in &events {
            api.notify("agent.event", ev.clone());
        }
        let expected: Vec<_> = events.into_iter().map(|v| ("agent-event", v)).collect();
        assert_eq!(*seen.lock().unwrap(), expected);
    }

    #[tokio::test]
    async fn local_model_progress_relayed_to_ui() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let seen = emitted(&api);
        let progress = json!({ "id": "m", "state": "downloading", "receivedBytes": 10,
                               "totalBytes": 100 });
        api.notify("models.local.progress", progress.clone());
        // Une charge qui n'est pas un objet n'est pas relayée ; une autre notification non plus.
        api.notify("models.local.progress", json!("x"));
        api.notify("voice.unknown", json!({}));
        assert_eq!(
            *seen.lock().unwrap(),
            vec![("models-local-progress", progress)]
        );
    }

    #[tokio::test]
    async fn show_memory_checked_by_the_core() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let err = api
            .request(
                "ui.show_memory",
                json!({ "view": "graph", "focus": "x;rm" }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, -32602);
        // No windows plugged (no display yet): never opened.
        assert_eq!(
            api.request("ui.show_memory", json!({ "view": "graph" }))
                .await
                .unwrap(),
            json!({ "opened": false, "reason": "unavailable" })
        );

        struct Ui(std::sync::Mutex<Vec<crate::graph_cmd::ShowMemory>>);
        #[async_trait]
        impl crate::graph_cmd::MemoryUi for Ui {
            async fn show(&self, req: crate::graph_cmd::ShowMemory) -> Value {
                self.0.lock().unwrap().push(req);
                json!({ "opened": true, "reason": null })
            }
        }
        let ui = Arc::new(Ui(std::sync::Mutex::default()));
        api.set_memory_ui(ui.clone());
        api.request(
            "ui.show_memory",
            json!({ "view": "graph", "range": { "from": 1, "to": 2 } }),
        )
        .await
        .unwrap();
        assert_eq!(
            *ui.0.lock().unwrap(),
            vec![crate::graph_cmd::ShowMemory::Graph(Some(
                crate::graph_cmd::Focus::Range { from: 1, to: 2 }
            ))]
        );
    }

    #[tokio::test]
    async fn memory_changed_routed_to_memory_windows_only() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        api.set_ui_sink(Box::new(move |kind, ev| {
            sink.lock()
                .unwrap()
                .push((kind.event_name(), kind.windows(), ev))
        }));
        let changed =
            json!({ "kinds": ["fact"], "upserted": ["fact:1"], "deleted": [], "full": false });
        api.notify("memory.changed", changed.clone());
        api.notify("memory.changed", json!(["x"]));
        assert_eq!(
            *seen.lock().unwrap(),
            vec![("memory-changed", Some(&["memory", "graph"][..]), changed)]
        );
    }

    #[tokio::test]
    async fn orb_chip_routed_to_orb_only_and_cleaned() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        api.set_ui_sink(Box::new(move |kind, ev| {
            sink.lock()
                .unwrap()
                .push((kind.event_name(), kind.windows(), ev))
        }));
        api.notify(
            "orb.chip",
            json!({ "text": " Rangé dans \u{202e}Factures " }),
        );
        api.notify("orb.chip", json!({ "text": "  " }));
        api.notify("orb.chip", json!({ "text": 3 }));
        assert_eq!(
            *seen.lock().unwrap(),
            vec![(
                "orb-chip",
                Some(&["orb"][..]),
                json!({ "text": "Rangé dans Factures" })
            )]
        );
    }

    #[tokio::test]
    async fn memory_pressure_relayed_to_ui() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let seen = emitted(&api);
        let pressure = json!({ "state": "stalled", "reason": "disk", "freeDiskBytes": 1,
                               "dbBytes": 2, "minFreeBytes": 3, "maxDbBytes": null });
        api.notify("memory.pressure", pressure.clone());
        // Numbers only, as an object: anything else is dropped.
        api.notify("memory.pressure", json!("x"));
        assert_eq!(*seen.lock().unwrap(), vec![("memory-pressure", pressure)]);
    }

    #[tokio::test]
    async fn voice_stop_request_takes_stop_path() {
        let api = api_with(Arc::new(MemoryVault::new()));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        api.set_action_sink(Box::new(move |a| sink.lock().unwrap().push(a)));
        for method in ["voice.stop", "voice.listen", "ui.ask_open", "ui.panel_open"] {
            let res = api.request(method, json!({})).await.unwrap();
            assert_eq!(res, json!({ "ok": true }));
        }
        assert_eq!(
            *seen.lock().unwrap(),
            [
                BrainAction::Stop,
                BrainAction::Listen,
                BrainAction::AskOpen,
                BrainAction::PanelOpen
            ]
        );
    }

    #[test]
    fn voice_reply_goes_to_the_voice_only() {
        let api = api_with(Arc::new(MemoryVault::new()));
        let ui = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let sink = ui.clone();
        api.set_ui_sink(Box::new(move |kind, _| {
            sink.lock().unwrap().push(kind.event_name())
        }));
        let spoken = Arc::new(Mutex::new(Vec::<String>::new()));
        let said = spoken.clone();
        api.set_voice_sink(Box::new(move |text, _| {
            said.lock().unwrap().push(text.into())
        }));
        api.notify("voice.reply", json!({ "text": "Il fera beau." }));
        // Invalid payload: nothing is spoken.
        api.notify("voice.reply", json!({ "text": 3 }));
        api.notify("voice.reply", json!({}));
        assert_eq!(*spoken.lock().unwrap(), vec!["Il fera beau.".to_string()]);
        assert!(ui.lock().unwrap().is_empty());
    }

    fn spoken_with_listen(api: &CoreApi) -> Arc<Mutex<Vec<(String, bool)>>> {
        let spoken = Arc::new(Mutex::new(Vec::new()));
        let said = spoken.clone();
        api.set_voice_sink(Box::new(move |text, listen| {
            said.lock().unwrap().push((text.to_string(), listen))
        }));
        spoken
    }

    #[test]
    fn voice_reply_listens_after_only_when_the_core_can_tie_it() {
        let api = api_with(Arc::new(MemoryVault::new()));
        let spoken = spoken_with_listen(&api);
        let reply = |text: &str| json!({ "text": text, "listenAfter": true });
        // Nothing the core saw: spoken, microphone closed. A turn the brain started on its
        // own grants nothing either.
        api.notify("voice.reply", reply("a"));
        api.notify(
            "agent.event",
            json!({ "turnId": "t0", "kind": "state", "state": "thinking" }),
        );
        api.notify("voice.reply", reply("a2"));
        // Answer to the turn of an owner request.
        api.note_owner_input();
        api.notify(
            "agent.event",
            json!({ "turnId": "t1", "kind": "state", "state": "thinking" }),
        );
        api.notify("voice.reply", reply("b"));
        api.notify("voice.reply", json!({ "text": "c", "listenAfter": false }));
        // Do-not-disturb closes it, its end reopens it.
        api.notify(
            "daily.event",
            json!({ "kind": "dnd", "dnd": { "until": u64::MAX, "auto": null } }),
        );
        api.notify("voice.reply", reply("d"));
        api.notify(
            "daily.event",
            json!({ "kind": "dnd", "dnd": { "until": null, "auto": null } }),
        );
        api.notify("voice.reply", reply("e"));
        assert_eq!(
            *spoken.lock().unwrap(),
            vec![
                ("a".to_string(), false),
                ("a2".to_string(), false),
                ("b".to_string(), true),
                ("c".to_string(), false),
                ("d".to_string(), false),
                ("e".to_string(), true),
            ]
        );
    }

    #[test]
    fn window_opening_checks_dnd_again() {
        let api = api_with(Arc::new(MemoryVault::new()));
        assert!(api.may_open_listen_window());
        api.notify(
            "daily.event",
            json!({ "kind": "dnd", "dnd": { "until": u64::MAX, "auto": null } }),
        );
        assert!(!api.may_open_listen_window());
        api.notify(
            "daily.event",
            json!({ "kind": "dnd", "dnd": { "until": null, "auto": null } }),
        );
        assert!(api.may_open_listen_window());
    }

    #[test]
    fn reminder_questions_listen_after_within_the_cap() {
        let api = api_with(Arc::new(MemoryVault::new()));
        let spoken = spoken_with_listen(&api);
        api.notify(
            "daily.event",
            json!({ "kind": "dnd", "dnd": { "until": null, "auto": null } }),
        );
        let alert = json!({ "kind": "alert", "alert": { "id": "a1" } });
        for _ in 0..=crate::system_events::UNPROMPTED_CAP {
            api.notify("daily.event", alert.clone());
            api.notify(
                "voice.reply",
                json!({ "text": "C'est fait ?", "listenAfter": true }),
            );
        }
        let listens: Vec<bool> = spoken.lock().unwrap().iter().map(|s| s.1).collect();
        let mut want = vec![true; crate::system_events::UNPROMPTED_CAP];
        want.push(false);
        assert_eq!(listens, want);
    }

    #[test]
    fn daily_event_forwarded_verbatim() {
        let api = api_with(Arc::new(MemoryVault::new()));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        api.set_ui_sink(Box::new(move |kind, ev| {
            sink.lock().unwrap().push((kind, ev))
        }));
        let events = [
            json!({ "kind": "panel_changed" }),
            json!({ "kind": "alert", "alert": { "id": "a1", "title": "Appeler" } }),
            json!({ "kind": "recap_ready", "recapId": "r1" }),
        ];
        for ev in &events {
            api.notify("daily.event", ev.clone());
        }
        api.notify("daily.event", json!("not an object"));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), events.len());
        for ((kind, ev), want) in seen.iter().zip(&events) {
            assert_eq!(*kind, UiEvent::Daily);
            assert_eq!(ev, want);
        }
        assert_eq!(UiEvent::Daily.event_name(), "daily-event");
        assert_eq!(UiEvent::Daily.windows(), Some(&["panel", "alerts"][..]));
        assert_eq!(UiEvent::Agent.windows(), None);
    }

    #[tokio::test]
    async fn calendar_status_and_events_through_the_reader() {
        use ifa_platform::{CalEvent, CalendarAuth, FakeCalendar};
        const H: i64 = 3_600_000;
        let event = CalEvent {
            id: "e1".into(),
            title: "x".repeat(300),
            start: H,
            end: 2 * H,
            all_day: false,
            location: Some("Cotonou".into()),
            calendar: "Travail".into(),
        };
        // Not granted: status served, events refused without reaching the calendar.
        let pending = Arc::new(FakeCalendar::new(
            CalendarAuth::NotDetermined,
            vec![event.clone()],
        ));
        let api = api_with(Arc::new(MemoryVault::new())).with_calendar(pending.clone());
        assert_eq!(
            api.request("calendar.status", json!({})).await.unwrap(),
            json!({ "status": "not_determined" })
        );
        let err = api
            .request(
                "calendar.events",
                json!({ "from": 0, "to": 3 * H, "limit": 10 }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, PLATFORM_INVALID);
        assert_eq!(pending.api_calls(), 0);

        let granted = Arc::new(FakeCalendar::new(CalendarAuth::Granted, vec![event]));
        let api = api_with(Arc::new(MemoryVault::new())).with_calendar(granted.clone());
        // Over 8 days, unordered, or an unknown field: refused before any read.
        for params in [
            json!({ "from": 0, "to": 8 * 24 * H + 1, "limit": 10 }),
            json!({ "from": 5, "to": 1, "limit": 10 }),
            json!({ "from": 0, "to": H, "limit": 0 }),
            json!({ "from": 0, "to": H }),
        ] {
            assert!(
                api.request("calendar.events", params.clone())
                    .await
                    .is_err(),
                "{params}"
            );
        }
        assert_eq!(granted.api_calls(), 0);
        let got = api
            .request(
                "calendar.events",
                json!({ "from": 0, "to": 3 * H, "limit": 10 }),
            )
            .await
            .unwrap();
        let events = got["events"].as_array().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["title"].as_str().unwrap().chars().count(), 200);
        assert_eq!(events[0]["allDay"], json!(false));
        // Default core (tests and other platforms): unsupported, never a read.
        let plain = api_with(Arc::new(MemoryVault::new()));
        assert_eq!(
            plain.request("calendar.status", json!({})).await.unwrap(),
            json!({ "status": "unsupported" })
        );
    }

    #[tokio::test]
    async fn system_quiet_uses_fake_signals() {
        let signals = Arc::new(ifa_platform::FakeSignals::default());
        *signals.raw.lock().unwrap() = ifa_platform::QuietRaw {
            camera_running: true,
            running_bundles: vec!["com.loom.desktop".into(), "com.example.rec".into()],
            mic_in_use_by_other: Some(false),
            ..ifa_platform::QuietRaw::default()
        };
        let api_signals = signals.clone();
        let api = api_with(Arc::new(MemoryVault::new())).with_signals(signals);
        assert_eq!(
            api.request("system.quiet", json!({})).await.unwrap(),
            json!({
                "cameraInUse": true,
                "fullscreen": false,
                "recordingApp": "com.loom.desktop",
                "micInUseByOther": false
            })
        );
        assert!(api.quiet_blocks_listening_now());
        // The owner's list replaces the defaults; an invalid one falls back to them.
        api.set_quiet_apps(&json!(["com.example.rec"]));
        let q = api.request("system.quiet", json!({})).await.unwrap();
        assert_eq!(q["recordingApp"], json!("com.example.rec"));
        let long = format!("com.{}", "a".repeat(200));
        *api_signals.raw.lock().unwrap() = ifa_platform::QuietRaw {
            running_bundles: vec![long.clone()],
            ..ifa_platform::QuietRaw::default()
        };
        api.set_quiet_apps(&json!([long]));
        let q = api.request("system.quiet", json!({})).await.unwrap();
        assert_eq!(q["recordingApp"], json!(long[..120]));
        *api_signals.raw.lock().unwrap() = ifa_platform::QuietRaw {
            camera_running: true,
            running_bundles: vec!["com.loom.desktop".into(), "com.example.rec".into()],
            mic_in_use_by_other: Some(false),
            ..ifa_platform::QuietRaw::default()
        };
        api.set_quiet_apps(&json!(["bad id!"]));
        let q = api.request("system.quiet", json!({})).await.unwrap();
        assert_eq!(q["recordingApp"], json!("com.loom.desktop"));
        // Unsupported platform: never quiet.
        let plain = api_with(Arc::new(MemoryVault::new()));
        assert!(!plain.quiet_blocks_listening_now());
    }

    #[test]
    fn models_ready_restarts_the_voice() {
        let api = api_with(Arc::new(MemoryVault::new()));
        api.notify("voice.models_ready", json!({})); // nothing plugged in yet: ignored
        use std::sync::atomic::{AtomicUsize, Ordering};
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        api.set_models_ready_sink(Box::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }));
        api.notify("voice.models_ready", json!({}));
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn background_turn_runs_screen_sessions_only_and_is_never_relayed() {
        let api = api_with(Arc::new(MemoryVault::new()));
        let ui = Arc::new(Mutex::new(Vec::new()));
        {
            let ui = ui.clone();
            api.set_ui_sink(Box::new(move |_, ev| ui.lock().unwrap().push(ev)));
        }
        api.notify(
            "agent.background",
            json!({ "turnId": "auto-1", "active": true }),
        );
        // A screen session may start for it; it is not the owner's running turn (no card,
        // code request, grant creation or listening).
        assert_eq!(api.screen_turn().as_deref(), Some("auto-1"));
        assert_eq!(api.running_turn(), None);
        assert!(ui.lock().unwrap().is_empty());
        // An owner turn takes precedence.
        api.notify(
            "agent.event",
            json!({ "turnId": "t1", "kind": "state", "state": "routing" }),
        );
        assert_eq!(api.screen_turn().as_deref(), Some("t1"));
        api.notify(
            "agent.event",
            json!({ "turnId": "t1", "kind": "done", "text": "ok" }),
        );
        assert_eq!(api.screen_turn().as_deref(), Some("auto-1"));
        // Another turn's end changes nothing; its own end clears it, as does a brain restart.
        api.notify(
            "agent.background",
            json!({ "turnId": "auto-2", "active": false }),
        );
        assert_eq!(api.screen_turn().as_deref(), Some("auto-1"));
        api.notify(
            "agent.background",
            json!({ "turnId": "auto-1", "active": false }),
        );
        assert_eq!(api.screen_turn(), None);
        api.notify(
            "agent.background",
            json!({ "turnId": "auto-3", "active": true }),
        );
        api.reset_turns();
        assert_eq!(api.screen_turn(), None);
    }

    pub(crate) struct Idle(pub(crate) Option<f64>);
    impl ifa_platform::ActivityTracker for Idle {
        fn start(
            &self,
            _: Arc<dyn Fn(ifa_platform::FocusChange) + Send + Sync>,
            _: ifa_platform::TitleGate,
        ) -> ifa_platform::Result<Box<dyn ifa_platform::TrackerGuard>> {
            Err(ifa_platform::PlatformError::Unsupported)
        }
        fn idle_seconds(&self) -> Option<f64> {
            self.0
        }
    }

    /// A core whose idle time is `idle` and whose session reads `locked` (no event yet).
    fn api_with_presence(idle: Option<f64>, locked: Option<bool>) -> CoreApi {
        let signals = Arc::new(ifa_platform::FakeSignals::default());
        *signals.locked.lock().unwrap() = locked;
        let api = api_with(Arc::new(MemoryVault::new())).with_signals(signals);
        api.set_idle_source(Arc::new(Idle(idle)));
        api
    }

    #[tokio::test]
    async fn presence_reports_idle_time_and_lock() {
        // Unknown idle time: refused.
        let api = api_with(Arc::new(MemoryVault::new()));
        assert!(api.request("system.presence", json!({})).await.is_err());
        let api = api_with_presence(None, Some(false));
        assert!(api.request("system.presence", json!({})).await.is_err());
        let api = api_with_presence(Some(90.5), Some(false));
        assert_eq!(
            api.request("system.presence", json!({})).await.unwrap(),
            json!({ "idleMs": 90_500, "locked": false })
        );
        api.note_power(PowerEvent::Lock);
        assert_eq!(
            api.request("system.presence", json!({})).await.unwrap()["locked"],
            true
        );
        api.note_power(PowerEvent::Unlock);
        api.note_power(PowerEvent::Sleep);
        assert_eq!(
            api.request("system.presence", json!({})).await.unwrap()["locked"],
            true
        );
    }

    #[tokio::test]
    async fn lock_state_unknown_at_launch_reads_the_session_else_locked() {
        // No event since launch: the session says locked, or cannot say (locked).
        for read in [Some(true), None] {
            let api = api_with_presence(Some(600.0), read);
            assert_eq!(
                api.request("system.presence", json!({})).await.unwrap()["locked"],
                true
            );
        }
        let api = api_with_presence(Some(600.0), Some(false));
        assert_eq!(
            api.request("system.presence", json!({})).await.unwrap()["locked"],
            false
        );
        // An event says more than the launch read.
        api.note_power(PowerEvent::Lock);
        assert_eq!(
            api.request("system.presence", json!({})).await.unwrap()["locked"],
            true
        );
    }

    #[tokio::test]
    async fn automation_screen_session_needs_the_owner_away() {
        let reason = |e: InboundError| e.data.and_then(|d| d["reason"].as_str().map(String::from));
        let start = json!({ "turnId": "auto-1" });
        for (idle, locked, why) in [
            (None, Some(false), "owner_absent"),
            (Some(10.0), Some(false), "owner_absent"),
            (Some(600.0), Some(true), "locked"),
            (Some(600.0), None, "locked"),
        ] {
            let api = api_with_presence(idle, locked);
            api.notify(
                "agent.background",
                json!({ "turnId": "auto-1", "active": true }),
            );
            let e = api.request("screen.session.start", start.clone()).await;
            assert_eq!(reason(e.unwrap_err()).as_deref(), Some(why));
        }
        // Away from an unlocked Mac: the session goes on to the screen (unsupported here).
        let api = api_with_presence(Some(600.0), Some(false));
        api.notify(
            "agent.background",
            json!({ "turnId": "auto-1", "active": true }),
        );
        let e = api.request("screen.session.start", start).await;
        assert_ne!(reason(e.unwrap_err()).as_deref(), Some("owner_absent"));
        // The owner's own turn is never held back by presence; a locked Mac holds back any turn.
        for (locked, refused) in [
            (Some(false), None),
            (Some(true), Some("locked")),
            (None, Some("locked")),
        ] {
            let api = api_with_presence(Some(1.0), locked);
            api.notify(
                "agent.event",
                json!({ "turnId": "t1", "kind": "state", "state": "routing" }),
            );
            let e = api
                .request("screen.session.start", json!({ "turnId": "t1" }))
                .await;
            assert_eq!(reason(e.unwrap_err()).as_deref(), refused, "{locked:?}");
        }
        // Asleep: the same.
        let api = api_with_presence(Some(1.0), Some(false));
        api.note_power(PowerEvent::Sleep);
        api.notify(
            "agent.event",
            json!({ "turnId": "t1", "kind": "state", "state": "routing" }),
        );
        let e = api
            .request("screen.session.start", json!({ "turnId": "t1" }))
            .await;
        assert_eq!(reason(e.unwrap_err()).as_deref(), Some("locked"));
    }

    #[tokio::test]
    async fn lock_or_sleep_ends_the_running_screen_session() {
        for event in [PowerEvent::Lock, PowerEvent::Sleep] {
            let h = crate::screen_api::tests::harness();
            h.api.notify(
                "agent.event",
                json!({ "turnId": "t1", "kind": "state", "state": "routing" }),
            );
            let r = h
                .api
                .request("screen.session.start", json!({ "turnId": "t1" }))
                .await
                .unwrap();
            let session = r["sessionId"].as_str().unwrap().to_string();
            assert!(h.api.screen().is_live(&session));
            h.api.note_power(event);
            assert!(!h.api.screen().is_live(&session), "{event:?}");
        }
    }

    #[tokio::test]
    async fn owner_turn_ends_the_automation_session_and_never_takes_its_grant() {
        let h = crate::screen_api::tests::harness();
        h.api.set_idle_source(Arc::new(Idle(Some(600.0))));
        h.api.notify(
            "agent.background",
            json!({ "turnId": "auto-1", "active": true }),
        );
        let r = h
            .api
            .request(
                "screen.session.start",
                json!({ "turnId": "auto-1", "automation": { "automationId": "a1", "runId": "r1" } }),
            )
            .await
            .unwrap();
        let session = r["sessionId"].as_str().unwrap().to_string();
        assert!(h.api.screen().is_live(&session));
        // The owner speaks: their turn starts, the automation's session ends.
        h.api.notify(
            "agent.event",
            json!({ "turnId": "t1", "kind": "state", "state": "routing" }),
        );
        assert!(!h.api.screen().is_live(&session));
        // An automation run named in the owner's turn: refused.
        let e = h
            .api
            .request(
                "screen.session.start",
                json!({ "turnId": "t1", "automation": { "automationId": "a1", "runId": "r1" } }),
            )
            .await
            .unwrap_err();
        assert_eq!(e.code, -32602);
    }

    #[test]
    fn running_turn_follows_agent_events() {
        let api = api_with(Arc::new(MemoryVault::new()));
        let state =
            |turn: &str, state: &str| json!({ "turnId": turn, "kind": "state", "state": state });
        assert_eq!(api.running_turn(), None);
        api.notify("agent.event", state("t1", "routing"));
        assert_eq!(api.running_turn().as_deref(), Some("t1"));
        api.notify(
            "agent.event",
            json!({ "turnId": "t1", "kind": "text", "delta": "Il" }),
        );
        assert_eq!(api.running_turn().as_deref(), Some("t1"));
        api.notify(
            "agent.event",
            json!({ "turnId": "t1", "kind": "done", "text": "Il fait beau.", "conversationId": "c",
                    "show": true, "speak": true }),
        );
        assert_eq!(api.running_turn(), None);
        // A late event of a finished turn does not revive it.
        api.notify("agent.event", state("t1", "done"));
        assert_eq!(api.running_turn(), None);
        // A new turn replaces the old one; its error ends it.
        api.notify("agent.event", state("t2", "routing"));
        api.notify("agent.event", state("t3", "routing"));
        assert_eq!(api.running_turn().as_deref(), Some("t3"));
        api.notify(
            "agent.event",
            json!({ "turnId": "t2", "kind": "error", "code": "cancelled", "message": "x" }),
        );
        assert_eq!(api.running_turn().as_deref(), Some("t3"));
        api.notify(
            "agent.event",
            json!({ "turnId": "t3", "kind": "error", "code": "internal", "message": "x" }),
        );
        assert_eq!(api.running_turn(), None);
    }

    #[test]
    fn late_event_of_an_older_turn_never_looks_running() {
        let api = api_with(Arc::new(MemoryVault::new()));
        let state =
            |turn: &str, state: &str| json!({ "turnId": turn, "kind": "state", "state": state });
        api.notify("agent.event", state("t1", "routing"));
        api.notify("agent.event", state("t2", "routing"));
        api.notify(
            "agent.event",
            json!({ "turnId": "t2", "kind": "done", "text": "x", "conversationId": "c",
                    "show": true, "speak": true }),
        );
        assert_eq!(api.running_turn(), None);
        // t1 started before t2: its late events are ignored.
        api.notify("agent.event", state("t1", "thinking"));
        api.notify(
            "agent.event",
            json!({ "turnId": "t1", "kind": "text", "delta": "x" }),
        );
        assert_eq!(api.running_turn(), None);
        api.notify("agent.event", state("t3", "routing"));
        api.notify("agent.event", state("t1", "acting"));
        assert_eq!(api.running_turn().as_deref(), Some("t3"));
    }

    #[test]
    fn brain_not_ready_forgets_the_running_turn() {
        let api = api_with(Arc::new(MemoryVault::new()));
        api.notify(
            "agent.event",
            json!({ "turnId": "t1", "kind": "state", "state": "thinking" }),
        );
        assert_eq!(api.running_turn().as_deref(), Some("t1"));
        api.reset_turns();
        assert_eq!(api.running_turn(), None);
        // A late event of that turn does not revive it either.
        api.notify(
            "agent.event",
            json!({ "turnId": "t1", "kind": "text", "delta": "x" }),
        );
        assert_eq!(api.running_turn(), None);
    }

    async fn open_app(api: &CoreApi, name: &str) -> Result<Value, InboundError> {
        api.request(
            "system.open",
            json!({ "target": { "kind": "app", "name": name } }),
        )
        .await
    }

    #[tokio::test]
    async fn apps_resolve_returns_bundle() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        assert_eq!(
            api.request("apps.resolve", json!({ "name": "Terminal.app" }))
                .await
                .unwrap(),
            json!({ "bundleId": "com.apple.Terminal", "path": "/System/Applications/Utilities/Terminal.app" })
        );
        assert_eq!(
            api.request("apps.resolve", json!({ "name": "Inconnue" }))
                .await
                .unwrap_err()
                .code,
            PLATFORM_NOT_FOUND
        );
    }

    #[tokio::test]
    async fn app_open_refused_until_denylist_loaded() {
        let sys = Arc::new(FakeSystem::default());
        // Aucun fichier de liste : rien n'est ouvert (fermé par défaut).
        let api = approval_api(sys.clone(), RecordingBiometric::new(true));
        let err = open_app(&api, "Notes").await.unwrap_err();
        assert_eq!(err.code, APP_DENIED);
        assert!(err.message.contains("indisponible"), "{}", err.message);
        // Fichier corrompu : de même.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("denied-apps.json");
        std::fs::write(&file, "{ pas du json").unwrap();
        let api = approval_api(sys.clone(), RecordingBiometric::new(true))
            .with_denied_apps_file(file.clone());
        assert_eq!(open_app(&api, "Notes").await.unwrap_err().code, APP_DENIED);
        // Entrée qui n'est pas un identifiant de bundle : fichier invalide.
        std::fs::write(&file, r#"["Terminal"]"#).unwrap();
        let api = approval_api(sys.clone(), RecordingBiometric::new(true))
            .with_denied_apps_file(file.clone());
        assert_eq!(open_app(&api, "Notes").await.unwrap_err().code, APP_DENIED);
        assert!(sys.calls.lock().unwrap().is_empty());
        // Fichier absent (premier lancement) : liste vide, chargée.
        let api = approval_api(sys.clone(), RecordingBiometric::new(true))
            .with_denied_apps_file(dir.path().join("absent.json"));
        open_app(&api, "Notes").await.unwrap();
    }

    #[tokio::test]
    async fn denylist_saved_by_core_resolves_names_and_survives_restart() {
        let sys = Arc::new(FakeSystem::default());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("denied-apps.json");
        let api = approval_api(sys.clone(), RecordingBiometric::new(true))
            .with_denied_apps_file(file.clone());
        // Un nom est résolu en identifiant de bundle ; un nom inconnu fait échouer tout
        // l'enregistrement (jamais ignoré en silence).
        assert_eq!(
            api.save_denied_apps(vec!["Terminal".into(), "com.example.absente".into()])
                .await,
            Ok(vec![
                "com.apple.terminal".to_string(),
                "com.example.absente".to_string()
            ])
        );
        assert!(api.save_denied_apps(vec!["Inconnue".into()]).await.is_err());
        for name in ["Terminal", "com.apple.Terminal"] {
            assert_eq!(
                open_app(&api, name).await.unwrap_err().code,
                APP_DENIED,
                "{name}"
            );
        }
        // Un cerveau compromis n'a aucun moyen de vider la liste du cœur.
        for (method, params) in [
            (
                "settings.set",
                json!({ "key": "legba.denied_apps", "value": [] }),
            ),
            ("legba.denied_apps", json!({ "value": [] })),
        ] {
            assert_eq!(api.request(method, params).await.unwrap_err().code, -32601);
        }
        api.notify(
            "settings.changed",
            json!({ "key": "legba.denied_apps", "value": [] }),
        );
        assert_eq!(
            open_app(&api, "Terminal").await.unwrap_err().code,
            APP_DENIED
        );
        // Relance du cœur : la liste est relue depuis son propre fichier.
        let again = approval_api(sys.clone(), RecordingBiometric::new(true))
            .with_denied_apps_file(file.clone());
        assert_eq!(
            open_app(&again, "Terminal").await.unwrap_err().code,
            APP_DENIED
        );
        open_app(&again, "Notes").await.unwrap();
        assert_eq!(
            *sys.calls.lock().unwrap(),
            vec!["launch com.apple.Notes /System/Applications/Notes.app".to_string()]
        );
    }

    async fn open_path(api: &CoreApi, path: &str) -> Result<Value, InboundError> {
        api.request(
            "system.open",
            json!({ "target": { "kind": "path", "path": path } }),
        )
        .await
    }

    #[tokio::test]
    async fn path_open_reveals_when_validated_handler_is_denied() {
        let sys = Arc::new(FakeSystem::default());
        let api = platform_api(sys.clone(), Arc::new(FakeBiometric::new(true)));
        assert_eq!(
            open_path(&api, "/h/a.pdf").await.unwrap(),
            json!({ "ok": true, "revealed": false })
        );
        let denied = platform_api(sys.clone(), Arc::new(FakeBiometric::new(true)))
            .with_loaded_denylist(vec!["com.apple.preview".into()]);
        assert_eq!(
            open_path(&denied, "/h/a.pdf").await.unwrap(),
            json!({ "ok": true, "revealed": true })
        );
        // Liste indisponible : montré seulement (fermé par défaut).
        let unloaded = approval_api(sys.clone(), RecordingBiometric::new(true));
        assert_eq!(
            open_path(&unloaded, "/h/a.pdf").await.unwrap(),
            json!({ "ok": true, "revealed": true })
        );
        assert_eq!(
            *sys.calls.lock().unwrap(),
            vec![
                "open_path /h/a.pdf []".to_string(),
                "open_path /h/a.pdf [\"com.apple.preview\"]".to_string(),
                "open Reveal { path: \"/h/a.pdf\" }".to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn app_open_launches_the_bundle_checked_against_the_denylist() {
        let sys = Arc::new(FakeSystem::default());
        let api = platform_api(sys.clone(), Arc::new(FakeBiometric::new(true)));
        open_app(&api, "Notes").await.unwrap();
        // Un seul nom résolu : l'application vérifiée est celle qui est lancée.
        assert_eq!(sys.resolves.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            *sys.calls.lock().unwrap(),
            vec!["launch com.apple.Notes /System/Applications/Notes.app".to_string()]
        );
    }

    #[tokio::test]
    async fn denylist_save_without_file_is_refused() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        assert!(api
            .save_denied_apps(vec!["com.apple.Terminal".into()])
            .await
            .is_err());
    }

    #[test]
    fn set_refuses_unknown_provider_and_bad_key() {
        let vault = MemoryVault::new();
        assert!(set_provider_key(&vault, "db-key", "sk-abcdefgh").is_err());
        assert!(set_provider_key(&vault, "openai", "x").is_err());
        assert!(delete_provider_key(&vault, "../x").is_err());
        assert_eq!(vault.get("db-key"), Ok(None));
    }
}
