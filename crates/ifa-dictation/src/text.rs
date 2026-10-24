//! What dictation does to the words before they are pasted: snippets, personal dictionary,
//! replacements, self-corrections, filler words and stutters. Pure and offline; the brain only
//! polishes the result afterwards.
//!
//! Ported from Coucou `windows/src-tauri/src/flow/text.rs` (snippets set aside behind marks,
//! whole-word replacements) and Handy `src-tauri/src/audio_toolkit/text.rs` (fuzzy dictionary,
//! filler words, stutters), both MIT: see `docs/third-party-origins.md`.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// A phrase written another way: « cloud code » → « Claude Code ».
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replacement {
    pub from: String,
    pub to: String,
}

/// Say the cue, get the whole text: « ma signature » → « Bonne journée,\nAwa ».
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub cue: String,
    pub body: String,
}

/// How the words are written in an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Style {
    /// Only the dictionary, replacements and snippets: code, terminals, AI chats.
    Verbatim,
    /// Without fillers, stutters and self-corrections, the tone kept.
    #[default]
    Natural,
    /// Same here; the brain then writes full sentences (mails).
    Polished,
}

/// An owner-defined style for one app, keyed by bundle id (macOS) or exe name (Windows).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppStyle {
    pub app: String,
    pub style: Style,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TextRules {
    /// Personal dictionary: names and terms spelled exactly so.
    pub words: Vec<String>,
    pub replacements: Vec<Replacement>,
    pub snippets: Vec<Snippet>,
    pub remove_fillers: bool,
    pub app_styles: Vec<AppStyle>,
    /// The style of apps that have none of their own.
    pub default_style: Style,
}

// Debug shows sizes only: the owner's words, names and snippet bodies never reach a log.
impl std::fmt::Debug for Replacement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Replacement")
            .field("from_chars", &self.from.chars().count())
            .field("to_chars", &self.to.chars().count())
            .finish()
    }
}

impl std::fmt::Debug for Snippet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snippet")
            .field("cue_chars", &self.cue.chars().count())
            .field("body_chars", &self.body.chars().count())
            .finish()
    }
}

impl std::fmt::Debug for TextRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextRules")
            .field("words", &self.words.len())
            .field("replacements", &self.replacements.len())
            .field("snippets", &self.snippets.len())
            .field("remove_fillers", &self.remove_fillers)
            .field("app_styles", &self.app_styles.len())
            .field("default_style", &self.default_style)
            .finish()
    }
}

impl Default for TextRules {
    fn default() -> Self {
        Self {
            words: Vec::new(),
            replacements: Vec::new(),
            snippets: Vec::new(),
            remove_fillers: true,
            app_styles: Vec::new(),
            default_style: Style::Natural,
        }
    }
}

impl TextRules {
    pub fn style_for(&self, app: Option<&str>) -> Style {
        app.and_then(|a| {
            self.app_styles
                .iter()
                .find(|s| s.app.eq_ignore_ascii_case(a))
        })
        .map_or(self.default_style, |s| s.style)
    }
}

/// Highest fuzzy score (normalised edit distance) a dictionary match may have.
pub const DICTIONARY_THRESHOLD: f64 = 0.25;

/// Snippets are set aside behind one private-use character each, so that nothing else touches
/// their body; input never keeps such characters.
const MARK_FIRST: u32 = 0xE000;
const MARK_LAST: u32 = 0xF8FF;

fn is_mark(c: char) -> bool {
    (MARK_FIRST..=MARK_LAST).contains(&(c as u32))
}

/// Everything done on this computer, in order: snippet cues set aside, dictionary, replacements,
/// then (unless verbatim) self-corrections, fillers, stutters and a first capital; snippet bodies last.
pub fn apply(text: &str, lang: &str, rules: &TextRules, style: Style) -> String {
    let clean: String = text.chars().filter(|c| !is_mark(*c)).collect();
    let (mut out, bodies) = set_snippets_aside(&clean, &rules.snippets);
    out = apply_dictionary(&out, &rules.words, DICTIONARY_THRESHOLD);
    for r in &rules.replacements {
        if !r.to.is_empty() {
            out = replacing(&r.from, &r.to, &out);
        }
    }
    if style != Style::Verbatim {
        out = apply_self_corrections(&out, lang);
        if rules.remove_fillers {
            out = remove_fillers(&out, lang);
        }
        out = capitalise_first(&tidy(&collapse_stutters(&out)));
    }
    for (mark, body) in bodies {
        out = out.replace(mark, body);
    }
    out
}

