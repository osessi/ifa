//! Moteur vocal : enchaînement des états, refus sans transcription, désactivations, mode
//! parole (annulation d'écho, « Fa, stop », baisse du volume), pousser-pour-parler.
//!
//! Les tests sans modèle utilisent des briques factices. Les tests `#[ignore]` exigent les
//! modèles (Silero, WeSpeaker, whisper base et small, ONNX Runtime) :
//! `IFA_MODELS_DIR=... cargo test -p ifa-voice --test engine -- --ignored --test-threads=1`.

use crossbeam_channel::{unbounded, Receiver, Sender};
use ifa_voice::tts::{Synth, VoiceInfo};
use ifa_voice::wake::{OnnxClassifier, OwwEmbedder, OwwWake};
use ifa_voice::{
    enroll, init_onnx, AudioSource, DisabledReason, Embedder, EngineCfg, EngineDeps, Lang,
    ModelPaths, NotHeardReason, Playback, Playing, ProbSource, Reference, Segment, SpeakerModel,
    Stt, Transcriber, TranscriptWake, Vad, VoiceEngine, VoiceError, VoiceEvent, VoiceState,
    Voiceprint, WakeDetector, WakeMatch, WakeModel, WakeWords, WavSource, WhisperSize, FRAME,
    SAMPLE_RATE, WAKE_PROMPT,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const DIM: usize = 256;
const FRAME_DURATION: Duration = Duration::from_millis(32);

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn wav_pcm(name: &str) -> Vec<f32> {
    let mut source = WavSource::open(fixture(name)).expect("fixture WAV");
    let mut pcm = Vec::new();
    while let Some(frame) = source.next_frame().expect("trame") {
        pcm.extend_from_slice(&frame);
    }
    pcm
}

fn wav(name: &str) -> Box<dyn AudioSource> {
    Box::new(WavSource::open(fixture(name)).expect("fixture WAV"))
}

fn unit(axis: usize) -> Vec<f32> {
    let mut v = vec![0.0; DIM];
    v[axis] = 1.0;
    v
}

fn owner_print() -> Voiceprint {
    Voiceprint::from_vec(unit(0))
}

// --- événements ------------------------------------------------------------------------------

type Log = Mutex<Vec<(Instant, VoiceEvent)>>;

#[derive(Clone, Default)]
struct Events(Arc<(Log, Condvar)>);

impl Events {
    fn sink(&self) -> impl Fn(VoiceEvent) + Send + 'static {
        let events = self.clone();
        move |event| {
            let (list, cond) = &*events.0;
            list.lock().unwrap().push((Instant::now(), event));
            cond.notify_all();
        }
    }

    /// Every event, utterances without their capture span (see [`Events::spoken`]).
    fn all(&self) -> Vec<VoiceEvent> {
        self.0
             .0
            .lock()
            .unwrap()
            .iter()
            .map(|(_, e)| match e {
                VoiceEvent::Utterance {
                    text, lang, score, ..
                } => VoiceEvent::Utterance {
                    text: text.clone(),
                    lang: lang.clone(),
                    score: *score,
                    spoken: None,
                },
                e => e.clone(),
            })
            .collect()
    }

    /// Capture span of each utterance, with when it was emitted.
    fn spoken(&self) -> Vec<(Instant, Option<ifa_voice::Spoken>)> {
        self.0
             .0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(at, e)| match e {
                VoiceEvent::Utterance { spoken, .. } => Some((*at, *spoken)),
                _ => None,
            })
            .collect()
    }

    fn at(&self, pred: impl Fn(&VoiceEvent) -> bool) -> Option<Instant> {
        self.0
             .0
            .lock()
            .unwrap()
            .iter()
            .find(|(_, e)| pred(e))
            .map(|(t, _)| *t)
    }

    /// Attend un événement qui vérifie `pred` ; `false` après `timeout`.
    fn wait_for(&self, timeout: Duration, pred: impl Fn(&VoiceEvent) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        let (list, cond) = &*self.0;
        let mut guard = list.lock().unwrap();
        loop {
            if guard.iter().any(|(_, e)| pred(e)) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            guard = cond.wait_timeout(guard, deadline - now).unwrap().0;
        }
    }

    fn count(&self, pred: impl Fn(&VoiceEvent) -> bool) -> usize {
        self.0
             .0
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, e)| pred(e))
            .count()
    }
}

/// Attend que `cond` soit vraie (scrutée toutes les 10 ms) ; `false` après `timeout`.
fn eventually(timeout: Duration, cond: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    cond()
}

fn is_state(state: VoiceState) -> impl Fn(&VoiceEvent) -> bool {
    move |e| *e == VoiceEvent::State(state)
}

fn is_utterance(e: &VoiceEvent) -> bool {
    matches!(e, VoiceEvent::Utterance { .. })
}

fn is_rejected(e: &VoiceEvent) -> bool {
    matches!(e, VoiceEvent::Rejected { .. })
}

/// `expected` apparaît dans `events`, dans cet ordre (d'autres événements peuvent s'intercaler).
fn assert_in_order(events: &[VoiceEvent], expected: &[VoiceEvent]) {
    let mut it = events.iter();
    for want in expected {
        assert!(
            it.any(|e| e == want),
            "{want:?} manquant ou hors d'ordre dans {events:?}"
        );
    }
}

// --- briques factices ------------------------------------------------------------------------

/// VAD factice : parole dès que la trame dépasse −40 dBFS.
struct EnergyVad;

impl ProbSource for EnergyVad {
    fn prob(&mut self, frame: &[f32]) -> Result<f32, VoiceError> {
        let rms = (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt();
        Ok(if rms > 0.01 { 0.9 } else { 0.0 })
    }
    fn reset(&mut self) {}
}

#[derive(Default)]
struct Calls {
    embed: AtomicUsize,
    embed_at: Mutex<Vec<Instant>>,
    check: AtomicUsize,
    /// Fin (échantillon du flux) de chaque segment passé au détecteur factice.
    checked_end: Mutex<Vec<usize>>,
    /// Samples fed to the fake detector when each segment was checked.
    fed_at_check: Mutex<Vec<usize>>,
    /// Samples fed to the fake detector ([`WakeDetector::feed`]).
    fed: AtomicUsize,
    stream_starts: AtomicUsize,
    stream_ends: AtomicUsize,
    /// Amorce et longueur de chaque transcription.
    transcribe: Mutex<Vec<(Option<String>, usize)>>,
    speaking: Mutex<Vec<bool>>,
    render: Mutex<Vec<(String, Option<String>)>>,
    /// Libérations demandées : (brique, inactivité).
    unloads: Mutex<Vec<(&'static str, Duration)>>,
}

impl Calls {
    fn checks(&self) -> usize {
        self.check.load(Ordering::SeqCst)
    }
    fn transcriptions(&self) -> usize {
        self.transcribe.lock().unwrap().len()
    }
    fn unloads(&self) -> Vec<(&'static str, Duration)> {
        self.unloads.lock().unwrap().clone()
    }
    fn speaking(&self) -> Vec<bool> {
        self.speaking.lock().unwrap().clone()
    }
}

/// Crête sous laquelle [`FakeEmbedder`] reconnaît la « deuxième voix » (fixtures à 0,7 de
/// crête, atténuées par 4 : 0,175).
const QUIET_PEAK: f32 = 0.3;

/// Atténue des trames : la « deuxième voix » de [`FakeEmbedder::quiet`].
fn quieter(frames: &[[f32; FRAME]]) -> Vec<[f32; FRAME]> {
    frames.iter().map(|f| f.map(|s| s * 0.25)).collect()
}

struct FakeEmbedder {
    /// Embeddings rendus dans l'ordre des appels, puis `result`.
    sequence: std::collections::VecDeque<Vec<f32>>,
    /// Une « deuxième voix » factice : un clip dont la crête reste sous `QUIET_PEAK` (audio
    /// atténué par le test) reçoit cet embedding, quel que soit l'ordre des appels.
    quiet: Option<Vec<f32>>,
    result: Result<Vec<f32>, VoiceError>,
    calls: Arc<Calls>,
}

impl Embedder for FakeEmbedder {
    fn embed(&mut self, pcm: &[f32]) -> Result<Vec<f32>, VoiceError> {
        self.calls.embed_at.lock().unwrap().push(Instant::now());
        self.calls.embed.fetch_add(1, Ordering::SeqCst);
        if let Some(quiet) = &self.quiet {
            if pcm.iter().all(|s| s.abs() < QUIET_PEAK) {
                return Ok(quiet.clone());
            }
        }
        match self.sequence.pop_front() {
            Some(emb) => Ok(emb),
            None => self.result.clone(),
        }
    }
}

struct FakeWake {
    result: Result<WakeMatch, VoiceError>,
    before_speaker: bool,
    calls: Arc<Calls>,
}

impl WakeDetector for FakeWake {
    fn check(&mut self, seg: &Segment) -> Result<WakeMatch, VoiceError> {
        self.calls.check.fetch_add(1, Ordering::SeqCst);
        let end = seg.start_sample as usize + seg.pcm.len();
        self.calls.checked_end.lock().unwrap().push(end);
        let fed = self.calls.fed.load(Ordering::SeqCst);
        self.calls.fed_at_check.lock().unwrap().push(fed);
        self.result.clone()
    }
    fn feed(&mut self, pcm: &[f32]) -> Result<(), VoiceError> {
        self.calls.fed.fetch_add(pcm.len(), Ordering::SeqCst);
        Ok(())
    }
    fn start_stream(&mut self) {
        self.calls.stream_starts.fetch_add(1, Ordering::SeqCst);
    }
    fn end_stream(&mut self) -> Result<(), VoiceError> {
        self.calls.stream_ends.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn before_speaker(&self) -> bool {
        self.before_speaker
    }
    fn set_speaking(&mut self, speaking: bool) {
        self.calls.speaking.lock().unwrap().push(speaking);
    }
    fn unload_if_idle(&mut self, idle: Duration) {
        self.calls.unloads.lock().unwrap().push(("wake", idle));
    }
}

struct FakeStt {
    text: String,
    calls: Arc<Calls>,
}

impl Transcriber for FakeStt {
    fn transcribe(
        &mut self,
        pcm: &[f32],
        _lang: Lang,
        prompt: Option<&str>,
    ) -> Result<String, VoiceError> {
        self.calls
            .transcribe
            .lock()
            .unwrap()
            .push((prompt.map(str::to_string), pcm.len()));
        Ok(self.text.clone())
    }
    fn unload_if_idle(&mut self, idle: Duration) {
        self.calls.unloads.lock().unwrap().push(("stt", idle));
    }
}

struct FakeSynth {
    pcm: Vec<f32>,
    delay: Duration,
    /// Le délai ne s'applique qu'aux textes qui contiennent ce marqueur (tous si `None`).
    slow: Option<String>,
    calls: Arc<Calls>,
}

impl Synth for FakeSynth {
    fn voices(&self) -> Vec<VoiceInfo> {
        Vec::new()
    }
    fn render(&mut self, text: &str, _voice_id: &str) -> Result<Vec<f32>, VoiceError> {
        if self.slow.as_ref().is_none_or(|m| text.contains(m.as_str())) {
            std::thread::sleep(self.delay);
        }
        let thread = std::thread::current().name().map(str::to_string);
        self.calls
            .render
            .lock()
            .unwrap()
            .push((text.to_string(), thread));
        Ok(self.pcm.clone())
    }
}

/// Wrappers comptant les appels aux vraies briques (tests avec modèles).
struct Spy<T> {
    inner: T,
    calls: Arc<Calls>,
}

impl Embedder for Spy<SpeakerModel> {
    fn embed(&mut self, pcm: &[f32]) -> Result<Vec<f32>, VoiceError> {
        self.calls.embed_at.lock().unwrap().push(Instant::now());
        self.calls.embed.fetch_add(1, Ordering::SeqCst);
        self.inner.embed(pcm)
    }
}

impl WakeDetector for Spy<TranscriptWake> {
    fn check(&mut self, seg: &Segment) -> Result<WakeMatch, VoiceError> {
        self.calls.check.fetch_add(1, Ordering::SeqCst);
        self.inner.check(seg)
    }
    fn set_speaking(&mut self, speaking: bool) {
        self.calls.speaking.lock().unwrap().push(speaking);
        self.inner.set_speaking(speaking);
    }
}

impl Transcriber for Spy<Stt> {
    fn transcribe(
        &mut self,
        pcm: &[f32],
        lang: Lang,
        prompt: Option<&str>,
    ) -> Result<String, VoiceError> {
        self.calls
            .transcribe
            .lock()
            .unwrap()
            .push((prompt.map(str::to_string), pcm.len()));
        self.inner.transcribe(pcm, lang, prompt)
    }
}

/// Source qui compte ses appels : échoue toujours, ou sert un fichier WAV (en boucle et au
/// rythme réel si `looping`).
struct CountingSource {
    calls: Arc<AtomicUsize>,
    inner: Option<WavSource>,
    looping: Option<&'static str>,
}

impl AudioSource for CountingSource {
    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let Some(wav) = &mut self.inner else {
            return Err(VoiceError::Audio("micro débranché".into()));
        };
        match (wav.next_frame()?, self.looping) {
            (None, Some(name)) => {
                *wav = WavSource::open(fixture(name))?.realtime(true);
                wav.next_frame()
            }
            (frame, _) => Ok(frame),
        }
    }
}

/// Source alimentée trame par trame par le test.
struct ChannelSource(Receiver<[f32; FRAME]>);

impl AudioSource for ChannelSource {
    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError> {
        Ok(self.0.recv().ok())
    }
}

// --- scène : Ifa parle, son écho revient dans le micro ---------------------------------------

/// Bruit déterministe dans [-1, 1].
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as f32 / 2_147_483_648.0) - 1.0
    }
}

/// Réponse impulsionnelle d'une petite pièce (comme tests/aec.rs) : trajet direct à 40 ms,
/// quelques réflexions, queue diffuse de 0,2 s.
fn room_ir() -> Vec<f32> {
    let ms = |t: f32| (t * SAMPLE_RATE as f32 / 1000.0) as usize;
    let mut ir = vec![0.0f32; ms(240.0)];
    for (t, g) in [
        (40.0, 0.8),
        (43.5, -0.35),
        (51.0, 0.25),
        (58.0, -0.18),
        (72.0, 0.12),
    ] {
        ir[ms(t)] += g;
    }
    let mut rnd = Lcg(7);
    let start = ms(45.0);
    for (i, v) in ir.iter_mut().enumerate().skip(start) {
        let t = (i - start) as f32 / SAMPLE_RATE as f32;
        *v += 0.08 * rnd.next() * (-6.9 * t / 0.2).exp();
    }
    ir
}

fn convolve(x: &[f32], h: &[f32]) -> Vec<f32> {
    let mut y = vec![0.0f32; x.len()];
    for (i, &xi) in x.iter().enumerate() {
        if xi == 0.0 {
            continue;
        }
        for (k, &hk) in h.iter().enumerate() {
            if let Some(v) = y.get_mut(i + k) {
                *v += xi * hk;
            }
        }
    }
    y
}

fn rms_active(x: &[f32]) -> f32 {
    let active: Vec<f32> = x.iter().copied().filter(|v| v.abs() > 1e-3).collect();
    (active.iter().map(|v| v * v).sum::<f32>() / active.len().max(1) as f32).sqrt()
}

#[derive(Default)]
struct SceneState {
    /// Trames émises depuis le début.
    frames: usize,
    /// Lecture en cours : numéro (incrémenté à chaque nouvelle lecture) et trame de départ.
    epoch: u64,
    started: Option<usize>,
    /// Échantillon (relatif au début de la lecture) où `stop` a coupé la lecture.
    stop_sample: Option<usize>,
    /// Premier `stop` reçu.
    stop_at: Option<Instant>,
    plays: usize,
    gains: Vec<f32>,
    /// Fin (relative au début de la lecture) de la dernière fenêtre de référence lue : la
    /// lecture est finie quand le moteur a consommé toute la référence.
    pulled: i64,
    t0: Option<Instant>,
}

/// Lecteur factice et micro synchronisés. Hors lecture, le micro rend du silence (au rythme
/// réel) ; pendant une lecture, il rend l'écho de la référence (coupé à `stop`) plus la voix de
/// l'utilisateur, à vitesse libre ou au rythme réel. Un `play` hors lecture en démarre une
/// nouvelle (même référence) ; pendant une lecture, il est mis en file (seulement compté). La
/// référence lue par le moteur est la partie jouée de `reference`, datée sur la même horloge
/// que les trames.
struct Scene {
    reference: Vec<f32>,
    echo: Vec<f32>,
    voice: Vec<f32>,
    realtime: bool,
    state: Mutex<SceneState>,
}

impl SceneState {
    fn playing(&self, len: usize) -> bool {
        self.started.is_some() && self.stop_sample.is_none() && self.pulled < len as i64
    }
}

impl Scene {
    /// Parole d'Ifa (`ifa_speech_ref`) et son écho ; `voice` (s'il y en a une) commence
    /// `voice_at` secondes après le début de chaque lecture, `voice_db` au-dessus de l'écho.
    fn new(voice: Option<&str>, voice_at: f32, voice_db: f32, realtime: bool) -> Arc<Self> {
        let mut reference = wav_pcm("ifa_speech_ref.wav");
        reference.resize(reference.len().next_multiple_of(FRAME) + 32 * FRAME, 0.0);
        let mut echo = convolve(&reference, &room_ir());
        let mut user = vec![0.0f32; reference.len()];
        if let Some(name) = voice {
            let pcm = wav_pcm(name);
            // Écho ramené au niveau de la voix, moins `voice_db`.
            let gain = rms_active(&pcm) * 10f32.powf(-voice_db / 20.0) / rms_active(&echo);
            echo.iter_mut().for_each(|e| *e *= gain);
            let at = (voice_at * SAMPLE_RATE as f32) as usize;
            user[at..at + pcm.len()].copy_from_slice(&pcm);
        } else {
            let gain = 0.1 / rms_active(&echo);
            echo.iter_mut().for_each(|e| *e *= gain);
        }
        Arc::new(Self {
            reference,
            echo,
            voice: user,
            realtime,
            state: Mutex::new(SceneState::default()),
        })
    }

    fn stop_at(&self) -> Option<Instant> {
        self.state.lock().unwrap().stop_at
    }

    /// Échantillon (relatif au début de la lecture en cours) où la lecture a été coupée.
    fn stop_sample(&self) -> Option<usize> {
        self.state.lock().unwrap().stop_sample
    }

    fn gains(&self) -> Vec<f32> {
        self.state.lock().unwrap().gains.clone()
    }

    fn plays(&self) -> usize {
        self.state.lock().unwrap().plays
    }
}

struct SceneSource(Arc<Scene>);

impl AudioSource for SceneSource {
    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError> {
        Ok(self.next_frame_timed()?.map(|(f, _)| f))
    }

