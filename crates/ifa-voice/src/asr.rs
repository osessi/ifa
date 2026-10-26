//! Timed speech recognition for dictation and meetings: NVIDIA Parakeet TDT 0.6B v3 through
//! sherpa-onnx (word timestamps), whisper as the fallback choice, and offline speaker diarization
//! (pyannote segmentation 3.0 + WeSpeaker ResNet34). Whisper keeps serving the « Ifa » commands
//! ([`crate::Stt`] with [`crate::Transcriber`]); nothing here touches that path.
//!
//! Choices measured in docs/spikes/2026-10-step12-s3.md: at most 4 threads (4 beat 8 on Intel),
//! models loaded on first use and freed after idle (0.76 GB while loaded), whole-clip decode for
//! dictation, VAD segments of at most 20 s padded with 250 ms of silence for meetings, and no
//! speaker count given to the diarizer (it collapses speakers in sherpa-onnx 2.0.0).

use crate::{verify_pinned_file, Lang, ModelPaths, VoiceError, SAMPLE_RATE};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// A recognised word; times in seconds from the start of the audio handed to the recogniser.
#[derive(Debug, Clone, PartialEq)]
pub struct TimedWord {
    pub text: String,
    pub start: f32,
    pub end: f32,
}

/// A stretch of audio spoken by one voice (`speaker` numbers start at 0, in no special order).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Turn {
    pub speaker: u32,
    pub start: f32,
    pub end: f32,
}

/// Recogniser that times each word (16 kHz mono input). `Send`: it runs on a worker thread.
pub trait TimedTranscriber: Send {
    fn transcribe_timed(&mut self, pcm: &[f32], lang: Lang) -> Result<Vec<TimedWord>, VoiceError>;

    /// Frees the model if unused for at least `idle`; it reloads on the next call.
    fn unload_if_idle(&mut self, _idle: Duration) {}
}

/// Recogniser choices for dictation and meetings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsrModel {
    ParakeetV3,
    WhisperSmall,
    WhisperTurbo,
}

/// Parakeet is linked on this platform. Windows waits for its same-process CI job.
pub const PARAKEET_SUPPORTED: bool = cfg!(any(target_os = "macos", ifa_sherpa));

/// One default for every machine (owner decision Q2-A): Parakeet when its files are there and
/// the platform links it, otherwise whisper small.
pub fn default_asr(_apple_silicon: bool, _mem_gb: u32, available: &[AsrModel]) -> AsrModel {
    if PARAKEET_SUPPORTED && available.contains(&AsrModel::ParakeetV3) {
        AsrModel::ParakeetV3
    } else {
        AsrModel::WhisperSmall
    }
}

/// Longest VAD segment of a meeting handed to the recogniser at once.
pub const MEETING_SEGMENT_MAX_S: f64 = 20.0;
/// Silence added on each side of a meeting segment: Parakeet drops fewer first words. Not for
/// push-to-talk clips, where it costs accuracy.
pub const MEETING_PAD_MS: u32 = 250;
/// Longest stretch Parakeet decodes at once: any usual dictation is decoded whole (cutting a
/// 35 s clip at 28 s cost 4 words on the fixtures); a longer one is cut at its quietest points.
const CLIP_MAX_S: f64 = 120.0;
/// Shorter stretches (a cut's leftover) carry no word.
const MIN_CHUNK: usize = SAMPLE_RATE as usize / 10;
/// Threads beyond 4 slow Parakeet down on Intel (S3).
const MAX_THREADS: u32 = 4;
/// Under this, a recording is one voice as far as the diarizer can tell.
const MIN_DIARIZE: usize = 2 * SAMPLE_RATE as usize;

/// Long audio in stretches the model takes at once, each cut at the quietest 100 ms of its last
/// 8 s. Returns (offset in samples, samples); the stretches cover `samples` exactly, in order.
pub fn split_for_model(samples: &[f32], rate: u32, max_seconds: f64) -> Vec<(usize, &[f32])> {
    let window = (rate as usize / 10).max(2);
    // Never shorter than one window, or the cut would not move forward.
    let max = ((max_seconds * rate as f64) as usize).max(window);
    let mut out = Vec::new();
    let mut start = 0;
    while start < samples.len() {
        if samples.len() - start <= max {
            out.push((start, &samples[start..]));
            break;
        }
        let search_from = start + max.saturating_sub(8 * rate as usize);
        let mut best = start + max;
        let mut best_energy = f64::MAX;
        let mut at = search_from;
        while at + window <= start + max {
            let e: f64 = samples[at..at + window]
                .iter()
                .map(|&s| (s as f64) * (s as f64))
                .sum();
            if e < best_energy {
                best_energy = e;
                best = at + window / 2;
            }
            at += window / 2;
        }
        out.push((start, &samples[start..best]));
        start = best;
    }
    out
}

