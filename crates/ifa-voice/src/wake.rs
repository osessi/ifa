//! Mot d'éveil (« Ifa », « Hé Fa ») et interruption (« Fa, stop »).
//!
//! [`TranscriptWake`] est le détecteur provisoire de l'étape 2a : il transcrit le début de
//! chaque segment et cherche le mot d'éveil en tête de phrase. [`OwwWake`] est le squelette du
//! détecteur de l'étape 2b (architecture openWakeWord : mel → embedding → classifieur ONNX),
//! qui le remplacera une fois les modèles « Ifa », « Hé Fa » et « Fa, stop » entraînés.
//!
//! Pendant la parole d'Ifa (mode parole, [`WakeDetector::set_speaking`]), seule
//! l'interruption est recherchée : le moteur n'évalue rien d'autre.

use crate::{
    session, Lang, ModelPaths, Segment, Stt, Transcriber, VoiceError, WhisperSize, SAMPLE_RATE,
};
use ort::session::Session;
use ort::value::Tensor;
use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;

/// Amorce donnée à whisper pour toute transcription de la chaîne vocale : sans elle, il
/// entend mal le mot d'éveil (« Il fa ») et « Fa, stop ».
pub const WAKE_PROMPT: &str = "Ifa. Hé Fa. Fa, stop.";

/// Durée transcrite par la passe rapide de [`TranscriptWake`] : 2 s.
const DETECT_SAMPLES: usize = 2 * SAMPLE_RATE as usize;

/// Variantes de transcription d'un mot d'éveil, relevées sur les sorties de whisper (avec et
/// sans amorce) : `(forme canonique, variantes)`, sans accents (voir [`fold`]). « il fa » (sans
/// amorce) est écarté, trop proche de « il fait » mal entendu.
const TRANSCRIPTION_VARIANTS: &[(&str, &[&str])] = &[
    ("ifa", &["i fa", "y fa", "yfa"]),
    ("he fa", &["hey fa", "eh fa", "et fa"]),
];

/// Interruption telle que whisper l'entend (« Fa, stop » rendu « Vastop », « Vastob. »,
/// « Vastopes. »), en plus de « fa stop » et de « <mot d'éveil> stop ».
const STOP_PHRASES: &[&str] = &[
    "fa stop", "va stop", "vastop", "vastob", "vastopes", "fastop",
];

/// Premier mot accepté comme interruption en mode parole (« Stop, attends une seconde »).
const BARE_STOP: &str = "stop";

/// Mots minimum d'une recopie partielle de l'amorce (« Ifa. Hé Fa. ») : en dessous, « Ifa »
/// seul reste un mot d'éveil.
const MIN_ECHO_WORDS: usize = 3;

/// Longueur maximale d'une commande, en caractères (au-delà : tronquée).
pub const MAX_COMMAND_CHARS: usize = 400;

/// Résultat d'un détecteur pour un segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeMatch {
    None,
    /// Mot d'éveil en tête ; `command` est le reste de la phrase (vide si rien ne suit).
    Wake {
        command: String,
    },
    /// Interruption de la parole d'Ifa.
    Stop,
}

/// Détecteur de mot d'éveil. `Send` : le moteur l'utilise sur son propre fil.
pub trait WakeDetector: Send {
    fn check(&mut self, seg: &Segment) -> Result<WakeMatch, VoiceError>;
    /// Mode parole (Ifa parle) : seule l'interruption est recherchée.
    fn set_speaking(&mut self, speaking: bool);
    /// Libère les modèles inutilisés depuis `idle` (voir [`Transcriber::unload_if_idle`]).
    fn unload_if_idle(&mut self, _idle: Duration) {}
    /// Every captured sample of the stream, in order: exactly the frames the segmenter
    /// receives, each one fed **before** it is pushed to the segmenter (the segment it closes
    /// is then fully fed when checked). Ignored by detectors that only look at segments.
    fn feed(&mut self, _pcm: &[f32]) -> Result<(), VoiceError> {
        Ok(())
    }
    /// Stream (re)start: device opened or changed, capture resumed after a gap. The only
    /// point where streaming state is reset (never per segment).
    fn start_stream(&mut self) {}
    /// Stream stopped: pending audio is scored (final partial chunk padded with zeros), before
    /// the segmenter's last segment is flushed and checked. A later feed starts a new stream.
    fn end_stream(&mut self) -> Result<(), VoiceError> {
        Ok(())
    }
}