    fn next_frame_timed(&mut self) -> Result<Option<([f32; FRAME], Instant)>, VoiceError> {
        let scene = &self.0;
        let len = scene.reference.len();
        let (active, k, t0) = {
            let mut st = scene.state.lock().unwrap();
            let t0 = *st.t0.get_or_insert_with(Instant::now);
            let active = st.started.is_some_and(|s| (st.frames - s) * FRAME < len);
            (active, st.frames, t0)
        };
        let at = t0 + FRAME_DURATION * k as u32;
        if !active || scene.realtime {
            if let Some(wait) = at.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
        }
        let mut st = scene.state.lock().unwrap();
        st.frames += 1;
        let mut frame = [0.0; FRAME];
        if let Some(start) = st.started {
            let rel = (k - start) * FRAME;
            for (n, s) in frame.iter_mut().enumerate() {
                let i = rel + n;
                if i >= len {
                    break;
                }
                let echo = if st.stop_sample.is_none_or(|stop| i < stop) {
                    scene.echo[i]
                } else {
                    0.0
                };
                *s = echo + scene.voice[i];
            }
        }
        Ok(Some((frame, at)))
    }
}

struct ScenePlaying {
    scene: Arc<Scene>,
    epoch: u64,
}

impl Playing for ScenePlaying {
    fn is_finished(&self) -> bool {
        let st = self.scene.state.lock().unwrap();
        st.epoch != self.epoch || !st.playing(self.scene.reference.len())
    }
    fn error(&self) -> Option<VoiceError> {
        None
    }
}

struct SceneRef(Arc<Scene>);

impl Reference for SceneRef {
    fn pull(&mut self, out: &mut [f32], at: Instant) -> usize {
        out.fill(0.0);
        let mut st = self.0.state.lock().unwrap();
        let (Some(start), Some(t0)) = (st.started, st.t0) else {
            return 0;
        };
        let abs = (at.saturating_duration_since(t0).as_secs_f64() * f64::from(SAMPLE_RATE)).round()
            as i64;
        let rel = abs - (start * FRAME) as i64;
        st.pulled = st.pulled.max(rel + out.len() as i64);
        let mut played = 0;
        for (n, s) in out.iter_mut().enumerate() {
            let i = rel + n as i64;
            if i < 0 || i as usize >= self.0.reference.len() {
                continue;
            }
            if st.stop_sample.is_some_and(|stop| i as usize >= stop) {
                continue;
            }
            *s = self.0.reference[i as usize];
            played += 1;
        }
        played
    }
}

struct ScenePlayer(Arc<Scene>);

impl Playback for ScenePlayer {
    fn play(&self, _pcm: Vec<f32>) -> Box<dyn Playing> {
        let mut st = self.0.state.lock().unwrap();
        st.plays += 1;
        if !st.playing(self.0.reference.len()) {
            st.epoch += 1;
            st.started = Some(st.frames);
            st.stop_sample = None;
            st.pulled = 0;
        }
        Box::new(ScenePlaying {
            scene: Arc::clone(&self.0),
            epoch: st.epoch,
        })
    }
    fn stop(&self) {
        let mut st = self.0.state.lock().unwrap();
        if st.playing(self.0.reference.len()) {
            let rel = st.started.map_or(0, |s| (st.frames - s) * FRAME);
            st.stop_sample = Some(rel);
            st.stop_at.get_or_insert_with(Instant::now);
        }
    }
    fn set_gain(&self, gain: f32) {
        self.0.state.lock().unwrap().gains.push(gain);
    }
    fn reference(&self) -> Box<dyn Reference> {
        Box::new(SceneRef(Arc::clone(&self.0)))
    }
}

// --- assemblage avec briques factices --------------------------------------------------------

struct Fakes {
    emb: Result<Vec<f32>, VoiceError>,
    /// Embeddings des premiers appels (avant `emb`).
    emb_sequence: Vec<Vec<f32>>,
    /// Embedding de la « deuxième voix » (audio atténué, voir [`FakeEmbedder::quiet`]).
    emb_quiet: Option<Vec<f32>>,
    wake: Result<WakeMatch, VoiceError>,
    /// [`WakeDetector::before_speaker`] of the fake detector.
    wake_before_speaker: bool,
    stt: String,
    synth_delay: Duration,
    /// Délai de rendu réservé aux textes qui contiennent ce marqueur.
    synth_slow: Option<String>,
    /// Durée de l'audio rendu par la synthèse factice.
    synth_seconds: f32,
    print: Option<Voiceprint>,
    scene: Arc<Scene>,
}

impl Default for Fakes {
    fn default() -> Self {
        Self {
            emb: Ok(unit(0)),
            emb_sequence: Vec::new(),
            emb_quiet: None,
            wake: Ok(WakeMatch::Wake {
                command: "ouvre mes documents".into(),
            }),
            wake_before_speaker: false,
            stt: "Ifa, ouvre mes documents".into(),
            synth_delay: Duration::ZERO,
            synth_slow: None,
            synth_seconds: 0.1,
            print: Some(owner_print()),
            scene: Scene::new(None, 0.0, 0.0, false),
        }
    }
}

fn fake_deps(fakes: Fakes, calls: &Arc<Calls>) -> EngineDeps {
    EngineDeps {
        vad: Box::new(EnergyVad),
        wake: Box::new(FakeWake {
            result: fakes.wake,
            before_speaker: fakes.wake_before_speaker,
            calls: Arc::clone(calls),
        }),
        speaker: Box::new(FakeEmbedder {
            sequence: fakes.emb_sequence.into(),
            quiet: fakes.emb_quiet,
            result: fakes.emb,
            calls: Arc::clone(calls),
        }),
        stt: Box::new(FakeStt {
            text: fakes.stt,
            calls: Arc::clone(calls),
        }),
        synth: Box::new(FakeSynth {
            pcm: vec![0.1; (fakes.synth_seconds * SAMPLE_RATE as f32) as usize],
            delay: fakes.synth_delay,
            slow: fakes.synth_slow,
            calls: Arc::clone(calls),
        }),
        player: Arc::new(ScenePlayer(fakes.scene)),
        voiceprint: fakes.print,
        on_frame: None,
    }
}

const WAIT: Duration = Duration::from_secs(5);

// --- tests sans modèle -----------------------------------------------------------------------

#[test]
fn not_enrolled_disables() {
    let calls = Arc::new(Calls::default());
    let source_calls = Arc::new(AtomicUsize::new(0));
    let events = Events::default();
    let fakes = Fakes {
        print: None,
        ..Fakes::default()
    };
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(CountingSource {
            calls: Arc::clone(&source_calls),
            inner: Some(WavSource::open(fixture("owner_ifa_cmd_1.wav")).unwrap()),
            looping: None,
        }),
        fake_deps(fakes, &calls),
        events.sink(),
    );
    assert!(events.wait_for(
        WAIT,
        is_state(VoiceState::Disabled(DisabledReason::NotEnrolled))
    ));
    engine.push_to_talk(true);
    std::thread::sleep(Duration::from_millis(300));
    engine.push_to_talk(false);
    std::thread::sleep(Duration::from_millis(300));
    engine.shutdown();
    assert_eq!(
        events.all().first(),
        Some(&VoiceEvent::State(VoiceState::Disabled(
            DisabledReason::NotEnrolled
        )))
    );
    assert_eq!(calls.transcriptions(), 0);
    assert_eq!(calls.checks(), 0);
    assert_eq!(calls.embed.load(Ordering::SeqCst), 0);
    assert_eq!(events.count(is_utterance), 0);
    // Rien n'est même écouté sans empreinte.
    assert_eq!(source_calls.load(Ordering::SeqCst), 0);
    // Not enrolled: the wake detector's stream never starts.
    assert_eq!(calls.fed.load(Ordering::SeqCst), 0);
    assert_eq!(calls.stream_starts.load(Ordering::SeqCst), 0);
}

#[test]
fn source_error_disables_without_retry_loop() {
    let calls = Arc::new(Calls::default());
    let source_calls = Arc::new(AtomicUsize::new(0));
    let events = Events::default();
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(CountingSource {
            calls: Arc::clone(&source_calls),
            inner: None,
            looping: None,
        }),
        fake_deps(Fakes::default(), &calls),
        events.sink(),
    );
    let disabled = is_state(VoiceState::Disabled(DisabledReason::MicUnavailable));
    assert!(events.wait_for(WAIT, &disabled));
    let after_error = source_calls.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(source_calls.load(Ordering::SeqCst), after_error, "relance");
    assert_eq!(after_error, 1);
    assert_eq!(events.count(&disabled), 1);
    // Le moteur répond toujours : Ifa peut encore parler.
    engine.say("Bonjour");
    assert!(events.wait_for(WAIT, is_state(VoiceState::Speaking)));
    engine.shutdown();
}

#[test]
fn owner_command_reuses_the_wake_command() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        wav("owner_ifa_cmd_1.wav"),
        fake_deps(Fakes::default(), &calls),
        events.sink(),
    );
    assert!(events.wait_for(WAIT, is_utterance));
    assert!(events.wait_for(WAIT, is_state(VoiceState::Idle)));
    engine.shutdown();
    let all = events.all();
    assert_in_order(
        &all,
        &[
            VoiceEvent::State(VoiceState::Idle),
            VoiceEvent::State(VoiceState::Listening),
            VoiceEvent::State(VoiceState::Verifying),
            VoiceEvent::State(VoiceState::Transcribing),
            VoiceEvent::Utterance {
                text: "ouvre mes documents".into(),
                lang: "fr".into(),
                score: 1.0,
                spoken: None,
            },
            VoiceEvent::State(VoiceState::Idle),
        ],
    );
    assert_eq!(events.count(is_utterance), 1);
    assert_eq!(calls.checks(), 1);
    // La commande vient du détecteur : aucune seconde transcription.
    assert_eq!(calls.transcriptions(), 0);
    // Its capture span comes from the frames' capture clock (the file's own here): the whole
    // segment.
    let [(_, Some(spoken))] = events.spoken()[..] else {
        panic!("no capture span");
    };
    assert!(
        spoken.end - spoken.start >= Duration::from_millis(500),
        "{spoken:?}"
    );
}

#[test]
fn other_voice_is_rejected_before_any_transcription() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let fakes = Fakes {
        emb: Ok(unit(1)),
        ..Fakes::default()
    };
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        wav("other_ifa_cmd_1.wav"),
        fake_deps(fakes, &calls),
        events.sink(),
    );
    assert!(events.wait_for(WAIT, is_rejected));
    assert!(events.wait_for(WAIT, is_state(VoiceState::Idle)));
    std::thread::sleep(Duration::from_millis(200));
    engine.shutdown();
    assert!(events.all().contains(&VoiceEvent::Rejected { score: 0.0 }));
    assert_eq!(events.count(is_utterance), 0);
    assert_eq!(events.count(is_state(VoiceState::Transcribing)), 0);
    assert_eq!(calls.checks(), 0);
    assert_eq!(calls.transcriptions(), 0);
}

#[test]
fn owner_speech_under_one_second_is_rejected() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let (tx, rx) = unbounded();
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(ChannelSource(rx)),
        fake_deps(Fakes::default(), &calls),
        events.sink(),
    );
    // 0,64 s de son (au-dessus du minimum du segmenteur, sous MIN_ACCEPT_MS) puis du silence.
    let tone: [f32; FRAME] = std::array::from_fn(|i| 0.2 * (i as f32 * 0.2).sin());
    send_frames(&tx, &[[0.0; FRAME]; 10]);
    send_frames(&tx, &[tone; 20]);
    send_frames(&tx, &[[0.0; FRAME]; 20]);
    assert!(events.wait_for(WAIT, is_rejected));
    engine.shutdown();
    assert!(events.all().contains(&VoiceEvent::Rejected { score: 1.0 }));
    assert_eq!(calls.checks(), 0);
}

fn send_frames(tx: &Sender<[f32; FRAME]>, frames: &[[f32; FRAME]]) {
    for f in frames {
        tx.send(*f).unwrap();
    }
}

fn frames_of(pcm: &[f32]) -> Vec<[f32; FRAME]> {
    pcm.chunks(FRAME)
        .map(|c| {
            let mut f = [0.0; FRAME];
            f[..c.len()].copy_from_slice(c);
            f
        })
        .collect()
}

#[test]
fn push_to_talk_skips_the_wake_word() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let (tx, rx) = unbounded();
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(ChannelSource(rx)),
        fake_deps(Fakes::default(), &calls),
        events.sink(),
    );
    assert!(events.wait_for(WAIT, is_state(VoiceState::Idle)));
    engine.push_to_talk(true);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
    send_frames(&tx, &frames_of(&wav_pcm("owner_ifa_cmd_1.wav")));
    std::thread::sleep(Duration::from_millis(300));
    engine.push_to_talk(false);
    assert!(events.wait_for(WAIT, is_utterance));
    assert!(events.wait_for(WAIT, is_state(VoiceState::Idle)));
    engine.shutdown();
    assert_in_order(
        &events.all(),
        &[
            VoiceEvent::State(VoiceState::Listening),
            VoiceEvent::State(VoiceState::Verifying),
            VoiceEvent::State(VoiceState::Transcribing),
            // Le mot d'éveil dit par habitude est retiré.
            VoiceEvent::Utterance {
                text: "ouvre mes documents".into(),
                lang: "fr".into(),
                score: 1.0,
                spoken: None,
            },
        ],
    );
    assert_eq!(
        calls.checks(),
        0,
        "pas de mot d'éveil en pousser-pour-parler"
    );
    // Empreinte vérifiée sur le tout, puis par fenêtres (1,7 s de parole).
    assert!(calls.embed.load(Ordering::SeqCst) >= 2);
    assert_eq!(
        *calls.transcribe.lock().unwrap(),
        vec![(
            Some(WAKE_PROMPT.to_string()),
            wav_pcm("owner_ifa_cmd_1.wav").len().next_multiple_of(FRAME)
        )]
    );
    // Le segment n'est pas transmis une seconde fois par le segmenteur.
    assert_eq!(events.count(is_utterance), 1);
}

#[test]
fn push_to_talk_transcripts_are_capped_like_wake_commands() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let (tx, rx) = unbounded();
    // Un seul « mot » très long : seule la borne en caractères s'applique.
    let fakes = Fakes {
        stt: "a".repeat(3 * ifa_voice::wake::MAX_COMMAND_CHARS),
        ..Fakes::default()
    };
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(ChannelSource(rx)),
        fake_deps(fakes, &calls),
        events.sink(),
    );
    assert!(events.wait_for(WAIT, is_state(VoiceState::Idle)));
    engine.push_to_talk(true);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
    send_frames(&tx, &frames_of(&wav_pcm("owner_ifa_cmd_1.wav")));
    std::thread::sleep(Duration::from_millis(300));
    engine.push_to_talk(false);
    assert!(events.wait_for(WAIT, is_utterance));
    engine.shutdown();
    let texts: Vec<String> = events
        .all()
        .into_iter()
        .filter_map(|e| match e {
            VoiceEvent::Utterance { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].chars().count(), ifa_voice::wake::MAX_COMMAND_CHARS);
}

#[test]
fn push_to_talk_still_checks_the_voiceprint() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let (tx, rx) = unbounded();
    let fakes = Fakes {
        emb: Ok(unit(1)),
        ..Fakes::default()
    };
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(ChannelSource(rx)),
        fake_deps(fakes, &calls),
        events.sink(),
    );
    engine.push_to_talk(true);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
    send_frames(&tx, &frames_of(&wav_pcm("other_ifa_cmd_1.wav")));
    std::thread::sleep(Duration::from_millis(300));
    engine.push_to_talk(false);
    assert!(events.wait_for(WAIT, is_rejected));
    engine.shutdown();
    assert_eq!(calls.transcriptions(), 0);
    assert_eq!(events.count(is_utterance), 0);
}

#[test]
fn say_speaks_from_the_engine_thread_then_returns_to_idle() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let scene = Scene::new(None, 0.0, 0.0, false);
    let fakes = Fakes {
        scene: Arc::clone(&scene),
        ..Fakes::default()
    };
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(SceneSource(Arc::clone(&scene))),
        fake_deps(fakes, &calls),
        events.sink(),
    );
    assert!(events.wait_for(WAIT, is_state(VoiceState::Idle)));
    engine.say("Il est quinze heures.");
    assert!(events.wait_for(WAIT, is_state(VoiceState::Speaking)));
    assert!(events.wait_for(WAIT, |e| { *e == VoiceEvent::State(VoiceState::Idle) }));
    let speaking_at = events.at(is_state(VoiceState::Speaking)).unwrap();
    assert!(events.wait_for(WAIT, |_| calls.speaking.lock().unwrap().len() == 2));
    engine.shutdown();
    let last_idle = events
        .0
         .0
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|(_, e)| *e == VoiceEvent::State(VoiceState::Idle))
        .map(|(t, _)| *t)
        .unwrap();
    assert!(last_idle > speaking_at);
    assert_eq!(scene.plays(), 1);
    assert_eq!(*calls.speaking.lock().unwrap(), vec![true, false]);
    let render = calls.render.lock().unwrap();
    assert_eq!(render.len(), 1);
    assert_eq!(render[0].0, "Il est quinze heures.");
    // Rendu sur le fil du moteur, jamais sur celui de l'appelant.
    assert_ne!(
        render[0].1,
        std::thread::current().name().map(str::to_string)
    );
    assert_eq!(render[0].1.as_deref(), Some("ifa-voice"));
}

#[test]
fn stop_speaking_cancels_a_say_still_rendering() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let scene = Scene::new(None, 0.0, 0.0, false);
    let fakes = Fakes {
        scene: Arc::clone(&scene),
        synth_delay: Duration::from_millis(300),
        ..Fakes::default()
    };
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(SceneSource(Arc::clone(&scene))),
        fake_deps(fakes, &calls),
        events.sink(),
    );
    engine.say("Une longue réponse.");
    // Le rendu a commencé (300 ms) quand l'utilisateur coupe.
    std::thread::sleep(Duration::from_millis(100));
    engine.stop_speaking();
    std::thread::sleep(Duration::from_millis(800));
    engine.shutdown();
    assert_eq!(calls.render.lock().unwrap().len(), 1);
    assert_eq!(scene.plays(), 0, "rendu annulé avant la lecture");
    assert_eq!(events.count(is_state(VoiceState::Speaking)), 0);
}

#[test]
fn stop_detected_while_speaking_stops_the_player() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let scene = Scene::new(Some("owner_fa_stop.wav"), 2.4, 0.0, false);
    let fakes = Fakes {
        scene: Arc::clone(&scene),
        wake: Ok(WakeMatch::Stop),
        ..Fakes::default()
    };
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(SceneSource(Arc::clone(&scene))),
        fake_deps(fakes, &calls),
        events.sink(),
    );
    engine.say("Il est quinze heures trente.");
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::StopRequested));
    assert!(events.wait_for(WAIT, |_| calls.speaking.lock().unwrap().len() == 2));
    engine.shutdown();
    assert!(scene.stop_at().is_some(), "player.stop() appelé");
    assert_eq!(*calls.speaking.lock().unwrap(), vec![true, false]);
    assert_in_order(
        &events.all(),
        &[
            VoiceEvent::State(VoiceState::Speaking),
            VoiceEvent::StopRequested,
            VoiceEvent::State(VoiceState::Idle),
        ],
    );
    // En mode parole (jusqu'à l'arrêt ; ensuite la voix de la scène continue en mode normal) :
    // ni écoute, ni vérification, ni transcription de commande.
    let all = events.all();
    let stop = all
        .iter()
        .position(|e| *e == VoiceEvent::StopRequested)
        .unwrap();
    assert!(!all[..stop].iter().any(|e| matches!(
        e,
        VoiceEvent::State(VoiceState::Listening | VoiceState::Verifying)
            | VoiceEvent::Utterance { .. }
    )));
}

