//! Dictation everywhere: hold the dictation key (right ⌘ on a Mac, right Ctrl on Windows), speak,
//! release; the words are written into the app in front. Key → the voice engine's microphone
//! (no second stream, no wake word, no voiceprint: the key press is the owner's act) → Parakeet
//! (whisper when the « Dictée et réunions » pack is not installed) → the owner's text rules with
//! the app's style → paste, the clipboard restored.
//!
//! Privacy: the dictated text stays in this process. It never reaches the agent, a log, the
//! memory or an event (the band gets phases only); it goes to the brain only when the owner turned
//! on the brain's clean-up (`polish`, off by default; A6 routes it under the `dictation` source's
//! local/online policy). The last text is kept in RAM (zeroized) for « Coller à nouveau » and the
//! band's « Copier », and dropped when the session locks or the Mac sleeps. Stats are counts only.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{select, unbounded, Receiver, Sender};
use ifa_dictation::keys::{listen, Action, DictKey, KeyEv, KeyListener, KeyMachine, KeyTiming};
use ifa_dictation::paste::{CopyReason, PasteOpts, PasteOutcome, PasteQueue};
use ifa_dictation::stats::{word_count, Stats};
use ifa_dictation::text::{apply, Style, TextRules};
use ifa_voice::{Earcon, VoiceError, SAMPLE_RATE};
use serde::Deserialize;
use serde_json::{json, Value};
use zeroize::Zeroizing;

pub use crate::voice::DictationRefused;

/// Setting holding [`DictationConfig`] (written by the settings window).
pub const CONFIG_KEY: &str = "dictation.config";
/// Longest wait for the brain's clean-up before the deterministic text is pasted.
pub const POLISH_DEADLINE: Duration = Duration::from_millis(2500);
/// Longest wait for the engine to hand the audio over (it may be finishing a transcription).
const AUDIO_WAIT: Duration = Duration::from_secs(10);
/// Under this much audio the key was only held: nothing is transcribed.
const MIN_SAMPLES: usize = SAMPLE_RATE as usize * 3 / 10;
/// The recogniser is freed after this long without a dictation.
const IDLE_UNLOAD: Duration = Duration::from_secs(300);
/// How long the band keeps « Copier » / an error.
const COPY_TTL_MS: u64 = 15_000;
const ERROR_TTL_MS: u64 = 4_000;
/// « Coller à nouveau », registered only while a last text exists.
pub const REPASTE_SHORTCUT: &str = "Control+Super+V";
/// Apps where a line break would run a command: text goes in on one line, never with Enter.
pub const TERMINAL_APPS: [&str; 9] = [
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "dev.warp.Warp-Stable",
    "com.mitchellh.ghostty",
    "WindowsTerminal.exe",
    "powershell.exe",
    "pwsh.exe",
    "cmd.exe",
    "wt.exe",
];

pub fn is_terminal(app: Option<&str>) -> bool {
    app.is_some_and(|a| TERMINAL_APPS.iter().any(|t| t.eq_ignore_ascii_case(a)))
}

/// The owner's dictation settings (`dictation.config`, camelCase; missing fields default).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DictationConfig {
    pub enabled: bool,
    pub key: DictKey,
    /// Recognition language ("fr", "en"; Parakeet detects it itself).
    pub lang: String,
    pub rules: TextRules,
    /// Let the brain clean up the « soigné » style (A6); off: everything stays on this computer.
    pub polish: bool,
}

impl Default for DictationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            key: DictKey::default_for_os(),
            lang: "fr".into(),
            rules: TextRules::default(),
            polish: false,
        }
    }
}

impl DictationConfig {
    /// The stored value; anything unreadable is the default (never an error to the owner).
    pub fn from_setting(value: &Value) -> Self {
        serde_json::from_value(value.clone()).unwrap_or_default()
    }
}

