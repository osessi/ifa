//! Tests de la voix de l'app, entièrement factices : jamais de micro, de sortie audio ni
//! d'autorisation macOS.

use super::*;
use crate::voice::output::Output;
use ifa_voice::speaker::EMBEDDING_DIM;
use ifa_voice::{Playback, Playing, Reference, Voiceprint};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

const WAIT: Duration = Duration::from_secs(10);

fn eventually(mut cond: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < WAIT {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    cond()
}

fn unit() -> Vec<f32> {
    let mut v = vec![0.0; EMBEDDING_DIM];
    v[0] = 1.0;
    v
}

fn profile() -> VoiceProfile {
    VoiceProfile {
        print: Voiceprint::from_vec(unit()),
        thresholds: Thresholds::default(),
        wake_verifier: None,
    }
}

// --- faux ---------------------------------------------------------------------------------------

struct FakeMic {
    status: Mutex<MicAuth>,
    grant: bool,
    requests: AtomicUsize,
}

impl MicPermission for FakeMic {
    fn status(&self) -> MicAuth {
        *self.status.lock().unwrap()
    }
    fn request(&self) -> bool {
        self.requests.fetch_add(1, Ordering::SeqCst);
        *self.status.lock().unwrap() = if self.grant {
            MicAuth::Authorized
        } else {
            MicAuth::Denied
        };
        self.grant
    }
}

/// Micro factice : les trames poussées par le test, sinon un souffle très faible toutes les
/// 20 ms (comme un micro dans une pièce calme).
struct ChannelMic(crossbeam_channel::Receiver<[f32; FRAME]>);

impl AudioSource for ChannelMic {
    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError> {
        match self.0.recv_timeout(Duration::from_millis(20)) {
            Ok(frame) => Ok(Some(frame)),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => Ok(Some([1e-4; FRAME])),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => Ok(None),
        }
    }
}

/// Micro qui lâche à la première lecture (périphérique débranché, flux figé).
struct FailingMic;

impl AudioSource for FailingMic {
    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError> {
        Err(VoiceError::Audio("micro débranché".into()))
    }
}

struct LoudIsSpeech;
impl ProbSource for LoudIsSpeech {
    fn prob(&mut self, frame: &[f32]) -> Result<f32, VoiceError> {
        Ok(if frame.iter().any(|s| s.abs() > 0.05) {
            0.9
        } else {
            0.0
        })
    }
    fn reset(&mut self) {}
}

struct Owner;
impl Embedder for Owner {
    fn embed(&mut self, _pcm: &[f32]) -> Result<Vec<f32>, VoiceError> {
        Ok(unit())
    }
}

/// Verifiers handed to the engine's wake detector (`true`: one was there), in order.
type Verifiers = Arc<Mutex<Vec<bool>>>;

struct Wake(String, Verifiers);
impl WakeDetector for Wake {
    fn check(&mut self, _seg: &Segment) -> Result<WakeMatch, VoiceError> {
        Ok(WakeMatch::Wake {
            command: self.0.clone(),
        })
    }
    fn set_speaking(&mut self, _speaking: bool) {}
    fn set_verifier(&mut self, verifier: Option<ifa_voice::WakeVerifier>) {
        self.1.lock().unwrap().push(verifier.is_some());
    }
}

/// Fake step 2b features: a chunk's embedding repeats its mean absolute value.
struct Loudness;
impl ifa_voice::wake::OwwFeatures for Loudness {
    fn reset(&mut self) {}
    fn push(&mut self, chunk: &[f32]) -> Result<ifa_voice::wake::OwwEmbedding, VoiceError> {
        let mean = chunk.iter().map(|v| v.abs()).sum::<f32>() / chunk.len() as f32;
        Ok([mean; ifa_voice::wake::OWW_EMBEDDING_DIM])
    }
    fn primed_window(&self) -> [ifa_voice::wake::OwwEmbedding; ifa_voice::wake::OWW_WINDOW] {
        [[0.0; ifa_voice::wake::OWW_EMBEDDING_DIM]; ifa_voice::wake::OWW_WINDOW]
    }
}

/// Fake « Ifa » model: hears a loud last chunk.
struct HearsLoud;
impl ifa_voice::wake::WakeClassifier for HearsLoud {
    fn score(&mut self, window: &[ifa_voice::wake::OwwEmbedding]) -> Result<f32, VoiceError> {
        let last = window[window.len() - 1][0];
        Ok(if last > 0.05 { 0.9 } else { 0.1 })
    }
}

struct NoStt;
impl Transcriber for NoStt {
    fn transcribe(&mut self, _: &[f32], _: Lang, _: Option<&str>) -> Result<String, VoiceError> {
        Ok(String::new())
    }
}

/// Rendus de la synthèse : (fil, texte).
type Renders = Arc<Mutex<Vec<(String, String)>>>;

struct FakeSynth(Renders);
impl Synth for FakeSynth {
    fn voices(&self) -> Vec<VoiceInfo> {
        Vec::new()
    }
    fn render(&mut self, text: &str, _voice: &str) -> Result<Vec<f32>, VoiceError> {
        let thread = std::thread::current().name().unwrap_or("").to_string();
        self.0.lock().unwrap().push((thread, text.to_string()));
        Ok(vec![0.1; 1600])
    }
}

struct Done;
impl Playing for Done {
    fn is_finished(&self) -> bool {
        true
    }
    fn error(&self) -> Option<VoiceError> {
        None
    }
}

struct Silence;
impl Reference for Silence {
    fn pull(&mut self, out: &mut [f32], _at: Instant) -> usize {
        out.fill(0.0);
        out.len()
    }
}

struct FakeOutput(Arc<AtomicUsize>);
impl Playback for FakeOutput {
    fn play(&self, _pcm: Vec<f32>) -> Box<dyn Playing> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::new(Done)
    }
    fn stop(&self) {}
    fn set_gain(&self, _gain: f32) {}
    fn reference(&self) -> Box<dyn Reference> {
        Box::new(Silence)
    }
}
impl Output for FakeOutput {
    fn is_failed(&self) -> bool {
        false
    }
}

struct Fake {
    mic: FakeMic,
    /// The voice pack is downloaded (flipped by `models_ready` tests).
    models: AtomicBool,
    profile: Mutex<Option<VoiceProfile>>,
    /// Micros à rendre, dans l'ordre ; ensuite un micro silencieux.
    mics: Mutex<VecDeque<ChannelMic>>,
    opens: AtomicUsize,
    /// Nombre des prochaines ouvertures qui rendent un micro qui lâche aussitôt.
    failing_opens: AtomicUsize,
    renders: Renders,
    plays: Arc<AtomicUsize>,
    command: String,
    /// ONNX Runtime ne se charge pas (fichiers présents).
    engine_broken: bool,
    /// A shipped wake-word model was refused: the transcript detector stands in.
    wake_refused: bool,
    /// The step 2b models are shipped: enrollment asks for the « Ifa » takes.
    wake_models: bool,
    verifiers: Verifiers,
    /// Le coffre ne se lit pas.
    profile_error: AtomicBool,
    /// Réponse de l'authentification du propriétaire, et nombre de demandes.
    auth_grant: AtomicBool,
    auths: AtomicUsize,
    /// Annule l'enrôlement de cette voix pendant l'authentification (une fois).
    cancel_on_auth: Mutex<Option<VoiceHub>>,
}

