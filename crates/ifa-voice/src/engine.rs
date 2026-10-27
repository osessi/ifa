//! Moteur vocal : machine à états qui assemble la chaîne de la crate.
//!
//! # Fils
//!
//! - **capture** (`ifa-voice-capture`) : lit la source ([`AudioSource::next_frame_timed`]) et
//!   pousse les trames datées dans une file bornée (15 s ; au-delà, les plus anciennes sont
//!   jetées). Whisper ne bloque donc jamais la capture. Une erreur de la source arrête ce fil :
//!   aucune relance automatique. Dès que la voix est désactivée, ce fil s'arrête aussi : le
//!   micro n'est plus lu.
//! - **moteur** (`ifa-voice`) : tout le reste, y compris le rendu de la synthèse (jamais sur le
//!   fil principal de l'app, où macOS livre les tampons). Les méthodes de [`VoiceEngine`] ne
//!   font qu'envoyer une commande et ne bloquent pas l'appelant, sauf
//!   [`shutdown`](VoiceEngine::shutdown).
//!
//! # Chaîne, pour chaque trame
//!
//! 1. Référence lue à [`reference_start`]`(instant de capture)` puis annulation d'écho (au repos,
//!    sans calcul, quand rien n'est joué).
//! 2. Porte d'énergie, puis Silero seulement porte ouverte. Tant que l'annulation est active,
//!    une trame dont la sortie reste sous 1/4 (−6 dB) de l'écho prédit (micro − sortie) compte
//!    comme du silence : le résidu de la voix d'Ifa n'ouvre pas de segment.
//! 3. Segmenteur. Le mode d'un segment est celui de son ouverture : un segment encore ouvert
//!    quand Ifa commence ou cesse de parler est abandonné. À la fin d'un segment :
//!    - mode normal : **empreinte vocale d'abord** ([`verify_segment`], seuil
//!      [`EngineCfg::accept_threshold`], au moins [`MIN_ACCEPT_MS`](crate::MIN_ACCEPT_MS) de
//!      parole) ; puis tout l'audio du segment (celui que whisper transcrira) est jugé par
//!      fenêtres de 1 s de sa voix (trames au-dessus d'un seuil absolu tiré du bruit de fond,
//!      figé à l'ouverture du segment, mises bout à bout ; pas de 0,5 s, fenêtres calées sur la
//!      fin et sur celle de chaque énoncé joint), chacune au seuil des fenêtres ([`EngineCfg::window_threshold`]), pour qu'une
//!      autre voix, même plus faible ou hachée, ne puisse pas dicter la commande après le début
//!      d'une phrase du propriétaire dit d'un trait (de même en pousser-pour-parler) ; moins de
//!      1 s de voix : jugée entière au seuil que permet sa durée. Une transcription plus
//!      longue que ce que la voix jugée peut porter (4 mots par seconde, plus un) est refusée
//!      après coup (de même en pousser-pour-parler et pour une suite). Refus →
//!      [`VoiceEvent::Rejected`] sans rien transcrire. Sinon le détecteur de
//!      mot d'éveil, dont la commande ([`WakeMatch::Wake`]) est reprise telle quelle (pas de
//!      seconde transcription) → [`VoiceEvent::Utterance`]. « Ifa » seul ouvre une fenêtre de
//!      suite ([`EngineCfg::follow_up`]) ;
//!    - mode normal with a wake-first detector ([`WakeDetector::before_speaker`], `OwwWake`):
//!      the detector runs first and nothing is embedded unless it hears the wake word alone
//!      (pause rule); « Ifa » then opens the follow-up window, where the voice is verified on
//!      « Ifa » + command and on the command alone. The detector is fed every frame the
//!      segmenter receives ([`WakeDetector::feed`]), restarted after a gap (deaf, push-to-talk)
//!      and stopped at the end of the source;
//!    - mode parole (Ifa parle) : empreinte au seuil [`EngineCfg::stop_threshold`] (n'importe
//!      quelle voix humaine peut interrompre Ifa, voir [`STOP_THRESHOLD`]), puis détecteur en
//!      mode parole : seul [`WakeMatch::Stop`] compte → `player.stop()`, les phrases en attente
//!      sont annulées et [`VoiceEvent::StopRequested`] est émis. Rien n'est jamais transcrit
//!      comme commande. Le pré-roll des segments passe de 300 à 96 ms : avant la voix, il ne
//!      contient que du résidu d'écho, qui faisait entendre « Il va stop » sous un écho 6 dB
//!      plus fort.
//!
//! # Écho avant convergence
//!
//! Tant que le filtre d'annulation n'a pas convergé ([`EchoCanceller::converged`], la première
//! seconde ou deux de la première réponse), la voix d'Ifa revient presque intacte et forme des
//! segments intelligibles. L'état de convergence est gardé d'une réponse à l'autre. Un
//! « stop » entendu dans un segment ouvert avant convergence est ignoré si la phrase en cours
//! de lecture contient elle-même le vocabulaire de l'interruption ([`contains_stop`]) : c'est
//! alors l'écho d'Ifa, pas l'utilisateur.
//!
//! # Parole d'Ifa
//!
//! [`VoiceEngine::say`] découpe le texte en phrases. Chaque phrase est rendue puis jouée, et le
//! moteur revient à sa boucle avant la suivante (la référence d'écho et les interruptions sont
//! traitées entre deux rendus). La phrase suivante n'est rendue que lorsqu'il reste moins de
//! 1,5 s à jouer.
//!
//! # Baisse du volume pendant la parole d'Ifa
//!
//! Quand l'utilisateur parle par-dessus Ifa, le volume de la synthèse descend à 30 % jusqu'à
//! 0,5 s de silence, puis revient à 100 %. Pour que l'écho d'Ifa ne la déclenche jamais, il faut
//! 3 trames de suite (96 ms) où Silero entend de la parole **et** où la sortie de l'annulation
//! dépasse le double (+3 dB) de l'écho prédit (micro − sortie, maximum tenu avec une décroissance
//! de 30 % par trame pour couvrir les trames où le garde-fou de l'annulation rend le micro
//! tel quel), et seulement une fois le filtre convergé. Le résidu d'un filtre convergé est
//! environ 15 dB sous l'écho : très loin de ce seuil.
//!
//! # Pousser-pour-parler et fenêtre de suite
//!
//! Pendant [`VoiceEngine::push_to_talk`]`(true)`, toutes les trames (après annulation d'écho)
//! sont gardées, sans mot d'éveil ni segmenteur ; relâcher (ou atteindre 15 s) clôt le segment.
//! L'empreinte est vérifiée comme en mode normal, puis la commande est transcrite
//! ([`Transcriber`], amorce [`WAKE_PROMPT`]) ; un mot d'éveil dit par habitude en tête est
//! retiré, une interruption (« Fa, stop ») ne donne rien. Appuyer pendant qu'Ifa parle coupe
//! sa parole ; un `say` reçu pendant l'appui attend le relâchement.
//!
//! Après « Ifa » seul ([`VoiceEvent::AwaitingCommand`]), le prochain segment qui commence avant
//! la fin de la fenêtre est traité comme un pousser-pour-parler. L'empreinte est vérifiée sur
//! « Ifa » et la suite mis bout à bout (paroles additionnées, seuil d'acceptation) **et** sur
//! la suite seule : sous 1 s d'audio, entière au seuil que permet sa durée (refusée sous
//! 0,75 s, [`EngineCfg::follow_up_floor`] jusqu'à 1 s) ; au-delà, sa voix comme un segment
//! (fenêtres de 1 s, ou entière au même seuil s'il y en a moins de 1 s : « oui », « Fa,
//! stop »). Une autre voix ne peut pas dicter la commande après le « Ifa » du propriétaire. Le
//! tout est ensuite transcrit. Un `say` ou un appui annule la fenêtre ; à son expiration,
//! retour au repos.
//!
//! [`VoiceEngine::say_then_listen`] opens the same window once its last sentence has played.
//! With no "Ifa" segment to join, the answer is judged alone like a push-to-talk command
//! (voiceprint, then transcription); under 1 s of voice, only a closed-set answer
//! ([`CLOSED_ANSWERS`](crate::CLOSED_ANSWERS)) passes, as [`VoiceEvent::UnverifiedAnswer`].
//! "Fa, stop" in it gives nothing and the stop button closes it.
//!
//! # Désactivations
//!
//! - pas d'empreinte → `Disabled(NotEnrolled)` : la source n'est même pas lue (aucune
//!   acceptation par défaut) ;
//! - erreur de la source → `Disabled(MicUnavailable)`, une fois, sans relance ;
//! - modèle introuvable ([`VoiceError::ModelMissing`]) → `Disabled(ModelsMissing)`.
//!
//! Désactivé, le moteur ne lit plus la source, libère les modèles de transcription et parle
//! encore ([`VoiceEngine::say`]).
//!
//! # Mémoire
//!
//! Au repos, les modèles de transcription inutilisés depuis [`EngineCfg::idle_unload`] sont
//! libérés ([`Transcriber::unload_if_idle`], [`WakeDetector::unload_if_idle`]), jamais pendant
//! un segment, la parole d'Ifa, un pousser-pour-parler ou une fenêtre de suite.

