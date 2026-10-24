//! Transcription whisper.cpp (via `whisper-rs`), chargée à la demande.
//!
//! Le modèle (plusieurs centaines de Mo) n'est lu qu'au premier [`Transcriber::transcribe`]
//! et libéré par [`Stt::unload_if_idle`] après une période d'inactivité. Le calcul se fait
//! sur le processeur ; Metal n'est activé que sur Apple Silicon (voir `Cargo.toml`).

use crate::asr::{TimedTranscriber, TimedWord};
use crate::{ModelPaths, VoiceError, SAMPLE_RATE};
use std::path::{Path, PathBuf};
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
/// Plancher de `audio_ctx` : la fenêtre d'un clip de 3 s (150 + 64). En dessous, whisper
/// entend mal la moitié des commandes de 2 à 3 s (mesuré à l'étape 2a : WER des commandes
/// 0,60 sans plancher, 0,18 avec, pour ~0,41 s par commande).
const MIN_AUDIO_CTX: u64 = 214;
/// Probabilité de « pas de parole » au-delà de laquelle whisper écarte un segment (s'il est
/// aussi peu probable, cf. `logprob_thold`).
const NO_SPEECH_THOLD: f32 = 0.6;
/// Formules que whisper produit sur du silence ou du bruit (héritées des sous-titres de son
/// corpus d'entraînement), comparées au texte normalisé.
///
/// Sous-chaîne qu'aucune commande ne contient.
const HALLUCINATION_MARKERS: &[&str] = &["amara org"];
/// Débuts de génériques de sous-titrage (« Sous-titrage ST' 501 », « Sous-titres réalisés
/// par… ») : reconnus seulement en tête d'énoncé, en mots entiers, pour qu'une commande comme
/// « Ifa, active le sous-titrage » passe.
const HALLUCINATION_PREFIXES: &[&str] = &["sous titres réalisés", "sous titrage"];
/// Phrases entières.
const HALLUCINATION_PHRASES: &[&str] = &[
    "merci d avoir regardé",
    "merci d avoir regardé cette vidéo",
    "merci de votre attention",
    "abonnez vous",
];

/// Langue de reconnaissance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Fr,
    En,
    /// Détection automatique par whisper.
    Auto,
}

impl Lang {
    pub(crate) fn code(self) -> Option<&'static str> {
        match self {
            Lang::Fr => Some("fr"),
            Lang::En => Some("en"),
            Lang::Auto => None,
        }
    }
}

/// Reconnaissance vocale : permet d'injecter un faux transcripteur dans les tests des
/// couches supérieures. `Send` : le pipeline l'utilise sur un fil dédié.
///
/// Les commandes doivent être transcrites avec l'amorce d'éveil [`crate::WAKE_PROMPT`]
/// (`"Ifa. Hé Fa. Fa, stop."`) comme `prompt` : sans elle, whisper entend mal le mot d'éveil et la commande qui suit.
/// Le résultat est vide si whisper n'a rien reconnu (silence, bruit, hallucination connue).
pub trait Transcriber: Send {
    fn transcribe(
        &mut self,
        pcm: &[f32],
        lang: Lang,
        prompt: Option<&str>,
    ) -> Result<String, VoiceError>;

    /// Libère le modèle s'il n'a pas servi depuis au moins `idle` (il se recharge au prochain
    /// appel). Par défaut, rien à libérer.
    fn unload_if_idle(&mut self, _idle: Duration) {}
}

/// Moteur chargé en mémoire. Abstrait pour pouvoir injecter un chargeur factice.
pub trait Engine: Send {
    /// `audio_ctx` : fenêtre d'encodeur en trames (voir [`audio_ctx`]).
    fn run(
        &mut self,
        pcm: &[f32],
        lang: Lang,
        prompt: Option<&str>,
        audio_ctx: i32,
    ) -> Result<String, VoiceError>;

    /// One entry per word with its time in the clip (dictation, meetings). Engines without
    /// timestamps refuse.
    fn run_timed(&mut self, _pcm: &[f32], _lang: Lang) -> Result<Vec<TimedWord>, VoiceError> {
        Err(VoiceError::Stt("no word timestamps".into()))
    }
}

/// Fenêtre d'encodeur adaptée à la durée du clip : `max(ceil(durée_s × 50) + 64, 214)`,
/// plafonnée à 1500. Réduit fortement le coût des commandes courtes (spike §4) sans
/// descendre sous la fenêtre de 3 s, en dessous de laquelle la précision s'effondre. À ne pas
/// appliquer au modèle turbo, qui n'est pas utilisé ici.
pub fn audio_ctx(samples: usize) -> i32 {
    let frames = (samples as u64 * FRAMES_PER_SECOND).div_ceil(SAMPLE_RATE as u64);
    (frames + AUDIO_CTX_MARGIN)
        .max(MIN_AUDIO_CTX)
        .min(MAX_AUDIO_CTX as u64) as i32
}