impl Fake {
    fn new(mic: MicAuth, grant: bool, models: bool, profile: Option<VoiceProfile>) -> Arc<Self> {
        Arc::new(Self {
            mic: FakeMic {
                status: Mutex::new(mic),
                grant,
                requests: AtomicUsize::new(0),
            },
            models: AtomicBool::new(models),
            profile: Mutex::new(profile),
            mics: Mutex::default(),
            opens: AtomicUsize::new(0),
            failing_opens: AtomicUsize::new(0),
            renders: Renders::default(),
            plays: Arc::default(),
            command: "quelle heure est-il ?".into(),
            engine_broken: false,
            wake_refused: false,
            wake_models: false,
            verifiers: Verifiers::default(),
            profile_error: AtomicBool::new(false),
            auth_grant: AtomicBool::new(true),
            auths: AtomicUsize::new(0),
            cancel_on_auth: Mutex::new(None),
        })
    }

    /// Micro alimenté par le test.
    fn feed(&self) -> Sender<[f32; FRAME]> {
        let (tx, rx) = unbounded();
        self.mics.lock().unwrap().push_back(ChannelMic(rx));
        tx
    }

    fn opens(&self) -> usize {
        self.opens.load(Ordering::SeqCst)
    }

    fn requests(&self) -> usize {
        self.mic.requests.load(Ordering::SeqCst)
    }

    fn rendered(&self) -> Vec<(String, String)> {
        self.renders.lock().unwrap().clone()
    }
}

impl Backend for Fake {
    fn mic(&self) -> &dyn MicPermission {
        &self.mic
    }
    fn open_mic(&self) -> Result<Box<dyn AudioSource>, VoiceError> {
        self.opens.fetch_add(1, Ordering::SeqCst);
        if self
            .failing_opens
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Ok(Box::new(FailingMic));
        }
        let mic = self.mics.lock().unwrap().pop_front().unwrap_or_else(|| {
            let (tx, rx) = unbounded();
            std::mem::forget(tx);
            ChannelMic(rx)
        });
        Ok(Box::new(mic))
    }
    fn models(&self) -> Result<Models, VoiceError> {
        if self.engine_broken {
            return Err(VoiceError::Onnx("dylib illisible".into()));
        }
        if !self.models.load(Ordering::SeqCst) {
            return Err(VoiceError::ModelMissing("silero_vad.onnx".into()));
        }
        Ok(Models {
            vad: Box::new(LoudIsSpeech),
            wake: Box::new(Wake(self.command.clone(), Arc::clone(&self.verifiers))),
            speaker: Box::new(Owner),
            stt: Box::new(NoStt),
            wake_error: self
                .wake_refused
                .then(|| VoiceError::InvalidModel("ifa_wake_ifa_v1.onnx : SHA-256".into())),
        })
    }
    fn enroll_vad(&self) -> Result<Box<dyn ProbSource + Send>, VoiceError> {
        if !self.models.load(Ordering::SeqCst) {
            return Err(VoiceError::ModelMissing("silero_vad.onnx".into()));
        }
        Ok(Box::new(LoudIsSpeech))
    }
    fn speaker(&self) -> Result<Box<dyn Embedder>, VoiceError> {
        Ok(Box::new(Owner))
    }
    fn enroll_wake_models(&self) -> Option<EnrollWakeModels> {
        self.wake_models
            .then(|| (Box::new(Loudness) as _, Box::new(HearsLoud) as _))
    }
    fn synth(&self) -> Box<dyn Synth> {
        Box::new(FakeSynth(Arc::clone(&self.renders)))
    }
    fn voices(&self) -> Vec<VoiceInfo> {
        vec![VoiceInfo {
            id: "fr-1".into(),
            name: "Voix".into(),
            lang: "fr-FR".into(),
            quality: VoiceQuality::Enhanced,
        }]
    }
    fn output_factory(&self) -> OutputFactory {
        let plays = Arc::clone(&self.plays);
        Box::new(move || Ok(Arc::new(FakeOutput(Arc::clone(&plays))) as Arc<dyn Output>))
    }
    fn load_profile(&self) -> Result<Option<VoiceProfile>, String> {
        if self.profile_error.load(Ordering::SeqCst) {
            return Err("accès au coffre refusé".into());
        }
        Ok(self.profile.lock().unwrap().clone())
    }
    fn store_profile(&self, profile: &VoiceProfile) -> Result<(), String> {
        *self.profile.lock().unwrap() = Some(profile.clone());
        Ok(())
    }
    fn models_command(&self) -> String {
        "node scripts/fetch-models.mjs".into()
    }
    fn authenticate_owner(&self, _reason: &str) -> bool {
        self.auths.fetch_add(1, Ordering::SeqCst);
        if let Some(hub) = self.cancel_on_auth.lock().unwrap().take() {
            hub.enroll_cancel();
        }
        self.auth_grant.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
struct Seen {
    voice: Mutex<Vec<VoiceEventDto>>,
    enroll: Mutex<Vec<EnrollEvent>>,
    utterances: Mutex<Vec<Utterance>>,
    /// What the utterance hook answers (true: the core answered a card with it).
    answered: AtomicBool,
    stops: AtomicUsize,
    /// Frame hooks handed out (one per engine start on an opened mic), frames they saw.
    hooks: AtomicUsize,
    frames: AtomicUsize,
}

impl Seen {
    fn voice(&self) -> Vec<VoiceEventDto> {
        self.voice.lock().unwrap().clone()
    }
    fn enroll(&self) -> Vec<EnrollEvent> {
        self.enroll.lock().unwrap().clone()
    }
}

fn hub(backend: Arc<Fake>) -> (VoiceHub, Arc<Seen>) {
    hub_with(backend, EnrollCfg::default())
}

fn hub_with(backend: Arc<Fake>, cfg: EnrollCfg) -> (VoiceHub, Arc<Seen>) {
    hub_full(backend, cfg, MicRetryCfg::default())
}

fn hub_retry(backend: Arc<Fake>, backoff_ms: [u64; 3]) -> (VoiceHub, Arc<Seen>) {
    let retry = MicRetryCfg {
        backoff: backoff_ms.map(Duration::from_millis).to_vec(),
        stable_after: Duration::from_secs(3600),
    };
    hub_full(backend, EnrollCfg::default(), retry)
}

fn hub_full(backend: Arc<Fake>, cfg: EnrollCfg, retry: MicRetryCfg) -> (VoiceHub, Arc<Seen>) {
    let seen = Arc::new(Seen::default());
    let (a, b, c, e, f) = (
        Arc::clone(&seen),
        Arc::clone(&seen),
        Arc::clone(&seen),
        Arc::clone(&seen),
        Arc::clone(&seen),
    );
    let hooks = Hooks {
        emit_voice: Box::new(move |e| a.voice.lock().unwrap().push(e)),
        emit_enroll: Box::new(move |e| b.enroll.lock().unwrap().push(e)),
        utterance: Box::new(move |u| {
            c.utterances.lock().unwrap().push(u);
            c.answered.load(Ordering::SeqCst)
        }),
        stop_requested: Box::new(move || {
            e.stops.fetch_add(1, Ordering::SeqCst);
        }),
        frame_hook: Box::new(move |_ring| {
            f.hooks.fetch_add(1, Ordering::SeqCst);
            let frames = Arc::clone(&f);
            Some(Box::new(move |_frame: &[f32; FRAME], _at: Instant| {
                frames.frames.fetch_add(1, Ordering::SeqCst);
            }))
        }),
    };
    (VoiceHub::with_cfg(backend, hooks, cfg, retry), seen)
}

fn state(state: StateName, reason: Option<Reason>) -> VoiceEventDto {
    VoiceEventDto::State { state, reason }
}

fn disabled(reason: Reason) -> VoiceEventDto {
    state(StateName::Disabled, Some(reason))
}

fn tone(n: usize) -> Vec<[f32; FRAME]> {
    vec![std::array::from_fn(|i| 0.3 * (i as f32 * 0.2).sin()); n]
}

fn quiet(n: usize) -> Vec<[f32; FRAME]> {
    vec![[1e-4; FRAME]; n]
}

fn send(tx: &Sender<[f32; FRAME]>, frames: Vec<[f32; FRAME]>) {
    for f in frames {
        tx.send(f).unwrap();
    }
}

// --- sérialisation ------------------------------------------------------------------------------

/// Forme attendue par le miroir TypeScript `VoiceEvent` (`packages/protocol/src/voiceEvent.ts`).
#[test]
fn voice_event_serializes_like_ts_mirror() {
    let cases = [
        (
            VoiceEvent::State(VoiceState::Listening),
            json!({ "kind": "state", "state": "listening" }),
        ),
        (
            VoiceEvent::State(VoiceState::Disabled(DisabledReason::MicUnavailable)),
            json!({ "kind": "state", "state": "disabled", "reason": "micUnavailable" }),
        ),
        (
            VoiceEvent::State(VoiceState::Disabled(DisabledReason::NotEnrolled)),
            json!({ "kind": "state", "state": "disabled", "reason": "notEnrolled" }),
        ),
        (
            VoiceEvent::State(VoiceState::Disabled(DisabledReason::ModelsMissing)),
            json!({ "kind": "state", "state": "disabled", "reason": "modelsMissing" }),
        ),
        (
            VoiceEvent::Rejected { score: 0.5 },
            json!({ "kind": "rejected", "score": 0.5 }),
        ),
        (
            VoiceEvent::Utterance {
                text: "ouvre mes documents".into(),
                lang: "fr".into(),
                score: 0.75,
                spoken: None,
            },
            json!({ "kind": "utterance", "text": "ouvre mes documents", "lang": "fr", "score": 0.75 }),
        ),
        (
            VoiceEvent::AwaitingCommand,
            json!({ "kind": "awaitingCommand" }),
        ),
        (
            VoiceEvent::StopRequested,
            json!({ "kind": "stopRequested" }),
        ),
        (
            VoiceEvent::Error("erreur audio : x".into()),
            json!({ "kind": "error", "message": "erreur audio : x" }),
        ),
        (
            VoiceEvent::NotHeard(ifa_voice::NotHeardReason::Voice),
            json!({ "kind": "notHeard", "reason": "voice" }),
        ),
        (
            VoiceEvent::NotHeard(ifa_voice::NotHeardReason::Silence),
            json!({ "kind": "notHeard", "reason": "silence" }),
        ),
    ];
    for state in [
        VoiceState::Idle,
        VoiceState::Verifying,
        VoiceState::Transcribing,
        VoiceState::Speaking,
    ] {
        let v = serde_json::to_value(VoiceEventDto::from(&VoiceEvent::State(state))).unwrap();
        assert_eq!(v["kind"], "state");
        assert!(v.get("reason").is_none());
    }
    for (event, expected) in cases {
        assert_eq!(
            serde_json::to_value(VoiceEventDto::from(&event)).unwrap(),
            expected
        );
    }
}

#[test]
fn status_serializes_for_the_settings() {
    let status = VoiceStatus {
        state: StateName::Disabled,
        reason: Some(Reason::ModelsMissing),
        enrolled: false,
        mic: MicAuth::NotDetermined,
        models_command: Some("node scripts/fetch-models.mjs".into()),
        enrolling: false,
        wake_model_refused: false,
    };
    assert_eq!(
        serde_json::to_value(&status).unwrap(),
        json!({
            "state": "disabled",
            "reason": "modelsMissing",
            "enrolled": false,
            "mic": "notDetermined",
            "modelsCommand": "node scripts/fetch-models.mjs",
            "enrolling": false
        })
    );
}

// --- démarrage ----------------------------------------------------------------------------------

#[test]
fn missing_models_disable_the_voice_without_opening_the_mic_but_it_still_speaks() {
    let backend = Fake::new(MicAuth::Authorized, true, false, Some(profile()));
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::ModelsMissing))));
    let status = hub.status();
    assert_eq!(status.reason, Some(Reason::ModelsMissing));
    assert!(status.models_command.is_some());
    assert!(!seen.voice().contains(&disabled(Reason::NotEnrolled)));
    hub.say("Bonjour.").unwrap();
    assert!(eventually(|| backend.plays.load(Ordering::SeqCst) == 1));
    assert_eq!(backend.opens(), 0);
    assert_eq!(backend.requests(), 0);
    hub.shutdown();
}

