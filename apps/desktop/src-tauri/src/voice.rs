//! Voix d'Ifa dans l'app : moteur vocal, autorisation du micro, enrôlement et calibration,
//! réglages, salut au démarrage, pousser-pour-parler.
//!
//! # Fils
//!
//! Aucune opération qui attend le moteur n'a lieu sur le fil principal (macOS y livre les
//! tampons de synthèse : l'attendre là bloquerait la voix et l'interface). Le démarrage, l'arrêt
//! ([`VoiceEngine::shutdown`] attend le fil du moteur), le préchauffage de la voix et
//! l'enrôlement passent par le fil de contrôle `ifa-voice-control`. Les commandes Tauri ne font
//! qu'y poster une tâche ; celles qui rendent un résultat l'attendent de façon asynchrone.
//!
//! # Désactivations
//!
//! - modèles absents de `<données de l'app>/models` → `Disabled(ModelsMissing)` ; le moteur
//!   tourne sourd pour que la voix d'Ifa reste disponible (bouton « Tester ») ;
//! - pas d'empreinte → `Disabled(NotEnrolled)` : le micro n'est pas ouvert ;
//! - micro refusé, restreint ou absent → `Disabled(MicUnavailable)`. L'autorisation est lue
//!   explicitement (un micro refusé livre des zéros sans erreur). Refusé ou restreint : pas de
//!   nouvel essai automatique, seulement sur le bouton « Réessayer le micro ».
//! - micro autorisé mais perdu (périphérique débranché, flux figé après une veille…) → jusqu'à
//!   trois réouvertures automatiques espacées ([`MicRetryCfg`] : 1 s, 3 s, 10 s), sans jamais
//!   rien demander ; ensuite `Disabled(MicUnavailable)` jusqu'au bouton « Réessayer le micro ».

mod auth;
pub mod commands;
mod enroll;
pub mod mic;
pub mod output;
pub mod system;
mod texts;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{unbounded, Sender};
use ifa_voice::calibration::{Thresholds, VoiceProfile};
use ifa_voice::tts::{Synth, VoiceInfo, VoiceQuality};
use ifa_voice::wake::EnrollWakeModels;
use ifa_voice::{
    earcon, AudioSource, DisabledReason, Earcon, Embedder, EngineCfg, EngineDeps, FrameHook, Lang,
    ListenCheck, NotHeardReason, Playback, ProbSource, Segment, Transcriber, VoiceEngine,
    VoiceError, VoiceEvent, VoiceState, WakeDetector, WakeMatch, FRAME,
};
use serde::Serialize;
use serde_json::Value;

pub use enroll::{EnrollCfg, EnrollEvent, Phrase, PhraseKind, Reading};
use mic::{ensure_mic, MicAuth, MicPermission};
use output::{OutputFactory, ResilientOutput, SharedVoiceSynth};
use texts::fr;
pub use texts::{enroll_window_title, reenroll_reason};

/// Réglages de la voix (base du cerveau).
pub const PTT_SHORTCUT_KEY: &str = "voice.ptt_shortcut";
pub const TTS_VOICE_KEY: &str = "voice.tts_voice_id";
/// The two soft earcons (on by default).
pub const EARCONS_KEY: &str = "voice.earcons";
/// Raccourci pousser-pour-parler par défaut.
/// Option+Maj+Espace : Option+Espace seul tape une espace insécable sur les claviers français.
pub const DEFAULT_PTT_SHORTCUT: &str = "Alt+Shift+Space";
/// Plus long texte que `voice_say` accepte.
const MAX_SAY_CHARS: usize = 8000;
/// Courte phrase rendue (sans être jouée) au démarrage : le premier rendu macOS prend ~1,2 s.
const PREWARM_TEXT: &str = "Bonjour.";
/// Voix étrangères rendues pour la calibration.
const IMPOSTOR_VOICES: usize = 4;
/// A reply queued before the engine started is dropped after this (stale by then).
const QUEUED_SAY_MAX_AGE: Duration = Duration::from_secs(60);
/// Attente maximale de l'arrêt du moteur quand l'app quitte (le fil principal attend).
const EXIT_WAIT: Duration = Duration::from_millis(1500);

/// Réouverture automatique d'un micro autorisé qui a lâché.
#[derive(Debug, Clone)]
pub struct MicRetryCfg {
    /// Délai avant chaque essai ; leur nombre borne les essais.
    pub backoff: Vec<Duration>,
    /// Un micro resté ouvert au moins ce temps avant de lâcher remet le compte à zéro.
    pub stable_after: Duration,
}

impl Default for MicRetryCfg {
    fn default() -> Self {
        Self {
            backoff: vec![
                Duration::from_secs(1),
                Duration::from_secs(3),
                Duration::from_secs(10),
            ],
            stable_after: Duration::from_secs(60),
        }
    }
}

// --- DTO vers l'interface ---------------------------------------------------------------------

/// État de la voix vu par l'interface. Miroir TypeScript : `VoiceStateName` et
/// `VoiceDisabledReason` dans `packages/protocol/src/voiceEvent.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StateName {
    Disabled,
    Idle,
    Listening,
    Verifying,
    Transcribing,
    Speaking,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    NotEnrolled,
    MicUnavailable,
    /// Un fichier de modèle manque : la commande `fetch-models` est proposée.
    ModelsMissing,
    /// Les fichiers sont là mais ONNX Runtime ou un modèle ne se charge pas : pas de
    /// téléchargement à proposer.
    EngineUnavailable,
    /// Le profil vocal du coffre est illisible : ce n'est pas une invitation à réenregistrer.
    ProfileUnreadable,
}

fn state_parts(state: VoiceState) -> (StateName, Option<Reason>) {
    match state {
        VoiceState::Disabled(r) => (
            StateName::Disabled,
            Some(match r {
                DisabledReason::NotEnrolled => Reason::NotEnrolled,
                DisabledReason::MicUnavailable => Reason::MicUnavailable,
                DisabledReason::ModelsMissing => Reason::ModelsMissing,
            }),
        ),
        VoiceState::Idle => (StateName::Idle, None),
        VoiceState::Listening => (StateName::Listening, None),
        VoiceState::Verifying => (StateName::Verifying, None),
        VoiceState::Transcribing => (StateName::Transcribing, None),
        VoiceState::Speaking => (StateName::Speaking, None),
    }
}

/// Événement `voice-event` (sérialisation de [`VoiceEvent`]). Miroir TypeScript :
/// `packages/protocol/src/voiceEvent.ts`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum VoiceEventDto {
    State {
        state: StateName,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<Reason>,
    },
    /// Jamais de texte : rien n'a été transcrit.
    Rejected {
        score: f32,
    },
    Utterance {
        text: String,
        lang: String,
        score: f32,
    },
    /// A short closed-set answer the voiceprint could not check, shown apart from commands.
    UnverifiedAnswer {
        text: String,
        lang: String,
    },
    AwaitingCommand,
    StopRequested,
    Error {
        message: String,
    },
    /// Voice level 0..1 for the orb's living contour.
    Level {
        level: f32,
    },
    /// A verified command arrived, without its text: the setup's wake test only needs that.
    CommandAccepted,
    /// Microphone level 0..1 while a dictation records: the orb and the band follow it
    /// (`voice/commands.rs` hands it to them as their own level events).
    DictationLevel {
        level: f32,
    },
    /// Ifa listened for a command and none came: the orb and the bubble say why (no text).
    NotHeard {
        reason: NotHeard,
    },
}