use crate::tts::{PlayHandle, Player, RefTap, Synth};
use crate::wake::after_wake_word;
use crate::{
    contains_stop, match_prefix, reference_start, stt, verify, verify_segment, AudioSource,
    EchoCanceller, Embedder, EnergyGate, Lang, ProbSource, Segment, Segmenter, SegmenterCfg,
    Transcriber, VoiceError, Voiceprint, WakeDetector, WakeMatch, ACCEPT_THRESHOLD, AEC_TAIL_MS,
    FOLLOW_UP_FLOOR, FOLLOW_UP_MIN_SAMPLES, FRAME, MIN_EMBED_SAMPLES, SAMPLE_RATE, STOP_THRESHOLD,
    WAKE_PROMPT, WINDOW_THRESHOLD,
};
use crossbeam_channel::{bounded, unbounded, Receiver, Select, Sender, TrySendError};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Trames en attente entre la capture et le moteur : 15 s (470 × 2 Kio ≈ 1 Mo).
const CAPTURE_CAPACITY: usize = 470;
/// After a reply, segments captured sooner than this after its last sample is heard are Ifa's
/// own echo tail.
const ECHO_GUARD: Duration = Duration::from_millis(500);
/// Output latency assumed when the player cannot tell it.
const UNKNOWN_LATENCY: Duration = Duration::from_millis(300);
/// Output latency assumed for Bluetooth and AirPlay, whose reported latency is not trusted.
const WIRELESS_LATENCY: Duration = Duration::from_millis(2500);
/// Least speech for a short answer in a reply window.
const MIN_ANSWER_MS: u64 = 200;
/// Intervalle de vérification de la lecture quand aucune trame n'arrive.
const SPEAKING_POLL: Duration = Duration::from_millis(20);
/// Plafond de l'intervalle d'entretien (libération des modèles inutilisés).
const HOUSEKEEPING: Duration = Duration::from_secs(30);
/// La phrase suivante est rendue quand il reste moins que cela à jouer.
const RENDER_AHEAD: Duration = Duration::from_millis(1500);
/// Gain de la synthèse quand l'utilisateur parle par-dessus Ifa.
const DUCK_GAIN: f32 = 0.3;
const NORMAL_GAIN: f32 = 1.0;
/// La sortie de l'annulation doit dépasser ce multiple de l'écho prédit (+3 dB en énergie).
const DUCK_RATIO: f32 = 2.0;
/// Trames consécutives au-dessus de l'écho pour baisser le volume (96 ms).
const DUCK_ON_FRAMES: u32 = 3;
/// Trames consécutives sans parole au-dessus de l'écho pour le rétablir (≈ 0,5 s).
const DUCK_OFF_FRAMES: u32 = 16;
/// Sous cette part de l'écho prédit (−6 dB), la sortie de l'annulation est du résidu d'écho.
const SPEECH_OVER_ECHO: f32 = 0.25;
/// Pré-roll des segments pendant la parole d'Ifa : ce qui précède la voix y est surtout du
/// résidu d'écho, que whisper entend comme un début de phrase (« Il va stop » pour « Fa, stop »
/// sous un écho 6 dB plus fort).
const SPEAKING_PRE_ROLL_MS: u32 = 96;
/// Audio à partir duquel une voix jugée seule l'est au seuil des fenêtres (1 s) ; de
/// [`FOLLOW_UP_MIN_SAMPLES`] à cette durée, au plancher [`FOLLOW_UP_FLOOR`] (mesures :
/// `tests/speaker.rs`, `follow_up_floor_separates_short_chunks`).
const FULL_CHECK_SAMPLES: usize = SAMPLE_RATE as usize;
/// Fenêtres jugées seules : 1 s (seuil des fenêtres, [`WINDOW_THRESHOLD`] par défaut), pas de 0,5 s, la dernière calée sur la
/// fin ; toute partie voisée de 0,5 s tient dans une fenêtre. Elles découpent la **voix** de
/// tout l'audio transcrit (segment brut, pousser-pour-parler, suite), voir [`voice_groups`].
/// Mesuré sur des morceaux de 1 s : propriétaire min 0,647, autre voix max 0,445. Avec des
/// fenêtres de 1,5 s, une commande de 1,3 s d'une autre voix après « Ifa, ouvre mes » du
/// propriétaire n'était refusée qu'à 0,596 ; à 1 s, à 0,375.
pub(crate) const WINDOW_SAMPLES: usize = SAMPLE_RATE as usize;
const WINDOW_HOP_SAMPLES: usize = SAMPLE_RATE as usize / 2;
/// Débit de parole maximal admis (mots par seconde de voix jugée, généreux) : une transcription
/// plus longue que ce que la voix jugée peut porter (plus de ⌈s × 4⌉ + 1 mots) est refusée,
/// car elle vient alors en partie d'un audio sous le seuil de voisement, que l'empreinte n'a
/// pas jugé.
const MAX_WORDS_PER_SECOND: f32 = 4.0;
/// Trames non voisées consécutives (256 ms, la clôture d'un segment) qui séparent deux énoncés
/// dans [`voice_groups`].
const PAUSE_FRAMES: usize = 8;
/// Décroissance par trame du maximum tenu de l'écho prédit.
const ECHO_HOLD: f32 = 0.7;
/// Frames per [`VoiceEvent::Level`] (64 ms: about 16 per second).
const LEVEL_FRAMES: u32 = 2;
/// Longest dictation kept (10 min, about 38 MB); later frames are dropped.
const DICTATION_MAX_SAMPLES: usize = 600 * SAMPLE_RATE as usize;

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
    /// Parole en cours de capture (segment ouvert, pousser-pour-parler ou fenêtre de suite).
    Listening,
    /// Vérification de l'empreinte vocale.
    Verifying,
    /// Mot d'éveil et commande en cours de transcription.
    Transcribing,
    /// Ifa parle : seule l'interruption est écoutée.
    Speaking,
}

/// The capture span of a command's audio, on the capture clock: `start` no later than the
/// owner started speaking (the segment's first sample), `end` when its last frame was captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spoken {
    pub start: Instant,
    pub end: Instant,
}

/// Taken off a command's reconstructed start: it errs earlier (two frames).
const SPOKEN_MARGIN: Duration = Duration::from_millis(64);
/// Capture times further apart than a frame plus this: frames were lost in between.
const CAPTURE_GAP: Duration = Duration::from_millis(48);
/// One frame of audio.
const FRAME_TIME: Duration = Duration::from_micros(FRAME as u64 * 1_000_000 / SAMPLE_RATE as u64);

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
        /// When the audio that carried it was captured (`None`: unknown).
        spoken: Option<Spoken>,
    },
    /// « Ifa » seul : la commande est attendue pendant [`EngineCfg::follow_up`].
    AwaitingCommand,
    /// Under 1 s of voice in the window after Ifa's question: one of
    /// [`CLOSED_ANSWERS`](crate::CLOSED_ANSWERS), not checked against the voiceprint (too
    /// short). Only for the pending reminder's own actions.
    UnverifiedAnswer {
        text: String,
        lang: String,
    },
    /// « Fa, stop » entendu pendant qu'Ifa parlait : la lecture est coupée.
    StopRequested,
    Error(String),
    /// Voice level 0..1 ([`EngineCfg::meter`]): the owner's microphone while listening, Ifa's
    /// speech while speaking; one `0.0` when that ends.
    Level(f32),
    /// Microphone level 0..1 while a dictation records (about 16 per second); one `0.0` when
    /// it ends.
    DictationLevel(f32),
    /// Ifa was listening for the owner (after « Ifa », a tap, push-to-talk, or its own
    /// question) and no command came out of it: the owner is told why. Never carries text.
    NotHeard(NotHeardReason),
}

/// Why a command Ifa listened for gave nothing ([`VoiceEvent::NotHeard`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotHeardReason {
    /// The voiceprint refused the voice.
    Voice,
    /// The voice passed but nothing usable was transcribed.
    Empty,
    /// The window after « Ifa » or a tap closed without speech.
    Silence,
    /// A model failed while handling it.
    Failed,
}

/// What came out of a command Ifa listened for (see [`Core::invited`]).
#[derive(Debug, Default, Clone, Copy)]
struct Outcome {
    rejected: bool,
    passed: bool,
    failed: bool,
}

/// Réglages du moteur.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineCfg {
    /// Seuil d'acceptation d'une commande (calibré par utilisateur, 0,50 à 0,70).
    pub accept_threshold: f32,
    /// Seuil de l'interruption pendant la parole d'Ifa.
    pub stop_threshold: f32,
    /// Langue de transcription des commandes hors mot d'éveil (et de
    /// [`VoiceEvent::Utterance`]).
    pub lang: Lang,
    /// Voix de la synthèse (vide : voix par défaut).
    pub voice_id: String,
    pub segmenter: SegmenterCfg,
    /// Durée d'attente de la commande après « Ifa » seul.
    pub follow_up: Duration,
    /// Follow-up window after a short « Ifa » not verified on arrival (wake-first detector,
    /// under 0.75 s of voice): its voice is never judged alone, so the window is kept short.
    pub short_follow_up: Duration,
    /// Seuil d'une voix jugée seule sur 0,75 à 1 s d'audio (calibré par utilisateur, défaut
    /// [`FOLLOW_UP_FLOOR`]).
    pub follow_up_floor: f32,
    /// Threshold of each 1 s window of a command's voice (calibrated per user, default
    /// [`WINDOW_THRESHOLD`]).
    pub window_threshold: f32,
    /// Inactivité après laquelle les modèles de transcription sont libérés.
    pub idle_unload: Duration,
    /// Emits [`VoiceEvent::Level`] (the orb's living contour).
    pub meter: bool,
}

impl Default for EngineCfg {
    fn default() -> Self {
        Self {
            accept_threshold: ACCEPT_THRESHOLD,
            stop_threshold: STOP_THRESHOLD,
            lang: Lang::Fr,
            voice_id: String::new(),
            segmenter: SegmenterCfg::default(),
            follow_up: Duration::from_secs(6),
            short_follow_up: Duration::from_secs(3),
            follow_up_floor: FOLLOW_UP_FLOOR,
            window_threshold: WINDOW_THRESHOLD,
            idle_unload: stt::DEFAULT_IDLE,
            meter: false,
        }
    }
}

/// Énoncé confié à la sortie audio ([`PlayHandle`] pour le vrai lecteur).
pub trait Playing: Send {
    /// Joué jusqu'au bout, arrêté ou en échec.
    fn is_finished(&self) -> bool;
    fn error(&self) -> Option<VoiceError>;
    /// When its last sample is heard (written, plus the output latency), once finished;
    /// `None` if unknown.
    fn ends_at(&self) -> Option<Instant> {
        None
    }
}

/// Référence de l'annulation d'écho ([`RefTap`] pour le vrai lecteur).
pub trait Reference: Send {
    /// Ce qui a été joué sur la fenêtre qui commence à `at` (voir [`RefTap::pull`]).
    fn pull(&mut self, out: &mut [f32], at: Instant) -> usize;
}

/// Sortie audio du moteur ([`Player`] en production, factice dans les tests). Partagée entre
/// le moteur et [`VoiceEngine::stop_speaking`], qui coupe sans attendre le fil du moteur.
pub trait Playback: Send + Sync {
    /// Joue après les énoncés déjà en file.
    fn play(&self, pcm: Vec<f32>) -> Box<dyn Playing>;
    /// Coupe l'énoncé en cours et vide la file.
    fn stop(&self);
    fn set_gain(&self, gain: f32);
    /// Référence d'écho (un seul consommateur : le moteur la demande une fois).
    fn reference(&self) -> Box<dyn Reference>;
    /// Bluetooth or AirPlay output, whose real latency is not reported reliably.
    fn wireless(&self) -> bool {
        false
    }
}

impl Playing for PlayHandle {
    fn is_finished(&self) -> bool {
        PlayHandle::is_finished(self)
    }
    fn error(&self) -> Option<VoiceError> {
        PlayHandle::error(self)
    }
    fn ends_at(&self) -> Option<Instant> {
        PlayHandle::ends_at(self)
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
    fn wireless(&self) -> bool {
        crate::tts::output_is_wireless()
    }
}

/// Briques injectées dans le moteur (vraies ou factices).
pub struct EngineDeps {
    /// Probabilité de parole ([`Vad`](crate::Vad) en production).
    pub vad: Box<dyn ProbSource + Send>,
    pub wake: Box<dyn WakeDetector>,
    /// Empreinte vocale ([`SpeakerModel`](crate::SpeakerModel) en production).
    pub speaker: Box<dyn Embedder>,
    /// Transcription des commandes hors mot d'éveil ([`Stt`](crate::Stt) en production).
    pub stt: Box<dyn Transcriber>,
    pub synth: Box<dyn Synth>,
    pub player: Arc<dyn Playback>,
    /// `None` : voix désactivée (`Disabled(NotEnrolled)`), jamais d'acceptation par défaut.
    pub voiceprint: Option<Voiceprint>,
    /// Called on the engine thread with every captured frame after echo cancellation, also
    /// while Ifa speaks (the tap detector); never while listening is off. Must not block.
    pub on_frame: Option<FrameHook>,
}

/// See [`EngineDeps::on_frame`].
pub type FrameHook = Box<dyn FnMut(&[f32; FRAME], Instant) + Send>;

/// Last check before a reply's follow-up window opens (the core's quiet-moment probe); runs on
/// the engine thread, may block briefly.
pub type ListenCheck = Box<dyn FnOnce() -> bool + Send>;

enum Command {
    /// Texte, génération d'arrêt au moment de la demande, et écoute après la dernière phrase
    /// (si le contrôle l'accepte alors).
    Say(String, u64, Option<ListenCheck>),
    StopSpeaking,
    PushToTalk(bool),
    Listen,
    /// With a live sink: each kept frame is also sent there (dropped when it is full).
    DictationBegin(Option<Sender<Vec<f32>>>),
    /// When the owner ended it, and where its audio goes.
    DictationEnd(Instant, DictationReply),
    DictationCancel,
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
    /// Incrémenté à chaque interruption : annule les `say` demandés avant.
    stop_generation: Arc<AtomicU64>,
    /// Arrête le fil de capture (destruction du moteur ou voix désactivée).
    capture_stop: Arc<AtomicBool>,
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
        let capture_stop = Arc::new(AtomicBool::new(false));
        let stop_generation = Arc::new(AtomicU64::new(0));
        let player = Arc::clone(&deps.player);
        let frames = if deps.voiceprint.is_some() {
            Some(spawn_capture(source, Arc::clone(&capture_stop)))
        } else {
            // Sans empreinte, rien n'est écouté.
            drop(source);
            None
        };
        let core = Core::new(
            cfg,
            deps,
            Box::new(on_event),
            Arc::clone(&stop_generation),
            Arc::clone(&capture_stop),
        );
        let thread = std::thread::Builder::new()
            .name("ifa-voice".into())
            .spawn(move || core.run(command_rx, frames))
            .expect("création du fil du moteur vocal");
        Self {
            commands,
            player,
            stop_generation,
            capture_stop,
            thread: Some(thread),
        }
    }

