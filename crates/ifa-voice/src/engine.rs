//! Moteur vocal : machine à états qui assemble la chaîne de la crate.
//!
//! # Fils
//!
//! - **capture** (`ifa-voice-capture`) : lit la source ([`AudioSource::next_frame_timed`]) et
//!   pousse les trames datées dans une file bornée (15 s ; au-delà, les plus anciennes sont
//!   jetées). Whisper ne bloque donc jamais la capture. Une erreur de la source arrête ce fil :
//!   aucune relance automatique.
//! - **moteur** (`ifa-voice`) : tout le reste, y compris le rendu de la synthèse (jamais sur le
//!   fil principal de l'app, où macOS livre les tampons). Les méthodes de [`VoiceEngine`] ne
//!   font qu'envoyer une commande : elles ne bloquent jamais l'appelant.
//!
//! # Chaîne, pour chaque trame
//!
//! 1. Référence lue à [`reference_start`]`(instant de capture)` puis annulation d'écho (au repos,
//!    sans calcul, quand rien n'est joué).
//! 2. Porte d'énergie, puis Silero seulement porte ouverte. Tant que l'annulation est active,
//!    une trame dont la sortie reste sous 1/4 (−6 dB) de l'écho prédit (micro − sortie) compte
//!    comme du silence : le résidu de la voix d'Ifa n'ouvre pas de segment.
//! 3. Segmenteur. À la fin d'un segment :
//!    - mode normal : **empreinte vocale d'abord** ([`verify_segment`], seuil
//!      [`EngineCfg::accept_threshold`], au moins [`MIN_ACCEPT_MS`](crate::MIN_ACCEPT_MS) de
//!      parole). Refus → [`VoiceEvent::Rejected`] sans rien transcrire. Sinon le détecteur de
//!      mot d'éveil, dont la commande ([`WakeMatch::Wake`]) est reprise telle quelle (pas de
//!      seconde transcription) → [`VoiceEvent::Utterance`] ;
//!    - mode parole (Ifa parle) : empreinte au seuil [`EngineCfg::stop_threshold`] (n'importe
//!      quelle voix humaine peut interrompre Ifa, voir [`STOP_THRESHOLD`]), puis détecteur en
//!      mode parole : seul [`WakeMatch::Stop`] compte → `player.stop()` et
//!      [`VoiceEvent::StopRequested`]. Rien n'est jamais transcrit comme commande. Le
//!      pré-roll des segments passe de 300 à 96 ms : avant la voix, il ne contient que du
//!      résidu d'écho, qui faisait entendre « Il va stop » sous un écho 6 dB plus fort.
//!
//! # Baisse du volume pendant la parole d'Ifa
//!
//! Quand l'utilisateur parle par-dessus Ifa, le volume de la synthèse descend à 30 % jusqu'à
//! 0,5 s de silence, puis revient à 100 %. Pour que l'écho d'Ifa ne la déclenche jamais, il faut
//! 3 trames de suite (96 ms) où Silero entend de la parole **et** où la sortie de l'annulation
//! dépasse le double (+3 dB) de l'écho prédit (micro − sortie, maximum tenu avec une décroissance
//! de 30 % par trame pour couvrir les trames où le garde-fou de l'annulation rend le micro
//! tel quel), et seulement après 1 s de lecture (filtre convergé). Le résidu d'un filtre
//! convergé est environ 15 dB sous l'écho : très loin de ce seuil.
//!
//! # Pousser-pour-parler
//!
//! Pendant [`VoiceEngine::push_to_talk`]`(true)`, toutes les trames (après annulation d'écho)
//! sont gardées, sans mot d'éveil ni segmenteur ; relâcher (ou atteindre 15 s) clôt le segment.
//! L'empreinte est vérifiée comme en mode normal, puis la commande est transcrite
//! ([`Transcriber`], amorce [`WAKE_PROMPT`]) ; un mot d'éveil dit par habitude en tête est
//! retiré. Appuyer pendant qu'Ifa parle coupe sa parole.
//!
//! # Désactivations
//!
//! - pas d'empreinte → `Disabled(NotEnrolled)` : la source n'est même pas lue (aucune
//!   acceptation par défaut) ;
//! - erreur de la source → `Disabled(MicUnavailable)`, une fois, sans relance ;
//! - modèle introuvable ([`VoiceError::ModelMissing`]) → `Disabled(ModelsMissing)`.
//!
//! Désactivé, le moteur parle encore ([`VoiceEngine::say`]).

