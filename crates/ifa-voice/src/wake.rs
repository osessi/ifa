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

/// Short answers to Ifa's own question that may be taken without the voiceprint (under 1 s of
/// voice it cannot vouch for anyone). The brain uses them only for the pending reminder's own
/// actions.
pub const CLOSED_ANSWERS: [&str; 8] = [
    "oui",
    "non",
    "c'est fait",
    "fait",
    "plus tard",
    "dans dix minutes",
    "dans 10 minutes",
    "stop",
];

/// The closed-set answer `text` is (a wake word in front is dropped; case, accents and
/// punctuation ignored), if any. "Fa, stop" is an interruption, not an answer.
pub fn closed_answer(text: &str) -> Option<&'static str> {
    let text = match match_prefix(text, false) {
        WakeMatch::Wake { command } => command,
        WakeMatch::Stop => return None,
        WakeMatch::None => text.to_string(),
    };
    let said = words(&text);
    CLOSED_ANSWERS.into_iter().find(|a| words(a) == said)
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

// --- openWakeWord (étape 2b) -----------------------------------------------------------------

/// Morceau d'audio d'openWakeWord : 1280 échantillons (80 ms), un embedding chacun.
pub const OWW_CHUNK: usize = 1280;
/// Dimension d'un embedding openWakeWord.
pub const OWW_EMBEDDING_DIM: usize = 96;
/// Embeddings consécutifs vus par un classifieur (1,28 s).
pub const OWW_WINDOW: usize = 16;
/// Score de classifieur à partir duquel un mot est détecté.
pub const OWW_THRESHOLD: f32 = 0.5;

pub type OwwEmbedding = [f32; OWW_EMBEDDING_DIM];

/// Trames mel en entrée de l'embedding.
const MEL_WINDOW: usize = 76;
const MEL_BANDS: usize = 32;
/// Audio passé au mel à chaque morceau : le morceau et 3 pas de 10 ms de contexte.
const MEL_INPUT: usize = OWW_CHUNK + 3 * 160;

/// Flux d'embeddings openWakeWord ; permet d'injecter un faux modèle dans les tests.
pub trait OwwFeatures: Send {
    /// Oublie l'audio précédent (nouveau segment).
    fn reset(&mut self);
    /// Embedding du morceau de [`OWW_CHUNK`] échantillons (16 kHz, −1..1) dans son contexte.
    fn push(&mut self, chunk: &[f32]) -> Result<OwwEmbedding, VoiceError>;
}

/// Classifieur d'un mot sur une fenêtre de [`OWW_WINDOW`] embeddings : score 0..1.
pub trait WakeClassifier: Send {
    fn score(&mut self, window: &[OwwEmbedding]) -> Result<f32, VoiceError>;
}

