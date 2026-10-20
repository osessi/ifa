//! Sources audio : fichier WAV (tests, mesures) et micro (cpal).
//!
//! Toutes délivrent des trames de [`FRAME`] échantillons mono à [`SAMPLE_RATE`].

use crate::{Resampler, VoiceError, FRAME, SAMPLE_RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat};
use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender, TrySendError};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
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

/// Source micro par défaut. Un fil dédié possède le flux cpal (non `Send` sur macOS) ; le
/// callback ne bloque jamais : si le lecteur prend du retard, les blocs les plus anciens sont
/// jetés.
pub struct MicSource {
    rx: Receiver<Vec<f32>>,
    resampler: Resampler,
    raw: Vec<f32>,
    pending: Vec<f32>,
    failed: Arc<AtomicBool>,
    /// Fermé à la destruction : le fil du flux s'arrête.
    _stop: Sender<()>,
}

impl MicSource {
    /// Ouvre le micro par défaut. Déclenche l'autorisation macOS : ne jamais appeler dans les
    /// tests automatiques.
    pub fn open_default() -> Result<Self, VoiceError> {
        let (stop_tx, stop_rx) = bounded::<()>(0);
        let (ready_tx, ready_rx) = bounded::<Result<u32, VoiceError>>(1);
        let failed = Arc::new(AtomicBool::new(false));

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
        let stream_config: cpal::StreamConfig = config.into();

        let capacity = MIC_BUFFER_SECONDS * rate as usize / MIC_BLOCK;
        let (tx, rx) = bounded::<Vec<f32>>(capacity.max(2));
        let drop_oldest = rx.clone();
        let failed_cb = Arc::clone(&failed);

        std::thread::Builder::new()
            .name("ifa-mic".into())
            .spawn(move || {
                let sink = BlockSink::new(channels, tx, drop_oldest);
                let err_fn = move |_e: cpal::Error| failed_cb.store(true, Ordering::Relaxed);
                let built = match format {
                    SampleFormat::F32 => build::<f32>(&device, &stream_config, sink, err_fn),
                    SampleFormat::I16 => build::<i16>(&device, &stream_config, sink, err_fn),
                    SampleFormat::I32 => build::<i32>(&device, &stream_config, sink, err_fn),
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
        Ok(Self {
            rx,
            resampler: Resampler::new(rate)?,
            raw: Vec::new(),
            pending: Vec::new(),
            failed,
            _stop: stop_tx,
        })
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

/// Mélange en mono, découpe en blocs et les envoie sans jamais bloquer.
struct BlockSink {
    channels: usize,
    tx: Sender<Vec<f32>>,
    drop_oldest: Receiver<Vec<f32>>,
    block: Vec<f32>,
    frame: Vec<f32>,
}

impl BlockSink {
    fn new(channels: usize, tx: Sender<Vec<f32>>, drop_oldest: Receiver<Vec<f32>>) -> Self {
        Self {
            channels,
            tx,
            drop_oldest,
            block: Vec::with_capacity(MIC_BLOCK),
            frame: Vec::with_capacity(channels),
        }
    }

    fn push(&mut self, samples: impl Iterator<Item = f32>) {
        for s in samples {
            self.frame.push(s);
            if self.frame.len() == self.channels {
                self.block
                    .push(self.frame.iter().sum::<f32>() / self.channels as f32);
                self.frame.clear();
                if self.block.len() == MIC_BLOCK {
                    self.send_block();
                }
            }
        }
    }

    fn send_block(&mut self) {
        let mut block = std::mem::replace(&mut self.block, Vec::with_capacity(MIC_BLOCK));
        // Canal plein : on jette le bloc le plus ancien, puis on réessaie.
        for _ in 0..2 {
            match self.tx.try_send(block) {
                Ok(()) | Err(TrySendError::Disconnected(_)) => return,
                Err(TrySendError::Full(b)) => {
                    block = b;
                    let _ = self.drop_oldest.try_recv();
                }
            }
        }
    }
}

impl AudioSource for MicSource {
    fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError> {
        while self.pending.len() < FRAME {
            match self.rx.recv_timeout(Duration::from_secs(1)) {
                Ok(block) => {
                    self.raw.clear();
                    self.resampler.process(&block, &mut self.raw)?;
                    self.pending.extend_from_slice(&self.raw);
                }
                Err(RecvTimeoutError::Timeout) if !self.failed.load(Ordering::Relaxed) => {}
                Err(_) => {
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
