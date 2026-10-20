//! Sources audio : fichier WAV (tests, mesures) et micro (cpal).
//!
//! Toutes délivrent des trames de [`FRAME`] échantillons mono à [`SAMPLE_RATE`].

use crate::{Resampler, VoiceError, FRAME, SAMPLE_RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat};
use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender, TrySendError};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Durée d'une trame (32 ms).
const FRAME_DURATION: Duration = Duration::from_millis(32);

/// Flux de trames audio.
pub trait AudioSource: Send {
    /// Trame suivante ; `None` = fin du flux (fichier). Le micro ne renvoie jamais `None`.
    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError>;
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
    rx: Receiver<[f32; MIC_BLOCK]>,
    resampler: Resampler,
    raw: Vec<f32>,
    pending: Vec<f32>,
    shared: Arc<MicShared>,
    stall_timeout: Duration,
    /// Fermé à la destruction : le fil du flux s'arrête.
    _stop: Sender<()>,
}

impl MicSource {
    /// Ouvre le micro par défaut. Déclenche l'autorisation macOS : ne jamais appeler dans les
    /// tests automatiques.
    pub fn open_default() -> Result<Self, VoiceError> {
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

        let capacity = MIC_BUFFER_SECONDS * rate as usize / MIC_BLOCK;
        let (tx, rx) = bounded::<[f32; MIC_BLOCK]>(capacity.max(2));
        let drop_oldest = rx.clone();
        let shared_cb = Arc::clone(&shared);

        std::thread::Builder::new()
            .name("ifa-mic".into())
            .spawn(move || {
                let shared_err = Arc::clone(&shared_cb);
                let sink = BlockSink::new(channels, tx, drop_oldest, shared_cb);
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
        Self::from_channel(rx, rate, shared, stop_tx)
    }

    fn from_channel(
        rx: Receiver<[f32; MIC_BLOCK]>,
        rate: u32,
        shared: Arc<MicShared>,
        stop: Sender<()>,
    ) -> Result<Self, VoiceError> {
        Ok(Self {
            rx,
            resampler: Resampler::new(rate)?,
            raw: Vec::new(),
            pending: Vec::new(),
            shared,
            stall_timeout: STALL_TIMEOUT,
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
    device
        .build_input_stream(
            *config,
            move |data: &[T], _: &_| sink.push(data.iter().map(|&s| f32::from_sample(s))),
            err_fn,
            None,
        )
        .map_err(|e| audio_err("ouverture du micro", e))
}

/// Ramène en mono (moyenne en stéréo, canal 0 au-delà : les canaux d'une interface
/// multivoies sont souvent vides ou sans rapport), découpe en blocs fixes et les envoie par
/// valeur, sans allouer ni bloquer.
struct BlockSink {
    channels: usize,
    tx: Sender<[f32; MIC_BLOCK]>,
    drop_oldest: Receiver<[f32; MIC_BLOCK]>,
    shared: Arc<MicShared>,
    block: [f32; MIC_BLOCK],
    len: usize,
    /// Rang du prochain échantillon dans la trame entrelacée.
    channel: usize,
    /// Somme des canaux de la trame en cours (stéréo).
    sum: f32,
}

impl BlockSink {
    fn new(
        channels: usize,
        tx: Sender<[f32; MIC_BLOCK]>,
        drop_oldest: Receiver<[f32; MIC_BLOCK]>,
        shared: Arc<MicShared>,
    ) -> Self {
        Self {
            channels: channels.max(1),
            tx,
            drop_oldest,
            shared,
            block: [0.0; MIC_BLOCK],
            len: 0,
            channel: 0,
            sum: 0.0,
        }
    }

    fn push(&mut self, samples: impl Iterator<Item = f32>) {
        for s in samples {
            if self.channel == 0 || self.channels == 2 {
                self.sum += s;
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
            self.block[self.len] = mono;
            self.len += 1;
            if self.len == MIC_BLOCK {
                self.len = 0;
                self.send_block();
            }
        }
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

impl AudioSource for MicSource {
    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError> {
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
                    self.raw.clear();
                    self.resampler.process(&block, &mut self.raw)?;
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
        let mut frame = [0.0; FRAME];
        frame.copy_from_slice(&self.pending[..FRAME]);
        self.pending.drain(..FRAME);
        Ok(Some(frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    /// Compte les allocations du fil courant (preuve que le callback n'alloue pas).
    struct Counting;
    thread_local! {
        static ALLOCS: Cell<usize> = const { Cell::new(0) };
    }
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            ALLOCS.with(|n| n.set(n.get() + 1));
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }
    }
    #[global_allocator]
    static GLOBAL: Counting = Counting;

    fn allocs() -> usize {
        ALLOCS.with(Cell::get)
    }

    fn sink(channels: usize, capacity: usize) -> (BlockSink, Receiver<[f32; MIC_BLOCK]>) {
        let (tx, rx) = bounded(capacity);
        let shared = Arc::new(MicShared::default());
        (BlockSink::new(channels, tx, rx.clone(), shared), rx)
    }

    #[test]
    fn callback_does_not_allocate() {
        let (mut sink, rx) = sink(2, 4);
        let data = vec![0.25f32; MIC_BLOCK * 2 * 10]; // 10 blocs stéréo, canal saturé
        let before = allocs();
        sink.push(data.iter().copied());
        assert_eq!(allocs(), before, "le callback ne doit pas allouer");
        assert_eq!(rx.len(), 4);
    }

    #[test]
    fn full_channel_counts_dropped_samples() {
        let (mut sink, rx) = sink(1, 2);
        sink.push(std::iter::repeat_n(0.1, MIC_BLOCK * 5));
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
        stereo.push([0.2, 0.4].into_iter().cycle().take(MIC_BLOCK * 2));
        let block = rx.try_recv().unwrap();
        assert!(block.iter().all(|s| (s - 0.3).abs() < 1e-6), "{}", block[0]);

        let (mut multi, rx) = sink(4, 2);
        multi.push(
            [0.5, 0.0, 0.0, -0.9]
                .into_iter()
                .cycle()
                .take(MIC_BLOCK * 4),
        );
        let block = rx.try_recv().unwrap();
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

    fn mic(stall: Duration) -> (MicSource, Sender<[f32; MIC_BLOCK]>, Sender<()>) {
        let (tx, rx) = bounded(8);
        let (stop_tx, _stop_rx) = bounded(0);
        let source = MicSource::from_channel(rx, SAMPLE_RATE, Arc::default(), stop_tx.clone())
            .unwrap()
            .stall_after(stall);
        (source, tx, stop_tx)
    }

    #[test]
    fn stalled_stream_is_an_error() {
        let (mut source, tx, _stop) = mic(Duration::from_millis(150));
        tx.send([0.1; MIC_BLOCK]).unwrap();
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
}