/// Transcribes stretches cut out of one recording (VAD segments, [`split_for_model`] chunks),
/// each padded with `pad_ms` of silence on both sides. Word times are seconds from the start of
/// the recording, kept inside their stretch.
pub fn transcribe_chunks(
    asr: &mut dyn TimedTranscriber,
    chunks: &[(usize, &[f32])],
    pad_ms: u32,
    lang: Lang,
) -> Result<Vec<TimedWord>, VoiceError> {
    let rate = SAMPLE_RATE as f32;
    let pad = vec![0.0; (pad_ms * SAMPLE_RATE / 1000) as usize];
    let mut out = Vec::new();
    for &(offset, chunk) in chunks {
        let padded = [&pad[..], chunk, &pad[..]].concat();
        let (lo, hi) = (offset as f32 / rate, (offset + chunk.len()) as f32 / rate);
        let shift = lo - pad.len() as f32 / rate;
        out.extend(
            asr.transcribe_timed(&padded, lang)?
                .into_iter()
                .map(|w| TimedWord {
                    start: (w.start + shift).clamp(lo, hi),
                    end: (w.end + shift).clamp(lo, hi),
                    text: w.text,
                }),
        );
    }
    Ok(out)
}

/// Parakeet's tokens (" Ne", " vous", " dem", "ande", "z") → words with times, split where the
/// recogniser's `text` has a space (a token's own leading space when the text does not match).
/// A word ends where the next one starts, or shortly after its last token for the last word,
/// never past `length` seconds.
#[cfg_attr(not(any(target_os = "macos", ifa_sherpa)), allow(dead_code))]
pub(crate) fn words_from_tokens(
    text: &str,
    tokens: &[String],
    timestamps: &[f32],
    length: f32,
) -> Vec<TimedWord> {
    let mut out: Vec<TimedWord> = Vec::new();
    let mut rest = text;
    for (i, token) in tokens.iter().enumerate() {
        let at = timestamps.get(i).copied().unwrap_or(0.0);
        let piece = token.trim_start_matches([' ', '▁']);
        if piece.is_empty() {
            continue;
        }
        let after = rest.trim_start();
        let space = match after.strip_prefix(piece) {
            Some(tail) => {
                let spaced = after.len() < rest.len();
                rest = tail;
                spaced
            }
            None => piece.len() < token.len(),
        };
        match out.last_mut() {
            Some(last) if !space => {
                last.text.push_str(piece);
                last.end = at + 0.08;
            }
            last => {
                if let Some(last) = last {
                    last.end = last.end.max(at);
                }
                out.push(TimedWord {
                    text: piece.to_string(),
                    start: at,
                    end: at + 0.08,
                });
            }
        }
    }
    if let Some(last) = out.last_mut() {
        last.end = (last.end + 0.25).min(length).max(last.start);
    }
    out
}

/// A loaded recogniser decoding one stretch of 16 kHz audio (times from its start).
pub trait AsrEngine: Send {
    fn decode(&mut self, pcm: &[f32]) -> Result<Vec<TimedWord>, VoiceError>;
}

type AsrLoader = Box<dyn FnMut() -> Result<Box<dyn AsrEngine>, VoiceError> + Send>;

/// Parakeet TDT 0.6B v3 (int8), loaded on the first transcription (about 3 s on Intel) after
/// its files are checked against their pins, and freed by [`TimedTranscriber::unload_if_idle`].
/// It detects the language itself: `lang` is not used.
pub struct Parakeet {
    loader: AsrLoader,
    engine: Option<Box<dyn AsrEngine>>,
    last_used: Instant,
}

impl Parakeet {
    /// Nothing is read here. `threads` is capped at 4.
    pub fn new(paths: &ModelPaths, threads: u32) -> Self {
        let files = paths.parakeet();
        let threads = threads.clamp(1, MAX_THREADS);
        let mut checked = Checked::default();
        Self::with_loader(Box::new(move || {
            checked.verify(&files)?;
            sherpa::load_parakeet(&files, threads)
        }))
    }

