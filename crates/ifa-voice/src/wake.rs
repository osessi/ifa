//! Mot d'éveil (« Ifa », « Hé Fa ») et interruption (« Fa, stop »).
//!
//! [`TranscriptWake`] est le détecteur provisoire de l'étape 2a : il transcrit le début de
//! chaque segment et cherche le mot d'éveil en tête de phrase. [`OwwWake`] est le squelette du
//! détecteur de l'étape 2b (architecture openWakeWord : mel → embedding → classifieur ONNX),
//! qui le remplacera une fois les modèles « Ifa », « Hé Fa » et « Fa, stop » entraînés.
//!
//! Pendant la parole d'Ifa (mode parole, [`WakeDetector::set_speaking`]), seule
//! l'interruption est recherchée : le moteur n'évalue rien d'autre.

use crate::onnx::session_from_bytes;
use crate::wake_verifier::WakeVerifier;
use crate::{
    verify_pinned, verify_sha256, Lang, ModelPaths, Segment, Stt, Transcriber, VoiceError,
    WakeModel, WhisperSize, SAMPLE_RATE,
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
    (
        "ifa",
        &[
            "i fa", "y fa", "yfa", "if a", "ifah", "hifa", "iffa", "he ifa", "hey ifa",
        ],
    ),
    ("he fa", &["hey fa", "eh fa", "et fa"]),
];

/// Variants taken only when whisper marks a pause right after them (« Il fa, quelle heure
/// est-il ? ») and at least [`PAUSED_MIN_WORDS`] words follow: alone, run on (« il fa beau »)
/// or before a word or two (« Il fa, euh. »), they are « il fait » misheard. Never a wake word
/// in front of a short answer taken without the voiceprint ([`closed_answer`]).
const PAUSED_VARIANTS: &[(&str, &[&str])] = &[("ifa", &["il fa"])];
const PAUSED_MIN_WORDS: usize = 3;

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
    /// Owner's « Ifa » verifier from enrollment (`None`: the base model alone). Only the
    /// step 2b detector uses it; set before feeding.
    fn set_verifier(&mut self, _verifier: Option<WakeVerifier>) {}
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
    /// Does [`check`](Self::check) run before the voiceprint? `true` for a detector that only
    /// recognises the wake word alone (no command): the engine then checks it first and
    /// verifies the voice on « wake word + command » in the follow-up window.
    fn before_speaker(&self) -> bool {
        false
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
    /// [`PAUSED_VARIANTS`] of the configured words.
    paused: Vec<Vec<String>>,
    stop: Vec<Vec<String>>,
    prompt: Vec<String>,
}