/// What the band shows of a dictation (`band-event`, kind `dictation`): never its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Listening,
    Transcribing,
    Pasted,
    /// Not pasted, kept for « Copier »: why (`secure`, `noField`, `focusChanged`, `notTypable`,
    /// `noRead`, `failed`).
    Copied(&'static str),
    Cancelled,
    /// `mic`, `micPermission`, `asr`.
    Error(&'static str),
}

/// The band event of `phase`.
pub fn band_event(phase: Phase) -> Value {
    let start = |phase: &str, reason: Option<&str>, ttl: Option<u64>| {
        let mut ev = json!({ "type": "start", "kind": "dictation", "data": { "phase": phase } });
        if let Some(r) = reason {
            ev["data"]["reason"] = r.into();
        }
        if let Some(ttl) = ttl {
            ev["ttlMs"] = ttl.into();
        }
        ev
    };
    match phase {
        Phase::Listening => start("listening", None, None),
        Phase::Transcribing => start("transcribing", None, None),
        Phase::Copied(r) => start("copied", Some(r), Some(COPY_TTL_MS)),
        Phase::Error(r) => start("error", Some(r), Some(ERROR_TTL_MS)),
        Phase::Pasted | Phase::Cancelled => json!({ "type": "end", "kind": "dictation" }),
    }
}

pub fn copy_reason(r: CopyReason) -> &'static str {
    match r {
        CopyReason::SecureInput | CopyReason::SecureField => "secure",
        CopyReason::NoFocusedField | CopyReason::UnknownField => "noField",
        CopyReason::FocusChanged => "focusChanged",
        CopyReason::NotTypable => "notTypable",
        CopyReason::NoRead => "noRead",
    }
}

/// Everything the service does outside itself (the app; fakes in tests).
pub trait Deps: Send + Sync {
    /// Starts recording on the voice engine's microphone; `Err` when the voice is disabled.
    fn begin(&self) -> Result<(), DictationRefused>;
    /// Ends it; the audio arrives on the receiver.
    fn end(&self) -> Receiver<Result<Vec<f32>, VoiceError>>;
    fn cancel(&self);
    fn band(&self, ev: Value);
    fn earcon(&self, kind: Earcon);
    /// Bundle id (macOS) or exe name (Windows) of the app in front.
    fn front_app(&self) -> Option<String>;
    fn paste(&self, text: String) -> PasteOutcome;
    fn copy(&self, text: &str) -> Result<(), String>;
    /// The brain's clean-up within `deadline`; `None` when late or failed.
    fn polish(
        &self,
        text: &str,
        lang: &str,
        app: Option<&str>,
        deadline: Duration,
    ) -> Option<String>;
    fn record_stats(&self, words: u64, seconds: f64);
    /// « Coller à nouveau » on (a last text exists) or off.
    fn set_repaste(&self, on: bool);
}

/// The recogniser (Parakeet or whisper in the app; a fake in tests).
pub trait Recognizer: Send {
    fn text(&mut self, pcm: &[f32], lang: &str) -> Result<String, String>;
    fn unload_if_idle(&mut self, _idle: Duration) {}
}

/// The last dictation, RAM only: the recogniser's words (re-shaped for the app in front at
/// « Coller à nouveau ») and what was pasted (« Copier »).
pub struct LastText {
    raw: Zeroizing<String>,
    pasted: Zeroizing<String>,
}

type Last = Arc<Mutex<Option<LastText>>>;

/// The owner's rules with `app`'s style; in a terminal, one line (a line break would run what
/// precedes it, never Enter).
fn shape(raw: &str, cfg: &DictationConfig, app: Option<&str>) -> (Zeroizing<String>, Style) {
    let style = cfg.rules.style_for(app);
    let text = Zeroizing::new(apply(raw, &cfg.lang, &cfg.rules, style));
    if is_terminal(app) {
        return (
            Zeroizing::new(text.split_whitespace().collect::<Vec<_>>().join(" ")),
            style,
        );
    }
    (text, style)
}

/// The band's phase after a paste.
fn pasted_phase(outcome: PasteOutcome) -> Phase {
    match outcome {
        PasteOutcome::Pasted { .. } | PasteOutcome::Typed => Phase::Pasted,
        PasteOutcome::CopiedOnly(r) => Phase::Copied(copy_reason(r)),
        PasteOutcome::Failed(e) => {
            log::warn!("dictation not pasted: {e}");
            Phase::Copied("failed")
        }
    }
}