/// Mel + embedding openWakeWord (Apache-2.0), en flux comme la bibliothèque Python : mel sur
/// le morceau et son contexte (échelle int16, sortie `x / 10 + 2`), embedding sur les 76
/// dernières trames mel (amorcées à 1).
pub struct OwwEmbedder {
    mel: Session,
    mel_input: String,
    embedding: Session,
    embedding_input: String,
    raw: Vec<f32>,
    mels: VecDeque<[f32; MEL_BANDS]>,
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

impl OwwEmbedder {
    /// `init_onnx` doit avoir réussi avant.
    pub fn new(paths: &ModelPaths) -> Result<Self, VoiceError> {
        let mel = session(&paths.mel())?;
        let embedding = session(&paths.oww_embedding())?;
        let mut embedder = Self {
            mel_input: first_input(&mel, "mel")?,
            embedding_input: first_input(&embedding, "embedding")?,
            mel,
            embedding,
            raw: Vec::new(),
            mels: VecDeque::new(),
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
        let input = Tensor::from_array(([1usize, MEL_INPUT], self.raw.clone())).map_err(onnx)?;
        let outputs = self
            .mel
            .run(ort::inputs![self.mel_input.as_str() => input])
            .map_err(onnx)?;
        let mel = outputs[0].try_extract_tensor::<f32>().map_err(onnx)?.1;
        for frame in mel.as_chunks::<MEL_BANDS>().0 {
            let mut row = [0.0; MEL_BANDS];
            for (dst, v) in row.iter_mut().zip(frame) {
                *dst = v / 10.0 + 2.0;
            }
            self.mels.push_back(row);
        }
        drop(outputs);
        while self.mels.len() > MEL_WINDOW {
            self.mels.pop_front();
        }
        let window: Vec<f32> = self.mels.iter().flatten().copied().collect();
        let input =
            Tensor::from_array(([1usize, MEL_WINDOW, MEL_BANDS, 1], window)).map_err(onnx)?;
        let outputs = self
            .embedding
            .run(ort::inputs![self.embedding_input.as_str() => input])
            .map_err(onnx)?;
        let emb = outputs[0].try_extract_tensor::<f32>().map_err(onnx)?.1;
        emb.try_into().map_err(|_| {
            VoiceError::Onnx(format!(
                "embedding openWakeWord de {} valeurs, {OWW_EMBEDDING_DIM} attendues",
                emb.len()
            ))
        })
    }
}

/// Classifieur ONNX d'openWakeWord : `[1, 16, 96]` → `[1, 1]`.
pub struct OnnxClassifier {
    session: Session,
    input: String,
}

impl OnnxClassifier {
    /// `init_onnx` doit avoir réussi avant.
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

/// Détecteur de l'étape 2b (squelette) : un classifieur par mot d'éveil et un pour
/// l'interruption, sur les fenêtres glissantes d'embeddings du segment. Un segment plus court
/// qu'une fenêtre est complété de silence en tête. L'interruption l'emporte sur l'éveil ; si
/// l'éveil est détecté, la commande est transcrite sur le segment entier (amorce d'éveil) ;
/// sans mot d'éveil en tête de cette transcription, elle est gardée entière.
pub struct OwwWake {
    features: Box<dyn OwwFeatures>,
    wake: Vec<Box<dyn WakeClassifier>>,
    stop: Box<dyn WakeClassifier>,
    command: Box<dyn Transcriber>,
    matcher: Matcher,
    speaking: bool,
}

impl OwwWake {
    pub fn new(
        features: Box<dyn OwwFeatures>,
        wake: Vec<Box<dyn WakeClassifier>>,
        stop: Box<dyn WakeClassifier>,
        command: Box<dyn Transcriber>,
        words: WakeWords,
    ) -> Self {
        Self {
            features,
            wake,
            stop,
            command,
            matcher: Matcher::new(&words),
            speaking: false,
        }
    }
}

impl WakeDetector for OwwWake {
    fn check(&mut self, seg: &Segment) -> Result<WakeMatch, VoiceError> {
        self.features.reset();
        let lead = (OWW_WINDOW * OWW_CHUNK).saturating_sub(seg.pcm.len());
        let pcm: Vec<f32> = std::iter::repeat_n(0.0, lead)
            .chain(seg.pcm.iter().copied())
            .collect();
        let mut window = VecDeque::with_capacity(OWW_WINDOW);
        let (mut wake_max, mut stop_max) = (0.0f32, 0.0f32);
        for chunk in pcm.as_chunks::<OWW_CHUNK>().0 {
            if window.len() == OWW_WINDOW {
                window.pop_front();
            }
            window.push_back(self.features.push(chunk)?);
            if window.len() < OWW_WINDOW {
                continue;
            }
            let embeddings = window.make_contiguous();
            stop_max = stop_max.max(self.stop.score(embeddings)?);
            if !self.speaking {
                for classifier in &mut self.wake {
                    wake_max = wake_max.max(classifier.score(embeddings)?);
                }
            }
        }
        if stop_max >= OWW_THRESHOLD {
            return Ok(WakeMatch::Stop);
        }
        if wake_max < OWW_THRESHOLD {
            return Ok(WakeMatch::None);
        }
        let full = self
            .command
            .transcribe(&seg.pcm, Lang::Fr, Some(WAKE_PROMPT))?;
        // Le classifieur fait foi : sans mot d'éveil en tête de la transcription, elle est
        // gardée entière (amorce recopiée retirée).
        let command = self
            .matcher
            .confirmed_command(&full)
            .unwrap_or_else(|| capped(self.matcher.strip_echo(&full).trim()));
        Ok(WakeMatch::Wake { command })
    }

    fn set_speaking(&mut self, speaking: bool) {
        self.speaking = speaking;
    }

    fn unload_if_idle(&mut self, idle: Duration) {
        self.command.unload_if_idle(idle);
    }
}

#[cfg(test)]
mod closed_answer_tests {
    use super::*;

    #[test]
    fn closed_answers_are_normalized() {
        assert_eq!(closed_answer("Oui."), Some("oui"));
        assert_eq!(closed_answer(" C’est fait ! "), Some("c'est fait"));
        assert_eq!(closed_answer("Ifa, non"), Some("non"));
        assert_eq!(closed_answer("Dans 10 minutes."), Some("dans 10 minutes"));
        assert_eq!(closed_answer("dans dix minutes"), Some("dans dix minutes"));
        assert_eq!(closed_answer("Plus tard"), Some("plus tard"));
        assert_eq!(closed_answer("stop"), Some("stop"));
        for other in [
            "Fa, stop",
            "oui ouvre le terminal",
            "ouvre",
            "",
            "non merci",
        ] {
            assert_eq!(closed_answer(other), None, "{other}");
        }
    }
}
