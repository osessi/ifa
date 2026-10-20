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
//!   explicitement (un micro refusé livre des zéros sans erreur). Pas de nouvel essai
//!   automatique : seulement sur le bouton « Réessayer le micro ».

pub mod commands;
mod enroll;
pub mod mic;
pub mod output;
pub mod system;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{unbounded, Sender};
use ifa_voice::calibration::{Thresholds, VoiceProfile};
use ifa_voice::tts::{Synth, VoiceInfo, VoiceQuality};
use ifa_voice::{
    AudioSource, DisabledReason, Embedder, EngineCfg, EngineDeps, Lang, ProbSource, Segment,
    Transcriber, VoiceEngine, VoiceError, VoiceEvent, VoiceState, WakeDetector, WakeMatch, FRAME,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use enroll::{EnrollCfg, EnrollEvent, Phrase, PhraseKind};
use mic::{ensure_mic, MicAuth, MicPermission};
use output::{OutputFactory, ResilientOutput, SharedVoiceSynth};

/// Textes français de l'interface, aussi utilisés par le cœur (salut, phrases d'essai).
const FR_JSON: &str = include_str!("../../src/i18n/fr.json");

/// Réglages de la voix (base du cerveau).
pub const GREETING_KEY: &str = "voice.greeting";
pub const PTT_SHORTCUT_KEY: &str = "voice.ptt_shortcut";
pub const TTS_VOICE_KEY: &str = "voice.tts_voice_id";
/// Raccourci pousser-pour-parler par défaut.
pub const DEFAULT_PTT_SHORTCUT: &str = "Alt+Space";
/// Plus long texte que `voice_say` accepte.
const MAX_SAY_CHARS: usize = 8000;
/// Courte phrase rendue (sans être jouée) au démarrage : le premier rendu macOS prend ~1,2 s.
const PREWARM_TEXT: &str = "Bonjour.";
/// Voix étrangères rendues pour la calibration.
const IMPOSTOR_VOICES: usize = 4;
/// Attente maximale de l'arrêt du moteur quand l'app quitte (le fil principal attend).
const EXIT_WAIT: Duration = Duration::from_millis(1500);

#[derive(Deserialize)]
struct FrVoice {
    greeting: String,
    #[serde(rename = "impostorPhrases")]
    impostor_phrases: Vec<String>,
    enroll: FrEnroll,
}

#[derive(Deserialize)]
struct FrEnroll {
    phrases: Vec<Phrase>,
}

#[derive(Deserialize)]
struct Fr {
    voice: FrVoice,
}

fn fr() -> &'static FrVoice {
    static FR: std::sync::OnceLock<FrVoice> = std::sync::OnceLock::new();
    FR.get_or_init(|| {
        serde_json::from_str::<Fr>(FR_JSON)
            .expect("fr.json : section voice valide")
            .voice
    })
}

/// Salut du démarrage (spec §11).
pub fn greeting_text() -> &'static str {
    &fr().greeting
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
    ModelsMissing,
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
    AwaitingCommand,
    StopRequested,
    Error {
        message: String,
    },
}

impl From<&VoiceEvent> for VoiceEventDto {
    fn from(event: &VoiceEvent) -> Self {
        match event {
            VoiceEvent::State(s) => {
                let (state, reason) = state_parts(*s);
                Self::State { state, reason }
            }
            VoiceEvent::Rejected { score } => Self::Rejected { score: *score },
            VoiceEvent::Utterance { text, lang, score } => Self::Utterance {
                text: text.clone(),
                lang: lang.clone(),
                score: *score,
            },
            VoiceEvent::AwaitingCommand => Self::AwaitingCommand,
            VoiceEvent::StopRequested => Self::StopRequested,
            VoiceEvent::Error(message) => Self::Error {
                message: message.clone(),
            },
        }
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
    fn synth(&self) -> Box<dyn Synth>;
    fn voices(&self) -> Vec<VoiceInfo>;
    /// Ouvre la sortie audio (appelé au premier énoncé, puis si elle est perdue).
    fn output_factory(&self) -> OutputFactory;
    /// Profil vocal du coffre (`None` : pas encore enrôlé).
    fn load_profile(&self) -> Result<Option<VoiceProfile>, String>;
    fn store_profile(&self, profile: &VoiceProfile) -> Result<(), String>;
    /// Commande qui télécharge les modèles.
    fn models_command(&self) -> String;
}

/// Ce que la voix demande au reste de l'app.
pub struct Hooks {
    /// Émet un événement vers l'interface.
    pub emit_voice: Box<dyn Fn(VoiceEventDto) + Send + Sync>,
    pub emit_enroll: Box<dyn Fn(EnrollEvent) + Send + Sync>,
    /// Commande du propriétaire, à transmettre au cerveau (`voice.utterance`).
    pub utterance: Box<dyn Fn(Utterance) + Send + Sync>,
    /// Première écoute prête avec une voix enregistrée : le salut est à décider (réglage).
    pub ready_to_greet: Box<dyn Fn() + Send + Sync>,
}

/// Paramètres de la notification `voice.utterance`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Utterance {
    pub text: String,
    pub lang: String,
    /// Heure Unix en millisecondes.
    pub at: u64,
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
    }
}