impl Matcher {
    fn new(words_cfg: &WakeWords) -> Self {
        let mut wake = Vec::new();
        let mut paused = Vec::new();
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
            for (form, variants) in PAUSED_VARIANTS {
                if *form == joined {
                    paused.extend(variants.iter().map(|v| words(v)));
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
            paused,
            stop,
            prompt: words(WAKE_PROMPT),
        }
    }

    /// Command after a wake word starting at `tokens[0]` of `text`, if one does; `paused`: also
    /// the [`PAUSED_VARIANTS`].
    fn wake_at(&self, text: &str, tokens: &[Token], paused: bool) -> Option<String> {
        if let Some(f) = self.wake.iter().find(|f| starts_with(tokens, f)) {
            return Some(capped(rest_after(text, &tokens[f.len() - 1])));
        }
        if !paused {
            return None;
        }
        self.paused.iter().find_map(|f| {
            if !starts_with(tokens, f) || tokens.len() < f.len() + PAUSED_MIN_WORDS {
                return None;
            }
            let end = tokens[f.len() - 1].end;
            let paused = text[end..].starts_with([',', '.', '!', '?', ';', ':', '…']);
            paused.then(|| capped(rest_after(text, &tokens[f.len() - 1])))
        })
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
        self.match_prefix_with(text, speaking, true)
    }

    fn match_prefix_with(&self, text: &str, speaking: bool, paused: bool) -> WakeMatch {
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
        self.wake_at(text, &tokens, paused)
            .map_or(WakeMatch::None, |command| WakeMatch::Wake { command })
    }

    /// Le vocabulaire de l'interruption apparaît-il n'importe où dans `text` ?
    fn contains_stop(&self, text: &str) -> bool {
        let tokens = tokenize(text);
        (0..tokens.len()).any(|i| {
            tokens[i].word == BARE_STOP || self.stop.iter().any(|f| starts_with(&tokens[i..], f))
        })
    }

    /// Text after the first wake word anywhere in `text` (echoed prompt removed); `None`
    /// without a wake word.
    fn after_wake_word(&self, text: &str) -> Option<String> {
        let text = self.strip_echo(text);
        let tokens = tokenize(text);
        (0..tokens.len()).find_map(|i| {
            self.wake
                .iter()
                .find(|f| starts_with(&tokens[i..], f))
                .map(|f| capped(rest_after(text, &tokens[i + f.len() - 1])))
        })
    }

    /// Why `text` gave no wake word, without a word of it (logged): empty, the prompt echoed,
    /// the wake word later in the sentence, or none at all; word counts only.
    fn miss_reason(&self, text: &str) -> String {
        let all = tokenize(text).len();
        // Tokens and the text they index must be the same string (byte offsets).
        let text = self.strip_echo(text);
        let rest = tokenize(text);
        if all == 0 {
            return "empty transcript".into();
        }
        if rest.is_empty() {
            return format!("only the prompt echoed ({all} words)");
        }
        match (1..rest.len()).find(|&i| self.wake_at(text, &rest[i..], true).is_some()) {
            Some(i) => format!("wake word after {i} other words ({} words)", rest.len()),
            None => format!("no wake word in {} words", rest.len()),
        }
    }

    /// Commande d'une transcription complète si elle commence bien par le mot d'éveil.
    fn confirmed_command(&self, transcript: &str) -> Option<String> {
        match self.match_prefix(transcript, false) {
            WakeMatch::Wake { command } => Some(command),
            _ => None,
        }
    }
}

#[cfg(test)]
mod miss_reason_tests {
    use super::{Matcher, WakeWords};

    #[test]
    fn miss_reasons_hold_counts_never_words() {
        let m = Matcher::new(&WakeWords::default());
        assert_eq!(m.miss_reason("  ... "), "empty transcript");
        assert_eq!(
            m.miss_reason("Ifa. Hé Fa."),
            "only the prompt echoed (3 words)"
        );
        assert_eq!(
            m.miss_reason("Dis Ifa, ouvre"),
            "wake word after 1 other words (3 words)"
        );
        assert_eq!(m.miss_reason("Il fait beau."), "no wake word in 3 words");
    }