/// From the recogniser's words to what is pasted, then the band's phase. Returns what is kept
/// for « Copier » and « Coller à nouveau ».
pub fn finish(
    deps: &dyn Deps,
    asr: &mut dyn Recognizer,
    cfg: &DictationConfig,
    pcm: &[f32],
    app: Option<&str>,
) -> Option<LastText> {
    if pcm.len() < MIN_SAMPLES {
        deps.band(band_event(Phase::Cancelled));
        return None;
    }
    let raw = match asr.text(pcm, &cfg.lang) {
        Ok(t) => Zeroizing::new(t),
        Err(e) => {
            log::warn!("dictation not transcribed: {e}");
            deps.band(band_event(Phase::Error("asr")));
            return None;
        }
    };
    let (mut text, style) = shape(&raw, cfg, app);
    if cfg.polish && style == Style::Polished && !is_terminal(app) {
        if let Some(p) = deps.polish(&text, &cfg.lang, app, POLISH_DEADLINE) {
            if !p.trim().is_empty() {
                text = Zeroizing::new(p);
            }
        }
    }
    if text.trim().is_empty() {
        deps.band(band_event(Phase::Cancelled));
        return None;
    }
    deps.band(band_event(pasted_phase(deps.paste(text.to_string()))));
    deps.record_stats(
        word_count(&text) as u64,
        pcm.len() as f64 / f64::from(SAMPLE_RATE),
    );
    Some(LastText { raw, pasted: text })
}

/// Work for the transcription thread (one dictation at a time, in order).
struct Job {
    audio: Receiver<Result<Vec<f32>, VoiceError>>,
    app: Option<String>,
    cfg: Arc<DictationConfig>,
}

fn work(deps: Arc<dyn Deps>, mut asr: Box<dyn Recognizer>, jobs: Receiver<Job>, last: Last) {
    loop {
        let job = match jobs.recv_timeout(IDLE_UNLOAD) {
            Ok(job) => job,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                asr.unload_if_idle(IDLE_UNLOAD);
                continue;
            }
            Err(_) => return,
        };
        let pcm = match job.audio.recv_timeout(AUDIO_WAIT) {
            Ok(Ok(pcm)) => Zeroizing::new(pcm),
            Ok(Err(e)) => {
                log::warn!("dictation not recorded: {e}");
                deps.band(band_event(Phase::Error("mic")));
                continue;
            }
            Err(_) => {
                log::warn!("dictation audio not handed over");
                deps.band(band_event(Phase::Error("mic")));
                continue;
            }
        };
        if let Some(text) = finish(
            deps.as_ref(),
            asr.as_mut(),
            &job.cfg,
            &pcm,
            job.app.as_deref(),
        ) {
            *last.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
            deps.set_repaste(true);
        }
    }
}

/// The key side: the key machine and what each of its actions starts.
pub struct Session {
    cfg: Arc<DictationConfig>,
    keys: KeyMachine,
    recording: bool,
    deps: Arc<dyn Deps>,
    jobs: Sender<Job>,
    last: Last,
}

impl Session {
    /// Starts the transcription thread.
    pub fn new(deps: Arc<dyn Deps>, asr: Box<dyn Recognizer>) -> Self {
        let (jobs, rx) = unbounded();
        let last: Last = Arc::default();
        let (d, l) = (deps.clone(), last.clone());
        std::thread::Builder::new()
            .name("ifa-dictation".into())
            .spawn(move || work(d, asr, rx, l))
            .expect("dictation thread");
        Self {
            cfg: Arc::new(DictationConfig::default()),
            keys: KeyMachine::new(KeyTiming::default()),
            recording: false,
            deps,
            jobs,
            last,
        }
    }

    pub fn config(&self) -> &DictationConfig {
        &self.cfg
    }

    pub fn set_config(&mut self, cfg: DictationConfig) {
        if !cfg.enabled {
            self.cancel();
        }
        self.cfg = Arc::new(cfg);
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.keys.deadline()
    }

    pub fn key(&mut self, ev: KeyEv, at: Instant) {
        if let Some(a) = self.keys.on(ev, at) {
            self.act(a);
        }
    }