    /// A `Parakeet` with any engine loader (tests).
    pub fn with_loader(loader: AsrLoader) -> Self {
        Self {
            loader,
            engine: None,
            last_used: Instant::now(),
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.engine.is_some()
    }
}

impl TimedTranscriber for Parakeet {
    fn transcribe_timed(&mut self, pcm: &[f32], _lang: Lang) -> Result<Vec<TimedWord>, VoiceError> {
        if self.engine.is_none() {
            self.engine = Some((self.loader)()?);
        }
        let engine = self.engine.as_mut().expect("loaded above");
        let mut words = Vec::new();
        for (offset, chunk) in split_for_model(pcm, SAMPLE_RATE, CLIP_MAX_S) {
            if chunk.len() < MIN_CHUNK {
                continue;
            }
            let shift = offset as f32 / SAMPLE_RATE as f32;
            words.extend(engine.decode(chunk)?.into_iter().map(|w| TimedWord {
                start: w.start + shift,
                end: w.end + shift,
                text: w.text,
            }));
        }
        self.last_used = Instant::now();
        Ok(words)
    }

    fn unload_if_idle(&mut self, idle: Duration) {
        if self.engine.is_some() && self.last_used.elapsed() >= idle {
            self.engine = None;
        }
    }
}

/// Who speaks when, offline: pyannote segmentation 3.0 and the WeSpeaker ResNet34 embedding
/// (already pinned for the voiceprint), threshold clustering. Loaded on the first call; drop it
/// to free its memory (about 0.3 GB).
pub struct Diarizer {
    files: [PathBuf; 2],
    threads: u32,
    checked: Checked,
    inner: Option<sherpa::Diar>,
}

impl Diarizer {
    /// Nothing is read here. `threads` is capped at 4.
    pub fn new(paths: &ModelPaths, threads: u32) -> Self {
        Self {
            files: [paths.pyannote_segmentation(), paths.wespeaker()],
            threads: threads.clamp(1, MAX_THREADS),
            checked: Checked::default(),
            inner: None,
        }
    }

    /// Speaker turns of a 16 kHz mono recording, by start time. Under 2 s: none. The number of
    /// speakers is found by the clustering (forcing it collapses voices in sherpa-onnx 2.0.0).
    pub fn diarize(&mut self, pcm: &[f32]) -> Result<Vec<Turn>, VoiceError> {
        if pcm.len() < MIN_DIARIZE {
            return Ok(Vec::new());
        }
        if self.inner.is_none() {
            self.checked.verify(&self.files)?;
            self.inner = Some(sherpa::load_diarizer(&self.files, self.threads)?);
        }
        self.inner.as_ref().expect("loaded above").process(pcm)
    }
}

/// Files already checked against their pins, by (size, modification time): a reload after idle
/// does not hash 650 MB again, a replaced file is checked again. By design, a swap that keeps both
/// size and modification time is not caught: only a local writer of Ifa's own models folder can do
/// that, and such a writer could change the app itself.
#[derive(Default)]
pub(crate) struct Checked(Vec<(PathBuf, u64, SystemTime)>);

impl Checked {
    pub(crate) fn verify(&mut self, files: &[PathBuf]) -> Result<(), VoiceError> {
        let stamp = |p: &Path| {
            let m = std::fs::metadata(p).ok()?;
            Some((p.to_path_buf(), m.len(), m.modified().ok()?))
        };
        let now: Vec<_> = files.iter().filter_map(|p| stamp(p)).collect();
        if now.len() == files.len() && now == self.0 {
            return Ok(());
        }
        for f in files {
            verify_pinned_file(f)?;
        }
        self.0 = now;
        Ok(())
    }
}

#[cfg(any(target_os = "macos", ifa_sherpa))]
mod sherpa {
    use super::{words_from_tokens, AsrEngine, TimedWord, Turn};
    use crate::{VoiceError, SAMPLE_RATE};
    use sherpa_onnx as so;
    use std::path::{Path, PathBuf};

    /// Clustering threshold of the diarizer (S3: 3 voices found, DER 9.4 %).
    const CLUSTER_THRESHOLD: f32 = 0.5;

    fn path_str(path: &Path) -> Result<String, VoiceError> {
        path.to_str()
            .map(str::to_owned)
            .ok_or_else(|| VoiceError::Stt(format!("chemin non UTF-8 : {}", path.display())))
    }

    struct ParakeetEngine(so::OfflineRecognizer);

    impl AsrEngine for ParakeetEngine {
        fn decode(&mut self, pcm: &[f32]) -> Result<Vec<TimedWord>, VoiceError> {
            let stream = self.0.create_stream();
            stream.accept_waveform(SAMPLE_RATE as i32, pcm);
            self.0.decode(&stream);
            let r = stream
                .get_result()
                .ok_or_else(|| VoiceError::Stt("Parakeet : aucun résultat".into()))?;
            let length = pcm.len() as f32 / SAMPLE_RATE as f32;
            Ok(words_from_tokens(
                &r.text,
                &r.tokens,
                r.timestamps.as_deref().unwrap_or(&[]),
                length,
            ))
        }
    }

