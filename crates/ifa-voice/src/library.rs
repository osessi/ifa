//! The transcription model library (`scripts/stt-models.json`): for each catalog model, its
//! engine (sherpa-onnx or whisper.cpp) and pinned files, and a timed recogniser built from them.
//! Which model serves dictation or meetings is the owner's choice, kept by the brain
//! (`transcription.dictation`, `transcription.meetings`); « Ifa » commands stay on whisper.
//!
//! Every file is checked against its `scripts/models.json` pin before the engine reads it.

use crate::asr::{split_for_model, words_from_tokens, Checked};
use crate::models::MODELS_JSON;
use crate::{Lang, ModelPaths, Stt, TimedTranscriber, TimedWord, VoiceError, SAMPLE_RATE};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const CATALOG_JSON: &str = include_str!("../../../scripts/stt-models.json");

/// Threads beyond 4 slow sherpa-onnx down on Intel (S3).
const MAX_THREADS: u32 = 4;
/// Shorter stretches (a cut's leftover) carry no word.
const MIN_CHUNK: usize = SAMPLE_RATE as usize / 10;
/// Without a `maxClipS`, a clip is decoded whole up to this length.
const DEFAULT_CLIP_MAX_S: f64 = 120.0;

/// How a catalog model is decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SttKind {
    /// NeMo transducer, whole clip (Parakeet).
    Transducer,
    /// NeMo Canary encoder-decoder (source language given).
    Canary,
    SenseVoice,
    /// Moonshine v2 (encoder + merged decoder).
    Moonshine,
    Cohere,
    /// Streaming NeMo transducer (Nemotron): text while the person speaks.
    StreamingTransducer,
    /// whisper.cpp ggml file.
    Whisper,
}

/// One model of the library, as `scripts/stt-models.json` describes it.
#[derive(Debug, Clone)]
pub struct SttModel {
    pub id: String,
    pub kind: SttKind,
    /// (role, file name in the models folder).
    pub files: Vec<(String, String)>,
    pub streaming: bool,
    /// The recogniser times each word; otherwise times are spread over the clip.
    pub timestamps: bool,
    max_clip_s: f64,
    full_audio_ctx: bool,
}

impl SttModel {
    fn file(&self, role: &str) -> Result<&str, VoiceError> {
        self.files
            .iter()
            .find(|(r, _)| r == role)
            .map(|(_, f)| f.as_str())
            .ok_or_else(|| {
                VoiceError::InvalidModel(format!(
                    "{} : fichier « {role} » absent du catalogue",
                    self.id
                ))
            })
    }

    /// Paths of the model's files in `paths`.
    pub fn paths(&self, paths: &ModelPaths) -> Vec<PathBuf> {
        self.files.iter().map(|(_, f)| paths.dir.join(f)).collect()
    }

    /// The engine that runs it is linked into this build.
    pub fn runtime_available(&self) -> bool {
        self.kind == SttKind::Whisper || cfg!(any(target_os = "macos", ifa_sherpa))
    }
}

fn parse_kind(kind: &str) -> Option<SttKind> {
    Some(match kind {
        "transducer" => SttKind::Transducer,
        "canary" => SttKind::Canary,
        "sense_voice" => SttKind::SenseVoice,
        "moonshine" => SttKind::Moonshine,
        "cohere" => SttKind::Cohere,
        "streaming_transducer" => SttKind::StreamingTransducer,
        "whisper" => SttKind::Whisper,
        _ => return None,
    })
}

/// Every model of the library. Panics on a malformed catalog (built in; the tests read it).
pub fn stt_models() -> &'static [SttModel] {
    static MODELS: OnceLock<Vec<SttModel>> = OnceLock::new();
    MODELS.get_or_init(|| {
        let pins: Vec<serde_json::Value> =
            serde_json::from_str(MODELS_JSON).expect("scripts/models.json");
        let file_of = |id: &str| {
            pins.iter()
                .find(|e| e["id"] == id)
                .and_then(|e| e["file"].as_str())
                .unwrap_or_else(|| panic!("scripts/models.json : pas d'entrée {id}"))
                .to_string()
        };
        let catalog: serde_json::Value =
            serde_json::from_str(CATALOG_JSON).expect("scripts/stt-models.json");
        catalog["models"]
            .as_array()
            .expect("models")
            .iter()
            .map(|m| {
                let id = m["id"].as_str().expect("id").to_string();
                let kind = m["kind"]
                    .as_str()
                    .and_then(parse_kind)
                    .unwrap_or_else(|| panic!("{id} : kind"));
                let files = m["files"]
                    .as_object()
                    .expect("files")
                    .iter()
                    .map(|(role, f)| (role.clone(), file_of(f.as_str().expect("file id"))))
                    .collect();
                SttModel {
                    kind,
                    files,
                    streaming: m["streaming"].as_bool().unwrap_or(false),
                    timestamps: m["timestamps"].as_bool().unwrap_or(false),
                    max_clip_s: m["maxClipS"].as_f64().unwrap_or(DEFAULT_CLIP_MAX_S),
                    full_audio_ctx: m["fullAudioCtx"].as_bool().unwrap_or(false),
                    id,
                }
            })
            .collect()
    })
}