/// Why nothing was heard ([`VoiceEvent::NotHeard`]). Mirror: `voiceEvent.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NotHeard {
    Voice,
    Empty,
    Silence,
    Failed,
}

impl From<&VoiceEvent> for VoiceEventDto {
    fn from(event: &VoiceEvent) -> Self {
        match event {
            VoiceEvent::State(s) => {
                let (state, reason) = state_parts(*s);
                Self::State { state, reason }
            }
            VoiceEvent::Rejected { score } => Self::Rejected { score: *score },
            VoiceEvent::Utterance {
                text, lang, score, ..
            } => Self::Utterance {
                text: text.clone(),
                lang: lang.clone(),
                score: *score,
            },
            VoiceEvent::UnverifiedAnswer { text, lang } => Self::UnverifiedAnswer {
                text: text.clone(),
                lang: lang.clone(),
            },
            VoiceEvent::AwaitingCommand => Self::AwaitingCommand,
            VoiceEvent::StopRequested => Self::StopRequested,
            VoiceEvent::Error(message) => Self::Error {
                message: message.clone(),
            },
            VoiceEvent::Level(level) => Self::Level { level: *level },
            VoiceEvent::DictationLevel(level) => Self::DictationLevel { level: *level },
            VoiceEvent::NotHeard(reason) => Self::NotHeard {
                reason: match reason {
                    NotHeardReason::Voice => NotHeard::Voice,
                    NotHeardReason::Empty => NotHeard::Empty,
                    NotHeardReason::Silence => NotHeard::Silence,
                    NotHeardReason::Failed => NotHeard::Failed,
                },
            },
        }
    }
}

/// Fenêtres de l'app (libellés Tauri, aussi dans `tauri.conf.json` et `capabilities/`).
pub const ORB_WINDOW: &str = "orb";
pub const SETTINGS_WINDOW: &str = "settings";
pub const ENROLL_WINDOW: &str = "enroll";
/// The setup assistant (enrollment and the wake test).
pub const SETUP_WINDOW: &str = "setup";
pub const BUBBLE_WINDOW: &str = "bubble";

/// Windows that receive a `voice-event`: the transcribed command goes to the bubble only (where
/// the agent's answer follows it), the setup's wake test gets a text-free `CommandAccepted`
/// instead; the settings follow state changes only.
pub fn voice_event_windows(event: &VoiceEventDto) -> &'static [&'static str] {
    match event {
        VoiceEventDto::State { .. } => &[ORB_WINDOW, SETTINGS_WINDOW, SETUP_WINDOW],
        VoiceEventDto::Utterance { .. } | VoiceEventDto::UnverifiedAnswer { .. } => {
            &[BUBBLE_WINDOW]
        }
        VoiceEventDto::CommandAccepted => &[SETUP_WINDOW],
        // A refused voice carries no text: the wake test says « not your voice ».
        VoiceEventDto::Rejected { .. } => &[ORB_WINDOW, SETUP_WINDOW],
        // Relayed as the orb's and the band's own level events.
        VoiceEventDto::DictationLevel { .. } => &[],
        VoiceEventDto::NotHeard { .. } => &[ORB_WINDOW, BUBBLE_WINDOW, SETUP_WINDOW],
        _ => &[ORB_WINDOW],
    }
}

/// Réponse de `voice_status`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStatus {
    pub state: StateName,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    pub enrolled: bool,
    pub mic: MicAuth,
    /// Commande à lancer quand les modèles manquent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models_command: Option<String>,
    pub enrolling: bool,
    /// A shipped wake-word model was refused (integrity or contract check): the voice still
    /// listens with the transcript detector.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub wake_model_refused: bool,
}

/// Raison pour laquelle le moteur tourne sourd, à la place du « non enrôlé » qu'il annonce.
fn deaf_reason(error: &VoiceError) -> Reason {
    match error {
        VoiceError::ModelMissing(_) => Reason::ModelsMissing,
        _ => Reason::EngineUnavailable,
    }
}

/// Voix de synthèse proposée dans les réglages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceInfoDto {
    pub id: String,
    pub name: String,
    pub lang: String,
    pub quality: &'static str,
}

impl From<&VoiceInfo> for VoiceInfoDto {
    fn from(v: &VoiceInfo) -> Self {
        Self {
            id: v.id.clone(),
            name: v.name.clone(),
            lang: v.lang.clone(),
            quality: match v.quality {
                VoiceQuality::Default => "default",
                VoiceQuality::Enhanced => "enhanced",
                VoiceQuality::Premium => "premium",
            },
        }
    }
}

// --- dépendances de la plateforme -------------------------------------------------------------

/// Modèles du moteur, chargés à chaque démarrage.
pub struct Models {
    pub vad: Box<dyn ProbSource + Send>,
    pub wake: Box<dyn WakeDetector>,
    pub speaker: Box<dyn Embedder>,
    pub stt: Box<dyn Transcriber>,
    /// Why the step 2b wake detector was refused (`wake` is then the transcript detector).
    pub wake_error: Option<VoiceError>,
}

/// Ce que la voix demande à la machine : réel en production, factice dans les tests (qui
/// n'ouvrent jamais ni micro ni sortie audio et ne déclenchent aucune autorisation).
pub trait Backend: Send + Sync + 'static {
    fn mic(&self) -> &dyn MicPermission;
    /// Ouvre le micro (autorisation déjà accordée).
    fn open_mic(&self) -> Result<Box<dyn AudioSource>, VoiceError>;
    /// Modèles du moteur ; `ModelMissing` si un fichier manque.
    fn models(&self) -> Result<Models, VoiceError>;
    /// VAD seul (capture de l'enrôlement).
    fn enroll_vad(&self) -> Result<Box<dyn ProbSource + Send>, VoiceError>;
    /// Empreinte seule (calcul de l'enrôlement).
    fn speaker(&self) -> Result<Box<dyn Embedder>, VoiceError>;
    /// Step 2b feature models and « Ifa » classifier for the enrollment's « Ifa » takes;
    /// `None` when not shipped (the takes are skipped) or refused (logged).
    fn enroll_wake_models(&self) -> Option<EnrollWakeModels>;
    fn synth(&self) -> Box<dyn Synth>;
    fn voices(&self) -> Vec<VoiceInfo>;
    /// Ouvre la sortie audio (appelé au premier énoncé, puis si elle est perdue).
    fn output_factory(&self) -> OutputFactory;
    /// Profil vocal du coffre (`None` : pas encore enrôlé).
    fn load_profile(&self) -> Result<Option<VoiceProfile>, String>;
    fn store_profile(&self, profile: &VoiceProfile) -> Result<(), String>;
    /// Commande qui télécharge les modèles.
    fn models_command(&self) -> String;
    /// Authentifie le propriétaire (Touch ID ou mot de passe) ; bloquant, jamais sur le fil
    /// principal. Exigé avant de remplacer une empreinte existante.
    fn authenticate_owner(&self, reason: &str) -> bool;
}