// ── Snippets and replacements (Coucou) ───────────────────────────────────────

fn set_snippets_aside<'a>(text: &str, snippets: &'a [Snippet]) -> (String, Vec<(char, &'a str)>) {
    let mut out = text.to_string();
    let mut bodies = Vec::new();
    let marks = (MARK_FIRST..=MARK_LAST).filter_map(char::from_u32);
    for (snippet, mark) in snippets.iter().filter(|s| !s.body.is_empty()).zip(marks) {
        let replaced = replace_runs(&snippet.cue, &mark.to_string(), &out, standalone);
        if replaced != out {
            bodies.push((mark, snippet.body.as_str()));
            out = replaced;
        }
    }
    (out, bodies)
}

/// A cue counts only as a phrase of its own (text edge or punctuation on both sides); a full stop
/// right after it goes with it, since the body brings its own punctuation.
fn standalone(chars: &[char], start: usize, end: usize) -> Option<usize> {
    let boundary = |c: Option<&char>| {
        c.is_none_or(|c| matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '\n') || is_mark(*c))
    };
    let before = chars[..start].iter().rev().find(|c| !c.is_whitespace());
    let after = chars[end..].iter().find(|c| !c.is_whitespace());
    if !boundary(before) || !boundary(after) {
        return None;
    }
    Some(if matches!(chars.get(end), Some('.' | '!' | '?')) {
        end + 1
    } else {
        end
    })
}

/// Every occurrence of `phrase`, ignoring case and what separates its words (« rendez vous »,
/// « Rendez-vous »), but only as whole words: « art » never matches in « partir ».
fn replacing(phrase: &str, replacement: &str, text: &str) -> String {
    replace_runs(phrase, replacement, text, |_, _, end| Some(end))
}

/// `accept` sees each match (char range) and returns where the replaced range ends, or `None` to skip it.
fn replace_runs(
    phrase: &str,
    replacement: &str,
    text: &str,
    accept: impl Fn(&[char], usize, usize) -> Option<usize>,
) -> String {
    let wanted: Vec<String> = runs(&phrase.chars().collect::<Vec<_>>())
        .into_iter()
        .map(|r| r.lower)
        .collect();
    if wanted.is_empty() {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let runs = runs(&chars);
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut i = 0;
    while i + wanted.len() <= runs.len() {
        let matched = wanted
            .iter()
            .enumerate()
            .all(|(k, w)| runs[i + k].lower == *w);
        let range = matched.then(|| (runs[i].start, runs[i + wanted.len() - 1].end));
        match range.and_then(|(start, end)| accept(&chars, start, end).map(|end| (start, end))) {
            Some((start, end)) => {
                out.extend(&chars[copied..start]);
                out.push_str(replacement);
                copied = end;
                i += wanted.len();
            }
            None => i += 1,
        }
    }
    out.extend(&chars[copied..]);
    out
}

/// A run of letters and digits in a text, by char index.
struct Run {
    start: usize,
    end: usize,
    lower: String,
}

fn runs(chars: &[char]) -> Vec<Run> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_alphanumeric() {
            let start = i;
            while i < chars.len() && chars[i].is_alphanumeric() {
                i += 1;
            }
            out.push(Run {
                start,
                end: i,
                lower: chars[start..i].iter().collect::<String>().to_lowercase(),
            });
        } else {
            i += 1;
        }
    }
    out
}

// ── Personal dictionary (Handy) ──────────────────────────────────────────────