/// The brain finished the voice pack: the voice restarts with the models, never asking for the
/// microphone (the setup asks for it from a click only).
#[test]
fn models_ready_restarts_without_prompt() {
    let backend = Fake::new(MicAuth::NotDetermined, true, false, Some(profile()));
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::ModelsMissing))));
    backend.models.store(true, Ordering::SeqCst);
    hub.models_ready();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::MicUnavailable))));
    assert_eq!(backend.requests(), 0, "no microphone prompt");
    assert_eq!(backend.opens(), 0);

    // Microphone already allowed: the voice listens at once.
    let backend = Fake::new(MicAuth::Authorized, true, false, Some(profile()));
    let (hub2, seen) = hub_with(Arc::clone(&backend), EnrollCfg::default());
    hub2.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::ModelsMissing))));
    backend.models.store(true, Ordering::SeqCst);
    hub2.models_ready();
    assert!(eventually(|| hub2.status().state == StateName::Idle));
    assert_eq!(backend.requests(), 0);
    assert_eq!(backend.opens(), 1);
    hub.shutdown();
    hub2.shutdown();
}

#[test]
fn without_a_voiceprint_the_mic_is_never_touched() {
    let backend = Fake::new(MicAuth::NotDetermined, true, true, None);
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::NotEnrolled))));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(backend.opens(), 0);
    assert_eq!(backend.requests(), 0, "aucune fenêtre d'autorisation");
    hub.shutdown();
}

#[test]
fn denied_mic_disables_without_asking_and_retries_only_when_the_user_asks() {
    let backend = Fake::new(MicAuth::Denied, true, true, Some(profile()));
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::MicUnavailable))));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(backend.opens(), 0, "un micro refusé n'est pas ouvert");
    assert_eq!(backend.requests(), 0);
    let unavailable = |s: &[VoiceEventDto]| {
        s.iter()
            .filter(|e| **e == disabled(Reason::MicUnavailable))
            .count()
    };
    assert_eq!(unavailable(&seen.voice()), 1, "pas de boucle");

    // L'utilisateur autorise le micro dans les réglages du système puis réessaie.
    *backend.mic.status.lock().unwrap() = MicAuth::Authorized;
    hub.retry_mic().unwrap();
    assert!(eventually(|| backend.opens() == 1));
    assert!(eventually(|| hub.status().state == StateName::Idle));
    hub.shutdown();
}

#[test]
fn undetermined_mic_is_asked_once_at_startup_when_a_voice_is_enrolled() {
    let backend = Fake::new(MicAuth::NotDetermined, true, true, Some(profile()));
    let (hub, _seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| backend.opens() == 1));
    assert_eq!(backend.requests(), 1);
    hub.shutdown();
}

#[test]
fn refused_prompt_disables_the_mic() {
    let backend = Fake::new(MicAuth::NotDetermined, false, true, Some(profile()));
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::MicUnavailable))));
    assert_eq!(backend.requests(), 1);
    assert_eq!(backend.opens(), 0);
    hub.shutdown();
}