pub fn stt_model(id: &str) -> Option<&'static SttModel> {
    stt_models().iter().find(|m| m.id == id)
}

/// The timed recogniser of `model` (dictation, meetings): nothing is read here, the files are
/// checked against their pins and loaded on the first transcription, freed after idle. A
/// streaming model decodes the whole clip here too; [`Streaming`] gives text as it comes.
pub fn timed_transcriber(
    model: &SttModel,
    paths: &ModelPaths,
    threads: u32,
) -> Box<dyn TimedTranscriber> {
    let threads = threads.clamp(1, MAX_THREADS);
    let files = model.paths(paths);
    if model.kind == SttKind::Whisper {
        return Box::new(Pinned {
            files,
            checked: Checked::default(),
            inner: Stt::from_file(
                paths.dir.join(model.file("model").unwrap_or_default()),
                threads,
                model.full_audio_ctx,
            ),
        });
    }
    let max_clip_s = model.max_clip_s;
    let model = model.clone();
    let paths = paths.clone();
    let mut checked = Checked::default();
    Box::new(Offline {
        loader: Box::new(move || {
            checked.verify(&files)?;
            sherpa::load(&model, &paths, threads)
        }),
        engine: None,
        last_used: Instant::now(),
        max_clip_s,
    })
}

/// A whisper [`Stt`] whose file is checked against its pin before whisper.cpp reads it.
struct Pinned {
    files: Vec<PathBuf>,
    checked: Checked,
    inner: Stt,
}

impl TimedTranscriber for Pinned {
    fn transcribe_timed(&mut self, pcm: &[f32], lang: Lang) -> Result<Vec<TimedWord>, VoiceError> {
        if !self.inner.is_loaded() {
            self.checked.verify(&self.files)?;
        }
        self.inner.transcribe_timed(pcm, lang)
    }

    fn unload_if_idle(&mut self, idle: Duration) {
        self.inner.unload_if_idle(idle);
    }
}

/// A loaded sherpa-onnx offline recogniser: one stretch of 16 kHz audio, times from its start.
trait OfflineEngine: Send {
    fn decode(&mut self, pcm: &[f32], lang: Lang) -> Result<Vec<TimedWord>, VoiceError>;
}

type Loader = Box<dyn FnMut() -> Result<Box<dyn OfflineEngine>, VoiceError> + Send>;

struct Offline {
    loader: Loader,
    engine: Option<Box<dyn OfflineEngine>>,
    last_used: Instant,
    max_clip_s: f64,
}