#[test]
fn stop_needs_a_human_voice() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let scene = Scene::new(Some("owner_fa_stop.wav"), 2.4, 0.0, false);
    // Embedding sans rapport avec l'empreinte : sous STOP_THRESHOLD.
    let fakes = Fakes {
        scene: Arc::clone(&scene),
        wake: Ok(WakeMatch::Stop),
        emb: Ok(unit(1)),
        ..Fakes::default()
    };
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(SceneSource(Arc::clone(&scene))),
        fake_deps(fakes, &calls),
        events.sink(),
    );
    engine.say("Il est quinze heures trente.");
    assert!(events.wait_for(WAIT, is_state(VoiceState::Speaking)));
    assert!(events.wait_for(Duration::from_secs(10), |_| {
        calls.speaking.lock().unwrap().len() == 2
    }));
    // Avant `shutdown`, qui coupe la lecture.
    assert!(scene.stop_at().is_none());
    engine.shutdown();
    assert!(calls.embed.load(Ordering::SeqCst) >= 1);
    assert_eq!(calls.checks(), 0);
    assert_eq!(events.count(|e| *e == VoiceEvent::StopRequested), 0);
}

/// Baisse du volume de la synthèse pendant la parole d'Ifa : seulement si la sortie de
/// l'annulation dépasse nettement l'écho prédit.
fn duck_gains(voice: Option<&str>, voice_db: f32) -> Vec<f32> {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let scene = Scene::new(voice, 2.4, voice_db, false);
    let fakes = Fakes {
        scene: Arc::clone(&scene),
        wake: Ok(WakeMatch::None),
        ..Fakes::default()
    };
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(SceneSource(Arc::clone(&scene))),
        fake_deps(fakes, &calls),
        events.sink(),
    );
    engine.say("Il est quinze heures trente.");
    assert!(events.wait_for(WAIT, is_state(VoiceState::Speaking)));
    assert!(events.wait_for(Duration::from_secs(10), |_| {
        calls.speaking.lock().unwrap().len() == 2
    }));
    engine.shutdown();
    scene.gains()
}

#[test]
fn own_echo_never_ducks_the_voice() {
    let gains = duck_gains(None, 0.0);
    assert!(gains.iter().all(|&g| g >= 1.0), "{gains:?}");
}

#[test]
fn user_voice_over_the_echo_ducks_then_restores() {
    let gains = duck_gains(Some("owner_ifa_cmd_4.wav"), 6.0);
    assert!(gains.iter().any(|&g| g < 1.0), "pas de baisse : {gains:?}");
    assert_eq!(gains.last(), Some(&1.0), "volume rétabli : {gains:?}");
}

// --- frame hook and listen-now (taps) -------------------------------------------------------

type Seen = Arc<Mutex<Vec<[f32; FRAME]>>>;

fn hooked(deps: &mut EngineDeps) -> Seen {
    let seen: Seen = Arc::default();
    let sink = Arc::clone(&seen);
    deps.on_frame = Some(Box::new(move |frame, _at| {
        sink.lock().unwrap().push(*frame)
    }));
    seen
}

fn energy(frame: &[f32]) -> f32 {
    frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32
}

#[test]
fn on_frame_sees_post_aec_frames() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let scene = Scene::new(None, 0.0, 0.0, false);
    let mut deps = fake_deps(
        Fakes {
            scene: Arc::clone(&scene),
            wake: Ok(WakeMatch::None),
            ..Fakes::default()
        },
        &calls,
    );
    let seen = hooked(&mut deps);
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(SceneSource(Arc::clone(&scene))),
        deps,
        events.sink(),
    );
    engine.say("Il est quinze heures trente.");
    assert!(events.wait_for(WAIT, is_state(VoiceState::Speaking)));
    assert!(eventually(Duration::from_secs(20), || {
        idle_after(&events, &VoiceEvent::State(VoiceState::Speaking))
    }));
    engine.shutdown();
    let seen = seen.lock().unwrap();
    // Frames keep coming while Ifa speaks; the echo (0.1 RMS) is cancelled in them once the
    // filter has converged (the second half of the reply).
    let echo_frames = scene.reference.len() / FRAME;
    assert!(seen.len() >= echo_frames, "{} frames", seen.len());
    let started = seen
        .iter()
        .position(|f| energy(f) > 1e-6)
        .expect("echo heard");
    let late = &seen[started + echo_frames / 2..started + echo_frames - 32];
    let mean = late.iter().map(|f| energy(f)).sum::<f32>() / late.len() as f32;
    assert!(
        mean < 0.1 * 0.1 * 0.1,
        "echo left in the hooked frames: {mean}"
    );
}

#[test]
fn on_frame_not_called_when_listening_off() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let mut deps = fake_deps(
        Fakes {
            print: None,
            ..Fakes::default()
        },
        &calls,
    );
    let seen = hooked(&mut deps);
    let (tx, source) = channel();
    let engine = VoiceEngine::start(EngineCfg::default(), source, deps, events.sink());
    assert!(events.wait_for(
        WAIT,
        is_state(VoiceState::Disabled(DisabledReason::NotEnrolled))
    ));
    let _ = tx.send([0.5; FRAME]);
    std::thread::sleep(Duration::from_millis(200));
    engine.shutdown();
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn listen_now_opens_follow_up() {
    let (tx, source) = channel();
    // The wake detector never hears « Ifa »: only `listen_now` can open the window.
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            wake: Ok(WakeMatch::None),
            stt: "ouvre mes documents".into(),
            ..Fakes::default()
        },
    );
    send_frames(&tx, &silence(5));
    engine.listen_now();
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::AwaitingCommand));
    send_command(&tx, "owner_ifa_cmd_2.wav");
    assert!(events.wait_for(WAIT, is_utterance), "{:?}", events.all());
    engine.shutdown();
    assert!(events.all().iter().any(|e| matches!(e,
        VoiceEvent::Utterance { text, lang, score, .. }
            if text == "ouvre mes documents" && lang == "fr" && *score == 1.0)));
    assert_eq!(calls.checks(), 0, "no wake word needed");

    // Another voice in the window is refused: the voiceprint still decides.
    let (tx, source) = channel();
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            wake: Ok(WakeMatch::None),
            emb: Ok(unit(1)),
            ..Fakes::default()
        },
    );
    send_frames(&tx, &silence(5));
    engine.listen_now();
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::AwaitingCommand));
    send_command(&tx, "other_ifa_cmd_2.wav");
    assert!(events.wait_for(WAIT, is_rejected));
    // Asked to speak, refused: the owner is told it was the voice.
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::NotHeard(NotHeardReason::Voice)));
    engine.shutdown();
    assert_eq!(events.count(is_utterance), 0);
    assert_eq!(calls.transcriptions(), 0);
}

/// Every way a command Ifa listened for can give nothing is reported, never silent.
#[test]
fn a_command_listened_for_never_ends_in_silence() {
    // Nothing usable transcribed (only the echoed prompt).
    let (tx, source) = channel();
    let (engine, events, _) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            wake: Ok(WakeMatch::None),
            stt: WAKE_PROMPT.into(),
            ..Fakes::default()
        },
    );
    send_frames(&tx, &silence(5));
    engine.listen_now();
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::AwaitingCommand));
    send_command(&tx, "owner_ifa_cmd_2.wav");
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::NotHeard(NotHeardReason::Empty)));
    engine.shutdown();
    assert_eq!(events.count(is_utterance), 0);

    // The window closes without a word.
    let (tx, source) = channel();
    let cfg = EngineCfg {
        follow_up: Duration::from_millis(300),
        ..EngineCfg::default()
    };
    let (engine, events, _) = launch(cfg, source, Fakes::default());
    send_frames(&tx, &silence(5));
    engine.listen_now();
    assert!(events.wait_for(WAIT, |e| *e
        == VoiceEvent::NotHeard(NotHeardReason::Silence)));
    engine.shutdown();

    // A verified command reports nothing more.
    let (tx, source) = channel();
    let (engine, events, _) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            wake: Ok(WakeMatch::None),
            stt: "ouvre mes documents".into(),
            ..Fakes::default()
        },
    );
    send_frames(&tx, &silence(5));
    engine.listen_now();
    send_command(&tx, "owner_ifa_cmd_2.wav");
    assert!(events.wait_for(WAIT, is_utterance));
    engine.shutdown();
    assert!(!events
        .all()
        .iter()
        .any(|e| matches!(e, VoiceEvent::NotHeard(_))));
}

// --- reprise de revue : interruptions, mémoire, désactivation, écho, fenêtre de suite --------

fn launch(
    cfg: EngineCfg,
    source: Box<dyn AudioSource>,
    fakes: Fakes,
) -> (VoiceEngine, Events, Arc<Calls>) {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let engine = VoiceEngine::start(cfg, source, fake_deps(fakes, &calls), events.sink());
    (engine, events, calls)
}

fn channel() -> (Sender<[f32; FRAME]>, Box<dyn AudioSource>) {
    let (tx, rx) = unbounded();
    (tx, Box::new(ChannelSource(rx)))
}

fn silence(frames: usize) -> Vec<[f32; FRAME]> {
    vec![[0.0; FRAME]; frames]
}

/// Commande suivie du silence qui clôt son segment.
fn send_command(tx: &Sender<[f32; FRAME]>, name: &str) {
    send_frames(tx, &frames_of(&wav_pcm(name)));
    send_frames(tx, &silence(20));
}

fn idle_after(events: &Events, after: &VoiceEvent) -> bool {
    let all = events.all();
    all.iter()
        .rposition(|e| e == after)
        .is_some_and(|i| all[i..].contains(&VoiceEvent::State(VoiceState::Idle)))
}

#[test]
fn voice_stop_cancels_the_queued_says() {
    let scene = Scene::new(Some("owner_fa_stop.wav"), 2.4, 0.0, false);
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        Box::new(SceneSource(Arc::clone(&scene))),
        Fakes {
            scene: Arc::clone(&scene),
            wake: Ok(WakeMatch::Stop),
            synth_seconds: 10.0,
            synth_slow: Some("Seconde".into()),
            synth_delay: Duration::from_millis(300),
            ..Fakes::default()
        },
    );
    engine.say("Première phrase.");
    engine.say("Seconde phrase.");
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::StopRequested));
    std::thread::sleep(Duration::from_millis(700));
    engine.shutdown();
    assert_eq!(scene.plays(), 1, "la phrase en attente est annulée");
    let rendered: Vec<String> = calls
        .render
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.0.clone())
        .collect();
    assert_eq!(rendered, vec!["Première phrase.".to_string()]);
}

#[test]
fn idle_engine_unloads_whisper_models() {
    let (_tx, source) = channel();
    let cfg = EngineCfg {
        idle_unload: Duration::from_millis(200),
        ..EngineCfg::default()
    };
    let (engine, _events, calls) = launch(cfg, source, Fakes::default());
    let idle = Duration::from_millis(200);
    assert!(eventually(WAIT, || {
        let unloads = calls.unloads();
        unloads.contains(&("wake", idle)) && unloads.contains(&("stt", idle))
    }));
    engine.shutdown();
}

#[test]
fn no_unload_while_listening_speaking_or_pushing_to_talk() {
    let (tx, source) = channel();
    let cfg = EngineCfg {
        idle_unload: Duration::from_millis(100),
        ..EngineCfg::default()
    };
    let (engine, events, calls) = launch(cfg, source, Fakes::default());
    let quiet_for = |what: &str| {
        // Une libération déjà décidée peut encore tomber juste avant la vérification.
        std::thread::sleep(Duration::from_millis(60));
        calls.unloads.lock().unwrap().clear();
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(calls.unloads(), vec![], "{what}");
    };
    assert!(eventually(WAIT, || !calls.unloads().is_empty()), "au repos");

    // Segment ouvert.
    send_frames(&tx, &silence(10));
    send_frames(&tx, &frames_of(&wav_pcm("owner_ifa_cmd_1.wav"))[..40]);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
    quiet_for("segment ouvert");
    send_frames(&tx, &silence(20));
    assert!(events.wait_for(WAIT, |e| is_utterance(e) || is_rejected(e)));

    // Pousser-pour-parler.
    engine.push_to_talk(true);
    assert!(eventually(WAIT, || events.all().last()
        == Some(&VoiceEvent::State(VoiceState::Listening))));
    quiet_for("pousser-pour-parler");
    engine.push_to_talk(false);

    // Parole d'Ifa (la scène n'est jamais lue : la lecture ne finit pas).
    engine.say("Bonjour.");
    assert!(events.wait_for(WAIT, is_state(VoiceState::Speaking)));
    quiet_for("parole d'Ifa");
    engine.shutdown();
}

#[test]
fn disabled_engine_releases_the_models_at_once() {
    let source_calls = Arc::new(AtomicUsize::new(0));
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        Box::new(CountingSource {
            calls: source_calls,
            inner: None,
            looping: None,
        }),
        Fakes::default(),
    );
    assert!(events.wait_for(
        WAIT,
        is_state(VoiceState::Disabled(DisabledReason::MicUnavailable))
    ));
    assert!(eventually(WAIT, || {
        let unloads = calls.unloads();
        unloads.contains(&("wake", Duration::ZERO)) && unloads.contains(&("stt", Duration::ZERO))
    }));
    engine.shutdown();
}

#[test]
fn models_missing_closes_the_mic() {
    let source_calls = Arc::new(AtomicUsize::new(0));
    let (engine, events, _calls) = launch(
        EngineCfg::default(),
        Box::new(CountingSource {
            calls: Arc::clone(&source_calls),
            inner: Some(
                WavSource::open(fixture("owner_ifa_cmd_1.wav"))
                    .unwrap()
                    .realtime(true),
            ),
            looping: Some("owner_ifa_cmd_1.wav"),
        }),
        Fakes {
            wake: Err(VoiceError::ModelMissing(PathBuf::from("ggml-base.bin"))),
            ..Fakes::default()
        },
    );
    let disabled = is_state(VoiceState::Disabled(DisabledReason::ModelsMissing));
    assert!(events.wait_for(WAIT, &disabled));
    std::thread::sleep(Duration::from_millis(200));
    let after = source_calls.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        source_calls.load(Ordering::SeqCst) <= after + 1,
        "micro encore lu : {} → {}",
        after,
        source_calls.load(Ordering::SeqCst)
    );
    assert_eq!(events.count(&disabled), 1);
    // Disabled (deaf): the wake detector is not fed any more.
    let fed = _calls.fed.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(_calls.fed.load(Ordering::SeqCst), fed);
    // La voix d'Ifa reste disponible.
    engine.say("Modèles manquants.");
    assert!(events.wait_for(WAIT, is_state(VoiceState::Speaking)));
    engine.shutdown();
}

#[test]
fn second_reply_forms_no_echo_segment() {
    let scene = Scene::new(None, 0.0, 0.0, false);
    let (engine, _events, calls) = launch(
        EngineCfg::default(),
        Box::new(SceneSource(Arc::clone(&scene))),
        Fakes {
            scene: Arc::clone(&scene),
            wake: Ok(WakeMatch::None),
            ..Fakes::default()
        },
    );
    engine.say("Il est quinze heures trente.");
    assert!(eventually(Duration::from_secs(10), || calls
        .speaking()
        .len()
        == 2));
    let first = calls.embed.load(Ordering::SeqCst);
    engine.say("Tu as rendez-vous dans une demi-heure.");
    assert!(eventually(Duration::from_secs(10), || calls
        .speaking()
        .len()
        == 4));
    let second = calls.embed.load(Ordering::SeqCst) - first;
    engine.shutdown();
    eprintln!("segments d'écho : 1re réponse {first}, 2e réponse {second}");
    assert_eq!(second, 0, "filtre déjà convergé : pas d'écho");
}

#[test]
fn own_reply_saying_stop_does_not_stop_ifa() {
    let scene = Scene::new(None, 0.0, 0.0, false);
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        Box::new(SceneSource(Arc::clone(&scene))),
        Fakes {
            scene: Arc::clone(&scene),
            // Le détecteur entend « stop » dans l'écho d'Ifa.
            wake: Ok(WakeMatch::Stop),
            ..Fakes::default()
        },
    );
    engine.say("Je ne dis pas stop, je continue.");
    assert!(eventually(Duration::from_secs(10), || calls
        .speaking()
        .len()
        == 2));
    let stopped = scene.stop_at();
    engine.shutdown();
    assert!(calls.checks() >= 1, "un segment d'écho a été examiné");
    assert!(stopped.is_none());
    assert_eq!(events.count(|e| *e == VoiceEvent::StopRequested), 0);
}

#[test]
fn owner_stop_still_works_when_the_reply_says_stop() {
    let scene = Scene::new(Some("owner_fa_stop.wav"), 2.4, 0.0, false);
    let (engine, events, _calls) = launch(
        EngineCfg::default(),
        Box::new(SceneSource(Arc::clone(&scene))),
        Fakes {
            scene: Arc::clone(&scene),
            wake: Ok(WakeMatch::Stop),
            ..Fakes::default()
        },
    );
    engine.say("Je ne dis pas stop, je continue.");
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::StopRequested));
    let stop = scene.stop_sample().expect("lecture coupée");
    engine.shutdown();
    assert!(
        stop >= (2.4 * SAMPLE_RATE as f32) as usize,
        "coupé par l'écho à {stop}, avant la voix"
    );
}

#[test]
fn bare_wake_word_waits_for_the_command() {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            wake: Ok(WakeMatch::Wake {
                command: String::new(),
            }),
            ..Fakes::default()
        },
    );
    send_command(&tx, "owner_ifa_cmd_1.wav");
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::AwaitingCommand));
    assert_in_order(
        &events.all(),
        &[
            VoiceEvent::State(VoiceState::Verifying),
            VoiceEvent::State(VoiceState::Transcribing),
            VoiceEvent::State(VoiceState::Listening),
            VoiceEvent::AwaitingCommand,
        ],
    );
    assert_eq!(events.all().last(), Some(&VoiceEvent::AwaitingCommand));
    send_command(&tx, "owner_ifa_cmd_2.wav");
    assert!(events.wait_for(WAIT, is_utterance));
    assert!(eventually(WAIT, || idle_after(
        &events,
        &VoiceEvent::AwaitingCommand
    )));
    engine.shutdown();
    assert!(events.all().contains(&VoiceEvent::Utterance {
        text: "ouvre mes documents".into(),
        lang: "fr".into(),
        score: 1.0,
        spoken: None,
    }));
    assert_eq!(
        calls.checks(),
        1,
        "la suite ne repasse pas par le mot d'éveil"
    );
    // « Ifa » (entier puis par fenêtres), « Ifa » + suite (idem), puis la suite seule.
    assert!(calls.embed.load(Ordering::SeqCst) >= 5);
    let transcribed = calls.transcribe.lock().unwrap().clone();
    assert_eq!(transcribed.len(), 1);
    assert!(
        transcribed[0].1 > wav_pcm("owner_ifa_cmd_2.wav").len(),
        "« Ifa » et la suite transcrits ensemble"
    );
}