#[test]
fn the_voice_is_prewarmed_once_on_the_control_thread() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (hub, _seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| backend.opens() == 1));
    hub.retry_mic().unwrap();
    assert!(eventually(|| backend.opens() == 2));
    let rendered = backend.rendered();
    assert_eq!(
        rendered,
        [("ifa-voice-control".to_string(), PREWARM_TEXT.to_string())]
    );
    assert_eq!(backend.plays.load(Ordering::SeqCst), 0, "rien n'est joué");
    hub.shutdown();
}

/// The greeting arrives before the engine exists: it is said once the engine starts, not lost.
#[test]
fn a_reply_before_the_engine_starts_is_said_once_it_runs() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (hub, _seen) = hub(Arc::clone(&backend));
    hub.say("Bonjour, je suis là.").unwrap();
    assert_eq!(backend.plays.load(Ordering::SeqCst), 0);
    hub.start();
    assert!(eventually(|| backend.plays.load(Ordering::SeqCst) == 1));
    assert!(backend
        .rendered()
        .iter()
        .any(|(_, text)| text == "Bonjour, je suis là."));
    hub.shutdown();
}

/// « Nothing heard » goes to the orb, the bubble (its hint) and the setup's wake test.
#[test]
fn not_heard_reaches_the_orb_and_the_bubble() {
    let dto = VoiceEventDto::from(&VoiceEvent::NotHeard(ifa_voice::NotHeardReason::Empty));
    assert_eq!(
        voice_event_windows(&dto),
        &[ORB_WINDOW, BUBBLE_WINDOW, SETUP_WINDOW]
    );
}

#[test]
fn speech_is_rendered_on_the_engine_thread() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (hub, _seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| backend.opens() == 1));
    hub.say("Il est midi.").unwrap();
    assert!(eventually(|| backend.plays.load(Ordering::SeqCst) == 1));
    assert!(backend
        .rendered()
        .contains(&("ifa-voice".to_string(), "Il est midi.".to_string())));
    hub.shutdown();
}

// --- commande et salut --------------------------------------------------------------------------

#[test]
fn owner_command_goes_to_the_brain() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let tx = backend.feed();
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| hub.status().state == StateName::Idle));
    send(&tx, quiet(10));
    send(&tx, tone(40));
    send(&tx, quiet(20));
    assert!(eventually(|| !seen.utterances.lock().unwrap().is_empty()));
    let utterance = seen.utterances.lock().unwrap()[0].clone();
    assert_eq!(utterance.text, "quelle heure est-il ?");
    assert_eq!(utterance.lang, "fr");
    assert!(utterance.at > 1_600_000_000_000);
    assert!(seen.voice().contains(&VoiceEventDto::Utterance {
        text: "quelle heure est-il ?".into(),
        lang: "fr".into(),
        score: 1.0
    }));
    hub.shutdown();
}

/// The brain greets (it knows the session and the setting): the core never speaks on its own
/// at startup, nor after a mic retry.
#[test]
fn no_greeting_from_core() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (hub, _seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| hub.status().state == StateName::Idle));
    hub.retry_mic().unwrap();
    assert!(eventually(|| backend.opens() == 2));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(backend.plays.load(Ordering::SeqCst), 0);
    hub.shutdown();
}

/// `listenAfter` reaches the engine: the window opens after the reply with an enrolled voice;
/// without one, the reply is only spoken.
#[test]
fn listen_after_ignored_when_voice_off() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| hub.status().state == StateName::Idle));
    hub.say_then_listen("C'est fait ?", || true).unwrap();
    assert!(eventually(|| seen
        .voice()
        .contains(&VoiceEventDto::AwaitingCommand)));
    hub.shutdown();

    let backend = Fake::new(MicAuth::NotDetermined, true, true, None);
    let (hub, seen) = self::hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::NotEnrolled))));
    hub.say_then_listen("C'est fait ?", || true).unwrap();
    assert!(eventually(|| backend.plays.load(Ordering::SeqCst) == 1));
    std::thread::sleep(Duration::from_millis(200));
    assert!(!seen.voice().contains(&VoiceEventDto::AwaitingCommand));
    assert_eq!(backend.opens(), 0);
    hub.shutdown();
}

/// A short closed-set answer reaches the brain marked `unverified`; a command never is.
#[test]
fn unverified_answer_is_marked_for_the_brain() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.inner.on_event(VoiceEvent::UnverifiedAnswer {
        text: "oui".into(),
        lang: "fr".into(),
    });
    hub.inner.on_event(VoiceEvent::Utterance {
        text: "quelle heure est-il ?".into(),
        lang: "fr".into(),
        score: 0.9,
        spoken: None,
    });
    let sent: Vec<Value> = seen
        .utterances
        .lock()
        .unwrap()
        .iter()
        .map(|u| {
            let mut v = serde_json::to_value(u).unwrap();
            v.as_object_mut().unwrap().remove("at");
            v
        })
        .collect();
    assert_eq!(
        sent,
        vec![
            json!({ "text": "oui", "lang": "fr", "unverified": true }),
            json!({ "text": "quelle heure est-il ?", "lang": "fr" }),
        ]
    );
    // The bubble gets its own kind for it.
    let dto = seen.voice()[0].clone();
    assert_eq!(
        serde_json::to_value(&dto).unwrap(),
        json!({ "kind": "unverifiedAnswer", "text": "oui", "lang": "fr" })
    );
    assert_eq!(voice_event_windows(&dto), [BUBBLE_WINDOW]);
    hub.shutdown();
}

/// A command the core used to answer a card is not shown as a command.
#[test]
fn utterance_answered_by_the_core_is_not_shown() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (hub, seen) = hub(Arc::clone(&backend));
    seen.answered.store(true, Ordering::SeqCst);
    let utterance = |text: &str| VoiceEvent::Utterance {
        text: text.into(),
        lang: "fr".into(),
        score: 0.9,
        spoken: None,
    };
    hub.inner.on_event(utterance("oui"));
    assert_eq!(seen.utterances.lock().unwrap()[0].text, "oui");
    assert!(!seen
        .voice()
        .iter()
        .any(|e| matches!(e, VoiceEventDto::Utterance { .. })));
    // No capture span from the engine: the speech start is unknown (never an approval).
    assert_eq!(
        seen.utterances.lock().unwrap()[0]
            .verified
            .as_ref()
            .unwrap()
            .started_at(),
        None
    );
    // The speech start is the engine's, from the audio sample clock.
    let start = Instant::now();
    hub.inner.on_event(VoiceEvent::Utterance {
        text: "oui".into(),
        lang: "fr".into(),
        score: 0.9,
        spoken: Some(ifa_voice::Spoken {
            start,
            end: start + Duration::from_millis(700),
        }),
    });
    let started = seen.utterances.lock().unwrap()[1]
        .verified
        .as_ref()
        .unwrap()
        .started_at();
    assert_eq!(started, Some(start));
    seen.answered.store(false, Ordering::SeqCst);
    hub.inner.on_event(utterance("quelle heure est-il ?"));
    assert!(seen
        .voice()
        .iter()
        .any(|e| matches!(e, VoiceEventDto::Utterance { .. })));
    hub.shutdown();
}

/// "Fa, stop": the voice has already cut the speech; the rest of the app (the agent's turn) is
/// told, and the UI sees the event.
#[test]
fn stop_requested_reaches_the_stop_hook() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.inner.on_event(VoiceEvent::StopRequested);
    assert_eq!(seen.stops.load(Ordering::SeqCst), 1);
    assert!(seen.voice().contains(&VoiceEventDto::StopRequested));
    hub.inner.on_event(VoiceEvent::AwaitingCommand);
    assert_eq!(seen.stops.load(Ordering::SeqCst), 1);
    hub.shutdown();
}