    pub fn tick(&mut self, at: Instant) {
        if let Some(a) = self.keys.tick(at) {
            self.act(a);
        }
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::Start { .. } => {
                if !self.cfg.enabled {
                    self.keys.reset();
                    return;
                }
                if let Err(e) = self.deps.begin() {
                    log::info!("dictation unavailable: {e}");
                    self.keys.reset();
                    let reason = match e {
                        // Allowed only by the owner, in Réglages › Autorisations: never asked here.
                        DictationRefused::MicNotAllowed => "micPermission",
                        DictationRefused::Unavailable(_) => "mic",
                    };
                    self.deps.band(band_event(Phase::Error(reason)));
                    return;
                }
                self.recording = true;
                self.deps.earcon(Earcon::Listen);
                self.deps.band(band_event(Phase::Listening));
            }
            Action::Stop if self.recording => {
                self.recording = false;
                // The app the owner dictated into, read when the key goes up.
                let app = self.deps.front_app();
                let audio = self.deps.end();
                self.deps.band(band_event(Phase::Transcribing));
                let _ = self.jobs.send(Job {
                    audio,
                    app,
                    cfg: self.cfg.clone(),
                });
            }
            Action::Cancel => self.cancel(),
            Action::Stop => {}
        }
    }

    fn cancel(&mut self) {
        self.keys.reset();
        if std::mem::take(&mut self.recording) {
            self.deps.cancel();
            self.deps.earcon(Earcon::Stop);
            self.deps.band(band_event(Phase::Cancelled));
        }
    }

    /// The band's « Copier ».
    pub fn copy_last(&self) {
        let last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(last) = last.as_ref() {
            if let Err(e) = self.deps.copy(&last.pasted) {
                log::warn!("dictation not copied: {e}");
            }
        }
        self.deps.band(band_event(Phase::Cancelled));
    }

    /// « Coller à nouveau »: the last words shaped again for the app in front now (its style,
    /// one line in a terminal); the paste itself refuses secure and unknown fields. No brain.
    pub fn repaste_last(&self) {
        let raw = self
            .last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|l| l.raw.clone());
        let Some(raw) = raw else { return };
        let app = self.deps.front_app();
        let (text, _) = shape(&raw, &self.cfg, app.as_deref());
        if text.trim().is_empty() {
            return;
        }
        let phase = pasted_phase(self.deps.paste(text.to_string()));
        if phase != Phase::Pasted {
            self.deps.band(band_event(phase));
        }
    }

    /// Session locked or Mac asleep: the last text is forgotten.
    pub fn forget_last(&self) {
        if self
            .last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .is_some()
        {
            self.deps.set_repaste(false);
        }
    }
}

// --- the service in the app -------------------------------------------------------------------

enum Msg {
    Config(DictationConfig),
    Copy,
    Repaste,
    Forget,
}

/// Managed state: messages to the service thread.
pub struct DictationService(Sender<Msg>);

impl DictationService {
    pub fn start(app: &tauri::AppHandle) -> Self {
        let (tx, rx) = unbounded();
        let deps: Arc<dyn Deps> = Arc::new(app_deps::AppDeps::new(app));
        let asr = Box::new(app_deps::AppAsr::new(app));
        std::thread::Builder::new()
            .name("ifa-dictation-keys".into())
            .spawn(move || run(Session::new(deps, asr), rx))
            .expect("dictation key thread");
        // The band's « Copier ».
        let copy = tx.clone();
        tauri::Listener::listen_any(app, crate::band::BAND_ACTION_EVENT, move |e| {
            if let Ok(v) = serde_json::from_str::<Value>(e.payload()) {
                if v["kind"] == "dictation" && v["action"] == "copy" {
                    let _ = copy.send(Msg::Copy);
                }
            }
        });
        Self(tx)
    }

    pub fn set_config(&self, c: DictationConfig) {
        let _ = self.0.send(Msg::Config(c));
    }
    pub fn copy_last(&self) {
        let _ = self.0.send(Msg::Copy);
    }
    pub fn repaste_last(&self) {
        let _ = self.0.send(Msg::Repaste);
    }
    pub fn forget_last(&self) {
        let _ = self.0.send(Msg::Forget);
    }
}

fn run(mut session: Session, msgs: Receiver<Msg>) {
    let (key_tx, key_rx) = crossbeam_channel::bounded::<(KeyEv, Instant)>(64);
    let mut listener: Option<(DictKey, KeyListener)> = None;
    loop {
        let wait = session
            .deadline()
            .map_or(crossbeam_channel::never(), crossbeam_channel::at);
        select! {
            recv(msgs) -> m => match m {
                Ok(Msg::Config(c)) => {
                    let wanted = c.enabled.then_some(c.key);
                    if listener.as_ref().map(|l| l.0) != wanted {
                        listener = None;
                        if let Some(key) = wanted {
                            match listen(key, key_tx.clone()) {
                                Ok(l) => listener = Some((key, l)),
                                Err(e) => log::info!("dictation key not listened to: {e}"),
                            }
                        }
                    }
                    session.set_config(c);
                }
                Ok(Msg::Copy) => session.copy_last(),
                Ok(Msg::Repaste) => session.repaste_last(),
                Ok(Msg::Forget) => session.forget_last(),
                Err(_) => return,
            },
            recv(key_rx) -> k => if let Ok((ev, at)) = k { session.key(ev, at) },
            recv(wait) -> _ => session.tick(Instant::now()),
        }
    }
}