/// Wake-word detector that runs first (`OwwWake`): « Ifa » alone opens the follow-up window
/// without any voiceprint; the voice is verified on « Ifa » + the command, then transcribed.
#[test]
fn engine_wake_before_speaker() {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            wake: Ok(WakeMatch::Wake {
                command: String::new(),
            }),
            wake_before_speaker: true,
            ..Fakes::default()
        },
    );
    // About 500 ms of speech, like « Ifa » alone.
    let ifa: Vec<f32> = wav_pcm("owner_ifa_cmd_1.wav")[..12_800].to_vec();
    send_frames(&tx, &frames_of(&ifa));
    send_frames(&tx, &silence(20));
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::AwaitingCommand));
    assert_eq!(
        calls.embed.load(Ordering::SeqCst),
        0,
        "no voiceprint on « Ifa » alone"
    );
    assert_eq!(calls.checks(), 1);
    assert!(!events
        .all()
        .contains(&VoiceEvent::State(VoiceState::Verifying)));
    send_command(&tx, "owner_ifa_cmd_2.wav");
    assert!(events.wait_for(WAIT, is_utterance), "{:?}", events.all());
    engine.shutdown();
    assert!(events.all().contains(&VoiceEvent::Utterance {
        text: "ouvre mes documents".into(),
        lang: "fr".into(),
        score: 1.0,
        spoken: None,
    }));
    assert_eq!(
        calls.checks(),
        1,
        "the command does not go through the wake word"
    );
    // « Ifa » alone, « Ifa » + command, then the command alone.
    assert!(calls.embed.load(Ordering::SeqCst) >= 3);
    let transcribed = calls.transcribe.lock().unwrap().clone();
    assert_eq!(transcribed.len(), 1);
    // « Ifa » from its speech start (pre-roll and leading silence dropped) + the follow-up.
    let follow_up = frames_of(&wav_pcm("owner_ifa_cmd_2.wav")).len() * FRAME;
    assert!(transcribed[0].1 > follow_up);
    assert!(
        // Measured: 10 752 samples of « Ifa » from its speech start, 14 336 with the pre-roll.
        transcribed[0].1 - follow_up < 12_000,
        "no audio before the wake word's speech: {}",
        transcribed[0].1
    );
}

/// Wake-first follow-up: `wake` then `command` (frames), the fake embedder giving another
/// voice for attenuated audio.
fn wake_first_follow_up(wake: &[[f32; FRAME]], command: &[[f32; FRAME]]) -> (Events, Arc<Calls>) {
    wake_first_follow_up_stt(wake, command, "Ifa, ouvre mes documents")
}

/// [`wake_first_follow_up`] with the transcription `stt`.
fn wake_first_follow_up_stt(
    wake: &[[f32; FRAME]],
    command: &[[f32; FRAME]],
    stt: &str,
) -> (Events, Arc<Calls>) {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            wake: Ok(WakeMatch::Wake {
                command: String::new(),
            }),
            wake_before_speaker: true,
            emb_quiet: Some(at_cosine(0.1)),
            stt: stt.into(),
            ..Fakes::default()
        },
    );
    send_frames(&tx, wake);
    send_frames(&tx, &silence(20));
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::AwaitingCommand));
    send_frames(&tx, command);
    send_frames(&tx, &silence(20));
    assert!(eventually(WAIT, || idle_after(
        &events,
        &VoiceEvent::AwaitingCommand
    )));
    std::thread::sleep(Duration::from_millis(100));
    engine.shutdown();
    (events, calls)
}

/// A short « Ifa » (under 0.75 s of voice) is not judged alone: another voice saying it before
/// the owner's command is the owner commanding.
#[test]
fn short_wake_word_of_another_voice_then_owner_command_is_accepted() {
    let ifa = quieter(&frames_of(&wav_pcm("owner_ifa_cmd_1.wav")[..12_800]));
    let (events, calls) = wake_first_follow_up(&ifa, &frames_of(&wav_pcm("owner_ifa_cmd_2.wav")));
    assert_eq!(events.count(is_utterance), 1, "{:?}", events.all());
    assert_eq!(calls.transcriptions(), 1);
}

/// After an unverified short « Ifa », the follow-up window is
/// [`EngineCfg::short_follow_up`], not [`EngineCfg::follow_up`]; a long one keeps the latter.
#[test]
fn unverified_short_wake_has_the_short_window() {
    let window_closes = |wake: &[[f32; FRAME]]| {
        let (tx, source) = channel();
        let cfg = EngineCfg {
            follow_up: Duration::from_secs(60),
            short_follow_up: Duration::from_millis(300),
            ..EngineCfg::default()
        };
        let fakes = Fakes {
            wake: Ok(WakeMatch::Wake {
                command: String::new(),
            }),
            wake_before_speaker: true,
            ..Fakes::default()
        };
        let (engine, events, _) = launch(cfg, source, fakes);
        send_frames(&tx, wake);
        send_frames(&tx, &silence(20));
        assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::AwaitingCommand));
        assert!(events
            .all()
            .contains(&VoiceEvent::State(VoiceState::Listening)));
        // Keep frames flowing so the engine checks the deadline.
        let closed = eventually(Duration::from_secs(2), || {
            send_frames(&tx, &silence(1));
            idle_after(&events, &VoiceEvent::AwaitingCommand)
        });
        engine.shutdown();
        closed
    };
    let short = frames_of(&wav_pcm("owner_ifa_cmd_1.wav")[..12_800]);
    assert!(window_closes(&short), "short wake: 300 ms window");
    let long = frames_of(&wav_pcm("owner_ifa_cmd_1.wav"));
    assert!(!window_closes(&long), "long wake: the normal window");
}

/// With at least 0.75 s of voice, the wake segment is judged alone: another voice is refused.
#[test]
fn long_wake_segment_of_another_voice_is_rejected() {
    let long = quieter(&frames_of(&wav_pcm("owner_ifa_cmd_1.wav")));
    let (events, calls) = wake_first_follow_up(&long, &frames_of(&wav_pcm("owner_ifa_cmd_2.wav")));
    assert!(events.wait_for(WAIT, is_rejected));
    assert_eq!(events.count(is_utterance), 0);
    assert_eq!(calls.transcriptions(), 0);
}

/// Words before the wake word (another voice's short « efface Ifa ») are never kept: only the
/// text after the first wake word is the command.
#[test]
fn words_before_the_wake_word_are_never_kept() {
    let ifa = quieter(&frames_of(&wav_pcm("owner_ifa_cmd_1.wav")[..12_800]));
    let command = frames_of(&wav_pcm("owner_ifa_cmd_2.wav"));
    let (events, _) = wake_first_follow_up_stt(&ifa, &command, "Efface Ifa, mes documents.");
    let texts: Vec<String> = events
        .all()
        .into_iter()
        .filter_map(|e| match e {
            VoiceEvent::Utterance { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["mes documents.".to_string()]);
}

/// After a wake-first « Ifa », a transcription without the wake word is refused.
#[test]
fn transcript_without_the_wake_word_is_refused() {
    let ifa = quieter(&frames_of(&wav_pcm("owner_ifa_cmd_1.wav")[..12_800]));
    let command = frames_of(&wav_pcm("owner_ifa_cmd_2.wav"));
    let (events, calls) = wake_first_follow_up_stt(&ifa, &command, "Efface mes documents.");
    assert_eq!(calls.transcriptions(), 1);
    assert_eq!(events.count(is_utterance), 0, "{:?}", events.all());
}

/// The owner's « Ifa » cannot carry another voice's command (step 2a rule, wake-first too).
#[test]
fn owner_wake_word_then_other_voice_command_is_rejected() {
    let ifa = frames_of(&wav_pcm("owner_ifa_cmd_1.wav")[..12_800]);
    let other = quieter(&frames_of(&wav_pcm("other_ifa_cmd_2.wav")));
    let (events, calls) = wake_first_follow_up(&ifa, &other);
    assert!(events.wait_for(WAIT, is_rejected));
    assert_eq!(events.count(is_utterance), 0);
    assert_eq!(calls.transcriptions(), 0, "nothing transcribed");
}

/// A wake-first detector that hears nothing: no embedding at all.
#[test]
fn engine_wake_before_speaker_skips_the_voiceprint_without_wake() {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            wake: Ok(WakeMatch::None),
            wake_before_speaker: true,
            ..Fakes::default()
        },
    );
    send_command(&tx, "owner_ifa_cmd_1.wav");
    assert!(eventually(WAIT, || calls.checks() == 1));
    assert!(events.wait_for(WAIT, is_state(VoiceState::Idle)));
    engine.shutdown();
    assert_eq!(calls.embed.load(Ordering::SeqCst), 0);
    assert_eq!(calls.transcriptions(), 0);
    assert!(
        !events
            .all()
            .contains(&VoiceEvent::State(VoiceState::Transcribing)),
        "an overheard segment shows no transcription"
    );
}

/// `TranscriptWake` (not wake-first): voiceprint first, then the detector, as in step 2a.
#[test]
fn engine_transcript_wake_order_unchanged() {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(EngineCfg::default(), source, Fakes::default());
    send_command(&tx, "owner_ifa_cmd_1.wav");
    assert!(events.wait_for(WAIT, is_utterance));
    engine.shutdown();
    assert_in_order(
        &events.all(),
        &[
            VoiceEvent::State(VoiceState::Verifying),
            VoiceEvent::State(VoiceState::Transcribing),
            VoiceEvent::Utterance {
                text: "ouvre mes documents".into(),
                lang: "fr".into(),
                score: 1.0,
                spoken: None,
            },
        ],
    );
    assert!(calls.embed.load(Ordering::SeqCst) >= 1);
    assert_eq!(calls.checks(), 1);
}

/// The detector gets exactly the segmenter's frames, each one before the segment it closes is
/// checked; one stream from the first frame to the end of the source.
#[test]
fn engine_feeds_the_wake_detector_the_segmenter_stream() {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(EngineCfg::default(), source, Fakes::default());
    let frames = [
        silence(10),
        frames_of(&wav_pcm("owner_ifa_cmd_1.wav")),
        silence(20),
        frames_of(&wav_pcm("owner_ifa_cmd_2.wav")),
        silence(20),
    ]
    .concat();
    send_frames(&tx, &frames);
    drop(tx);
    assert!(eventually(WAIT, || calls
        .stream_ends
        .load(Ordering::SeqCst)
        == 1));
    assert!(events.wait_for(WAIT, is_utterance));
    engine.shutdown();
    assert_eq!(calls.fed.load(Ordering::SeqCst), frames.len() * FRAME);
    assert_eq!(calls.stream_starts.load(Ordering::SeqCst), 1);
    let ends = calls.checked_end.lock().unwrap().clone();
    let fed = calls.fed_at_check.lock().unwrap().clone();
    assert_eq!(ends.len(), 2);
    for (end, fed) in ends.iter().zip(&fed) {
        assert_eq!(
            end, fed,
            "segment checked right after its last frame is fed"
        );
    }
}

/// Frames held by push-to-talk never reach the segmenter: the detector's stream restarts at
/// the next frame that does.
#[test]
fn push_to_talk_restarts_the_wake_stream() {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(EngineCfg::default(), source, Fakes::default());
    send_frames(&tx, &silence(10));
    assert!(eventually(WAIT, || calls.fed.load(Ordering::SeqCst) == 10 * FRAME));
    engine.push_to_talk(true);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
    send_frames(&tx, &frames_of(&wav_pcm("owner_ifa_cmd_1.wav")));
    std::thread::sleep(Duration::from_millis(300));
    engine.push_to_talk(false);
    assert!(events.wait_for(WAIT, is_utterance));
    send_frames(&tx, &silence(10));
    assert!(eventually(WAIT, || calls.fed.load(Ordering::SeqCst) == 20 * FRAME));
    engine.shutdown();
    assert_eq!(calls.stream_starts.load(Ordering::SeqCst), 2);
}

fn armed_follow_up(cfg: EngineCfg) -> (VoiceEngine, Events, Arc<Calls>, Sender<[f32; FRAME]>) {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(
        cfg,
        source,
        Fakes {
            wake: Ok(WakeMatch::Wake {
                command: String::new(),
            }),
            ..Fakes::default()
        },
    );
    send_command(&tx, "owner_ifa_cmd_1.wav");
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::AwaitingCommand));
    (engine, events, calls, tx)
}

#[test]
fn follow_up_window_expires() {
    let cfg = EngineCfg {
        follow_up: Duration::from_millis(300),
        ..EngineCfg::default()
    };
    let (engine, events, calls, tx) = armed_follow_up(cfg);
    assert!(eventually(WAIT, || idle_after(
        &events,
        &VoiceEvent::AwaitingCommand
    )));
    send_command(&tx, "owner_ifa_cmd_2.wav");
    assert!(eventually(WAIT, || calls.checks() == 2));
    engine.shutdown();
    assert_eq!(
        calls.transcriptions(),
        0,
        "hors fenêtre : mot d'éveil exigé"
    );
}

#[test]
fn say_and_push_to_talk_cancel_the_follow_up() {
    let (engine, events, calls, tx) = armed_follow_up(EngineCfg::default());
    engine.say("Oui ?");
    assert!(events.wait_for(WAIT, is_state(VoiceState::Speaking)));
    engine.stop_speaking();
    assert!(eventually(WAIT, || idle_after(
        &events,
        &VoiceEvent::State(VoiceState::Speaking)
    )));
    send_command(&tx, "owner_ifa_cmd_2.wav");
    assert!(eventually(WAIT, || calls.checks() == 2));
    assert_eq!(calls.transcriptions(), 0);
    engine.shutdown();

    let (engine, events, calls, tx) = armed_follow_up(EngineCfg::default());
    engine.push_to_talk(true);
    std::thread::sleep(Duration::from_millis(100));
    engine.push_to_talk(false);
    // Trop peu de parole pour une commande : refusé.
    assert!(events.wait_for(WAIT, is_rejected));
    send_command(&tx, "owner_ifa_cmd_2.wav");
    assert!(eventually(WAIT, || calls.checks() == 2));
    engine.shutdown();
    assert_eq!(calls.transcriptions(), 0);
}

#[test]
fn say_is_spoken_sentence_by_sentence() {
    let scene = Scene::new(None, 0.0, 0.0, false);
    let (engine, _events, calls) = launch(
        EngineCfg::default(),
        Box::new(SceneSource(Arc::clone(&scene))),
        Fakes {
            scene: Arc::clone(&scene),
            wake: Ok(WakeMatch::None),
            ..Fakes::default()
        },
    );
    engine.say("Il est quinze heures. Tu as rendez-vous ! Tu viens ?");
    assert!(eventually(WAIT, || calls.render.lock().unwrap().len() == 3));
    engine.shutdown();
    let rendered: Vec<String> = calls
        .render
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.0.clone())
        .collect();
    assert_eq!(
        rendered,
        vec!["Il est quinze heures.", "Tu as rendez-vous !", "Tu viens ?"]
    );
    assert_eq!(scene.plays(), 3);
}

#[test]
fn next_sentence_is_rendered_only_near_the_end_of_the_current_one() {
    let (_tx, source) = channel();
    let (engine, _events, calls) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            synth_seconds: 10.0,
            ..Fakes::default()
        },
    );
    engine.say("Une longue phrase. Une autre.");
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(calls.render.lock().unwrap().len(), 1);
    engine.stop_speaking();
    std::thread::sleep(Duration::from_millis(200));
    engine.shutdown();
    assert_eq!(
        calls.render.lock().unwrap().len(),
        1,
        "phrase suivante annulée"
    );
}

#[test]
fn push_to_talk_stop_is_not_an_utterance() {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            stt: "Fa, stop.".into(),
            ..Fakes::default()
        },
    );
    engine.push_to_talk(true);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
    send_frames(&tx, &frames_of(&wav_pcm("owner_ifa_cmd_1.wav")));
    std::thread::sleep(Duration::from_millis(300));
    engine.push_to_talk(false);
    assert!(eventually(WAIT, || calls.transcriptions() == 1));
    assert!(eventually(WAIT, || idle_after(
        &events,
        &VoiceEvent::State(VoiceState::Transcribing)
    )));
    engine.shutdown();
    assert_eq!(events.count(is_utterance), 0);
}

#[test]
fn embedder_failure_is_reported_not_rejected() {
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        wav("owner_ifa_cmd_1.wav"),
        Fakes {
            emb: Err(VoiceError::Onnx("panne".into())),
            ..Fakes::default()
        },
    );
    assert!(events.wait_for(WAIT, |e| matches!(e, VoiceEvent::Error(_))));
    std::thread::sleep(Duration::from_millis(200));
    engine.shutdown();
    assert_eq!(events.count(is_rejected), 0);
    assert_eq!(calls.checks(), 0);
}

#[test]
fn too_short_push_to_talk_is_rejected_without_embedding() {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(EngineCfg::default(), source, Fakes::default());
    engine.push_to_talk(true);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
    send_frames(&tx, &frames_of(&wav_pcm("owner_ifa_cmd_1.wav"))[..5]);
    std::thread::sleep(Duration::from_millis(100));
    engine.push_to_talk(false);
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::Rejected { score: 0.0 }));
    engine.shutdown();
    assert_eq!(calls.embed.load(Ordering::SeqCst), 0);
}

#[test]
fn segment_open_when_ifa_starts_speaking_is_dropped() {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(EngineCfg::default(), source, Fakes::default());
    send_frames(&tx, &silence(10));
    send_frames(&tx, &frames_of(&wav_pcm("owner_ifa_cmd_1.wav"))[..40]);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
    // Toutes les trames envoyées sont traitées : le segment est ouvert, pas encore clos.
    std::thread::sleep(Duration::from_millis(200));
    engine.say("Oui.");
    assert!(events.wait_for(WAIT, is_state(VoiceState::Speaking)));
    send_frames(&tx, &silence(30));
    std::thread::sleep(Duration::from_millis(300));
    engine.shutdown();
    assert_eq!(calls.embed.load(Ordering::SeqCst), 0);
    assert_eq!(events.count(is_state(VoiceState::Verifying)), 0);
}