/// Mots d'éveil configurables. Les variantes de transcription connues ne s'appliquent qu'aux
/// mots par défaut (« ifa », « hé fa », accents ignorés).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeWords {
    pub primary: String,
    pub aliases: Vec<String>,
}

impl Default for WakeWords {
    fn default() -> Self {
        Self {
            primary: "ifa".into(),
            aliases: vec!["hé fa".into()],
        }
    }
}

/// Mot d'un texte : minuscules sans accents, et position de fin dans le texte d'origine.
struct Token {
    word: String,
    end: usize,
}

/// Lettre minuscule sans accent (« é » → « e », « œ » → « oe »).
fn fold(c: char, out: &mut String) {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => out.push('a'),
        'ç' => out.push('c'),
        'è' | 'é' | 'ê' | 'ë' => out.push('e'),
        'ì' | 'í' | 'î' | 'ï' => out.push('i'),
        'ñ' => out.push('n'),
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => out.push('o'),
        'ù' | 'ú' | 'û' | 'ü' => out.push('u'),
        'ý' | 'ÿ' => out.push('y'),
        'œ' => out.push_str("oe"),
        'æ' => out.push_str("ae"),
        c => out.push(c),
    }
}

/// Découpe en mots alphanumériques (même découpage que la normalisation de `stt`), en
/// minuscules sans accents.
fn tokenize(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match (c.is_alphanumeric(), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                let mut word = String::new();
                text[s..i]
                    .chars()
                    .flat_map(char::to_lowercase)
                    .for_each(|c| fold(c, &mut word));
                tokens.push(Token { word, end: i });
                start = None;
            }
            _ => {}
        }
    }
    tokens
}

fn words(phrase: &str) -> Vec<String> {
    tokenize(phrase).into_iter().map(|t| t.word).collect()
}

fn starts_with(tokens: &[Token], phrase: &[String]) -> bool {
    !phrase.is_empty()
        && tokens.len() >= phrase.len()
        && tokens.iter().zip(phrase).all(|(t, w)| t.word == *w)
}

/// Texte d'origine après `last`, sans la ponctuation ni les espaces de tête et de fin.
fn rest_after<'a>(text: &'a str, last: &Token) -> &'a str {
    text[last.end..]
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .trim_end()
}

/// Au plus [`MAX_COMMAND_CHARS`] caractères (aussi pour les commandes sans mot d'éveil).
pub(crate) fn capped(command: &str) -> String {
    match command.char_indices().nth(MAX_COMMAND_CHARS) {
        Some((end, _)) => command[..end].trim_end().to_string(),
        None => command.to_string(),
    }
}

/// Formes reconnues, calculées une fois pour des mots d'éveil donnés.
struct Matcher {
    /// Formes du mot d'éveil, les plus longues d'abord.
    wake: Vec<Vec<String>>,
    stop: Vec<Vec<String>>,
    prompt: Vec<String>,
}

impl Matcher {
    fn new(words_cfg: &WakeWords) -> Self {
        let mut wake = Vec::new();
        for word in std::iter::once(&words_cfg.primary).chain(&words_cfg.aliases) {
            let canonical = words(word);
            if canonical.is_empty() {
                continue;
            }
            let joined = canonical.join(" ");
            for (form, variants) in TRANSCRIPTION_VARIANTS {
                if *form == joined {
                    wake.extend(variants.iter().map(|v| words(v)));
                }
            }
            wake.push(canonical);
        }
        wake.sort_by_key(|f| std::cmp::Reverse(f.len()));
        let mut stop: Vec<Vec<String>> = STOP_PHRASES.iter().map(|p| words(p)).collect();
        stop.extend(wake.iter().cloned().map(|mut f| {
            f.push(BARE_STOP.into());
            f
        }));
        Self {
            wake,
            stop,
            prompt: words(WAKE_PROMPT),
        }
    }