    /// Fait dire `text` à Ifa, phrase par phrase (rendu et lecture sur le fil du moteur ; ne
    /// bloque pas).
    pub fn say(&self, text: &str) {
        self.send_say(text, None);
    }

    /// Like [`say`](Self::say), then opens the follow-up window ([`EngineCfg::follow_up`]) once
    /// the last sentence has played, as after "Ifa" alone: the answer needs no wake word but is
    /// still checked against the voiceprint. `check` runs right before the window would open
    /// and can keep it closed. A later `say` replaces the request (one window at most); an
    /// interruption cancels it; a deaf engine ignores it.
    pub fn say_then_listen(&self, text: &str, check: impl FnOnce() -> bool + Send + 'static) {
        self.send_say(text, Some(Box::new(check)));
    }

    fn send_say(&self, text: &str, listen_after: Option<ListenCheck>) {
        let generation = self.stop_generation.load(Ordering::Acquire);
        let _ = self
            .commands
            .send(Command::Say(text.to_string(), generation, listen_after));
    }

    /// Coupe la parole d'Ifa tout de suite, y compris les phrases pas encore jouées.
    pub fn stop_speaking(&self) {
        self.stop_generation.fetch_add(1, Ordering::AcqRel);
        self.player.stop();
        let _ = self.commands.send(Command::StopSpeaking);
    }

    /// Pousser-pour-parler : `true` à l'appui, `false` au relâchement.
    pub fn push_to_talk(&self, pressed: bool) {
        let _ = self.commands.send(Command::PushToTalk(pressed));
    }

    /// Opens the follow-up window as after « Ifa » alone (a tap bound to listening): the
    /// command needs no wake word but its voice is still checked against the voiceprint, and
    /// [`VoiceEvent::AwaitingCommand`] is emitted. Ifa's speech is cut first; a deaf engine
    /// or a held push-to-talk ignores it.
    pub fn listen_now(&self) {
        let _ = self.commands.send(Command::Listen);
    }

    /// Starts recording a dictation (see [`VoiceEvent::DictationLevel`]): the cleaned frames
    /// from now until [`dictation_end`](Self::dictation_end), without wake word, voiceprint or
    /// command. Never blocks. `Err` only when the engine has stopped.
    pub fn dictation_begin(&self) -> Result<(), VoiceError> {
        self.begin_dictation(None)
    }

    /// [`dictation_begin`](Self::dictation_begin), each kept frame also sent to `live` as it is
    /// captured (live text); a full sink drops frames, never the recording.
    pub fn dictation_begin_live(&self, live: Sender<Vec<f32>>) -> Result<(), VoiceError> {
        self.begin_dictation(Some(live))
    }

    fn begin_dictation(&self, live: Option<Sender<Vec<f32>>>) -> Result<(), VoiceError> {
        self.commands
            .send(Command::DictationBegin(live))
            .map_err(|_| VoiceError::Audio("moteur vocal arrêté".into()))
    }

    /// Ends the dictation; the receiver gets its 16 kHz audio once the engine thread reaches
    /// the request (it may be finishing a transcription), or an error when nothing could be
    /// recorded (deaf engine, push-to-talk held, no dictation, engine stopped).
    pub fn dictation_end(&self) -> Receiver<Result<Vec<f32>, VoiceError>> {
        let (tx, rx) = bounded(1);
        let _ = self
            .commands
            .send(Command::DictationEnd(Instant::now(), tx));
        rx
    }

    /// Drops the dictation in progress (Esc).
    pub fn dictation_cancel(&self) {
        let _ = self.commands.send(Command::DictationCancel);
    }

    /// Arrête le moteur et la lecture. Attend la fin du traitement en cours (jusqu'à quelques
    /// secondes si whisper transcrit) : ne pas appeler depuis le fil principal de l'app.
    pub fn shutdown(self) {
        #[cfg(target_os = "macos")]
        debug_assert!(
            !objc2_foundation::NSThread::isMainThread_class(),
            "VoiceEngine::shutdown bloque : ne pas l'appeler depuis le fil principal"
        );
        drop(self);
    }
}

impl Drop for VoiceEngine {
    fn drop(&mut self) {
        self.capture_stop.store(true, Ordering::Release);
        self.player.stop();
        let _ = self.commands.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // Le fil de capture s'arrête de lui-même à la trame suivante.
    }
}