impl TimedTranscriber for Offline {
    fn transcribe_timed(&mut self, pcm: &[f32], lang: Lang) -> Result<Vec<TimedWord>, VoiceError> {
        if self.engine.is_none() {
            self.engine = Some((self.loader)()?);
        }
        let engine = self.engine.as_mut().expect("loaded above");
        let mut words = Vec::new();
        for (offset, chunk) in split_for_model(pcm, SAMPLE_RATE, self.max_clip_s) {
            if chunk.len() < MIN_CHUNK {
                continue;
            }
            let shift = offset as f32 / SAMPLE_RATE as f32;
            words.extend(engine.decode(chunk, lang)?.into_iter().map(|w| TimedWord {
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

/// Words of a recogniser result: timed by its tokens when it gives one time per token,
/// otherwise spread over the clip by length.
// shortcut: spread times are approximate (enough to place a word in a 20 s meeting segment);
// upgrade if a caller needs exact times from Canary, Moonshine or Cohere.
#[cfg_attr(not(any(target_os = "macos", ifa_sherpa)), allow(dead_code))]
fn result_words(
    text: &str,
    tokens: &[String],
    timestamps: Option<&[f32]>,
    length: f32,
) -> Vec<TimedWord> {
    match timestamps {
        Some(t) if !t.is_empty() && t.len() == tokens.len() => {
            words_from_tokens(text, tokens, t, length)
        }
        _ => spread_words(text, length),
    }
}

fn spread_words(text: &str, length: f32) -> Vec<TimedWord> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let total: usize = words.iter().map(|w| w.chars().count() + 1).sum();
    let mut at = 0usize;
    words
        .into_iter()
        .map(|w| {
            let n = w.chars().count() + 1;
            let start = length * at as f32 / total as f32;
            at += n;
            TimedWord {
                text: w.to_string(),
                start,
                end: length * at as f32 / total as f32,
            }
        })
        .collect()
}

/// Streaming recognition (Nemotron), loaded once: each [`Streaming::session`] takes audio as
/// it is captured and returns the text so far.
pub struct Streaming {
    inner: sherpa::Online,
}

impl Streaming {
    /// Checks the files against their pins and loads the model (a few seconds).
    pub fn new(model: &SttModel, paths: &ModelPaths, threads: u32) -> Result<Self, VoiceError> {
        if model.kind != SttKind::StreamingTransducer {
            return Err(VoiceError::Stt(format!(
                "{} : pas un modèle en direct",
                model.id
            )));
        }
        Checked::default().verify(&model.paths(paths))?;
        Ok(Self {
            inner: sherpa::Online::load(model, paths, threads.clamp(1, MAX_THREADS))?,
        })
    }

    /// A new utterance; `lang` pins the language of a multilingual model (`Auto`: detected).
    pub fn session(&self, lang: Lang) -> StreamingSession {
        StreamingSession {
            inner: self.inner.session(lang),
        }
    }
}

/// One utterance of a [`Streaming`] model.
pub struct StreamingSession {
    inner: sherpa::Session,
}

impl StreamingSession {
    /// Adds 16 kHz audio and returns the text recognised so far.
    pub fn push(&mut self, pcm: &[f32]) -> String {
        self.inner.push(pcm)
    }

    /// Ends the input: every word with its time from the first sample pushed.
    pub fn finish(self) -> Vec<TimedWord> {
        self.inner.finish()
    }
}

fn path_str(path: &Path) -> Result<String, VoiceError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| VoiceError::Stt(format!("chemin non UTF-8 : {}", path.display())))
}

#[cfg(any(target_os = "macos", ifa_sherpa))]
mod sherpa {
    use super::{path_str, result_words, OfflineEngine, SttKind, SttModel, TimedWord};
    use crate::{Lang, ModelPaths, VoiceError, SAMPLE_RATE};
    use sherpa_onnx as so;
    use std::sync::Arc;

    /// Tail of silence that lets a streaming model emit its last words.
    const STREAM_TAIL_S: f32 = 0.6;

    fn file(
        model: &SttModel,
        paths: &ModelPaths,
        role: &str,
    ) -> Result<Option<String>, VoiceError> {
        path_str(&paths.dir.join(model.file(role)?)).map(Some)
    }

    fn lang_code(lang: Lang) -> Option<&'static str> {
        lang.code()
    }

    struct Engine {
        recognizer: so::OfflineRecognizer,
        /// Stream options naming the spoken language (Canary and Cohere need one; French when
        /// `Lang::Auto`).
        lang_options: &'static [&'static str],
    }

    impl OfflineEngine for Engine {
        fn decode(&mut self, pcm: &[f32], lang: Lang) -> Result<Vec<TimedWord>, VoiceError> {
            let stream = self.recognizer.create_stream();
            for key in self.lang_options {
                stream.set_option(key, lang_code(lang).unwrap_or("fr"));
            }
            stream.accept_waveform(SAMPLE_RATE as i32, pcm);
            self.recognizer.decode(&stream);
            let r = stream
                .get_result()
                .ok_or_else(|| VoiceError::Stt("transcription : aucun résultat".into()))?;
            let length = pcm.len() as f32 / SAMPLE_RATE as f32;
            Ok(result_words(
                &r.text,
                &r.tokens,
                r.timestamps.as_deref(),
                length,
            ))
        }
    }

    pub fn load(
        model: &SttModel,
        paths: &ModelPaths,
        threads: u32,
    ) -> Result<Box<dyn OfflineEngine>, VoiceError> {
        let mut c = so::OfflineRecognizerConfig::default();
        let m = &mut c.model_config;
        m.num_threads = threads as i32;
        m.tokens = file(model, paths, "tokens")?;
        match model.kind {
            SttKind::Transducer => {
                m.transducer = so::OfflineTransducerModelConfig {
                    encoder: file(model, paths, "encoder")?,
                    decoder: file(model, paths, "decoder")?,
                    joiner: file(model, paths, "joiner")?,
                };
                m.model_type = Some("nemo_transducer".into());
            }
            SttKind::Canary => {
                m.canary = so::OfflineCanaryModelConfig {
                    encoder: file(model, paths, "encoder")?,
                    decoder: file(model, paths, "decoder")?,
                    // Canary transcribes the language it is told: set again on each stream.
                    src_lang: Some("fr".into()),
                    tgt_lang: Some("fr".into()),
                    use_pnc: true,
                };
            }
            SttKind::SenseVoice => {
                m.sense_voice = so::OfflineSenseVoiceModelConfig {
                    model: file(model, paths, "model")?,
                    language: Some("auto".into()),
                    use_itn: true,
                };
            }
            SttKind::Moonshine => {
                m.moonshine = so::OfflineMoonshineModelConfig {
                    encoder: file(model, paths, "encoder")?,
                    merged_decoder: file(model, paths, "merged_decoder")?,
                    ..Default::default()
                };
            }
            SttKind::Cohere => {
                m.cohere_transcribe = so::OfflineCohereTranscribeModelConfig {
                    encoder: file(model, paths, "encoder")?,
                    decoder: file(model, paths, "decoder")?,
                    use_punct: true,
                    use_itn: true,
                    ..Default::default()
                };
            }
            SttKind::StreamingTransducer => {
                return Ok(Box::new(Online::load(model, paths, threads)?))
            }
            SttKind::Whisper => {
                return Err(VoiceError::Stt(format!(
                    "{} : pas un modèle sherpa hors ligne",
                    model.id
                )));
            }
        }
        let recognizer = so::OfflineRecognizer::create(&c)
            .ok_or_else(|| VoiceError::Stt(format!("{} : chargement impossible", model.id)))?;
        Ok(Box::new(Engine {
            recognizer,
            lang_options: match model.kind {
                SttKind::Canary => &["src_lang", "tgt_lang"],
                SttKind::Cohere => &["language"],
                _ => &[],
            },
        }))
    }

    /// A loaded streaming recogniser; its sessions share it.
    pub struct Online(Arc<so::OnlineRecognizer>);

    impl Online {
        pub fn load(
            model: &SttModel,
            paths: &ModelPaths,
            threads: u32,
        ) -> Result<Self, VoiceError> {
            let mut c = so::OnlineRecognizerConfig::default();
            // FastConformer front end: 128 mel bins.
            c.feat_config.feature_dim = 128;
            c.model_config.transducer = so::OnlineTransducerModelConfig {
                encoder: file(model, paths, "encoder")?,
                decoder: file(model, paths, "decoder")?,
                joiner: file(model, paths, "joiner")?,
            };
            c.model_config.tokens = file(model, paths, "tokens")?;
            c.model_config.num_threads = threads as i32;
            so::OnlineRecognizer::create(&c)
                .map(|r| Self(Arc::new(r)))
                .ok_or_else(|| VoiceError::Stt(format!("{} : chargement impossible", model.id)))
        }

        pub fn session(&self, lang: Lang) -> Session {
            let stream = self.0.create_stream();
            if let Some(code) = lang_code(lang) {
                stream.set_option("language", code);
            }
            Session {
                recognizer: Arc::clone(&self.0),
                stream,
                samples: 0,
            }
        }
    }

    /// The whole clip through one session (the timed path of a streaming model).
    impl OfflineEngine for Online {
        fn decode(&mut self, pcm: &[f32], lang: Lang) -> Result<Vec<TimedWord>, VoiceError> {
            let mut session = self.session(lang);
            session.push(pcm);
            Ok(session.finish())
        }
    }

    pub struct Session {
        recognizer: Arc<so::OnlineRecognizer>,
        stream: so::OnlineStream,
        samples: usize,
    }

    impl Session {
        fn drain(&self) {
            while self.recognizer.is_ready(&self.stream) {
                self.recognizer.decode(&self.stream);
            }
        }

        pub fn push(&mut self, pcm: &[f32]) -> String {
            self.samples += pcm.len();
            self.stream.accept_waveform(SAMPLE_RATE as i32, pcm);
            self.drain();
            self.recognizer
                .get_result(&self.stream)
                .map(|r| r.text)
                .unwrap_or_default()
        }

        pub fn finish(self) -> Vec<TimedWord> {
            let tail = vec![0.0; (STREAM_TAIL_S * SAMPLE_RATE as f32) as usize];
            self.stream.accept_waveform(SAMPLE_RATE as i32, &tail);
            self.stream.input_finished();
            self.drain();
            let length = self.samples as f32 / SAMPLE_RATE as f32;
            self.recognizer
                .get_result(&self.stream)
                .map(|r| result_words(&r.text, &r.tokens, r.timestamps.as_deref(), length))
                .unwrap_or_default()
        }
    }
}

#[cfg(not(any(target_os = "macos", ifa_sherpa)))]
mod sherpa {
    use super::{OfflineEngine, SttModel, TimedWord};
    use crate::{Lang, ModelPaths, VoiceError};