/// The two earcons go through the speech output (the echo canceller's reference holds them):
/// « Ifa » alone heard → Listen, « Fa, stop » → Stop; none once turned off.
/// Counting plays on the hub's output is the check: the engine's echo reference is that same
/// output's tap (`Playback::reference`), so whatever it plays is in the reference.
#[test]
fn earcon_goes_through_speech_output() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (hub, _seen) = hub(Arc::clone(&backend));
    let plays = || backend.plays.load(Ordering::SeqCst);
    hub.inner.on_event(VoiceEvent::AwaitingCommand);
    assert_eq!(plays(), 1);
    hub.inner.on_event(VoiceEvent::StopRequested);
    assert_eq!(plays(), 2);
    hub.inner.on_event(VoiceEvent::Rejected { score: 0.1 });
    assert_eq!(plays(), 2);
    hub.set_earcons(false);
    hub.inner.on_event(VoiceEvent::AwaitingCommand);
    hub.inner.on_event(VoiceEvent::StopRequested);
    assert_eq!(plays(), 2);
    hub.shutdown();
}

#[test]
fn level_reaches_the_orb_only() {
    let level = VoiceEventDto::from(&VoiceEvent::Level(0.5));
    assert_eq!(level, VoiceEventDto::Level { level: 0.5 });
    assert_eq!(voice_event_windows(&level), [ORB_WINDOW]);
    assert_eq!(
        serde_json::to_value(&level).unwrap(),
        serde_json::json!({ "kind": "level", "level": 0.5 })
    );
}

/// Each engine start on an opened mic gets a new frame hook (the taps' device-change point);
/// without a voiceprint the mic is not opened and no hook is asked for.
#[test]
fn frame_hook_at_each_mic_open() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| seen.frames.load(Ordering::SeqCst) > 0));
    assert_eq!(seen.hooks.load(Ordering::SeqCst), 1);
    hub.retry_mic().unwrap();
    assert!(eventually(|| seen.hooks.load(Ordering::SeqCst) == 2));
    hub.shutdown();

    let backend = Fake::new(MicAuth::Authorized, true, true, None);
    let (hub, seen) = self::hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::NotEnrolled))));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(seen.hooks.load(Ordering::SeqCst), 0);
    hub.shutdown();
}

/// A tap bound to listening opens the window of « Ifa » alone.
#[test]
fn listen_now_awaits_a_command() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| hub.status().state == StateName::Idle));
    hub.listen_now();
    assert!(eventually(|| seen
        .voice()
        .contains(&VoiceEventDto::AwaitingCommand)));
    hub.stop_speaking();
    assert!(eventually(|| hub.status().state == StateName::Idle));
    hub.shutdown();
}

#[test]
fn calibrated_thresholds_reach_the_engine() {
    let mut cfg = EngineCfg::default();
    apply_thresholds(
        &mut cfg,
        &Thresholds {
            accept: 0.66,
            window: 0.52,
            stop: 0.33,
            follow_up_floor: 0.55,
        },
    );
    assert_eq!(
        (
            cfg.accept_threshold,
            cfg.window_threshold,
            cfg.stop_threshold,
            cfg.follow_up_floor
        ),
        (0.66, 0.52, 0.33, 0.55)
    );
}

#[test]
fn reply_text_is_read_from_the_notification() {
    assert_eq!(
        reply_text(&json!({ "text": "Tu as dit : bonjour" })),
        Some("Tu as dit : bonjour")
    );
    assert_eq!(reply_text(&json!({ "text": 3 })), None);
    assert_eq!(reply_text(&json!({})), None);
    assert_eq!(
        reply_text(&json!({ "text": "x".repeat(MAX_SAY_CHARS + 1) })),
        None
    );
}

#[test]
fn shortcuts_are_validated() {
    assert!(parse_shortcut(DEFAULT_PTT_SHORTCUT).is_ok());
    assert!(parse_shortcut("CmdOrControl+Shift+K").is_ok());
    assert!(parse_shortcut("pas un raccourci").is_err());
    assert!(parse_shortcut("").is_err());
}

#[test]
fn texts_come_from_fr_json() {
    let phrases = &fr().enroll.phrases;
    let commands = phrases
        .iter()
        .filter(|p| p.kind == PhraseKind::Command)
        .count();
    let stops = phrases.len() - commands;
    assert!(ifa_voice::calibration::COMMANDS.contains(&commands));
    assert!(ifa_voice::calibration::STOPS.contains(&stops));
}

#[test]
fn window_titles_auth_reason_and_enroll_errors_come_from_fr_json() {
    assert_eq!(enroll_window_title(), "Ifa — Enregistrer ma voix");
    assert_eq!(reenroll_reason(), "remplacer votre empreinte vocale");
    let fr: Value = serde_json::from_str(texts::FR_JSON).unwrap();
    let errors = &fr["voice"]["enroll"]["errors"];
    for code in ENROLL_ERROR_CODES {
        assert!(
            errors[code].as_str().is_some_and(|t| !t.is_empty()),
            "fr.json : voice.enroll.errors.{code} manquant"
        );
    }
}

#[test]
fn enroll_failures_are_reported_as_codes() {
    use ifa_voice::calibration::CalibrationError;
    let cases = [
        (enroll::EnrollError::MicSilent, "micDenied"),
        (enroll::EnrollError::NotEnoughSpeech, "notEnoughSpeech"),
        (enroll::EnrollError::PhraseTimeout(2), "phraseTimeout"),
        (
            enroll::EnrollError::Calibration(CalibrationError::WeakVoice { mean: 0.6 }),
            "weakVoice",
        ),
        (
            enroll::EnrollError::Voice(VoiceError::ModelMissing("x".into())),
            "modelsMissing",
        ),
        (
            enroll::EnrollError::Voice(VoiceError::Onnx("x".into())),
            "engineUnavailable",
        ),
    ];
    for (error, code) in cases {
        assert_eq!(enroll_message(&error), code);
        assert!(ENROLL_ERROR_CODES.contains(&code));
    }
}

#[test]
fn utterances_go_to_the_bubble_window_only() {
    let utterance = VoiceEventDto::Utterance {
        text: "secret".into(),
        lang: "fr".into(),
        score: 0.9,
    };
    // The transcription is shown in the agent bubble, the only window that receives it; the
    // setup's wake test gets a text-free acceptance.
    assert_eq!(voice_event_windows(&utterance), [BUBBLE_WINDOW]);
    assert_eq!(
        voice_event_windows(&VoiceEventDto::CommandAccepted),
        [SETUP_WINDOW]
    );
    assert_eq!(
        serde_json::to_value(VoiceEventDto::CommandAccepted).unwrap(),
        json!({ "kind": "commandAccepted" })
    );
    assert_eq!(
        voice_event_windows(&VoiceEventDto::Rejected { score: 0.1 }),
        [ORB_WINDOW, SETUP_WINDOW]
    );
    assert_eq!(
        voice_event_windows(&state(StateName::Idle, None)),
        [ORB_WINDOW, SETTINGS_WINDOW, SETUP_WINDOW]
    );
    for other in [
        VoiceEventDto::AwaitingCommand,
        VoiceEventDto::StopRequested,
        VoiceEventDto::Error {
            message: "x".into(),
        },
    ] {
        assert_eq!(voice_event_windows(&other), [ORB_WINDOW], "{other:?}");
    }
}

