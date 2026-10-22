//! Sources audio : fichier WAV (tests, mesures) et micro (cpal).
//!
//! Toutes délivrent des trames de [`FRAME`] échantillons mono à [`SAMPLE_RATE`], datées si
//! besoin par l'instant de capture de leur premier échantillon ([`AudioSource::next_frame_timed`]),
//! sur la même horloge ([`Instant`]) que la référence du lecteur : l'annulation d'écho aligne
//! ainsi micro et référence.

use crate::{RawRing, Resampler, VoiceError, FRAME, SAMPLE_RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::StreamInstant;
use cpal::{FromSample, Sample, SampleFormat};
use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender, TrySendError};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Durée d'une trame (32 ms).
const FRAME_DURATION: Duration = Duration::from_millis(32);

/// Flux de trames audio.
pub trait AudioSource: Send {
    /// Trame suivante ; `None` = fin du flux (fichier). Le micro ne renvoie jamais `None`.
    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError>;

    /// Comme [`next_frame`](Self::next_frame), avec l'instant de capture du premier
    /// échantillon de la trame. Par défaut, approximation : la trame vient d'être capturée
    /// (maintenant − 32 ms).
    fn next_frame_timed(&mut self) -> Result<Option<([f32; FRAME], Instant)>, VoiceError> {
        let frame = self.next_frame()?;
        let now = Instant::now();
        Ok(frame.map(|f| (f, now.checked_sub(FRAME_DURATION).unwrap_or(now))))
    }

    /// Channels 0 and 1 at the device rate, for the side of a knock; `None` by default.
    fn raw_ring(&self) -> Option<RawRing> {
        None
    }
}

/// Durée de `index` échantillons à `rate` Hz.
pub(crate) fn sample_offset(index: u64, rate: u32) -> Duration {
    Duration::from_nanos((u128::from(index) * 1_000_000_000 / u128::from(rate.max(1))) as u64)
}

/// Reporte l'instant de flux `at` sur l'horloge [`Instant`], sachant que l'instant de flux
/// `stream` correspond à `instant`.
fn device_instant(instant: Instant, stream: StreamInstant, at: StreamInstant) -> Instant {
    match at.checked_duration_since(stream) {
        Some(ahead) => instant + ahead,
        None => {
            let behind = stream.saturating_duration_since(at);
            instant.checked_sub(behind).unwrap_or(instant)
        }
    }
}

/// Horloge d'un flux cpal reportée sur [`Instant`]. Sert au micro (instant de capture, dans le
/// passé) comme au lecteur (instant de restitution, dans le futur).
///
/// L'instant `callback` de cpal est l'instant hôte du tampon, pas celui où le callback s'exécute
/// : le reporter sur [`Instant::now`] à chaque callback ajouterait la gigue de réveil du fil
/// audio. Les deux horloges avancent au même rythme (temps machine sur macOS, et l'horloge
/// monotone de chaque hôte cpal) : une seule correspondance par flux suffit. Elle est prise à
/// l'ouverture ([`calibrate`](Self::calibrate), avec `Stream::now`) ; à défaut, au premier
/// callback.
#[derive(Debug, Default)]
pub(crate) struct StreamClock {
    anchor: OnceLock<(StreamInstant, Instant)>,
}

impl StreamClock {
    /// Fixe la correspondance : `stream_now` (horloge du flux) et `now` lus au même moment.
    /// Sans effet si elle est déjà fixée.
    pub(crate) fn calibrate(&self, stream_now: StreamInstant, now: Instant) {
        let _ = self.anchor.set((stream_now, now));
    }

    /// Lit les deux horloges l'une contre l'autre (milieu de deux lectures d'[`Instant`]).
    pub(crate) fn calibrate_with(&self, stream_now: impl FnOnce() -> StreamInstant) {
        let before = Instant::now();
        let stream = stream_now();
        let after = Instant::now();
        self.calibrate(stream, before + (after - before) / 2);
    }

    /// Instant de `at` ; `now` et `callback` ne servent qu'à calibrer au premier callback si
    /// [`calibrate`](Self::calibrate) n'a pas été appelé. N'alloue pas.
    pub(crate) fn instant(
        &self,
        now: Instant,
        callback: StreamInstant,
        at: StreamInstant,
    ) -> Instant {
        let &(stream, instant) = self.anchor.get_or_init(|| (callback, now));
        device_instant(instant, stream, at)
    }
}

fn audio_err(context: &str, e: impl std::fmt::Display) -> VoiceError {
    VoiceError::Audio(format!("{context} : {e}"))
}