    /// `text` sans l'amorce recopiée en tête ; vide si `text` n'est qu'une recopie, entière
    /// ou partielle (début de l'amorce, au moins [`MIN_ECHO_WORDS`] mots).
    fn strip_echo<'a>(&self, text: &'a str) -> &'a str {
        let tokens = tokenize(text);
        let rest = if starts_with(&tokens, &self.prompt) {
            rest_after(text, &tokens[self.prompt.len() - 1])
        } else {
            text
        };
        let tokens = tokenize(rest);
        let partial = (MIN_ECHO_WORDS..=self.prompt.len()).contains(&tokens.len())
            && starts_with(&tokens, &self.prompt[..tokens.len()]);
        if partial {
            ""
        } else {
            rest
        }
    }

    fn match_prefix(&self, text: &str, speaking: bool) -> WakeMatch {
        let text = self.strip_echo(text);
        let tokens = tokenize(text);
        if tokens.is_empty() {
            return WakeMatch::None;
        }
        if self.stop.iter().any(|f| starts_with(&tokens, f)) {
            return WakeMatch::Stop;
        }
        if speaking {
            return if tokens[0].word == BARE_STOP {
                WakeMatch::Stop
            } else {
                WakeMatch::None
            };
        }
        self.wake
            .iter()
            .find(|f| starts_with(&tokens, f))
            .map_or(WakeMatch::None, |f| WakeMatch::Wake {
                command: capped(rest_after(text, &tokens[f.len() - 1])),
            })
    }

    /// Le vocabulaire de l'interruption apparaît-il n'importe où dans `text` ?
    fn contains_stop(&self, text: &str) -> bool {
        let tokens = tokenize(text);
        (0..tokens.len()).any(|i| {
            tokens[i].word == BARE_STOP || self.stop.iter().any(|f| starts_with(&tokens[i..], f))
        })
    }

    /// Commande d'une transcription complète si elle commence bien par le mot d'éveil.
    fn confirmed_command(&self, transcript: &str) -> Option<String> {
        match self.match_prefix(transcript, false) {
            WakeMatch::Wake { command } => Some(command),
            _ => None,
        }
    }
}

impl WakeWords {
    /// Reconnaît le mot d'éveil ou l'interruption en tête de `text` (sortie de whisper).
    ///
    /// - vide, ou recopie de [`WAKE_PROMPT`] (entière, ou ses 3 premiers mots au moins) →
    ///   `None` ; une recopie entière suivie d'autre chose est ignorée ;
    /// - « fa stop », « <mot d'éveil> stop » ou une déformation connue (« vastop »…) →
    ///   `Stop`, quel que soit le mode ;
    /// - en mode parole : « stop » en premier mot → `Stop`, tout le reste → `None` ;
    /// - mot d'éveil (ou variante de transcription) → `Wake`, avec le reste du texte
    ///   d'origine, ponctuation de tête retirée, tronqué à [`MAX_COMMAND_CHARS`].
    ///
    /// Les mots sont comparés entiers, en minuscules et sans accents : « il fait », « en
    /// fait », « café » ne déclenchent rien.
    pub fn match_prefix(&self, text: &str, speaking: bool) -> WakeMatch {
        Matcher::new(self).match_prefix(text, speaking)
    }
}

impl WakeWords {
    /// `text` contient-il, n'importe où, de quoi être pris pour une interruption (« stop »
    /// seul, « fa stop », « vastop », « <mot d'éveil> stop »…) ? Même vocabulaire que
    /// [`match_prefix`](Self::match_prefix) : sert au moteur à reconnaître une phrase d'Ifa
    /// dont l'écho pourrait l'interrompre.
    pub fn contains_stop(&self, text: &str) -> bool {
        Matcher::new(self).contains_stop(text)
    }
}

/// [`WakeWords::match_prefix`] avec les mots d'éveil par défaut.
pub fn match_prefix(text: &str, speaking: bool) -> WakeMatch {
    WakeWords::default().match_prefix(text, speaking)
}

/// [`WakeWords::contains_stop`] avec les mots d'éveil par défaut.
pub fn contains_stop(text: &str) -> bool {
    WakeWords::default().contains_stop(text)
}