/// Ce que la voix demande au reste de l'app.
pub struct Hooks {
    /// Émet un événement vers l'interface.
    pub emit_voice: Box<dyn Fn(VoiceEventDto) + Send + Sync>,
    pub emit_enroll: Box<dyn Fn(EnrollEvent) + Send + Sync>,
    /// Commande du propriétaire, à transmettre au cerveau (`voice.utterance`). True when the
    /// core answered an open card with it instead: it is then not shown as a command.
    pub utterance: Box<dyn Fn(Utterance) -> bool + Send + Sync>,
    /// "Fa, stop" heard (speech is already cut): the agent's turn is to be cancelled.
    pub stop_requested: Box<dyn Fn() + Send + Sync>,
    /// Asked each time the engine starts on a freshly opened microphone (startup, retry, a
    /// lost or changed device): what sees its post-echo-cancellation frames (the taps).
    /// Gets the source's raw two-channel ring when it has one (the side of a knock).
    pub frame_hook: Box<dyn Fn(Option<ifa_voice::RawRing>) -> Option<FrameHook> + Send + Sync>,
}

/// Paramètres de la notification `voice.utterance`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Utterance {
    pub text: String,
    pub lang: String,
    /// Heure Unix en millisecondes.
    pub at: u64,
    /// The same command, for the core's spoken answer to a card (never sent to the brain).
    /// `None` for an unverified answer: it can never answer a card.
    #[serde(skip)]
    pub verified: Option<crate::voice_confirm::VerifiedUtterance>,
    /// A short closed-set answer after Ifa's question that the voiceprint could not check: the
    /// brain uses it only for the pending reminder's own actions.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unverified: bool,
}

// --- moteur indisponible ----------------------------------------------------------------------

/// Briques d'un moteur sans modèles : il reste sourd (aucune empreinte) mais parle encore.
struct NoModel;

fn no_model() -> VoiceError {
    VoiceError::ModelMissing(PathBuf::from("models"))
}

impl ProbSource for NoModel {
    fn prob(&mut self, _frame: &[f32]) -> Result<f32, VoiceError> {
        Err(no_model())
    }
    fn reset(&mut self) {}
}

impl WakeDetector for NoModel {
    fn check(&mut self, _seg: &Segment) -> Result<WakeMatch, VoiceError> {
        Err(no_model())
    }
    fn set_speaking(&mut self, _speaking: bool) {}
}

impl Embedder for NoModel {
    fn embed(&mut self, _pcm: &[f32]) -> Result<Vec<f32>, VoiceError> {
        Err(no_model())
    }
}

impl Transcriber for NoModel {
    fn transcribe(&mut self, _: &[f32], _: Lang, _: Option<&str>) -> Result<String, VoiceError> {
        Err(no_model())
    }
}

fn no_models() -> Models {
    Models {
        vad: Box::new(NoModel),
        wake: Box::new(NoModel),
        speaker: Box::new(NoModel),
        stt: Box::new(NoModel),
        wake_error: None,
    }
}

/// Source d'un micro inutilisable : la première lecture échoue, le moteur passe en
/// `Disabled(MicUnavailable)` (le hub décide d'une réouverture, voir [`MicRetryCfg`]).
struct UnavailableMic(String);

impl AudioSource for UnavailableMic {
    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError> {
        Err(VoiceError::Audio(self.0.clone()))
    }
}

// --- hub --------------------------------------------------------------------------------------

type Job = Box<dyn FnOnce(&Arc<Inner>) + Send>;

struct Session {
    id: u64,
    cancel: Arc<AtomicBool>,
    /// The free reading, ended early by « J'ai fini ».
    reading: Arc<Reading>,
    /// Capture terminée (ou en échec), en attente de `voice_enroll_finish`.
    done: crossbeam_channel::Receiver<Result<enroll::Captured, String>>,
}

struct HubState {
    engine: Option<VoiceEngine>,
    state: (StateName, Option<Reason>),
    profile: Option<VoiceProfile>,
    /// Le moteur tourne sourd pour cette raison (modèles, moteur, profil illisible).
    deaf: Option<Reason>,
    /// Le coffre n'a pas pu être lu : il contient peut-être une empreinte.
    profile_unreadable: bool,
    /// The vault was read at least once (`load_profile`): `profile` is known.
    profile_loaded: bool,
    session: Option<Session>,
    next_session: u64,
    /// Réouvertures automatiques du micro faites depuis le dernier micro stable.
    mic_attempts: usize,
    /// Change à chaque (re)démarrage : un essai programmé avant est périmé.
    mic_retry_token: u64,
    /// Dernière ouverture réussie du micro.
    mic_opened_at: Option<Instant>,
    /// See [`VoiceStatus::wake_model_refused`].
    wake_refused: bool,
    /// Text asked to be said before the engine existed (the greeting at startup): said as soon
    /// as it starts, unless older than [`QUEUED_SAY_MAX_AGE`].
    queued_say: Option<(String, Instant)>,
    /// Dictation-only capture (the engine had no open microphone).
    solo: Option<SoloDictation>,
}

/// Why a dictation could not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DictationRefused {
    /// The microphone was never allowed (or is refused): only the owner can allow it, in the
    /// settings; the dictation key never asks.
    MicNotAllowed,
    Unavailable(String),
}

impl std::fmt::Display for DictationRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MicNotAllowed => f.write_str("microphone not allowed"),
            Self::Unavailable(e) => f.write_str(e),
        }
    }
}

/// Longest dictation-only recording (as the engine's): later frames are dropped.
const SOLO_MAX_SAMPLES: usize = 600 * ifa_voice::SAMPLE_RATE as usize;
/// After the release, frames captured before it are still read for this long.
const SOLO_TAIL: Duration = Duration::from_millis(300);

/// A microphone opened for one dictation only, read on its own thread until the release (frames
/// captured before it are kept) or a cancel; then the stream closes.
struct SoloDictation {
    /// Capture time of the release.
    end: Arc<Mutex<Option<Instant>>>,
    cancelled: Arc<AtomicBool>,
    done: crossbeam_channel::Receiver<Result<Vec<f32>, VoiceError>>,
}