#[test]
fn unknown_voices_are_refused() {
    let backend = Fake::new(MicAuth::Authorized, true, true, None);
    let (hub, _seen) = hub(backend);
    assert!(hub.set_voice("fr-1").is_ok());
    assert!(hub.set_voice("").is_ok());
    assert!(hub.set_voice("inconnue").is_err());
    assert_eq!(hub.voices()[0].quality, "enhanced");
    hub.shutdown();
}

// --- enrôlement ---------------------------------------------------------------------------------

/// Parole libre (30 s entendues), puis chaque phrase de `fr.json`.
fn enrollment_frames() -> Vec<[f32; FRAME]> {
    let mut frames = Vec::new();
    for _ in 0..24 {
        frames.extend(tone(40));
        frames.extend(quiet(10));
    }
    for phrase in &fr().enroll.phrases {
        frames.extend(quiet(10));
        frames.extend(tone(if phrase.kind == PhraseKind::Command {
            40
        } else {
            15
        }));
        frames.extend(quiet(30));
    }
    frames
}

/// [`enrollment_frames`], then five « Ifa » takes, each after a pause.
fn enrollment_frames_with_takes() -> Vec<[f32; FRAME]> {
    let mut frames = enrollment_frames();
    for _ in 0..5 {
        frames.extend(quiet(50));
        frames.extend(tone(15));
        frames.extend(quiet(30));
    }
    frames
}

fn wait_until(
    rt: &tokio::runtime::Runtime,
    f: impl std::future::Future<Output = Result<(), String>>,
) -> Result<(), String> {
    rt.block_on(async {
        tokio::time::timeout(WAIT, f)
            .await
            .unwrap_or(Err("délai".into()))
    })
}

#[test]
fn enrollment_stores_a_calibrated_profile_and_listens_again() {
    let backend = Fake::new(MicAuth::NotDetermined, true, true, None);
    let tx_enroll = backend.feed();
    let (hub, seen) = hub(Arc::clone(&backend));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    hub.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::NotEnrolled))));

    wait_until(&rt, hub.enroll_start()).unwrap();
    assert_eq!(
        backend.requests(),
        1,
        "l'enrôlement demande l'accès au micro"
    );
    assert!(hub.status().enrolling);
    send(&tx_enroll, enrollment_frames());
    assert!(eventually(|| seen
        .enroll()
        .contains(&EnrollEvent::Captured)));
    wait_until(&rt, hub.enroll_finish()).unwrap();

    let stored = backend
        .profile
        .lock()
        .unwrap()
        .clone()
        .expect("profil rangé");
    assert!(stored.thresholds.is_valid());
    assert!(eventually(
        || hub.status().enrolled && hub.status().state == StateName::Idle
    ));
    assert_eq!(
        backend.opens(),
        2,
        "micro de l'enrôlement, puis celui du moteur"
    );
    assert!(!hub.status().enrolling);
    assert_eq!(
        backend.auths.load(Ordering::SeqCst),
        0,
        "premier enrôlement : pas d'authentification"
    );
    hub.shutdown();
}

#[test]
fn enrollment_learns_the_wake_verifier_only_with_the_wake_models() {
    for wake_models in [false, true] {
        let mut backend = Fake::new(MicAuth::Authorized, true, true, None);
        Arc::get_mut(&mut backend).unwrap().wake_models = wake_models;
        let tx = backend.feed();
        let (hub, seen) = hub(Arc::clone(&backend));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        hub.start();
        wait_until(&rt, hub.enroll_start()).unwrap();
        send(&tx, enrollment_frames_with_takes());
        assert!(eventually(|| seen
            .enroll()
            .contains(&EnrollEvent::Captured)));
        wait_until(&rt, hub.enroll_finish()).unwrap();
        let takes = seen
            .enroll()
            .iter()
            .filter(|e| matches!(e, EnrollEvent::WakeTake { .. }))
            .count();
        assert_eq!(takes, if wake_models { 5 } else { 0 });
        let stored = backend.profile.lock().unwrap().clone().unwrap();
        assert_eq!(stored.wake_verifier.is_some(), wake_models);
        // The restarted engine gets it with the voiceprint.
        assert!(eventually(|| hub.status().state == StateName::Idle));
        assert_eq!(backend.verifiers.lock().unwrap().last(), Some(&wake_models));
        hub.shutdown();
    }
}

#[test]
fn enrollment_with_a_denied_mic_fails_without_stopping_the_voice() {
    let backend = Fake::new(MicAuth::Denied, true, true, None);
    let (hub, _seen) = hub(Arc::clone(&backend));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    hub.start();
    assert_eq!(
        wait_until(&rt, hub.enroll_start()),
        Err("micDenied".to_string())
    );
    assert_eq!(backend.opens(), 0);
    assert_eq!(backend.requests(), 0);
    hub.say("Bonjour.").unwrap();
    hub.shutdown();
}

#[test]
fn a_silent_mic_fails_the_enrollment_and_the_voice_comes_back() {
    let backend = Fake::new(MicAuth::Authorized, true, true, None);
    let tx = backend.feed();
    let (hub, seen) = hub(Arc::clone(&backend));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    hub.start();
    wait_until(&rt, hub.enroll_start()).unwrap();
    send(&tx, vec![[0.0; FRAME]; 200]);
    assert!(eventually(|| seen.enroll().contains(
        &EnrollEvent::Failed {
            message: "micDenied".into()
        }
    )));
    assert!(eventually(|| !hub.status().enrolling));
    assert!(eventually(|| hub.say("Bonjour.").is_ok()));
    assert_eq!(backend.profile.lock().unwrap().clone(), None);
    hub.shutdown();
}

#[test]
fn cancelled_enrollment_keeps_the_previous_voice() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let _tx = backend.feed(); // micro du moteur
    let tx = backend.feed(); // micro de l'enrôlement
    let (hub, _seen) = hub(Arc::clone(&backend));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    hub.start();
    assert!(eventually(|| backend.opens() == 1));
    wait_until(&rt, hub.enroll_start()).unwrap();
    send(&tx, tone(20));
    hub.enroll_cancel();
    assert!(eventually(|| backend.opens() == 3), "la voix repart");
    assert!(eventually(|| !hub.status().enrolling));
    assert_eq!(backend.profile.lock().unwrap().clone(), Some(profile()));
    hub.shutdown();
}
// --- revue : moteur indisponible, profil illisible, réenregistrement protégé -------------------

#[test]
fn engine_load_failure_is_not_reported_as_missing_models() {
    let mut fake = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    Arc::get_mut(&mut fake).unwrap().engine_broken = true;
    let (hub, seen) = hub(Arc::clone(&fake));
    hub.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::EngineUnavailable))));
    let status = hub.status();
    assert_eq!(status.reason, Some(Reason::EngineUnavailable));
    assert_eq!(
        status.models_command, None,
        "pas de téléchargement à proposer"
    );
    assert!(!seen.voice().contains(&disabled(Reason::ModelsMissing)));
    assert_eq!(fake.opens(), 0);
    hub.shutdown();
}

/// A refused wake-word model keeps the voice working (transcript detector) and says so in the
/// settings; models simply not shipped yet say nothing.
#[test]
fn refused_wake_model_is_shown_but_the_voice_still_listens() {
    let mut fake = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    Arc::get_mut(&mut fake).unwrap().wake_refused = true;
    let (voice, _seen) = hub(Arc::clone(&fake));
    voice.start();
    assert!(eventually(|| voice.status().state == StateName::Idle));
    let status = voice.status();
    assert!(status.wake_model_refused);
    assert_eq!(status.reason, None);
    assert_eq!(
        serde_json::to_value(&status).unwrap()["wakeModelRefused"],
        json!(true)
    );
    voice.shutdown();

    let fake = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (voice, _seen) = hub(Arc::clone(&fake));
    voice.start();
    assert!(eventually(|| voice.status().state == StateName::Idle));
    assert!(!voice.status().wake_model_refused);
    assert!(serde_json::to_value(voice.status())
        .unwrap()
        .get("wakeModelRefused")
        .is_none());
    voice.shutdown();
}