/// Détecteur provisoire par transcription : whisper `base` sur les 2 premières secondes du
/// segment, puis, si le mot d'éveil est en tête, whisper `small` sur le segment entier. Le mot
/// d'éveil n'est retenu que si la transcription `small` commence aussi par lui (sinon `None` :
/// « If I go there tomorrow. » est entendu « Ifa, goûter… » par base, « Il fait goûter… » par
/// small) ; la commande est le reste de la transcription `small`. Les deux passes reçoivent
/// [`WAKE_PROMPT`].
///
/// Limite mesurée : « Hé Fa, mets de la musique » est entendu « Réformé de la musique » ;
/// « Hé Fa » n'est pas fiable par transcription et viendra du modèle de l'étape 2b.
pub struct TranscriptWake {
    detect: Box<dyn Transcriber>,
    command: Box<dyn Transcriber>,
    matcher: Matcher,
    speaking: bool,
}

impl TranscriptWake {
    /// `detect` : transcripteur rapide (base) ; `command` : transcripteur précis (small).
    pub fn new(
        detect: Box<dyn Transcriber>,
        command: Box<dyn Transcriber>,
        words: WakeWords,
    ) -> Self {
        Self {
            detect,
            command,
            matcher: Matcher::new(&words),
            speaking: false,
        }
    }

    /// Whisper `base` pour la détection, `small` (q5_1) pour la commande, chargés à la demande.
    pub fn with_models(paths: &ModelPaths, threads: u32, words: WakeWords) -> Self {
        Self::new(
            Box::new(Stt::new(paths, WhisperSize::Base, threads)),
            Box::new(Stt::new(paths, WhisperSize::SmallQ5_1, threads)),
            words,
        )
    }
}

impl WakeDetector for TranscriptWake {
    fn check(&mut self, seg: &Segment) -> Result<WakeMatch, VoiceError> {
        if seg.pcm.is_empty() {
            return Ok(WakeMatch::None);
        }
        let head = &seg.pcm[..seg.pcm.len().min(DETECT_SAMPLES)];
        let text = self.detect.transcribe(head, Lang::Fr, Some(WAKE_PROMPT))?;
        match self.matcher.match_prefix(&text, self.speaking) {
            WakeMatch::Wake { .. } => {
                let full = self
                    .command
                    .transcribe(&seg.pcm, Lang::Fr, Some(WAKE_PROMPT))?;
                Ok(self
                    .matcher
                    .confirmed_command(&full)
                    .map_or(WakeMatch::None, |command| WakeMatch::Wake { command }))
            }
            other => Ok(other),
        }
    }

    fn set_speaking(&mut self, speaking: bool) {
        self.speaking = speaking;
    }

    fn unload_if_idle(&mut self, idle: Duration) {
        self.detect.unload_if_idle(idle);
        self.command.unload_if_idle(idle);
    }
}

// --- openWakeWord (step 2b) ------------------------------------------------------------------

/// openWakeWord audio chunk: 1280 samples (80 ms), one embedding each.
pub const OWW_CHUNK: usize = 1280;
/// Dimension of an openWakeWord embedding.
pub const OWW_EMBEDDING_DIM: usize = 96;
/// Consecutive embeddings seen by a classifier (1.28 s).
pub const OWW_WINDOW: usize = 16;
/// Classifier score from which a word is detected.
pub const OWW_THRESHOLD: f32 = 0.5;
/// Scores forced to 0 after a stream start, as openWakeWord does: their windows still hold
/// mostly the priming. Once per stream start, never per segment.
pub const OWW_WARMUP_CHUNKS: usize = 5;
/// Classifier peak delay covered by the shared chunk ↔ segment rule: chunks ending up to
/// 240 ms after the end of a segment's speech still count for it (also the pause rule's tail).
pub const WAKE_TAIL_MS: u32 = 240;

pub type OwwEmbedding = [f32; OWW_EMBEDDING_DIM];

/// Mel frames fed to the embedding model.
const MEL_WINDOW: usize = 76;
const MEL_BANDS: usize = 32;
/// Mel frames between two embeddings (one chunk: 1280 / 160).
const MEL_STEP: usize = 8;
/// Audio given to the mel model for each chunk: the chunk and 3 hops of 10 ms of context.
const MEL_INPUT: usize = OWW_CHUNK + 3 * 160;
/// Priming noise: 4 s.
const PRIMING_SAMPLES: usize = 4 * SAMPLE_RATE as usize;
const PRIMING_SEED: u32 = 0x1FA;
const WAKE_TAIL_SAMPLES: u64 = WAKE_TAIL_MS as u64 * SAMPLE_RATE as u64 / 1000;
/// Chunk scores kept: 20 s, more than the longest segment (15 s) and its pre-roll.
const SCORE_HISTORY: usize = 250;