    /// The echoed prompt is stripped before matching: offsets into the stripped text only.
    #[test]
    fn miss_reason_never_panics_on_stripped_or_multibyte_text() {
        let m = Matcher::new(&WakeWords::default());
        for text in [
            "Ifa. Hé Fa. Fa, stop. Dis Ifà, ouvre 🎵 les fenêtres",
            "Ifa. Hé Fa. Fa, stop. 🎵🎵 Il fa, écoute",
            "Ifa. Hé Fa. Fa, stop. Bonjour Ifà",
            "Œuf 🎵 Ifà, ça",
            "Ifa. Hé Fa. Fa, stop. 日本語 Ifa",
        ] {
            let _ = m.miss_reason(text);
        }
        assert_eq!(
            m.miss_reason("Ifa. Hé Fa. Fa, stop. Dis Ifà, ouvre 🎵"),
            "wake word after 1 other words (3 words)"
        );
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

/// Text after the first wake word (default wake words) anywhere in `text`, capped like a
/// command; `None` without a wake word. Nothing said before the wake word is ever kept.
pub fn after_wake_word(text: &str) -> Option<String> {
    Matcher::new(&WakeWords::default()).after_wake_word(text)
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
    // Taken without the voiceprint: the wake word only in its plain forms.
    let strict = Matcher::new(&WakeWords::default()).match_prefix_with(text, false, false);
    let text = match strict {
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
                let confirmed = self.matcher.confirmed_command(&full);
                if confirmed.is_none() {
                    let why = self.matcher.miss_reason(&full);
                    log::info!("wake: heard on the first pass, not on the whole segment: {why}");
                }
                Ok(confirmed.map_or(WakeMatch::None, |command| WakeMatch::Wake { command }))
            }
            WakeMatch::None if !self.speaking => {
                log::debug!("wake: {}", self.matcher.miss_reason(&text));
                Ok(WakeMatch::None)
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
/// 240 ms after the end of a segment's speech still count for it. Also the pause rule's tail
/// ([`pause_rule`]).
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
    /// Score from which the word is detected (each model has its own, chosen by its
    /// evaluation).
    fn threshold(&self) -> f32 {
        OWW_THRESHOLD
    }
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
    /// `init_onnx` must have succeeded first. Both files must match their SHA-256 pins in
    /// `scripts/models.json` ([`verify_pinned`]). Computes the primed window once.
    pub fn new(paths: &ModelPaths) -> Result<Self, VoiceError> {
        let mut mel = session_from_bytes(&verify_pinned(&paths.mel())?)?;
        let mut embedding = session_from_bytes(&verify_pinned(&paths.oww_embedding())?)?;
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

/// Input shape of an exported classifier.
const CLASSIFIER_INPUT: [i64; 3] = [1, OWW_WINDOW as i64, OWW_EMBEDDING_DIM as i64];

/// openWakeWord-architecture classifier exported by `tools/wakeword`: `[1, 16, 96]` →
/// `[1, 1]`, with its `ifa.*` ONNX metadata.
pub struct OnnxClassifier {
    session: Session,
    input: String,
    threshold: f32,
}

impl OnnxClassifier {
    /// Loads the model of `slot` from `path`, fail closed: refused
    /// ([`VoiceError::InvalidModel`]) unless its SHA-256 is `sha256`, its `ifa.model`
    /// metadata names `slot`, its `ifa.threshold` metadata is a decimal in ]0, 1[ and its input
    /// is `[1, 16, 96]`. Ifa only loads its own exported models. `init_onnx` must have
    /// succeeded first.
    pub fn new(path: &Path, slot: WakeModel, sha256: &str) -> Result<Self, VoiceError> {
        let session = session_from_bytes(&verify_sha256(path, sha256)?)?;
        let refuse = |why: String| VoiceError::InvalidModel(format!("{} : {why}", path.display()));
        let metadata = session.metadata().map_err(onnx)?;
        let model = metadata.custom("ifa.model");
        if model.as_deref() != Some(slot.id()) {
            return Err(refuse(format!(
                "ifa.model {model:?}, {:?} attendu",
                slot.id()
            )));
        }
        let raw = metadata.custom("ifa.threshold");
        let threshold = raw
            .as_deref()
            .and_then(|t| t.trim().parse::<f32>().ok())
            .filter(|t| t.is_finite() && *t > 0.0 && *t < 1.0)
            .ok_or_else(|| {
                refuse(format!(
                    "ifa.threshold {raw:?} : décimal dans ]0 ; 1[ exigé"
                ))
            })?;
        drop(metadata);
        let shape = session
            .inputs()
            .first()
            .and_then(|i| i.dtype().tensor_shape().map(|s| s.to_vec()));
        if shape.as_deref() != Some(&CLASSIFIER_INPUT[..]) {
            return Err(refuse(format!(
                "entrée {shape:?}, {CLASSIFIER_INPUT:?} attendue"
            )));
        }
        Ok(Self {
            input: first_input(&session, "classifieur")?,
            session,
            threshold,
        })
    }

    /// [`new`](Self::new) with the slot's file in `paths` and its SHA-256 pin from
    /// `scripts/models.json` (refused without a pin).
    pub fn pinned(paths: &ModelPaths, slot: WakeModel) -> Result<Self, VoiceError> {
        let path = paths.wake_model(slot);
        let Some(sha256) = crate::pinned_sha256(slot.file()) else {
            return Err(verify_pinned(&path).expect_err("no pin"));
        };
        Self::new(&path, slot, sha256)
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

    fn threshold(&self) -> f32 {
        self.threshold
    }
}

/// Speech before the end of the peak chunk that still counts as the wake word alone (« Ifa »
/// ≈ 0.5 s, a slow « Hé Fa » ≈ 0.8 s).
pub const WAKE_MAX_SPAN_MS: u32 = 1000;
const WAKE_MAX_SPAN_SAMPLES: i64 = WAKE_MAX_SPAN_MS as i64 * SAMPLE_RATE as i64 / 1000;

/// Pause rule (same as `evaluate.pause_rule` in `tools/wakeword`), positions in samples of
/// the segment: nothing spoken more than [`WAKE_TAIL_MS`] after the end of the peak chunk,
/// and at most [`WAKE_MAX_SPAN_MS`] from the start of speech to the end of the peak chunk.
/// « Ifa est un système de divination » or « Ifa, ouvre mes documents » said in one breath
/// does not wake.
pub fn pause_rule(peak_end: usize, speech_start: usize, speech_end: usize) -> bool {
    let (peak_end, start, end) = (peak_end as i64, speech_start as i64, speech_end as i64);
    end - peak_end <= WAKE_TAIL_SAMPLES as i64 && peak_end - start <= WAKE_MAX_SPAN_SAMPLES
}

/// Scores of one chunk of the stream, known at its end.
#[derive(Debug, Clone)]
struct ChunkScores {
    /// Stream position (samples) of the end of the chunk.
    end: u64,
    /// One score per wake-word classifier.
    wake: Vec<f32>,
    stop: f32,
    /// Verifier score of the chunk's window (0 without verifier).
    verified: f32,
}

/// Highest score of one classifier over a segment's chunks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Peak {
    /// 0 without counted chunks.
    pub score: f32,
    /// End of the chunk of that score (the first one on a tie), in samples of the segment
    /// (`e_k − a`, not aligned with the segment).
    pub end: usize,
    /// Verifier score of that chunk (0 without verifier).
    pub verified: f32,
}

/// Scores of a segment's chunks under the shared chunk ↔ segment rule.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentPeaks {
    /// One peak per wake-word classifier, in their order.
    pub wake: Vec<Peak>,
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
/// [`check`](WakeDetector::check): in speaking mode only the stop phrase counts (at its
/// classifier's threshold, no pause rule); outside it the stop model is ignored (a stop hit
/// never hides a wake word) and a wake word wakes only if one classifier's peak reaches
/// its threshold **and** passes the [`pause_rule`] in a non-truncated segment. The result is
/// then `Wake` with an empty command: the command comes in the follow-up window. It runs
/// before the voiceprint ([`WakeDetector::before_speaker`]). With the owner's verifier
/// ([`WakeDetector::set_verifier`]), the first wake classifier (« Ifa ») also needs the
/// verifier's score of its peak chunk to reach the verifier's threshold; the stop phrase never
/// uses it.
pub struct OwwWake {
    features: Box<dyn OwwFeatures>,
    wake: Vec<Box<dyn WakeClassifier>>,
    stop: Box<dyn WakeClassifier>,
    verifier: Option<WakeVerifier>,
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
    /// A chunk failed and no chunk has succeeded since: further failures are not reported.
    failing: bool,
}

impl OwwWake {
    /// Starts a stream (see [`WakeDetector::start_stream`]).
    pub fn new(
        features: Box<dyn OwwFeatures>,
        wake: Vec<Box<dyn WakeClassifier>>,
        stop: Box<dyn WakeClassifier>,
    ) -> Self {
        let mut detector = Self {
            features,
            wake,
            stop,
            verifier: None,
            speaking: false,
            window: VecDeque::with_capacity(OWW_WINDOW),
            pending: Vec::with_capacity(OWW_CHUNK),
            fed: 0,
            origin: 0,
            chunks: 0,
            scores: VecDeque::with_capacity(SCORE_HISTORY),
            evicted_end: 0,
            stopped: false,
            failing: false,
        };
        detector.start_stream();
        detector
    }

    /// Scores of the chunks of `seg` under the shared chunk ↔ segment rule: with `a` the
    /// segment's stream position (`seg.start_sample`, pre-roll included) and
    /// `b = a + seg.speech_end`, the chunks ending at `e` with `a < e ≤ b + WAKE_TAIL_MS`.
    ///
    /// A segment ending after the fed samples is an error (wiring bug: frames fed after the
    /// segmenter, or not at all), and so is a segment starting before the kept scores (20 s;
    /// longer than any default segment).
    pub fn peaks(&self, seg: &Segment) -> Result<SegmentPeaks, VoiceError> {
        let a = seg.start_sample;
        let end = a + seg.pcm.len() as u64;
        if end > self.fed {
            return Err(VoiceError::Audio(format!(
                "segment jusqu'à l'échantillon {end} du flux, {} reçus par le mot d'éveil",
                self.fed
            )));
        }
        if self.evicted_end > a {
            return Err(VoiceError::Audio(format!(
                "segment depuis l'échantillon {a} du flux : scores déjà oubliés jusqu'à {}",
                self.evicted_end
            )));
        }
        let b = a + seg.speech_end.min(seg.pcm.len()) as u64;
        let mut peaks = SegmentPeaks {
            wake: vec![
                Peak {
                    score: 0.0,
                    end: 0,
                    verified: 0.0,
                };
                self.wake.len()
            ],
            stop: 0.0,
            chunks: 0,
        };
        for c in self
            .scores
            .iter()
            .filter(|c| a < c.end && c.end <= b + WAKE_TAIL_SAMPLES)
        {
            for (peak, &score) in peaks.wake.iter_mut().zip(&c.wake) {
                if peaks.chunks == 0 || score > peak.score {
                    *peak = Peak {
                        score,
                        end: (c.end - a) as usize,
                        verified: c.verified,
                    };
                }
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
        let mut wake = match self.scores.len() == SCORE_HISTORY {
            true => self.scores.pop_front().map(|old| {
                self.evicted_end = old.end;
                old.wake
            }),
            false => None,
        }
        .unwrap_or_default();
        wake.clear();
        let (mut stop, mut verified) = (0.0, 0.0);
        if k >= OWW_WARMUP_CHUNKS {
            let window = self.window.make_contiguous();
            stop = self.stop.score(window)?;
            for classifier in &mut self.wake {
                wake.push(classifier.score(window)?);
            }
            verified = self.verifier.as_ref().map_or(0.0, |v| v.score(window));
        } else {
            wake.resize(self.wake.len(), 0.0);
        }
        self.scores.push_back(ChunkScores {
            end: self.origin + (OWW_CHUNK * (k + 1)) as u64,
            wake,
            stop,
            verified,
        });
        Ok(())
    }
}

impl WakeDetector for OwwWake {
    fn check(&mut self, seg: &Segment) -> Result<WakeMatch, VoiceError> {
        let peaks = self.peaks(seg)?;
        if self.speaking {
            return Ok(match peaks.stop >= self.stop.threshold() {
                true => WakeMatch::Stop,
                false => WakeMatch::None,
            });
        }
        if seg.truncated {
            return Ok(WakeMatch::None);
        }
        let verifier = self.verifier.as_ref();
        let woke = peaks
            .wake
            .iter()
            .zip(&self.wake)
            .enumerate()
            .any(|(i, (peak, classifier))| {
                peak.score >= classifier.threshold()
                    && pause_rule(peak.end, seg.speech_start, seg.speech_end)
                    && (i > 0 || verifier.is_none_or(|v| peak.verified >= v.threshold))
            });
        Ok(if woke {
            WakeMatch::Wake {
                command: String::new(),
            }
        } else {
            WakeMatch::None
        })
    }

    /// Speaking mode only changes the decision: every classifier still scores every chunk,
    /// so the scores of a segment do not depend on when the mode changed.
    fn set_speaking(&mut self, speaking: bool) {
        self.speaking = speaking;
    }

    fn set_verifier(&mut self, verifier: Option<WakeVerifier>) {
        self.verifier = verifier;
    }

    /// Every sample is taken even if a model fails, so stream positions stay those of the
    /// segmenter. Only the first failure of a run of failures is returned (the next one is
    /// reported again after a chunk succeeds). After [`end_stream`](WakeDetector::end_stream),
    /// the first feed starts a new stream ([`start_stream`](WakeDetector::start_stream)) at
    /// the current position.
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
                match self.score_pending() {
                    Ok(()) => self.failing = false,
                    Err(e) => {
                        if !self.failing && result.is_ok() {
                            result = Err(e);
                        }
                        self.failing = true;
                    }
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

    fn before_speaker(&self) -> bool {
        true
    }
}

/// Wake detector of the engine: [`OwwWake`] when the step 2b models of the wake words in use
/// (« Ifa », « Hé Fa » unless the alias is off, « Fa, stop ») and the feature models are
/// shipped (file present and pinned in `scripts/models.json`) and load; otherwise `fallback`
/// (`TranscriptWake`). Models not shipped yet (missing or unpinned) are the normal case
/// before step 2b's models exist: no error. A shipped model that fails its checks or does not
/// load is refused (fail closed): `fallback` and the error, for the app to show. Custom wake
/// words keep `fallback` (the models only know « Ifa » and « Hé Fa »). `init_onnx` must have
/// succeeded first.
pub fn wake_detector(
    paths: &ModelPaths,
    words: &WakeWords,
    fallback: Box<dyn WakeDetector>,
) -> (Box<dyn WakeDetector>, Option<VoiceError>) {
    wake_detector_with(paths, words, fallback, &|file| {
        crate::pinned_sha256(file).map(str::to_string)
    })
}

fn wake_detector_with(
    paths: &ModelPaths,
    words_cfg: &WakeWords,
    fallback: Box<dyn WakeDetector>,
    pin: &dyn Fn(&str) -> Option<String>,
) -> (Box<dyn WakeDetector>, Option<VoiceError>) {
    let alias = words("hé fa");
    if words(&words_cfg.primary) != words("ifa")
        || words_cfg.aliases.iter().any(|a| words(a) != alias)
    {
        return (fallback, None);
    }
    let mut slots = vec![WakeModel::Ifa];
    if !words_cfg.aliases.is_empty() {
        slots.push(WakeModel::HeFa);
    }
    let pins: Option<Vec<String>> = slots
        .iter()
        .chain([&WakeModel::FaStop])
        .map(|m| pin(m.file()).filter(|_| paths.wake_model(*m).is_file()))
        .collect();
    let Some(mut pins) = pins else {
        return (fallback, None);
    };
    let stop_pin = pins.pop().expect("stop pin");
    let load = || -> Result<OwwWake, VoiceError> {
        let wake = slots
            .iter()
            .zip(&pins)
            .map(|(m, sha)| {
                OnnxClassifier::new(&paths.wake_model(*m), *m, sha)
                    .map(|c| Box::new(c) as Box<dyn WakeClassifier>)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let stop = OnnxClassifier::new(
            &paths.wake_model(WakeModel::FaStop),
            WakeModel::FaStop,
            &stop_pin,
        )?;
        Ok(OwwWake::new(
            Box::new(OwwEmbedder::new(paths)?),
            wake,
            Box::new(stop),
        ))
    };
    match load() {
        Ok(oww) => (Box::new(oww), None),
        // Feature models not fetched: not shipped either.
        Err(VoiceError::ModelMissing(_)) => (fallback, None),
        Err(e) => (fallback, Some(e)),
    }
}

/// Feature models and « Ifa » classifier.
pub type EnrollWakeModels = (Box<dyn OwwFeatures>, Box<dyn WakeClassifier>);

/// Feature models and « Ifa » classifier for the enrollment's « Ifa » takes (learning the
/// owner's [`WakeVerifier`]): `None` when they are not shipped (file missing or unpinned,
/// feature models not fetched): the takes are then skipped. A shipped model that fails its
/// checks or does not load is an error. `init_onnx` must have succeeded first.
pub fn enroll_wake_models(paths: &ModelPaths) -> Result<Option<EnrollWakeModels>, VoiceError> {
    enroll_wake_models_with(paths, &|file| {
        crate::pinned_sha256(file).map(str::to_string)
    })
}

fn enroll_wake_models_with(
    paths: &ModelPaths,
    pin: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<EnrollWakeModels>, VoiceError> {
    let slot = WakeModel::Ifa;
    let path = paths.wake_model(slot);
    let Some(sha256) = pin(slot.file()).filter(|_| path.is_file()) else {
        return Ok(None);
    };
    let ifa = OnnxClassifier::new(&path, slot, &sha256)?;
    match OwwEmbedder::new(paths) {
        Ok(features) => Ok(Some((Box::new(features), Box::new(ifa)))),
        Err(VoiceError::ModelMissing(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::{enroll_wake_models_with, wake_detector_with, WakeDetector, WakeMatch, WakeWords};
    use crate::{sha256_file, ModelPaths, Segment, VoiceError, WakeModel};
    use std::path::{Path, PathBuf};

    /// Stands for the `TranscriptWake` fallback.
    struct Fallback;

    impl WakeDetector for Fallback {
        fn check(&mut self, _seg: &Segment) -> Result<WakeMatch, VoiceError> {
            Ok(WakeMatch::None)
        }
        fn set_speaking(&mut self, _speaking: bool) {}
    }

    fn dir(name: &str, files: &[WakeModel]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ifa-wake-unit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (i, m) in files.iter().enumerate() {
            // 10 bytes that are no ONNX model.
            std::fs::write(dir.join(m.file()), [i as u8, 7, 1, 9, 3, 3, 2, 8, 4, 6]).unwrap();
        }
        dir
    }

    fn remove(dirs: &[PathBuf]) {
        for dir in dirs {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Pins every file of `dir` to its own SHA-256 (a model "shipped" but unreadable).
    fn own_pins(dir: &Path) -> impl Fn(&str) -> Option<String> + '_ {
        move |file| sha256_file(&dir.join(file)).ok()
    }

    fn detect(
        dir: &Path,
        words: &WakeWords,
        pin: &dyn Fn(&str) -> Option<String>,
    ) -> (Box<dyn WakeDetector>, Option<VoiceError>) {
        let paths = ModelPaths {
            dir: dir.to_path_buf(),
        };
        wake_detector_with(&paths, words, Box::new(Fallback), pin)
    }

    #[test]
    fn missing_or_unpinned_wake_models_fall_back_silently() {
        use WakeModel::*;
        let empty = dir("empty", &[]);
        let (detector, error) = detect(&empty, &WakeWords::default(), &own_pins(&empty));
        assert!(!detector.before_speaker() && error.is_none(), "{error:?}");
        // Files present but not pinned in scripts/models.json (not shipped yet).
        let unpinned = dir("unpinned", &[Ifa, HeFa, FaStop]);
        let (detector, error) = detect(&unpinned, &WakeWords::default(), &|_| None);
        assert!(!detector.before_speaker() && error.is_none(), "{error:?}");
        remove(&[empty, unpinned]);
    }

    #[test]
    fn bad_wake_model_falls_back() {
        use WakeModel::*;
        let bad = dir("bad", &[Ifa, HeFa, FaStop]);
        // Pinned to its own bytes: integrity passes, loading fails.
        let (detector, error) = detect(&bad, &WakeWords::default(), &own_pins(&bad));
        assert!(!detector.before_speaker());
        assert!(matches!(error, Some(VoiceError::Onnx(_))), "{error:?}");
        // Another file than the pinned one: refused.
        let (detector, error) = detect(&bad, &WakeWords::default(), &|_| Some("0".repeat(64)));
        assert!(!detector.before_speaker());
        assert!(
            matches!(error, Some(VoiceError::InvalidModel(_))),
            "{error:?}"
        );
        remove(&[bad]);
    }

    #[test]
    fn enroll_wake_models_only_when_shipped() {
        use WakeModel::*;
        let paths = |d: &Path| ModelPaths {
            dir: d.to_path_buf(),
        };
        let empty = dir("enroll-empty", &[]);
        assert!(matches!(
            enroll_wake_models_with(&paths(&empty), &own_pins(&empty)),
            Ok(None)
        ));
        let bad = dir("enroll-bad", &[Ifa]);
        assert!(matches!(
            enroll_wake_models_with(&paths(&bad), &|_| None),
            Ok(None)
        ));
        assert!(matches!(
            enroll_wake_models_with(&paths(&bad), &|_| Some("0".repeat(64))),
            Err(VoiceError::InvalidModel(_))
        ));
        remove(&[empty, bad]);
    }

    #[test]
    fn alias_disabled_skips_he_fa() {
        use WakeModel::*;
        let no_alias = dir("no-alias", &[Ifa, FaStop]);
        // With the alias, « Hé Fa » is required: missing → silent fallback.
        let (_, error) = detect(&no_alias, &WakeWords::default(), &own_pins(&no_alias));
        assert!(error.is_none(), "{error:?}");
        // Without it, the two other models are loaded (and fail here: not ONNX).
        let words = WakeWords {
            aliases: Vec::new(),
            ..WakeWords::default()
        };
        let (_, error) = detect(&no_alias, &words, &own_pins(&no_alias));
        assert!(error.is_some(), "he_fa not required");
        remove(&[no_alias]);
    }

    #[test]
    fn custom_wake_word_keeps_the_transcript_detector() {
        use WakeModel::*;
        let models = dir("custom", &[Ifa, HeFa, FaStop]);
        let words = WakeWords {
            primary: "jarvis".into(),
            aliases: Vec::new(),
        };
        let (detector, error) = detect(&models, &words, &own_pins(&models));
        assert!(!detector.before_speaker() && error.is_none(), "{error:?}");
        remove(&[models]);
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
            // Not a plain wake word: no short answer without the voiceprint.
            "Il fa, dans dix minutes",
            "Euh, Ifa, oui",
        ] {
            assert_eq!(closed_answer(other), None, "{other}");
        }
    }
}
