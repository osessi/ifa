//! Voix d'Ifa : synthèse rendue en tampons ([`Synth`]) et lecteur ([`Player`]) qui publie la
//! référence de l'annulation d'écho ([`RefTap`]).
//!
//! `Synth` est un trait : la voix de l'OS (macOS aujourd'hui, Windows et Linux à l'étape 11) en
//! est une implémentation, d'autres moteurs (Kokoro, voix importées) viendront s'y brancher.
//!
//! # Lecteur et référence d'écho
//!
//! Le lecteur joue du 16 kHz mono. À chaque `play`, le texte rendu est rééchantillonné une fois
//! (hors callback) au débit du périphérique ; le callback de sortie ne fait que copier, sans
//! allouer, libérer ni bloquer (files à capacité fixe, énoncés libérés par le lecteur). Pour chaque échantillon 16 kHz effectivement envoyé au périphérique,
//! le callback publie ce même échantillon (gain appliqué) dans la référence, horodaté sur
//! l'horloge de lecture :
//!
//! - cpal donne pour chaque callback l'instant prévu de restitution du premier échantillon
//!   (`OutputCallbackInfo::timestamp().playback`), sur l'horloge du flux ; celle-ci est reportée
//!   sur [`Instant`] par une correspondance prise une fois à l'ouverture (`StreamClock`), sans
//!   la gigue de réveil du callback ;
//! - l'instant de restitution du premier échantillon d'un énoncé sert d'origine ; l'échantillon
//!   16 kHz `j` de l'énoncé est daté `origine + j / 16 000 s` ;
//! - à chaque callback, si l'instant annoncé s'écarte de plus de 1 ms de cette chronologie
//!   (sous-régime, dérive d'horloge), l'origine est recalée sur l'instant annoncé.
//!
//! Le micro date ses trames de la même façon (instant de capture de cpal reporté sur
//! [`Instant`], [`AudioSource::next_frame_timed`](crate::AudioSource::next_frame_timed)).
//! [`RefTap::pull`] restitue la référence jouée sur la fenêtre de capture d'une trame micro :
//! un silence est rendu par des zéros, les échantillons trop anciens sont jetés au lieu de
//! décaler la référence.

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::MacSynth;

use crate::source::{sample_offset, StreamClock};
use crate::{Resampler, VoiceError, SAMPLE_RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat};
use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Whether the default output device is Bluetooth or AirPlay, whose reported latency is not
/// trusted. Fails closed: a device that cannot be read counts as wireless.
#[cfg(target_os = "macos")]
pub fn output_is_wireless() -> bool {
    #[repr(C)]
    struct Addr {
        selector: u32,
        scope: u32,
        element: u32,
    }
    #[link(name = "CoreAudio", kind = "framework")]
    extern "C" {
        fn AudioObjectGetPropertyData(
            obj: u32,
            addr: *const Addr,
            qualifier_size: u32,
            qualifier: *const std::ffi::c_void,
            io_size: *mut u32,
            data: *mut std::ffi::c_void,
        ) -> i32;
    }
    let read = |obj: u32, selector: &[u8; 4]| -> Option<u32> {
        let addr = Addr {
            selector: u32::from_be_bytes(*selector),
            scope: u32::from_be_bytes(*b"glob"),
            element: 0,
        };
        let (mut value, mut size) = (0u32, 4u32);
        // SAFETY: 4-byte out-parameter (AudioObjectID and UInt32 alike).
        let status = unsafe {
            AudioObjectGetPropertyData(
                obj,
                &addr,
                0,
                std::ptr::null(),
                &mut size,
                (&mut value as *mut u32).cast(),
            )
        };
        (status == 0).then_some(value)
    };
    // kAudioHardwarePropertyDefaultOutputDevice, kAudioDevicePropertyTransportType.
    let Some(transport) = read(1, b"dOut").and_then(|device| read(device, b"tran")) else {
        return true;
    };
    [*b"blue", *b"blea", *b"airp"]
        .iter()
        .any(|t| u32::from_be_bytes(*t) == transport)
}

/// shortcut: other systems trust the latency cpal reports, until their own check (step 11).
#[cfg(not(target_os = "macos"))]
pub fn output_is_wireless() -> bool {
    false
}

/// Qualité d'une voix, de la plus légère à la plus naturelle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VoiceQuality {
    Default,
    Enhanced,
    Premium,
}

/// Voix disponible pour la synthèse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceInfo {
    /// Identifiant stable, enregistré dans le réglage `voice.tts_voice_id`.
    pub id: String,
    pub name: String,
    /// Code BCP 47 (`fr-FR`, `fr-CA`…).
    pub lang: String,
    pub quality: VoiceQuality,
}

/// Moteur de synthèse vocale qui rend dans un tampon au lieu de jouer.
pub trait Synth: Send {
    /// Voix installées.
    fn voices(&self) -> Vec<VoiceInfo>;
    /// Rend `text` avec la voix `voice_id` en 16 kHz mono. Un identifiant vide choisit
    /// [`default_voice`]. Bloque jusqu'à la fin de la synthèse.
    fn render(&mut self, text: &str, voice_id: &str) -> Result<Vec<f32>, VoiceError>;
}

/// Voix par défaut : la meilleure voix `fr-FR` par qualité, à défaut la meilleure voix
/// française (`fr-*`). À qualité égale, la première de la liste.
pub fn default_voice(voices: &[VoiceInfo]) -> Option<&VoiceInfo> {
    fn best<'a>(it: impl Iterator<Item = &'a VoiceInfo>) -> Option<&'a VoiceInfo> {
        it.fold(None, |best: Option<&VoiceInfo>, v| match best {
            Some(b) if b.quality >= v.quality => Some(b),
            _ => Some(v),
        })
    }
    let lang = |v: &VoiceInfo| v.lang.replace('_', "-").to_ascii_lowercase();
    best(voices.iter().filter(|v| lang(v) == "fr-fr"))
        .or_else(|| best(voices.iter().filter(|v| lang(v).starts_with("fr-"))))
}

/// Voix de l'OS de la plateforme courante.
pub fn system_synth() -> Box<dyn Synth> {
    #[cfg(target_os = "macos")]
    {
        Box::new(MacSynth::new())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(UnsupportedSynth)
    }
}