use crate::tts::{PlayHandle, Player, RefTap, Synth};
use crate::{
    match_prefix, reference_start, verify, verify_segment, AudioSource, EchoCanceller, Embedder,
    EnergyGate, Lang, ProbSource, Segment, Segmenter, SegmenterCfg, Transcriber, VoiceError,
    Voiceprint, WakeDetector, WakeMatch, ACCEPT_THRESHOLD, AEC_TAIL_MS, FRAME, SAMPLE_RATE,
    STOP_THRESHOLD, WAKE_PROMPT,
};
use crossbeam_channel::{bounded, unbounded, Receiver, Select, Sender, TrySendError};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Trames en attente entre la capture et le moteur : 15 s (≈ 1,9 Mo).
const CAPTURE_CAPACITY: usize = 470;
/// Intervalle de vérification de la fin de lecture quand aucune trame n'arrive.
const SPEAKING_POLL: Duration = Duration::from_millis(20);
/// Gain de la synthèse quand l'utilisateur parle par-dessus Ifa.
const DUCK_GAIN: f32 = 0.3;
const NORMAL_GAIN: f32 = 1.0;
/// La sortie de l'annulation doit dépasser ce multiple de l'écho prédit (+3 dB en énergie).
const DUCK_RATIO: f32 = 2.0;
/// Trames consécutives au-dessus de l'écho pour baisser le volume (96 ms).
const DUCK_ON_FRAMES: u32 = 3;
/// Trames consécutives sans parole au-dessus de l'écho pour le rétablir (≈ 0,5 s).
const DUCK_OFF_FRAMES: u32 = 16;
/// Trames d'annulation active avant d'autoriser la baisse (≈ 1 s : filtre convergé).
const DUCK_WARMUP_FRAMES: u32 = 31;
/// Sous cette part de l'écho prédit (−6 dB), la sortie de l'annulation est du résidu d'écho.
const SPEECH_OVER_ECHO: f32 = 0.25;
/// Pré-roll des segments pendant la parole d'Ifa : ce qui précède la voix y est surtout du
/// résidu d'écho, que whisper entend comme un début de phrase (« Il va stop » pour « Fa, stop »
/// sous un écho 6 dB plus fort).
const SPEAKING_PRE_ROLL_MS: u32 = 96;
/// Décroissance par trame du maximum tenu de l'écho prédit.
const ECHO_HOLD: f32 = 0.7;

/// Pourquoi la voix est désactivée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisabledReason {
    /// Aucune empreinte vocale enregistrée.
    NotEnrolled,
    /// Micro absent, refusé ou perdu ; pas de relance automatique.
    MicUnavailable,
    /// Un modèle manque (à télécharger avec `fetch-models`).
    ModelsMissing,
}

/// État de la voix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceState {
    Disabled(DisabledReason),
    /// Écoute, rien en cours.
    Idle,
    /// Parole en cours de capture (segment ouvert ou pousser-pour-parler).
    Listening,
    /// Vérification de l'empreinte vocale.
    Verifying,
    /// Mot d'éveil et commande en cours de transcription.
    Transcribing,
    /// Ifa parle : seule l'interruption est écoutée.
    Speaking,
}

/// Événement émis par le moteur, depuis son fil.
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceEvent {
    State(VoiceState),
    /// Voix refusée par l'empreinte. Ne contient jamais de texte : rien n'est transcrit.
    Rejected {
        score: f32,
    },
    /// Commande du propriétaire, sans le mot d'éveil.
    Utterance {
        text: String,
        lang: String,
        score: f32,
    },
    /// « Fa, stop » entendu pendant qu'Ifa parlait : la lecture est coupée.
    StopRequested,
    Error(String),
}