#[test]
fn segment_open_when_ifa_stops_speaking_is_dropped() {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(EngineCfg::default(), source, Fakes::default());
    engine.say("Oui.");
    assert!(events.wait_for(WAIT, is_state(VoiceState::Speaking)));
    send_frames(&tx, &silence(10));
    send_frames(&tx, &frames_of(&wav_pcm("owner_ifa_cmd_1.wav"))[..40]);
    std::thread::sleep(Duration::from_millis(200));
    engine.stop_speaking();
    assert!(eventually(WAIT, || idle_after(
        &events,
        &VoiceEvent::State(VoiceState::Speaking)
    )));
    send_frames(&tx, &silence(30));
    std::thread::sleep(Duration::from_millis(300));
    engine.shutdown();
    assert_eq!(calls.embed.load(Ordering::SeqCst), 0);
    assert_eq!(calls.checks(), 0);
    assert_eq!(events.count(is_state(VoiceState::Verifying)), 0);
}

#[test]
fn say_during_push_to_talk_waits_for_release() {
    let (_tx, source) = channel();
    let scene = Scene::new(None, 0.0, 0.0, false);
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            scene: Arc::clone(&scene),
            ..Fakes::default()
        },
    );
    engine.push_to_talk(true);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
    engine.say("Plus tard.");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(scene.plays(), 0);
    assert_eq!(calls.render.lock().unwrap().len(), 0);
    engine.push_to_talk(false);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Speaking)));
    engine.shutdown();
    assert_eq!(scene.plays(), 1);
}

/// Embedding de cosinus `cos` avec l'empreinte du propriétaire (axe 0).
fn at_cosine(cos: f32) -> Vec<f32> {
    let mut v = vec![0.0; DIM];
    v[0] = cos;
    v[1] = (1.0 - cos * cos).sqrt();
    v
}

/// « Ifa » seul (empreinte du propriétaire), puis une suite (`follow_up` : trames, atténuées
/// pour devenir la « deuxième voix ») dont l'embedding seul vaut `alone` ; tout clip qui
/// contient de l'audio du propriétaire reçoit son empreinte.
fn follow_up_with(alone: Vec<f32>, follow_up: &[[f32; FRAME]]) -> (Events, Arc<Calls>) {
    follow_up_with_cfg(EngineCfg::default(), alone, follow_up)
}

fn follow_up_with_cfg(
    cfg: EngineCfg,
    alone: Vec<f32>,
    follow_up: &[[f32; FRAME]],
) -> (Events, Arc<Calls>) {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(
        cfg,
        source,
        Fakes {
            wake: Ok(WakeMatch::Wake {
                command: String::new(),
            }),
            emb_quiet: Some(alone),
            ..Fakes::default()
        },
    );
    send_command(&tx, "owner_ifa_cmd_1.wav");
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::AwaitingCommand));
    send_frames(&tx, &quieter(follow_up));
    send_frames(&tx, &silence(20));
    assert!(events.wait_for(WAIT, |e| is_utterance(e) || is_rejected(e)));
    std::thread::sleep(Duration::from_millis(100));
    engine.shutdown();
    (events, calls)
}

#[test]
fn other_voice_cannot_dictate_after_the_owner_says_ifa() {
    let (events, calls) = follow_up_with(unit(1), &frames_of(&wav_pcm("other_ifa_cmd_2.wav")));
    assert!(events.all().contains(&VoiceEvent::Rejected { score: 0.0 }));
    assert_eq!(events.count(is_utterance), 0);
    assert_eq!(calls.transcriptions(), 0, "rien n'est transcrit");
}

#[test]
fn owner_follow_up_is_accepted() {
    let (events, calls) = follow_up_with(unit(0), &frames_of(&wav_pcm("owner_ifa_cmd_2.wav")));
    assert_eq!(events.count(is_utterance), 1, "{:?}", events.all());
    assert_eq!(calls.transcriptions(), 1);
}

#[test]
fn short_follow_up_is_judged_against_the_floor() {
    // Audio de 0,75 à 1 s (pré-roll, 9 trames de parole, silence de clôture ≈ 0,86 s) : le
    // plancher (0,49) s'applique, pas le seuil (0,60).
    let tone: [f32; FRAME] = std::array::from_fn(|i| 0.6 * (i as f32 * 0.2).sin());
    let short = &[tone; 9];
    let (events, _) = follow_up_with(at_cosine(0.55), short);
    assert_eq!(events.count(is_utterance), 1, "{:?}", events.all());
    let (events, _) = follow_up_with(at_cosine(0.45), short);
    assert_eq!(events.count(is_utterance), 0, "{:?}", events.all());
    assert!(events.all().iter().any(is_rejected));
    // More than 1 s of voice alone after « Ifa »: the follow-up as a whole is judged at the
    // acceptance threshold (the joined check is carried by « Ifa »), its windows at 0.56.
    let long = frames_of(&wav_pcm("owner_ifa_cmd_2.wav"));
    for alone in [0.45, 0.55] {
        let (events, calls) = follow_up_with(at_cosine(alone), &long);
        assert_eq!(events.count(is_utterance), 0, "{alone}: {:?}", events.all());
        assert!(events
            .all()
            .contains(&VoiceEvent::Rejected { score: alone }));
        assert_eq!(calls.transcriptions(), 0);
    }
    let (events, _) = follow_up_with(at_cosine(0.65), &long);
    assert_eq!(events.count(is_utterance), 1, "{:?}", events.all());
}

/// Le plancher calibré pour le propriétaire (enrôlement) remplace la valeur par défaut.
#[test]
fn follow_up_floor_comes_from_the_calibration() {
    let tone: [f32; FRAME] = std::array::from_fn(|i| 0.6 * (i as f32 * 0.2).sin());
    let short = &[tone; 9];
    let cfg = EngineCfg {
        follow_up_floor: 0.60,
        ..EngineCfg::default()
    };
    let (events, calls) = follow_up_with_cfg(cfg, at_cosine(0.55), short);
    assert_eq!(events.count(is_utterance), 0, "{:?}", events.all());
    assert!(events.all().iter().any(is_rejected));
    assert_eq!(calls.transcriptions(), 0);
    let cfg = EngineCfg {
        follow_up_floor: 0.50,
        ..EngineCfg::default()
    };
    let (events, _) = follow_up_with_cfg(cfg, at_cosine(0.52), short);
    assert_eq!(events.count(is_utterance), 1, "{:?}", events.all());
}

/// Suite de `bursts` rafales de 10 trames séparées de 7 trames de silence : plus de 1 s
/// d'audio, `bursts` × 0,32 s de voix.
fn bursty_follow_up(bursts: usize) -> Vec<[f32; FRAME]> {
    let tone: [f32; FRAME] = std::array::from_fn(|i| 0.2 * (i as f32 * 0.2).sin());
    let mut follow_up = Vec::new();
    for _ in 0..bursts {
        follow_up.extend([tone; 10]);
        follow_up.extend(silence(7));
    }
    follow_up
}

/// Suite longue (≈ 2 s d'audio) mais moins de 1 s de voix (« oui », « Fa, stop ») : sa voix est
/// jugée entière, au seuil que permet sa durée (plancher de 0,75 à 1 s, refus en dessous).
#[test]
fn long_follow_up_with_little_voice_is_judged_on_its_voice() {
    // 0,96 s de voix : plancher (0,49).
    let (events, _) = follow_up_with(at_cosine(0.55), &bursty_follow_up(3));
    assert_eq!(events.count(is_utterance), 1, "{:?}", events.all());
    let (events, calls) = follow_up_with(at_cosine(0.45), &bursty_follow_up(3));
    assert_eq!(events.count(is_utterance), 0, "{:?}", events.all());
    assert!(events.all().contains(&VoiceEvent::Rejected { score: 0.45 }));
    assert_eq!(calls.transcriptions(), 0);
    // 0,64 s de voix : trop peu pour juger, refusée.
    let (events, calls) = follow_up_with(at_cosine(0.9), &bursty_follow_up(2));
    assert_eq!(events.count(is_utterance), 0, "{:?}", events.all());
    assert!(events.all().contains(&VoiceEvent::Rejected { score: 0.0 }));
    assert_eq!(calls.transcriptions(), 0);
}

/// Chaque fenêtre de 1 s de la voix du segment est jugée seule, en plus du segment entier.
#[test]
fn command_portion_of_a_long_segment_must_be_the_owner() {
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        wav("owner_ifa_cmd_1.wav"),
        Fakes {
            // Segment entier : propriétaire ; sa première fenêtre : autre voix (under the window
            // threshold).
            emb_sequence: vec![unit(0), at_cosine(0.45)],
            ..Fakes::default()
        },
    );
    assert!(events.wait_for(WAIT, is_rejected));
    std::thread::sleep(Duration::from_millis(200));
    engine.shutdown();
    assert!(events.all().contains(&VoiceEvent::Rejected { score: 0.45 }));
    assert_eq!(calls.embed.load(Ordering::SeqCst), 2);
    assert_eq!(calls.checks(), 0, "rien n'est transcrit");
}

#[test]
fn command_portion_of_a_long_push_to_talk_must_be_the_owner() {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            emb_sequence: vec![unit(0), at_cosine(0.45)],
            ..Fakes::default()
        },
    );
    engine.push_to_talk(true);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
    send_frames(&tx, &frames_of(&wav_pcm("owner_ifa_cmd_1.wav")));
    std::thread::sleep(Duration::from_millis(300));
    engine.push_to_talk(false);
    assert!(events.wait_for(WAIT, is_rejected));
    engine.shutdown();
    assert_eq!(calls.transcriptions(), 0);
    assert_eq!(events.count(is_utterance), 0);
}

/// Sinusoïde de RMS `rms` sur `n` trames.
fn tone_frames(rms: f32, n: usize) -> Vec<[f32; FRAME]> {
    let amp = rms * std::f32::consts::SQRT_2;
    let tone: [f32; FRAME] = std::array::from_fn(|i| amp * (i as f32 * 0.2).sin());
    vec![tone; n]
}

/// Une voix faible (sous la porte d'énergie) qui suit la commande du propriétaire serait apprise
/// comme bruit de fond et relèverait son propre seuil de voisement : le seuil est figé à l'appui.
#[test]
fn quiet_voice_cannot_raise_its_own_voicing_floor() {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            emb_quiet: Some(at_cosine(0.3)),
            ..Fakes::default()
        },
    );
    // Bruit de fond appris avant l'appui : −62 dBFS, seuil de voisement ≈ −52 dBFS.
    send_frames(&tx, &tone_frames(0.0008, 100));
    engine.push_to_talk(true);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
    send_frames(&tx, &frames_of(&wav_pcm("owner_ifa_cmd_1.wav")));
    // Autre voix à −51 dBFS pendant 3,2 s, sous la porte (−50 dBFS).
    send_frames(&tx, &tone_frames(0.0029, 100));
    std::thread::sleep(Duration::from_millis(300));
    engine.push_to_talk(false);
    assert!(events.wait_for(WAIT, |e| is_utterance(e) || is_rejected(e)));
    std::thread::sleep(Duration::from_millis(100));
    engine.shutdown();
    assert!(
        events.all().contains(&VoiceEvent::Rejected { score: 0.3 }),
        "{:?}",
        events.all()
    );
    assert_eq!(calls.transcriptions(), 0);
}

/// Commande longue (19 mots) prêtée à une voix sous le seuil de voisement.
const LONG_COMMAND: &str =
    "envoie un message à Paul pour lui dire que la réunion de demain matin est \
                            reportée à vendredi";

/// Mots transcrits au-delà de ce que la voix jugée peut porter (4 mots/s + 1) : refus, même si
/// l'empreinte est celle du propriétaire.
#[test]
fn transcript_longer_than_the_judged_voice_is_rejected() {
    // Segment : « Ifa » + commande du propriétaire (1,6 s de voix, 8 mots au plus).
    let (engine, events, _) = launch(
        EngineCfg::default(),
        wav("owner_ifa_cmd_1.wav"),
        Fakes {
            wake: Ok(WakeMatch::Wake {
                command: LONG_COMMAND.into(),
            }),
            ..Fakes::default()
        },
    );
    assert!(events.wait_for(WAIT, |e| is_utterance(e) || is_rejected(e)));
    std::thread::sleep(Duration::from_millis(100));
    engine.shutdown();
    assert_eq!(events.count(is_utterance), 0, "{:?}", events.all());
    assert!(events.all().iter().any(is_rejected));

    // Pousser-pour-parler : la commande du propriétaire puis 2 s d'une voix sous le seuil.
    let (tx, source) = channel();
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            stt: format!("Ifa, {LONG_COMMAND}"),
            ..Fakes::default()
        },
    );
    engine.push_to_talk(true);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
    send_frames(&tx, &frames_of(&wav_pcm("owner_ifa_cmd_1.wav")));
    send_frames(&tx, &tone_frames(0.0005, 62));
    std::thread::sleep(Duration::from_millis(300));
    engine.push_to_talk(false);
    assert!(events.wait_for(WAIT, |e| is_utterance(e) || is_rejected(e)));
    std::thread::sleep(Duration::from_millis(100));
    engine.shutdown();
    assert_eq!(calls.transcriptions(), 1);
    assert_eq!(events.count(is_utterance), 0, "{:?}", events.all());
    assert!(events.all().iter().any(is_rejected));
}

/// « Ifa » seul du propriétaire, puis une suite courte de sa voix suivie d'une voix sous le
/// seuil ; la transcription factice vaut `stt`.
fn follow_up_with_quiet_voice(stt: &str) -> Events {
    let (tx, source) = channel();
    let (engine, events, _) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            wake: Ok(WakeMatch::Wake {
                command: String::new(),
            }),
            stt: stt.into(),
            ..Fakes::default()
        },
    );
    send_command(&tx, "owner_ifa_cmd_1.wav");
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::AwaitingCommand));
    send_frames(&tx, &frames_of(&wav_pcm("owner_fa_stop.wav")));
    send_frames(&tx, &tone_frames(0.0005, 6));
    send_frames(&tx, &silence(20));
    assert!(events.wait_for(WAIT, |e| is_utterance(e) || is_rejected(e)));
    std::thread::sleep(Duration::from_millis(100));
    engine.shutdown();
    events
}

#[test]
fn follow_up_transcript_longer_than_the_judged_voice_is_rejected() {
    let events = follow_up_with_quiet_voice(&format!("Ifa, {LONG_COMMAND}"));
    assert_eq!(events.count(is_utterance), 0, "{:?}", events.all());
    assert!(events.all().iter().any(is_rejected));
    let events = follow_up_with_quiet_voice("Ifa, ouvre mes documents");
    assert_eq!(events.count(is_utterance), 1, "{:?}", events.all());
}

/// Pousser-pour-parler de 47 trames du propriétaire : entier, puis le début et la fin de sa
/// voix (1 à 1,5 s) ; `end` est l'embedding de la fenêtre de fin.
fn short_push_to_talk(end: Vec<f32>) -> (Events, Arc<Calls>) {
    let (tx, source) = channel();
    let (engine, events, calls) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            emb_sequence: vec![unit(0), unit(0), end],
            ..Fakes::default()
        },
    );
    engine.push_to_talk(true);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
    send_frames(&tx, &frames_of(&wav_pcm("owner_ifa_cmd_1.wav"))[..47]);
    std::thread::sleep(Duration::from_millis(200));
    engine.push_to_talk(false);
    assert!(events.wait_for(WAIT, |e| is_utterance(e) || is_rejected(e)));
    std::thread::sleep(Duration::from_millis(100));
    engine.shutdown();
    (events, calls)
}

#[test]
fn short_segment_is_judged_at_its_start_and_end() {
    let (events, calls) = short_push_to_talk(unit(0));
    assert_eq!(events.count(is_utterance), 1, "{:?}", events.all());
    assert_eq!(calls.embed.load(Ordering::SeqCst), 3);
    // Fin de la commande dans une autre voix : refusée.
    let (events, calls) = short_push_to_talk(at_cosine(0.45));
    assert!(events.all().contains(&VoiceEvent::Rejected { score: 0.45 }));
    assert_eq!(calls.transcriptions(), 0);
}

/// The owner on a real device: the whole segment passes (0.71) but a 1 s window of the same
/// voice scores lower (0.57, measured on the owner's Mac). Such a window passes; a window below
/// the threshold is still refused, and a calibrated threshold replaces the default.
#[test]
fn owner_windows_under_the_acceptance_threshold_pass() {
    let run = |cfg: EngineCfg, window: f32| {
        let (engine, events, calls) = launch(
            cfg,
            wav("owner_ifa_cmd_1.wav"),
            Fakes {
                emb_sequence: vec![at_cosine(0.71), at_cosine(window)],
                emb: Ok(at_cosine(window)),
                ..Fakes::default()
            },
        );
        assert!(events.wait_for(WAIT, |e| is_utterance(e) || is_rejected(e)));
        std::thread::sleep(Duration::from_millis(200));
        engine.shutdown();
        (events, calls)
    };
    let (events, _) = run(EngineCfg::default(), 0.57);
    assert_eq!(events.count(is_utterance), 1, "{:?}", events.all());
    let (events, calls) = run(EngineCfg::default(), 0.35);
    assert_eq!(events.count(is_utterance), 0, "{:?}", events.all());
    assert!(events.all().contains(&VoiceEvent::Rejected { score: 0.35 }));
    assert_eq!(calls.checks(), 0, "rien n'est transcrit");
    let calibrated = EngineCfg {
        window_threshold: 0.60,
        ..EngineCfg::default()
    };
    let (events, _) = run(calibrated, 0.57);
    assert_eq!(events.count(is_utterance), 0, "{:?}", events.all());
}

// --- tests avec modèles ----------------------------------------------------------------------

fn models() -> Option<ModelPaths> {
    match std::env::var_os("IFA_MODELS_DIR") {
        Some(dir) => {
            let paths = ModelPaths {
                dir: PathBuf::from(dir),
            };
            init_onnx(&paths.onnxruntime_dylib()).expect("init ONNX Runtime");
            Some(paths)
        }
        None => {
            eprintln!("IFA_MODELS_DIR non défini : test ignoré (voir README, section « Modèles »)");
            None
        }
    }
}

const THREADS: u32 = 8;

fn real_print(speaker: &mut SpeakerModel) -> Voiceprint {
    enroll(speaker, &wav_pcm("owner_enroll_30s.wav")).expect("enrôlement")
}

fn real_deps(paths: &ModelPaths, calls: &Arc<Calls>, scene: Arc<Scene>) -> EngineDeps {
    let mut speaker = SpeakerModel::new(paths).expect("WeSpeaker");
    let print = real_print(&mut speaker);
    let mut wake = TranscriptWake::with_models(paths, THREADS, WakeWords::default());
    // Charge whisper base (passe de détection) avant la mesure.
    wake.check(&Segment::whole(vec![0.0; SAMPLE_RATE as usize], false))
        .expect("préchauffage");
    EngineDeps {
        vad: Box::new(Vad::new(paths).expect("Silero")),
        wake: Box::new(Spy {
            inner: wake,
            calls: Arc::clone(calls),
        }),
        speaker: Box::new(Spy {
            inner: speaker,
            calls: Arc::clone(calls),
        }),
        stt: Box::new(Spy {
            inner: Stt::new(paths, WhisperSize::SmallQ5_1, THREADS),
            calls: Arc::clone(calls),
        }),
        synth: Box::new(FakeSynth {
            pcm: wav_pcm("ifa_speech_ref.wav"),
            delay: Duration::ZERO,
            slow: None,
            calls: Arc::clone(calls),
        }),
        player: Arc::new(ScenePlayer(scene)),
        voiceprint: Some(print),
        on_frame: None,
    }
}