/// 4 s of deterministic noise at int16 scale, the priming of the embedding window (replaces
/// openWakeWord's `np.random.randint(-1000, 1000, 64000)`): xorshift32 (u32), seed `0x1FA`,
/// `x ^= x << 13; x ^= x >> 17; x ^= x << 5`, value `(x % 2000) − 1000`. Same sequence as
/// `ifa_ww.features.priming_noise` (Python).
pub fn priming_noise() -> Vec<f32> {
    let mut x = PRIMING_SEED;
    (0..PRIMING_SAMPLES)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x % 2000) as f32 - 1000.0
        })
        .collect()
}

/// openWakeWord embedding stream; lets tests inject a fake model.
pub trait OwwFeatures: Send {
    /// Forgets previous audio (stream start): mel buffer back to 1, raw buffer back to 0.
    fn reset(&mut self);
    /// Embedding of a chunk of [`OWW_CHUNK`] samples (16 kHz, −1..1) in its context.
    fn push(&mut self, chunk: &[f32]) -> Result<OwwEmbedding, VoiceError>;
    /// Embedding window at a stream start: the last 16 embeddings (batch semantics) of
    /// [`priming_noise`].
    fn primed_window(&self) -> [OwwEmbedding; OWW_WINDOW];
}

/// Classifier of one word over a window of [`OWW_WINDOW`] embeddings: score 0..1.
pub trait WakeClassifier: Send {
    fn score(&mut self, window: &[OwwEmbedding]) -> Result<f32, VoiceError>;
}

/// openWakeWord mel + embedding, streamed like the Python reference
/// (`ifa_ww.features.Embedder.stream`): mel over the chunk and its context (int16 scale,
/// output `x / 10 + 2`), embedding over the last 76 mel frames (primed with 1).
pub struct OwwEmbedder {
    mel: Session,
    mel_input: String,
    embedding: Session,
    embedding_input: String,
    raw: Vec<f32>,
    mels: VecDeque<[f32; MEL_BANDS]>,
    primed: [OwwEmbedding; OWW_WINDOW],
}

fn first_input(session: &Session, model: &str) -> Result<String, VoiceError> {
    session
        .inputs()
        .first()
        .map(|i| i.name().to_string())
        .ok_or_else(|| VoiceError::Onnx(format!("{model} : aucune entrée")))
}

fn onnx(e: ort::Error) -> VoiceError {
    VoiceError::Onnx(e.to_string())
}

/// Transformed mel frames (`x / 10 + 2`) of `samples` (int16 scale).
fn mel_frames(
    session: &mut Session,
    input: &str,
    samples: Vec<f32>,
) -> Result<Vec<[f32; MEL_BANDS]>, VoiceError> {
    let tensor = Tensor::from_array(([1usize, samples.len()], samples)).map_err(onnx)?;
    let outputs = session.run(ort::inputs![input => tensor]).map_err(onnx)?;
    let mel = outputs[0].try_extract_tensor::<f32>().map_err(onnx)?.1;
    Ok(mel
        .as_chunks::<MEL_BANDS>()
        .0
        .iter()
        .map(|frame| frame.map(|v| v / 10.0 + 2.0))
        .collect())
}

/// Embedding of [`MEL_WINDOW`] mel frames.
fn embed<'a>(
    session: &mut Session,
    input: &str,
    frames: impl Iterator<Item = &'a [f32; MEL_BANDS]>,
) -> Result<OwwEmbedding, VoiceError> {
    let window: Vec<f32> = frames.flatten().copied().collect();
    let tensor = Tensor::from_array(([1usize, MEL_WINDOW, MEL_BANDS, 1], window)).map_err(onnx)?;
    let outputs = session.run(ort::inputs![input => tensor]).map_err(onnx)?;
    let emb = outputs[0].try_extract_tensor::<f32>().map_err(onnx)?.1;
    emb.try_into().map_err(|_| {
        VoiceError::Onnx(format!(
            "embedding openWakeWord de {} valeurs, {OWW_EMBEDDING_DIM} attendues",
            emb.len()
        ))
    })
}