/// Réglages du moteur.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineCfg {
    /// Seuil d'acceptation d'une commande (calibré par utilisateur, 0,50 à 0,70).
    pub accept_threshold: f32,
    /// Seuil de l'interruption pendant la parole d'Ifa.
    pub stop_threshold: f32,
    /// Langue de transcription du pousser-pour-parler (et de [`VoiceEvent::Utterance`]).
    pub lang: Lang,
    /// Voix de la synthèse (vide : voix par défaut).
    pub voice_id: String,
    pub segmenter: SegmenterCfg,
}

impl Default for EngineCfg {
    fn default() -> Self {
        Self {
            accept_threshold: ACCEPT_THRESHOLD,
            stop_threshold: STOP_THRESHOLD,
            lang: Lang::Fr,
            voice_id: String::new(),
            segmenter: SegmenterCfg::default(),
        }
    }
}

/// Énoncé confié à la sortie audio ([`PlayHandle`] pour le vrai lecteur).
pub trait Playing: Send {
    /// Joué jusqu'au bout, arrêté ou en échec.
    fn is_finished(&self) -> bool;
    fn error(&self) -> Option<VoiceError>;
}

/// Référence de l'annulation d'écho ([`RefTap`] pour le vrai lecteur).
pub trait Reference: Send {
    /// Ce qui a été joué sur la fenêtre qui commence à `at` (voir [`RefTap::pull`]).
    fn pull(&mut self, out: &mut [f32], at: Instant) -> usize;
}

/// Sortie audio du moteur ([`Player`] en production, factice dans les tests). Partagée entre
/// le moteur et [`VoiceEngine::stop_speaking`], qui coupe sans attendre le fil du moteur.
pub trait Playback: Send + Sync {
    fn play(&self, pcm: Vec<f32>) -> Box<dyn Playing>;
    fn stop(&self);
    fn set_gain(&self, gain: f32);
    /// Référence d'écho (un seul consommateur : le moteur la demande une fois).
    fn reference(&self) -> Box<dyn Reference>;
}

impl Playing for PlayHandle {
    fn is_finished(&self) -> bool {
        PlayHandle::is_finished(self)
    }
    fn error(&self) -> Option<VoiceError> {
        PlayHandle::error(self)
    }
}

impl Reference for RefTap {
    fn pull(&mut self, out: &mut [f32], at: Instant) -> usize {
        RefTap::pull(self, out, at)
    }
}

impl Playback for Player {
    fn play(&self, pcm: Vec<f32>) -> Box<dyn Playing> {
        Box::new(Player::play(self, pcm))
    }
    fn stop(&self) {
        Player::stop(self)
    }
    fn set_gain(&self, gain: f32) {
        Player::set_gain(self, gain)
    }
    fn reference(&self) -> Box<dyn Reference> {
        Box::new(Player::reference(self))
    }
}

/// Briques injectées dans le moteur (vraies ou factices).
pub struct EngineDeps {
    /// Probabilité de parole ([`Vad`](crate::Vad) en production).
    pub vad: Box<dyn ProbSource + Send>,
    pub wake: Box<dyn WakeDetector>,
    /// Empreinte vocale ([`SpeakerModel`](crate::SpeakerModel) en production).
    pub speaker: Box<dyn Embedder>,
    /// Transcription du pousser-pour-parler ([`Stt`](crate::Stt) en production).
    pub stt: Box<dyn Transcriber>,
    pub synth: Box<dyn Synth>,
    pub player: Arc<dyn Playback>,
    /// `None` : voix désactivée (`Disabled(NotEnrolled)`), jamais d'acceptation par défaut.
    pub voiceprint: Option<Voiceprint>,
}

enum Command {
    /// Texte et génération d'arrêt au moment de la demande.
    Say(String, u64),
    StopSpeaking,
    PushToTalk(bool),
    Shutdown,
}

/// Élément de la file de capture. Les trames sont l'immense majorité : elles passent par
/// valeur, sans allocation par trame.
#[allow(clippy::large_enum_variant)]
enum Captured {
    Frame([f32; FRAME], Instant),
    End,
    Failed(VoiceError),
}