impl SoloDictation {
    fn start(
        mut source: Box<dyn AudioSource>,
        hub: std::sync::Weak<Inner>,
        live: Option<crossbeam_channel::Sender<Vec<f32>>>,
    ) -> Self {
        let end: Arc<Mutex<Option<Instant>>> = Arc::default();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (tx, done) = crossbeam_channel::bounded(1);
        let (end2, cancelled2) = (Arc::clone(&end), Arc::clone(&cancelled));
        let emit = move |level: f32| {
            if let Some(inner) = hub.upgrade() {
                (inner.hooks.emit_voice)(VoiceEventDto::DictationLevel { level });
            }
        };
        let spawned = std::thread::Builder::new()
            .name("ifa-dictation-mic".into())
            .spawn(move || {
                let mut pcm = Vec::new();
                let (mut frames, mut energy) = (0u32, 0.0f32);
                let result = loop {
                    if cancelled2.load(Ordering::Acquire) {
                        emit(0.0);
                        return;
                    }
                    let release = *end2.lock().unwrap_or_else(|e| e.into_inner());
                    if release.is_some_and(|r| Instant::now() >= r + SOLO_TAIL) {
                        break Ok(pcm);
                    }
                    let (frame, at) = match source.next_frame_timed() {
                        Ok(Some(f)) => f,
                        Ok(None) => break Ok(pcm),
                        Err(e) => break Err(e),
                    };
                    if release.is_some_and(|r| at >= r) {
                        break Ok(pcm);
                    }
                    if pcm.len() + FRAME <= SOLO_MAX_SAMPLES {
                        pcm.extend_from_slice(&frame);
                        if let Some(live) = &live {
                            let _ = live.try_send(frame.to_vec());
                        }
                    }
                    energy += frame.iter().map(|s| s * s).sum::<f32>() / FRAME as f32;
                    frames += 1;
                    if frames == 2 {
                        let rms = (energy / 2.0).sqrt();
                        emit(((20.0 * rms.max(1e-9).log10() + 55.0) / 40.0).clamp(0.0, 1.0));
                        (frames, energy) = (0, 0.0);
                    }
                };
                // The microphone closes before the audio is handed over.
                drop(source);
                emit(0.0);
                let _ = tx.send(result);
            });
        if spawned.is_err() {
            log::warn!("dictation microphone thread not started");
        }
        Self {
            end,
            cancelled,
            done,
        }
    }

    fn end(self) -> crossbeam_channel::Receiver<Result<Vec<f32>, VoiceError>> {
        *self.end.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        self.done
    }