impl OwwEmbedder {
    /// `init_onnx` must have succeeded first. Computes the primed window once.
    pub fn new(paths: &ModelPaths) -> Result<Self, VoiceError> {
        let mut mel = session(&paths.mel())?;
        let mut embedding = session(&paths.oww_embedding())?;
        let mel_input = first_input(&mel, "mel")?;
        let embedding_input = first_input(&embedding, "embedding")?;
        // Batch semantics (`Embedder.windows`): mel over the 4 s, windows of 76 frames every 8,
        // the last 16.
        let frames = mel_frames(&mut mel, &mel_input, priming_noise())?;
        let n_emb = frames.len().saturating_sub(MEL_WINDOW) / MEL_STEP + 1;
        if frames.len() < MEL_WINDOW || n_emb < OWW_WINDOW {
            return Err(VoiceError::Onnx(format!(
                "mel openWakeWord : {} trames pour l'amorce, au moins {} attendues",
                frames.len(),
                MEL_WINDOW + MEL_STEP * (OWW_WINDOW - 1)
            )));
        }
        let mut primed = [[0.0; OWW_EMBEDDING_DIM]; OWW_WINDOW];
        for (j, slot) in primed.iter_mut().enumerate() {
            let start = MEL_STEP * (n_emb - OWW_WINDOW + j);
            *slot = embed(
                &mut embedding,
                &embedding_input,
                frames[start..start + MEL_WINDOW].iter(),
            )?;
        }
        let mut embedder = Self {
            mel,
            mel_input,
            embedding,
            embedding_input,
            raw: Vec::new(),
            mels: VecDeque::new(),
            primed,
        };
        embedder.reset();
        Ok(embedder)
    }
}

impl OwwFeatures for OwwEmbedder {
    fn reset(&mut self) {
        self.raw = vec![0.0; MEL_INPUT];
        self.mels = std::iter::repeat_n([1.0; MEL_BANDS], MEL_WINDOW).collect();
    }

    fn push(&mut self, chunk: &[f32]) -> Result<OwwEmbedding, VoiceError> {
        if chunk.len() != OWW_CHUNK {
            return Err(VoiceError::Audio(format!(
                "openWakeWord attend {OWW_CHUNK} échantillons, reçu {}",
                chunk.len()
            )));
        }
        self.raw.drain(..OWW_CHUNK);
        self.raw.extend(chunk.iter().map(|v| v * 32768.0));
        let frames = mel_frames(&mut self.mel, &self.mel_input, self.raw.clone())?;
        self.mels.extend(frames);
        while self.mels.len() > MEL_WINDOW {
            self.mels.pop_front();
        }
        embed(&mut self.embedding, &self.embedding_input, self.mels.iter())
    }

    fn primed_window(&self) -> [OwwEmbedding; OWW_WINDOW] {
        self.primed
    }
}

/// openWakeWord ONNX classifier: `[1, 16, 96]` → `[1, 1]`.
pub struct OnnxClassifier {
    session: Session,
    input: String,
}

impl OnnxClassifier {
    /// `init_onnx` must have succeeded first.
    pub fn new(path: &Path) -> Result<Self, VoiceError> {
        let session = session(path)?;
        Ok(Self {
            input: first_input(&session, "classifieur")?,
            session,
        })
    }
}

impl WakeClassifier for OnnxClassifier {
    fn score(&mut self, window: &[OwwEmbedding]) -> Result<f32, VoiceError> {
        let data: Vec<f32> = window.iter().flatten().copied().collect();
        let input =
            Tensor::from_array(([1usize, window.len(), OWW_EMBEDDING_DIM], data)).map_err(onnx)?;
        let outputs = self
            .session
            .run(ort::inputs![self.input.as_str() => input])
            .map_err(onnx)?;
        let scores = outputs[0].try_extract_tensor::<f32>().map_err(onnx)?.1;
        scores
            .first()
            .copied()
            .ok_or_else(|| VoiceError::Onnx("classifieur : sortie vide".into()))
    }
}

/// Scores of one chunk of the stream, known at its end.
#[derive(Debug, Clone, Copy)]
struct ChunkScores {
    /// Stream position (samples) of the end of the chunk.
    end: u64,
    /// Highest wake-word score.
    wake: f32,
    stop: f32,
}