/// Moteur vocal : tourne sur son propre fil jusqu'à [`shutdown`](Self::shutdown) (ou sa
/// destruction).
pub struct VoiceEngine {
    commands: Sender<Command>,
    player: Arc<dyn Playback>,
    /// Incrémenté par `stop_speaking` : annule les `say` demandés avant.
    stop_generation: Arc<AtomicU64>,
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl VoiceEngine {
    /// Démarre le moteur. `on_event` est appelé depuis le fil du moteur : il ne doit pas
    /// appeler [`shutdown`](Self::shutdown) (attente de son propre fil).
    pub fn start(
        cfg: EngineCfg,
        source: Box<dyn AudioSource>,
        deps: EngineDeps,
        on_event: impl Fn(VoiceEvent) + Send + 'static,
    ) -> Self {
        let (commands, command_rx) = unbounded();
        let stopping = Arc::new(AtomicBool::new(false));
        let stop_generation = Arc::new(AtomicU64::new(0));
        let player = Arc::clone(&deps.player);
        let frames = if deps.voiceprint.is_some() {
            Some(spawn_capture(source, Arc::clone(&stopping)))
        } else {
            // Sans empreinte, rien n'est écouté.
            drop(source);
            None
        };
        let core = Core::new(cfg, deps, Box::new(on_event), Arc::clone(&stop_generation));
        let thread = std::thread::Builder::new()
            .name("ifa-voice".into())
            .spawn(move || core.run(command_rx, frames))
            .expect("création du fil du moteur vocal");
        Self {
            commands,
            player,
            stop_generation,
            stopping,
            thread: Some(thread),
        }
    }

    /// Fait dire `text` à Ifa (rendu et lecture sur le fil du moteur ; ne bloque pas).
    pub fn say(&self, text: &str) {
        let generation = self.stop_generation.load(Ordering::Acquire);
        let _ = self
            .commands
            .send(Command::Say(text.to_string(), generation));
    }

    /// Coupe la parole d'Ifa tout de suite, y compris les `say` pas encore joués.
    pub fn stop_speaking(&self) {
        self.stop_generation.fetch_add(1, Ordering::AcqRel);
        self.player.stop();
        let _ = self.commands.send(Command::StopSpeaking);
    }

    /// Pousser-pour-parler : `true` à l'appui, `false` au relâchement.
    pub fn push_to_talk(&self, pressed: bool) {
        let _ = self.commands.send(Command::PushToTalk(pressed));
    }

    /// Arrête le moteur et la lecture. Attend la fin du traitement en cours (jusqu'à quelques
    /// secondes si whisper transcrit) : ne pas appeler depuis le fil principal de l'app.
    pub fn shutdown(self) {
        drop(self);
    }
}

impl Drop for VoiceEngine {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        self.player.stop();
        let _ = self.commands.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // Le fil de capture s'arrête de lui-même à la trame suivante.
    }
}

/// Lance le fil de capture. Il s'arrête sur `stopping`, en fin de flux ou à la première erreur
/// (transmise au moteur), sans relance.
fn spawn_capture(
    mut source: Box<dyn AudioSource>,
    stopping: Arc<AtomicBool>,
) -> Receiver<Captured> {
    let (tx, rx) = bounded(CAPTURE_CAPACITY);
    let oldest = rx.clone();
    let spawned = std::thread::Builder::new()
        .name("ifa-voice-capture".into())
        .spawn(move || {
            while !stopping.load(Ordering::Acquire) {
                let item = match source.next_frame_timed() {
                    Ok(Some((frame, at))) => Captured::Frame(frame, at),
                    Ok(None) => Captured::End,
                    Err(e) => Captured::Failed(e),
                };
                let last = !matches!(item, Captured::Frame(..));
                if !send_dropping_oldest(&tx, &oldest, item) || last {
                    break;
                }
            }
        });
    if let Err(e) = spawned {
        let (tx, rx) = bounded(1);
        let _ = tx.send(Captured::Failed(VoiceError::Audio(format!(
            "fil de capture : {e}"
        ))));
        return rx;
    }
    rx
}

