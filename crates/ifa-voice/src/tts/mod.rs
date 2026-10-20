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
//! allouer ni bloquer. Pour chaque échantillon 16 kHz effectivement envoyé au périphérique,
//! le callback publie ce même échantillon (gain appliqué) dans la référence, horodaté sur
//! l'horloge de lecture :
//!
//! - cpal donne pour chaque callback l'instant prévu de restitution du premier échantillon
//!   (`OutputCallbackInfo::timestamp().playback`) ; l'écart avec l'instant du callback est la
//!   latence de sortie, reportée sur [`Instant::now`] ;
//! - l'instant de restitution du premier échantillon d'un énoncé sert d'origine ; l'échantillon
//!   16 kHz `j` de l'énoncé est daté `origine + j / 16 000 s`. La dérive d'horloge du
//!   périphérique sur un énoncé (quelques ms sur 30 s à 100 ppm) est absorbée par la queue de
//!   l'AEC.
//!
//! [`RefTap::pull`] restitue ces échantillons sur une fenêtre de temps donnée par l'appelant
//! (l'instant de capture estimé de la trame micro) : un silence est rendu par des zéros, les
//! échantillons trop anciens sont jetés au lieu de décaler la référence.

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::MacSynth;

use crate::{Resampler, VoiceError, SAMPLE_RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat};
use crossbeam_channel::{bounded, unbounded, Receiver, Sender, TrySendError};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
/// Référence conservée au plus (2 s) si l'AEC ne la consomme pas.
const REF_CAPACITY: usize = 200;
/// Gain maximal accepté par [`Player::set_gain`].
const MAX_GAIN: f32 = 2.0;
/// Écart au-delà duquel [`RefTap::pull`] abandonne la continuité et se recale sur l'instant
/// demandé (consommateur en retard ou en avance).
const RESYNC: Duration = Duration::from_millis(20);
/// Intervalle de vérification de [`PlayHandle::wait`].
const WAIT_POLL: Duration = Duration::from_millis(5);

const QUEUED: u8 = 0;
const PLAYING: u8 = 1;
const DONE: u8 = 2;
const STOPPED: u8 = 3;

/// Énoncé à jouer : le signal 16 kHz (source de la référence) et sa version au débit du
/// périphérique (ce qui est réellement envoyé).
struct Utterance {
    src: Vec<f32>,
    dev: Vec<f32>,
    /// Génération d'arrêt au moment de `play` : un `stop` ultérieur l'annule.
    generation: u64,
    state: AtomicU8,
}

impl Utterance {
    fn finished(&self) -> bool {
        self.state.load(Ordering::Acquire) >= DONE
    }
}

/// État partagé entre le lecteur, son callback et la référence.
#[derive(Debug)]
struct PlayerShared {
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

/// Logique du callback de sortie, indépendante de cpal (testée sans périphérique).
struct Renderer {
    rate: u32,
    channels: usize,
    queue: Receiver<Arc<Utterance>>,
    current: Option<Arc<Utterance>>,
    /// Échantillons (au débit du périphérique) déjà joués de l'énoncé courant.
    pos: usize,
    /// Échantillons 16 kHz déjà publiés dans la référence.
    ref_pos: usize,
    /// Instant de restitution du premier échantillon de l'énoncé courant.
    origin: Instant,
    seen_generation: u64,
    shared: Arc<PlayerShared>,
    tap: TapWriter,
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
                self.tap.flush();
            }
        }
        let gain = f32::from_bits(self.shared.gain.load(Ordering::Relaxed));
        let channels = self.channels.max(1);
        for (k, frame) in out.chunks_mut(channels).enumerate() {
            let at = playback_at + frame_offset(k, self.rate);
            let v = self.next_sample(gain, at);
            frame.fill(T::from_sample(v));
        }
    }

    fn next_sample(&mut self, gain: f32, at: Instant) -> f32 {
        if self.current.is_none() {
            while let Ok(utt) = self.queue.try_recv() {
                if utt.generation < self.seen_generation {
                    utt.state.store(STOPPED, Ordering::Release);
                    continue;
                }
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
            let t = self.origin + frame_offset(self.ref_pos, SAMPLE_RATE);
            self.tap.push(s, t);
            self.ref_pos += 1;
        }
        if self.pos >= utt.dev.len() {
            utt.state.store(DONE, Ordering::Release);
            self.current = None;
            self.tap.flush();
        }
        v
    }
}

fn frame_offset(index: usize, rate: u32) -> Duration {
    Duration::from_nanos(index as u64 * 1_000_000_000 / u64::from(rate))
}

/// Suivi d'un énoncé confié au [`Player`].
#[derive(Clone)]
pub struct PlayHandle {
    utt: Arc<Utterance>,
    shared: Arc<PlayerShared>,
}