#[test]
fn unreadable_profile_is_reported_and_reread_on_retry() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    backend.profile_error.store(true, Ordering::SeqCst);
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::ProfileUnreadable))));
    assert!(!seen.voice().contains(&disabled(Reason::NotEnrolled)));
    assert_eq!(hub.status().reason, Some(Reason::ProfileUnreadable));
    assert_eq!(backend.opens(), 0);
    backend.profile_error.store(false, Ordering::SeqCst);
    hub.retry_mic().unwrap();
    assert!(eventually(|| hub.status().state == StateName::Idle));
    assert!(hub.status().enrolled);
    hub.shutdown();
}

fn reenroll(grant: bool) -> (Arc<Fake>, Result<(), String>) {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    backend.auth_grant.store(grant, Ordering::SeqCst);
    let _engine_mic = backend.feed();
    let tx = backend.feed();
    let (hub, seen) = hub(Arc::clone(&backend));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    hub.start();
    assert!(eventually(|| backend.opens() == 1));
    wait_until(&rt, hub.enroll_start()).unwrap();
    send(&tx, enrollment_frames());
    assert!(eventually(|| seen
        .enroll()
        .contains(&EnrollEvent::Captured)));
    let result = wait_until(&rt, hub.enroll_finish());
    assert!(eventually(|| hub.status().state == StateName::Idle));
    hub.shutdown();
    (backend, result)
}

#[test]
fn replacing_a_voiceprint_needs_the_owner() {
    let (backend, result) = reenroll(false);
    assert_eq!(result, Err("authFailed".to_string()));
    assert_eq!(backend.auths.load(Ordering::SeqCst), 1);
    assert_eq!(
        backend.profile.lock().unwrap().clone(),
        Some(profile()),
        "l'ancienne empreinte reste"
    );
    let (backend, result) = reenroll(true);
    assert_eq!(result, Ok(()));
    assert_eq!(backend.auths.load(Ordering::SeqCst), 1);
    let stored = backend.profile.lock().unwrap().clone().unwrap();
    assert_ne!(stored, profile(), "nouveau profil calibré");
}

#[test]
fn a_captured_but_unfinished_enrollment_times_out() {
    let backend = Fake::new(MicAuth::Authorized, true, true, None);
    let tx = backend.feed();
    let cfg = EnrollCfg {
        captured_timeout: Duration::from_millis(200),
        ..EnrollCfg::default()
    };
    let (hub, seen) = hub_with(Arc::clone(&backend), cfg);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    hub.start();
    wait_until(&rt, hub.enroll_start()).unwrap();
    send(&tx, enrollment_frames());
    assert!(eventually(|| seen
        .enroll()
        .contains(&EnrollEvent::Captured)));
    assert!(eventually(|| !hub.status().enrolling));
    assert!(eventually(|| hub.say("Bonjour.").is_ok()), "la voix repart");
    assert_eq!(backend.profile.lock().unwrap().clone(), None);
    hub.shutdown();
}

#[test]
fn a_panicking_job_does_not_stop_the_control_thread() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (hub, _seen) = hub(Arc::clone(&backend));
    hub.post(|_| panic!("tâche en échec"));
    hub.start();
    assert!(eventually(|| backend.opens() == 1));
    hub.shutdown();
}

#[test]
fn shutdown_without_a_control_thread_still_stops_the_engine() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (hub, _seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| backend.opens() == 1));
    hub.inner.control.lock().unwrap().take();
    hub.shutdown();
    assert!(hub.inner.state.lock().unwrap().engine.is_none());
}

// --- gardes : réenregistrement, micro pendant l'enrôlement, verrou empoisonné ------------------

/// Un coffre illisible contient peut-être une empreinte : la remplacer exige le propriétaire.
#[test]
fn unreadable_profile_cannot_be_replaced_without_the_owner() {
    let backend = Fake::new(MicAuth::Authorized, true, true, None);
    backend.profile_error.store(true, Ordering::SeqCst);
    backend.auth_grant.store(false, Ordering::SeqCst);
    let tx = backend.feed();
    let (hub, seen) = hub(Arc::clone(&backend));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    hub.start();
    assert!(eventually(
        || hub.status().reason == Some(Reason::ProfileUnreadable)
    ));
    wait_until(&rt, hub.enroll_start()).unwrap();
    send(&tx, enrollment_frames());
    assert!(eventually(|| seen
        .enroll()
        .contains(&EnrollEvent::Captured)));
    assert_eq!(
        wait_until(&rt, hub.enroll_finish()),
        Err("authFailed".to_string())
    );
    assert_eq!(backend.auths.load(Ordering::SeqCst), 1);
    assert_eq!(
        backend.profile.lock().unwrap().clone(),
        None,
        "rien n'est rangé"
    );
    hub.shutdown();
}

#[test]
fn retrying_the_mic_during_an_enrollment_is_refused() {
    let backend = Fake::new(MicAuth::Authorized, true, true, None);
    let _tx = backend.feed();
    let (hub, _seen) = hub(Arc::clone(&backend));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    hub.start();
    wait_until(&rt, hub.enroll_start()).unwrap();
    assert_eq!(backend.opens(), 1);
    assert_eq!(hub.retry_mic(), Err("busy".to_string()));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        backend.opens(),
        1,
        "le micro de l'enrôlement n'est pas repris"
    );
    assert!(hub.status().enrolling);
    hub.enroll_cancel();
    hub.shutdown();
}

/// Une tâche qui panique en tenant l'état ne rend pas la voix muette.
#[test]
fn a_panic_holding_the_state_lock_does_not_break_the_hub() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let (hub, _seen) = hub(Arc::clone(&backend));
    hub.post(|inner| {
        let _guard = inner.state.lock().unwrap();
        panic!("panique, état verrouillé");
    });
    hub.start();
    assert!(eventually(|| backend.opens() == 1));
    assert!(eventually(|| hub.status().state == StateName::Idle));
    hub.shutdown();
}

// --- réouverture automatique du micro -----------------------------------------------------------

#[test]
fn a_lost_authorized_mic_is_reopened_automatically() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    backend.failing_opens.store(2, Ordering::SeqCst);
    let (hub, seen) = hub_retry(Arc::clone(&backend), [10, 20, 30]);
    hub.start();
    assert!(
        eventually(|| backend.opens() == 3),
        "deux micros perdus, le troisième tient"
    );
    assert!(eventually(|| hub.status().state == StateName::Idle));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(backend.opens(), 3, "plus d'essai une fois le micro revenu");
    assert_eq!(backend.requests(), 0, "jamais de demande d'autorisation");
    assert!(seen.voice().contains(&disabled(Reason::MicUnavailable)));
    hub.shutdown();
}