/// Scores of a segment's chunks under the shared chunk ↔ segment rule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegmentPeaks {
    /// Highest wake-word score (0 without counted chunks).
    pub wake: f32,
    /// End of the chunk of that score (the first one on a tie), in samples of the segment
    /// (`e_k − a`, not aligned with the segment).
    pub peak_end: usize,
    /// Highest stop score.
    pub stop: f32,
    /// Counted chunks.
    pub chunks: usize,
}

/// Step 2b detector: one classifier per wake word and one for the stop phrase, run on every
/// chunk of the **continuous** microphone stream ([`WakeDetector::feed`]), speech or silence.
/// The mel / embedding state and the 16-embedding window follow the whole stream and are
/// reset only at a stream start ([`WakeDetector::start_stream`]): the window then starts full
/// (primed) and the first [`OWW_WARMUP_CHUNKS`] scores are 0. Chunk scores are kept with their
/// stream position; [`check`](WakeDetector::check) only reads those of the segment's chunks
/// (shared chunk ↔ segment rule, see [`peaks`](Self::peaks)).
///
/// The stop phrase wins over the wake word; when the wake word is detected, the command is
/// transcribed over the whole segment (wake prompt); without the wake word at the head of
/// that transcription, it is kept whole.
pub struct OwwWake {
    features: Box<dyn OwwFeatures>,
    wake: Vec<Box<dyn WakeClassifier>>,
    stop: Box<dyn WakeClassifier>,
    command: Box<dyn Transcriber>,
    matcher: Matcher,
    speaking: bool,
    /// Last [`OWW_WINDOW`] embeddings.
    window: VecDeque<OwwEmbedding>,
    /// Samples of the chunk being filled.
    pending: Vec<f32>,
    /// Samples fed since construction: stream positions, the segmenter's timeline.
    fed: u64,
    /// Stream position of the last stream start: origin of the chunk grid.
    origin: u64,
    /// Chunks scored since the last stream start.
    chunks: usize,
    scores: VecDeque<ChunkScores>,
    /// End of the newest chunk dropped from `scores` (0: none dropped).
    evicted_end: u64,
    /// [`end_stream`](WakeDetector::end_stream) was called: the next feed starts a stream.
    stopped: bool,
}

impl OwwWake {
    /// Starts a stream (see [`WakeDetector::start_stream`]).
    pub fn new(
        features: Box<dyn OwwFeatures>,
        wake: Vec<Box<dyn WakeClassifier>>,
        stop: Box<dyn WakeClassifier>,
        command: Box<dyn Transcriber>,
        words: WakeWords,
    ) -> Self {
        let mut detector = Self {
            features,
            wake,
            stop,
            command,
            matcher: Matcher::new(&words),
            speaking: false,
            window: VecDeque::with_capacity(OWW_WINDOW),
            pending: Vec::with_capacity(OWW_CHUNK),
            fed: 0,
            origin: 0,
            chunks: 0,
            scores: VecDeque::with_capacity(SCORE_HISTORY),
            evicted_end: 0,
            stopped: false,
        };
        detector.start_stream();
        detector
    }

    /// Scores of the chunks of `seg` under the shared chunk ↔ segment rule: with `a` the stream
    /// position of the segment's start (pre-roll included) and `b` the end of its speech, the
    /// chunks ending at `e` with `a < e ≤ b + WAKE_TAIL_MS`. Until segments carry their speech
    /// bounds, `b` is the end of the segment.
    ///
    /// The segment's stream position comes from `seg.start_ms` (the segmenter's timeline, the
    /// same samples as [`feed`](WakeDetector::feed)); a segment ending after the fed samples is
    /// an error (wiring bug: frames fed after the segmenter, or not at all), and so is a
    /// segment starting before the kept scores (20 s; longer than any default segment).
    pub fn peaks(&self, seg: &Segment) -> Result<SegmentPeaks, VoiceError> {
        let a = seg.start_ms * u64::from(SAMPLE_RATE) / 1000;
        let b = a + seg.pcm.len() as u64;
        if b > self.fed {
            return Err(VoiceError::Audio(format!(
                "segment jusqu'à l'échantillon {b} du flux, {} reçus par le mot d'éveil",
                self.fed
            )));
        }
        if self.evicted_end > a {
            return Err(VoiceError::Audio(format!(
                "segment depuis l'échantillon {a} du flux : scores déjà oubliés jusqu'à {}",
                self.evicted_end
            )));
        }
        let mut peaks = SegmentPeaks {
            wake: 0.0,
            peak_end: 0,
            stop: 0.0,
            chunks: 0,
        };
        for c in self
            .scores
            .iter()
            .filter(|c| a < c.end && c.end <= b + WAKE_TAIL_SAMPLES)
        {
            if peaks.chunks == 0 || c.wake > peaks.wake {
                peaks.wake = c.wake;
                peaks.peak_end = (c.end - a) as usize;
            }
            peaks.stop = peaks.stop.max(c.stop);
            peaks.chunks += 1;
        }
        Ok(peaks)
    }