/// Source lisant un fichier WAV entier en mémoire, converti en 16 kHz mono.
pub struct WavSource {
    samples: Vec<f32>,
    pos: usize,
    realtime: bool,
    started: Option<Instant>,
}

impl WavSource {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, VoiceError> {
        let path = path.as_ref();
        let mut reader = hound::WavReader::open(path)
            .map_err(|e| audio_err(&format!("lecture de {}", path.display()), e))?;
        let spec = reader.spec();
        if spec.sample_rate == 0 || spec.channels == 0 {
            return Err(VoiceError::Audio(format!(
                "en-tête WAV invalide ({} Hz, {} canaux) : {}",
                spec.sample_rate,
                spec.channels,
                path.display()
            )));
        }
        let channels = usize::from(spec.channels);
        let interleaved: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Float => reader
                .samples::<f32>()
                .collect::<Result<_, _>>()
                .map_err(|e| audio_err("lecture WAV", e))?,
            hound::SampleFormat::Int => {
                let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
                reader
                    .samples::<i32>()
                    .map(|s| s.map(|v| v as f32 * scale))
                    .collect::<Result<_, _>>()
                    .map_err(|e| audio_err("lecture WAV", e))?
            }
        };
        let mono: Vec<f32> = interleaved
            .chunks_exact(channels)
            .map(|f| f.iter().sum::<f32>() / channels as f32)
            .collect();
        let mut samples =
            Vec::with_capacity(mono.len() * SAMPLE_RATE as usize / spec.sample_rate as usize + 1);
        let mut resampler = Resampler::new(spec.sample_rate)?;
        resampler.process(&mono, &mut samples)?;
        resampler.finish(&mut samples)?;
        Ok(Self {
            samples,
            pos: 0,
            realtime: false,
            started: None,
        })
    }

    /// Cadence la lecture en temps réel (une trame toutes les 32 ms), pour mesurer le
    /// processeur dans des conditions proches du micro.
    pub fn realtime(mut self, realtime: bool) -> Self {
        self.realtime = realtime;
        self
    }
}

impl AudioSource for WavSource {
    /// Horloge du fichier : la première trame est datée du premier appel, les suivantes de
    /// 32 ms en 32 ms (exact en temps réel, fictif sinon).
    fn next_frame_timed(&mut self) -> Result<Option<([f32; FRAME], Instant)>, VoiceError> {
        let start = *self.started.get_or_insert_with(Instant::now);
        let at = start + sample_offset(self.pos as u64, SAMPLE_RATE);
        Ok(self.next_frame()?.map(|f| (f, at)))
    }

    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError> {
        if self.pos >= self.samples.len() {
            return Ok(None);
        }
        if self.realtime {
            let start = *self.started.get_or_insert_with(Instant::now);
            let due = start + FRAME_DURATION * (self.pos / FRAME) as u32;
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
        }
        let end = (self.pos + FRAME).min(self.samples.len());
        let mut frame = [0.0; FRAME];
        frame[..end - self.pos].copy_from_slice(&self.samples[self.pos..end]);
        self.pos = end;
        Ok(Some(frame))
    }
}

/// Durée de tampon entre le callback audio et le lecteur.
const MIC_BUFFER_SECONDS: usize = 2;
/// Taille des blocs mono envoyés par le callback (échantillons au débit du périphérique).
const MIC_BLOCK: usize = 512;
/// Sans aucune donnée du micro pendant ce délai, le flux est considéré comme bloqué.
const STALL_TIMEOUT: Duration = Duration::from_secs(3);
/// Intervalle de vérification de l'état du flux pendant l'attente.
const POLL: Duration = Duration::from_millis(250);

/// Bloc mono du callback et instant de capture de son premier échantillon.
#[derive(Clone, Copy)]
struct MicBlock {
    samples: [f32; MIC_BLOCK],
    captured_at: Instant,
}

/// Blocs datés conservés pour dater les trames (bien plus que le retard du rééchantillonneur).
const MAX_STAMPS: usize = 64;

/// État partagé entre le callback, le gestionnaire d'erreurs cpal et le lecteur.
#[derive(Debug, Default)]
struct MicShared {
    /// Erreur fatale du flux (périphérique perdu, flux invalidé…).
    failed: AtomicBool,
    /// Échantillons jetés (au débit du périphérique) parce que le lecteur a pris du retard.
    dropped: AtomicU64,
    /// Erreurs non fatales (sous/sur-régimes, changement de route audio…).
    glitches: AtomicU64,
}