/// Envoie sans bloquer : file pleine (moteur occupé), la plus ancienne trame est jetée.
fn send_dropping_oldest(
    tx: &Sender<Captured>,
    oldest: &Receiver<Captured>,
    item: Captured,
) -> bool {
    let mut item = item;
    loop {
        match tx.try_send(item) {
            Ok(()) => return true,
            Err(TrySendError::Full(back)) => {
                let _ = oldest.try_recv();
                item = back;
            }
            Err(TrySendError::Disconnected(_)) => return false,
        }
    }
}

/// Énergie moyenne d'une trame.
fn energy(x: &[f32]) -> f32 {
    x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32
}

fn lang_code(lang: Lang) -> &'static str {
    match lang {
        Lang::Fr => "fr",
        Lang::En => "en",
        Lang::Auto => "auto",
    }
}

/// Mots en minuscules (comparaison avec l'amorce recopiée par whisper).
fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Audio du pousser-pour-parler en cours.
#[derive(Default)]
struct PushToTalk {
    pcm: Vec<f32>,
    speech_samples: usize,
}

/// Baisse du volume pendant la parole d'Ifa.
#[derive(Default)]
struct Duck {
    ducked: bool,
    over: u32,
    quiet: u32,
}

/// État du fil du moteur.
struct Core {
    cfg: EngineCfg,
    vad: Box<dyn ProbSource + Send>,
    wake: Box<dyn WakeDetector>,
    speaker: Box<dyn Embedder>,
    stt: Box<dyn Transcriber>,
    synth: Box<dyn Synth>,
    player: Arc<dyn Playback>,
    print: Option<Voiceprint>,
    reference: Box<dyn Reference>,
    aec: EchoCanceller,
    gate: EnergyGate,
    gate_was_open: bool,
    segmenter: Segmenter,
    on_event: Box<dyn Fn(VoiceEvent) + Send>,
    stop_generation: Arc<AtomicU64>,
    /// Dernier état émis.
    state: Option<VoiceState>,
    /// État de repos : `Idle` ou `Disabled`.
    base: VoiceState,
    speaking: bool,
    playing: Option<Box<dyn Playing>>,
    ptt: Option<PushToTalk>,
    duck: Duck,
    /// Maximum tenu de l'énergie de l'écho prédit.
    echo_level: f32,
    /// Trames consécutives où l'annulation est active.
    aec_frames: u32,
    /// Dernière erreur émise (pas de répétition d'une erreur identique à chaque trame).
    last_error: Option<String>,
}

impl Core {
    fn new(
        cfg: EngineCfg,
        deps: EngineDeps,
        on_event: Box<dyn Fn(VoiceEvent) + Send>,
        stop_generation: Arc<AtomicU64>,
    ) -> Self {
        let base = if deps.voiceprint.is_some() {
            VoiceState::Idle
        } else {
            VoiceState::Disabled(DisabledReason::NotEnrolled)
        };
        Self {
            segmenter: Segmenter::new(cfg.segmenter),
            cfg,
            vad: deps.vad,
            wake: deps.wake,
            speaker: deps.speaker,
            stt: deps.stt,
            synth: deps.synth,
            reference: deps.player.reference(),
            player: deps.player,
            print: deps.voiceprint,
            aec: EchoCanceller::new(FRAME, AEC_TAIL_MS).expect("trame et queue non nulles"),
            gate: EnergyGate::new(),
            gate_was_open: false,
            on_event,
            stop_generation,
            state: None,
            base,
            speaking: false,
            playing: None,
            ptt: None,
            duck: Duck::default(),
            echo_level: 0.0,
            aec_frames: 0,
            last_error: None,
        }
    }