/// Fixes the spelling of dictionary words heard slightly wrong (« podo » → « Kpodo »), also when
/// split in two or three words (« charge bee » → « ChargeBee »), keeping punctuation and case.
pub fn apply_dictionary(text: &str, words: &[String], threshold: f64) -> String {
    if words.is_empty() {
        return text.to_string();
    }
    let keys: Vec<(usize, String)> = words
        .iter()
        .enumerate()
        .flat_map(|(i, w)| {
            let primary = match_key(w);
            let and = w.contains('&').then(|| match_key(&w.replace('&', " and ")));
            std::iter::once(primary)
                .chain(and)
                .filter(|k| fuzzy_key(k))
                .map(move |k| (i, k))
        })
        .collect();
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let token_keys: Vec<String> = tokens.iter().map(|t| match_key(t)).collect();
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        let mut best: Option<(usize, &String, f64)> = None;
        for n in (1..=3).rev().filter(|n| i + n <= tokens.len()) {
            let gram = &tokens[i..i + n];
            // Never across punctuation (« Charge B, che ») nor over a bare symbol or a snippet mark.
            if gram[..n - 1]
                .iter()
                .any(|w| !extract_punctuation(w).1.is_empty())
                || token_keys[i..i + n].iter().any(String::is_empty)
            {
                continue;
            }
            let candidate = token_keys[i..i + n].concat();
            if let Some((word, score)) = best_match(&candidate, words, &keys, threshold) {
                if best.is_none_or(|(_, _, s)| score < s) {
                    best = Some((n, word, score));
                }
            }
        }
        match best {
            Some((n, word, _)) => {
                let (prefix, _) = extract_punctuation(tokens[i]);
                let (_, suffix) = extract_punctuation(tokens[i + n - 1]);
                out.push(format!(
                    "{prefix}{}{suffix}",
                    preserve_case_pattern(tokens[i], word)
                ));
                i += n;
            }
            None => {
                out.push(tokens[i].to_string());
                i += 1;
            }
        }
    }
    out.join(" ")
}

fn match_key(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Latin letters (accents included) and digits only: edit distance and Soundex mean little for
/// other scripts (Handy keeps ASCII; Ifa adds Latin-1 and Latin Extended for French names).
fn fuzzy_key(key: &str) -> bool {
    !key.is_empty()
        && key.chars().all(|c| {
            c.is_ascii_alphanumeric() || (c.is_alphabetic() && ('\u{C0}'..='\u{24F}').contains(&c))
        })
}

fn best_match<'a>(
    candidate: &str,
    words: &'a [String],
    keys: &[(usize, String)],
    threshold: f64,
) -> Option<(&'a String, f64)> {
    let len = candidate.chars().count();
    if !fuzzy_key(candidate) || len > 50 {
        return None;
    }
    let mut best: Option<(&String, f64)> = None;
    for (index, key) in keys {
        let key_len = key.chars().count();
        let max_len = len.max(key_len) as f64;
        // At most 25 % length difference (at least 2 chars): « openaigpt » never matches « openai ».
        if len.abs_diff(key_len) as f64 > (max_len * 0.25).max(2.0) {
            continue;
        }
        let distance = levenshtein(candidate, key) as f64 / max_len;
        // Ifa: a short common word (« le », « pas ») is only ever matched exactly.
        if distance > 0.0 && len < 3 {
            continue;
        }
        let phonetic = soundex(candidate).is_some_and(|a| soundex(key) == Some(a));
        let score = if phonetic { distance * 0.3 } else { distance };
        if score < threshold && best.is_none_or(|(_, s)| score < s) {
            best = Some((&words[*index], score));
        }
    }
    best
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (above + 1)
                .min(row[j] + 1)
                .min(diagonal + usize::from(ca != *cb));
            diagonal = above;
        }
    }
    row[b.len()]
}

/// American Soundex of an ASCII-letters word (« Robert » → R163); `None` for anything else.
fn soundex(word: &str) -> Option<String> {
    if word.is_empty() || !word.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let code = |c: char| match c.to_ascii_lowercase() {
        'b' | 'f' | 'p' | 'v' => '1',
        'c' | 'g' | 'j' | 'k' | 'q' | 's' | 'x' | 'z' => '2',
        'd' | 't' => '3',
        'l' => '4',
        'm' | 'n' => '5',
        'r' => '6',
        'h' | 'w' => '-',
        _ => '0',
    };
    let mut chars = word.chars();
    let first = chars.next()?;
    let mut out = String::from(first.to_ascii_uppercase());
    let mut last = code(first);
    for c in chars {
        let d = code(c);
        if d == '-' {
            continue; // h and w do not separate equal codes
        }
        if d != '0' && d != last {
            out.push(d);
        }
        last = d;
        if out.len() == 4 {
            break;
        }
    }
    while out.len() < 4 {
        out.push('0');
    }
    Some(out)
}