    fn cancel(self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

struct Inner {
    backend: Arc<dyn Backend>,
    hooks: Hooks,
    state: Mutex<HubState>,
    control: Mutex<Option<Sender<Job>>>,
    voice: Arc<Mutex<String>>,
    output: Arc<ResilientOutput>,
    prewarmed: AtomicBool,
    /// Setting `voice.earcons`.
    earcons: AtomicBool,
    enroll_cfg: EnrollCfg,
    mic_retry: MicRetryCfg,
}

/// Voix de l'app (état géré par Tauri). Clonage bon marché.
#[derive(Clone)]
pub struct VoiceHub {
    inner: Arc<Inner>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

impl VoiceHub {
    /// Crée la voix et lance son fil de contrôle. Rien n'est ouvert avant [`start`](Self::start).
    pub fn new(backend: Arc<dyn Backend>, hooks: Hooks) -> Self {
        Self::with_enroll_cfg(backend, hooks, EnrollCfg::default())
    }

    pub fn with_enroll_cfg(backend: Arc<dyn Backend>, hooks: Hooks, enroll_cfg: EnrollCfg) -> Self {
        Self::with_cfg(backend, hooks, enroll_cfg, MicRetryCfg::default())
    }

    pub fn with_cfg(
        backend: Arc<dyn Backend>,
        hooks: Hooks,
        enroll_cfg: EnrollCfg,
        mic_retry: MicRetryCfg,
    ) -> Self {
        let output = ResilientOutput::new(backend.output_factory());
        let inner = Arc::new(Inner {
            backend,
            hooks,
            state: Mutex::new(HubState {
                engine: None,
                state: (StateName::Disabled, Some(Reason::NotEnrolled)),
                profile: None,
                deaf: None,
                profile_unreadable: false,
                profile_loaded: false,
                session: None,
                next_session: 0,
                mic_attempts: 0,
                mic_retry_token: 0,
                mic_opened_at: None,
                wake_refused: false,
                solo: None,
                queued_say: None,
            }),
            control: Mutex::new(None),
            voice: Arc::new(Mutex::new(String::new())),
            output,
            prewarmed: AtomicBool::new(false),
            earcons: AtomicBool::new(true),
            enroll_cfg,
            mic_retry,
        });
        let (tx, rx) = unbounded::<Job>();
        let weak = Arc::downgrade(&inner);
        std::thread::Builder::new()
            .name("ifa-voice-control".into())
            .spawn(move || {
                for job in rx {
                    let Some(inner) = weak.upgrade() else { return };
                    // Une tâche qui panique ne doit pas emporter le fil de contrôle.
                    let run = std::panic::AssertUnwindSafe(|| job(&inner));
                    if std::panic::catch_unwind(run).is_err() {
                        log::error!("tâche de la voix interrompue par une panique");
                    }
                }
            })
            .expect("création du fil de contrôle de la voix");
        *inner.control.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        Self { inner }
    }

    fn post(&self, job: impl FnOnce(&Arc<Inner>) + Send + 'static) -> bool {
        self.inner.post(job)
    }

    /// Exécute `job` sur le fil de contrôle et attend son résultat sans bloquer un fil tokio.
    async fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce(&Arc<Inner>) -> T + Send + 'static,
    ) -> Result<T, String> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.post(move |inner| {
            let _ = tx.send(job(inner));
        });
        rx.await.map_err(|_| "voix arrêtée".to_string())
    }

    /// Démarre la voix (profil du coffre, modèles, micro). Une demande d'accès au micro n'est
    /// faite que si une voix est déjà enregistrée.
    pub fn start(&self) {
        self.post(|inner| {
            inner.load_profile();
            inner.restart(true);
        });
    }

    /// Nouvel essai, sur action de l'utilisateur : relit le profil s'il était illisible, puis
    /// rouvre le micro. Refusé (`busy`) pendant un enrôlement, qui tient le micro.
    pub fn retry_mic(&self) -> Result<(), String> {
        if self.enrolling() {
            return Err("busy".into());
        }
        self.post(|inner| {
            let (unreadable, enrolling) = {
                let mut s = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                // Essai demandé : les réouvertures automatiques repartent de zéro.
                s.mic_attempts = 0;
                (s.profile_unreadable, s.session.is_some())
            };
            if enrolling {
                return;
            }
            if unreadable {
                inner.load_profile();
            }
            inner.restart(true);
        });
        Ok(())
    }

    /// The brain finished the voice pack (`voice.models_ready`): the voice restarts with the
    /// new models (each re-verified against its pin by the backend) and never asks for the
    /// microphone. Ignored during an enrollment, which holds the microphone.
    pub fn models_ready(&self) {
        self.post(|inner| {
            let enrolling = inner
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .session
                .is_some();
            if !enrolling {
                inner.restart(false);
            }
        });
    }

    /// A voiceprint is stored, or may be (an unreadable vault may hold one).
    pub fn may_hold_voiceprint(&self) -> bool {
        let s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        s.profile.is_some() || s.profile_unreadable
    }

    /// `may_hold_voiceprint`, answered on the control thread once the vault has been read: a
    /// question asked before `start` reads it first, so « no voiceprint » is never a guess.
    pub async fn voiceprint_after_load(&self) -> Result<bool, String> {
        self.run(|inner| {
            let loaded = inner
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .profile_loaded;
            if !loaded {
                inner.load_profile();
            }
            let s = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            s.profile.is_some() || s.profile_unreadable
        })
        .await
    }

    fn enrolling(&self) -> bool {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session
            .is_some()
    }

    pub fn say(&self, text: &str) -> Result<(), String> {
        self.say_with(text, None)
    }

    /// Says `text`, then listens for the owner's answer without the wake word if `check` still
    /// passes when the speech ends ([`VoiceEngine::say_then_listen`]); a deaf engine (no
    /// voiceprint, no mic, no models) only speaks.
    pub fn say_then_listen(
        &self,
        text: &str,
        check: impl FnOnce() -> bool + Send + 'static,
    ) -> Result<(), String> {
        self.say_with(text, Some(Box::new(check)))
    }

    fn say_with(&self, text: &str, listen_after: Option<ListenCheck>) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(());
        }
        let chars = text.chars().count();
        if chars > MAX_SAY_CHARS {
            return Err("texte trop long".into());
        }
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        match &state.engine {
            Some(engine) => {
                log::info!("voice: reply sent to the speech engine ({chars} chars)");
                match listen_after {
                    Some(check) => engine.say_then_listen(text, check),
                    None => engine.say(text),
                }
                Ok(())
            }
            None => {
                // The engine is still starting (the greeting) or restarting: said once it
                // runs, without the listening window after it.
                log::info!("voice: reply queued until the voice engine starts ({chars} chars)");
                state.queued_say = Some((text.to_string(), Instant::now()));
                Ok(())
            }
        }
    }

    /// Listens as after « Ifa » alone (a tap bound to listening); the voiceprint still decides.
    pub fn listen_now(&self) {
        if let Some(engine) = &self
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .engine
        {
            engine.listen_now();
        } else {
            log::info!("voice: listen asked but the voice engine is not running");
        }
    }

    /// Cuts Ifa's speech at once (and an open follow-up window), as « Fa, stop » does.
    pub fn stop_speaking(&self) {
        if let Some(engine) = &self
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .engine
        {
            engine.stop_speaking();
        }
    }

    pub fn push_to_talk(&self, pressed: bool) {
        if let Some(engine) = &self
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .engine
        {
            engine.push_to_talk(pressed);
        }
    }

    /// Starts recording a dictation. A listening engine shares its microphone (no second
    /// stream); otherwise (no voiceprint, deaf, microphone lost) a dictation-only capture opens
    /// now and closes on [`dictation_end`](Self::dictation_end) or
    /// [`dictation_cancel`](Self::dictation_cancel): the key press is the owner's act. Its frames
    /// never reach the wake word, the voiceprint or the taps. Never asks for the microphone.
    /// `live`: every kept frame also goes there as it is captured (live text).
    pub fn dictation_begin(
        &self,
        live: Option<crossbeam_channel::Sender<Vec<f32>>>,
    ) -> Result<(), DictationRefused> {
        {
            let s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if s.session.is_some() {
                return Err(DictationRefused::Unavailable("enrôlement en cours".into()));
            }
            if let (Some(engine), false) = (&s.engine, s.state.0 == StateName::Disabled) {
                return match live {
                    Some(live) => engine.dictation_begin_live(live),
                    None => engine.dictation_begin(),
                }
                .map_err(|e| DictationRefused::Unavailable(e.to_string()));
            }
        }
        if self.inner.backend.mic().status() != MicAuth::Authorized {
            return Err(DictationRefused::MicNotAllowed);
        }
        let source = self
            .inner
            .backend
            .open_mic()
            .map_err(|e| DictationRefused::Unavailable(e.to_string()))?;
        let solo = SoloDictation::start(source, Arc::downgrade(&self.inner), live);
        let old = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .solo
            .replace(solo);
        if let Some(old) = old {
            old.cancel();
        }
        Ok(())
    }

    /// Ends the dictation: its audio arrives on the receiver (closed when nothing records).
    /// Wait on it off the main thread.
    pub fn dictation_end(&self) -> crossbeam_channel::Receiver<Result<Vec<f32>, VoiceError>> {
        let mut s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(solo) = s.solo.take() {
            return solo.end();
        }
        match &s.engine {
            Some(engine) => engine.dictation_end(),
            None => crossbeam_channel::bounded(1).1,
        }
    }

    pub fn dictation_cancel(&self) {
        let mut s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(solo) = s.solo.take() {
            solo.cancel();
        } else if let Some(engine) = &s.engine {
            engine.dictation_cancel();
        }
    }

    /// The owner's voiceprint and thresholds, to name « Vous » in meeting notes (never leaves
    /// the core).
    pub fn owner_profile(&self) -> Option<(ifa_voice::Voiceprint, ifa_voice::Thresholds)> {
        let s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        s.profile.as_ref().map(|p| (p.print.clone(), p.thresholds))
    }

    pub fn status(&self) -> VoiceStatus {
        let ((name, reason), enrolled, enrolling, wake_model_refused) = {
            let s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                s.state,
                s.profile.is_some(),
                s.session.is_some(),
                s.wake_refused,
            )
        };
        VoiceStatus {
            state: name,
            reason,
            enrolled,
            mic: self.inner.backend.mic().status(),
            models_command: (reason == Some(Reason::ModelsMissing))
                .then(|| self.inner.backend.models_command()),
            enrolling,
            wake_model_refused,
        }
    }

    pub fn voices(&self) -> Vec<VoiceInfoDto> {
        self.inner
            .backend
            .voices()
            .iter()
            .map(VoiceInfoDto::from)
            .collect()
    }

    /// Turns the two earcons on or off (setting `voice.earcons`).
    pub fn set_earcons(&self, on: bool) {
        self.inner.earcons.store(on, Ordering::Release);
    }

    /// Plays one of Ifa's short sounds (the band's chimes) through the speech output, like the
    /// earcons and under the same setting: the echo canceller hears it, a dictation never does.
    pub fn chime(&self, pcm: Vec<f32>) {
        if self.inner.earcons.load(Ordering::Acquire) {
            let _ = self.inner.output.play(pcm);
        }
    }

    /// Change la voix de la synthèse (vide : voix par défaut). Effet immédiat.
    pub fn set_voice(&self, id: &str) -> Result<(), String> {
        if !id.is_empty() && !self.inner.backend.voices().iter().any(|v| v.id == id) {
            return Err("voix inconnue".into());
        }
        *self.inner.voice.lock().unwrap_or_else(|e| e.into_inner()) = id.to_string();
        Ok(())
    }

    /// Démarre l'enrôlement : vérifie le micro (demande l'accès s'il n'a jamais été demandé),
    /// arrête le moteur et capture la parole libre puis les phrases d'essai.
    pub async fn enroll_start(&self) -> Result<(), String> {
        self.run(|inner| inner.enroll_start()).await?
    }

    /// Attend la fin de la capture, calcule l'empreinte et les seuils, les range dans le coffre
    /// et relance la voix. Remplacer une empreinte existante exige d'authentifier le
    /// propriétaire.
    pub async fn enroll_finish(&self) -> Result<(), String> {
        self.run(|inner| inner.enroll_finish()).await?
    }

    /// « J'ai fini » during the free reading: `Ok` once enough speech was heard for a good
    /// voiceprint (the test phrases follow), else the speech still missing, in ms.
    pub fn enroll_done_reading(&self) -> Result<(), u64> {
        let s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = &s.session else {
            return Err(self.inner.enroll_cfg.min_speech_ms);
        };
        let done = session.reading.finish(self.inner.enroll_cfg.min_speech_ms);
        log::info!("enrollment: « J'ai fini » pressed, {done:?} (ms missing)");
        done
    }

    pub fn enroll_cancel(&self) {
        if let Some(session) = &self
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session
        {
            session.cancel.store(true, Ordering::Release);
        }
        self.post(|inner| inner.close_session(None));
    }

    /// Arrête la voix quand l'app quitte. Appelé depuis le fil principal : n'attend le fil de
    /// contrôle que [`EXIT_WAIT`] au plus. Si ce fil n'existe plus, le moteur est arrêté sur un
    /// fil détaché (jamais sur le fil principal).
    pub fn shutdown(&self) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let engine = {
            let mut s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(session) = &s.session {
                session.cancel.store(true, Ordering::Release);
            }
            if let Some(solo) = s.solo.take() {
                solo.cancel();
            }
            s.engine.take()
        };
        if let Some(engine) = &engine {
            engine.stop_speaking();
        }
        let slot = Arc::new(Mutex::new(engine));
        let job_slot = Arc::clone(&slot);
        let posted = self.post(move |_| {
            drop(job_slot.lock().unwrap_or_else(|e| e.into_inner()).take());
            let _ = tx.send(());
        });
        if posted {
            let _ = rx.recv_timeout(EXIT_WAIT);
        } else if let Some(engine) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = std::thread::Builder::new()
                .name("ifa-voice-shutdown".into())
                .spawn(move || drop(engine));
        }
        self.inner
            .control
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}