#[test]
fn automatic_mic_reopens_stop_after_three_tries_until_the_user_retries() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    backend.failing_opens.store(usize::MAX, Ordering::SeqCst);
    let (hub, _seen) = hub_retry(Arc::clone(&backend), [10, 20, 30]);
    hub.start();
    assert!(
        eventually(|| backend.opens() == 4),
        "ouverture + trois essais"
    );
    assert!(eventually(
        || hub.status().reason == Some(Reason::MicUnavailable)
    ));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(backend.opens(), 4, "pas de quatrième essai automatique");
    assert_eq!(hub.status().reason, Some(Reason::MicUnavailable));

    // Bouton « Réessayer » : un essai, puis de nouveau trois réouvertures automatiques.
    hub.retry_mic().unwrap();
    assert!(eventually(|| backend.opens() == 8));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(backend.opens(), 8);
    assert_eq!(backend.requests(), 0);
    hub.shutdown();
}

#[test]
fn a_lost_mic_is_not_reopened_once_access_is_withdrawn() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    backend.failing_opens.store(usize::MAX, Ordering::SeqCst);
    let (hub, seen) = hub_retry(Arc::clone(&backend), [300, 300, 300]);
    hub.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::MicUnavailable))));
    // Accès retiré dans les réglages du système avant l'essai programmé.
    *backend.mic.status.lock().unwrap() = MicAuth::Denied;
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(backend.opens(), 1, "micro refusé : aucune réouverture");
    assert_eq!(backend.requests(), 0);
    hub.shutdown();
}

#[test]
fn a_pending_automatic_reopen_is_dropped_by_a_user_retry() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    backend.failing_opens.store(1, Ordering::SeqCst);
    let (hub, seen) = hub_retry(Arc::clone(&backend), [300, 300, 300]);
    hub.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::MicUnavailable))));
    hub.retry_mic().unwrap();
    assert!(eventually(|| backend.opens() == 2));
    assert!(eventually(|| hub.status().state == StateName::Idle));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(backend.opens(), 2, "l'essai programmé est périmé");
    hub.shutdown();
}

#[test]
fn a_cancel_during_the_owner_check_keeps_the_previous_voiceprint() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let _engine_mic = backend.feed();
    let tx = backend.feed();
    let (hub, seen) = hub(Arc::clone(&backend));
    *backend.cancel_on_auth.lock().unwrap() = Some(hub.clone());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    hub.start();
    assert!(eventually(|| backend.opens() == 1));
    wait_until(&rt, hub.enroll_start()).unwrap();
    send(&tx, enrollment_frames());
    assert!(eventually(|| seen
        .enroll()
        .contains(&EnrollEvent::Captured)));
    let result = wait_until(&rt, hub.enroll_finish());
    assert_eq!(result, Err("cancelled".to_string()));
    assert_eq!(
        backend.auths.load(Ordering::SeqCst),
        1,
        "authentifié, puis annulé"
    );
    assert_eq!(
        backend.profile.lock().unwrap().clone(),
        Some(profile()),
        "rien n'est rangé après l'annulation"
    );
    assert!(eventually(|| hub.status().state == StateName::Idle));
    assert!(!hub.status().enrolling);
    hub.shutdown();
}

#[test]
fn voiceprint_known_before_start_reads_the_vault_first() {
    // The first-launch check can ask before `start`: the vault is read, never guessed empty.
    let known = |backend: Arc<Fake>| {
        let (h, _) = hub(backend);
        assert!(!h.may_hold_voiceprint(), "nothing read yet");
        tauri::async_runtime::block_on(h.voiceprint_after_load())
    };
    assert_eq!(
        known(Fake::new(MicAuth::Authorized, true, true, Some(profile()))),
        Ok(true)
    );
    assert_eq!(
        known(Fake::new(MicAuth::Authorized, true, true, None)),
        Ok(false)
    );
    // An unreadable vault may hold one.
    let locked = Fake::new(MicAuth::Authorized, true, true, None);
    locked.profile_error.store(true, Ordering::SeqCst);
    assert_eq!(known(locked), Ok(true));
}

// --- dictation --------------------------------------------------------------------------------

/// Samples of `pcm` equal to `v` (the frames the test sent, not the fake mic's filler).
fn count_of(pcm: &[f32], v: f32) -> usize {
    pcm.iter().filter(|&&s| s == v).count()
}

#[test]
fn dictation_shares_the_listening_engines_mic() {
    let backend = Fake::new(MicAuth::Authorized, true, true, Some(profile()));
    let tx = backend.feed();
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| hub.status().state == StateName::Idle));
    assert_eq!(backend.opens(), 1);
    assert!(hub.dictation_begin(None).is_ok());
    std::thread::sleep(Duration::from_millis(50));
    for _ in 0..10 {
        tx.send([0.25; FRAME]).unwrap();
    }
    std::thread::sleep(Duration::from_millis(300));
    let pcm = hub
        .dictation_end()
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert!(
        count_of(&pcm, 0.25) > 0,
        "the engine's frames (echo-cancelled) reach the dictation"
    );
    assert_eq!(backend.opens(), 1, "no second microphone");
    assert!(seen.utterances.lock().unwrap().is_empty());
    hub.shutdown();
}

#[test]
fn dictation_without_a_voiceprint_opens_its_own_mic_until_release() {
    let backend = Fake::new(MicAuth::Authorized, true, true, None);
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::NotEnrolled))));
    assert_eq!(backend.opens(), 0);
    let tx = backend.feed();
    let (live_tx, live) = crossbeam_channel::bounded(64);
    assert!(
        hub.dictation_begin(Some(live_tx)).is_ok(),
        "the key press is the owner's act"
    );
    assert_eq!(backend.opens(), 1);
    for _ in 0..10 {
        tx.send([0.25; FRAME]).unwrap();
    }
    std::thread::sleep(Duration::from_millis(300));
    let pcm = hub
        .dictation_end()
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert_eq!(count_of(&pcm, 0.25), 10 * FRAME);
    // Live text saw the same frames as they came.
    assert_eq!(live.try_iter().flatten().collect::<Vec<f32>>(), pcm);
    assert!(seen
        .voice()
        .iter()
        .any(|e| matches!(e, VoiceEventDto::DictationLevel { level } if *level > 0.0)));
    // Released: the dictation microphone closes.
    assert!(eventually(|| tx.send([0.0; FRAME]).is_err()));
    assert!(seen.utterances.lock().unwrap().is_empty());
    assert_eq!(
        seen.frames.load(Ordering::SeqCst),
        0,
        "never the taps, the wake word or the voiceprint"
    );
    assert_eq!(backend.requests(), 0);
    hub.shutdown();
}

#[test]
fn dictation_cancel_closes_its_own_mic() {
    let backend = Fake::new(MicAuth::Authorized, true, true, None);
    let (hub, seen) = hub(Arc::clone(&backend));
    hub.start();
    assert!(eventually(|| seen
        .voice()
        .contains(&disabled(Reason::NotEnrolled))));
    let tx = backend.feed();
    assert!(hub.dictation_begin(None).is_ok());
    hub.dictation_cancel();
    assert!(eventually(|| tx.send([0.0; FRAME]).is_err()));
    assert!(hub
        .dictation_end()
        .recv_timeout(Duration::from_secs(1))
        .map_or(true, |r| r.is_err()));
    hub.shutdown();
}

#[test]
fn dictation_without_mic_permission_never_prompts() {
    for auth in [MicAuth::NotDetermined, MicAuth::Denied, MicAuth::Restricted] {
        let backend = Fake::new(auth, true, true, None);
        let (hub, seen) = hub(Arc::clone(&backend));
        hub.start();
        assert!(eventually(|| seen
            .voice()
            .iter()
            .any(|e| matches!(e, VoiceEventDto::State { .. }))));
        assert!(hub.dictation_begin(None).is_err());
        assert_eq!(backend.opens(), 0);
        assert_eq!(
            backend.requests(),
            0,
            "never a prompt from the dictation key"
        );
        hub.shutdown();
    }
}