/// Seules les erreurs qui arrêtent le flux le font échouer ; les autres sont comptées.
fn on_stream_error(shared: &MicShared, error: &cpal::Error) {
    use cpal::ErrorKind as K;
    let fatal = matches!(
        error.kind(),
        K::DeviceNotAvailable
            | K::StreamInvalidated
            | K::HostUnavailable
            | K::PermissionDenied
            | K::BackendError
            | K::Other
    );
    if fatal {
        shared.failed.store(true, Ordering::Relaxed);
    } else {
        shared.glitches.fetch_add(1, Ordering::Relaxed);
    }
}

/// Formats d'échantillons acceptés du micro.
fn is_supported(format: SampleFormat) -> bool {
    use SampleFormat as F;
    matches!(
        format,
        F::U8 | F::I8 | F::U16 | F::I16 | F::I24 | F::I32 | F::F32 | F::F64
    )
}

/// Source micro par défaut. Un fil dédié possède le flux cpal (non `Send` sur macOS) ; le
/// callback ne bloque ni n'alloue jamais : si le lecteur prend du retard, les blocs les plus
/// anciens sont jetés (et comptés, voir [`MicSource::dropped_samples`]).
pub struct MicSource {
    rx: Receiver<MicBlock>,
    resampler: Resampler,
    raw: Vec<f32>,
    pending: Vec<f32>,
    /// Débit du périphérique.
    rate: u32,
    /// Échantillons (débit du périphérique) passés au rééchantillonneur.
    fed: u64,
    /// Échantillons 16 kHz déjà rendus en trames (rang de `pending[0]`).
    emitted: u64,
    /// `(rang du premier échantillon, instant de capture)` des derniers blocs reçus.
    stamps: VecDeque<(u64, Instant)>,
    shared: Arc<MicShared>,
    stall_timeout: Duration,
    /// Channels 0 and 1 at the device rate, for the side of a knock (`open(true)`, ≥ 2 channels).
    ring: Option<RawRing>,
    /// Channels of the input device.
    channels: u16,
    /// Fermé à la destruction : le fil du flux s'arrête.
    _stop: Sender<()>,
}

impl MicSource {
    /// Ouvre le micro par défaut. Déclenche l'autorisation macOS : ne jamais appeler dans les
    /// tests automatiques.
    pub fn open_default() -> Result<Self, VoiceError> {
        Self::open(false)
    }

    /// Like [`open_default`](Self::open_default); with `raw_ring`, also keeps the last 250 ms
    /// of channels 0 and 1 at the device rate when the device has ≥ 2 channels
    /// ([`raw_ring`](Self::raw_ring)). Triggers the macOS prompt: never call it from a test.
    pub fn open(raw_ring: bool) -> Result<Self, VoiceError> {
        let (stop_tx, stop_rx) = bounded::<()>(0);
        let (ready_tx, ready_rx) = bounded::<Result<u32, VoiceError>>(1);
        let shared = Arc::new(MicShared::default());

        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| VoiceError::Audio("aucun micro disponible".into()))?;
        let config = device
            .default_input_config()
            .map_err(|e| audio_err("configuration du micro", e))?;
        let rate = config.sample_rate();
        let channels = usize::from(config.channels());
        let format = config.sample_format();
        if !is_supported(format) {
            return Err(VoiceError::Audio(format!(
                "format micro non pris en charge : {format}"
            )));
        }
        let stream_config: cpal::StreamConfig = config.into();
        let device_channels = channels as u16;
        let ring = if raw_ring {
            RawRing::new(device_channels, rate)
        } else {
            None
        };
        let ring_cb = ring.clone();

        let capacity = MIC_BUFFER_SECONDS * rate as usize / MIC_BLOCK;
        let (tx, rx) = bounded::<MicBlock>(capacity.max(2));
        let drop_oldest = rx.clone();
        let shared_cb = Arc::clone(&shared);