/// Reads `dictation.config` from the brain and applies it (brain ready, setting saved).
pub async fn sync(app: tauri::AppHandle) {
    use tauri::Manager;
    let Some(supervisor) = app.try_state::<crate::brain::Supervisor>() else {
        return;
    };
    let value = match supervisor
        .call("settings.get", json!({ "key": CONFIG_KEY }))
        .await
    {
        Ok(r) => r.get("value").cloned().unwrap_or(Value::Null),
        Err(e) => {
            log::warn!("dictation settings not read: {e}");
            return;
        }
    };
    if let Some(service) = app.try_state::<DictationService>() {
        service.set_config(DictationConfig::from_setting(&value));
    }
}

/// Local calendar day "YYYY-MM-DD" of `now_ms` (the stats' key).
pub fn local_day(now_ms: u64) -> String {
    #[cfg(unix)]
    {
        let secs = (now_ms / 1000) as libc::time_t;
        // SAFETY: plain C struct owned here; `localtime_r` only writes into it.
        unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            if !libc::localtime_r(&secs, &mut tm).is_null() {
                return format!(
                    "{:04}-{:02}-{:02}",
                    tm.tm_year + 1900,
                    tm.tm_mon + 1,
                    tm.tm_mday
                );
            }
        }
    }
    // shortcut: UTC where the C clock is missing or fails, until the Windows build needs local days.
    let days = (now_ms / 86_400_000) as i64 + 719_468;
    let (era, doe) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

mod app_deps {
    use super::*;
    use crate::brain::Supervisor;
    use ifa_voice::{
        default_asr, verified_whispers, AsrModel, Lang, ModelPaths, Parakeet, Stt, TimedTranscriber,
    };
    use tauri::{AppHandle, Manager};
    use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

    pub struct AppDeps {
        app: AppHandle,
        paste: PasteQueue,
        stats: Option<PathBuf>,
        /// One stats write at a time.
        stats_lock: Mutex<()>,
    }

    impl AppDeps {
        pub fn new(app: &AppHandle) -> Self {
            Self {
                app: app.clone(),
                paste: PasteQueue::system(),
                stats: app
                    .path()
                    .app_data_dir()
                    .ok()
                    .map(|d| d.join("dictation-stats.json")),
                stats_lock: Mutex::new(()),
            }
        }