fn preserve_case_pattern(original: &str, replacement: &str) -> String {
    let letters = || original.chars().filter(|c| c.is_alphabetic());
    if letters().next().is_some() && letters().all(char::is_uppercase) {
        replacement.to_uppercase()
    } else if letters().next().is_some_and(char::is_uppercase) {
        capitalise_first(replacement)
    } else {
        replacement.to_string()
    }
}

/// Leading and trailing punctuation of a token.
fn extract_punctuation(word: &str) -> (&str, &str) {
    let start = word
        .char_indices()
        .find(|(_, c)| c.is_alphanumeric())
        .map_or(word.len(), |(i, _)| i);
    let end = word
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_alphanumeric())
        .map_or(0, |(i, c)| i + c.len_utf8());
    (
        &word[..start],
        if end < word.len() {
            &word[end.max(start)..]
        } else {
            ""
        },
    )
}

// ── Self-corrections (Ifa) ───────────────────────────────────────────────────

const FR_CUES: &[&[&str]] = &[
    &["non", "plutôt"],
    &["ou", "plutôt"],
    &["enfin", "non"],
    &["non", "pardon"],
    &["non", "attends"],
];
const EN_CUES: &[&[&str]] = &[
    &["no", "wait"],
    &["no", "actually"],
    &["or", "rather"],
    &["no", "sorry"],
];

fn base_lang(lang: &str) -> &str {
    lang.split(['-', '_']).next().unwrap_or(lang)
}

fn ends_sentence(word: &str) -> bool {
    word.ends_with(['.', '!', '?', '…'])
}

/// « à 14 h, non, plutôt 15 h » → « à 15 h »: the words after an explicit correction cue replace as
/// many words before it, within the sentence.
/// shortcut: the correction runs to the next comma or sentence end and replaces the same number of
/// words; anything subtler is left to the brain's polish (A6).
pub fn apply_self_corrections(text: &str, lang: &str) -> String {
    let cues = match base_lang(lang) {
        "fr" => FR_CUES,
        "en" => EN_CUES,
        _ => return text.to_string(),
    };
    let words: Vec<&str> = text.split_whitespace().collect();
    let keys: Vec<String> = words.iter().map(|w| match_key(w)).collect();
    let mut out: Vec<&str> = Vec::with_capacity(words.len());
    let mut sentence_start = 0;
    let mut i = 0;
    while i < words.len() {
        let cue = cues.iter().find(|cue| {
            keys.len() >= i + cue.len() && cue.iter().zip(&keys[i..]).all(|(c, k)| c == k)
        });
        if let Some(cue) = cue {
            let after = i + cue.len();
            let mut end = after;
            while end < words.len() {
                end += 1;
                if words[end - 1].ends_with(',') || ends_sentence(words[end - 1]) {
                    break;
                }
            }
            let n = end - after;
            // « plutôt que » compares; it does not correct.
            let compares = words.get(after).is_some_and(|w| {
                let w = w.to_lowercase();
                w == "que" || w.starts_with("qu'") || w.starts_with("qu’")
            });
            if n > 0 && n <= out.len() - sentence_start && !compares {
                out.truncate(out.len() - n);
                out.extend(&words[after..end]);
                i = end;
                if ends_sentence(words[end - 1]) {
                    sentence_start = out.len();
                }
                continue;
            }
        }
        out.push(words[i]);
        if ends_sentence(words[i]) {
            sentence_start = out.len();
        }
        i += 1;
    }
    out.join(" ")
}

// ── Fillers and stutters (Handy) ─────────────────────────────────────────────