/// Lance le fil de capture. Il s'arrête sur `stop`, en fin de flux ou à la première erreur
/// (transmise au moteur), sans relance.
fn spawn_capture(mut source: Box<dyn AudioSource>, stop: Arc<AtomicBool>) -> Receiver<Captured> {
    let (tx, rx) = bounded(CAPTURE_CAPACITY);
    let oldest = rx.clone();
    let spawned = std::thread::Builder::new()
        .name("ifa-voice-capture".into())
        .spawn(move || {
            while !stop.load(Ordering::Acquire) {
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
/// 0 at −55 dBFS, 1 at −15 dBFS (a voice near the microphone, or Ifa's speech).
fn level(rms: f32) -> f32 {
    ((20.0 * rms.max(1e-9).log10() + 55.0) / 40.0).clamp(0.0, 1.0)
}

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

/// Découpe en phrases : coupure après `.`, `!`, `?` ou `…` suivis d'une espace ou de la fin
/// (« 3.5 » reste entier), ponctuation gardée, phrases vides écartées.
fn sentences(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut current = String::new();
    for (i, &c) in chars.iter().enumerate() {
        current.push(c);
        let ends = matches!(c, '.' | '!' | '?' | '…')
            && chars.get(i + 1).is_none_or(|n| n.is_whitespace());
        if ends {
            let s = current.trim();
            if !s.is_empty() {
                out.push(s.to_string());
            }
            current.clear();
        }
    }
    let s = current.trim();
    if !s.is_empty() {
        out.push(s.to_string());
    }
    out
}

/// Débuts des fenêtres jugées seules d'une voix de `len` échantillons : pas de
/// [`WINDOW_HOP_SAMPLES`], plus une dernière fenêtre calée sur la fin.
pub(crate) fn window_starts(len: usize) -> Vec<usize> {
    if len < WINDOW_SAMPLES {
        return Vec::new();
    }
    let last = len - WINDOW_SAMPLES;
    let mut starts: Vec<usize> = (0..=last).step_by(WINDOW_HOP_SAMPLES).collect();
    if starts.last() != Some(&last) {
        starts.push(last);
    }
    starts
}

/// Voix de `pcm` à juger par fenêtres : ses trames de [`FRAME`] échantillons dont le RMS dépasse
/// `floor` (seuil absolu, [`EnergyGate::voiced_threshold`]), mises bout à bout. Une voix plus
/// faible n'échappe donc pas au jugement derrière une plus forte, ni une voix hachée derrière
/// ses silences.
///
/// La voix est rendue par groupes : un énoncé (trames séparées par moins de [`PAUSE_FRAMES`]
/// non voisées) d'au moins 1 s forme son propre groupe ; les énoncés plus courts sont joints
/// aux suivants. Un reste final de moins de 1 s forme un groupe court s'il dure au moins
/// [`FOLLOW_UP_MIN_SAMPLES`] (jugé seul au plancher, comme une suite courte), sinon il est
/// joint au groupe précédent. Ainsi aucune fenêtre ne joint deux phrases séparées par une
/// pause (la fin de l'une et le début de l'autre donnaient 0,50 à 0,58 au propriétaire), sauf
/// pour juger un énoncé trop court seul ; une fenêtre est alors aussi calée sur la fin de chaque
/// énoncé joint ([`VoiceGroup::window_starts`]). Tous les groupes, sauf un reste court, durent au
/// moins 1 s, sauf s'il n'y a pas 1 s de voix en tout (un seul groupe, court).
pub(crate) fn voice_groups(pcm: &[f32], floor: f32) -> Vec<VoiceGroup> {
    let mut groups: Vec<VoiceGroup> = Vec::new();
    let mut group = VoiceGroup::default();
    let mut quiet = 0;
    for frame in pcm.chunks(FRAME) {
        if crate::gate::rms(frame) <= floor {
            quiet += 1;
            continue;
        }
        if quiet >= PAUSE_FRAMES && !group.pcm.is_empty() {
            if group.pcm.len() >= WINDOW_SAMPLES {
                groups.push(std::mem::take(&mut group));
            } else {
                group.ends.push(group.pcm.len());
            }
        }
        quiet = 0;
        group.pcm.extend_from_slice(frame);
    }
    let short = group.pcm.len() < FOLLOW_UP_MIN_SAMPLES.max(MIN_EMBED_SAMPLES);
    match groups.last_mut() {
        Some(last) if short => {
            if !group.pcm.is_empty() {
                last.ends.push(last.pcm.len());
                last.pcm.extend(group.pcm);
            }
        }
        _ if !group.pcm.is_empty() => groups.push(group),
        _ => {}
    }
    groups
}

/// Voix jugée par fenêtres ([`voice_groups`]).
#[derive(Debug, Default, PartialEq)]
pub(crate) struct VoiceGroup {
    pub(crate) pcm: Vec<f32>,
    /// Fins des énoncés joints dans le groupe (hors fin du groupe).
    pub(crate) ends: Vec<usize>,
}

impl VoiceGroup {
    /// Débuts des fenêtres de 1 s : [`window_starts`], plus une fenêtre finissant à la fin de
    /// chaque énoncé joint (au moins 1 s après le début du groupe).
    pub(crate) fn window_starts(&self) -> Vec<usize> {
        let mut starts = window_starts(self.pcm.len());
        if starts.is_empty() {
            return starts;
        }
        starts.extend(
            self.ends
                .iter()
                .filter(|&&end| end >= WINDOW_SAMPLES)
                .map(|end| end - WINDOW_SAMPLES),
        );
        starts.sort_unstable();
        starts.dedup();
        starts
    }
}

/// Audio du pousser-pour-parler en cours.
#[derive(Default)]
struct PushToTalk {
    pcm: Vec<f32>,
    speech_samples: usize,
}

/// « Ifa » seul, or a reply that listens after: the command is awaited until `deadline`.
struct FollowUp {
    deadline: Instant,
    /// A segment opening before this is Ifa's own echo tail, ignored (reply windows).
    echo_until: Instant,
    /// Segment de « Ifa », vérifié avec la suite (`None` after a reply: the answer is judged
    /// alone, like a push-to-talk command).
    wake: Option<Segment>,
    /// Was the voice of `wake` verified on arrival? (No for a wake-first detector.)
    verified: bool,
    /// After a reply: a short closed-set answer may pass unverified ([`Core::finish_answer`]).
    /// Not after [`VoiceEngine::listen_now`]: the command is judged like a push-to-talk one.
    answer: bool,
    /// Voicing floor frozen when `wake` opened ([`Core::judge_floor`]).
    floor: f32,
    /// Capture span of `wake`: the joined command started then.
    spoken: Option<Spoken>,
}

/// Contexte d'un segment, fixé à son ouverture.
#[derive(Clone, Copy)]
struct Opened {
    /// Ouvert pendant la parole d'Ifa.
    speaking: bool,
    /// Ouvert avant convergence de l'annulation d'écho.
    cold: bool,
    /// Ouvert pendant une fenêtre de suite.
    follow_up: bool,
    at: Instant,
}

/// Phrase en attente de rendu.
struct Pending {
    text: String,
    generation: u64,
}

/// Phrase confiée à la sortie.
struct InFlight {
    text: String,
    playing: Box<dyn Playing>,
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
    on_frame: Option<FrameHook>,
    reference: Box<dyn Reference>,
    aec: EchoCanceller,
    gate: EnergyGate,
    gate_was_open: bool,
    /// Seuil de voisement des fenêtres ([`EnergyGate::voiced_threshold`]), figé à l'ouverture du
    /// segment ou à l'appui du pousser-pour-parler : une voix faible qui suit ne relève pas son
    /// propre seuil en étant apprise comme bruit de fond.
    judge_floor: f32,
    segmenter: Segmenter,
    on_event: Box<dyn Fn(VoiceEvent) + Send>,
    stop_generation: Arc<AtomicU64>,
    capture_stop: Arc<AtomicBool>,
    /// Dernier état émis.
    state: Option<VoiceState>,
    /// État de repos : `Idle` ou `Disabled`.
    base: VoiceState,
    speaking: bool,
    pending: VecDeque<Pending>,
    in_flight: VecDeque<InFlight>,
    /// Fin prévue de la dernière phrase confiée à la sortie.
    ends_at: Option<Instant>,
    ptt: Option<PushToTalk>,
    follow_up: Option<FollowUp>,
    /// When the last finished sentence is heard (see [`Playing::ends_at`]).
    heard_until: Option<Instant>,
    /// Generation of the `say` that opens the follow-up window once its speech has played,
    /// and the check that must still pass then.
    listen_after: Option<(u64, ListenCheck)>,
    /// Contexte du segment ouvert.
    opened: Option<Opened>,
    duck: Duck,
    /// Maximum tenu de l'énergie de l'écho prédit.
    echo_level: f32,
    /// Dernière erreur émise (pas de répétition d'une erreur identique à chaque trame).
    last_error: Option<String>,
    /// The wake detector follows the segmenter's stream: false until the first frame and after
    /// a gap (frames not given to the segmenter), so the next frame restarts its stream.
    wake_streaming: bool,
    housekeeping: Duration,
    next_housekeeping: Instant,
    /// Level meter: frames and energy since the last [`VoiceEvent::Level`], and whether the
    /// last one sent was above zero.
    meter_frames: u32,
    meter_energy: f32,
    meter_on: bool,
    /// Capture time of the last frame received.
    last_frame_at: Option<Instant>,
    /// Capture span of the command being handled, given to its `Utterance` (then cleared).
    spoken: Option<Spoken>,
    /// Capture time of the first frame after frames were lost (the capture queue dropped its
    /// oldest, or the device skipped).
    last_gap: Option<Instant>,
    /// What the command being handled gave so far ([`Core::invited`]).
    outcome: Outcome,
    /// Dictation in progress (`dictation_begin`): cleaned audio, never woken on, never judged.
    dictation: Option<Dictation>,
}

type DictationReply = Sender<Result<Vec<f32>, VoiceError>>;

/// Frames captured before the end of a dictation may still be queued: the engine waits this
/// long past the end for them, then hands over what it has.
const DICTATION_TAIL: Duration = Duration::from_millis(300);

/// Audio of the dictation in progress; `failed` when the engine could not record it (deaf,
/// push-to-talk held, disabled meanwhile).
#[derive(Default)]
struct Dictation {
    pcm: Vec<f32>,
    failed: bool,
    meter_frames: u32,
    meter_energy: f32,
    /// Ended by the owner at this capture time; frames captured until then are still kept.
    end: Option<(Instant, DictationReply)>,
    /// Live text: every kept frame, as captured.
    live: Option<Sender<Vec<f32>>>,
}

impl Core {
    fn new(
        cfg: EngineCfg,
        deps: EngineDeps,
        on_event: Box<dyn Fn(VoiceEvent) + Send>,
        stop_generation: Arc<AtomicU64>,
        capture_stop: Arc<AtomicBool>,
    ) -> Self {
        let base = if deps.voiceprint.is_some() {
            VoiceState::Idle
        } else {
            VoiceState::Disabled(DisabledReason::NotEnrolled)
        };
        let housekeeping = (cfg.idle_unload / 4).clamp(Duration::from_millis(10), HOUSEKEEPING);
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
            on_frame: deps.on_frame,
            aec: EchoCanceller::new(FRAME, AEC_TAIL_MS).expect("trame et queue non nulles"),
            gate: EnergyGate::new(),
            gate_was_open: false,
            judge_floor: 0.0,
            on_event,
            stop_generation,
            capture_stop,
            state: None,
            base,
            speaking: false,
            pending: VecDeque::new(),
            in_flight: VecDeque::new(),
            ends_at: None,
            ptt: None,
            follow_up: None,
            listen_after: None,
            heard_until: None,
            opened: None,
            duck: Duck::default(),
            echo_level: 0.0,
            last_error: None,
            wake_streaming: false,
            housekeeping,
            next_housekeeping: Instant::now() + housekeeping,
            meter_frames: 0,
            meter_energy: 0.0,
            meter_on: false,
            last_frame_at: None,
            spoken: None,
            last_gap: None,
            dictation: None,
            outcome: Outcome::default(),
        }
    }

    fn run(mut self, commands: Receiver<Command>, mut frames: Option<Receiver<Captured>>) {
        self.set_state(self.base);
        if self.deaf() {
            self.unload_models(Duration::ZERO);
        }
        let never = crossbeam_channel::never();
        loop {
            let frame_rx = frames.clone().unwrap_or_else(|| never.clone());
            let mut select = Select::new();
            let command_op = select.recv(&commands);
            select.recv(&frame_rx);
            let op = select.select_deadline(self.next_wake_up()).ok();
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
            if self.deaf() {
                // Désactivé : le micro n'est plus lu.
                frames = None;
            }
            self.poll_playback();
            self.speak_next();
            self.expire_follow_up();
            self.expire_dictation();
            self.housekeep();
        }
        if self.speaking {
            self.wake.set_speaking(false);
        }
    }

    /// Prochain réveil sans trame ni commande : lecture à suivre, fin de la fenêtre de suite
    /// ou entretien.
    fn next_wake_up(&self) -> Instant {
        let mut at = self.next_housekeeping;
        if let Some(f) = &self.follow_up {
            at = at.min(f.deadline);
        }
        if let Some((end, _)) = self.dictation.as_ref().and_then(|d| d.end.as_ref()) {
            at = at.min(*end + DICTATION_TAIL);
        }
        if self.speaking
            || (!self.pending.is_empty() && self.ptt.is_none() && self.dictation.is_none())
        {
            at = at.min(Instant::now() + SPEAKING_POLL);
        }
        at
    }

    fn emit(&mut self, event: VoiceEvent) {
        match &event {
            VoiceEvent::Rejected { score } => {
                self.outcome.rejected = true;
                log::info!("voice: rejected (score {score:.2})");
            }
            VoiceEvent::Utterance { text, score, .. } => {
                self.outcome.passed = true;
                let chars = text.chars().count();
                log::info!("voice: utterance accepted ({chars} chars, score {score:.2})");
            }
            VoiceEvent::UnverifiedAnswer { text, .. } => {
                self.outcome.passed = true;
                let chars = text.chars().count();
                log::info!("voice: short unverified answer ({chars} chars)");
            }
            VoiceEvent::Error(_) => self.outcome.failed = true,
            VoiceEvent::NotHeard(reason) => log::info!("voice: nothing heard ({reason:?})"),
            _ => {}
        }
        (self.on_event)(event);
    }

    /// Handles a command Ifa listened for; when it gives no utterance, the owner is told why
    /// ([`VoiceEvent::NotHeard`]).
    /// `question`: the window after Ifa's own question, where a refused voice is most often
    /// the room (TV, someone else), not the owner: only « not understood » is reported there.
    fn invited(&mut self, question: bool, handle: impl FnOnce(&mut Self)) {
        self.outcome = Outcome::default();
        handle(self);
        let o = std::mem::take(&mut self.outcome);
        if o.passed || (question && o.rejected) {
            return;
        }
        let reason = if o.rejected {
            NotHeardReason::Voice
        } else if o.failed {
            NotHeardReason::Failed
        } else {
            NotHeardReason::Empty
        };
        self.emit(VoiceEvent::NotHeard(reason));
    }

    fn set_state(&mut self, state: VoiceState) {
        if self.state != Some(state) {
            self.state = Some(state);
            self.emit(VoiceEvent::State(state));
        }
    }

    /// État après un traitement : parole d'Ifa, écoute en cours ou repos.
    fn rest_state(&self) -> VoiceState {
        if self.speaking {
            VoiceState::Speaking
        } else if self.ptt.is_some() || self.follow_up.is_some() || self.opened.is_some() {
            VoiceState::Listening
        } else {
            self.base
        }
    }

    fn settle(&mut self) {
        self.set_state(self.rest_state());
    }

    /// Désactivé : plus rien n'est écouté.
    fn deaf(&self) -> bool {
        self.base != VoiceState::Idle
    }

    fn disable(&mut self, reason: DisabledReason) {
        self.base = VoiceState::Disabled(reason);
        self.capture_stop.store(true, Ordering::Release);
        self.ptt = None;
        self.follow_up = None;
        if let Some(d) = &mut self.dictation {
            *d = Dictation {
                failed: true,
                ..Dictation::default()
            };
        }
        self.drop_segment();
        self.unload_models(Duration::ZERO);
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

    // --- entretien ---------------------------------------------------------------------------

    fn unload_models(&mut self, idle: Duration) {
        self.wake.unload_if_idle(idle);
        self.stt.unload_if_idle(idle);
    }

    /// Au repos seulement : libère les modèles inutilisés depuis `idle_unload`.
    fn housekeep(&mut self) {
        let now = Instant::now();
        if now < self.next_housekeeping {
            return;
        }
        self.next_housekeeping = now + self.housekeeping;
        let resting = matches!(
            self.state,
            Some(VoiceState::Idle) | Some(VoiceState::Disabled(_))
        );
        if resting
            && self.opened.is_none()
            && !self.speaking
            && self.ptt.is_none()
            && self.follow_up.is_none()
            && self.pending.is_empty()
        {
            self.unload_models(self.cfg.idle_unload);
        }
    }

    // --- commandes ---------------------------------------------------------------------------

    fn command(&mut self, command: Command) {
        match command {
            Command::Say(text, generation, listen_after) => {
                if self.stop_generation.load(Ordering::Acquire) != generation {
                    return;
                }
                if self.follow_up.take().is_some() {
                    self.settle();
                }
                self.listen_after = listen_after.map(|check| (generation, check));
                self.pending.extend(
                    sentences(&text)
                        .into_iter()
                        .map(|text| Pending { text, generation }),
                );
            }
            Command::StopSpeaking => {
                self.interrupt();
                // The stop button also closes an open follow-up window.
                if self.follow_up.take().is_some() {
                    self.settle();
                }
            }
            Command::PushToTalk(true) => self.press(),
            Command::Listen => self.listen_now(),
            Command::PushToTalk(false) => {
                if let Some(ptt) = self.ptt.take() {
                    self.finish_push_to_talk(ptt, false);
                }
            }
            Command::DictationBegin(live) => self.dictation_begin(live),
            Command::DictationEnd(at, reply) => {
                let caught_up = self.last_frame_at.is_some_and(|t| t >= at);
                match &mut self.dictation {
                    Some(d) if !d.failed && !caught_up => d.end = Some((at, reply)),
                    _ => self.finish_dictation(Some(reply)),
                }
            }
            Command::DictationCancel => {
                if self.dictation.take().is_some() {
                    self.emit(VoiceEvent::DictationLevel(0.0));
                }
            }
            Command::Shutdown => {}
        }
    }

    fn cancelled(&self, generation: u64) -> bool {
        self.stop_generation.load(Ordering::Acquire) != generation
    }

    /// Rend et joue la phrase suivante s'il est temps (une seule par tour de boucle). Attend
    /// la fin d'un pousser-pour-parler.
    fn speak_next(&mut self) {
        if self.ptt.is_some() || self.dictation.is_some() {
            return;
        }
        while self
            .pending
            .front()
            .is_some_and(|p| self.cancelled(p.generation))
        {
            self.pending.pop_front();
        }
        let now = Instant::now();
        let soon = self
            .ends_at
            .is_none_or(|end| end.saturating_duration_since(now) < RENDER_AHEAD);
        if !self.in_flight.is_empty() && !soon {
            return;
        }
        let Some(next) = self.pending.pop_front() else {
            return;
        };
        let started = Instant::now();
        let chars = next.text.chars().count();
        let pcm = match self.synth.render(&next.text, &self.cfg.voice_id) {
            Ok(pcm) => pcm,
            Err(e) => {
                log::warn!("voice: speech not rendered ({chars} chars): {e}");
                self.emit(VoiceEvent::Error(e.to_string()));
                return;
            }
        };
        log::info!(
            "voice: speaking a sentence ({chars} chars, {} ms of audio, rendered in {} ms)",
            ms(pcm.len()),
            started.elapsed().as_millis()
        );
        // Interrompu pendant le rendu : rien n'est joué.
        if self.cancelled(next.generation) {
            return;
        }
        let now = Instant::now();
        let duration = Duration::from_secs_f64(pcm.len() as f64 / f64::from(SAMPLE_RATE));
        self.ends_at = Some(self.ends_at.map_or(now, |end| end.max(now)) + duration);
        self.in_flight.push_back(InFlight {
            text: next.text,
            playing: self.player.play(pcm),
        });
        self.enter_speaking();
    }

    fn enter_speaking(&mut self) {
        if self.speaking {
            return;
        }
        self.speaking = true;
        self.heard_until = None;
        self.duck = Duck::default();
        // Le mode d'un segment est celui de son ouverture.
        self.drop_segment();
        self.segmenter.set_pre_roll_ms(SPEAKING_PRE_ROLL_MS);
        self.wake.set_speaking(true);
        self.settle();
    }

    fn poll_playback(&mut self) {
        while let Some(front) = self.in_flight.front() {
            if !front.playing.is_finished() {
                break;
            }
            let (error, end) = (front.playing.error(), front.playing.ends_at());
            if let Some(end) = end {
                self.heard_until = Some(self.heard_until.map_or(end, |h| h.max(end)));
            }
            self.in_flight.pop_front();
            if let Some(e) = error {
                log::warn!("voice: speech playback failed: {e}");
                self.emit(VoiceEvent::Error(e.to_string()));
            }
        }
        let more = self.pending.iter().any(|p| !self.cancelled(p.generation));
        if self.speaking && self.in_flight.is_empty() && !more {
            log::info!("voice: speech finished");
            self.leave_speaking();
            if let Some((generation, check)) = self.listen_after.take() {
                if !self.cancelled(generation) && !self.deaf() && self.ptt.is_none() && check() {
                    let window = self.cfg.follow_up;
                    self.open_follow_up(None, false, window);
                }
            }
        }
    }

    /// Opens the window after « Ifa » alone (`wake`, `verified` on arrival or not) or after a
    /// reply that listens after (`None`: the answer is judged alone).
    fn open_follow_up(&mut self, wake: Option<Segment>, verified: bool, window: Duration) {
        let now = Instant::now();
        let heard = self.heard_until.take();
        // After Ifa's own speech, its echo tail (until it is really heard) must not answer
        // its question.
        let echo_until = if wake.is_some() {
            now
        } else if self.player.wireless() {
            heard.unwrap_or(now).max(now + WIRELESS_LATENCY) + ECHO_GUARD
        } else {
            heard.unwrap_or(now + UNKNOWN_LATENCY) + ECHO_GUARD
        };
        log::info!(
            "voice: listening window open for {} ms ({})",
            window.as_millis(),
            if wake.is_some() {
                "after « Ifa »"
            } else {
                "after Ifa's question"
            }
        );
        self.follow_up = Some(FollowUp {
            deadline: now + window,
            echo_until,
            answer: wake.is_none(),
            spoken: wake.as_ref().and(self.spoken),
            wake,
            verified,
            floor: self.judge_floor,
        });
        self.settle();
        self.emit(VoiceEvent::AwaitingCommand);
    }

    /// [`VoiceEngine::listen_now`]: the window of « Ifa » alone, without a wake segment.
    fn listen_now(&mut self) {
        if self.deaf() || self.ptt.is_some() {
            return;
        }
        let now = Instant::now();
        // Speech just cut: its echo tail must not become the command.
        let echo_until = if self.speaking {
            self.interrupt();
            now + UNKNOWN_LATENCY + ECHO_GUARD
        } else {
            // Nothing to skip (frames are stamped at capture, before now).
            now.checked_sub(ECHO_GUARD).unwrap_or(now)
        };
        // A segment already open is the room before the tap, not the command.
        self.drop_segment();
        self.judge_floor = self.gate.voiced_threshold();
        log::info!(
            "voice: listening window open for {} ms (tap)",
            self.cfg.follow_up.as_millis()
        );
        self.follow_up = Some(FollowUp {
            deadline: now + self.cfg.follow_up,
            echo_until,
            wake: None,
            verified: false,
            answer: false,
            spoken: None,
            floor: self.judge_floor,
        });
        self.settle();
        self.emit(VoiceEvent::AwaitingCommand);
    }

    fn leave_speaking(&mut self) {
        self.in_flight.clear();
        self.ends_at = None;
        if !self.speaking {
            return;
        }
        self.speaking = false;
        if self.duck.ducked {
            self.player.set_gain(NORMAL_GAIN);
        }
        self.duck = Duck::default();
        self.drop_segment();
        self.segmenter
            .set_pre_roll_ms(self.cfg.segmenter.pre_roll_ms);
        self.wake.set_speaking(false);
        self.settle();
    }

    /// Coupe la lecture et annule les phrases en attente, sans changer d'état.
    fn halt_playback(&mut self) {
        self.stop_generation.fetch_add(1, Ordering::AcqRel);
        self.player.stop();
        self.pending.clear();
    }

    /// Interruption de la parole d'Ifa (voix, bouton, pousser-pour-parler) : no window opens
    /// after it.
    fn interrupt(&mut self) {
        self.halt_playback();
        self.listen_after = None;
        self.leave_speaking();
    }

    /// Starts recording a dictation: the owner's key press is the act, so no wake word and no
    /// voiceprint; nothing recorded reaches the wake detector or a command. Ifa's speech is cut
    /// and an open follow-up window or segment dropped.
    fn dictation_begin(&mut self, live: Option<Sender<Vec<f32>>>) {
        // The previous one, ended but still waiting for its last frames, is handed over first.
        if self.dictation.as_ref().is_some_and(|d| d.end.is_some()) {
            self.finish_dictation(None);
        }
        let failed = self.deaf() || self.print.is_none() || self.ptt.is_some();
        self.dictation = Some(Dictation {
            failed,
            live,
            ..Dictation::default()
        });
        log::info!("voice: dictation started (recording {})", !failed);
        if failed {
            return;
        }
        self.follow_up = None;
        self.drop_segment();
        if self.speaking {
            self.interrupt();
        }
        self.settle();
    }

    /// Hands the dictation's audio over (an error when it failed) and ends it.
    fn finish_dictation(&mut self, reply: Option<DictationReply>) {
        let d = self.dictation.take();
        self.emit(VoiceEvent::DictationLevel(0.0));
        let reply = reply.or_else(|| d.as_ref().and_then(|d| d.end.as_ref()).map(|e| e.1.clone()));
        if let Some(d) = &d {
            log::info!(
                "voice: dictation ended ({:.1} s recorded, failed {})",
                d.pcm.len() as f32 / crate::SAMPLE_RATE as f32,
                d.failed
            );
        }
        if let Some(reply) = reply {
            let _ = reply.send(match d {
                Some(d) if !d.failed => Ok(d.pcm),
                _ => Err(VoiceError::Audio("dictée non enregistrée".into())),
            });
        }
    }

    /// An ended dictation whose last frames never came (capture stalled): hand over what it has.
    fn expire_dictation(&mut self) {
        let late = self
            .dictation
            .as_ref()
            .and_then(|d| d.end.as_ref())
            .is_some_and(|(at, _)| Instant::now() >= *at + DICTATION_TAIL);
        if late {
            self.finish_dictation(None);
        }
    }

    /// Keeps a dictation frame captured at `at` and meters it; the first frame captured after
    /// the owner's end finishes it.
    fn dictation_frame(&mut self, clean: &[f32], at: Instant) {
        let Some(d) = &mut self.dictation else { return };
        if d.failed {
            return;
        }
        if d.end.as_ref().is_some_and(|(end, _)| at >= *end) {
            self.finish_dictation(None);
            return;
        }
        if d.pcm.len() + clean.len() <= DICTATION_MAX_SAMPLES {
            d.pcm.extend_from_slice(clean);
            if let Some(live) = &d.live {
                let _ = live.try_send(clean.to_vec());
            }
        }
        d.meter_energy += energy(clean);
        d.meter_frames += 1;
        if d.meter_frames >= LEVEL_FRAMES {
            let rms = (d.meter_energy / d.meter_frames as f32).sqrt();
            d.meter_frames = 0;
            d.meter_energy = 0.0;
            self.emit(VoiceEvent::DictationLevel(level(rms)));
        }
    }

    fn press(&mut self) {
        if self.ptt.is_some() || self.dictation.is_some() || self.deaf() {
            return;
        }
        self.ptt = Some(PushToTalk::default());
        self.judge_floor = self.gate.voiced_threshold();
        self.follow_up = None;
        self.drop_segment();
        if self.speaking {
            self.interrupt();
        }
        self.settle();
    }

    fn expire_follow_up(&mut self) {
        let waiting_segment = self.opened.is_some_and(|o| o.follow_up);
        if self
            .follow_up
            .as_ref()
            .is_some_and(|f| Instant::now() >= f.deadline && !waiting_segment)
        {
            let expired = self.follow_up.take().expect("window checked above");
            log::info!("voice: listening window closed without speech");
            self.settle();
            // Asked to speak (« Ifa », a tap) and nothing came: say so. A question left
            // unanswered needs no comment.
            if !expired.answer {
                self.emit(VoiceEvent::NotHeard(NotHeardReason::Silence));
            }
        }
    }

    // --- trames ------------------------------------------------------------------------------

    fn frame(&mut self, mic: &[f32; FRAME], at: Instant) {
        if self
            .last_frame_at
            .is_some_and(|prev| at > prev + FRAME_TIME + CAPTURE_GAP)
        {
            self.last_gap = Some(at);
        }
        self.last_frame_at = Some(at);
        let mut reference = [0.0; FRAME];
        self.reference.pull(&mut reference, reference_start(at));
        let clean = self.aec.process(mic, &reference);
        self.meter(&clean, &reference);
        if self.deaf() || self.print.is_none() {
            self.wake_streaming = false;
            return;
        }
        if let Some(hook) = &mut self.on_frame {
            let frame: &[f32; FRAME] = clean.as_slice().try_into().expect("one frame in, one out");
            hook(frame, at);
        }
        if self.dictation.is_some() {
            self.dictation_frame(&clean, at);
            self.wake_streaming = false;
            return;
        }

        let predicted: f32 = mic
            .iter()
            .zip(&clean)
            .map(|(m, c)| (m - c) * (m - c))
            .sum::<f32>()
            / FRAME as f32;
        self.echo_level = if self.aec.active() {
            predicted.max(self.echo_level * ECHO_HOLD)
        } else {
            0.0
        };
        let clean_energy = energy(&clean);

        let mut prob = match self.speech_prob(&clean) {
            Ok(p) => p,
            Err(e) => {
                self.report(e);
                0.0
            }
        };
        if self.deaf() {
            self.wake_streaming = false;
            return;
        }
        if self.aec.active() && clean_energy < SPEECH_OVER_ECHO * self.echo_level {
            prob = 0.0;
        }
        let speech = prob >= self.cfg.segmenter.open;
        if self.speaking {
            let over =
                speech && self.aec.converged() && clean_energy > DUCK_RATIO * self.echo_level;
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
            self.wake_streaming = false;
            return;
        }

        // Before the segmenter: the segment this frame closes is then fully fed.
        self.feed_wake(&clean);
        let was_open = self.segmenter.in_speech();
        let segment = self.segmenter.push(&clean, prob);
        let open = self.segmenter.in_speech();
        if !was_open && open {
            self.judge_floor = self.gate.voiced_threshold();
            self.opened = Some(Opened {
                speaking: self.speaking,
                cold: !self.aec.converged(),
                follow_up: self
                    .follow_up
                    .as_ref()
                    .is_some_and(|f| Instant::now() < f.deadline),
                // Capture time of the frame that opened it, compared with the echo guard.
                at,
            });
        }
        let context = self.opened;
        if !open {
            self.opened = None;
        }
        if let Some(segment) = segment {
            if let Some(context) = context {
                self.spoken = self.span(segment.pcm.len(), at);
                self.segment(segment, context);
                // Never reused by a later command.
                self.spoken = None;
            }
        }
        if !self.speaking && self.state != Some(VoiceState::Listening) && open {
            self.set_state(VoiceState::Listening);
        } else if !open {
            self.settle();
        }
    }

    /// Level of what the orb should follow: the cleaned microphone while listening, the played
    /// speech while speaking; one zero when neither.
    fn meter(&mut self, clean: &[f32], reference: &[f32]) {
        if !self.cfg.meter {
            return;
        }
        let source = match self.state {
            Some(VoiceState::Listening | VoiceState::Verifying) => clean,
            Some(VoiceState::Speaking) => reference,
            _ => {
                self.meter_frames = 0;
                self.meter_energy = 0.0;
                if std::mem::take(&mut self.meter_on) {
                    self.emit(VoiceEvent::Level(0.0));
                }
                return;
            }
        };
        self.meter_energy += energy(source);
        self.meter_frames += 1;
        if self.meter_frames >= LEVEL_FRAMES {
            let rms = (self.meter_energy / self.meter_frames as f32).sqrt();
            self.meter_frames = 0;
            self.meter_energy = 0.0;
            self.meter_on = true;
            self.emit(VoiceEvent::Level(level(rms)));
        }
    }

    /// Gives the wake detector the frame the segmenter is about to receive (same stream),
    /// restarting the detector's stream after a gap.
    fn feed_wake(&mut self, frame: &[f32]) {
        if !self.wake_streaming {
            self.wake.start_stream();
            self.wake_streaming = true;
        }
        if let Err(e) = self.wake.feed(frame) {
            self.report(e);
        }
    }

    /// Abandonne le segment en cours (changement de mode, pousser-pour-parler).
    fn drop_segment(&mut self) {
        self.segmenter.discard();
        self.opened = None;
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
        self.spoken = None;
        if let Some(ptt) = self.ptt.take() {
            self.finish_push_to_talk(ptt, false);
            return;
        }
        if std::mem::take(&mut self.wake_streaming) {
            if let Err(e) = self.wake.end_stream() {
                self.report(e);
            }
        }
        let context = self.opened.take();
        if let (Some(segment), Some(context)) = (self.segmenter.flush(), context) {
            self.segment(segment, context);
        }
        self.settle();
    }

    fn source_failed(&mut self, error: VoiceError) {
        self.emit(VoiceEvent::Error(error.to_string()));
        self.disable(DisabledReason::MicUnavailable);
    }

    // --- segments ----------------------------------------------------------------------------

    /// Embedding du segment ; `None` si l'embedder a échoué (erreur rapportée).
    fn embed(&mut self, pcm: &[f32]) -> Option<Vec<f32>> {
        match self.speaker.embed(pcm) {
            Ok(emb) => Some(emb),
            Err(e) => {
                self.report(e);
                None
            }
        }
    }

    /// Vérifie l'empreinte d'une commande : `Some(score)` si acceptée ; sinon `Rejected` est
    /// émis (trop court pour un embedding : score 0, sans calcul) ou l'erreur rapportée.
    fn accept(&mut self, segment: &Segment, windows: bool) -> Option<f32> {
        self.set_state(VoiceState::Verifying);
        let print = self.print.clone()?;
        if segment.pcm.len() < MIN_EMBED_SAMPLES {
            log::info!(
                "voice: {} ms segment, too short to judge",
                ms(segment.pcm.len())
            );
            self.emit(VoiceEvent::Rejected { score: 0.0 });
            return None;
        }
        let emb = self.embed(&segment.pcm)?;
        let (ok, score) =
            verify_segment(&print, &emb, segment.speech_ms, self.cfg.accept_threshold);
        log::info!(
            "voice: voiceprint {} on {} ms ({} ms speech): score {score:.2}, threshold {:.2}",
            if ok { "passed" } else { "refused" },
            ms(segment.pcm.len()),
            segment.speech_ms,
            self.cfg.accept_threshold
        );
        if !ok {
            self.emit(VoiceEvent::Rejected { score });
            return None;
        }
        if !windows {
            return Some(score);
        }
        // Chaque partie (dont la commande, après le mot d'éveil) doit aussi être la voix du
        // propriétaire.
        let windows = self.windows_check(&print, &segment.pcm)?;
        Some(score.min(windows))
    }

    /// Juge la voix de tout `pcm` (l'audio transcrit) : sous 1 s d'audio, `pcm` entier au seuil
    /// que permet sa durée ([`voice_alone`](Self::voice_alone)) ; sinon sa voix
    /// ([`voice_groups`], trames au-dessus de [`Core::judge_floor`]) : chaque fenêtre de 1 s
    /// ([`VoiceGroup::window_starts`]) au seuil des fenêtres, un groupe court (reste final, ou
    /// moins de 1 s de voix en tout : « oui », « Fa, stop ») jugé seul au seuil que permet sa
    /// durée (refusé sous 0,75 s, plancher jusqu'à 1 s). Sans voix : refusé. Renvoie le score
    /// le plus bas ; `Rejected` est émis au premier refus (les fenêtres suivantes ne sont pas
    /// calculées).
    fn windows_check(&mut self, print: &Voiceprint, pcm: &[f32]) -> Option<f32> {
        if pcm.len() < WINDOW_SAMPLES {
            return self.voice_alone(print, pcm);
        }
        let groups = voice_groups(pcm, self.judge_floor);
        if groups.is_empty() {
            log::info!("voice: no voice above the floor in {} ms", ms(pcm.len()));
            self.emit(VoiceEvent::Rejected { score: 0.0 });
            return None;
        }
        let mut min = f32::INFINITY;
        let count = groups.len();
        for group in &groups {
            if group.pcm.len() < WINDOW_SAMPLES {
                min = min.min(self.voice_alone(print, &group.pcm)?);
                continue;
            }
            for start in group.window_starts() {
                let window = &group.pcm[start..start + WINDOW_SAMPLES];
                min = min.min(self.voice_alone(print, window)?);
            }
        }
        log::info!("voice: every window passed ({count} groups, lowest {min:.2})");
        Some(min)
    }

    /// Juge `pcm` seul, au seuil que permet sa durée : refusé sous
    /// [`FOLLOW_UP_MIN_SAMPLES`], plancher [`EngineCfg::follow_up_floor`] jusqu'à 1 s, seuil
    /// des fenêtres ([`EngineCfg::window_threshold`]) au-delà. `Rejected` est émis en cas de refus.
    fn voice_alone(&mut self, print: &Voiceprint, pcm: &[f32]) -> Option<f32> {
        if pcm.len() < FOLLOW_UP_MIN_SAMPLES.max(MIN_EMBED_SAMPLES) {
            log::info!("voice: {} ms of voice, too short to judge", ms(pcm.len()));
            self.emit(VoiceEvent::Rejected { score: 0.0 });
            return None;
        }
        // From 1 s, the audio is a window ([`windows_check`](Self::windows_check)).
        let threshold = if pcm.len() < FULL_CHECK_SAMPLES {
            self.cfg.follow_up_floor
        } else {
            self.cfg.window_threshold
        };
        let emb = self.embed(pcm)?;
        let (ok, score) = verify(print, &emb, threshold);
        if !ok {
            log::info!(
                "voice: voiceprint refused a {} ms window: score {score:.2}, threshold {threshold:.2}",
                ms(pcm.len())
            );
            self.emit(VoiceEvent::Rejected { score });
            return None;
        }
        Some(score)
    }

    fn segment(&mut self, segment: Segment, context: Opened) {
        log::info!(
            "voice: segment closed by {}: {} ms ({} ms speech){}",
            if segment.truncated {
                "max length"
            } else {
                "silence"
            },
            ms(segment.pcm.len()),
            segment.speech_ms,
            match (context.speaking, context.follow_up) {
                (true, _) => ", while Ifa speaks",
                (false, true) => ", in the listening window",
                (false, false) => "",
            }
        );
        if context.speaking {
            if self.speaking {
                self.stop_check(&segment, context.cold);
            }
            return;
        }
        if context.follow_up {
            if let Some(follow_up) = self.follow_up.take() {
                if follow_up.wake.is_none() && context.at < follow_up.echo_until {
                    // Ifa's echo tail: ignored, the window stays open.
                    log::info!("voice: segment ignored as Ifa's own echo");
                    self.follow_up = Some(follow_up);
                    self.settle();
                    return;
                }
                let question = follow_up.answer;
                self.invited(question, |core| core.finish_follow_up(follow_up, segment));
                return;
            }
        }
        if self.wake.before_speaker() {
            self.wake_first(segment);
            return;
        }
        if let Some(score) = self.accept(&segment, true) {
            self.set_state(VoiceState::Transcribing);
            let started = Instant::now();
            let checked = self.wake.check(&segment);
            log::info!(
                "voice: wake check in {} ms: {}",
                started.elapsed().as_millis(),
                wake_outcome(&checked)
            );
            match checked {
                Ok(WakeMatch::Wake { command }) => {
                    self.last_error = None;
                    // « Ifa » compte pour un mot (retiré de la commande par le détecteur).
                    if self.too_many_words(&segment.pcm, words(&command).len() + 1, score) {
                        self.settle();
                        return;
                    }
                    if command.trim().is_empty() {
                        let window = self.cfg.follow_up;
                        self.open_follow_up(Some(segment), true, window);
                        return;
                    }
                    let spoken = self.spoken.take();
                    self.emit(VoiceEvent::Utterance {
                        text: command,
                        lang: lang_code(self.cfg.lang).into(),
                        score,
                        spoken,
                    });
                }
                Ok(_) => self.last_error = None,
                Err(e) => self.report(e),
            }
        }
        self.settle();
    }

    /// Normal mode with a detector that runs before the voiceprint
    /// ([`WakeDetector::before_speaker`]): no embedding unless the wake word is heard alone.
    /// « Ifa » alone (too short for the voiceprint) opens the follow-up window unverified; the
    /// voice is verified on « Ifa » + command joined, and on the command alone
    /// ([`finish_follow_up`](Self::finish_follow_up)). A wake word with a command (a detector
    /// that transcribes) is verified like any segment first.
    fn wake_first(&mut self, segment: Segment) {
        let checked = self.wake.check(&segment);
        log::info!("voice: wake check (wake first): {}", wake_outcome(&checked));
        match checked {
            Ok(WakeMatch::Wake { command }) if command.trim().is_empty() => {
                self.last_error = None;
                // Same « short » test as `finish_follow_up`.
                let speech = &segment.pcm[segment.speech_start.min(segment.pcm.len())..];
                let window = match voiced_samples(speech, self.judge_floor) < FOLLOW_UP_MIN_SAMPLES
                {
                    true => self.cfg.short_follow_up,
                    false => self.cfg.follow_up,
                };
                self.open_follow_up(Some(segment), false, window);
                return;
            }
            Ok(WakeMatch::Wake { command }) => {
                self.last_error = None;
                if let Some(score) = self.accept(&segment, true) {
                    if !self.too_many_words(&segment.pcm, words(&command).len() + 1, score) {
                        let spoken = self.spoken.take();
                        self.emit(VoiceEvent::Utterance {
                            text: command,
                            lang: lang_code(self.cfg.lang).into(),
                            score,
                            spoken,
                        });
                    }
                }
            }
            Ok(_) => self.last_error = None,
            Err(e) => self.report(e),
        }
        self.settle();
    }

    /// Mode parole : n'importe quelle voix humaine (seuil d'interruption) qui dit « Fa, stop »
    /// coupe Ifa, sauf l'écho d'Ifa disant lui-même « stop » avant convergence.
    fn stop_check(&mut self, segment: &Segment, cold: bool) {
        let Some(print) = self.print.clone() else {
            return;
        };
        if segment.pcm.len() < MIN_EMBED_SAMPLES {
            return;
        }
        let Some(emb) = self.embed(&segment.pcm) else {
            return;
        };
        if !verify(&print, &emb, self.cfg.stop_threshold).0 {
            return;
        }
        match self.wake.check(segment) {
            Ok(WakeMatch::Stop) => {
                let own_echo = cold && self.in_flight.iter().any(|f| contains_stop(&f.text));
                if own_echo {
                    return;
                }
                self.halt_playback();
                self.emit(VoiceEvent::StopRequested);
                self.leave_speaking();
            }
            Ok(_) => {}
            Err(e) => self.report(e),
        }
    }

    /// Suite d'un « Ifa » seul. La voix doit être celle du propriétaire sur « Ifa » + suite
    /// (seuil d'acceptation) **et** sur la suite seule ([`windows_check`](Self::windows_check)) :
    /// sous 1 s d'audio, au seuil que permet sa durée (refusée sous [`FOLLOW_UP_MIN_SAMPLES`],
    /// [`EngineCfg::follow_up_floor`] jusqu'à 1 s) ; au-delà, sa voix par fenêtres de 1 s au
    /// seuil des fenêtres, ou entière au seuil que permet sa durée s'il y en a moins de 1 s.
    /// « Ifa » was judged by windows on arrival, except after a wake-first detector: then it
    /// is judged here first, alone, like a follow-up, if it has at least 0.75 s of voice.
    /// Audio before its speech is dropped.
    /// Sans ce second contrôle, le « Ifa » du propriétaire dominerait l'embedding et une autre
    /// voix pourrait dicter la commande. Le tout est transcrit ensemble.
    fn finish_follow_up(&mut self, first: FollowUp, follow_up: Segment) {
        // The command is « Ifa » and what follows: from the wake word's start to the end.
        if first.wake.is_some() {
            self.spoken = match (first.spoken, self.spoken) {
                (Some(wake), Some(rest)) => Some(Spoken {
                    start: wake.start.min(rest.start),
                    end: rest.end,
                }),
                _ => None,
            };
        }
        let Some(wake) = first.wake else {
            // No wake word: the answer after a reply, or the command after a tap, judged alone.
            return match first.answer {
                true => self.finish_answer(follow_up),
                false => self.finish_command(follow_up),
            };
        };
        let verified = first.verified;
        // Nothing from before the wake word's speech is judged or transcribed.
        let wake_pcm = &wake.pcm[wake.speech_start.min(wake.pcm.len())..];
        // « Ifa » not verified on arrival (wake-first detector) is judged alone only with at
        // least 0.75 s of voice: under that, voices overlap and a normal « Ifa » (0.3-0.5 s)
        // would be refused. Skipping it is safe: what must not pass is another voice's
        // *command*, and the command is judged alone and joined below; another voice saying
        // « Ifa » before the owner's command is the owner commanding.
        let long = voiced_samples(wake_pcm, first.floor) >= FOLLOW_UP_MIN_SAMPLES;
        let wake_score = if verified || !long {
            Some(f32::INFINITY)
        } else {
            self.set_state(VoiceState::Verifying);
            let pcm = wake_pcm.to_vec();
            // The wake segment's own floor, frozen when it opened.
            let floor = std::mem::replace(&mut self.judge_floor, first.floor);
            let score = self.accept_follow_up(&Segment::whole(pcm, false));
            self.judge_floor = floor;
            score
        };
        let Some(wake_score) = wake_score else {
            self.settle();
            return;
        };
        let mut pcm = wake_pcm.to_vec();
        let wake_len = pcm.len();
        pcm.extend_from_slice(&follow_up.pcm);
        let joined = Segment {
            speech_end: wake_len + follow_up.speech_end,
            pcm,
            start_ms: (wake.start_sample + wake.speech_start as u64) * 1000
                / u64::from(SAMPLE_RATE),
            start_sample: wake.start_sample + wake.speech_start as u64,
            truncated: follow_up.truncated,
            speech_ms: wake.speech_ms + follow_up.speech_ms,
            speech_start: 0,
        };
        let Some(joined_score) = self.accept(&joined, false) else {
            self.settle();
            return;
        };
        let Some(score) = self.accept_follow_up(&follow_up) else {
            self.settle();
            return;
        };
        self.transcribe_command(&joined, joined_score.min(score).min(wake_score), !verified);
        self.settle();
    }

    /// Answer in the window after Ifa's question. From 1 s of voice, a command like any other
    /// (voiceprint, then transcription); shorter, the voiceprint cannot judge it, so only a
    /// closed-set answer passes, as [`VoiceEvent::UnverifiedAnswer`].
    fn finish_answer(&mut self, segment: Segment) {
        if segment.speech_ms >= crate::MIN_ACCEPT_MS {
            return self.finish_command(segment);
        }
        if !self.short_answer_voice(&segment) {
            self.settle();
            return;
        }
        self.set_state(VoiceState::Transcribing);
        // No wake prompt: whisper must not be steered towards Ifa's own words.
        match self.stt.transcribe(&segment.pcm, self.cfg.lang, None) {
            Ok(text) => {
                self.last_error = None;
                match crate::closed_answer(&text) {
                    Some(answer) => self.emit(VoiceEvent::UnverifiedAnswer {
                        text: answer.into(),
                        lang: lang_code(self.cfg.lang).into(),
                    }),
                    None => {
                        self.emit(VoiceEvent::Rejected { score: 0.0 });
                        // Not a short answer Ifa takes, not a voice refused: « not understood ».
                        self.outcome.rejected = false;
                    }
                }
            }
            Err(e) => self.report(e),
        }
        self.settle();
    }

    /// A short answer has at least [`MIN_ANSWER_MS`] of speech and is not clearly another voice
    /// (voiceprint below the stop threshold); `Rejected` is emitted otherwise.
    fn short_answer_voice(&mut self, segment: &Segment) -> bool {
        self.set_state(VoiceState::Verifying);
        let Some(print) = self.print.clone() else {
            return false;
        };
        if segment.speech_ms < MIN_ANSWER_MS || segment.pcm.len() < MIN_EMBED_SAMPLES {
            self.emit(VoiceEvent::Rejected { score: 0.0 });
            return false;
        }
        let Some(emb) = self.embed(&segment.pcm) else {
            return false;
        };
        let (ok, score) = verify(&print, &emb, self.cfg.stop_threshold);
        if !ok {
            self.emit(VoiceEvent::Rejected { score });
        }
        ok
    }

    /// Voix de la suite seule ([`windows_check`](Self::windows_check)). With 1 s of voice or
    /// more, the follow-up as a whole must also pass the acceptance threshold: the joined check
    /// is carried by the owner's « Ifa », and the windows alone are judged at the lower window
    /// threshold.
    fn accept_follow_up(&mut self, segment: &Segment) -> Option<f32> {
        let print = self.print.clone()?;
        let mut whole = f32::INFINITY;
        if voiced_samples(&segment.pcm, self.judge_floor) >= WINDOW_SAMPLES {
            let emb = self.embed(&segment.pcm)?;
            let (ok, score) = verify(&print, &emb, self.cfg.accept_threshold);
            if !ok {
                log::info!(
                    "voice: voiceprint refused the follow-up as a whole: score {score:.2}, threshold {:.2}",
                    self.cfg.accept_threshold
                );
                self.emit(VoiceEvent::Rejected { score });
                return None;
            }
            whole = score;
        }
        Some(self.windows_check(&print, &segment.pcm)?.min(whole))
    }

    fn finish_push_to_talk(&mut self, ptt: PushToTalk, truncated: bool) {
        self.spoken = self
            .last_frame_at
            .and_then(|at| self.span(ptt.pcm.len(), at));
        let mut segment = Segment::whole(ptt.pcm, truncated);
        segment.speech_ms = ptt.speech_samples as u64 * 1000 / u64::from(SAMPLE_RATE);
        log::info!(
            "voice: push-to-talk released{}: {} ms ({} ms speech)",
            if truncated { " at max length" } else { "" },
            ms(segment.pcm.len()),
            segment.speech_ms
        );
        self.invited(false, |core| core.finish_command(segment));
        self.spoken = None;
    }

    /// Capture span of `samples` of audio whose last frame was captured at `end`, rebuilt from
    /// the sample count and taken [`SPOKEN_MARGIN`] earlier; `None` when frames were lost
    /// within it (the count would understate how long ago it started).
    fn span(&self, samples: usize, end: Instant) -> Option<Spoken> {
        let length = Duration::from_secs_f64(samples as f64 / f64::from(SAMPLE_RATE));
        let start = end.checked_sub(length + SPOKEN_MARGIN)?;
        if self.last_gap.is_some_and(|gap| gap > start) {
            return None;
        }
        Some(Spoken { start, end })
    }

    /// Commande sans mot d'éveil (pousser-pour-parler, fenêtre de suite) : empreinte, puis
    /// transcription.
    fn finish_command(&mut self, segment: Segment) {
        if let Some(score) = self.accept(&segment, true) {
            self.transcribe_command(&segment, score, false);
        }
        self.settle();
    }

    /// Transcrit une commande acceptée : un mot d'éveil en tête est retiré ; une interruption
    /// ou une recopie de l'amorce ne donnent rien ; le texte est borné à
    /// [`MAX_COMMAND_CHARS`](crate::wake::MAX_COMMAND_CHARS) caractères. After a wake-first
    /// « Ifa » (`after_wake`), only the text after the first wake word is kept, and nothing
    /// without one: words said before it (maybe by another voice) never become the command.
    fn transcribe_command(&mut self, segment: &Segment, score: f32, after_wake: bool) {
        self.set_state(VoiceState::Transcribing);
        let started = Instant::now();
        let transcribed = self
            .stt
            .transcribe(&segment.pcm, self.cfg.lang, Some(WAKE_PROMPT));
        let result = match &transcribed {
            Ok(t) if t.trim().is_empty() => "empty".to_string(),
            Ok(t) => format!("{} chars", t.chars().count()),
            Err(e) => format!("error: {e}"),
        };
        log::info!(
            "voice: transcribed {} ms of audio in {} ms: {result}",
            ms(segment.pcm.len()),
            started.elapsed().as_millis()
        );
        match transcribed {
            Ok(text) => {
                self.last_error = None;
                let spoken = words(&text).len();
                let text = match match_prefix(&text, false) {
                    WakeMatch::Stop => {
                        // « Fa, stop » said in the window: an answer, nothing to report.
                        self.outcome.passed = true;
                        String::new()
                    }
                    _ if after_wake => after_wake_word(&text).unwrap_or_default(),
                    WakeMatch::Wake { command } => command,
                    WakeMatch::None if words(&text) == words(WAKE_PROMPT) => String::new(),
                    WakeMatch::None => crate::wake::capped(text.trim()),
                };
                if text.is_empty() {
                    log::info!(
                        "voice: no command left in the transcript (wake word, stop or prompt only)"
                    );
                }
                if !text.is_empty() && !self.too_many_words(&segment.pcm, spoken, score) {
                    let spoken = self.spoken.take();
                    self.emit(VoiceEvent::Utterance {
                        text,
                        lang: lang_code(self.cfg.lang).into(),
                        score,
                        spoken,
                    });
                }
            }
            Err(e) => self.report(e),
        }
    }

    /// Vrai (et `Rejected` émis) si `spoken` mots transcrits de `pcm` dépassent ce que sa voix
    /// jugée (trames au-dessus de [`Core::judge_floor`]) peut porter
    /// ([`MAX_WORDS_PER_SECOND`]).
    fn too_many_words(&mut self, pcm: &[f32], spoken: usize, score: f32) -> bool {
        let max = max_words(voiced_samples(pcm, self.judge_floor));
        if spoken > max {
            log::info!("voice: {spoken} words for voice that carries at most {max}");
            self.emit(VoiceEvent::Rejected { score });
            return true;
        }
        false
    }
}

/// A wake check's outcome for the log, without any text.
fn wake_outcome(checked: &Result<WakeMatch, VoiceError>) -> String {
    match checked {
        Ok(WakeMatch::Wake { command }) if command.trim().is_empty() => "wake word alone".into(),
        Ok(WakeMatch::Wake { command }) => {
            format!(
                "wake word with a command ({} chars)",
                command.chars().count()
            )
        }
        Ok(WakeMatch::Stop) => "stop".into(),
        Ok(WakeMatch::None) => "no wake word".into(),
        Err(e) => format!("error: {e}"),
    }
}

/// Milliseconds of `samples` audio samples (logs).
fn ms(samples: usize) -> u64 {
    samples as u64 * 1000 / u64::from(SAMPLE_RATE)
}

/// Échantillons des trames de `pcm` au-dessus de `floor`.
fn voiced_samples(pcm: &[f32], floor: f32) -> usize {
    pcm.chunks(FRAME)
        .filter(|f| crate::gate::rms(f) > floor)
        .map(<[f32]>::len)
        .sum()
}

/// Mots que peuvent porter `samples` échantillons de voix : ⌈s × 4⌉ + 1.
fn max_words(samples: usize) -> usize {
    (samples as f32 / SAMPLE_RATE as f32 * MAX_WORDS_PER_SECOND).ceil() as usize + 1
}

#[cfg(test)]
mod tests {
    use super::{
        max_words, sentences, voice_groups, voiced_samples, window_starts, VoiceGroup, FRAME,
        PAUSE_FRAMES, WINDOW_SAMPLES,
    };

    #[test]
    fn transcript_length_is_bounded_by_the_judged_voice() {
        assert_eq!(max_words(0), 1);
        assert_eq!(max_words(16_000), 5);
        assert_eq!(max_words(16_000 + 1), 6);
        let pcm = [vec![0.1f32; 3 * FRAME], vec![0.0005; 5 * FRAME]].concat();
        assert_eq!(voiced_samples(&pcm, 0.001), 3 * FRAME);
    }

    fn pcms(groups: Vec<VoiceGroup>) -> Vec<Vec<f32>> {
        groups.into_iter().map(|g| g.pcm).collect()
    }

    #[test]
    fn text_is_split_into_sentences() {
        assert_eq!(
            sentences("Il est 15 h. Tu as rendez-vous !  Ça va ? Oui… d'accord"),
            vec![
                "Il est 15 h.",
                "Tu as rendez-vous !",
                "Ça va ?",
                "Oui…",
                "d'accord"
            ]
        );
        assert_eq!(
            sentences("Il fait 3.5 degrés."),
            vec!["Il fait 3.5 degrés."]
        );
        assert_eq!(sentences("Vraiment ?! Oui."), vec!["Vraiment ?!", "Oui."]);
        assert!(sentences("  ").is_empty());
        assert!(sentences("").is_empty());
    }

    #[test]
    fn voice_is_kept_whatever_the_loudest_frame() {
        // Une voix à −40 dBFS (RMS 0,01), après une voix forte et une courte pause, reste
        // voisée : le seuil est absolu ; les silences sont retirés.
        let loud = vec![0.9f32; 20 * FRAME];
        let quiet = vec![0.01f32; 15 * FRAME];
        let mut pcm = vec![0.001f32; 3 * FRAME];
        pcm.extend(&loud);
        pcm.extend(vec![0.0f32; 2 * FRAME]);
        pcm.extend(&quiet);
        pcm.extend(vec![0.002f32; FRAME / 2]);
        let mut expected = loud.clone();
        expected.extend(&quiet);
        assert_eq!(pcms(voice_groups(&pcm, 0.003)), vec![expected]);
        assert!(voice_groups(&[0.0; FRAME], 0.003).is_empty());
    }

    #[test]
    fn utterances_split_by_a_pause_are_judged_apart() {
        let voice = |n: usize, v: f32| vec![v; n * FRAME];
        let pause = vec![0.0f32; PAUSE_FRAMES * FRAME];
        let short_pause = vec![0.0f32; (PAUSE_FRAMES - 1) * FRAME];
        // Deux énoncés d'au moins 1 s séparés par une pause : deux groupes.
        let pcm = [voice(32, 0.1), pause.clone(), voice(40, 0.2)].concat();
        assert_eq!(
            pcms(voice_groups(&pcm, 0.003)),
            vec![voice(32, 0.1), voice(40, 0.2)]
        );
        // Pause trop courte : un seul énoncé.
        let pcm = [voice(32, 0.1), short_pause.clone(), voice(40, 0.2)].concat();
        assert_eq!(voice_groups(&pcm, 0.003).len(), 1);
        // Rafales courtes séparées de pauses : jointes jusqu'à 1 s, un reste de moins de 0,75 s
        // au groupe précédent.
        let burst = voice(10, 0.1);
        let pcm = [
            &burst[..],
            &pause,
            &burst,
            &pause,
            &burst,
            &pause,
            &burst,
            &pause,
            &burst,
        ]
        .concat();
        let groups = voice_groups(&pcm, 0.003);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].pcm.len(), 50 * FRAME);
        let ends: Vec<usize> = [10, 20, 30, 40].iter().map(|n| n * FRAME).collect();
        assert_eq!(groups[0].ends, ends);
        // Un reste final d'au moins 0,75 s est un groupe court, jugé seul.
        let pcm = [voice(32, 0.1), pause.clone(), voice(24, 0.2)].concat();
        assert_eq!(
            pcms(voice_groups(&pcm, 0.003)),
            vec![voice(32, 0.1), voice(24, 0.2)]
        );
        // Un énoncé court en tête est joint au suivant.
        let pcm = [voice(10, 0.3), pause.clone(), voice(32, 0.1)].concat();
        assert_eq!(
            voice_groups(&pcm, 0.003),
            vec![VoiceGroup {
                pcm: [voice(10, 0.3), voice(32, 0.1)].concat(),
                ends: vec![10 * FRAME],
            }]
        );
        // Moins de 1 s de voix : un groupe trop court.
        let groups = voice_groups(&[voice(10, 0.3), pause].concat(), 0.003);
        assert_eq!(pcms(groups), vec![voice(10, 0.3)]);
    }

    #[test]
    fn a_window_ends_at_each_joined_utterance() {
        let s = WINDOW_SAMPLES;
        // Énoncés joints finissant à 0,5 s (couvert par la première fenêtre), puis à 1,2 s.
        let group = VoiceGroup {
            pcm: vec![0.1; 2 * s],
            ends: vec![s / 2, s + s / 5],
        };
        assert_eq!(group.window_starts(), vec![0, s / 5, s / 2, s]);
        // Fin d'énoncé déjà sur une fenêtre : pas de doublon.
        let group = VoiceGroup {
            pcm: vec![0.1; 2 * s],
            ends: vec![3 * s / 2],
        };
        assert_eq!(group.window_starts(), vec![0, s / 2, s]);
    }

    #[test]
    fn windows_cover_the_segment_up_to_its_end() {
        let s = 16_000;
        assert_eq!(WINDOW_SAMPLES, s);
        assert!(window_starts(s - 1).is_empty());
        assert_eq!(window_starts(s), vec![0]);
        // De 1 à 1,5 s : le début et la fin.
        assert_eq!(window_starts(s + 4000), vec![0, 4000]);
        assert_eq!(window_starts(3 * s / 2), vec![0, s / 2]);
        assert_eq!(window_starts(3 * s / 2 + 100), vec![0, s / 2, s / 2 + 100]);
        assert_eq!(window_starts(2 * s), vec![0, s / 2, s]);
    }
}