        fn hub(&self) -> Option<tauri::State<'_, crate::voice::VoiceHub>> {
            self.app.try_state::<crate::voice::VoiceHub>()
        }
    }

    impl Deps for AppDeps {
        fn begin(&self) -> Result<(), DictationRefused> {
            self.hub()
                .ok_or_else(|| DictationRefused::Unavailable("voix absente".into()))?
                .dictation_begin()
        }
        fn end(&self) -> Receiver<Result<Vec<f32>, VoiceError>> {
            match self.hub() {
                Some(hub) => hub.dictation_end(),
                None => crossbeam_channel::bounded(1).1,
            }
        }
        fn cancel(&self) {
            if let Some(hub) = self.hub() {
                hub.dictation_cancel();
            }
        }
        fn band(&self, ev: Value) {
            crate::band::band_show(&self.app, ev);
        }
        fn earcon(&self, kind: Earcon) {
            if let Some(hub) = self.hub() {
                hub.chime(ifa_voice::earcon(kind, SAMPLE_RATE));
            }
        }
        fn front_app(&self) -> Option<String> {
            let front = ifa_screen::default_windows().frontmost().ok()??;
            front
                .bundle_id
                .or(Some(front.name))
                .filter(|s| !s.is_empty())
        }
        fn paste(&self, text: String) -> PasteOutcome {
            self.paste.paste(text, PasteOpts::default())
        }
        fn copy(&self, text: &str) -> Result<(), String> {
            self.paste.copy(text)
        }
        fn polish(
            &self,
            text: &str,
            lang: &str,
            app: Option<&str>,
            deadline: Duration,
        ) -> Option<String> {
            let supervisor = self.app.try_state::<Supervisor>()?;
            let params = json!({ "text": text, "lang": lang, "app": app, "style": "polished" });
            let call = supervisor.call("dictation.polish", params);
            let r = tauri::async_runtime::block_on(tokio::time::timeout(deadline, call));
            match r {
                Ok(Ok(v)) => v.get("text").and_then(Value::as_str).map(str::to_owned),
                Ok(Err(e)) => {
                    log::info!("dictation clean-up failed: {e}");
                    None
                }
                Err(_) => {
                    log::info!("dictation clean-up late");
                    None
                }
            }
        }
        fn record_stats(&self, words: u64, seconds: f64) {
            let Some(path) = &self.stats else { return };
            let _one = self.stats_lock.lock().unwrap_or_else(|e| e.into_inner());
            // A corrupt file is left alone (never overwritten blindly).
            match Stats::load(path) {
                Ok(mut stats) => {
                    stats.record(words, seconds, &local_day(crate::system_events::now_ms()));
                    if let Err(e) = stats.save(path) {
                        log::warn!("dictation stats not saved: {e}");
                    }
                }
                Err(e) => log::warn!("dictation stats unreadable: {e}"),
            }
        }
        fn set_repaste(&self, on: bool) {
            let Ok(shortcut) = crate::agent::parse_shortcut(REPASTE_SHORTCUT) else {
                return;
            };
            let gs = self.app.global_shortcut();
            if !on {
                let _ = gs.unregister(shortcut);
                return;
            }
            if gs.is_registered(shortcut) {
                return;
            }
            let handler =
                |app: &AppHandle,
                 _: &tauri_plugin_global_shortcut::Shortcut,
                 ev: tauri_plugin_global_shortcut::ShortcutEvent| {
                    if ev.state == ShortcutState::Pressed {
                        if let Some(s) = app.try_state::<DictationService>() {
                            s.repaste_last();
                        }
                    }
                };
            if let Err(e) = gs.on_shortcut(shortcut, handler) {
                log::info!("re-paste shortcut not registered: {e}");
            }
        }
    }

    /// Parakeet when its four files are there, else the first verified whisper; each loaded on
    /// the first dictation and freed after [`IDLE_UNLOAD`].
    pub struct AppAsr {
        paths: ModelPaths,
        parakeet: Option<Parakeet>,
        whisper: Option<Stt>,
    }

    impl AppAsr {
        pub fn new(app: &AppHandle) -> Self {
            let dir = app
                .path()
                .app_data_dir()
                .map(|d| crate::voice::models_dir(&d))
                .unwrap_or_default();
            Self {
                paths: ModelPaths { dir },
                parakeet: None,
                whisper: None,
            }
        }
    }

    fn threads() -> u32 {
        std::thread::available_parallelism()
            .map(|n| n.get().saturating_sub(1).clamp(1, 4) as u32)
            .unwrap_or(2)
    }

    impl Recognizer for AppAsr {
        fn text(&mut self, pcm: &[f32], lang: &str) -> Result<String, String> {
            let present = self.paths.parakeet().iter().all(|p| p.is_file());
            let available: &[AsrModel] = if present {
                &[AsrModel::ParakeetV3]
            } else {
                &[]
            };
            let lang = match lang {
                "en" => Lang::En,
                "fr" => Lang::Fr,
                _ => Lang::Auto,
            };
            let words = if default_asr(false, 0, available) == AsrModel::ParakeetV3 {
                let paths = &self.paths;
                self.parakeet
                    .get_or_insert_with(|| Parakeet::new(paths, threads()))
                    .transcribe_timed(pcm, lang)
            } else {
                if self.whisper.is_none() {
                    let size = verified_whispers(&self.paths).map_err(|e| e.to_string())?[0];
                    self.whisper = Some(Stt::new(&self.paths, size, threads()));
                }
                self.whisper
                    .as_mut()
                    .expect("set above")
                    .transcribe_timed(pcm, lang)
            }
            .map_err(|e| e.to_string())?;
            Ok(words
                .iter()
                .map(|w| w.text.trim())
                .filter(|w| !w.is_empty())
                .collect::<Vec<_>>()
                .join(" "))
        }

        fn unload_if_idle(&mut self, idle: Duration) {
            if let Some(p) = &mut self.parakeet {
                p.unload_if_idle(idle);
            }
            if let Some(w) = &mut self.whisper {
                TimedTranscriber::unload_if_idle(w, idle);
            }
        }
    }
}

#[cfg(test)]
mod tests;