/// Not words in any language Ifa transcribes: removed whatever the language.
const UNIVERSAL_FILLERS: &[&str] = &[
    "uh", "uhm", "umm", "uhh", "uhhh", "ehh", "ehm", "ahm", "hmm", "hm", "mmm", "хм", "ммм",
];

/// Real words elsewhere (« um » in Portuguese), so only removed for their language.
fn language_fillers(lang: &str) -> &'static [&'static str] {
    match base_lang(lang) {
        "en" => &["um", "ah", "eh"],
        // Not « bon » or « genre », which carry meaning.
        "fr" => &["euh", "heu", "hum", "bah", "ben"],
        "de" => &["äh", "ähm"],
        _ => &[],
    }
}

/// Removes filler words with the commas around them; a filler that opened a sentence hands its
/// capital to the next word. A capitalised filler inside a sentence is a name (« Ben ») and stays.
pub fn remove_fillers(text: &str, lang: &str) -> String {
    let alternatives: Vec<String> = UNIVERSAL_FILLERS
        .iter()
        .chain(language_fillers(lang))
        .map(|w| regex::escape(w))
        .collect();
    let pattern = Regex::new(&format!(
        r"(?i)(?:,\s*)?\b({})\b(?:\s*,)?",
        alternatives.join("|")
    ))
    .expect("filler words are escaped");
    let mut kept = String::with_capacity(text.len());
    let mut resume = 0;
    let mut capital_owed = false;
    for found in pattern.captures_iter(text) {
        let (whole, word) = (found.get(0).expect("match"), found.get(1).expect("group"));
        let opens = opens_sentence(&kept)
            && !text[resume..whole.start()]
                .chars()
                .any(|c| !c.is_whitespace());
        if word.as_str().starts_with(char::is_uppercase) && !opens {
            continue; // a name: the text up to here is copied with the next segment
        }
        push_restoring_capital(&mut kept, &text[resume..whole.start()], &mut capital_owed);
        capital_owed |= opens_sentence(&kept);
        resume = whole.end();
    }
    push_restoring_capital(&mut kept, &text[resume..], &mut capital_owed);
    tidy(&kept)
}

fn opens_sentence(kept: &str) -> bool {
    kept.trim_end()
        .chars()
        .next_back()
        .is_none_or(|c| matches!(c, '.' | '!' | '?' | '…'))
}

fn push_restoring_capital(kept: &mut String, segment: &str, capital_owed: &mut bool) {
    if *capital_owed {
        if let Some((index, first)) = segment.char_indices().find(|(_, c)| c.is_alphanumeric()) {
            *capital_owed = false;
            kept.push_str(&segment[..index]);
            kept.extend(first.to_uppercase());
            kept.push_str(&segment[index + first.len_utf8()..]);
            return;
        }
    }
    kept.push_str(segment);
}

/// Three or more repeats of a word become one (« je je je » → « je »); two are kept (« très très »).
pub fn collapse_stutters(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut out = Vec::with_capacity(words.len());
    let mut i = 0;
    while i < words.len() {
        let lower = words[i].to_lowercase();
        let mut count = 1;
        if lower.chars().all(char::is_alphabetic) {
            while i + count < words.len() && words[i + count].to_lowercase() == lower {
                count += 1;
            }
        }
        out.push(words[i]);
        i += if count >= 3 { count } else { 1 };
    }
    out.join(" ")
}

// ── Clean-up ─────────────────────────────────────────────────────────────────

static SPACES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[ \t]{2,}").expect("static pattern"));
static SPACE_BEFORE_COMMA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[ \t]+([,.])").expect("static pattern"));

/// Single spaces, none before a comma or a full stop (French keeps its space before « ? ! : ; »).
fn tidy(text: &str) -> String {
    let text = SPACES.replace_all(text, " ");
    SPACE_BEFORE_COMMA
        .replace_all(&text, "$1")
        .trim()
        .to_string()
}

fn capitalise_first(text: &str) -> String {
    match text.char_indices().find(|(_, c)| c.is_alphanumeric()) {
        Some((i, c)) => format!(
            "{}{}{}",
            &text[..i],
            c.to_uppercase(),
            &text[i + c.len_utf8()..]
        ),
        None => text.to_string(),
    }
}