    fn unavailable(model: &SttModel) -> VoiceError {
        VoiceError::Stt(format!(
            "{} : pas disponible sur cette plateforme",
            model.id
        ))
    }

    pub fn load(
        model: &SttModel,
        _: &ModelPaths,
        _: u32,
    ) -> Result<Box<dyn OfflineEngine>, VoiceError> {
        Err(unavailable(model))
    }

    pub enum Online {}

    impl Online {
        pub fn load(model: &SttModel, _: &ModelPaths, _: u32) -> Result<Self, VoiceError> {
            Err(unavailable(model))
        }

        pub fn session(&self, _: Lang) -> Session {
            match *self {}
        }
    }

    pub enum Session {}

    impl Session {
        pub fn push(&mut self, _: &[f32]) -> String {
            match *self {}
        }

        pub fn finish(self) -> Vec<TimedWord> {
            match self {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_models_resolve_to_pinned_files() {
        assert!(stt_models().len() >= 10);
        for m in stt_models() {
            assert!(!m.files.is_empty(), "{}", m.id);
            for (_, f) in &m.files {
                assert!(
                    crate::pinned_sha256(f).is_some(),
                    "{} : {f} sans empreinte",
                    m.id
                );
            }
            assert_eq!(
                m.streaming,
                m.kind == SttKind::StreamingTransducer,
                "{}",
                m.id
            );
        }
        // The command path's whispers are library models too, under the same files.
        let small = stt_model("whisper_small").unwrap();
        assert_eq!(small.files[0].1, "ggml-small-q5_1.bin");
        assert_eq!(stt_model("parakeet_tdt_v3").unwrap().files.len(), 4);
    }

    #[test]
    fn missing_or_tampered_files_are_refused_before_loading() {
        let dir = std::env::temp_dir().join(format!("ifa-stt-lib-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = ModelPaths { dir: dir.clone() };
        let pcm = vec![0.0; SAMPLE_RATE as usize];
        for id in ["canary_180m_flash", "whisper_tiny"] {
            let mut asr = timed_transcriber(stt_model(id).unwrap(), &paths, 4);
            let err = asr.transcribe_timed(&pcm, Lang::Fr).unwrap_err();
            assert!(matches!(err, VoiceError::ModelMissing(_)), "{id}: {err:?}");
        }
        std::fs::write(dir.join("ggml-tiny-q5_1.bin"), b"not the pinned model").unwrap();
        let mut asr = timed_transcriber(stt_model("whisper_tiny").unwrap(), &paths, 4);
        let err = asr.transcribe_timed(&pcm, Lang::Fr).unwrap_err();
        assert!(matches!(err, VoiceError::InvalidModel(_)), "{err:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn untimed_results_spread_their_words_over_the_clip() {
        let words = result_words("Bonjour Awa, ça va ?", &[], None, 2.0);
        let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["Bonjour", "Awa,", "ça", "va", "?"]);
        assert_eq!(words[0].start, 0.0);
        assert!((words[4].end - 2.0).abs() < 1e-5);
        assert!(words.windows(2).all(|p| p[0].end <= p[1].start + 1e-6));
        assert!(result_words("", &[], None, 1.0).is_empty());
        // Token times win when there is one per token.
        let tokens = [" Bon", "jour"].map(String::from);
        let timed = result_words("Bonjour", &tokens, Some(&[0.2, 0.3]), 1.0);
        assert_eq!(timed.len(), 1);
        assert!((timed[0].start - 0.2).abs() < 1e-6);
    }

    #[test]
    fn streaming_needs_a_streaming_model() {
        let paths = ModelPaths {
            dir: std::env::temp_dir(),
        };
        let err = Streaming::new(stt_model("parakeet_tdt_v3").unwrap(), &paths, 4)
            .err()
            .unwrap();
        assert!(matches!(err, VoiceError::Stt(_)), "{err:?}");
    }
}