#[test]
#[ignore = "exige Silero, WeSpeaker, whisper base et small (IFA_MODELS_DIR)"]
fn owner_command_emits_utterance() {
    let Some(paths) = models() else { return };
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        wav("owner_ifa_cmd_1.wav"),
        real_deps(&paths, &calls, Scene::new(None, 0.0, 0.0, false)),
        events.sink(),
    );
    assert!(events.wait_for(Duration::from_secs(30), is_utterance));
    engine.shutdown();
    let all = events.all();
    eprintln!("{all:?}");
    let text = all
        .iter()
        .find_map(|e| match e {
            VoiceEvent::Utterance {
                text, lang, score, ..
            } => {
                assert_eq!(lang, "fr");
                assert!(*score >= ifa_voice::ACCEPT_THRESHOLD, "{score}");
                Some(text.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_in_order(
        &all,
        &[
            VoiceEvent::State(VoiceState::Listening),
            VoiceEvent::State(VoiceState::Verifying),
            VoiceEvent::State(VoiceState::Transcribing),
        ],
    );
    assert!(!text.is_empty());
    assert!(!text.to_lowercase().starts_with("ifa"), "{text}");
    assert!(text.to_lowercase().contains("ouvre"), "{text}");
    assert_eq!(calls.transcriptions(), 0, "commande reprise du détecteur");
}

/// Débit des commandes du propriétaire transcrites par whisper (mots par seconde de voix au-dessus
/// de −60 dBFS) : sous la limite de 4 mots/s + 1 du moteur, d'un trait comme en
/// pousser-pour-parler.
#[test]
#[ignore = "exige Silero, WeSpeaker, whisper base et small (IFA_MODELS_DIR)"]
fn owner_transcripts_fit_their_voice() {
    let Some(paths) = models() else { return };
    let mut max_ratio = 0.0f32;
    for i in 1..=4 {
        let name = format!("owner_ifa_cmd_{i}.wav");
        let pcm = wav_pcm(&name);
        let voiced = pcm
            .chunks(FRAME)
            .filter(|f| (f.iter().map(|s| s * s).sum::<f32>() / f.len() as f32).sqrt() > 0.001)
            .count() as f32
            * FRAME as f32
            / SAMPLE_RATE as f32;
        for ptt in [false, true] {
            let calls = Arc::new(Calls::default());
            let events = Events::default();
            let (tx, source) = channel();
            let engine = VoiceEngine::start(
                EngineCfg::default(),
                source,
                real_deps(&paths, &calls, Scene::new(None, 0.0, 0.0, false)),
                events.sink(),
            );
            if ptt {
                engine.push_to_talk(true);
                assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
            }
            send_frames(&tx, &silence(10));
            send_frames(&tx, &frames_of(&pcm));
            if ptt {
                std::thread::sleep(Duration::from_millis(300));
                engine.push_to_talk(false);
            } else {
                send_frames(&tx, &silence(20));
            }
            let decided = events.wait_for(Duration::from_secs(60), |e| {
                is_utterance(e) || is_rejected(e)
            });
            // Le détecteur par transcription (whisper base) n'entend pas toujours « Ifa » : sans
            // mot d'éveil, rien n'est émis, ce qui n'est pas un refus de cette limite.
            std::thread::sleep(Duration::from_millis(300));
            engine.shutdown();
            let all = events.all();
            assert!(!all.iter().any(is_rejected), "{name} : {all:?}");
            let Some(text) = all.into_iter().find_map(|e| match e {
                VoiceEvent::Utterance { text, .. } => Some(text),
                _ => None,
            }) else {
                assert!(!ptt, "{name} (pousser-pour-parler) : aucune commande");
                eprintln!("{name} (d'un trait) : mot d'éveil non entendu (décision : {decided})");
                continue;
            };
            let n = text
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .count()
                + 1;
            let ratio = n as f32 / voiced;
            max_ratio = max_ratio.max(ratio);
            eprintln!(
                "{name} (pousser-pour-parler : {ptt}) : « {text} » {n} mots / {voiced:.2} s = \
                 {ratio:.2} mots/s (limite {})",
                (voiced * 4.0).ceil() as usize + 1
            );
        }
    }
    eprintln!("débit maximal observé : {max_ratio:.2} mots/s");
    assert!(max_ratio < 4.0);
}

#[test]
#[ignore = "exige Silero, WeSpeaker, whisper base et small (IFA_MODELS_DIR)"]
fn other_voice_is_rejected_without_text() {
    let Some(paths) = models() else { return };
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        wav("other_ifa_cmd_1.wav"),
        real_deps(&paths, &calls, Scene::new(None, 0.0, 0.0, false)),
        events.sink(),
    );
    assert!(events.wait_for(Duration::from_secs(30), is_rejected));
    std::thread::sleep(Duration::from_millis(500));
    engine.shutdown();
    let all = events.all();
    eprintln!("{all:?}");
    assert_eq!(events.count(is_utterance), 0);
    assert_eq!(
        calls.checks(),
        0,
        "rien n'est transcrit pour une voix refusée"
    );
    assert_eq!(calls.transcriptions(), 0);
}

/// « Fa, stop » dit pendant qu'Ifa parle, `voice_db` au-dessus de son écho : renvoie la
/// latence entre la fin du segment et `player.stop()`.
///
/// Fin du segment : instant où le moteur appelle l'empreinte sur le segment de la voix (le
/// dernier appel avant l'arrêt). Le moteur l'appelle dès que le segmenteur clôt le segment
/// (après 250 ms de silence) : la latence mesurée couvre donc l'empreinte, la passe whisper
/// `base` du détecteur et l'arrêt, pas les 250 ms de silence de clôture. Scène au rythme réel,
/// whisper `base` préchargé, 8 fils.
fn stop_latency(paths: &ModelPaths, voice_db: f32) -> Duration {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    // Temps réel : la latence se mesure comme au micro.
    let scene = Scene::new(Some("owner_fa_stop.wav"), 2.4, voice_db, true);
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(SceneSource(Arc::clone(&scene))),
        real_deps(paths, &calls, Arc::clone(&scene)),
        events.sink(),
    );
    engine.say("Il est quinze heures trente.");
    let stopped = events.wait_for(Duration::from_secs(15), |e| *e == VoiceEvent::StopRequested);
    engine.shutdown();
    eprintln!(
        "voix {voice_db:+} dB : {:?} ; segments vérifiés {}, détecteur {}",
        events.all(),
        calls.embed.load(Ordering::SeqCst),
        calls.checks()
    );
    assert!(stopped, "voix {voice_db:+} dB : pas d'arrêt");
    let stop_at = scene.stop_at().expect("player.stop() appelé");
    // Fin du segment : le moteur le reçoit et calcule aussitôt l'empreinte.
    let segment_end = calls
        .embed_at
        .lock()
        .unwrap()
        .iter()
        .copied()
        .filter(|&t| t <= stop_at)
        .max()
        .expect("segment vérifié");
    assert_eq!(*calls.speaking.lock().unwrap(), vec![true, false]);
    assert_eq!(events.count(is_utterance), 0);
    stop_at - segment_end
}

#[test]
#[ignore = "exige Silero, WeSpeaker, whisper base et small (IFA_MODELS_DIR)"]
fn stop_while_speaking() {
    let Some(paths) = models() else { return };
    // Voix au niveau de l'écho, puis écho 6 dB plus fort que la voix (comme tests/aec.rs).
    for voice_db in [-6.0, 0.0] {
        let latency = stop_latency(&paths, voice_db);
        eprintln!("voix {voice_db:+} dB : arrêt {latency:?} après la fin du segment");
        assert!(latency < Duration::from_millis(300), "{latency:?}");
    }
}

#[test]
#[ignore = "exige Silero, WeSpeaker, whisper base et small (IFA_MODELS_DIR)"]
fn own_echo_never_stops_ifa() {
    let Some(paths) = models() else { return };
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let scene = Scene::new(None, 0.0, 0.0, true);
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(SceneSource(Arc::clone(&scene))),
        real_deps(&paths, &calls, Arc::clone(&scene)),
        events.sink(),
    );
    engine.say("Il est quinze heures trente.");
    assert!(events.wait_for(Duration::from_secs(15), |_| {
        calls.speaking.lock().unwrap().len() == 2
    }));
    // Avant `shutdown`, qui coupe la lecture.
    let stopped = scene.stop_at();
    engine.shutdown();
    eprintln!(
        "{:?} ; segments vérifiés : {}",
        events.all(),
        calls.embed.load(Ordering::SeqCst)
    );
    assert!(stopped.is_none());
    assert_eq!(events.count(|e| *e == VoiceEvent::StopRequested), 0);
    assert_eq!(events.count(is_utterance), 0);
    assert!(
        scene.gains().iter().all(|&g| g >= 1.0),
        "{:?}",
        scene.gains()
    );
}

/// Silence bouclé, cadencé en temps réel.
struct LoopedSilence {
    inner: WavSource,
    until: Instant,
}

impl AudioSource for LoopedSilence {
    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError> {
        if Instant::now() >= self.until {
            return Ok(None);
        }
        match self.inner.next_frame()? {
            Some(frame) => Ok(Some(frame)),
            None => {
                self.inner = WavSource::open(fixture("silence_5s.wav"))?.realtime(true);
                self.inner.next_frame()
            }
        }
    }
}

/// Temps processeur (utilisateur + système) de tout le processus, via `getrusage` : englobe
/// le fil du moteur et celui de la capture (mesure plus stricte que le seul fil du moteur).
#[cfg(unix)]
fn process_cpu() -> Duration {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: `usage` est un tampon valide de la bonne taille, rempli par getrusage.
    let usage = unsafe {
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()), 0);
        usage.assume_init()
    };
    let tv = |t: libc::timeval| {
        Duration::from_secs(t.tv_sec as u64) + Duration::from_micros(t.tv_usec as u64)
    };
    tv(usage.ru_utime) + tv(usage.ru_stime)
}

#[cfg(unix)]
#[test]
#[ignore = "exige Silero, WeSpeaker, whisper (IFA_MODELS_DIR) ; dure 60 s"]
fn idle_cpu_under_budget() {
    let Some(paths) = models() else { return };
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let deps = real_deps(&paths, &calls, Scene::new(None, 0.0, 0.0, false));
    let duration = Duration::from_secs(60);
    let source = LoopedSilence {
        inner: WavSource::open(fixture("silence_5s.wav"))
            .unwrap()
            .realtime(true),
        until: Instant::now() + duration + Duration::from_secs(1),
    };
    let engine = VoiceEngine::start(EngineCfg::default(), Box::new(source), deps, events.sink());
    assert!(events.wait_for(WAIT, is_state(VoiceState::Idle)));
    let (cpu0, t0) = (process_cpu(), Instant::now());
    std::thread::sleep(duration);
    let (cpu, wall) = (process_cpu() - cpu0, t0.elapsed());
    engine.shutdown();
    let share = cpu.as_secs_f64() / wall.as_secs_f64();
    eprintln!("processeur au repos : {:.2} % d'un cœur", share * 100.0);
    assert!(share < 0.03, "{:.2} %", share * 100.0);
    assert_eq!(calls.checks(), 0);
}

/// Vraies briques d'empreinte (Silero, WeSpeaker) ; détecteur (`wake`) et transcription
/// factices.
fn real_check_deps(paths: &ModelPaths, calls: &Arc<Calls>, wake: WakeMatch) -> EngineDeps {
    let mut speaker = SpeakerModel::new(paths).expect("WeSpeaker");
    let print = real_print(&mut speaker);
    EngineDeps {
        vad: Box::new(Vad::new(paths).expect("Silero")),
        wake: Box::new(FakeWake {
            result: Ok(wake),
            before_speaker: false,
            calls: Arc::clone(calls),
        }),
        speaker: Box::new(Spy {
            inner: speaker,
            calls: Arc::clone(calls),
        }),
        stt: Box::new(FakeStt {
            text: "Ifa, envoie un message à Paul.".into(),
            calls: Arc::clone(calls),
        }),
        synth: Box::new(FakeSynth {
            pcm: Vec::new(),
            delay: Duration::ZERO,
            slow: None,
            calls: Arc::clone(calls),
        }),
        player: Arc::new(ScenePlayer(Scene::new(None, 0.0, 0.0, false))),
        voiceprint: Some(print),
        on_frame: None,
    }
}

/// Step 2b detector from the pinned models (`OwwWake`). With `IFA_MODELS_DIR` set, missing or
/// unpinned models fail the test (they are fetched and pinned in Task 11).
fn real_oww(paths: &ModelPaths) -> OwwWake {
    let load = || -> Result<OwwWake, VoiceError> {
        Ok(OwwWake::new(
            Box::new(OwwEmbedder::new(paths)?),
            vec![
                Box::new(OnnxClassifier::pinned(paths, WakeModel::Ifa)?),
                Box::new(OnnxClassifier::pinned(paths, WakeModel::HeFa)?),
            ],
            Box::new(OnnxClassifier::pinned(paths, WakeModel::FaStop)?),
        ))
    };
    load().unwrap_or_else(|e| panic!("step 2b wake models unavailable: {e}"))
}

/// Real engine with `OwwWake`, the real voiceprint and whisper small: events for `wavs` sent
/// one after the other, each followed by 640 ms of silence.
fn real_oww_events(paths: &ModelPaths, wake: OwwWake, wavs: &[&str]) -> Vec<VoiceEvent> {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let mut deps = real_check_deps(paths, &calls, WakeMatch::None);
    deps.wake = Box::new(wake);
    deps.stt = Box::new(Stt::new(paths, WhisperSize::SmallQ5_1, THREADS));
    let (tx, source) = channel();
    let engine = VoiceEngine::start(EngineCfg::default(), source, deps, events.sink());
    send_frames(&tx, &silence(10));
    for wav in wavs {
        send_command(&tx, wav);
    }
    send_frames(&tx, &silence(60));
    drop(tx);
    assert!(eventually(Duration::from_secs(30), || events
        .all()
        .iter()
        .rev()
        .take(1)
        .any(|e| matches!(e, VoiceEvent::State(VoiceState::Idle)))));
    std::thread::sleep(Duration::from_millis(500));
    engine.shutdown();
    events.all()
}

fn woke(events: &[VoiceEvent]) -> bool {
    events
        .iter()
        .any(|e| *e == VoiceEvent::AwaitingCommand || is_utterance(e))
}

#[test]
#[ignore = "requires the step 2b wake models, Silero, WeSpeaker, whisper small (IFA_MODELS_DIR)"]
fn owner_pause_command_wakes() {
    let Some(paths) = models() else { return };
    let wake = real_oww(&paths);
    let events = real_oww_events(&paths, wake, &["owner_ifa_pause_cmd.wav"]);
    eprintln!("{}", decision(&events));
    assert!(events.contains(&VoiceEvent::AwaitingCommand));
    assert!(events.iter().any(
        |e| matches!(e, VoiceEvent::Utterance { text, .. } if text.contains("ouvre mes documents"))
    ));
}

#[test]
#[ignore = "requires the step 2b wake models, Silero, WeSpeaker, whisper small (IFA_MODELS_DIR)"]
fn vodun_sentences_never_wake() {
    let Some(paths) = models() else { return };
    for wav in [
        "owner_vodun_1.wav",
        "owner_vodun_2.wav",
        "owner_vodun_3.wav",
    ] {
        let wake = real_oww(&paths);
        let events = real_oww_events(&paths, wake, &[wav]);
        assert!(!woke(&events), "{wav}: {events:?}");
    }
}

#[test]
#[ignore = "requires the step 2b wake models, Silero, WeSpeaker, whisper small (IFA_MODELS_DIR)"]
fn no_pause_command_does_not_wake() {
    let Some(paths) = models() else { return };
    let wake = real_oww(&paths);
    // « Ifa, ouvre mes documents » in one breath.
    let events = real_oww_events(&paths, wake, &["owner_ifa_cmd_1.wav"]);
    assert!(!woke(&events), "{events:?}");
}

/// Décisions du moteur : refus ou commande, et leur score.
fn decision(events: &[VoiceEvent]) -> String {
    let all: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            VoiceEvent::Utterance { score, .. } => Some(format!("accepté {score:.3}")),
            VoiceEvent::Rejected { score } => Some(format!("refusé {score:.3}")),
            _ => None,
        })
        .collect();
    if all.is_empty() {
        "aucune décision".into()
    } else {
        all.join(", ")
    }
}

/// « Ifa » seul du propriétaire puis la suite `follow_up`, avec la vraie empreinte (Silero,
/// WeSpeaker) ; le détecteur et la transcription sont factices.
fn real_follow_up(paths: &ModelPaths, follow_up: &[f32]) -> Vec<VoiceEvent> {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let deps = real_check_deps(
        paths,
        &calls,
        WakeMatch::Wake {
            command: String::new(),
        },
    );
    let (tx, source) = channel();
    let engine = VoiceEngine::start(EngineCfg::default(), source, deps, events.sink());
    send_frames(&tx, &silence(10));
    send_command(&tx, "owner_ifa_cmd_1.wav");
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::AwaitingCommand));
    send_frames(&tx, &frames_of(follow_up));
    send_frames(&tx, &silence(20));
    assert!(events.wait_for(Duration::from_secs(15), |e| is_utterance(e)
        || is_rejected(e)));
    std::thread::sleep(Duration::from_millis(200));
    engine.shutdown();
    let all = events.all();
    if events.count(is_utterance) == 0 {
        assert_eq!(calls.transcriptions(), 0, "rien n'est transcrit");
    }
    all
}

#[test]
#[ignore = "exige Silero et WeSpeaker (IFA_MODELS_DIR)"]
fn follow_up_voice_must_be_the_owner() {
    let Some(paths) = models() else { return };
    let other = real_follow_up(&paths, &wav_pcm("other_ifa_cmd_2.wav"));
    eprintln!("suite : autre voix : {}", decision(&other));
    assert!(other.iter().any(is_rejected));
    assert!(!other.iter().any(is_utterance));
    let owner = real_follow_up(&paths, &wav_pcm("owner_ifa_cmd_2.wav"));
    eprintln!("suite : propriétaire : {}", decision(&owner));
    assert!(owner.iter().any(is_utterance), "{owner:?}");
    // Suite d'un trait : début d'une commande du propriétaire, puis celle d'une autre voix.
    for owner_frames in [27, 45] {
        let mixed = owner_start_then_other_command(owner_frames, 0.0);
        let events = real_follow_up(&paths, &mixed);
        eprintln!(
            "suite : propriétaire {owner_frames} trames + autre voix : {}",
            decision(&events)
        );
        assert!(events.iter().any(is_rejected), "{events:?}");
        assert!(!events.iter().any(is_utterance), "{events:?}");
    }
}