/// Source d'un micro inutilisable : la première lecture échoue, le moteur passe en
/// `Disabled(MicUnavailable)` sans relance.
struct UnavailableMic(String);

impl AudioSource for UnavailableMic {
    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError> {
        Err(VoiceError::Audio(self.0.clone()))
    }
}

// --- hub --------------------------------------------------------------------------------------

type Job = Box<dyn FnOnce(&Arc<Inner>) + Send>;

struct Session {
    cancel: Arc<AtomicBool>,
    /// Capture terminée (ou en échec), en attente de `voice_enroll_finish`.
    done: crossbeam_channel::Receiver<Result<enroll::Captured, String>>,
}

struct HubState {
    engine: Option<VoiceEngine>,
    state: VoiceState,
    profile: Option<VoiceProfile>,
    models_missing: bool,
    session: Option<Session>,
}

struct Inner {
    backend: Arc<dyn Backend>,
    hooks: Hooks,
    state: Mutex<HubState>,
    control: Mutex<Option<Sender<Job>>>,
    voice: Arc<Mutex<String>>,
    output: Arc<ResilientOutput>,
    prewarmed: AtomicBool,
    greeted: AtomicBool,
    enroll_cfg: EnrollCfg,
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
        let output = ResilientOutput::new(backend.output_factory());
        let inner = Arc::new(Inner {
            backend,
            hooks,
            state: Mutex::new(HubState {
                engine: None,
                state: VoiceState::Disabled(DisabledReason::NotEnrolled),
                profile: None,
                models_missing: false,
                session: None,
            }),
            control: Mutex::new(None),
            voice: Arc::new(Mutex::new(String::new())),
            output,
            prewarmed: AtomicBool::new(false),
            greeted: AtomicBool::new(false),
            enroll_cfg,
        });
        let (tx, rx) = unbounded::<Job>();
        let weak = Arc::downgrade(&inner);
        std::thread::Builder::new()
            .name("ifa-voice-control".into())
            .spawn(move || {
                for job in rx {
                    match weak.upgrade() {
                        Some(inner) => job(&inner),
                        None => return,
                    }
                }
            })
            .expect("création du fil de contrôle de la voix");
        *inner.control.lock().unwrap() = Some(tx);
        Self { inner }
    }

    fn post(&self, job: impl FnOnce(&Arc<Inner>) + Send + 'static) {
        self.inner.post(job);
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
            match inner.backend.load_profile() {
                Ok(profile) => inner.state.lock().unwrap().profile = profile,
                Err(e) => log::error!("profil vocal illisible : {e}"),
            }
            inner.restart(true);
        });
    }

    /// Nouvel essai du micro, sur action de l'utilisateur.
    pub fn retry_mic(&self) {
        self.post(|inner| inner.restart(true));
    }

    pub fn say(&self, text: &str) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(());
        }
        if text.chars().count() > MAX_SAY_CHARS {
            return Err("texte trop long".into());
        }
        let state = self.inner.state.lock().unwrap();
        match &state.engine {
            Some(engine) => {
                engine.say(text);
                Ok(())
            }
            None => Err("voix indisponible".into()),
        }
    }

    pub fn push_to_talk(&self, pressed: bool) {
        if let Some(engine) = &self.inner.state.lock().unwrap().engine {
            engine.push_to_talk(pressed);
        }
    }

    pub fn status(&self) -> VoiceStatus {
        let (state, enrolled, models_missing, enrolling) = {
            let s = self.inner.state.lock().unwrap();
            (
                s.state,
                s.profile.is_some(),
                s.models_missing,
                s.session.is_some(),
            )
        };
        let (name, reason) = state_parts(state);
        VoiceStatus {
            state: name,
            reason,
            enrolled,
            mic: self.inner.backend.mic().status(),
            models_command: models_missing.then(|| self.inner.backend.models_command()),
            enrolling,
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

    /// Change la voix de la synthèse (vide : voix par défaut). Effet immédiat.
    pub fn set_voice(&self, id: &str) -> Result<(), String> {
        if !id.is_empty() && !self.inner.backend.voices().iter().any(|v| v.id == id) {
            return Err("voix inconnue".into());
        }
        *self.inner.voice.lock().unwrap() = id.to_string();
        Ok(())
    }

    /// Démarre l'enrôlement : vérifie le micro (demande l'accès s'il n'a jamais été demandé),
    /// arrête le moteur et capture la parole libre puis les phrases d'essai.
    pub async fn enroll_start(&self) -> Result<(), String> {
        self.run(|inner| inner.enroll_start()).await?
    }

    /// Attend la fin de la capture, calcule l'empreinte et les seuils, les range dans le coffre
    /// et relance la voix.
    pub async fn enroll_finish(&self) -> Result<(), String> {
        self.run(|inner| inner.enroll_finish()).await?
    }

    pub fn enroll_cancel(&self) {
        if let Some(session) = &self.inner.state.lock().unwrap().session {
            session.cancel.store(true, Ordering::Release);
        }
        self.post(|inner| {
            let session = inner.state.lock().unwrap().session.take();
            if let Some(session) = session {
                session.cancel.store(true, Ordering::Release);
                // Le fil de capture s'arrête à sa trame suivante.
                let _ = session.done.recv_timeout(Duration::from_secs(2));
                inner.restart(false);
            }
        });
    }

    /// Arrête la voix quand l'app quitte. Appelé depuis le fil principal : n'attend le fil de
    /// contrôle que [`EXIT_WAIT`] au plus.
    pub fn shutdown(&self) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let engine = {
            let mut s = self.inner.state.lock().unwrap();
            if let Some(session) = &s.session {
                session.cancel.store(true, Ordering::Release);
            }
            s.engine.take()
        };
        if let Some(engine) = &engine {
            engine.stop_speaking();
        }
        self.post(move |_| {
            drop(engine);
            let _ = tx.send(());
        });
        let _ = rx.recv_timeout(EXIT_WAIT);
        self.inner.control.lock().unwrap().take();
    }
}