    fn run(mut self, commands: Receiver<Command>, mut frames: Option<Receiver<Captured>>) {
        self.set_state(self.base);
        let never = crossbeam_channel::never();
        loop {
            let frame_rx = frames.clone().unwrap_or_else(|| never.clone());
            let mut select = Select::new();
            let command_op = select.recv(&commands);
            select.recv(&frame_rx);
            let op = if self.playing.is_some() {
                select.select_timeout(SPEAKING_POLL).ok()
            } else {
                Some(select.select())
            };
            let captured = match op {
                Some(op) if op.index() == command_op => {
                    match op.recv(&commands) {
                        Ok(Command::Shutdown) | Err(_) => break,
                        Ok(command) => self.command(command),
                    }
                    None
                }
                Some(op) => Some(op.recv(&frame_rx)),
                None => None,
            };
            match captured {
                Some(Ok(Captured::Frame(frame, at))) => self.frame(&frame, at),
                Some(Ok(Captured::End)) => {
                    frames = None;
                    self.end_of_stream();
                }
                Some(Ok(Captured::Failed(e))) => {
                    frames = None;
                    self.source_failed(e);
                }
                Some(Err(_)) => frames = None,
                None => {}
            }
            self.poll_playback();
        }
        if self.speaking {
            self.wake.set_speaking(false);
        }
    }

    fn emit(&self, event: VoiceEvent) {
        (self.on_event)(event);
    }

    fn set_state(&mut self, state: VoiceState) {
        if self.state != Some(state) {
            self.state = Some(state);
            self.emit(VoiceEvent::State(state));
        }
    }

    /// État après un traitement : parole d'Ifa, pousser-pour-parler ou repos.
    fn rest_state(&self) -> VoiceState {
        if self.speaking {
            VoiceState::Speaking
        } else if self.ptt.is_some() {
            VoiceState::Listening
        } else {
            self.base
        }
    }

    fn settle(&mut self) {
        self.set_state(self.rest_state());
    }

    /// Une source ou des modèles manquants : plus rien n'est écouté.
    fn deaf(&self) -> bool {
        self.base != VoiceState::Idle
    }

    fn disable(&mut self, reason: DisabledReason) {
        self.base = VoiceState::Disabled(reason);
        self.ptt = None;
        self.segmenter.discard();
        self.settle();
    }

    fn report(&mut self, error: VoiceError) {
        if let VoiceError::ModelMissing(_) = error {
            self.emit(VoiceEvent::Error(error.to_string()));
            self.disable(DisabledReason::ModelsMissing);
            return;
        }
        let message = error.to_string();
        if self.last_error.as_deref() != Some(message.as_str()) {
            self.emit(VoiceEvent::Error(message.clone()));
            self.last_error = Some(message);
        }
    }

    // --- commandes ---------------------------------------------------------------------------

    fn command(&mut self, command: Command) {
        match command {
            Command::Say(text, generation) => self.say(&text, generation),
            Command::StopSpeaking => self.leave_speaking(),
            Command::PushToTalk(true) => self.press(),
            Command::PushToTalk(false) => {
                if let Some(ptt) = self.ptt.take() {
                    self.finish_push_to_talk(ptt, false);
                }
            }
            Command::Shutdown => {}
        }
    }

    fn cancelled(&self, generation: u64) -> bool {
        self.stop_generation.load(Ordering::Acquire) != generation
    }

    fn say(&mut self, text: &str, generation: u64) {
        if self.cancelled(generation) {
            return;
        }
        let pcm = match self.synth.render(text, &self.cfg.voice_id) {
            Ok(pcm) => pcm,
            Err(e) => {
                self.emit(VoiceEvent::Error(e.to_string()));
                return;
            }
        };
        // `stop_speaking` pendant le rendu : rien n'est joué.
        if self.cancelled(generation) {
            return;
        }
        self.playing = Some(self.player.play(pcm));
        if !self.speaking {
            self.speaking = true;
            self.duck = Duck::default();
            self.segmenter.set_pre_roll_ms(SPEAKING_PRE_ROLL_MS);
            self.wake.set_speaking(true);
            self.settle();
        }
    }

    fn poll_playback(&mut self) {
        if let Some(playing) = &self.playing {
            if playing.is_finished() {
                if let Some(e) = playing.error() {
                    self.emit(VoiceEvent::Error(e.to_string()));
                }
                self.leave_speaking();
            }
        }
    }