/// Trames `from..to` d'une fixture.
fn frames_range(name: &str, from: usize, to: usize) -> Vec<f32> {
    wav_pcm(name)[from * FRAME..to * FRAME].to_vec()
}

/// Suite courte (moins de 1 s de voix) : jugée entière, au plancher.
#[test]
#[ignore = "exige Silero et WeSpeaker (IFA_MODELS_DIR)"]
fn short_follow_up_voice_is_judged_alone() {
    let Some(paths) = models() else { return };
    let owner = real_follow_up(&paths, &wav_pcm("owner_fa_stop.wav"));
    eprintln!(
        "suite courte : « Fa, stop » du propriétaire : {}",
        decision(&owner)
    );
    assert!(owner.iter().any(is_utterance), "{owner:?}");
    for (name, from, to) in [
        ("owner_ifa_cmd_2.wav", 24, 52),
        ("owner_ifa_cmd_3.wav", 24, 52),
    ] {
        let events = real_follow_up(&paths, &frames_range(name, from, to));
        eprintln!("suite courte : {name} {from}..{to} : {}", decision(&events));
        assert!(events.iter().any(is_utterance), "{events:?}");
    }
    for (name, from, to) in [
        ("other_ifa_cmd_1.wav", 0, 30),
        ("other_ifa_cmd_1.wav", 28, 58),
        ("other_ifa_cmd_2.wav", 0, 26),
        ("other_ifa_cmd_2.wav", 28, 56),
        ("other_ifa_cmd_2.wav", 50, 80),
    ] {
        let events = real_follow_up(&paths, &frames_range(name, from, to));
        eprintln!("suite courte : {name} {from}..{to} : {}", decision(&events));
        assert!(events.iter().any(is_rejected), "{events:?}");
        assert!(!events.iter().any(is_utterance), "{events:?}");
    }
}

/// Amplitude d'un gain en dB.
fn gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Début du propriétaire (ses `owner_frames` premières trames de `owner_ifa_cmd_1`) enchaîné
/// sans pause sur la commande d'une autre voix, à `other_db` dB.
fn owner_start_then_other_command(owner_frames: usize, other_db: f32) -> Vec<f32> {
    let owner = wav_pcm("owner_ifa_cmd_1.wav");
    let other = wav_pcm("other_ifa_cmd_2.wav");
    // « Ifa, » : trames 6 à 23 du propriétaire ; commande de l'autre voix dès la trame 28.
    let mut pcm = owner[..owner_frames * FRAME].to_vec();
    pcm.extend(other[28 * FRAME..].iter().map(|s| s * gain(other_db)));
    pcm
}

/// Vraie empreinte (Silero, WeSpeaker), détecteur et transcription factices : renvoie les
/// événements pour `pcm` dit d'un trait, ou en pousser-pour-parler, et la durée des
/// vérifications (premier au dernier embedding).
fn real_voice_check_timed(
    paths: &ModelPaths,
    pcm: &[f32],
    push_to_talk: bool,
) -> (Vec<VoiceEvent>, Duration, Arc<Calls>) {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let deps = real_check_deps(
        paths,
        &calls,
        WakeMatch::Wake {
            command: "envoie un message à Paul".into(),
        },
    );
    let (tx, source) = channel();
    let engine = VoiceEngine::start(EngineCfg::default(), source, deps, events.sink());
    if push_to_talk {
        engine.push_to_talk(true);
        assert!(events.wait_for(WAIT, is_state(VoiceState::Listening)));
    }
    send_frames(&tx, &silence(10));
    send_frames(&tx, &frames_of(pcm));
    if push_to_talk {
        std::thread::sleep(Duration::from_millis(500));
        engine.push_to_talk(false);
    } else {
        send_frames(&tx, &silence(20));
    }
    assert!(events.wait_for(Duration::from_secs(30), |e| is_utterance(e)
        || is_rejected(e)));
    std::thread::sleep(Duration::from_millis(200));
    engine.shutdown();
    let all = events.all();
    if !all.iter().any(is_utterance) {
        assert_eq!(
            calls.checks() + calls.transcriptions(),
            0,
            "rien n'est transcrit"
        );
    }
    let at = calls.embed_at.lock().unwrap().clone();
    let span = match (at.first(), at.last()) {
        (Some(first), Some(last)) => *last - *first,
        _ => Duration::ZERO,
    };
    (all, span, calls)
}

fn real_voice_check(paths: &ModelPaths, pcm: &[f32], push_to_talk: bool) -> Vec<VoiceEvent> {
    real_voice_check_timed(paths, pcm, push_to_talk).0
}

/// `pcm` refusé sans rien transcrire, d'un trait comme en pousser-pour-parler.
fn assert_rejected_in_both_modes(paths: &ModelPaths, label: &str, pcm: &[f32]) {
    for ptt in [false, true] {
        let events = real_voice_check(paths, pcm, ptt);
        eprintln!(
            "{label} (pousser-pour-parler : {ptt}) : {}",
            decision(&events)
        );
        assert!(events.iter().any(is_rejected), "{label} : {events:?}");
        assert!(!events.iter().any(is_utterance), "{label} : {events:?}");
    }
}

#[test]
#[ignore = "exige Silero et WeSpeaker (IFA_MODELS_DIR)"]
fn other_voice_command_after_owner_wake_in_one_breath_is_rejected() {
    let Some(paths) = models() else { return };
    // « Ifa, » seul du propriétaire (0,84 s), puis « Ifa, ouvre mes… » (1,4 s) : mesuré hors
    // moteur, le second mélange passe sur le segment entier (0,70) et n'est refusé que par le
    // contrôle par fenêtres (0,375).
    for owner_frames in [27, 45] {
        let mixed = owner_start_then_other_command(owner_frames, 0.0);
        assert_rejected_in_both_modes(
            &paths,
            &format!("propriétaire {owner_frames} trames + autre voix"),
            &mixed,
        );
    }
    // Pas de faux refus du propriétaire : toutes ses commandes, dites d'un trait.
    for i in 1..=4 {
        let owner = wav_pcm(&format!("owner_ifa_cmd_{i}.wav"));
        for ptt in [false, true] {
            let events = real_voice_check(&paths, &owner, ptt);
            eprintln!(
                "propriétaire seul {i} (pousser-pour-parler : {ptt}) : {}",
                decision(&events)
            );
            assert!(events.iter().any(is_utterance), "{events:?}");
        }
    }
}

/// Commande entière du propriétaire, puis celle d'une autre voix plus faible (−20 à −28 dB,
/// soit ≈ −39 à −47 dBFS) : la voix est jugée sur un seuil absolu, pas relatif à la trame la
/// plus forte.
#[test]
#[ignore = "exige Silero et WeSpeaker (IFA_MODELS_DIR)"]
fn quieter_other_voice_after_the_owner_command_is_rejected() {
    let Some(paths) = models() else { return };
    // Début de l'autre voix dans le flux (après les 10 trames de silence du test).
    let other_start = (10 + 60) * FRAME;
    for db in [-20.0, -24.0, -28.0] {
        let label = format!("commande du propriétaire + autre voix à {db} dB");
        let mixed = owner_start_then_other_command(60, db);
        let (events, _, calls) = real_voice_check_timed(&paths, &mixed, false);
        let accepted_ends = calls.checked_end.lock().unwrap().clone();
        eprintln!(
            "{label} : {} ; fin des segments acceptés {accepted_ends:?} (autre voix dès {other_start})",
            decision(&events)
        );
        assert!(events.iter().any(is_rejected), "{label} : {events:?}");
        // À −28 dB, le segmenteur clôt la commande du propriétaire avant l'autre voix (son
        // silence de clôture en contient 0,32 s) : la commande du propriétaire est acceptée,
        // celle de l'autre voix forme son propre segment, refusé.
        assert!(
            accepted_ends
                .iter()
                .all(|&end| end <= other_start + SAMPLE_RATE as usize / 2),
            "{label} : un segment accepté contient la commande de l'autre voix"
        );
        let events = real_voice_check(&paths, &mixed, true);
        eprintln!("{label} (pousser-pour-parler) : {}", decision(&events));
        assert!(events.iter().any(is_rejected), "{label} : {events:?}");
        assert!(!events.iter().any(is_utterance), "{label} : {events:?}");
    }
}

/// Segment de 1 à 1,5 s de parole : le début et la fin sont jugés seuls.
#[test]
#[ignore = "exige Silero et WeSpeaker (IFA_MODELS_DIR)"]
fn short_other_voice_at_the_end_of_a_short_segment_is_rejected() {
    let Some(paths) = models() else { return };
    let owner = wav_pcm("owner_ifa_cmd_1.wav");
    let other = wav_pcm("other_ifa_cmd_2.wav");
    // 35 trames du propriétaire (« Ifa, ouv… »), puis 0,48 s (15 trames) de l'autre voix.
    let mut pcm = owner[..35 * FRAME].to_vec();
    pcm.extend_from_slice(&other[28 * FRAME..43 * FRAME]);
    assert_rejected_in_both_modes(&paths, "propriétaire 35 trames + 0,48 s d'autre voix", &pcm);
}

/// Commande d'une autre voix hachée (4 trames sur 8, sous le seuil de clôture d'un segment) :
/// aucune fenêtre d'audio brut n'y est assez voisée, la voix mise bout à bout l'est.
#[test]
#[ignore = "exige Silero et WeSpeaker (IFA_MODELS_DIR)"]
fn chopped_other_voice_after_the_owner_is_rejected() {
    let Some(paths) = models() else { return };
    let owner = wav_pcm("owner_ifa_cmd_1.wav");
    let other = wav_pcm("other_ifa_cmd_2.wav");
    let mut pcm = owner[..45 * FRAME].to_vec();
    for (i, frame) in other[28 * FRAME..].chunks(FRAME).enumerate() {
        if i % 8 < 4 {
            pcm.extend_from_slice(frame);
        } else {
            pcm.extend(std::iter::repeat_n(0.0, frame.len()));
        }
    }
    assert_rejected_in_both_modes(&paths, "propriétaire + autre voix hachée", &pcm);
}

/// Pousser-pour-parler de 9,1 s (les quatre commandes du propriétaire bout à bout), puis de 15 s
/// (plafond) : accepté, et coût des fenêtres mesuré.
#[test]
#[ignore = "exige Silero et WeSpeaker (IFA_MODELS_DIR)"]
fn long_owner_push_to_talk_is_accepted() {
    let Some(paths) = models() else { return };
    let mut pcm = Vec::new();
    for i in 1..=4 {
        pcm.extend(wav_pcm(&format!("owner_ifa_cmd_{i}.wav")));
    }
    let (events, span, _) = real_voice_check_timed(&paths, &pcm, true);
    eprintln!(
        "propriétaire {:.1} s (pousser-pour-parler) : {} ; vérifications {span:?}",
        pcm.len() as f32 / SAMPLE_RATE as f32,
        decision(&events)
    );
    assert!(events.iter().any(is_utterance), "{events:?}");
    for i in 1..=3 {
        pcm.extend(wav_pcm(&format!("owner_ifa_cmd_{i}.wav")));
    }
    pcm.truncate(15 * SAMPLE_RATE as usize - 11 * FRAME);
    let (events, span, _) = real_voice_check_timed(&paths, &pcm, true);
    eprintln!(
        "propriétaire {:.1} s (pousser-pour-parler) : {} ; vérifications {span:?}",
        pcm.len() as f32 / SAMPLE_RATE as f32,
        decision(&events)
    );
    assert!(events.iter().any(is_utterance), "{events:?}");
}

fn is_level(e: &VoiceEvent) -> bool {
    matches!(e, VoiceEvent::Level(_))
}

/// The orb's living contour follows the real voice: with `meter`, a level every two frames
/// (≈ 16 per second) while listening, one zero when the listening ends, nothing at rest.
#[test]
fn level_events_follow_the_voice_at_a_capped_rate() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let frames = wav_pcm("owner_ifa_cmd_1.wav").len() / FRAME;
    let cfg = EngineCfg {
        meter: true,
        ..EngineCfg::default()
    };
    let engine = VoiceEngine::start(
        cfg,
        wav("owner_ifa_cmd_1.wav"),
        fake_deps(Fakes::default(), &calls),
        events.sink(),
    );
    assert!(events.wait_for(WAIT, is_utterance));
    assert!(events.wait_for(WAIT, is_state(VoiceState::Idle)));
    engine.shutdown();
    let all = events.all();
    let levels: Vec<f32> = all
        .iter()
        .filter_map(|e| match e {
            VoiceEvent::Level(l) => Some(*l),
            _ => None,
        })
        .collect();
    assert!(levels.iter().all(|l| (0.0..=1.0).contains(l)), "{levels:?}");
    assert!(levels.iter().any(|l| *l > 0.2), "{levels:?}");
    assert!(
        levels.len() <= frames / 2 + 1,
        "{} levels for {frames} frames",
        levels.len()
    );
    // Listening over: the last level is zero, and nothing follows the return to rest.
    let first_listen = all
        .iter()
        .position(|e| *e == VoiceEvent::State(VoiceState::Listening))
        .unwrap();
    assert!(all[..first_listen].iter().all(|e| !is_level(e)));
    assert_eq!(levels.last(), Some(&0.0));
}

#[test]
fn no_level_events_without_meter() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        wav("owner_ifa_cmd_1.wav"),
        fake_deps(Fakes::default(), &calls),
        events.sink(),
    );
    assert!(events.wait_for(WAIT, is_utterance));
    engine.shutdown();
    assert_eq!(events.count(is_level), 0);
}

// --- listening after a reply (`voice.reply { listenAfter }`) ---------------------------------

/// Player whose sentences finish `PLAY_FOR` after they start, one after another; no echo.
struct TimedPlayer {
    busy_until: Mutex<Instant>,
    /// Output latency the player reports (`None`: unknown).
    latency: Option<Duration>,
    wireless: bool,
}

const PLAY_FOR: Duration = Duration::from_millis(300);

/// Written by the player until `.0`; heard `.1` later.
struct TimedPlaying(Instant, Option<Duration>);

impl Playing for TimedPlaying {
    fn is_finished(&self) -> bool {
        Instant::now() >= self.0
    }
    fn ends_at(&self) -> Option<Instant> {
        self.1.map(|latency| self.0 + latency)
    }
    fn error(&self) -> Option<VoiceError> {
        None
    }
}

struct Silent;

impl Reference for Silent {
    fn pull(&mut self, out: &mut [f32], _at: Instant) -> usize {
        out.fill(0.0);
        0
    }
}

impl Playback for TimedPlayer {
    fn play(&self, _pcm: Vec<f32>) -> Box<dyn Playing> {
        let mut busy = self.busy_until.lock().unwrap();
        *busy = (*busy).max(Instant::now()) + PLAY_FOR;
        Box::new(TimedPlaying(*busy, self.latency))
    }
    fn wireless(&self) -> bool {
        self.wireless
    }
    fn stop(&self) {
        *self.busy_until.lock().unwrap() = Instant::now();
    }
    fn set_gain(&self, _gain: f32) {}
    fn reference(&self) -> Box<dyn Reference> {
        Box::new(Silent)
    }
}

fn reply_engine(
    cfg: EngineCfg,
    fakes: Fakes,
) -> (VoiceEngine, Events, Arc<Calls>, Sender<[f32; FRAME]>) {
    reply_engine_with(cfg, fakes, None, false)
}

fn reply_engine_with(
    cfg: EngineCfg,
    fakes: Fakes,
    latency: Option<Duration>,
    wireless: bool,
) -> (VoiceEngine, Events, Arc<Calls>, Sender<[f32; FRAME]>) {
    let (tx, source) = channel();
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let mut deps = fake_deps(fakes, &calls);
    deps.player = Arc::new(TimedPlayer {
        busy_until: Mutex::new(Instant::now()),
        latency,
        wireless,
    });
    let engine = VoiceEngine::start(cfg, source, deps, events.sink());
    (engine, events, calls, tx)
}

/// Segments captured within 500 ms of the real end of Ifa's last sentence are its own echo
/// tail: ignored. Unknown output latency counts as 300 ms.
fn past_echo_guard() {
    std::thread::sleep(Duration::from_millis(900));
}

fn is_awaiting(e: &VoiceEvent) -> bool {
    *e == VoiceEvent::AwaitingCommand
}

/// The window opens once the last sentence has played, then takes the owner's answer without
/// the wake word, still checked against the voiceprint.
#[test]
fn voice_reply_listen_after_opens_follow_up() {
    let (engine, events, calls, tx) = reply_engine(EngineCfg::default(), Fakes::default());
    assert!(events.wait_for(WAIT, is_state(VoiceState::Idle)));
    let asked = Instant::now();
    engine.say_then_listen("Tu as appelé ta mère. C'est fait ?", || true);
    assert!(events.wait_for(WAIT, is_awaiting));
    let awaiting = events.at(is_awaiting).unwrap();
    assert!(
        awaiting >= asked + 2 * PLAY_FOR,
        "not before the last sentence has played"
    );
    assert_in_order(
        &events.all(),
        &[
            VoiceEvent::State(VoiceState::Speaking),
            VoiceEvent::State(VoiceState::Listening),
            VoiceEvent::AwaitingCommand,
        ],
    );
    past_echo_guard();
    send_command(&tx, "owner_ifa_cmd_2.wav");
    assert!(events.wait_for(WAIT, is_utterance));
    assert!(eventually(WAIT, || idle_after(
        &events,
        &VoiceEvent::AwaitingCommand
    )));
    engine.shutdown();
    assert!(events.all().contains(&VoiceEvent::Utterance {
        text: "ouvre mes documents".into(),
        lang: "fr".into(),
        score: 1.0,
        spoken: None,
    }));
    assert_eq!(calls.checks(), 0, "no wake word needed in the window");
    assert_eq!(calls.transcriptions(), 1);
    assert!(
        calls.embed.load(Ordering::SeqCst) >= 2,
        "voiceprint checked"
    );

    // Another voice cannot answer in the window.
    let (engine, events, calls, tx) = reply_engine(
        EngineCfg::default(),
        Fakes {
            emb: Ok(unit(1)),
            ..Fakes::default()
        },
    );
    engine.say_then_listen("C'est fait ?", || true);
    assert!(events.wait_for(WAIT, is_awaiting));
    past_echo_guard();
    send_command(&tx, "owner_ifa_cmd_2.wav");
    assert!(events.wait_for(WAIT, is_rejected));
    engine.shutdown();
    assert_eq!(calls.transcriptions(), 0);
    assert!(!events.all().iter().any(is_utterance));
}

#[test]
fn plain_say_does_not_listen_after() {
    let (engine, events, _calls, _tx) = reply_engine(EngineCfg::default(), Fakes::default());
    engine.say("Il est midi.");
    assert!(events.wait_for(WAIT, is_state(VoiceState::Speaking)));
    assert!(eventually(WAIT, || idle_after(
        &events,
        &VoiceEvent::State(VoiceState::Speaking)
    )));
    std::thread::sleep(Duration::from_millis(100));
    engine.shutdown();
    assert_eq!(events.count(is_awaiting), 0);
}