impl Inner {
    /// Poste une tâche sur le fil de contrôle ; `false` s'il n'existe plus.
    fn post(&self, job: impl FnOnce(&Arc<Inner>) + Send + 'static) -> bool {
        match self
            .control
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            Some(tx) => tx.send(Box::new(job)).is_ok(),
            None => false,
        }
    }

    /// Lit le profil du coffre. Une erreur n'est pas confondue avec l'absence d'empreinte.
    fn load_profile(&self) {
        match self.backend.load_profile() {
            Ok(profile) => {
                let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                s.profile = profile;
                s.profile_unreadable = false;
                s.profile_loaded = true;
            }
            Err(e) => {
                log::error!("profil vocal illisible : {e}");
                let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                s.profile = None;
                s.profile_unreadable = true;
                s.profile_loaded = true;
            }
        }
    }

    /// Arrête le moteur courant (hors verrou : son arrêt attend son fil, qui peut être en train
    /// d'émettre un événement).
    fn stop_engine(&self) {
        let engine = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .engine
            .take();
        drop(engine);
    }

    /// (Re)démarre le moteur selon le profil, les modèles et le micro.
    fn restart(self: &Arc<Self>, may_ask: bool) {
        self.stop_engine();
        let (profile, unreadable) = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.mic_retry_token += 1;
            (s.profile.clone(), s.profile_unreadable)
        };
        let mut cfg = EngineCfg {
            meter: true,
            ..EngineCfg::default()
        };
        let (mut models, mut deaf) = match self.backend.models() {
            Ok(models) => (models, None),
            Err(e) => {
                log::warn!("voix sans modèles : {e}");
                (no_models(), Some(deaf_reason(&e)))
            }
        };
        if let Some(e) = &models.wake_error {
            log::warn!("wake-word model refused, transcript detector used: {e}");
        }
        if deaf.is_none() && unreadable {
            deaf = Some(Reason::ProfileUnreadable);
        }
        // Sourd (modèles, moteur, profil illisible) : aucune empreinte, aucun micro.
        let voiceprint = if deaf.is_some() {
            None
        } else {
            profile.as_ref().map(|p| p.print.clone())
        };
        if let Some(p) = &profile {
            apply_thresholds(&mut cfg, &p.thresholds);
            models.wake.set_verifier(p.wake_verifier.clone());
        }
        let mut on_frame = None;
        let source: Box<dyn AudioSource> = if voiceprint.is_some() {
            if ensure_mic(self.backend.mic(), may_ask) {
                match self.backend.open_mic() {
                    Ok(source) => {
                        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        s.mic_opened_at = Some(Instant::now());
                        on_frame = (self.hooks.frame_hook)(source.raw_ring());
                        source
                    }
                    Err(e) => Box::new(UnavailableMic(e.to_string())),
                }
            } else {
                Box::new(UnavailableMic(
                    "accès au micro refusé ou indisponible".into(),
                ))
            }
        } else {
            Box::new(UnavailableMic("micro non ouvert".into()))
        };
        {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.deaf = deaf;
            s.wake_refused = models.wake_error.is_some();
            if let Some(reason) = deaf {
                s.state = (StateName::Disabled, Some(reason));
            } else if voiceprint.is_none() {
                s.state = (StateName::Disabled, Some(Reason::NotEnrolled));
            }
        }
        let mut synth = self.backend.synth();
        if !self.prewarmed.swap(true, Ordering::AcqRel) {
            // Fil de contrôle (jamais le fil principal) ; le moteur n'existe pas encore. La voix
            // est copiée : le verrou n'est pas tenu pendant le rendu.
            let voice = self.voice.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Err(e) = synth.render(PREWARM_TEXT, &voice) {
                log::warn!("préchauffage de la voix impossible : {e}");
            }
        }
        let deps = EngineDeps {
            vad: models.vad,
            wake: models.wake,
            speaker: models.speaker,
            stt: models.stt,
            synth: Box::new(SharedVoiceSynth::new(synth, Arc::clone(&self.voice))),
            player: self.output.clone(),
            voiceprint,
            on_frame,
        };
        let weak = Arc::downgrade(self);
        let engine = VoiceEngine::start(cfg, source, deps, move |event| {
            if let Some(inner) = weak.upgrade() {
                inner.on_event(event);
            }
        });
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((text, at)) = s.queued_say.take() {
            if at.elapsed() <= QUEUED_SAY_MAX_AGE {
                let chars = text.chars().count();
                log::info!("voice: saying the queued reply ({chars} chars)");
                engine.say(&text);
            }
        }
        s.engine = Some(engine);
    }

    /// Micro autorisé mais perdu : programme une réouverture, dans la limite de
    /// [`MicRetryCfg::backoff`]. Jamais de demande d'autorisation (refusé : rien).
    fn schedule_mic_retry(self: &Arc<Self>) {
        if self.backend.mic().status() != MicAuth::Authorized {
            return;
        }
        let (delay, token) = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if s.session.is_some() || s.profile.is_none() || s.deaf.is_some() {
                return;
            }
            if s.mic_opened_at
                .is_some_and(|t| t.elapsed() >= self.mic_retry.stable_after)
            {
                s.mic_attempts = 0;
            }
            let Some(&delay) = self.mic_retry.backoff.get(s.mic_attempts) else {
                log::warn!("micro toujours indisponible : plus de réouverture automatique");
                return;
            };
            s.mic_attempts += 1;
            s.mic_opened_at = None;
            (delay, s.mic_retry_token)
        };
        log::info!("micro perdu : réouverture dans {} ms", delay.as_millis());
        let weak = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("ifa-voice-mic-retry".into())
            .spawn(move || {
                std::thread::sleep(delay);
                if let Some(inner) = weak.upgrade() {
                    inner.post(move |inner| inner.retry_mic_automatically(token));
                }
            });
        if let Err(e) = spawned {
            log::warn!("réouverture du micro impossible : {e}");
        }
    }

    /// Réouverture programmée : seulement si rien n'a changé depuis (aucun redémarrage,
    /// enrôlement ou essai de l'utilisateur) et si le micro est toujours autorisé.
    fn retry_mic_automatically(self: &Arc<Self>, token: u64) {
        let still_lost = {
            let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.mic_retry_token == token
                && s.session.is_none()
                && s.state == (StateName::Disabled, Some(Reason::MicUnavailable))
        };
        if still_lost && self.backend.mic().status() == MicAuth::Authorized {
            self.restart(false);
        }
    }

    /// Événement du moteur (sur son fil).
    fn on_event(self: &Arc<Self>, event: VoiceEvent) {
        let mut dto = VoiceEventDto::from(&event);
        match &event {
            VoiceEvent::State(state) => {
                // « Ifa » heard, the voice being checked: the Listen earcon follows, so the audio
                // device opens now, off this thread (opening CoreAudio can take a moment).
                if matches!(state, VoiceState::Verifying) && self.earcons.load(Ordering::Acquire) {
                    let output = Arc::clone(&self.output);
                    let _ = std::thread::Builder::new()
                        .name("ifa-output-warm".into())
                        .spawn(move || output.warm());
                }
                {
                    let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    // Le moteur sourd se dit « non enrôlé » : la vraie cause est autre.
                    if let (VoiceState::Disabled(DisabledReason::NotEnrolled), Some(reason)) =
                        (state, s.deaf)
                    {
                        dto = VoiceEventDto::State {
                            state: StateName::Disabled,
                            reason: Some(reason),
                        };
                    }
                    if let VoiceEventDto::State { state, reason } = &dto {
                        s.state = (*state, *reason);
                    }
                }
                if dto
                    == (VoiceEventDto::State {
                        state: StateName::Disabled,
                        reason: Some(Reason::MicUnavailable),
                    })
                {
                    self.schedule_mic_retry();
                }
            }
            VoiceEvent::Utterance {
                text, lang, spoken, ..
            } => {
                // Emitted only after the wake word and the voiceprint check (step 2).
                let verified = crate::voice_confirm::VerifiedUtterance::from_engine(text, *spoken);
                let u = Utterance {
                    text: text.clone(),
                    lang: lang.clone(),
                    at: now_ms(),
                    verified: Some(verified),
                    unverified: false,
                };
                if (self.hooks.utterance)(u) {
                    return;
                }
            }
            VoiceEvent::UnverifiedAnswer { text, lang } => {
                // Never answers a card: no verified utterance to route.
                (self.hooks.utterance)(Utterance {
                    text: text.clone(),
                    lang: lang.clone(),
                    at: now_ms(),
                    verified: None,
                    unverified: true,
                });
            }
            VoiceEvent::StopRequested => {
                (self.hooks.stop_requested)();
                self.earcon(Earcon::Stop);
            }
            VoiceEvent::AwaitingCommand => self.earcon(Earcon::Listen),
            VoiceEvent::Error(message) => log::warn!("voix : {message}"),
            _ => {}
        }
        (self.hooks.emit_voice)(dto);
    }

    /// Plays an earcon through the speech output, after what is queued (the speech is already
    /// cut on a stop): the echo canceller's reference holds it, so it never wakes Ifa.
    fn earcon(&self, kind: Earcon) {
        if self.earcons.load(Ordering::Acquire) {
            let _ = self.output.play(earcon(kind, ifa_voice::SAMPLE_RATE));
        }
    }

    /// Ferme la session d'enrôlement (`id` : seulement celle-là) et relance la voix.
    fn close_session(self: &Arc<Self>, id: Option<u64>) {
        let session = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match &s.session {
                Some(current) if id.is_none_or(|id| id == current.id) => s.session.take(),
                _ => None,
            }
        };
        if let Some(session) = session {
            session.cancel.store(true, Ordering::Release);
            // Le fil de capture s'arrête à sa trame suivante.
            let _ = session.done.recv_timeout(Duration::from_secs(2));
            self.restart(false);
        }
    }

    fn enroll_start(self: &Arc<Self>) -> Result<(), String> {
        if self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session
            .is_some()
        {
            return Err(ENROLL_BUSY.into());
        }
        if !ensure_mic(self.backend.mic(), true) {
            return Err(ENROLL_MIC_DENIED.into());
        }
        let vad = self
            .backend
            .enroll_vad()
            .map_err(|e| enroll_message(&enroll::EnrollError::Voice(e)))?;
        // Le moteur libère le micro et se tait pendant l'enrôlement.
        self.stop_engine();
        let mut source = match self.backend.open_mic() {
            Ok(source) => source,
            Err(e) => {
                log::warn!("enrôlement : micro non ouvert : {e}");
                self.restart(false);
                return Err(ENROLL_MIC_FAILED.into());
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let reading = Arc::new(Reading::default());
        let (tx, rx) = crossbeam_channel::bounded(1);
        let id = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.next_session += 1;
            let id = s.next_session;
            s.session = Some(Session {
                id,
                cancel: Arc::clone(&cancel),
                reading: Arc::clone(&reading),
                done: rx,
            });
            id
        };
        let weak = Arc::downgrade(self);
        let cfg = self.enroll_cfg.clone();
        std::thread::Builder::new()
            .name("ifa-voice-enroll".into())
            .spawn(move || {
                let mut vad = vad;
                let emit = |e: EnrollEvent| {
                    if let Some(inner) = weak.upgrade() {
                        (inner.hooks.emit_enroll)(e);
                    }
                };
                // Loaded here, off the start path (`voice_enroll_start` answers at once).
                let wake = weak
                    .upgrade()
                    .and_then(|inner| inner.backend.enroll_wake_models());
                let result = enroll::capture(
                    source.as_mut(),
                    vad.as_mut(),
                    &fr().enroll.phrases,
                    wake,
                    &cfg,
                    &cancel,
                    &reading,
                    &emit,
                )
                .map_err(|e| enroll_message(&e));
                drop(source);
                let failed = result.is_err();
                if let Err(message) = &result {
                    if message != ENROLL_CANCELLED {
                        emit(EnrollEvent::Failed {
                            message: message.clone(),
                        });
                    }
                }
                let _ = tx.send(result);
                // Capture en échec : la session est close et la voix repart d'elle-même (la
                // fenêtre peut être fermée sans rien d'autre). Capture réussie mais jamais
                // terminée (`voice_enroll_finish`) : close après `captured_timeout`.
                if failed {
                    if let Some(inner) = weak.upgrade() {
                        inner.post(move |inner| inner.close_session(Some(id)));
                    }
                } else {
                    std::thread::sleep(cfg.captured_timeout);
                    if let Some(inner) = weak.upgrade() {
                        inner.post(move |inner| inner.close_session(Some(id)));
                    }
                }
            })
            .map_err(|e| {
                log::warn!("enrôlement : fil de capture impossible : {e}");
                ENROLL_ENGINE_UNAVAILABLE.to_string()
            })?;
        Ok(())
    }

    fn enroll_finish(self: &Arc<Self>) -> Result<(), String> {
        // La session reste en place jusqu'au bout (attente, calcul, authentification) :
        // `voice_enroll_cancel` peut l'annuler tant que l'empreinte n'est pas rangée.
        let (id, done, cancel) = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session
            .as_ref()
            .map(|s| (s.id, s.done.clone(), Arc::clone(&s.cancel)))
            .ok_or(ENROLL_NO_SESSION)?;
        let captured = done.recv().map_err(|_| ENROLL_INTERRUPTED.to_string());
        let (open, replacing) = {
            let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            // Un coffre illisible contient peut-être une empreinte : même protection.
            (
                s.session.as_ref().is_some_and(|s| s.id == id),
                s.profile.is_some() || s.profile_unreadable,
            )
        };
        if !open {
            // Close pendant l'attente : la voix a déjà été relancée.
            return Err(ENROLL_CANCELLED.into());
        }
        let cancelled = || cancel.load(Ordering::Acquire);
        let result = captured.and_then(|c| c).and_then(|captured| {
            let mut model = self.backend.speaker().map_err(|e| {
                log::warn!("enrôlement : empreinte indisponible : {e}");
                enroll_error_code(&enroll::EnrollError::Voice(e)).to_string()
            })?;
            let mut synth = self.backend.synth();
            let impostors = enroll::impostor_clips(
                synth.as_mut(),
                &self.backend.voices(),
                &fr().impostor_phrases,
                IMPOSTOR_VOICES,
            );
            let profile = enroll::build_profile(model.as_mut(), &captured, impostors)
                .map_err(|e| enroll_message(&e))?;
            if cancelled() {
                return Err(ENROLL_CANCELLED.into());
            }
            // Remplacer l'empreinte du propriétaire exige qu'il s'authentifie (Touch ID ou mot
            // de passe) ; le premier enrôlement, non.
            if replacing && !self.backend.authenticate_owner(reenroll_reason()) {
                return Err(ENROLL_AUTH_FAILED.to_string());
            }
            // Annulé pendant l'authentification : rien n'est rangé.
            if cancelled() {
                return Err(ENROLL_CANCELLED.into());
            }
            self.backend.store_profile(&profile).map_err(|e| {
                log::error!("empreinte vocale non rangée dans le coffre : {e}");
                ENROLL_STORE_FAILED.to_string()
            })?;
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.profile = Some(profile);
            s.profile_unreadable = false;
            Ok(())
        });
        {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if s.session.as_ref().is_some_and(|s| s.id == id) {
                s.session = None;
            }
        }
        // Nouvelle empreinte ou ancienne, la voix repart ; le micro vient d'être autorisé.
        self.restart(false);
        result
    }
}