    fn leave_speaking(&mut self) {
        self.playing = None;
        if !self.speaking {
            return;
        }
        self.speaking = false;
        if self.duck.ducked {
            self.player.set_gain(NORMAL_GAIN);
        }
        self.duck = Duck::default();
        self.segmenter
            .set_pre_roll_ms(self.cfg.segmenter.pre_roll_ms);
        self.wake.set_speaking(false);
        self.settle();
    }

    fn press(&mut self) {
        if self.ptt.is_some() || self.deaf() {
            return;
        }
        self.ptt = Some(PushToTalk::default());
        self.segmenter.discard();
        if self.speaking {
            self.stop_generation.fetch_add(1, Ordering::AcqRel);
            self.player.stop();
            self.leave_speaking();
        }
        self.settle();
    }

    // --- trames ------------------------------------------------------------------------------

    fn frame(&mut self, mic: &[f32; FRAME], at: Instant) {
        let mut reference = [0.0; FRAME];
        self.reference.pull(&mut reference, reference_start(at));
        let clean = self.aec.process(mic, &reference);
        if self.deaf() || self.print.is_none() {
            return;
        }

        let predicted: f32 = mic
            .iter()
            .zip(&clean)
            .map(|(m, c)| (m - c) * (m - c))
            .sum::<f32>()
            / FRAME as f32;
        if self.aec.active() {
            self.aec_frames = self.aec_frames.saturating_add(1);
            self.echo_level = predicted.max(self.echo_level * ECHO_HOLD);
        } else {
            self.aec_frames = 0;
            self.echo_level = 0.0;
        }
        let clean_energy = energy(&clean);

        let mut prob = match self.speech_prob(&clean) {
            Ok(p) => p,
            Err(e) => {
                self.report(e);
                0.0
            }
        };
        if self.aec.active() && clean_energy < SPEECH_OVER_ECHO * self.echo_level {
            prob = 0.0;
        }
        let speech = prob >= self.cfg.segmenter.open;
        if self.speaking {
            let over = speech
                && self.aec_frames >= DUCK_WARMUP_FRAMES
                && clean_energy > DUCK_RATIO * self.echo_level;
            self.update_duck(over);
        }

        if let Some(ptt) = &mut self.ptt {
            ptt.pcm.extend_from_slice(&clean);
            if speech {
                ptt.speech_samples += FRAME;
            }
            let max = self.cfg.segmenter.max_segment_ms as usize * SAMPLE_RATE as usize / 1000;
            if ptt.pcm.len() >= max {
                let ptt = self.ptt.take().expect("pousser-pour-parler en cours");
                self.finish_push_to_talk(ptt, true);
            }
            return;
        }

        let segment = self.segmenter.push(&clean, prob);
        if !self.speaking {
            match (self.state, self.segmenter.in_speech()) {
                (Some(VoiceState::Idle), true) => self.set_state(VoiceState::Listening),
                (Some(VoiceState::Listening), false) if segment.is_none() => {
                    self.set_state(VoiceState::Idle)
                }
                _ => {}
            }
        }
        if let Some(segment) = segment {
            self.segment(segment);
        }
    }

    /// Porte d'énergie puis Silero (porte ouverte seulement).
    fn speech_prob(&mut self, frame: &[f32]) -> Result<f32, VoiceError> {
        let open = self.gate.open(frame);
        let was_open = std::mem::replace(&mut self.gate_was_open, open);
        if !open {
            return Ok(0.0);
        }
        if !was_open {
            self.vad.reset();
        }
        self.vad.prob(frame)
    }

    fn update_duck(&mut self, over: bool) {
        if over {
            self.duck.over += 1;
            self.duck.quiet = 0;
        } else {
            self.duck.over = 0;
            self.duck.quiet += 1;
        }
        if !self.duck.ducked && self.duck.over >= DUCK_ON_FRAMES {
            self.duck.ducked = true;
            self.player.set_gain(DUCK_GAIN);
        } else if self.duck.ducked && self.duck.quiet >= DUCK_OFF_FRAMES {
            self.duck.ducked = false;
            self.player.set_gain(NORMAL_GAIN);
        }
    }