/// Plateformes sans voix de l'OS branchée (Windows et Linux viendront à l'étape 11).
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedSynth;

impl Synth for UnsupportedSynth {
    fn voices(&self) -> Vec<VoiceInfo> {
        Vec::new()
    }

    fn render(&mut self, _text: &str, _voice_id: &str) -> Result<Vec<f32>, VoiceError> {
        Err(VoiceError::Synth(
            "non disponible sur cette plateforme".into(),
        ))
    }
}

// ---------------------------------------------------------------------------------------------
// Lecteur
// ---------------------------------------------------------------------------------------------

/// Taille d'un bloc de référence (10 ms à 16 kHz).
const REF_BLOCK: usize = 160;
/// Blocs de référence conservés si l'AEC ne les consomme pas. Le bloc entamé est envoyé à la
/// fin de chaque callback : cela fait au moins 2 s pour des callbacks de 5 ms ou plus.
const REF_CAPACITY: usize = 400;
/// Énoncés en attente au plus (file à capacité fixe : le callback n'alloue ni ne libère).
const QUEUE_CAPACITY: usize = 64;
/// Gain maximal accepté par [`Player::set_gain`].
const MAX_GAIN: f32 = 2.0;
/// Écart au-delà duquel [`RefTap::pull`] abandonne la continuité et se recale sur l'instant
/// demandé (consommateur en retard ou en avance).
const RESYNC: Duration = Duration::from_millis(20);
/// Écart entre l'instant de restitution annoncé par le périphérique et celui prévu par la
/// chronologie de l'énoncé au-delà duquel la chronologie est recalée (sous-régime, dérive).
const REANCHOR: Duration = Duration::from_millis(1);
/// Intervalle de vérification de [`PlayHandle::wait`].
const WAIT_POLL: Duration = Duration::from_millis(5);

const QUEUED: u8 = 0;
const PLAYING: u8 = 1;
const DONE: u8 = 2;
const STOPPED: u8 = 3;
const FAILED: u8 = 4;
/// `started_ns` d'un énoncé pas encore joué.
const NOT_STARTED: u64 = u64::MAX;

/// Énoncé à jouer : le signal 16 kHz (source de la référence) et sa version au débit du
/// périphérique (ce qui est réellement envoyé).
struct Utterance {
    src: Vec<f32>,
    dev: Vec<f32>,
    /// Génération d'arrêt au moment de `play` : un `stop` ultérieur l'annule.
    generation: u64,
    state: AtomicU8,
    /// Instant de restitution du premier échantillon, en ns depuis `PlayerShared::epoch`.
    started_ns: AtomicU64,
    /// When the last sample is heard (its restitution instant plus one sample), same unit.
    ends_ns: AtomicU64,
    /// Raison d'un échec (`FAILED`).
    error: OnceLock<VoiceError>,
}

impl Utterance {
    fn new(src: Vec<f32>, dev: Vec<f32>, generation: u64, state: u8) -> Self {
        Self {
            src,
            dev,
            generation,
            state: AtomicU8::new(state),
            started_ns: AtomicU64::new(NOT_STARTED),
            ends_ns: AtomicU64::new(NOT_STARTED),
            error: OnceLock::new(),
        }
    }

    fn finished(&self) -> bool {
        self.state.load(Ordering::Acquire) >= DONE
    }

    fn fail(&self, error: VoiceError) {
        let _ = self.error.set(error);
        self.state.store(FAILED, Ordering::Release);
    }
}

/// État partagé entre le lecteur, son callback et la référence.
#[derive(Debug)]
struct PlayerShared {
    /// Origine des instants stockés en ns (`Utterance::started_ns`).
    epoch: Instant,
    /// Gain (bits d'un `f32`).
    gain: AtomicU32,
    /// Incrémenté par chaque `stop`.
    generation: AtomicU64,
    /// Erreur fatale du flux de sortie.
    failed: AtomicBool,
    /// Dernière latence de sortie mesurée (µs).
    latency_us: AtomicU64,
    /// Blocs de référence jetés faute de consommateur.
    ref_dropped: AtomicU64,
}

impl Default for PlayerShared {
    fn default() -> Self {
        Self {
            epoch: Instant::now(),
            gain: AtomicU32::new(1.0f32.to_bits()),
            generation: AtomicU64::new(0),
            failed: AtomicBool::new(false),
            latency_us: AtomicU64::new(0),
            ref_dropped: AtomicU64::new(0),
        }
    }
}

/// Bloc d'échantillons de référence (16 kHz) joués à partir de `start`.
#[derive(Clone, Copy)]
struct RefBlock {
    samples: [f32; REF_BLOCK],
    len: usize,
    /// Instant de restitution du premier échantillon.
    start: Instant,
}

/// Côté callback de la référence : accumule par blocs, envoie sans allouer ni bloquer et jette
/// le plus ancien bloc si le consommateur ne suit pas.
struct TapWriter {
    tx: Sender<RefBlock>,
    drop_oldest: Receiver<RefBlock>,
    block: RefBlock,
    shared: Arc<PlayerShared>,
}