impl Inner {
    fn post(&self, job: impl FnOnce(&Arc<Inner>) + Send + 'static) {
        if let Some(tx) = self.control.lock().unwrap().as_ref() {
            let _ = tx.send(Box::new(job));
        }
    }

    /// Arrête le moteur courant (hors verrou : son arrêt attend son fil, qui peut être en train
    /// d'émettre un événement).
    fn stop_engine(&self) {
        let engine = self.state.lock().unwrap().engine.take();
        drop(engine);
    }

    /// (Re)démarre le moteur selon le profil, les modèles et le micro.
    fn restart(self: &Arc<Self>, may_ask: bool) {
        self.stop_engine();
        let profile = self.state.lock().unwrap().profile.clone();
        let mut cfg = EngineCfg::default();
        let (models, missing) = match self.backend.models() {
            Ok(models) => (models, false),
            Err(e) => {
                log::warn!("voix sans modèles : {e}");
                (no_models(), true)
            }
        };
        // Sans modèles, le moteur tourne sourd : aucune empreinte, aucun micro.
        let voiceprint = if missing {
            None
        } else {
            profile.as_ref().map(|p| p.print.clone())
        };
        if let Some(p) = &profile {
            apply_thresholds(&mut cfg, &p.thresholds);
        }
        let source: Box<dyn AudioSource> = if voiceprint.is_some() {
            if ensure_mic(self.backend.mic(), may_ask) {
                match self.backend.open_mic() {
                    Ok(source) => source,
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
            let mut s = self.state.lock().unwrap();
            s.models_missing = missing;
            s.state = if missing {
                VoiceState::Disabled(DisabledReason::ModelsMissing)
            } else if voiceprint.is_none() {
                VoiceState::Disabled(DisabledReason::NotEnrolled)
            } else {
                s.state
            };
        }
        let mut synth = self.backend.synth();
        if !self.prewarmed.swap(true, Ordering::AcqRel) {
            // Fil de contrôle (jamais le fil principal) ; le moteur n'existe pas encore.
            if let Err(e) = synth.render(PREWARM_TEXT, &self.voice.lock().unwrap().clone()) {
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
        };
        let weak = Arc::downgrade(self);
        let engine = VoiceEngine::start(cfg, source, deps, move |event| {
            if let Some(inner) = weak.upgrade() {
                inner.on_event(event);
            }
        });
        self.state.lock().unwrap().engine = Some(engine);
    }

    /// Événement du moteur (sur son fil).
    fn on_event(&self, event: VoiceEvent) {
        let event = match event {
            // Sans modèles, le moteur sourd se dit « non enrôlé » : la vraie cause est autre.
            VoiceEvent::State(VoiceState::Disabled(DisabledReason::NotEnrolled))
                if self.state.lock().unwrap().models_missing =>
            {
                VoiceEvent::State(VoiceState::Disabled(DisabledReason::ModelsMissing))
            }
            other => other,
        };
        match &event {
            VoiceEvent::State(state) => {
                let enrolled = {
                    let mut s = self.state.lock().unwrap();
                    s.state = *state;
                    s.profile.is_some()
                };
                if *state == VoiceState::Idle
                    && enrolled
                    && !self.greeted.swap(true, Ordering::AcqRel)
                {
                    (self.hooks.ready_to_greet)();
                }
            }
            VoiceEvent::Utterance { text, lang, .. } => (self.hooks.utterance)(Utterance {
                text: text.clone(),
                lang: lang.clone(),
                at: now_ms(),
            }),
            VoiceEvent::Error(message) => log::warn!("voix : {message}"),
            VoiceEvent::Rejected { score } => log::info!("voix refusée (score {score:.2})"),
            _ => {}
        }
        (self.hooks.emit_voice)(VoiceEventDto::from(&event));
    }

    fn enroll_start(self: &Arc<Self>) -> Result<(), String> {
        if self.state.lock().unwrap().session.is_some() {
            return Err("enrôlement déjà en cours".into());
        }
        if !ensure_mic(self.backend.mic(), true) {
            return Err("micDenied".into());
        }
        let vad = self.backend.enroll_vad().map_err(|e| match e {
            VoiceError::ModelMissing(_) => "modelsMissing".to_string(),
            other => other.to_string(),
        })?;
        // Le moteur libère le micro et se tait pendant l'enrôlement.
        self.stop_engine();
        let mut source = match self.backend.open_mic() {
            Ok(source) => source,
            Err(e) => {
                self.restart(false);
                return Err(e.to_string());
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.state.lock().unwrap().session = Some(Session {
            cancel: Arc::clone(&cancel),
            done: rx,
        });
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
                let result = enroll::capture(
                    source.as_mut(),
                    vad.as_mut(),
                    &fr().enroll.phrases,
                    &cfg,
                    &cancel,
                    &emit,
                )
                .map_err(|e| enroll_message(&e));
                drop(source);
                let failed = result.is_err();
                if let Err(message) = &result {
                    if message != "cancelled" {
                        emit(EnrollEvent::Failed {
                            message: message.clone(),
                        });
                    }
                }
                let _ = tx.send(result);
                // Capture en échec : la session est close et la voix repart d'elle-même (la
                // fenêtre peut être fermée sans rien d'autre).
                if failed {
                    if let Some(inner) = weak.upgrade() {
                        inner.post(|inner| {
                            if inner.state.lock().unwrap().session.take().is_some() {
                                inner.restart(false);
                            }
                        });
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn enroll_finish(self: &Arc<Self>) -> Result<(), String> {
        // La session reste en place pendant l'attente : `voice_enroll_cancel` peut l'arrêter.
        let done = self
            .state
            .lock()
            .unwrap()
            .session
            .as_ref()
            .map(|s| s.done.clone())
            .ok_or("aucun enrôlement en cours")?;
        let captured = done.recv().map_err(|_| "enrôlement interrompu".to_string());
        if self.state.lock().unwrap().session.take().is_none() {
            // Annulé pendant l'attente : la voix a déjà été relancée.
            return Err("cancelled".into());
        }
        let result = captured.and_then(|c| c).and_then(|captured| {
            let mut model = self.backend.speaker().map_err(|e| e.to_string())?;
            let mut synth = self.backend.synth();
            let impostors = enroll::impostor_clips(
                synth.as_mut(),
                &self.backend.voices(),
                &fr().impostor_phrases,
                IMPOSTOR_VOICES,
            );
            let profile = enroll::build_profile(model.as_mut(), &captured, impostors)
                .map_err(|e| enroll_message(&e))?;
            self.backend.store_profile(&profile)?;
            self.state.lock().unwrap().profile = Some(profile);
            Ok(())
        });
        // Nouvelle empreinte ou ancienne, la voix repart ; le micro vient d'être autorisé.
        self.greeted.store(true, Ordering::Release);
        self.restart(false);
        result
    }
}

/// Message d'échec de l'enrôlement pour l'interface : un code (`micDenied`, `cancelled`) ou un
/// texte.
fn enroll_message(e: &enroll::EnrollError) -> String {
    match e {
        enroll::EnrollError::MicSilent => "micDenied".into(),
        enroll::EnrollError::Cancelled => "cancelled".into(),
        other => other.to_string(),
    }
}

fn apply_thresholds(cfg: &mut EngineCfg, t: &Thresholds) {
    cfg.accept_threshold = t.accept;
    cfg.stop_threshold = t.stop;
    cfg.follow_up_floor = t.follow_up_floor;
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
