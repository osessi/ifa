//! Transcription whisper.cpp (via `whisper-rs`), chargée à la demande.
//!
//! Le modèle (plusieurs centaines de Mo) n'est lu qu'au premier [`Transcriber::transcribe`]
//! et libéré par [`Stt::unload_if_idle`] après une période d'inactivité. Le calcul se fait
//! sur le processeur ; Metal n'est activé que sur Apple Silicon (voir `Cargo.toml`).

use crate::{ModelPaths, VoiceError, SAMPLE_RATE};
use std::path::Path;
use std::time::{Duration, Instant};
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

pub use crate::models::WhisperSize;

/// Durée d'inactivité après laquelle l'appelant devrait décharger le modèle.
pub const DEFAULT_IDLE: Duration = Duration::from_secs(120);

/// Plafond de `audio_ctx` : 30 s d'audio, la fenêtre native de whisper.
const MAX_AUDIO_CTX: i32 = 1500;
/// Trames d'encodeur par seconde d'audio.
const FRAMES_PER_SECOND: u64 = 50;
/// Marge ajoutée à la durée réelle (valeur mesurée au spike, §4).
const AUDIO_CTX_MARGIN: u64 = 64;

/// Langue de reconnaissance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Fr,
    En,
    /// Détection automatique par whisper.
    Auto,
}

impl Lang {
    fn code(self) -> Option<&'static str> {
        match self {
            Lang::Fr => Some("fr"),
            Lang::En => Some("en"),
            Lang::Auto => None,
        }
    }
}

/// Reconnaissance vocale : permet d'injecter un faux transcripteur dans les tests des
/// couches supérieures.
pub trait Transcriber {
    fn transcribe(
        &mut self,
        pcm: &[f32],
        lang: Lang,
        prompt: Option<&str>,
    ) -> Result<String, VoiceError>;
}

/// Moteur chargé en mémoire. Abstrait pour pouvoir injecter un chargeur factice.
pub trait Engine {
    /// `audio_ctx` : fenêtre d'encodeur en trames (voir [`audio_ctx`]).
    fn run(
        &mut self,
        pcm: &[f32],
        lang: Lang,
        prompt: Option<&str>,
        audio_ctx: i32,
    ) -> Result<String, VoiceError>;
}

/// Fenêtre d'encodeur adaptée à la durée du clip : `ceil(durée_s × 50) + 64`, plafonnée à
/// 1500. Réduit fortement le coût des commandes courtes (spike §4). À ne pas appliquer au
/// modèle turbo, qui n'est pas utilisé ici.
pub fn audio_ctx(samples: usize) -> i32 {
    let frames = (samples as u64 * FRAMES_PER_SECOND).div_ceil(SAMPLE_RATE as u64);
    (frames + AUDIO_CTX_MARGIN).min(MAX_AUDIO_CTX as u64) as i32
}

type Loader = Box<dyn FnMut() -> Result<Box<dyn Engine>, VoiceError>>;

/// Transcripteur whisper à chargement paresseux.
pub struct Stt {
    loader: Loader,
    engine: Option<Box<dyn Engine>>,
    last_used: Instant,
}

impl Stt {
    /// Aucun fichier n'est lu ici : le modèle se charge au premier `transcribe`.
    pub fn new(paths: &ModelPaths, size: WhisperSize, threads: u32) -> Self {
        let path = paths.whisper(size);
        Self::with_loader(Box::new(move || {
            Ok(Box::new(WhisperEngine::load(&path, threads)?))
        }))
    }

    /// Construit un `Stt` avec un chargeur de moteur arbitraire (tests).
    pub fn with_loader(loader: Loader) -> Self {
        Self {
            loader,
            engine: None,
            last_used: Instant::now(),
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.engine.is_some()
    }

    /// Libère le modèle s'il n'a pas servi depuis au moins `idle` (défaut conseillé :
    /// [`DEFAULT_IDLE`]). Il se recharge au prochain `transcribe`.
    pub fn unload_if_idle(&mut self, idle: Duration) {
        if self.engine.is_some() && self.last_used.elapsed() >= idle {
            self.engine = None;
        }
    }
}

impl Transcriber for Stt {
    fn transcribe(
        &mut self,
        pcm: &[f32],
        lang: Lang,
        prompt: Option<&str>,
    ) -> Result<String, VoiceError> {
        if self.engine.is_none() {
            self.engine = Some((self.loader)()?);
        }
        let engine = self.engine.as_mut().expect("moteur chargé ci-dessus");
        let result = engine.run(pcm, lang, prompt, audio_ctx(pcm.len()));
        self.last_used = Instant::now();
        result
    }
}

struct WhisperEngine {
    state: WhisperState,
    threads: i32,
}

impl WhisperEngine {
    fn load(path: &Path, threads: u32) -> Result<Self, VoiceError> {
        if !path.is_file() {
            return Err(VoiceError::ModelMissing(path.to_path_buf()));
        }
        let path_str = path
            .to_str()
            .ok_or_else(|| VoiceError::Stt(format!("chemin non UTF-8 : {}", path.display())))?;
        // Les journaux de whisper.cpp ne vont nulle part (pas de backend de log activé).
        whisper_rs::install_logging_hooks();
        let mut params = WhisperContextParameters::default();
        // Metal sort du charabia sur Mac Intel (spike §4) : GPU seulement si la feature
        // `metal` est compilée, c'est-à-dire sur Apple Silicon.
        params.use_gpu(cfg!(all(target_os = "macos", target_arch = "aarch64")));
        let ctx = WhisperContext::new_with_params(path_str, params).map_err(stt_error)?;
        let state = ctx.create_state().map_err(stt_error)?;
        Ok(Self {
            state,
            threads: threads.max(1) as i32,
        })
    }
}

impl Engine for WhisperEngine {
    fn run(
        &mut self,
        pcm: &[f32],
        lang: Lang,
        prompt: Option<&str>,
        audio_ctx: i32,
    ) -> Result<String, VoiceError> {
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(lang.code());
        params.set_n_threads(self.threads);
        params.set_no_context(true);
        params.set_single_segment(true);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_special(false);
        params.set_print_timestamps(false);
        params.set_audio_ctx(audio_ctx);
        if let Some(prompt) = prompt {
            params.set_initial_prompt(prompt);
        }
        self.state.full(params, pcm).map_err(stt_error)?;
        let mut text = String::new();
        for segment in self.state.as_iter() {
            text.push_str(&segment.to_str_lossy().map_err(stt_error)?);
        }
        Ok(text.trim().to_string())
    }
}

fn stt_error(e: impl std::fmt::Display) -> VoiceError {
    VoiceError::Stt(e.to_string())
}