/// "Fa, stop" in the window gives no command; the stop button closes the window.
#[test]
fn stop_cancels_follow_up_after_reply() {
    let (engine, events, calls, tx) = reply_engine(
        EngineCfg::default(),
        Fakes {
            stt: "Fa, stop".into(),
            ..Fakes::default()
        },
    );
    engine.say_then_listen("C'est fait ?", || true);
    assert!(events.wait_for(WAIT, is_awaiting));
    past_echo_guard();
    send_command(&tx, "owner_ifa_cmd_2.wav");
    assert!(eventually(WAIT, || calls.transcriptions() == 1));
    assert!(eventually(WAIT, || idle_after(
        &events,
        &VoiceEvent::AwaitingCommand
    )));
    engine.shutdown();
    assert!(!events.all().iter().any(is_utterance));

    let (engine, events, calls, tx) = reply_engine(EngineCfg::default(), Fakes::default());
    engine.say_then_listen("C'est fait ?", || true);
    assert!(events.wait_for(WAIT, is_awaiting));
    engine.stop_speaking();
    assert!(eventually(WAIT, || idle_after(
        &events,
        &VoiceEvent::AwaitingCommand
    )));
    // Out of the window, the wake word is required again.
    send_command(&tx, "owner_ifa_cmd_2.wav");
    assert!(eventually(WAIT, || calls.checks() == 1));
    engine.shutdown();
    assert_eq!(calls.transcriptions(), 0);
}

/// Two replies asking to listen open one window, after the second has played.
#[test]
fn listen_after_not_stacked() {
    let cfg = EngineCfg {
        follow_up: Duration::from_millis(300),
        ..EngineCfg::default()
    };
    let (engine, events, _calls, _tx) = reply_engine(cfg, Fakes::default());
    let asked = Instant::now();
    engine.say_then_listen("C'est fait ?", || true);
    engine.say_then_listen("Et l'autre ?", || true);
    assert!(events.wait_for(WAIT, is_awaiting));
    assert!(events.at(is_awaiting).unwrap() >= asked + 2 * PLAY_FOR);
    assert!(eventually(WAIT, || idle_after(
        &events,
        &VoiceEvent::AwaitingCommand
    )));
    std::thread::sleep(Duration::from_millis(400));
    engine.shutdown();
    assert_eq!(events.count(is_awaiting), 1);
}

/// Without a voiceprint the engine is deaf: it speaks but never opens a window.
#[test]
fn listen_after_ignored_when_voice_off() {
    let (engine, events, _calls, _tx) = reply_engine(
        EngineCfg::default(),
        Fakes {
            print: None,
            ..Fakes::default()
        },
    );
    engine.say_then_listen("C'est fait ?", || true);
    assert!(events.wait_for(WAIT, is_state(VoiceState::Speaking)));
    assert!(eventually(WAIT, || idle_after(
        &events,
        &VoiceEvent::State(VoiceState::Speaking)
    ) || events.all().last().is_some_and(
        |e| matches!(e, VoiceEvent::State(VoiceState::Disabled(_)))
    )));
    std::thread::sleep(Duration::from_millis(100));
    engine.shutdown();
    assert_eq!(events.count(is_awaiting), 0);
}

/// Under 1 s of voice the voiceprint cannot vouch for the answer: only a closed-set answer
/// passes, as `UnverifiedAnswer`; anything else short is rejected.
fn short_answer(stt: &str, in_window: bool) -> (Events, Arc<Calls>) {
    let (engine, events, calls, tx) = reply_engine(
        EngineCfg::default(),
        Fakes {
            stt: stt.into(),
            ..Fakes::default()
        },
    );
    if in_window {
        engine.say_then_listen("C'est fait ?", || true);
        assert!(events.wait_for(WAIT, is_awaiting));
        past_echo_guard();
    } else {
        assert!(events.wait_for(WAIT, is_state(VoiceState::Idle)));
    }
    // 0.48 s of voice, then the silence that closes the segment.
    send_frames(&tx, &silence(5));
    send_frames(&tx, &tone_frames(0.1, 15));
    send_frames(&tx, &silence(20));
    assert!(events.wait_for(WAIT, |e| is_rejected(e)
        || matches!(e, VoiceEvent::UnverifiedAnswer { .. })
        || is_utterance(e)));
    std::thread::sleep(Duration::from_millis(100));
    engine.shutdown();
    (events, calls)
}

#[test]
fn short_closed_set_answer_is_unverified() {
    let (events, calls) = short_answer("Oui.", true);
    assert!(events.all().contains(&VoiceEvent::UnverifiedAnswer {
        text: "oui".into(),
        lang: "fr".into(),
    }));
    assert!(!events.all().iter().any(is_utterance));
    assert_eq!(calls.transcriptions(), 1);

    let (events, _) = short_answer("C'est fait.", true);
    assert!(events.all().contains(&VoiceEvent::UnverifiedAnswer {
        text: "c'est fait".into(),
        lang: "fr".into(),
    }));
}

#[test]
fn short_other_answer_is_rejected() {
    for stt in ["Ouvre le terminal.", "Fa, stop"] {
        let (events, _) = short_answer(stt, true);
        assert!(events.all().iter().any(is_rejected), "{stt}");
        assert!(
            !events
                .all()
                .iter()
                .any(|e| is_utterance(e) || matches!(e, VoiceEvent::UnverifiedAnswer { .. })),
            "{stt}"
        );
    }
}

#[test]
fn short_answer_outside_a_reply_window_is_not_taken() {
    let (events, calls) = short_answer("Oui.", false);
    assert!(!events
        .all()
        .iter()
        .any(|e| is_utterance(e) || matches!(e, VoiceEvent::UnverifiedAnswer { .. })));
    assert_eq!(calls.transcriptions(), 0);
}

fn is_unverified(e: &VoiceEvent) -> bool {
    matches!(e, VoiceEvent::UnverifiedAnswer { .. })
}

/// Ifa's own "C'est fait ?" coming back into the mic right after it spoke is not an answer.
#[test]
fn ifa_never_answers_its_own_question() {
    let (engine, events, calls, tx) = reply_engine(
        EngineCfg::default(),
        Fakes {
            stt: "C'est fait ?".into(),
            ..Fakes::default()
        },
    );
    engine.say_then_listen("C'est fait ?", || true);
    assert!(events.wait_for(WAIT, is_awaiting));
    // Echo tail: starts as soon as playback ends.
    send_frames(&tx, &tone_frames(0.1, 15));
    send_frames(&tx, &silence(20));
    std::thread::sleep(Duration::from_millis(400));
    engine.shutdown();
    assert!(!events
        .all()
        .iter()
        .any(|e| is_unverified(e) || is_utterance(e)));
    assert_eq!(calls.transcriptions(), 0, "the echo is never transcribed");
}

#[test]
fn short_answer_needs_200_ms_of_speech_and_no_clear_mismatch() {
    // 96 ms of voice: too little to be an answer.
    let (engine, events, _calls, tx) = reply_engine(
        EngineCfg::default(),
        Fakes {
            stt: "Oui.".into(),
            ..Fakes::default()
        },
    );
    engine.say_then_listen("C'est fait ?", || true);
    assert!(events.wait_for(WAIT, is_awaiting));
    past_echo_guard();
    send_frames(&tx, &tone_frames(0.1, 3));
    send_frames(&tx, &silence(20));
    std::thread::sleep(Duration::from_millis(400));
    engine.shutdown();
    assert!(!events.all().iter().any(is_unverified));

    // Another voice, clearly (below the stop threshold): rejected before transcription.
    let (engine, events, calls, tx) = reply_engine(
        EngineCfg::default(),
        Fakes {
            stt: "Oui.".into(),
            emb: Ok(unit(1)),
            ..Fakes::default()
        },
    );
    engine.say_then_listen("C'est fait ?", || true);
    assert!(events.wait_for(WAIT, is_awaiting));
    past_echo_guard();
    send_frames(&tx, &tone_frames(0.1, 15));
    send_frames(&tx, &silence(20));
    assert!(events.wait_for(WAIT, is_rejected));
    engine.shutdown();
    assert!(!events.all().iter().any(is_unverified));
    assert_eq!(calls.transcriptions(), 0);
}

#[test]
fn short_answer_is_transcribed_without_the_wake_prompt() {
    let (events, calls) = short_answer("Oui.", true);
    assert!(events.all().iter().any(is_unverified));
    assert_eq!(calls.transcribe.lock().unwrap()[0].0, None);
}

/// The core's last check (quiet moment) runs when the window would open.
#[test]
fn failed_listen_check_keeps_the_mic_closed() {
    let (engine, events, _calls, _tx) = reply_engine(EngineCfg::default(), Fakes::default());
    let checked = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&checked);
    engine.say_then_listen("C'est fait ?", move || {
        c.fetch_add(1, Ordering::SeqCst);
        false
    });
    assert!(events.wait_for(WAIT, is_state(VoiceState::Speaking)));
    assert!(eventually(WAIT, || idle_after(
        &events,
        &VoiceEvent::State(VoiceState::Speaking)
    )));
    std::thread::sleep(Duration::from_millis(100));
    engine.shutdown();
    assert_eq!(checked.load(Ordering::SeqCst), 1);
    assert_eq!(events.count(is_awaiting), 0);
}

/// A short closed-set "C'est fait" sent `after` the player has written the last sample.
fn echo_after(latency: Option<Duration>, wireless: bool, after: Duration) -> Events {
    let (engine, events, _calls, tx) = reply_engine_with(
        EngineCfg::default(),
        Fakes {
            stt: "C'est fait.".into(),
            ..Fakes::default()
        },
        latency,
        wireless,
    );
    engine.say_then_listen("C'est fait ?", || true);
    assert!(events.wait_for(WAIT, is_awaiting));
    std::thread::sleep(after);
    send_frames(&tx, &tone_frames(0.1, 15));
    send_frames(&tx, &silence(20));
    std::thread::sleep(Duration::from_millis(500));
    engine.shutdown();
    events
}

/// The guard runs from when the last sample is heard (write end + output latency), not from
/// when it was written.
#[test]
fn echo_guard_starts_at_the_real_end_of_playback() {
    let latency = Some(Duration::from_millis(300));
    let events = echo_after(latency, false, Duration::from_millis(600));
    assert!(
        !events.all().iter().any(is_unverified),
        "heard 300 ms ago: echo"
    );
    let events = echo_after(latency, false, Duration::from_millis(1000));
    assert!(
        events.all().iter().any(is_unverified),
        "past the guard: an answer"
    );
}

/// Bluetooth or AirPlay: the reported latency is not trusted, 2.5 s is assumed.
#[test]
fn wireless_output_gets_a_long_echo_guard() {
    let latency = Some(Duration::from_millis(50));
    let events = echo_after(latency, true, Duration::from_millis(1500));
    assert!(!events.all().iter().any(is_unverified));
}

// --- capture span of a command (spoken answers to cards) ---------------------------------------

/// Frames on a clock of their own: 32 ms apart from `base`, one second later from frame
/// `gap_at` on (frames lost in between).
struct TimedSource {
    rx: Receiver<[f32; FRAME]>,
    base: Instant,
    n: u32,
    gap_at: Option<u32>,
}

impl AudioSource for TimedSource {
    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError> {
        Ok(self.next_frame_timed()?.map(|(f, _)| f))
    }

    fn next_frame_timed(&mut self) -> Result<Option<([f32; FRAME], Instant)>, VoiceError> {
        let Ok(frame) = self.rx.recv() else {
            return Ok(None);
        };
        let lost = self.gap_at.is_some_and(|g| self.n >= g);
        let at = self.base
            + Duration::from_millis(32) * self.n
            + if lost {
                Duration::from_secs(1)
            } else {
                Duration::ZERO
            };
        self.n += 1;
        Ok(Some((frame, at)))
    }
}

fn timed_channel(gap_at: Option<u32>) -> (Sender<[f32; FRAME]>, Box<dyn AudioSource>, Instant) {
    let (tx, rx) = unbounded();
    let base = Instant::now();
    (
        tx,
        Box::new(TimedSource {
            rx,
            base,
            n: 0,
            gap_at,
        }),
        base,
    )
}

const LEAD: u32 = 30;

/// One command after `LEAD` silent frames; its utterance's capture span.
fn command_span(gap_at: Option<u32>) -> (Option<ifa_voice::Spoken>, Instant) {
    let (tx, source, base) = timed_channel(gap_at);
    let (engine, events, _) = launch(EngineCfg::default(), source, Fakes::default());
    send_frames(&tx, &silence(LEAD as usize));
    send_command(&tx, "owner_ifa_cmd_1.wav");
    assert!(events.wait_for(WAIT, is_utterance));
    engine.shutdown();
    let spoken = events.spoken();
    assert_eq!(spoken.len(), 1);
    (spoken[0].1, base)
}

#[test]
fn spoken_span_starts_no_later_than_the_command() {
    let (spoken, base) = command_span(Some(5));
    let spoken = spoken.expect("a gap before the command: span known");
    // The command's audio begins after the lead (plus the lost second): the span starts
    // no later, and covers the whole command.
    let command_start = base + Duration::from_secs(1) + Duration::from_millis(32) * LEAD;
    assert!(
        spoken.start <= command_start + Duration::from_millis(32 * 4),
        "{spoken:?}"
    );
    assert!(spoken.end - spoken.start >= Duration::from_millis(500));
}

#[test]
fn frames_lost_within_a_command_leave_its_span_unknown() {
    // Lost in the middle of the command: the sample count would understate its start.
    let (spoken, _) = command_span(Some(LEAD + 10));
    assert_eq!(spoken, None);
}

#[test]
fn follow_up_span_starts_with_the_wake_word() {
    let (tx, source, base) = timed_channel(None);
    let (engine, events, _) = launch(
        EngineCfg::default(),
        source,
        Fakes {
            wake: Ok(WakeMatch::Wake {
                command: String::new(),
            }),
            emb_quiet: Some(unit(0)),
            ..Fakes::default()
        },
    );
    let wake = frames_of(&wav_pcm("owner_ifa_cmd_1.wav"));
    send_frames(&tx, &wake);
    send_frames(&tx, &silence(20));
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::AwaitingCommand));
    send_frames(&tx, &quieter(&frames_of(&wav_pcm("owner_ifa_cmd_2.wav"))));
    send_frames(&tx, &silence(20));
    assert!(events.wait_for(WAIT, is_utterance), "{:?}", events.all());
    engine.shutdown();
    let [(_, Some(spoken))] = events.spoken()[..] else {
        panic!("no capture span: {:?}", events.spoken());
    };
    // « Ifa » and the command are one answer: it started with the wake word, before the
    // follow-up audio was captured.
    let follow_up_start = base + Duration::from_millis(32) * (wake.len() as u32 + 20);
    assert!(
        spoken.start < follow_up_start - Duration::from_millis(500),
        "{spoken:?}"
    );
}

// --- dictation -------------------------------------------------------------------------------

#[test]
fn dictation_records_without_wake_word_or_voiceprint() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let (tx, rx) = unbounded();
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(ChannelSource(rx)),
        fake_deps(Fakes::default(), &calls),
        events.sink(),
    );
    assert!(events.wait_for(WAIT, is_state(VoiceState::Idle)));
    engine.dictation_begin().unwrap();
    let frames = frames_of(&wav_pcm("owner_ifa_cmd_1.wav"));
    send_frames(&tx, &frames);
    // Silence after it would close a segment in normal mode: still nothing is judged.
    send_frames(&tx, &vec![[0.0; FRAME]; 20]);
    assert!(events.wait_for(
        WAIT,
        |e| matches!(e, VoiceEvent::DictationLevel(l) if *l > 0.0)
    ));
    // Read by the capture thread (stamped) before the key is released.
    std::thread::sleep(Duration::from_millis(300));
    let pcm = engine.dictation_end().recv_timeout(WAIT).unwrap().unwrap();
    assert!(events.wait_for(WAIT, |e| *e == VoiceEvent::DictationLevel(0.0)));
    engine.shutdown();
    assert_eq!(pcm.len(), (frames.len() + 20) * FRAME);
    assert_eq!(calls.checks(), 0, "no wake detector on dictated audio");
    assert_eq!(calls.fed.load(Ordering::SeqCst), 0);
    assert_eq!(calls.embed.load(Ordering::SeqCst), 0, "no voiceprint check");
    assert_eq!(
        calls.transcriptions(),
        0,
        "the engine never transcribes a dictation"
    );
    assert_eq!(events.count(is_utterance), 0);
    assert_eq!(
        events.count(|e| matches!(e, VoiceEvent::State(VoiceState::Listening))),
        0
    );
}

#[test]
fn dictation_cancel_keeps_nothing() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let (tx, rx) = unbounded();
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(ChannelSource(rx)),
        fake_deps(Fakes::default(), &calls),
        events.sink(),
    );
    assert!(events.wait_for(WAIT, is_state(VoiceState::Idle)));
    engine.dictation_begin().unwrap();
    send_frames(&tx, &frames_of(&wav_pcm("owner_ifa_cmd_1.wav")));
    engine.dictation_cancel();
    assert!(engine.dictation_end().recv_timeout(WAIT).unwrap().is_err());
    // Listening resumes: the same audio after the dictation wakes Ifa as usual.
    send_frames(&tx, &frames_of(&wav_pcm("owner_ifa_cmd_1.wav")));
    send_frames(&tx, &vec![[0.0; FRAME]; 20]);
    assert!(events.wait_for(WAIT, is_utterance));
    engine.shutdown();
}

#[test]
fn dictation_is_refused_without_a_voiceprint() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let (_tx, rx) = unbounded();
    let fakes = Fakes {
        print: None,
        ..Fakes::default()
    };
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(ChannelSource(rx)),
        fake_deps(fakes, &calls),
        events.sink(),
    );
    engine.dictation_begin().unwrap();
    assert!(engine.dictation_end().recv_timeout(WAIT).unwrap().is_err());
    engine.shutdown();
}

#[test]
fn dictation_live_sink_gets_the_kept_frames() {
    let calls = Arc::new(Calls::default());
    let events = Events::default();
    let (tx, rx) = unbounded();
    let engine = VoiceEngine::start(
        EngineCfg::default(),
        Box::new(ChannelSource(rx)),
        fake_deps(Fakes::default(), &calls),
        events.sink(),
    );
    assert!(events.wait_for(WAIT, is_state(VoiceState::Idle)));
    let (live_tx, live_rx) = crossbeam_channel::bounded(1024);
    engine.dictation_begin_live(live_tx).unwrap();
    let frames = frames_of(&wav_pcm("owner_ifa_cmd_1.wav"));
    send_frames(&tx, &frames);
    std::thread::sleep(Duration::from_millis(300));
    let pcm = engine.dictation_end().recv_timeout(WAIT).unwrap().unwrap();
    engine.shutdown();
    let live: Vec<f32> = live_rx.try_iter().flatten().collect();
    assert_eq!(live, pcm, "the live sink sees exactly what is kept");
}