// Codes d'échec de l'enrôlement, traduits par l'interface (`voice.enroll.errors` de fr.json).
const ENROLL_CANCELLED: &str = "cancelled";
const ENROLL_MIC_DENIED: &str = "micDenied";
const ENROLL_AUTH_FAILED: &str = "authFailed";
const ENROLL_BUSY: &str = "busy";
const ENROLL_NO_SESSION: &str = "noSession";
const ENROLL_INTERRUPTED: &str = "interrupted";
const ENROLL_MIC_FAILED: &str = "micFailed";
const ENROLL_MODELS_MISSING: &str = "modelsMissing";
const ENROLL_ENGINE_UNAVAILABLE: &str = "engineUnavailable";
const ENROLL_STORE_FAILED: &str = "storeFailed";
const ENROLL_NOT_ENOUGH_SPEECH: &str = "notEnoughSpeech";
const ENROLL_PHRASE_TIMEOUT: &str = "phraseTimeout";
const ENROLL_PHRASE_COUNT: &str = "phraseCount";
const ENROLL_TOO_SHORT: &str = "tooShort";
const ENROLL_WEAK_VOICE: &str = "weakVoice";
const ENROLL_THIN_MARGIN: &str = "thinMargin";
const ENROLL_AUDIO: &str = "audio";