    pub fn load_parakeet(
        files: &[PathBuf; 4],
        threads: u32,
    ) -> Result<Box<dyn AsrEngine>, VoiceError> {
        let mut c = so::OfflineRecognizerConfig::default();
        c.model_config.transducer = so::OfflineTransducerModelConfig {
            encoder: Some(path_str(&files[0])?),
            decoder: Some(path_str(&files[1])?),
            joiner: Some(path_str(&files[2])?),
        };
        c.model_config.tokens = Some(path_str(&files[3])?);
        c.model_config.model_type = Some("nemo_transducer".into());
        c.model_config.num_threads = threads as i32;
        let r = so::OfflineRecognizer::create(&c)
            .ok_or_else(|| VoiceError::Stt("Parakeet : chargement impossible".into()))?;
        Ok(Box::new(ParakeetEngine(r)))
    }

    pub struct Diar(so::OfflineSpeakerDiarization);

    impl Diar {
        pub fn process(&self, pcm: &[f32]) -> Result<Vec<Turn>, VoiceError> {
            let r = self
                .0
                .process(pcm)
                .ok_or_else(|| VoiceError::Stt("diarisation impossible".into()))?;
            Ok(r.sort_by_start_time()
                .into_iter()
                .map(|s| Turn {
                    speaker: s.speaker.max(0) as u32,
                    start: s.start,
                    end: s.end,
                })
                .collect())
        }
    }

    pub fn load_diarizer(files: &[PathBuf; 2], threads: u32) -> Result<Diar, VoiceError> {
        let mut c = so::OfflineSpeakerDiarizationConfig::default();
        c.segmentation.pyannote.model = Some(path_str(&files[0])?);
        c.segmentation.num_threads = threads as i32;
        c.embedding.model = Some(path_str(&files[1])?);
        c.embedding.num_threads = threads as i32;
        c.clustering.num_clusters = -1;
        c.clustering.threshold = CLUSTER_THRESHOLD;
        c.min_duration_on = 0.3;
        c.min_duration_off = 0.5;
        so::OfflineSpeakerDiarization::create(&c)
            .map(Diar)
            .ok_or_else(|| VoiceError::Stt("diariseur : chargement impossible".into()))
    }
}

#[cfg(not(any(target_os = "macos", ifa_sherpa)))]
mod sherpa {
    use super::{AsrEngine, Turn};
    use crate::VoiceError;
    use std::path::PathBuf;

    fn unavailable() -> VoiceError {
        VoiceError::Stt(
            "Parakeet et la diarisation ne sont pas disponibles sur cette plateforme".into(),
        )
    }

    pub enum Diar {}

    impl Diar {
        pub fn process(&self, _pcm: &[f32]) -> Result<Vec<Turn>, VoiceError> {
            match *self {}
        }
    }

    pub fn load_parakeet(_: &[PathBuf; 4], _: u32) -> Result<Box<dyn AsrEngine>, VoiceError> {
        Err(unavailable())
    }

    pub fn load_diarizer(_: &[PathBuf; 2], _: u32) -> Result<Diar, VoiceError> {
        Err(unavailable())
    }
}

#[cfg(test)]
mod tests {
    use super::words_from_tokens;

    #[test]
    fn tokens_make_words_with_their_times() {
        let tokens: Vec<String> = [" Ne", " vous", " dem", "ande", "z", " pas", "."]
            .map(String::from)
            .to_vec();
        let times = [0.0, 0.16, 0.32, 0.4, 0.56, 0.72, 0.8];
        let words = words_from_tokens("Ne vous demandez pas.", &tokens, &times, 2.0);
        let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["Ne", "vous", "demandez", "pas."]);
        assert!((words[2].start - 0.32).abs() < 1e-6);
        assert!(words[2].end >= 0.72 - 1e-6);
        assert!(words[3].end <= 2.0);
        // Without the text, the tokens' own spaces split the words.
        assert_eq!(words_from_tokens("", &tokens, &times, 2.0), words);
        assert!(words_from_tokens("", &[], &[], 1.0).is_empty());
        // Digits come after a lone space token; the text decides where words split.
        let tokens: Vec<String> = [" vers", " ", "1", "0", "h", " ?", " Vas", "t", "ob"]
            .map(String::from)
            .to_vec();
        let times = [0.0, 0.3, 0.32, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9];
        let words = words_from_tokens("vers 10h ? Vas tob", &tokens, &times, 1.2);
        let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["vers", "10h", "?", "Vas", "tob"]);
        assert!((words[1].start - 0.32).abs() < 1e-6);
        assert!((words[4].start - 0.8).abs() < 1e-6);
    }
}