/// Répétitions consécutives à partir desquelles un groupe de mots est une boucle de décodage.
const MIN_REPEATS: usize = 4;

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Ramène à une occurrence tout groupe de mots répété au moins [`MIN_REPEATS`] fois de suite
/// (boucle de décodage de whisper). Les mots sont comparés normalisés ; le texte n'est
/// réécrit (mots séparés d'une espace) que si une boucle est trouvée.
fn collapse_repeats(text: String) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let keys: Vec<String> = words.iter().map(|w| normalize(w)).collect();
    let n = words.len();
    let mut kept: Vec<&str> = Vec::with_capacity(n);
    let mut collapsed = false;
    let mut i = 0;
    while i < n {
        let mut step = 1;
        for period in 1..=(n - i) / MIN_REPEATS {
            let unit = &keys[i..i + period];
            let repeats = 1
                + (1..)
                    .take_while(|k| {
                        let start = i + k * period;
                        start + period <= n && keys[start..start + period] == *unit
                    })
                    .count();
            if repeats >= MIN_REPEATS {
                kept.extend(&words[i..i + period]);
                step = repeats * period;
                collapsed = true;
                break;
            }
        }
        if step == 1 {
            kept.push(words[i]);
        }
        i += step;
    }
    if collapsed {
        kept.join(" ")
    } else {
        text
    }
}

/// Texte vide si `text` ne contient aucun mot ou n'est qu'une hallucination connue de whisper.
fn discard_hallucination(text: String) -> String {
    let normalized = normalize(&text);
    let hallucinated = normalized.is_empty()
        || HALLUCINATION_MARKERS.iter().any(|m| normalized.contains(m))
        || HALLUCINATION_PREFIXES.iter().any(|p| {
            normalized
                .strip_prefix(p)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
        })
        || HALLUCINATION_PHRASES.contains(&normalized.as_str());
    if hallucinated {
        String::new()
    } else {
        text
    }
}

type Loader = Box<dyn FnMut() -> Result<Box<dyn Engine>, VoiceError> + Send>;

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
            Ok(Box::new(WhisperEngine::load(&path, threads, false)?))
        }))
    }

    /// Whisper from any ggml file (the transcription library's models), loaded on first use.
    /// `full_ctx`: always the full 30 s encoder window (large-v3 and its turbo and distilled
    /// variants lose words with a shortened one).
    pub fn from_file(path: PathBuf, threads: u32, full_ctx: bool) -> Self {
        Self::with_loader(Box::new(move || {
            Ok(Box::new(WhisperEngine::load(&path, threads, full_ctx)?))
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

    fn engine(&mut self) -> Result<&mut Box<dyn Engine>, VoiceError> {
        if self.engine.is_none() {
            self.engine = Some((self.loader)()?);
        }
        Ok(self.engine.as_mut().expect("moteur chargé ci-dessus"))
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
        let result = self.engine()?.run(pcm, lang, prompt, audio_ctx(pcm.len()));
        self.last_used = Instant::now();
        result.map(collapse_repeats).map(discard_hallucination)
    }

    fn unload_if_idle(&mut self, idle: Duration) {
        Stt::unload_if_idle(self, idle);
    }
}

/// Whisper with word timestamps, for the « Whisper » choices of dictation and meetings.
impl TimedTranscriber for Stt {
    fn transcribe_timed(&mut self, pcm: &[f32], lang: Lang) -> Result<Vec<TimedWord>, VoiceError> {
        let result = self.engine()?.run_timed(pcm, lang);
        self.last_used = Instant::now();
        let words = result?;
        let text: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        if discard_hallucination(text.join(" ")).is_empty() {
            return Ok(Vec::new());
        }
        Ok(words)
    }

    fn unload_if_idle(&mut self, idle: Duration) {
        Stt::unload_if_idle(self, idle);
    }
}

struct WhisperEngine {
    state: WhisperState,
    threads: i32,
    full_ctx: bool,
}

impl WhisperEngine {
    fn load(path: &Path, threads: u32, full_ctx: bool) -> Result<Self, VoiceError> {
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
            full_ctx,
        })
    }
}

impl Engine for WhisperEngine {
    fn run_timed(&mut self, pcm: &[f32], lang: Lang) -> Result<Vec<TimedWord>, VoiceError> {
        // The command path's settings (see `run`), without its prompt and single segment.
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(lang.code());
        params.set_n_threads(self.threads);
        params.set_no_context(true);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_special(false);
        params.set_print_timestamps(false);
        params.set_audio_ctx(if self.full_ctx {
            0
        } else {
            audio_ctx(pcm.len())
        });
        params.set_temperature_inc(0.0);
        params.set_no_speech_thold(NO_SPEECH_THOLD);
        // One segment per word, each with its own start and end (centiseconds).
        params.set_token_timestamps(true);
        params.set_max_len(1);
        params.set_split_on_word(true);
        self.state.full(params, pcm).map_err(stt_error)?;
        let mut words = Vec::new();
        for segment in self.state.as_iter() {
            let text = segment
                .to_str_lossy()
                .map_err(stt_error)?
                .trim()
                .to_string();
            if !text.is_empty() {
                let (start, end) = (segment.start_timestamp(), segment.end_timestamp());
                words.push(TimedWord {
                    text,
                    start: start as f32 / 100.0,
                    end: end as f32 / 100.0,
                });
            }
        }
        Ok(words)
    }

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
        // Pas de repli à température plus haute : sur des clips courts il produit des
        // variantes plus fausses et coûte des passes de décodage supplémentaires.
        params.set_temperature_inc(0.0);
        params.set_no_speech_thold(NO_SPEECH_THOLD);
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