/// Tous les codes d'échec que l'enrôlement peut rendre (chacun a son texte dans fr.json).
pub const ENROLL_ERROR_CODES: &[&str] = &[
    ENROLL_CANCELLED,
    ENROLL_MIC_DENIED,
    ENROLL_AUTH_FAILED,
    ENROLL_BUSY,
    ENROLL_NO_SESSION,
    ENROLL_INTERRUPTED,
    ENROLL_MIC_FAILED,
    ENROLL_MODELS_MISSING,
    ENROLL_ENGINE_UNAVAILABLE,
    ENROLL_STORE_FAILED,
    ENROLL_NOT_ENOUGH_SPEECH,
    ENROLL_PHRASE_TIMEOUT,
    ENROLL_PHRASE_COUNT,
    ENROLL_TOO_SHORT,
    ENROLL_WEAK_VOICE,
    ENROLL_THIN_MARGIN,
    ENROLL_AUDIO,
];

/// Code d'échec de l'enrôlement pour l'interface (le détail technique va au journal).
fn enroll_error_code(e: &enroll::EnrollError) -> &'static str {
    use enroll::EnrollError as E;
    use ifa_voice::calibration::CalibrationError as C;
    let voice = |v: &VoiceError| match v {
        VoiceError::ModelMissing(_) => ENROLL_MODELS_MISSING,
        VoiceError::Audio(_) => ENROLL_AUDIO,
        _ => ENROLL_ENGINE_UNAVAILABLE,
    };
    match e {
        E::Cancelled => ENROLL_CANCELLED,
        E::MicSilent => ENROLL_MIC_DENIED,
        E::NotEnoughSpeech => ENROLL_NOT_ENOUGH_SPEECH,
        E::PhraseTimeout(_) => ENROLL_PHRASE_TIMEOUT,
        E::Voice(v) => voice(v),
        E::Calibration(c) => match c {
            C::PhraseCount { .. } => ENROLL_PHRASE_COUNT,
            C::TooShort { .. } => ENROLL_TOO_SHORT,
            C::WeakVoice { .. } => ENROLL_WEAK_VOICE,
            C::ThinMargin { .. } | C::ThinWindowMargin { .. } => ENROLL_THIN_MARGIN,
            C::Voice(v) => voice(v),
        },
    }
}

/// Code d'échec pour l'interface ; le détail (jamais d'audio ni de texte dicté) va au journal.
fn enroll_message(e: &enroll::EnrollError) -> String {
    let code = enroll_error_code(e);
    if code != ENROLL_CANCELLED {
        log::warn!("enrôlement en échec : {e}");
    }
    code.to_string()
}

fn apply_thresholds(cfg: &mut EngineCfg, t: &Thresholds) {
    cfg.accept_threshold = t.accept;
    cfg.stop_threshold = t.stop;
    cfg.follow_up_floor = t.follow_up_floor;
    cfg.window_threshold = t.window;
}

/// Lit la notification `voice.reply` du cerveau : le texte à dire.
pub fn reply_text(params: &Value) -> Option<&str> {
    params
        .get("text")?
        .as_str()
        .filter(|t| t.chars().count() <= MAX_SAY_CHARS)
}

/// Valide un raccourci pousser-pour-parler (`Alt+Space`, `CmdOrControl+Shift+K`…).
pub fn parse_shortcut(text: &str) -> Result<tauri_plugin_global_shortcut::Shortcut, String> {
    text.trim()
        .parse::<tauri_plugin_global_shortcut::Shortcut>()
        .map_err(|e| e.to_string())
}

/// Dossier des modèles.
pub fn models_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("models")
}

#[cfg(test)]
mod tests;