impl TapWriter {
    fn push(&mut self, sample: f32, at: Instant) {
        if self.block.len == 0 {
            self.block.start = at;
        }
        self.block.samples[self.block.len] = sample;
        self.block.len += 1;
        if self.block.len == REF_BLOCK {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if self.block.len == 0 {
            return;
        }
        let mut block = self.block;
        self.block.len = 0;
        for _ in 0..2 {
            match self.tx.try_send(block) {
                Ok(()) | Err(TrySendError::Disconnected(_)) => return,
                Err(TrySendError::Full(b)) => {
                    block = b;
                    if self.drop_oldest.try_recv().is_ok() {
                        self.shared.ref_dropped.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
        self.shared.ref_dropped.fetch_add(1, Ordering::Relaxed);
    }
}

/// Logique du callback de sortie, indépendante de cpal (testée sans périphérique). Ne libère
/// jamais un énoncé : le [`Player`] en garde une référence jusqu'à ce que plus personne d'autre
/// n'en ait (voir `prune`).
struct Renderer {
    rate: u32,
    channels: usize,
    queue: Receiver<Arc<Utterance>>,
    current: Option<Arc<Utterance>>,
    /// Échantillons (au débit du périphérique) déjà joués de l'énoncé courant.
    pos: usize,
    /// Échantillons 16 kHz déjà publiés dans la référence.
    ref_pos: usize,
    /// Instant de restitution (éventuellement recalé) du premier échantillon de l'énoncé.
    origin: Instant,
    seen_generation: u64,
    shared: Arc<PlayerShared>,
    tap: TapWriter,
}

fn abs_diff(a: Instant, b: Instant) -> Duration {
    a.max(b) - a.min(b)
}

impl Renderer {
    /// Remplit `out` (entrelacé, `channels` canaux). `playback_at` est l'instant prévu de
    /// restitution de la première trame de `out`.
    fn fill<T: cpal::Sample + FromSample<f32>>(&mut self, out: &mut [T], playback_at: Instant) {
        let generation = self.shared.generation.load(Ordering::Acquire);
        if generation != self.seen_generation {
            self.seen_generation = generation;
            // Un énoncé joué après le `stop` (pris dans le callback précédent, commencé avant
            // ce `stop`) porte déjà la nouvelle génération : il continue.
            if let Some(utt) = self.current.take_if(|u| u.generation < generation) {
                utt.state.store(STOPPED, Ordering::Release);
            }
        }
        if self.current.is_some() {
            // Sous-régime ou dérive : la référence suit l'instant annoncé par le périphérique.
            let elapsed = sample_offset(self.pos as u64, self.rate);
            if abs_diff(playback_at, self.origin + elapsed) > REANCHOR {
                self.origin = playback_at.checked_sub(elapsed).unwrap_or(playback_at);
            }
        }
        let gain = f32::from_bits(self.shared.gain.load(Ordering::Relaxed));
        let channels = self.channels.max(1);
        for (k, frame) in out.chunks_mut(channels).enumerate() {
            let at = playback_at + sample_offset(k as u64, self.rate);
            let v = self.next_sample(gain, at);
            frame.fill(T::from_sample(v));
        }
        // Le bloc entamé part tout de suite : la référence est disponible sans attendre 10 ms
        // et aucun bloc ne chevauche deux callbacks (donc un recalage).
        self.tap.flush();
    }

    fn next_sample(&mut self, gain: f32, at: Instant) -> f32 {
        if self.current.is_none() {
            while let Ok(utt) = self.queue.try_recv() {
                if utt.generation < self.seen_generation {
                    utt.state.store(STOPPED, Ordering::Release);
                    continue;
                }
                let started = at.saturating_duration_since(self.shared.epoch).as_nanos() as u64;
                utt.started_ns.store(started, Ordering::Release);
                utt.state.store(PLAYING, Ordering::Release);
                self.current = Some(utt);
                self.pos = 0;
                self.ref_pos = 0;
                self.origin = at;
                break;
            }
        }
        let Some(utt) = self.current.as_ref() else {
            return 0.0;
        };
        let v = utt
            .dev
            .get(self.pos)
            .map_or(0.0, |s| (s * gain).clamp(-1.0, 1.0));
        self.pos += 1;
        let target = if self.pos >= utt.dev.len() {
            utt.src.len()
        } else {
            ((self.pos as u64 * u64::from(SAMPLE_RATE)) / u64::from(self.rate)) as usize
        }
        .min(utt.src.len());
        while self.ref_pos < target {
            let s = (utt.src[self.ref_pos] * gain).clamp(-1.0, 1.0);
            let t = self.origin + sample_offset(self.ref_pos as u64, SAMPLE_RATE);
            self.tap.push(s, t);
            self.ref_pos += 1;
        }
        if self.pos >= utt.dev.len() {
            let heard = at + sample_offset(1, self.rate);
            let ends = heard
                .saturating_duration_since(self.shared.epoch)
                .as_nanos() as u64;
            utt.ends_ns.store(ends, Ordering::Release);
            utt.state.store(DONE, Ordering::Release);
            self.current = None;
            self.tap.flush();
        }
        v
    }
}

/// Suivi d'un énoncé confié au [`Player`].
#[derive(Clone)]
pub struct PlayHandle {
    utt: Arc<Utterance>,
    shared: Arc<PlayerShared>,
}

impl PlayHandle {
    /// Joué jusqu'au bout, arrêté, en échec, ou flux de sortie perdu.
    pub fn is_finished(&self) -> bool {
        self.utt.finished() || self.shared.failed.load(Ordering::Relaxed)
    }

    /// Interrompu par [`Player::stop`] (ou par la perte du flux de sortie).
    pub fn was_stopped(&self) -> bool {
        self.utt.state.load(Ordering::Acquire) == STOPPED
            || self.shared.failed.load(Ordering::Relaxed)
    }

    /// Pourquoi l'énoncé n'a pas pu être joué (rééchantillonnage, file pleine, sortie perdue).
    pub fn error(&self) -> Option<VoiceError> {
        if let Some(e) = self.utt.error.get() {
            return Some(e.clone());
        }
        self.shared
            .failed
            .load(Ordering::Relaxed)
            .then(|| VoiceError::Audio("sortie audio perdue".into()))
    }

    /// Instant de restitution du premier échantillon (connu dès que la lecture commence).
    /// C'est l'origine de l'énoncé dans la référence, hors recalage.
    pub fn started_at(&self) -> Option<Instant> {
        match self.utt.started_ns.load(Ordering::Acquire) {
            NOT_STARTED => None,
            ns => Some(self.shared.epoch + Duration::from_nanos(ns)),
        }
    }

    /// When the last sample is heard: its restitution instant announced by the device (so the
    /// output latency is included), once played to the end.
    pub fn ends_at(&self) -> Option<Instant> {
        match self.utt.ends_ns.load(Ordering::Acquire) {
            NOT_STARTED => None,
            ns => Some(self.shared.epoch + Duration::from_nanos(ns)),
        }
    }

    /// Attend la fin au plus `timeout` ; `true` si l'énoncé est terminé.
    pub fn wait(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while !self.is_finished() {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            std::thread::sleep(WAIT_POLL.min(deadline - now));
        }
        true
    }
}

/// Référence de l'annulation d'écho : exactement les échantillons joués (16 kHz, gain
/// appliqué), datés sur l'horloge de lecture. Un seul consommateur (l'AEC) : deux `RefTap` du
/// même lecteur se partageraient les blocs.
pub struct RefTap {
    rx: Receiver<RefBlock>,
    /// Bloc entamé et position du prochain échantillon à rendre.
    head: Option<(RefBlock, usize)>,
    /// Instant de lecture correspondant au prochain échantillon de sortie.
    cursor: Option<Instant>,
    shared: Arc<PlayerShared>,
}

/// Écart signé `a - b` en échantillons 16 kHz (arrondi).
fn samples_between(a: Instant, b: Instant) -> i64 {
    let ns = match a.checked_duration_since(b) {
        Some(d) => d.as_nanos() as i64,
        None => -(b.duration_since(a).as_nanos() as i64),
    };
    let rate = i64::from(SAMPLE_RATE);
    (ns * rate + ns.signum() * 500_000_000) / 1_000_000_000
}

fn rate_samples(d: Duration) -> u64 {
    d.as_nanos() as u64 * u64::from(SAMPLE_RATE) / 1_000_000_000
}

impl RefTap {
    /// Remplit `out` avec la référence jouée sur la fenêtre `[captured_at, captured_at +
    /// durée(out))` et renvoie le nombre d'échantillons réellement joués (le reste vaut 0 : rien
    /// n'était joué).
    ///
    /// `captured_at` est l'instant de capture du premier échantillon de la trame micro
    /// ([`AudioSource::next_frame_timed`](crate::AudioSource::next_frame_timed)) : micro et
    /// lecteur datent leurs échantillons sur la même horloge ([`Instant`]), à partir des
    /// horodatages de cpal. L'écho d'un échantillon joué à `t` arrive dans le micro à `t` plus
    /// le trajet acoustique : la référence précède donc l'écho de ce trajet, ce que la queue de
    /// l'AEC absorbe.
    ///
    /// Des appels successifs sont contigus : la fenêtre suit la précédente tant que
    /// `captured_at` s'en écarte de moins de 20 ms, sinon elle se recale. Les échantillons joués
    /// avant la fenêtre sont jetés ; ceux d'après restent pour l'appel suivant.
    pub fn pull(&mut self, out: &mut [f32], captured_at: Instant) -> usize {
        out.fill(0.0);
        let n = out.len();
        let start = match self.cursor {
            Some(c) if samples_between(c, captured_at).unsigned_abs() <= rate_samples(RESYNC) => c,
            _ => captured_at,
        };
        self.cursor = Some(start + sample_offset(n as u64, SAMPLE_RATE));
        let mut played = 0;
        while let Some((block, mut at)) = self
            .head
            .take()
            .or_else(|| self.rx.try_recv().ok().map(|b| (b, 0)))
        {
            let offset = samples_between(block.start, start);
            while at < block.len {
                let slot = offset + at as i64;
                if slot >= n as i64 {
                    self.head = Some((block, at));
                    return played;
                }
                if slot >= 0 {
                    out[slot as usize] = block.samples[at];
                    played += 1;
                }
                at += 1;
            }
        }
        played
    }

    /// Dernière latence de sortie mesurée (instant de restitution − instant du callback).
    pub fn output_latency(&self) -> Duration {
        Duration::from_micros(self.shared.latency_us.load(Ordering::Relaxed))
    }

    /// Blocs jetés parce que la référence n'était pas consommée.
    pub fn dropped_blocks(&self) -> u64 {
        self.shared.ref_dropped.load(Ordering::Relaxed)
    }
}

/// Lecteur audio (sortie par défaut, cpal). Les énoncés sont joués dans l'ordre de `play` ;
/// `stop` coupe l'énoncé en cours et vide la file au plus tard au callback suivant, soit en
/// moins d'une période de tampon.
///
/// Si le flux de sortie est perdu (périphérique débranché…), [`Player::is_failed`] devient
/// vrai, tous les énoncés sont terminés et les suivants échouent aussitôt : le lecteur ne se
/// rouvre pas seul, il faut en créer un nouveau avec [`Player::new`].
pub struct Player {
    rate: u32,
    queue: Sender<Arc<Utterance>>,
    /// Énoncés confiés au callback : libérés ici, hors du fil audio, quand plus personne d'autre
    /// ne les référence.
    live: Mutex<Vec<Arc<Utterance>>>,
    shared: Arc<PlayerShared>,
    tap_rx: Receiver<RefBlock>,
    /// Fermé à la destruction : le fil du flux s'arrête (`None` sans flux, en test).
    _stop: Option<Sender<()>>,
}

fn audio_err(context: &str, e: impl std::fmt::Display) -> VoiceError {
    VoiceError::Audio(format!("{context} : {e}"))
}

fn on_stream_error(shared: &PlayerShared, error: &cpal::Error) {
    use cpal::ErrorKind as K;
    if matches!(
        error.kind(),
        K::DeviceNotAvailable
            | K::StreamInvalidated
            | K::HostUnavailable
            | K::PermissionDenied
            | K::BackendError
            | K::Other
    ) {
        shared.failed.store(true, Ordering::Relaxed);
    }
}

/// Libère les énoncés terminés que seul le lecteur référence encore.
fn prune(live: &mut Vec<Arc<Utterance>>) {
    live.retain(|u| !(u.finished() && Arc::strong_count(u) == 1));
}

impl Player {
    /// Lecteur et logique de callback reliés, sans flux.
    fn assemble(rate: u32, channels: usize, stop: Option<Sender<()>>) -> (Self, Renderer) {
        let shared = Arc::new(PlayerShared::default());
        let (queue, queue_rx) = bounded(QUEUE_CAPACITY);
        let (tap_tx, tap_rx) = bounded(REF_CAPACITY);
        let renderer = Renderer {
            rate,
            channels,
            queue: queue_rx,
            current: None,
            pos: 0,
            ref_pos: 0,
            origin: shared.epoch,
            seen_generation: 0,
            shared: Arc::clone(&shared),
            tap: TapWriter {
                tx: tap_tx,
                drop_oldest: tap_rx.clone(),
                block: RefBlock {
                    samples: [0.0; REF_BLOCK],
                    len: 0,
                    start: shared.epoch,
                },
                shared: Arc::clone(&shared),
            },
        };
        let player = Self {
            rate,
            queue,
            live: Mutex::new(Vec::new()),
            shared,
            tap_rx,
            _stop: stop,
        };
        (player, renderer)
    }

    /// Ouvre la sortie audio par défaut. Ne jamais appeler dans les tests automatiques.
    pub fn new() -> Result<Self, VoiceError> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| VoiceError::Audio("aucune sortie audio disponible".into()))?;
        let config = device
            .default_output_config()
            .map_err(|e| audio_err("configuration de la sortie", e))?;
        let rate = config.sample_rate();
        let channels = usize::from(config.channels());
        let format = config.sample_format();
        let stream_config: cpal::StreamConfig = config.into();

        let (stop_tx, stop_rx) = bounded::<()>(0);
        let (player, renderer) = Self::assemble(rate, channels, Some(stop_tx));
        let (ready_tx, ready_rx) = bounded::<Result<(), VoiceError>>(1);
        let shared_err = Arc::clone(&player.shared);

        std::thread::Builder::new()
            .name("ifa-player".into())
            .spawn(move || {
                let err_fn = move |e: cpal::Error| on_stream_error(&shared_err, &e);
                let d = &device;
                let c = &stream_config;
                let r = renderer;
                let built = match format {
                    SampleFormat::U8 => build::<u8>(d, c, r, err_fn),
                    SampleFormat::I8 => build::<i8>(d, c, r, err_fn),
                    SampleFormat::U16 => build::<u16>(d, c, r, err_fn),
                    SampleFormat::I16 => build::<i16>(d, c, r, err_fn),
                    SampleFormat::I32 => build::<i32>(d, c, r, err_fn),
                    SampleFormat::F32 => build::<f32>(d, c, r, err_fn),
                    SampleFormat::F64 => build::<f64>(d, c, r, err_fn),
                    other => Err(VoiceError::Audio(format!(
                        "format de sortie non pris en charge : {other}"
                    ))),
                };
                match built.and_then(|s| {
                    s.play()
                        .map(|()| s)
                        .map_err(|e| audio_err("démarrage de la sortie", e))
                }) {
                    Ok(stream) => {
                        let _ = ready_tx.send(Ok(()));
                        let _ = stop_rx.recv();
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| audio_err("fil de la sortie", e))?;
        ready_rx
            .recv()
            .map_err(|_| VoiceError::Audio("le fil de la sortie s'est arrêté".into()))??;
        Ok(player)
    }

    /// Flux de sortie perdu : le lecteur est hors service, en créer un nouveau.
    pub fn is_failed(&self) -> bool {
        self.shared.failed.load(Ordering::Relaxed)
    }

    /// Joue `pcm` (16 kHz mono) après les énoncés déjà en file. Un échec (rééchantillonnage,
    /// file pleine, lecteur hors service) est rapporté par [`PlayHandle::error`], l'énoncé étant
    /// alors terminé d'emblée.
    pub fn play(&self, pcm: Vec<f32>) -> PlayHandle {
        let generation = self.shared.generation.load(Ordering::Acquire);
        let handle = |utt: Arc<Utterance>| PlayHandle {
            utt,
            shared: Arc::clone(&self.shared),
        };
        let failed = |pcm: Vec<f32>, e: VoiceError| {
            let utt = Utterance::new(pcm, Vec::new(), generation, QUEUED);
            utt.fail(e);
            handle(Arc::new(utt))
        };
        if self.is_failed() {
            return failed(
                pcm,
                VoiceError::Audio("sortie audio perdue : recréer le lecteur".into()),
            );
        }
        let dev = match to_device_rate(&pcm, self.rate) {
            Ok(dev) => dev,
            Err(e) => return failed(pcm, e),
        };
        if dev.is_empty() {
            return handle(Arc::new(Utterance::new(pcm, dev, generation, DONE)));
        }
        let utt = Arc::new(Utterance::new(pcm, dev, generation, QUEUED));
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        prune(&mut live);
        // Le lecteur référence l'énoncé avant le callback : ce dernier n'en tient jamais la
        // dernière référence.
        live.push(Arc::clone(&utt));
        if self.queue.try_send(Arc::clone(&utt)).is_err() {
            live.pop();
            utt.fail(VoiceError::Audio(format!(
                "file de lecture pleine ({QUEUE_CAPACITY} énoncés)"
            )));
        }
        handle(utt)
    }

    /// Coupe l'énoncé en cours et annule la file (effectif au prochain callback).
    pub fn stop(&self) {
        self.shared.generation.fetch_add(1, Ordering::AcqRel);
        prune(&mut self.live.lock().unwrap_or_else(|e| e.into_inner()));
    }

    /// Gain de lecture, borné à `[0, 2]` ; appliqué aussi à la référence.
    pub fn set_gain(&self, g: f32) {
        let g = if g.is_finite() {
            g.clamp(0.0, MAX_GAIN)
        } else {
            1.0
        };
        self.shared.gain.store(g.to_bits(), Ordering::Relaxed);
    }

    /// Référence pour l'AEC (un seul consommateur).
    pub fn reference(&self) -> RefTap {
        RefTap {
            rx: self.tap_rx.clone(),
            head: None,
            cursor: None,
            shared: Arc::clone(&self.shared),
        }
    }
}

/// Rééchantillonne un énoncé 16 kHz au débit du périphérique (hors callback).
fn to_device_rate(pcm: &[f32], rate: u32) -> Result<Vec<f32>, VoiceError> {
    let mut resampler = Resampler::between(SAMPLE_RATE, rate)?;
    let mut out = Vec::with_capacity(pcm.len() * rate as usize / SAMPLE_RATE as usize + 1);
    resampler.process(pcm, &mut out)?;
    resampler.finish(&mut out)?;
    Ok(out)
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut renderer: Renderer,
    err_fn: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, VoiceError>
where
    T: cpal::SizedSample + FromSample<f32> + Send + 'static,
{
    let shared = Arc::clone(&renderer.shared);
    let clock = Arc::new(StreamClock::default());
    let clock_cb = Arc::clone(&clock);
    let stream = device
        .build_output_stream(
            *config,
            move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
                let ts = info.timestamp();
                let latency = ts
                    .playback
                    .checked_duration_since(ts.callback)
                    .unwrap_or_default();
                shared
                    .latency_us
                    .store(latency.as_micros() as u64, Ordering::Relaxed);
                renderer.fill(
                    data,
                    clock_cb.instant(Instant::now(), ts.callback, ts.playback),
                );
            },
            err_fn,
            None,
        )
        .map_err(|e| audio_err("ouverture de la sortie", e))?;
    clock.calibrate_with(|| stream.now());
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_alloc::{allocs, frees};

    const DEV_RATE: u32 = 48_000;

    struct Rig {
        player: Player,
        renderer: Renderer,
        tap: RefTap,
    }

    fn rig(channels: usize) -> Rig {
        let (player, renderer) = Player::assemble(DEV_RATE, channels, None);
        let tap = player.reference();
        Rig {
            player,
            renderer,
            tap,
        }
    }

    fn state(h: &PlayHandle) -> u8 {
        h.utt.state.load(Ordering::Acquire)
    }

    fn ramp(n: usize) -> Vec<f32> {
        (0..n).map(|i| ((i % 400) as f32 / 400.0) - 0.5).collect()
    }

    fn at(t0: Instant, frames: usize) -> Instant {
        t0 + sample_offset(frames as u64, DEV_RATE)
    }

    /// Joue `periods` callbacks contigus de `frames` trames, le premier à `start`.
    fn run(rig: &mut Rig, start: Instant, frames: usize, periods: usize) -> Vec<f32> {
        let channels = rig.renderer.channels;
        let mut played = Vec::new();
        for p in 0..periods {
            let mut buf = vec![0.0f32; frames * channels];
            rig.renderer.fill(&mut buf, at(start, p * frames));
            played.extend(buf.chunks(channels).map(|f| f[0]));
        }
        played
    }

    /// The end is the device's restitution instant of the last sample (callbacks are stamped
    /// with it, latency included), not the moment it was written.
    #[test]
    fn ends_at_is_when_the_last_sample_is_heard() {
        let mut rig = rig(1);
        let h = rig.player.play(ramp(8_000)); // 0,5 s at 16 kHz = 24 000 device samples
        assert_eq!(h.ends_at(), None);
        let heard_from = Instant::now() + Duration::from_millis(300);
        run(&mut rig, heard_from, 512, 57);
        assert_eq!(state(&h), DONE);
        let end = h.ends_at().unwrap();
        let want = at(heard_from, 24_000);
        assert!(
            abs_diff(end, want) < Duration::from_micros(50),
            "{end:?} vs {want:?}"
        );
    }

    #[test]
    fn reference_is_exactly_the_played_16k_samples() {
        let mut rig = rig(2);
        let src = ramp(8_000); // 0,5 s
        let h = rig.player.play(src.clone());
        let t0 = Instant::now();
        run(&mut rig, t0, 512, 57); // 0,6 s
        assert_eq!(state(&h), DONE);
        assert_eq!(h.started_at(), Some(t0));
        let mut out = vec![1.0; 9_600];
        let played = rig.tap.pull(&mut out, t0);
        assert_eq!(played, src.len());
        assert_eq!(&out[..src.len()], &src[..]);
        assert!(out[src.len()..].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn device_output_follows_the_source() {
        let mut rig = rig(1);
        let src: Vec<f32> = (0..1_600)
            .map(|i| (i as f32 * 300.0 * std::f32::consts::TAU / 16_000.0).sin() * 0.5)
            .collect();
        rig.player.play(src);
        let played = run(&mut rig, Instant::now(), 480, 12);
        // 0,1 s à 48 kHz, puis du silence.
        assert!(played[4_800..].iter().all(|&s| s == 0.0));
        let rms = (played[..4_800].iter().map(|s| s * s).sum::<f32>() / 4_800.0).sqrt();
        assert!((rms - 0.5 / 2f32.sqrt()).abs() < 0.02, "{rms}");
    }

    #[test]
    fn consecutive_pulls_are_contiguous_and_aligned() {
        let mut rig = rig(1);
        let src = ramp(4_800);
        rig.player.play(src.clone());
        let t0 = Instant::now();
        run(&mut rig, t0, 480, 40); // 0,4 s
                                    // Trames micro de 512 capturées sur la même horloge, avec un peu de gigue (< 20 ms)
                                    // sur l'instant de capture, qui ne doit pas casser la continuité.
        let mut got = Vec::new();
        for i in 0..12 {
            let jitter = Duration::from_millis([0, 3, 1, 7][i % 4]);
            let captured = t0 + sample_offset((i * 512) as u64, SAMPLE_RATE) + jitter;
            let mut frame = [0.0; 512];
            rig.tap.pull(&mut frame, captured);
            got.extend_from_slice(&frame);
        }
        assert_eq!(&got[..src.len()], &src[..]);
    }

    #[test]
    fn stale_reference_is_discarded() {
        let mut rig = rig(1);
        let src = ramp(16_000);
        rig.player.play(src.clone());
        let t0 = Instant::now();
        run(&mut rig, t0, 480, 100); // 1 s jouée, jamais consommée
                                     // La première trame micro lue a été capturée à t0 + 0,868 s : elle reçoit ce qui a été
                                     // joué à cet instant, pas le début de l'énoncé.
        let first = 14_400 - 512;
        let mut frame = [0.0; 512];
        let played = rig
            .tap
            .pull(&mut frame, t0 + sample_offset(first as u64, SAMPLE_RATE));
        assert_eq!(played, 512);
        assert_eq!(&frame[..], &src[first..14_400]);
    }

    #[test]
    fn stop_cuts_at_the_next_callback() {
        let mut rig = rig(1);
        let current = rig.player.play(vec![0.3; 16_000]);
        let queued = rig.player.play(vec![0.3; 16_000]);
        let t0 = Instant::now();
        let before = run(&mut rig, t0, 512, 3);
        assert!(before.iter().all(|&s| s != 0.0));
        rig.player.stop();
        let after = run(&mut rig, at(t0, 3 * 512), 512, 1);
        assert!(after.iter().all(|&s| s == 0.0), "un tampon après stop");
        assert!(current.was_stopped() && queued.was_stopped());
        // Ce qui est joué après un stop repart normalement.
        let next = rig.player.play(vec![0.3; 1_600]);
        let resumed = run(&mut rig, at(t0, 4 * 512), 512, 1);
        assert!(resumed.iter().all(|&s| s != 0.0));
        assert_eq!(state(&next), PLAYING);
    }

    /// `stop` puis `play` pendant un callback : le nouvel énoncé est pris dans ce callback,
    /// avant que celui-ci ait vu le `stop` ; le callback suivant ne doit pas le couper.
    #[test]
    fn play_right_after_stop_is_not_cut() {
        let mut rig = rig(1);
        let t0 = Instant::now();
        rig.player.stop();
        let h = rig.player.play(vec![0.3; 16_000]);
        // Prise de l'énoncé au milieu d'un callback commencé avant le `stop`.
        rig.renderer.next_sample(1.0, t0);
        let played = run(&mut rig, at(t0, 1), 512, 2);
        assert!(played.iter().all(|&s| s != 0.0));
        assert_eq!(state(&h), PLAYING);
    }

    #[test]
    fn gain_scales_output_and_reference() {
        let mut rig = rig(1);
        rig.player.set_gain(0.5);
        rig.player.play(vec![0.4; 1_600]);
        let t0 = Instant::now();
        let played = run(&mut rig, t0, 480, 12);
        assert!(played[100..4_000].iter().all(|&s| (s - 0.2).abs() < 0.01));
        let mut out = vec![0.0; 1_600];
        rig.tap.pull(&mut out, t0);
        assert!(out.iter().all(|&s| (s - 0.2).abs() < 1e-6));
    }

    #[test]
    fn utterances_play_in_order() {
        let mut rig = rig(1);
        let a = rig.player.play(vec![0.1; 800]);
        let b = rig.player.play(vec![0.2; 800]);
        let t0 = Instant::now();
        run(&mut rig, t0, 480, 10);
        assert_eq!((state(&a), state(&b)), (DONE, DONE));
        let mut out = vec![0.0; 1_600];
        rig.tap.pull(&mut out, t0);
        assert!(out[..800].iter().all(|&s| (s - 0.1).abs() < 1e-6));
        assert!(out[800..].iter().all(|&s| (s - 0.2).abs() < 1e-6));
    }

    /// Le callback n'alloue ni ne libère rien, y compris quand il arrête un énoncé dont la
    /// poignée a été lâchée, vide une longue file, puis enchaîne sur l'énoncé suivant.
    #[test]
    fn callback_neither_allocates_nor_frees() {
        let mut rig = rig(2);
        let mut buf = vec![0.0f32; 1_024];
        let t0 = Instant::now();
        let mut period = 0;
        let mut counted = (0, 0);
        let mut fill = |rig: &mut Rig, n: usize| {
            for _ in 0..n {
                let (a, f) = (allocs(), frees());
                rig.renderer.fill(&mut buf, at(t0, period * 512));
                counted.0 += allocs() - a;
                counted.1 += frees() - f;
                period += 1;
            }
        };
        let handles: Vec<_> = (0..40).map(|_| rig.player.play(vec![0.1; 160])).collect();
        fill(&mut rig, 10);
        rig.player.stop();
        fill(&mut rig, 1);
        drop(handles);
        let next = rig.player.play(ramp(3_200));
        fill(&mut rig, 5);
        drop(next);
        fill(&mut rig, 20);
        assert_eq!(
            counted,
            (0, 0),
            "(allocations, libérations) dans le callback"
        );
        // Libérés hors callback, au `play` suivant.
        rig.player.play(Vec::new());
        rig.player.play(vec![0.1; 16]);
        assert_eq!(rig.player.live.lock().unwrap().len(), 1);
    }

    /// Un énoncé terminé encore tenu ailleurs (callback, poignée) n'est pas libéré par le
    /// lecteur : sa dernière référence tombe toujours hors du fil audio, ici.
    #[test]
    fn prune_keeps_utterances_still_referenced() {
        let utt = Arc::new(Utterance::new(vec![0.1], vec![0.1], 0, DONE));
        let held_by_callback = Arc::clone(&utt);
        let mut live = vec![utt];
        prune(&mut live);
        assert_eq!(live.len(), 1);
        drop(held_by_callback);
        prune(&mut live);
        assert!(live.is_empty());
    }

    #[test]
    fn partial_reference_block_is_sent_at_the_end_of_each_callback() {
        let mut rig = rig(1);
        rig.player.play(ramp(16_000));
        let t0 = Instant::now();
        run(&mut rig, t0, 96, 1); // 2 ms : 32 échantillons de référence
        assert_eq!(rig.tap.rx.len(), 1);
        let mut out = [0.0; 64];
        assert_eq!(rig.tap.pull(&mut out, t0), 32);
    }

    #[test]
    fn reference_reanchors_after_an_underrun() {
        let mut rig = rig(1);
        let src = ramp(16_000);
        rig.player.play(src.clone());
        let t0 = Instant::now();
        run(&mut rig, t0, 480, 4); // 40 ms = 640 échantillons de référence
                                   // Gigue sous 1 ms : pas de recalage.
        let jitter = Duration::from_micros(500);
        run(&mut rig, at(t0, 4 * 480) + jitter, 480, 1);
        // Sous-régime : le périphérique annonce le callback suivant 5 ms plus tard.
        let gap = Duration::from_millis(5);
        run(&mut rig, at(t0, 5 * 480) + gap, 480, 2);
        let mut out = vec![0.0; 1_200];
        assert_eq!(rig.tap.pull(&mut out, t0), 800 + 320);
        assert_eq!(&out[..800], &src[..800]);
        // 5 ms (80 échantillons) de silence, puis la suite de l'énoncé.
        assert!(out[800..880].iter().all(|&s| s == 0.0));
        assert_eq!(&out[880..1_200], &src[800..1_120]);
    }

    /// Callbacks réveillés avec 0 à 3 ms de gigue : l'horloge calibrée du flux ne la transmet
    /// pas, la référence reste contiguë (aucun recalage parasite à 1 ms).
    #[test]
    fn callback_jitter_does_not_reanchor_the_reference() {
        let mut rig = rig(1);
        let src = ramp(8_000);
        rig.player.play(src.clone());
        let clock = StreamClock::default();
        let t0 = Instant::now();
        let s0 = 3_000_000_000u64;
        clock.calibrate(cpal::StreamInstant::from_nanos(s0), t0);
        for i in 0..55u64 {
            let callback = s0 + i * 10_000_000;
            let jitter = Duration::from_micros((i * 7_919) % 3_000);
            let now = t0 + Duration::from_nanos(i * 10_000_000) + jitter;
            let playback = clock.instant(
                now,
                cpal::StreamInstant::from_nanos(callback),
                cpal::StreamInstant::from_nanos(callback + 12_000_000),
            );
            let mut buf = vec![0.0f32; 480];
            rig.renderer.fill(&mut buf, playback);
        }
        let mut out = vec![0.0; 8_000];
        let start = t0 + Duration::from_millis(12);
        assert_eq!(rig.tap.pull(&mut out, start), src.len());
        assert_eq!(out, src);
    }

    /// ERLE (dB) des 2 dernières secondes quand la référence est datée 5 ms trop tard (l'écho,
    /// trajet direct sans retard, arrive « avant » elle) et lue à `captured_at + lead`.
    fn erle_with_late_reference(lead: Duration) -> f64 {
        use crate::{EchoCanceller, AEC_TAIL_MS, FRAME};
        let mut rig = rig(1);
        // Bruit blanc (splitmix64) : imprévisible à partir de son passé, l'écho qui précède
        // la référence ne peut pas être annulé par hasard.
        let mut seed = 17u64;
        let src: Vec<f32> = (0..6 * 16_000)
            .map(|_| {
                seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
                let mut z = seed;
                z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                z ^= z >> 31;
                0.1 * ((z >> 40) as f32 / 8_388_608.0 - 1.0)
            })
            .collect();
        rig.player.play(src.clone());
        let t0 = Instant::now();
        let late = Duration::from_millis(5);
        let mut aec = EchoCanceller::new(FRAME, AEC_TAIL_MS).unwrap();
        let (mut callbacks, mut mic_e, mut out_e) = (0usize, 0.0f64, 0.0f64);
        let frames = src.len() / FRAME - 2;
        for i in 0..frames {
            // Le lecteur a toujours de l'avance sur la capture.
            while callbacks * 480 < (i + 3) * FRAME * 3 {
                let mut buf = vec![0.0f32; 480];
                rig.renderer.fill(&mut buf, at(t0, callbacks * 480) + late);
                callbacks += 1;
            }
            let mic: Vec<f32> = (i * FRAME..(i + 1) * FRAME)
                .map(|n| 0.8 * src[n] + if n >= 32 { 0.3 * src[n - 32] } else { 0.0 })
                .collect();
            let captured = t0 + sample_offset((i * FRAME) as u64, SAMPLE_RATE);
            let mut reference = [0.0f32; FRAME];
            rig.tap.pull(&mut reference, captured + lead);
            let out = aec.process(&mic, &reference);
            if i * FRAME >= src.len() - 2 * 16_000 - 2 * FRAME {
                mic_e += mic.iter().map(|&v| f64::from(v * v)).sum::<f64>();
                out_e += out.iter().map(|&v| f64::from(v * v)).sum::<f64>();
            }
        }
        10.0 * (mic_e / out_e).log10()
    }

    /// Avance de la référence ([`AEC_REF_LEAD`](crate::AEC_REF_LEAD)) : une référence datée
    /// 5 ms trop tard reste annulée ; sans avance, l'écho la précède et rien n'est annulé.
    #[test]
    fn reference_lead_absorbs_a_5ms_late_reference() {
        let with_lead = erle_with_late_reference(crate::AEC_REF_LEAD);
        let without = erle_with_late_reference(Duration::ZERO);
        eprintln!("avec avance {with_lead:.1} dB, sans {without:.1} dB");
        assert!(with_lead >= 10.0, "avec avance : {with_lead:.1} dB");
        assert!(without < 3.0, "sans avance : {without:.1} dB");
        let t = Instant::now();
        assert_eq!(crate::reference_start(t), t + crate::AEC_REF_LEAD);
    }

    #[test]
    fn full_reference_drops_oldest_blocks() {
        let mut rig = rig(1);
        rig.player.play(ramp(16_000 * 5));
        // 300 callbacks de 10 ms, un bloc complet de 160 chacun.
        run(&mut rig, Instant::now(), 480, 300);
        assert_eq!(rig.tap.dropped_blocks(), 0);
        run(&mut rig, Instant::now(), 480, 150);
        assert_eq!(rig.tap.dropped_blocks(), 50);
        assert_eq!(rig.tap.rx.len(), REF_CAPACITY);
    }

    #[test]
    fn play_reports_resampling_errors() {
        let (player, _renderer) = Player::assemble(0, 1, None);
        let h = player.play(vec![0.1; 160]);
        assert!(h.is_finished());
        assert!(
            matches!(h.error(), Some(VoiceError::Audio(_))),
            "{:?}",
            h.error()
        );
    }

    #[test]
    fn full_queue_is_reported() {
        let rig = rig(1);
        let handles: Vec<_> = (0..=QUEUE_CAPACITY)
            .map(|_| rig.player.play(vec![0.1; 16]))
            .collect();
        assert!(handles[..QUEUE_CAPACITY]
            .iter()
            .all(|h| h.error().is_none()));
        let last = &handles[QUEUE_CAPACITY];
        assert!(last.is_finished());
        assert!(
            matches!(last.error(), Some(VoiceError::Audio(ref m)) if m.contains("pleine")),
            "{:?}",
            last.error()
        );
    }

    #[test]
    fn failed_output_finishes_everything() {
        let rig = rig(1);
        let h = rig.player.play(vec![0.1; 1_600]);
        rig.player.shared.failed.store(true, Ordering::Relaxed);
        assert!(rig.player.is_failed());
        assert!(h.is_finished() && h.error().is_some());
        let next = rig.player.play(vec![0.1; 1_600]);
        assert!(next.is_finished() && next.error().is_some());
    }
}