    /// Scores the full pending chunk. The chunk grid advances even if a model fails.
    fn score_pending(&mut self) -> Result<(), VoiceError> {
        let k = self.chunks;
        self.chunks += 1;
        let embedding = self.features.push(&self.pending);
        self.pending.clear();
        // On error the window keeps its 16 embeddings (that chunk just has no score).
        let embedding = embedding?;
        self.window.pop_front();
        self.window.push_back(embedding);
        let (mut wake, mut stop) = (0.0f32, 0.0f32);
        if k >= OWW_WARMUP_CHUNKS {
            let window = self.window.make_contiguous();
            stop = self.stop.score(window)?;
            for classifier in &mut self.wake {
                wake = wake.max(classifier.score(window)?);
            }
        }
        if self.scores.len() == SCORE_HISTORY {
            if let Some(old) = self.scores.pop_front() {
                self.evicted_end = old.end;
            }
        }
        self.scores.push_back(ChunkScores {
            end: self.origin + (OWW_CHUNK * (k + 1)) as u64,
            wake,
            stop,
        });
        Ok(())
    }
}

impl WakeDetector for OwwWake {
    fn check(&mut self, seg: &Segment) -> Result<WakeMatch, VoiceError> {
        let peaks = self.peaks(seg)?;
        if peaks.stop >= OWW_THRESHOLD {
            return Ok(WakeMatch::Stop);
        }
        if self.speaking || peaks.wake < OWW_THRESHOLD {
            return Ok(WakeMatch::None);
        }
        let full = self
            .command
            .transcribe(&seg.pcm, Lang::Fr, Some(WAKE_PROMPT))?;
        // The classifier is authoritative: without the wake word at the head of the
        // transcription, it is kept whole (echoed prompt removed).
        let command = self
            .matcher
            .confirmed_command(&full)
            .unwrap_or_else(|| capped(self.matcher.strip_echo(&full).trim()));
        Ok(WakeMatch::Wake { command })
    }

    /// Speaking mode only changes the decision: every classifier still scores every chunk,
    /// so the scores of a segment do not depend on when the mode changed.
    fn set_speaking(&mut self, speaking: bool) {
        self.speaking = speaking;
    }

    fn unload_if_idle(&mut self, idle: Duration) {
        self.command.unload_if_idle(idle);
    }

    /// Every sample is taken even if a model fails (the first error is returned): stream
    /// positions stay those of the segmenter.
    /// After [`end_stream`](WakeDetector::end_stream), the first feed starts a new stream
    /// ([`start_stream`](WakeDetector::start_stream)) at the current position.
    fn feed(&mut self, pcm: &[f32]) -> Result<(), VoiceError> {
        if self.stopped && !pcm.is_empty() {
            self.start_stream();
        }
        let mut result = Ok(());
        let mut rest = pcm;
        while !rest.is_empty() {
            let take = (OWW_CHUNK - self.pending.len()).min(rest.len());
            self.pending.extend_from_slice(&rest[..take]);
            self.fed += take as u64;
            rest = &rest[take..];
            if self.pending.len() == OWW_CHUNK {
                let scored = self.score_pending();
                if result.is_ok() {
                    result = scored;
                }
            }
        }
        result
    }

    fn start_stream(&mut self) {
        self.features.reset();
        self.window.clear();
        self.window.extend(self.features.primed_window());
        self.pending.clear();
        self.origin = self.fed;
        self.chunks = 0;
        self.stopped = false;
    }

    fn end_stream(&mut self) -> Result<(), VoiceError> {
        self.stopped = true;
        if self.pending.is_empty() {
            return Ok(());
        }
        self.pending.resize(OWW_CHUNK, 0.0);
        self.score_pending()
    }
}