    fn end_of_stream(&mut self) {
        if let Some(ptt) = self.ptt.take() {
            self.finish_push_to_talk(ptt, false);
        } else if let Some(segment) = self.segmenter.flush() {
            self.segment(segment);
        } else if self.state == Some(VoiceState::Listening) {
            self.settle();
        }
    }

    fn source_failed(&mut self, error: VoiceError) {
        self.emit(VoiceEvent::Error(error.to_string()));
        self.disable(DisabledReason::MicUnavailable);
    }

    // --- segments ----------------------------------------------------------------------------

    /// Embedding du segment ; `None` si la décision est déjà prise (trop court : refus ; erreur
    /// rapportée).
    fn embed(&mut self, pcm: &[f32]) -> Result<Vec<f32>, Option<f32>> {
        match self.speaker.embed(pcm) {
            Ok(emb) => Ok(emb),
            // Trop court pour un embedding : refusé.
            Err(VoiceError::Audio(_)) => Err(Some(0.0)),
            Err(e) => {
                self.report(e);
                Err(None)
            }
        }
    }

    /// Vérifie l'empreinte d'une commande : `Some(score)` si acceptée, sinon `Rejected` est
    /// émis (ou l'erreur rapportée).
    fn accept(&mut self, segment: &Segment) -> Option<f32> {
        self.set_state(VoiceState::Verifying);
        let print = self.print.clone()?;
        let (ok, score) = match self.embed(&segment.pcm) {
            Ok(emb) => verify_segment(&print, &emb, segment.speech_ms, self.cfg.accept_threshold),
            Err(Some(score)) => (false, score),
            Err(None) => return None,
        };
        if !ok {
            self.emit(VoiceEvent::Rejected { score });
            return None;
        }
        Some(score)
    }

    fn segment(&mut self, segment: Segment) {
        if self.speaking {
            self.stop_check(&segment);
            return;
        }
        if let Some(score) = self.accept(&segment) {
            self.set_state(VoiceState::Transcribing);
            match self.wake.check(&segment) {
                Ok(WakeMatch::Wake { command }) if !command.trim().is_empty() => {
                    self.last_error = None;
                    self.emit(VoiceEvent::Utterance {
                        text: command,
                        lang: lang_code(self.cfg.lang).into(),
                        score,
                    });
                }
                Ok(_) => self.last_error = None,
                Err(e) => self.report(e),
            }
        }
        self.settle();
    }

    /// Mode parole : n'importe quelle voix humaine (seuil d'interruption) qui dit « Fa, stop »
    /// coupe Ifa.
    fn stop_check(&mut self, segment: &Segment) {
        let Some(print) = self.print.clone() else {
            return;
        };
        let Ok(emb) = self.embed(&segment.pcm) else {
            return;
        };
        if !verify(&print, &emb, self.cfg.stop_threshold).0 {
            return;
        }
        match self.wake.check(segment) {
            Ok(WakeMatch::Stop) => {
                self.player.stop();
                self.emit(VoiceEvent::StopRequested);
                self.leave_speaking();
            }
            Ok(_) => {}
            Err(e) => self.report(e),
        }
    }

    fn finish_push_to_talk(&mut self, ptt: PushToTalk, truncated: bool) {
        let segment = Segment {
            speech_ms: ptt.speech_samples as u64 * 1000 / u64::from(SAMPLE_RATE),
            pcm: ptt.pcm,
            start_ms: 0,
            truncated,
        };
        if let Some(score) = self.accept(&segment) {
            self.set_state(VoiceState::Transcribing);
            match self
                .stt
                .transcribe(&segment.pcm, self.cfg.lang, Some(WAKE_PROMPT))
            {
                Ok(text) => {
                    self.last_error = None;
                    let text = match match_prefix(&text, false) {
                        WakeMatch::Wake { command } => command,
                        _ if words(&text) == words(WAKE_PROMPT) => String::new(),
                        _ => text.trim().to_string(),
                    };
                    if !text.is_empty() {
                        self.emit(VoiceEvent::Utterance {
                            text,
                            lang: lang_code(self.cfg.lang).into(),
                            score,
                        });
                    }
                }
                Err(e) => self.report(e),
            }
        }
        self.settle();
    }
}