        std::thread::Builder::new()
            .name("ifa-mic".into())
            .spawn(move || {
                let shared_err = Arc::clone(&shared_cb);
                let sink = BlockSink::new(channels, rate, tx, drop_oldest, shared_cb, ring_cb);
                let err_fn = move |e: cpal::Error| on_stream_error(&shared_err, &e);
                let d = &device;
                let c = &stream_config;
                let built = match format {
                    SampleFormat::U8 => build::<u8>(d, c, sink, err_fn),
                    SampleFormat::I8 => build::<i8>(d, c, sink, err_fn),
                    SampleFormat::U16 => build::<u16>(d, c, sink, err_fn),
                    SampleFormat::I16 => build::<i16>(d, c, sink, err_fn),
                    SampleFormat::I24 => build::<cpal::I24>(d, c, sink, err_fn),
                    SampleFormat::I32 => build::<i32>(d, c, sink, err_fn),
                    SampleFormat::F32 => build::<f32>(d, c, sink, err_fn),
                    SampleFormat::F64 => build::<f64>(d, c, sink, err_fn),
                    other => Err(VoiceError::Audio(format!(
                        "format micro non pris en charge : {other}"
                    ))),
                };
                match built.and_then(|s| {
                    s.play()
                        .map(|()| s)
                        .map_err(|e| audio_err("démarrage du micro", e))
                }) {
                    Ok(stream) => {
                        let _ = ready_tx.send(Ok(rate));
                        // Garde le flux vivant jusqu'à la destruction de MicSource.
                        let _ = stop_rx.recv();
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| audio_err("fil du micro", e))?;

        let rate = ready_rx
            .recv()
            .map_err(|_| VoiceError::Audio("le fil du micro s'est arrêté".into()))??;
        let mut source = Self::from_channel(rx, rate, shared, stop_tx)?;
        source.ring = ring;
        source.channels = device_channels;
        Ok(source)
    }

    fn from_channel(
        rx: Receiver<MicBlock>,
        rate: u32,
        shared: Arc<MicShared>,
        stop: Sender<()>,
    ) -> Result<Self, VoiceError> {
        Ok(Self {
            rx,
            resampler: Resampler::new(rate)?,
            raw: Vec::new(),
            pending: Vec::new(),
            rate,
            fed: 0,
            emitted: 0,
            stamps: VecDeque::with_capacity(MAX_STAMPS + 1),
            shared,
            stall_timeout: STALL_TIMEOUT,
            ring: None,
            channels: 1,
            _stop: stop,
        })
    }

    #[cfg(test)]
    fn stall_after(mut self, timeout: Duration) -> Self {
        self.stall_timeout = timeout;
        self
    }

    /// Échantillons jetés depuis l'ouverture (au débit du périphérique) parce que le lecteur
    /// n'a pas suivi.
    pub fn dropped_samples(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    /// The raw two-channel ring: `None` unless opened with `open(true)` on a device with ≥ 2
    /// channels. Clones share the ring.
    pub fn raw_ring(&self) -> Option<RawRing> {
        self.ring.clone()
    }

    /// Channels of the input device (the side of a knock needs ≥ 2).
    pub fn raw_channels(&self) -> u16 {
        self.channels
    }

    /// Erreurs non fatales du flux depuis l'ouverture (sous/sur-régimes, changement de route
    /// audio…) : signalées par cpal, elles n'arrêtent pas la capture.
    pub fn stream_glitches(&self) -> u64 {
        self.shared.glitches.load(Ordering::Relaxed)
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut sink: BlockSink,
    err_fn: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, VoiceError>
where
    T: cpal::SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let clock = Arc::new(StreamClock::default());
    let clock_cb = Arc::clone(&clock);
    let stream = device
        .build_input_stream(
            *config,
            move |data: &[T], info: &cpal::InputCallbackInfo| {
                let ts = info.timestamp();
                let first = clock_cb.instant(Instant::now(), ts.callback, ts.capture);
                sink.push(data.iter().map(|&s| f32::from_sample(s)), first);
            },
            err_fn,
            None,
        )
        .map_err(|e| audio_err("ouverture du micro", e))?;
    clock.calibrate_with(|| stream.now());
    Ok(stream)
}

/// Ramène en mono (moyenne en stéréo, canal 0 au-delà : les canaux d'une interface
/// multivoies sont souvent vides ou sans rapport), découpe en blocs fixes et les envoie par
/// valeur, sans allouer ni bloquer.
struct BlockSink {
    channels: usize,
    tx: Sender<MicBlock>,
    drop_oldest: Receiver<MicBlock>,
    shared: Arc<MicShared>,
    /// Débit du périphérique (datation des échantillons).
    rate: u32,
    block: MicBlock,
    len: usize,
    /// Rang du prochain échantillon dans la trame entrelacée.
    channel: usize,
    /// Somme des canaux de la trame en cours (stéréo).
    sum: f32,
    ring: Option<RawRing>,
    /// Channels 0 and 1 of the current frame, for the ring.
    raw: [f32; 2],
}

impl BlockSink {
    fn new(
        channels: usize,
        rate: u32,
        tx: Sender<MicBlock>,
        drop_oldest: Receiver<MicBlock>,
        shared: Arc<MicShared>,
        ring: Option<RawRing>,
    ) -> Self {
        Self {
            channels: channels.max(1),
            tx,
            drop_oldest,
            shared,
            rate,
            block: MicBlock {
                samples: [0.0; MIC_BLOCK],
                captured_at: Instant::now(),
            },
            len: 0,
            channel: 0,
            sum: 0.0,
            ring,
            raw: [0.0; 2],
        }
    }

    /// `first` : instant de capture de la première trame de `samples`.
    fn push(&mut self, samples: impl Iterator<Item = f32>, first: Instant) {
        let ring = self.ring.take();
        let mut raw = ring.as_ref().and_then(|r| r.writer(first));
        let mut frame = 0u64;
        for s in samples {
            if self.channel == 0 || self.channels == 2 {
                self.sum += s;
            }
            if self.channel < 2 {
                self.raw[self.channel] = s;
            }
            self.channel += 1;
            if self.channel < self.channels {
                continue;
            }
            self.channel = 0;
            let mono = if self.channels == 2 {
                self.sum * 0.5
            } else {
                self.sum
            };
            self.sum = 0.0;
            if let Some(w) = &mut raw {
                w.push(self.raw[0], self.raw[1]);
            }
            if self.len == 0 {
                self.block.captured_at = first + sample_offset(frame, self.rate);
            }
            frame += 1;
            self.block.samples[self.len] = mono;
            self.len += 1;
            if self.len == MIC_BLOCK {
                self.len = 0;
                self.send_block();
            }
        }
        drop(raw);
        self.ring = ring;
    }

    fn send_block(&mut self) {
        let mut block = self.block;
        // Canal plein : on jette le bloc le plus ancien, puis on réessaie.
        for _ in 0..2 {
            match self.tx.try_send(block) {
                Ok(()) | Err(TrySendError::Disconnected(_)) => return,
                Err(TrySendError::Full(b)) => {
                    block = b;
                    if self.drop_oldest.try_recv().is_ok() {
                        self.shared
                            .dropped
                            .fetch_add(MIC_BLOCK as u64, Ordering::Relaxed);
                    }
                }
            }
        }
        // Toujours plein (le lecteur a rempli entre-temps) : c'est ce bloc qui est perdu.
        self.shared
            .dropped
            .fetch_add(MIC_BLOCK as u64, Ordering::Relaxed);
    }
}

impl MicSource {
    /// Instant de capture de l'échantillon 16 kHz de rang `index` : le rééchantillonneur
    /// compense son retard, donc ce rang correspond à l'échantillon `index × débit / 16 000`
    /// des blocs reçus, daté à partir du bloc qui le contient. Un bloc jeté (lecteur en retard)
    /// ou un saut d'horloge est ainsi pris en compte au bloc suivant.
    fn captured_at(&mut self, index: u64) -> Instant {
        let device = (u128::from(index) * u128::from(self.rate) / u128::from(SAMPLE_RATE)) as u64;
        while self.stamps.len() > 1 && self.stamps[1].0 <= device {
            self.stamps.pop_front();
        }
        match self.stamps.front() {
            Some(&(first, at)) if first <= device => at + sample_offset(device - first, self.rate),
            Some(&(first, at)) => at
                .checked_sub(sample_offset(first - device, self.rate))
                .unwrap_or(at),
            None => Instant::now(),
        }
    }
}

impl AudioSource for MicSource {
    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError> {
        Ok(self.next_frame_timed()?.map(|(frame, _)| frame))
    }

    fn raw_ring(&self) -> Option<RawRing> {
        self.ring.clone()
    }

    fn next_frame_timed(&mut self) -> Result<Option<([f32; FRAME], Instant)>, VoiceError> {
        let mut last_data = Instant::now();
        while self.pending.len() < FRAME {
            if self.shared.failed.load(Ordering::Relaxed) {
                return Err(VoiceError::Audio(
                    "le flux du micro s'est interrompu".into(),
                ));
            }
            let waited = last_data.elapsed();
            if waited >= self.stall_timeout {
                return Err(VoiceError::Audio(format!(
                    "micro silencieux : aucune donnée depuis {} s (flux bloqué)",
                    self.stall_timeout.as_secs_f32()
                )));
            }
            match self.rx.recv_timeout(POLL.min(self.stall_timeout - waited)) {
                Ok(block) => {
                    last_data = Instant::now();
                    if self.stamps.len() == MAX_STAMPS {
                        self.stamps.pop_front();
                    }
                    self.stamps.push_back((self.fed, block.captured_at));
                    self.fed += MIC_BLOCK as u64;
                    self.raw.clear();
                    self.resampler.process(&block.samples, &mut self.raw)?;
                    self.pending.extend_from_slice(&self.raw);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(VoiceError::Audio(
                        "le flux du micro s'est interrompu".into(),
                    ))
                }
            }
        }
        let at = self.captured_at(self.emitted);
        let mut frame = [0.0; FRAME];
        frame.copy_from_slice(&self.pending[..FRAME]);
        self.pending.drain(..FRAME);
        self.emitted += FRAME as u64;
        Ok(Some((frame, at)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_alloc::{allocs, frees};

    fn sink(channels: usize, capacity: usize) -> (BlockSink, Receiver<MicBlock>) {
        sink_with_ring(channels, capacity, None)
    }

    fn sink_with_ring(
        channels: usize,
        capacity: usize,
        ring: Option<RawRing>,
    ) -> (BlockSink, Receiver<MicBlock>) {
        let (tx, rx) = bounded(capacity);
        let shared = Arc::new(MicShared::default());
        (
            BlockSink::new(channels, SAMPLE_RATE, tx, rx.clone(), shared, ring),
            rx,
        )
    }

    #[test]
    fn ring_callback_does_not_allocate() {
        let ring = RawRing::new(2, SAMPLE_RATE).unwrap();
        let (mut sink, _rx) = sink_with_ring(2, 64, Some(ring.clone()));
        let data = vec![0.25f32; MIC_BLOCK * 2 * 10];
        let t0 = Instant::now();
        sink.push(data.iter().copied(), t0); // the first lock may set up the mutex
        let (a, f) = (allocs(), frees());
        for k in 1..4u64 {
            let at = t0 + sample_offset(k * MIC_BLOCK as u64 * 10, SAMPLE_RATE);
            sink.push(data.iter().copied(), at);
        }
        assert_eq!(allocs(), a, "the callback must not allocate");
        assert_eq!(frees(), f, "the callback must not free");
        assert!(ring.window(t0 + Duration::from_millis(1_200), 20).is_some());
    }

    #[test]
    fn ring_keeps_channels_0_and_1_at_the_device_rate() {
        let ring = RawRing::new(4, 48_000).unwrap();
        let (tx, rx) = bounded(64);
        let shared = Arc::new(MicShared::default());
        let mut sink = BlockSink::new(4, 48_000, tx, rx, shared, Some(ring.clone()));
        let t0 = Instant::now();
        sink.push(
            [0.5, -0.25, 0.0, -0.9].into_iter().cycle().take(4 * 4_800),
            t0,
        );
        let ([a, b], rate) = ring.window(t0 + Duration::from_millis(50), 20).unwrap();
        assert_eq!(rate, 48_000);
        assert_eq!(a.len(), 960);
        assert!(a.iter().all(|s| *s == 0.5) && b.iter().all(|s| *s == -0.25));
    }

    #[test]
    fn callback_does_not_allocate() {
        let (mut sink, rx) = sink(2, 4);
        let data = vec![0.25f32; MIC_BLOCK * 2 * 10]; // 10 blocs stéréo, canal saturé
        let (a, f) = (allocs(), frees());
        sink.push(data.iter().copied(), Instant::now());
        assert_eq!(allocs(), a, "le callback ne doit pas allouer");
        assert_eq!(frees(), f, "le callback ne doit pas libérer");
        assert_eq!(rx.len(), 4);
    }

    #[test]
    fn full_channel_counts_dropped_samples() {
        let (mut sink, rx) = sink(1, 2);
        sink.push(std::iter::repeat_n(0.1, MIC_BLOCK * 5), Instant::now());
        // 5 blocs pour 2 places : les 3 plus anciens sont jetés.
        assert_eq!(rx.len(), 2);
        assert_eq!(
            sink.shared.dropped.load(Ordering::Relaxed),
            3 * MIC_BLOCK as u64
        );
    }

    #[test]
    fn stereo_is_averaged_and_multichannel_takes_channel_0() {
        let (mut stereo, rx) = sink(2, 2);
        stereo.push(
            [0.2, 0.4].into_iter().cycle().take(MIC_BLOCK * 2),
            Instant::now(),
        );
        let block = rx.try_recv().unwrap().samples;
        assert!(block.iter().all(|s| (s - 0.3).abs() < 1e-6), "{}", block[0]);

        let (mut multi, rx) = sink(4, 2);
        multi.push(
            [0.5, 0.0, 0.0, -0.9]
                .into_iter()
                .cycle()
                .take(MIC_BLOCK * 4),
            Instant::now(),
        );
        let block = rx.try_recv().unwrap().samples;
        assert!(block.iter().all(|s| *s == 0.5), "{}", block[0]);
    }

    #[test]
    fn only_fatal_stream_errors_fail_the_source() {
        let shared = MicShared::default();
        on_stream_error(&shared, &cpal::Error::new(cpal::ErrorKind::Xrun));
        on_stream_error(&shared, &cpal::Error::new(cpal::ErrorKind::DeviceChanged));
        assert!(!shared.failed.load(Ordering::Relaxed));
        assert_eq!(shared.glitches.load(Ordering::Relaxed), 2);
        for kind in [
            cpal::ErrorKind::DeviceNotAvailable,
            cpal::ErrorKind::StreamInvalidated,
            cpal::ErrorKind::BackendError,
        ] {
            let shared = MicShared::default();
            on_stream_error(&shared, &cpal::Error::new(kind));
            assert!(shared.failed.load(Ordering::Relaxed), "{kind:?}");
        }
    }

    #[test]
    fn unsigned_formats_are_centred() {
        assert_eq!(f32::from_sample(128u8), 0.0);
        assert_eq!(f32::from_sample(32768u16), 0.0);
        assert_eq!(f32::from_sample(cpal::I24::EQUILIBRIUM), 0.0);
        assert_eq!(f32::from_sample(0.5f64), 0.5);
        for format in [
            SampleFormat::U8,
            SampleFormat::I8,
            SampleFormat::U16,
            SampleFormat::I16,
            SampleFormat::I24,
            SampleFormat::I32,
            SampleFormat::F32,
            SampleFormat::F64,
        ] {
            assert!(is_supported(format), "{format}");
        }
    }

    fn mic(stall: Duration) -> (MicSource, Sender<MicBlock>, Sender<()>) {
        mic_at(SAMPLE_RATE, stall)
    }

    fn mic_at(rate: u32, stall: Duration) -> (MicSource, Sender<MicBlock>, Sender<()>) {
        let (tx, rx) = bounded(64);
        let (stop_tx, _stop_rx) = bounded(0);
        let source = MicSource::from_channel(rx, rate, Arc::default(), stop_tx.clone())
            .unwrap()
            .stall_after(stall);
        (source, tx, stop_tx)
    }

    #[test]
    fn stalled_stream_is_an_error() {
        let (mut source, tx, _stop) = mic(Duration::from_millis(150));
        tx.send(MicBlock {
            samples: [0.1; MIC_BLOCK],
            captured_at: Instant::now(),
        })
        .unwrap();
        assert!(source.next_frame().unwrap().is_some());
        let start = Instant::now();
        let err = source.next_frame().unwrap_err();
        assert!(
            matches!(err, VoiceError::Audio(ref m) if m.contains("silencieux")),
            "{err:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
        drop(tx);
    }

    #[test]
    fn default_stall_timeout_is_3s() {
        let (source, _tx, _stop) = mic(STALL_TIMEOUT);
        assert_eq!(source.stall_timeout, Duration::from_secs(3));
    }

    #[test]
    fn dropped_samples_are_exposed() {
        let (source, _tx, _stop) = mic(STALL_TIMEOUT);
        source.shared.dropped.store(1024, Ordering::Relaxed);
        assert_eq!(source.dropped_samples(), 1024);
    }

    fn stream_at(ns: u64) -> StreamInstant {
        StreamInstant::from_nanos(ns)
    }

    #[test]
    fn stream_instants_map_onto_the_instant_clock() {
        let clock = StreamClock::default();
        let now = Instant::now();
        clock.calibrate(stream_at(10_000_000_000), now);
        let callback = stream_at(10_000_000_000);
        let capture = stream_at(9_990_000_000);
        let playback = stream_at(10_020_000_000);
        assert_eq!(
            clock.instant(now, callback, capture),
            now - Duration::from_millis(10)
        );
        assert_eq!(
            clock.instant(now, callback, playback),
            now + Duration::from_millis(20)
        );
    }

    /// Gigue de réveil pseudo-aléatoire (0 à 3 ms) d'un callback.
    fn wake_jitter(i: u64) -> Duration {
        Duration::from_micros((i.wrapping_mul(2_654_435_761) >> 7) % 3_000)
    }

    /// Callbacks toutes les 10 ms (horloge du flux), exécutés avec 0 à 3 ms de retard : les
    /// instants reportés suivent l'horloge du flux, sans la gigue.
    #[test]
    fn calibrated_clock_ignores_callback_wake_up_jitter() {
        let clock = StreamClock::default();
        let t0 = Instant::now();
        let s0 = 5_000_000_000u64;
        clock.calibrate(stream_at(s0), t0);
        for i in 0..200u64 {
            let callback = s0 + i * 10_000_000;
            let now = t0 + Duration::from_nanos(i * 10_000_000) + wake_jitter(i);
            let playback = stream_at(callback + 15_000_000);
            let capture = stream_at(callback - 4_000_000);
            assert_eq!(
                clock.instant(now, stream_at(callback), playback),
                t0 + Duration::from_nanos(i * 10_000_000 + 15_000_000),
                "callback {i}"
            );
            assert_eq!(
                clock.instant(now, stream_at(callback), capture),
                t0 + Duration::from_nanos(i * 10_000_000) - Duration::from_millis(4),
                "callback {i}"
            );
        }
    }

    /// Sans calibration explicite, la correspondance est prise au premier callback et ne bouge
    /// plus ; une calibration tardive est ignorée.
    #[test]
    fn uncalibrated_clock_anchors_once_on_the_first_callback() {
        let clock = StreamClock::default();
        let t0 = Instant::now();
        let first = clock.instant(t0, stream_at(1_000), stream_at(2_001_000));
        assert_eq!(first, t0 + Duration::from_millis(2));
        clock.calibrate(stream_at(0), t0);
        let later = t0 + Duration::from_millis(10) + Duration::from_micros(2_700);
        assert_eq!(
            clock.instant(later, stream_at(10_001_000), stream_at(12_001_000)),
            t0 + Duration::from_millis(12)
        );
    }

    #[test]
    fn calibrate_with_reads_both_clocks_together() {
        let clock = StreamClock::default();
        let before = Instant::now();
        clock.calibrate_with(|| stream_at(7_000_000_000));
        let after = Instant::now();
        let mapped = clock.instant(after, stream_at(0), stream_at(7_000_000_000));
        assert!(before <= mapped && mapped <= after);
    }

    #[test]
    fn sink_stamps_each_block_with_its_capture_instant() {
        let (tx, rx) = bounded(8);
        let shared = Arc::new(MicShared::default());
        let mut sink = BlockSink::new(1, 48_000, tx, rx.clone(), shared, None);
        let t0 = Instant::now();
        // 1,5 bloc dans un callback, puis 1,5 bloc dans le suivant.
        sink.push(std::iter::repeat_n(0.1, 768), t0);
        let t1 = t0 + sample_offset(768, 48_000);
        sink.push(std::iter::repeat_n(0.1, 768), t1);
        let stamps: Vec<Instant> = rx.try_iter().map(|b| b.captured_at).collect();
        assert_eq!(
            stamps,
            vec![
                t0,
                t0 + sample_offset(512, 48_000),
                t1 + sample_offset(256, 48_000)
            ]
        );
    }

    fn block_at(at: Instant) -> MicBlock {
        MicBlock {
            samples: [0.1; MIC_BLOCK],
            captured_at: at,
        }
    }

    #[test]
    fn frames_carry_their_capture_instant() {
        let (mut source, tx, _stop) = mic(STALL_TIMEOUT);
        let t0 = Instant::now();
        for i in 0..4 {
            tx.send(block_at(t0 + sample_offset(i * 512, SAMPLE_RATE)))
                .unwrap();
        }
        // Bloc jeté puis reprise 50 ms plus tard : la trame suivante suit l'horloge.
        let late = t0 + sample_offset(5 * 512, SAMPLE_RATE);
        tx.send(block_at(late)).unwrap();
        for i in 0..4 {
            let (_, at) = source.next_frame_timed().unwrap().unwrap();
            assert_eq!(at, t0 + sample_offset(i * 512, SAMPLE_RATE), "trame {i}");
        }
        let (_, at) = source.next_frame_timed().unwrap().unwrap();
        assert_eq!(at, late);
    }

    #[test]
    fn resampled_frames_keep_the_capture_clock() {
        let (mut source, tx, _stop) = mic_at(48_000, STALL_TIMEOUT);
        let t0 = Instant::now();
        for i in 0..40 {
            tx.send(block_at(t0 + sample_offset(i * 512, 48_000)))
                .unwrap();
        }
        for n in 0..10u64 {
            let (_, at) = source.next_frame_timed().unwrap().unwrap();
            let expected = t0 + sample_offset(n * 512, SAMPLE_RATE);
            let err = at.max(expected) - at.min(expected);
            assert!(err < Duration::from_micros(1), "trame {n} : {err:?}");
        }
    }
}