impl PlayHandle {
    /// Joué jusqu'au bout, arrêté, ou flux de sortie perdu.
    pub fn is_finished(&self) -> bool {
        self.utt.finished() || self.shared.failed.load(Ordering::Relaxed)
    }

    /// Interrompu par [`Player::stop`] (ou par la perte du flux de sortie).
    pub fn was_stopped(&self) -> bool {
        self.utt.state.load(Ordering::Acquire) == STOPPED
            || self.shared.failed.load(Ordering::Relaxed)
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

impl RefTap {
    /// Remplit `out` avec la référence jouée sur la fenêtre `[until - durée(out), until)` et
    /// renvoie le nombre d'échantillons réellement joués (le reste vaut 0 : rien n'était joué).
    ///
    /// Des appels successifs sont contigus : la fenêtre suit la précédente tant que `until`
    /// s'en écarte de moins de 20 ms, sinon elle se recale sur `until`. Les échantillons joués
    /// avant la fenêtre sont jetés ; ceux d'après restent pour l'appel suivant.
    ///
    /// L'appelant passe l'instant de capture estimé de la fin de sa trame micro (par exemple
    /// l'arrivée de la trame) ; le retard acoustique et la latence d'entrée restants sont
    /// absorbés par la queue de l'AEC.
    pub fn pull(&mut self, out: &mut [f32], until: Instant) -> usize {
        out.fill(0.0);
        let n = out.len();
        let span = frame_offset(n, SAMPLE_RATE);
        let wanted = until.checked_sub(span).unwrap_or(until);
        let start = match self.cursor {
            Some(c) if samples_between(c, wanted).unsigned_abs() <= rate_samples(RESYNC) => c,
            _ => wanted,
        };
        self.cursor = Some(start + span);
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

    /// Blocs de 10 ms jetés parce que la référence n'était pas consommée.
    pub fn dropped_blocks(&self) -> u64 {
        self.shared.ref_dropped.load(Ordering::Relaxed)
    }
}

fn rate_samples(d: Duration) -> u64 {
    d.as_nanos() as u64 * u64::from(SAMPLE_RATE) / 1_000_000_000
}

/// Lecteur audio (sortie par défaut, cpal). Les énoncés sont joués dans l'ordre de `play` ;
/// `stop` coupe l'énoncé en cours et vide la file au plus tard au callback suivant, soit en
/// moins d'une période de tampon.
pub struct Player {
    rate: u32,
    queue: Sender<Arc<Utterance>>,
    /// Énoncés non terminés : le callback ne libère donc jamais leur mémoire.
    live: Mutex<Vec<Arc<Utterance>>>,
    shared: Arc<PlayerShared>,
    tap_rx: Receiver<RefBlock>,
    /// Fermé à la destruction : le fil du flux s'arrête.
    _stop: Sender<()>,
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

/// Canaux internes du lecteur, avant ouverture du flux.
struct Parts {
    renderer: Renderer,
    queue: Sender<Arc<Utterance>>,
    tap_rx: Receiver<RefBlock>,
    shared: Arc<PlayerShared>,
}

fn parts(rate: u32, channels: usize) -> Parts {
    let shared = Arc::new(PlayerShared::default());
    let (queue, queue_rx) = unbounded();
    let (tap_tx, tap_rx) = bounded(REF_CAPACITY);
    let renderer = Renderer {
        rate,
        channels,
        queue: queue_rx,
        current: None,
        pos: 0,
        ref_pos: 0,
        origin: Instant::now(),
        seen_generation: 0,
        shared: Arc::clone(&shared),
        tap: TapWriter {
            tx: tap_tx,
            drop_oldest: tap_rx.clone(),
            block: RefBlock {
                samples: [0.0; REF_BLOCK],
                len: 0,
                start: Instant::now(),
            },
            shared: Arc::clone(&shared),
        },
    };
    Parts {
        renderer,
        queue,
        tap_rx,
        shared,
    }
}

impl Player {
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

        let Parts {
            renderer,
            queue,
            tap_rx,
            shared,
        } = parts(rate, channels);
        let (stop_tx, stop_rx) = bounded::<()>(0);
        let (ready_tx, ready_rx) = bounded::<Result<(), VoiceError>>(1);
        let shared_err = Arc::clone(&shared);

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
        Ok(Self {
            rate,
            queue,
            live: Mutex::new(Vec::new()),
            shared,
            tap_rx,
            _stop: stop_tx,
        })
    }

    /// Joue `pcm` (16 kHz mono) après les énoncés déjà en file.
    pub fn play(&self, pcm: Vec<f32>) -> PlayHandle {
        let dev = to_device_rate(&pcm, self.rate).unwrap_or_default();
        let utt = Arc::new(Utterance {
            src: pcm,
            dev,
            generation: self.shared.generation.load(Ordering::Acquire),
            state: AtomicU8::new(QUEUED),
        });
        if utt.dev.is_empty() {
            utt.state.store(DONE, Ordering::Release);
        } else {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            live.retain(|u| !u.finished());
            live.push(Arc::clone(&utt));
            if self.queue.send(Arc::clone(&utt)).is_err() {
                utt.state.store(STOPPED, Ordering::Release);
            }
        }
        PlayHandle {
            utt,
            shared: Arc::clone(&self.shared),
        }
    }

    /// Coupe l'énoncé en cours et annule la file (effectif au prochain callback).
    pub fn stop(&self) {
        self.shared.generation.fetch_add(1, Ordering::AcqRel);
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
    let mut out = Vec::with_capacity(pcm.len() * rate as usize / SAMPLE_RATE as usize + 1);
    let mut resampler = Resampler::between(SAMPLE_RATE, rate)?;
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
    device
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
                renderer.fill(data, Instant::now() + latency);
            },
            err_fn,
            None,
        )
        .map_err(|e| audio_err("ouverture de la sortie", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_alloc::allocs;

    const DEV_RATE: u32 = 48_000;

    struct Rig {
        renderer: Renderer,
        queue: Sender<Arc<Utterance>>,
        tap: RefTap,
        shared: Arc<PlayerShared>,
    }

    fn rig(channels: usize) -> Rig {
        let p = parts(DEV_RATE, channels);
        let tap = RefTap {
            rx: p.tap_rx,
            head: None,
            cursor: None,
            shared: Arc::clone(&p.shared),
        };
        Rig {
            renderer: p.renderer,
            queue: p.queue,
            tap,
            shared: p.shared,
        }
    }

    fn utterance(rig: &Rig, src: Vec<f32>) -> Arc<Utterance> {
        let dev = to_device_rate(&src, DEV_RATE).unwrap();
        let utt = Arc::new(Utterance {
            src,
            dev,
            generation: rig.shared.generation.load(Ordering::Acquire),
            state: AtomicU8::new(QUEUED),
        });
        rig.queue.send(Arc::clone(&utt)).unwrap();
        utt
    }

    fn ramp(n: usize) -> Vec<f32> {
        (0..n).map(|i| ((i % 400) as f32 / 400.0) - 0.5).collect()
    }

    /// Joue `periods` callbacks de `frames` trames à partir de `t0`.
    fn run(rig: &mut Rig, t0: Instant, frames: usize, periods: usize) -> Vec<f32> {
        let channels = rig.renderer.channels;
        let mut played = Vec::new();
        for p in 0..periods {
            let mut buf = vec![0.0f32; frames * channels];
            rig.renderer
                .fill(&mut buf, t0 + frame_offset(p * frames, DEV_RATE));
            played.extend(buf.chunks(channels).map(|f| f[0]));
        }
        played
    }

    #[test]
    fn reference_is_exactly_the_played_16k_samples() {
        let mut rig = rig(2);
        let src = ramp(8_000); // 0,5 s
        let utt = utterance(&rig, src.clone());
        let t0 = Instant::now();
        // 0,6 s de callbacks de 512 trames à 48 kHz.
        run(&mut rig, t0, 512, 57);
        assert_eq!(utt.state.load(Ordering::Acquire), DONE);
        let mut out = vec![1.0; 9_600];
        let played = rig.tap.pull(&mut out, t0 + Duration::from_millis(600));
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
        utterance(&rig, src);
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
        utterance(&rig, src.clone());
        let t0 = Instant::now();
        run(&mut rig, t0, 480, 40); // 0,4 s
                                    // L'énoncé commence à t0 : trames de 512 sur l'horloge de lecture, avec un peu de
                                    // gigue sur `until` (< 20 ms) qui ne doit pas casser la continuité.
        let mut got = Vec::new();
        for i in 0..12 {
            let jitter = Duration::from_millis([0, 3, 1, 7][i % 4]);
            let until = t0 + frame_offset((i + 1) * 512, SAMPLE_RATE) + jitter;
            let mut frame = [0.0; 512];
            rig.tap.pull(&mut frame, until);
            got.extend_from_slice(&frame);
        }
        assert_eq!(&got[..src.len()], &src[..]);
    }

    #[test]
    fn stale_reference_is_discarded() {
        let mut rig = rig(1);
        let src = ramp(16_000);
        utterance(&rig, src.clone());
        let t0 = Instant::now();
        run(&mut rig, t0, 480, 100); // 1 s jouée, jamais consommée
                                     // Le consommateur arrive à t0 + 0,9 s : il reçoit ce qui a été joué dans
                                     // [0,868 ; 0,9 s), pas le début de l'énoncé.
        let mut frame = [0.0; 512];
        let played = rig.tap.pull(&mut frame, t0 + Duration::from_millis(900));
        assert_eq!(played, 512);
        let first = 14_400 - 512;
        assert_eq!(&frame[..], &src[first..14_400]);
    }

    #[test]
    fn stop_cuts_at_the_next_callback() {
        let mut rig = rig(1);
        let utt = utterance(&rig, vec![0.3; 16_000]);
        let queued = utterance(&rig, vec![0.3; 16_000]);
        let t0 = Instant::now();
        let before = run(&mut rig, t0, 512, 3);
        assert!(before.iter().all(|&s| s != 0.0));
        rig.shared.generation.fetch_add(1, Ordering::AcqRel);
        let after = run(&mut rig, t0, 512, 1);
        assert!(after.iter().all(|&s| s == 0.0), "un tampon après stop");
        assert_eq!(utt.state.load(Ordering::Acquire), STOPPED);
        run(&mut rig, t0, 512, 1);
        assert_eq!(queued.state.load(Ordering::Acquire), STOPPED);
        // Ce qui est joué après un stop repart normalement.
        let next = utterance(&rig, vec![0.3; 1_600]);
        let resumed = run(&mut rig, t0, 512, 1);
        assert!(resumed.iter().all(|&s| s != 0.0));
        assert_eq!(next.state.load(Ordering::Acquire), PLAYING);
    }

    /// `stop` puis `play` pendant un callback : le nouvel énoncé est pris dans ce callback,
    /// avant que celui-ci ait vu le `stop` ; le callback suivant ne doit pas le couper.
    #[test]
    fn play_right_after_stop_is_not_cut() {
        let mut rig = rig(1);
        let t0 = Instant::now();
        rig.shared.generation.fetch_add(1, Ordering::AcqRel);
        let utt = utterance(&rig, vec![0.3; 16_000]);
        // Prise de l'énoncé au milieu d'un callback commencé avant le `stop`.
        rig.renderer.next_sample(1.0, t0);
        let played = run(&mut rig, t0, 512, 2);
        assert!(played.iter().all(|&s| s != 0.0));
        assert_eq!(utt.state.load(Ordering::Acquire), PLAYING);
    }

    #[test]
    fn gain_scales_output_and_reference() {
        let mut rig = rig(1);
        rig.shared.gain.store(0.5f32.to_bits(), Ordering::Relaxed);
        utterance(&rig, vec![0.4; 1_600]);
        let t0 = Instant::now();
        let played = run(&mut rig, t0, 480, 12);
        assert!(played[100..4_000].iter().all(|&s| (s - 0.2).abs() < 0.01));
        let mut out = vec![0.0; 1_600];
        rig.tap.pull(&mut out, t0 + Duration::from_millis(100));
        assert!(out.iter().all(|&s| (s - 0.2).abs() < 1e-6));
    }

    #[test]
    fn utterances_play_in_order() {
        let mut rig = rig(1);
        let a = utterance(&rig, vec![0.1; 800]);
        let b = utterance(&rig, vec![0.2; 800]);
        let t0 = Instant::now();
        run(&mut rig, t0, 480, 10);
        assert_eq!(a.state.load(Ordering::Acquire), DONE);
        assert_eq!(b.state.load(Ordering::Acquire), DONE);
        let mut out = vec![0.0; 1_600];
        rig.tap.pull(&mut out, t0 + Duration::from_millis(100));
        assert!(out[..800].iter().all(|&s| (s - 0.1).abs() < 1e-6));
        assert!(out[800..].iter().all(|&s| (s - 0.2).abs() < 1e-6));
    }

    #[test]
    fn callback_does_not_allocate() {
        let mut rig = rig(2);
        utterance(&rig, ramp(16_000));
        let mut buf = vec![0.0f32; 1_024];
        let t0 = Instant::now();
        let before = allocs();
        for p in 0..120 {
            rig.renderer
                .fill(&mut buf, t0 + frame_offset(p * 512, DEV_RATE));
        }
        assert_eq!(allocs(), before, "le callback ne doit pas allouer");
    }

    #[test]
    fn full_reference_drops_oldest_blocks() {
        let mut rig = rig(1);
        utterance(&rig, ramp(16_000 * 3));
        run(&mut rig, Instant::now(), 480, 300); // 3 s pour 2 s de capacité
        assert_eq!(rig.tap.dropped_blocks(), 100);
        assert_eq!(rig.tap.rx.len(), REF_CAPACITY);
    }
}
