//! Dictation everywhere: hold the dictation key (right ⌘ on a Mac, right Ctrl on Windows), speak,
//! release; the words are written into the app in front. Key → the voice engine's microphone
//! (no second stream, no wake word, no voiceprint: the key press is the owner's act) → Parakeet
//! (whisper when the « Dictée et réunions » pack is not installed) → the owner's text rules with
//! the app's style → paste, the clipboard restored.
//!
//! Privacy: the dictated text stays in this process. It never reaches the agent, a log, the
//! memory or an event (the band gets phases only); it goes to the brain only when the owner turned
//! on the brain's clean-up (`polish`, off by default; the brain routes it under the `dictation`
//! source's policy, local unless the owner allows it online). The last text is kept in RAM (zeroized) for « Coller à nouveau » and the
//! band's « Copier », and dropped when the session locks or the Mac sleeps. Stats are counts only.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{select, unbounded, Receiver, Sender};
use ifa_dictation::keys::{listen, Action, DictKey, KeyEv, KeyListener, KeyMachine, KeyTiming};
use ifa_dictation::paste::{CopyReason, PasteOpts, PasteOutcome, PasteQueue};
use ifa_dictation::stats::{word_count, Stats};
use ifa_dictation::text::{apply, Style, TextRules};
use ifa_voice::{Earcon, VoiceError, SAMPLE_RATE};
use serde::Deserialize;
use serde_json::{json, Value};
use zeroize::Zeroizing;

pub use crate::voice::DictationRefused;

/// Setting holding [`DictationConfig`] (written by the settings window).
pub const CONFIG_KEY: &str = "dictation.config";
/// Longest wait for the brain's clean-up before the deterministic text is pasted. The brain keeps
/// its own, shorter budget (2 s online, 5.5 s on a local model, for a prompt or a translation) and
/// answers the input as is when late: this one only covers a brain that does not answer.
pub const POLISH_DEADLINE: Duration = Duration::from_millis(6500);
/// Setting of the transcription library holding the model chosen for dictation.
pub const MODEL_KEY: &str = "transcription.dictation";
/// Longest wait for the engine to hand the audio over (it may be finishing a transcription).
const AUDIO_WAIT: Duration = Duration::from_secs(10);
/// Under this much audio the key was only held: nothing is transcribed.
const MIN_SAMPLES: usize = SAMPLE_RATE as usize * 3 / 10;
/// The recogniser is freed after this long without a dictation.
const IDLE_UNLOAD: Duration = Duration::from_secs(300);
/// How long the band keeps « Copier » / an error.
const COPY_TTL_MS: u64 = 15_000;
const ERROR_TTL_MS: u64 = 4_000;
/// « Coller à nouveau », registered only while a last text exists.
pub const REPASTE_SHORTCUT: &str = "Control+Super+V";
/// Apps where a line break would run a command: text goes in on one line, never with Enter.
pub const TERMINAL_APPS: [&str; 9] = [
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "dev.warp.Warp-Stable",
    "com.mitchellh.ghostty",
    "WindowsTerminal.exe",
    "powershell.exe",
    "pwsh.exe",
    "cmd.exe",
    "wt.exe",
];

pub fn is_terminal(app: Option<&str>) -> bool {
    app.is_some_and(|a| TERMINAL_APPS.iter().any(|t| t.eq_ignore_ascii_case(a)))
}

/// The owner's dictation settings (`dictation.config`, camelCase; missing fields default).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DictationConfig {
    pub enabled: bool,
    pub key: DictKey,
    /// Recognition language ("fr", "en"; Parakeet detects it itself).
    pub lang: String,
    pub rules: TextRules,
    /// Let the brain rewrite the « naturel » and « soigné » styles; off: the rules alone.
    pub polish: bool,
    /// What the brain does when `polish` is on.
    pub mode: PolishMode,
    /// Language of `PolishMode::Translate` ("en", "pt-BR").
    pub target_lang: String,
    /// The library model chosen in « Transcription » (`transcription.dictation`, its own setting).
    #[serde(skip)]
    pub model: Option<String>,
}

/// What the brain does with the words: clean them up, make a structured prompt, translate them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PolishMode {
    #[default]
    Polish,
    Prompt,
    Translate,
}

impl PolishMode {
    fn as_str(self) -> &'static str {
        match self {
            PolishMode::Polish => "polish",
            PolishMode::Prompt => "prompt",
            PolishMode::Translate => "translate",
        }
    }
}

/// One clean-up request (`dictation.polish`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PolishRequest<'a> {
    pub text: &'a str,
    pub lang: &'a str,
    pub app: Option<&'a str>,
    /// `Natural` or `Polished` (never `Verbatim`).
    pub style: Style,
    pub mode: PolishMode,
    pub target_lang: &'a str,
}

impl PolishRequest<'_> {
    /// The brain's params; the target language only for a translation.
    pub fn params(&self) -> Value {
        let style = if self.style == Style::Polished {
            "polished"
        } else {
            "natural"
        };
        let mut p = json!({ "text": self.text, "lang": self.lang, "app": self.app, "style": style,
            "mode": self.mode.as_str() });
        if self.mode == PolishMode::Translate {
            p["targetLang"] = self.target_lang.into();
        }
        p
    }
}

impl Default for DictationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            key: DictKey::default_for_os(),
            lang: "fr".into(),
            rules: TextRules::default(),
            polish: false,
            mode: PolishMode::Polish,
            target_lang: "en".into(),
            model: None,
        }
    }
}

impl DictationConfig {
    /// The stored value; anything unreadable is the default (never an error to the owner).
    pub fn from_setting(value: &Value) -> Self {
        serde_json::from_value(value.clone()).unwrap_or_default()
    }
}

/// What the band shows of a dictation (`band-event`, kind `dictation`): never its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Listening,
    Transcribing,
    Pasted,
    /// Not pasted, kept for « Copier »: why (`secure`, `noField`, `focusChanged`, `notTypable`,
    /// `noRead`, `accessibility`, `unreadable`, `failed`).
    Copied(&'static str),
    Cancelled,
    /// `mic`, `micPermission`, `asr`, `asrModel` (no model installed), `asrTimeout`, `crashed`.
    Error(&'static str),
}

/// The band event of `phase`.
pub fn band_event(phase: Phase) -> Value {
    let start = |phase: &str, reason: Option<&str>, ttl: Option<u64>| {
        let mut ev = json!({ "type": "start", "kind": "dictation", "data": { "phase": phase } });
        if let Some(r) = reason {
            ev["data"]["reason"] = r.into();
        }
        if let Some(ttl) = ttl {
            ev["ttlMs"] = ttl.into();
        }
        ev
    };
    match phase {
        Phase::Listening => start("listening", None, None),
        Phase::Transcribing => start("transcribing", None, None),
        Phase::Copied(r) => start("copied", Some(r), Some(COPY_TTL_MS)),
        Phase::Error(r) => start("error", Some(r), Some(ERROR_TTL_MS)),
        Phase::Pasted | Phase::Cancelled => json!({ "type": "end", "kind": "dictation" }),
    }
}

pub fn copy_reason(r: CopyReason) -> &'static str {
    match r {
        CopyReason::SecureInput | CopyReason::SecureField => "secure",
        CopyReason::NoFocusedField => "noField",
        CopyReason::UnknownField => "unreadable",
        CopyReason::FocusChanged => "focusChanged",
        CopyReason::NotTypable => "notTypable",
        CopyReason::NoRead => "noRead",
        CopyReason::NoAccessibility => "accessibility",
    }
}

/// Everything the service does outside itself (the app; fakes in tests).
pub trait Deps: Send + Sync {
    /// Starts recording on the voice engine's microphone; `Err` when the voice is disabled.
    /// `live`: every kept frame also goes there (live text).
    fn begin(&self, live: Option<Sender<Vec<f32>>>) -> Result<(), DictationRefused>;
    /// A live-text session of the chosen model, when it streams and this machine can afford it
    /// ([`live_allowed`]); `None`: the band shows no text before the end.
    fn live(&self, _model: Option<&str>, _lang: &str) -> Option<Box<dyn LiveText>> {
        None
    }
    /// Ends it; the audio arrives on the receiver.
    fn end(&self) -> Receiver<Result<Vec<f32>, VoiceError>>;
    fn cancel(&self);
    fn band(&self, ev: Value);
    fn earcon(&self, kind: Earcon);
    /// Bundle id (macOS) or exe name (Windows) of the app in front.
    fn front_app(&self) -> Option<String>;
    fn paste(&self, text: &str) -> PasteOutcome;
    fn copy(&self, text: &str) -> Result<(), String>;
    /// The brain's clean-up within `deadline`; `None` when late, failed or given back as is.
    fn polish(&self, req: &PolishRequest<'_>, deadline: Duration) -> Option<String>;
    /// Counts only: words, seconds and the app dictated into.
    fn record_stats(&self, words: u64, seconds: f64, app: Option<&str>);
    /// « Coller à nouveau » on (a last text exists) or off.
    fn set_repaste(&self, on: bool);
}

/// Text as it is spoken, from a streaming model.
pub trait LiveText: Send {
    /// Adds 16 kHz audio; the text recognised so far.
    fn push(&mut self, pcm: &[f32]) -> String;
}

/// Frames waiting for the live recogniser (about 10 s); beyond, frames skip live text only.
const LIVE_QUEUE: usize = 512;
/// The band's live text changes at most this often.
const LIVE_EVERY: Duration = Duration::from_millis(150);
/// Characters of live text the band gets (its end).
const LIVE_CHARS: usize = 120;

/// Live text only from a streaming model, and on a machine with power to spare: Apple Silicon or
/// 8 physical cores (on a smaller Intel Mac the final pass would lose the CPU it needs).
pub fn live_allowed(model: &ifa_voice::SttModel, apple_silicon: bool, physical_cores: u32) -> bool {
    model.streaming
        && model.kind == ifa_voice::SttKind::StreamingTransducer
        && (apple_silicon || physical_cores >= 8)
}

/// The band's live text event: the end of the text so far, for the band window only.
pub fn live_event(text: &str) -> Value {
    let chars: Vec<char> = text.chars().collect();
    let tail: String = chars[chars.len().saturating_sub(LIVE_CHARS)..]
        .iter()
        .collect();
    json!({ "type": "start", "kind": "dictation", "data": { "phase": "listening", "preview": tail } })
}

/// Feeds the live recogniser until the recording drops its sink; the band gets the text while
/// `open` (no live text after the key went up or Esc).
fn run_live(
    deps: Arc<dyn Deps>,
    mut live: Box<dyn LiveText>,
    frames: Receiver<Vec<f32>>,
    open: Arc<Mutex<bool>>,
) {
    let mut shown = Zeroizing::new(String::new());
    let mut last: Option<Instant> = None;
    for frame in frames.iter() {
        let text = Zeroizing::new(live.push(&frame));
        if *text == *shown || last.is_some_and(|t| t.elapsed() < LIVE_EVERY) {
            continue;
        }
        let open = open.lock().unwrap_or_else(|e| e.into_inner());
        if !*open {
            return;
        }
        deps.band(live_event(&text));
        shown = text;
        last = Some(Instant::now());
    }
}

/// Why a dictation was not transcribed (never its words).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AsrError {
    /// No recogniser installed (no Parakeet, no whisper).
    NoModel,
    /// Past [`asr_budget`]: dropped, its late text thrown away.
    TimedOut,
    Failed(String),
}

impl std::fmt::Display for AsrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AsrError::NoModel => f.write_str("no transcription model installed"),
            AsrError::TimedOut => f.write_str("transcription took too long"),
            AsrError::Failed(e) => f.write_str(e),
        }
    }
}

/// The recogniser (Parakeet or whisper in the app; a fake in tests).
pub trait Recognizer: Send {
    /// `model`: the library model chosen for dictation (`None`: the default one).
    fn text(&mut self, pcm: &[f32], lang: &str, model: Option<&str>) -> Result<String, AsrError>;
    fn unload_if_idle(&mut self, _idle: Duration) {}
}

/// Fixed part of the transcription budget: a first load on Intel checks 650 MB against its pin
/// and loads the model (about 8 s) before decoding.
pub const ASR_BASE: Duration = Duration::from_secs(30);

/// Longest a dictation of `samples` may take to transcribe: the base plus its own length
/// (Parakeet decodes about 6 times faster than real time on Intel, whisper about 2 times).
pub fn asr_budget(base: Duration, samples: usize) -> Duration {
    base + Duration::from_secs_f64(samples as f64 / f64::from(SAMPLE_RATE))
}

type AsrReply = Sender<Result<Zeroizing<String>, AsrError>>;
/// Audio, language, chosen model, where the words go, and when its caller gives up.
type AsrRequest = (
    Zeroizing<Vec<f32>>,
    String,
    Option<String>,
    AsrReply,
    Instant,
);

/// The recogniser on a thread of its own, so a stalled or crashed one never blocks dictation:
/// past [`asr_budget`] the dictation is dropped (and said on the band) and its late result thrown
/// away. A request already past its deadline is never transcribed (its audio is wiped), and while
/// a call runs past its own deadline the next dictations fail at once instead of queueing.
pub struct BoundedAsr {
    reqs: Sender<AsrRequest>,
    base: Duration,
    /// Deadline of the call in progress (written by the recogniser thread only).
    running: Arc<Mutex<Option<Instant>>>,
}

impl BoundedAsr {
    pub fn spawn(mut asr: Box<dyn Recognizer>, base: Duration) -> Self {
        let (reqs, rx) = unbounded::<AsrRequest>();
        let running: Arc<Mutex<Option<Instant>>> = Arc::default();
        let busy = running.clone();
        let spawned = std::thread::Builder::new()
            .name("ifa-dictation-asr".into())
            .spawn(move || loop {
                let (pcm, lang, model, reply, deadline) = match rx.recv_timeout(IDLE_UNLOAD) {
                    Ok(req) => req,
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                        asr.unload_if_idle(IDLE_UNLOAD);
                        continue;
                    }
                    Err(_) => return,
                };
                if Instant::now() >= deadline {
                    // Its caller gave up: dropped (and wiped) untranscribed.
                    continue;
                }
                *busy.lock().unwrap_or_else(|e| e.into_inner()) = Some(deadline);
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    asr.text(&pcm, &lang, model.as_deref())
                }))
                .unwrap_or_else(|_| Err(AsrError::Failed("recogniser crashed".into())));
                *busy.lock().unwrap_or_else(|e| e.into_inner()) = None;
                let _ = reply.send(r.map(Zeroizing::new));
            });
        if let Err(e) = spawned {
            log::warn!("dictation transcription thread not started: {e}");
        }
        Self {
            reqs,
            base,
            running,
        }
    }

    /// The words of `pcm`, or why not, within [`asr_budget`].
    pub fn text(
        &self,
        pcm: &[f32],
        lang: &str,
        model: Option<&str>,
    ) -> Result<Zeroizing<String>, AsrError> {
        let stuck = self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|d| Instant::now() >= d);
        if stuck {
            log::warn!("dictation not queued: an earlier transcription is still running late");
            return Err(AsrError::TimedOut);
        }
        let budget = asr_budget(self.base, pcm.len());
        let (tx, rx) = crossbeam_channel::bounded(1);
        let req = (
            Zeroizing::new(pcm.to_vec()),
            lang.to_owned(),
            model.map(str::to_owned),
            tx,
            Instant::now() + budget,
        );
        if self.reqs.send(req).is_err() {
            return Err(AsrError::Failed("transcription thread gone".into()));
        }
        let asked = Instant::now();
        match rx.recv_timeout(budget) {
            Ok(r) => r,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => Err(AsrError::TimedOut),
            // Dropped at its deadline by the recogniser thread, just before ours.
            Err(_) if asked.elapsed() + Duration::from_millis(5) >= budget => {
                Err(AsrError::TimedOut)
            }
            Err(_) => Err(AsrError::Failed("recogniser crashed".into())),
        }
    }
}

/// The last dictation, RAM only: the recogniser's words (re-shaped for the app in front at
/// « Coller à nouveau ») and what was pasted (« Copier »).
pub struct LastText {
    raw: Zeroizing<String>,
    pasted: Zeroizing<String>,
    /// Forgotten after [`LAST_TTL`].
    at: Instant,
}

/// « Coller à nouveau » and « Copier » keep the last text this long.
pub const LAST_TTL: Duration = Duration::from_secs(120);
/// A dictation without its key release (lost key-up, hands-free left on) ends on its own here.
pub const DICTATION_MAX: Duration = Duration::from_secs(600);

type Last = Arc<Mutex<Option<LastText>>>;

/// The owner's rules with `app`'s style; in a terminal, one line (a line break would run what
/// precedes it, never Enter).
fn shape(raw: &str, cfg: &DictationConfig, app: Option<&str>) -> (Zeroizing<String>, Style) {
    let style = cfg.rules.style_for(app);
    let text = Zeroizing::new(apply(raw, &cfg.lang, &cfg.rules, style));
    if is_terminal(app) {
        return (
            Zeroizing::new(text.split_whitespace().collect::<Vec<_>>().join(" ")),
            style,
        );
    }
    (text, style)
}

/// The band's phase after a paste.
fn pasted_phase(outcome: PasteOutcome) -> Phase {
    match outcome {
        PasteOutcome::Pasted { .. } | PasteOutcome::Typed => Phase::Pasted,
        PasteOutcome::CopiedOnly(r) => {
            log::info!("dictation not pasted: {r:?}, kept for « Copier »");
            Phase::Copied(copy_reason(r))
        }
        PasteOutcome::Failed(e) => {
            log::warn!("dictation not pasted: {e}");
            Phase::Copied("failed")
        }
    }
}

/// From the recogniser's words to what is pasted, then the band's phase. Returns what is kept
/// for « Copier » and « Coller à nouveau ».
pub fn finish(
    deps: &dyn Deps,
    asr: &BoundedAsr,
    cfg: &DictationConfig,
    pcm: &[f32],
    app: Option<&str>,
) -> Option<LastText> {
    let seconds = pcm.len() as f64 / f64::from(SAMPLE_RATE);
    if pcm.len() < MIN_SAMPLES {
        log::info!("dictation: {seconds:.1} s only, nothing transcribed");
        deps.band(band_event(Phase::Cancelled));
        return None;
    }
    let t = Instant::now();
    let raw = match asr.text(pcm, &cfg.lang, cfg.model.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            log::warn!(
                "dictation not transcribed after {} ms ({seconds:.1} s of audio): {e}",
                t.elapsed().as_millis()
            );
            deps.band(band_event(Phase::Error(match e {
                AsrError::NoModel => "asrModel",
                AsrError::TimedOut => "asrTimeout",
                AsrError::Failed(_) => "asr",
            })));
            return None;
        }
    };
    log::info!(
        "dictation: transcribed in {} ms ({seconds:.1} s of audio, {} words)",
        t.elapsed().as_millis(),
        word_count(&raw)
    );
    let (mut text, style) = shape(&raw, cfg, app);
    if cfg.polish && style != Style::Verbatim && !is_terminal(app) && !text.trim().is_empty() {
        let req = PolishRequest {
            text: &text,
            lang: &cfg.lang,
            app,
            style,
            mode: cfg.mode,
            target_lang: &cfg.target_lang,
        };
        let t = Instant::now();
        let polished = deps
            .polish(&req, POLISH_DEADLINE)
            .filter(|p| !p.trim().is_empty());
        log::info!(
            "dictation: clean-up {} in {} ms",
            if polished.is_some() {
                "used"
            } else {
                "skipped, rules' text kept"
            },
            t.elapsed().as_millis()
        );
        if let Some(p) = polished {
            text = Zeroizing::new(p);
        }
    }
    // The owner may have switched apps while it was transcribed: it goes in shaped for the app in
    // front now (one line in a terminal, never Enter), without the brain's rewrite.
    let front = deps.front_app();
    if front.as_deref() != app {
        text = shape(&raw, cfg, front.as_deref()).0;
    }
    if text.trim().is_empty() {
        log::info!("dictation: nothing left to paste after the rules");
        deps.band(band_event(Phase::Cancelled));
        return None;
    }
    let t = Instant::now();
    let outcome = deps.paste(&text);
    log::info!(
        "dictation: paste {} after {} ms",
        match &outcome {
            PasteOutcome::Pasted { .. } => "done",
            PasteOutcome::Typed => "typed",
            PasteOutcome::CopiedOnly(_) => "refused",
            PasteOutcome::Failed(_) => "failed",
        },
        t.elapsed().as_millis()
    );
    deps.band(band_event(pasted_phase(outcome)));
    // From here a crash leaves the band as it is (« Copier » stays offered).
    PASTED.with(|p| p.set(true));
    deps.record_stats(
        word_count(&text) as u64,
        pcm.len() as f64 / f64::from(SAMPLE_RATE),
        front.as_deref(),
    );
    Some(LastText {
        raw,
        pasted: text,
        at: Instant::now(),
    })
}

thread_local! {
    /// The paste of the dictation in progress returned (read after a crash on the worker thread).
    static PASTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Work for the transcription thread (one dictation at a time, in order).
struct Job {
    audio: Receiver<Result<Vec<f32>, VoiceError>>,
    app: Option<String>,
    cfg: Arc<DictationConfig>,
}

fn work(deps: Arc<dyn Deps>, asr: BoundedAsr, jobs: Receiver<Job>, last: Last) {
    for job in jobs.iter() {
        let pcm = match job.audio.recv_timeout(AUDIO_WAIT) {
            Ok(Ok(pcm)) => Zeroizing::new(pcm),
            Ok(Err(e)) => {
                log::warn!("dictation not recorded: {e}");
                deps.band(band_event(Phase::Error("mic")));
                continue;
            }
            Err(_) => {
                log::warn!("dictation audio not handed over");
                deps.band(band_event(Phase::Error("mic")));
                continue;
            }
        };
        // A crash past the recogniser (rules, paste, stats) is said when nothing was pasted, and
        // the next dictation still runs.
        PASTED.with(|p| p.set(false));
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            finish(deps.as_ref(), &asr, &job.cfg, &pcm, job.app.as_deref())
        }))
        .unwrap_or_else(|_| {
            if PASTED.with(|p| p.get()) {
                log::warn!("dictation crashed after its paste");
            } else {
                log::warn!("dictation crashed before its paste");
                deps.band(band_event(Phase::Error("crashed")));
            }
            None
        });
        if let Some(text) = done {
            *last.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
            deps.set_repaste(true);
        }
    }
}

/// The key side: the key machine and what each of its actions starts.
pub struct Session {
    cfg: Arc<DictationConfig>,
    keys: KeyMachine,
    recording: bool,
    /// The recording ends on its own at this time ([`DICTATION_MAX`]).
    recording_until: Option<Instant>,
    /// Live text may reach the band (the recording in progress has a live session).
    live_open: Arc<Mutex<bool>>,
    deps: Arc<dyn Deps>,
    jobs: Sender<Job>,
    last: Last,
}

impl Session {
    /// Starts the transcription thread.
    pub fn new(deps: Arc<dyn Deps>, asr: Box<dyn Recognizer>) -> Self {
        let (jobs, rx) = unbounded();
        let last: Last = Arc::default();
        let (d, l) = (deps.clone(), last.clone());
        let asr = BoundedAsr::spawn(asr, ASR_BASE);
        std::thread::Builder::new()
            .name("ifa-dictation".into())
            .spawn(move || work(d, asr, rx, l))
            .expect("dictation thread");
        Self {
            cfg: Arc::new(DictationConfig::default()),
            keys: KeyMachine::new(KeyTiming::default()),
            recording: false,
            recording_until: None,
            live_open: Arc::default(),
            deps,
            jobs,
            last,
        }
    }

    pub fn config(&self) -> &DictationConfig {
        &self.cfg
    }

    pub fn set_config(&mut self, cfg: DictationConfig) {
        // Another key (its listener replaced) or off: the old key's release will never come, so
        // what it was recording is dropped.
        if !cfg.enabled || cfg.key != self.cfg.key {
            self.cancel();
        }
        self.cfg = Arc::new(cfg);
    }

    /// The next time [`tick`](Self::tick) has work: the key machine, the cap of a recording, the
    /// last text's expiry.
    pub fn deadline(&self) -> Option<Instant> {
        let last = self
            .last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|l| l.at + LAST_TTL);
        [self.keys.deadline(), self.recording_until, last]
            .into_iter()
            .flatten()
            .min()
    }

    pub fn key(&mut self, ev: KeyEv, at: Instant) {
        if let Some(a) = self.keys.on(ev, at) {
            self.act(a);
        }
    }

    pub fn tick(&mut self, at: Instant) {
        if let Some(a) = self.keys.tick(at) {
            self.act(a);
        }
        if self.recording && self.recording_until.is_some_and(|u| at >= u) {
            // As if released: what was said is transcribed and pasted.
            log::info!("dictation ended at its time limit");
            self.act(Action::Stop);
            self.keys.reset();
        }
        let expired = self
            .last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|l| at >= l.at + LAST_TTL);
        if expired {
            self.forget_last();
        }
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::Start { .. } => {
                if !self.cfg.enabled {
                    self.keys.reset();
                    return;
                }
                let sink = self
                    .deps
                    .live(self.cfg.model.as_deref(), &self.cfg.lang)
                    .and_then(|live| {
                        let (tx, rx) = crossbeam_channel::bounded(LIVE_QUEUE);
                        self.live_open = Arc::new(Mutex::new(true));
                        let (deps, open) = (self.deps.clone(), self.live_open.clone());
                        std::thread::Builder::new()
                            .name("ifa-dictation-live".into())
                            .spawn(move || run_live(deps, live, rx, open))
                            .ok()
                            .map(|_| tx)
                    });
                if let Err(e) = self.deps.begin(sink) {
                    self.close_live();
                    log::info!("dictation unavailable: {e}");
                    self.keys.reset();
                    let reason = match e {
                        // Allowed only by the owner, in Réglages › Autorisations: never asked here.
                        DictationRefused::MicNotAllowed => "micPermission",
                        DictationRefused::Unavailable(_) => "mic",
                    };
                    self.deps.band(band_event(Phase::Error(reason)));
                    return;
                }
                self.recording = true;
                self.recording_until = Some(Instant::now() + DICTATION_MAX);
                self.deps.earcon(Earcon::Listen);
                self.deps.band(band_event(Phase::Listening));
            }
            Action::Stop if self.recording => {
                self.recording = false;
                self.recording_until = None;
                self.close_live();
                // The app the owner dictated into, read when the key goes up.
                let app = self.deps.front_app();
                let audio = self.deps.end();
                self.deps.band(band_event(Phase::Transcribing));
                let job = Job {
                    audio,
                    app,
                    cfg: self.cfg.clone(),
                };
                if self.jobs.send(job).is_err() {
                    log::warn!("dictation dropped: transcription thread gone");
                    self.deps.band(band_event(Phase::Error("asr")));
                }
            }
            Action::Cancel => self.cancel(),
            Action::Stop => {}
        }
    }

    /// No more live text in the band for this recording.
    fn close_live(&self) {
        *self.live_open.lock().unwrap_or_else(|e| e.into_inner()) = false;
    }

    fn cancel(&mut self) {
        self.keys.reset();
        self.close_live();
        self.recording_until = None;
        if std::mem::take(&mut self.recording) {
            log::info!("dictation cancelled (Esc, another key, or settings changed)");
            self.deps.cancel();
            self.deps.earcon(Earcon::Stop);
            self.deps.band(band_event(Phase::Cancelled));
        }
    }

    /// The band's « Copier ».
    pub fn copy_last(&self) {
        let last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(last) = last.as_ref() {
            if let Err(e) = self.deps.copy(&last.pasted) {
                log::warn!("dictation not copied: {e}");
            }
        }
        self.deps.band(band_event(Phase::Cancelled));
    }

    /// « Coller à nouveau »: the last words shaped again for the app in front now (its style,
    /// one line in a terminal); the paste itself refuses secure and unknown fields. No brain.
    pub fn repaste_last(&self) {
        let raw = self
            .last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|l| l.at.elapsed() < LAST_TTL)
            .map(|l| l.raw.clone());
        let Some(raw) = raw else { return };
        let app = self.deps.front_app();
        let (text, _) = shape(&raw, &self.cfg, app.as_deref());
        if text.trim().is_empty() {
            return;
        }
        let phase = pasted_phase(self.deps.paste(&text));
        if phase != Phase::Pasted {
            self.deps.band(band_event(phase));
        }
    }

    /// Session locked or Mac asleep: the last text is forgotten.
    pub fn forget_last(&self) {
        if self
            .last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .is_some()
        {
            self.deps.set_repaste(false);
        }
    }
}

// --- the service in the app -------------------------------------------------------------------

enum Msg {
    Config(DictationConfig),
    Copy,
    Repaste,
    Forget,
}

/// Managed state: messages to the service thread.
pub struct DictationService(Sender<Msg>);

impl DictationService {
    pub fn start(app: &tauri::AppHandle) -> Self {
        let (tx, rx) = unbounded();
        let deps: Arc<dyn Deps> = Arc::new(app_deps::AppDeps::new(app));
        let asr = Box::new(app_deps::AppAsr::new(app));
        std::thread::Builder::new()
            .name("ifa-dictation-keys".into())
            .spawn(move || run(Session::new(deps, asr), rx))
            .expect("dictation key thread");
        // The band's « Copier ».
        let copy = tx.clone();
        tauri::Listener::listen_any(app, crate::band::BAND_ACTION_EVENT, move |e| {
            if let Ok(v) = serde_json::from_str::<Value>(e.payload()) {
                if v["kind"] == "dictation" && v["action"] == "copy" {
                    let _ = copy.send(Msg::Copy);
                }
            }
        });
        Self(tx)
    }

    pub fn set_config(&self, c: DictationConfig) {
        let _ = self.0.send(Msg::Config(c));
    }
    pub fn copy_last(&self) {
        let _ = self.0.send(Msg::Copy);
    }
    pub fn repaste_last(&self) {
        let _ = self.0.send(Msg::Repaste);
    }
    pub fn forget_last(&self) {
        let _ = self.0.send(Msg::Forget);
    }
}

fn run(mut session: Session, msgs: Receiver<Msg>) {
    let (key_tx, key_rx) = crossbeam_channel::bounded::<(KeyEv, Instant)>(64);
    let mut listener: Option<(DictKey, KeyListener)> = None;
    loop {
        let wait = session
            .deadline()
            .map_or(crossbeam_channel::never(), crossbeam_channel::at);
        select! {
            recv(msgs) -> m => match m {
                Ok(Msg::Config(c)) => {
                    let wanted = c.enabled.then_some(c.key);
                    if listener.as_ref().map(|l| l.0) != wanted {
                        listener = None;
                        if let Some(key) = wanted {
                            match listen(key, key_tx.clone()) {
                                Ok(l) => listener = Some((key, l)),
                                Err(e) => log::info!("dictation key not listened to: {e}"),
                            }
                        }
                    }
                    session.set_config(c);
                }
                Ok(Msg::Copy) => session.copy_last(),
                Ok(Msg::Repaste) => session.repaste_last(),
                Ok(Msg::Forget) => session.forget_last(),
                Err(_) => return,
            },
            recv(key_rx) -> k => if let Ok((ev, at)) = k { session.key(ev, at) },
            recv(wait) -> _ => session.tick(Instant::now()),
        }
    }
}

/// Reads `dictation.config` and the chosen model from the brain and applies them (brain ready,
/// setting saved, model chosen in « Transcription »).
pub async fn sync(app: tauri::AppHandle) {
    use tauri::Manager;
    let Some(supervisor) = app.try_state::<crate::brain::Supervisor>() else {
        return;
    };
    let mut values = Vec::new();
    for key in [CONFIG_KEY, MODEL_KEY] {
        match supervisor.call("settings.get", json!({ "key": key })).await {
            Ok(r) => values.push(r.get("value").cloned().unwrap_or(Value::Null)),
            Err(e) => {
                log::warn!("dictation settings not read: {e}");
                return;
            }
        }
    }
    let mut cfg = DictationConfig::from_setting(&values[0]);
    cfg.model = values[1].as_str().map(str::to_owned);
    if let Some(service) = app.try_state::<DictationService>() {
        service.set_config(cfg);
    }
}

/// What the « Dictée » settings show of the stats: numbers only.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsSummary {
    pub words: u64,
    pub dictations: u64,
    pub words_per_minute: u64,
    pub minutes_saved: f64,
    pub streak: u32,
    pub today_words: u64,
    /// (app id, words), most first.
    pub top_apps: Vec<(String, u64)>,
}

pub fn summary(stats: &Stats, today: &str) -> StatsSummary {
    let all = stats.totals(None);
    StatsSummary {
        words: all.words,
        dictations: all.dictations,
        words_per_minute: ifa_dictation::stats::words_per_minute(all.words, all.seconds),
        minutes_saved: ifa_dictation::stats::minutes_saved(all.words, all.seconds),
        streak: stats.streak(today),
        today_words: stats.totals(Some(today)).words,
        top_apps: stats.top_apps(5),
    }
}

/// « Dictée » › « Statistiques »: read from the local stats file (an unreadable file reads as none).
#[tauri::command]
pub fn dictation_stats(
    window: tauri::Window,
    app: tauri::AppHandle,
) -> Result<StatsSummary, String> {
    use tauri::Manager;
    crate::agent::check_window(window.label(), &[crate::agent::SETTINGS_LABEL])?;
    let path = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join(STATS_FILE);
    let stats = Stats::load(&path).unwrap_or_default();
    Ok(summary(&stats, &local_day(crate::system_events::now_ms())))
}

/// The stats file in the app's data folder.
const STATS_FILE: &str = "dictation-stats.json";

/// Local calendar day "YYYY-MM-DD" of `now_ms` (the stats' key).
pub fn local_day(now_ms: u64) -> String {
    #[cfg(unix)]
    {
        let secs = (now_ms / 1000) as libc::time_t;
        // SAFETY: plain C struct owned here; `localtime_r` only writes into it.
        unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            if !libc::localtime_r(&secs, &mut tm).is_null() {
                return format!(
                    "{:04}-{:02}-{:02}",
                    tm.tm_year + 1900,
                    tm.tm_mon + 1,
                    tm.tm_mday
                );
            }
        }
    }
    // shortcut: UTC where the C clock is missing or fails, until the Windows build needs local days.
    let days = (now_ms / 86_400_000) as i64 + 719_468;
    let (era, doe) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Which recogniser serves a dictation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsrPick {
    /// The library model chosen in « Transcription » (its id).
    Library(&'static str),
    /// Parakeet from the « Dictée et réunions » pack.
    Pack,
    /// The first verified whisper (the commands' model).
    Whisper,
}

/// The chosen library model when it runs in this build and its files are all there; else the
/// pack's Parakeet when present; else whisper.
pub fn pick_asr(
    chosen: Option<&str>,
    installed: &dyn Fn(&ifa_voice::SttModel) -> bool,
    pack: bool,
) -> AsrPick {
    match chosen.and_then(ifa_voice::stt_model) {
        Some(m) if m.runtime_available() && installed(m) => AsrPick::Library(&m.id),
        _ if pack => AsrPick::Pack,
        _ => AsrPick::Whisper,
    }
}

mod app_deps {
    use super::*;
    use crate::brain::Supervisor;
    use ifa_voice::{
        timed_transcriber, verified_whispers, Lang, ModelPaths, Parakeet, Streaming,
        StreamingSession, Stt, TimedTranscriber, TimedWord,
    };
    use tauri::{AppHandle, Manager};
    use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

    pub struct AppDeps {
        app: AppHandle,
        paste: PasteQueue,
        models: ModelPaths,
        // shortcut: the streaming model stays loaded until another one is chosen; free it after
        // idle if its memory matters on the machines that get live text.
        streaming: Arc<Mutex<Option<(String, Streaming)>>>,
        loading: Arc<std::sync::atomic::AtomicBool>,
        stats: Option<PathBuf>,
        /// One stats write at a time.
        stats_lock: Mutex<()>,
    }

    impl AppDeps {
        pub fn new(app: &AppHandle) -> Self {
            Self {
                app: app.clone(),
                paste: PasteQueue::system(),
                models: models_paths(app),
                streaming: Arc::default(),
                loading: Arc::default(),
                stats: app.path().app_data_dir().ok().map(|d| d.join(STATS_FILE)),
                stats_lock: Mutex::new(()),
            }
        }

        fn hub(&self) -> Option<tauri::State<'_, crate::voice::VoiceHub>> {
            self.app.try_state::<crate::voice::VoiceHub>()
        }
    }

    impl Deps for AppDeps {
        fn begin(&self, live: Option<Sender<Vec<f32>>>) -> Result<(), DictationRefused> {
            self.hub()
                .ok_or_else(|| DictationRefused::Unavailable("voix absente".into()))?
                .dictation_begin(live)
        }
        fn live(&self, model: Option<&str>, lang: &str) -> Option<Box<dyn LiveText>> {
            let m = ifa_voice::stt_model(model?)?;
            let hw = hardware();
            let paths = self.models.clone();
            if !m.runtime_available()
                || !live_allowed(m, hw.0, hw.1)
                || !m.paths(&paths).iter().all(|p| p.is_file())
            {
                return None;
            }
            let mut loaded = self.streaming.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((id, streaming)) = &*loaded {
                if *id == m.id {
                    return Some(Box::new(Live(streaming.session(lang_of(lang)))));
                }
            }
            // Loading: this dictation has no live text.
            if self.loading.load(std::sync::atomic::Ordering::Acquire) {
                return None;
            }
            *loaded = None;
            // Loaded in the background (a few seconds); the next dictation shows live text.
            self.loading
                .store(true, std::sync::atomic::Ordering::Release);
            let (slot, loading, id) = (self.streaming.clone(), self.loading.clone(), m.id.clone());
            let spawned = std::thread::Builder::new()
                .name("ifa-dictation-live-load".into())
                .spawn(move || {
                    let m = ifa_voice::stt_model(&id).expect("from the catalog");
                    match Streaming::new(m, &paths, threads()) {
                        Ok(s) => *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, s)),
                        Err(e) => log::warn!("live dictation model {id} not loaded: {e}"),
                    }
                    loading.store(false, std::sync::atomic::Ordering::Release);
                });
            if spawned.is_err() {
                self.loading
                    .store(false, std::sync::atomic::Ordering::Release);
            }
            None
        }
        fn end(&self) -> Receiver<Result<Vec<f32>, VoiceError>> {
            match self.hub() {
                Some(hub) => hub.dictation_end(),
                None => crossbeam_channel::bounded(1).1,
            }
        }
        fn cancel(&self) {
            if let Some(hub) = self.hub() {
                hub.dictation_cancel();
            }
        }
        fn band(&self, ev: Value) {
            crate::band::band_show(&self.app, ev);
        }
        fn earcon(&self, kind: Earcon) {
            if let Some(hub) = self.hub() {
                hub.chime(ifa_voice::earcon(kind, SAMPLE_RATE));
            }
        }
        fn front_app(&self) -> Option<String> {
            let front = ifa_screen::default_windows().frontmost().ok()??;
            front
                .bundle_id
                .or(Some(front.name))
                .filter(|s| !s.is_empty())
        }
        fn paste(&self, text: &str) -> PasteOutcome {
            self.paste.paste(text, PasteOpts::default())
        }
        fn copy(&self, text: &str) -> Result<(), String> {
            self.paste.copy(text)
        }
        fn polish(&self, req: &PolishRequest<'_>, deadline: Duration) -> Option<String> {
            let supervisor = self.app.try_state::<Supervisor>()?;
            let call = supervisor.call("dictation.polish", req.params());
            let r = tauri::async_runtime::block_on(tokio::time::timeout(deadline, call));
            match r {
                Ok(Ok(v)) if v.get("fallback") == Some(&Value::Bool(false)) => {
                    v.get("text").and_then(Value::as_str).map(str::to_owned)
                }
                Ok(Ok(_)) => None,
                Ok(Err(e)) => {
                    log::info!("dictation clean-up failed: {e}");
                    None
                }
                Err(_) => {
                    log::info!("dictation clean-up late");
                    None
                }
            }
        }
        fn record_stats(&self, words: u64, seconds: f64, app: Option<&str>) {
            let Some(path) = &self.stats else { return };
            let _one = self.stats_lock.lock().unwrap_or_else(|e| e.into_inner());
            // A corrupt file is left alone (never overwritten blindly).
            match Stats::load(path) {
                Ok(mut stats) => {
                    let day = local_day(crate::system_events::now_ms());
                    stats.record(words, seconds, &day);
                    if let Some(app) = app {
                        stats.record_app(words, &day, app);
                    }
                    if let Err(e) = stats.save(path) {
                        log::warn!("dictation stats not saved: {e}");
                    }
                }
                Err(e) => log::warn!("dictation stats unreadable: {e}"),
            }
        }
        fn set_repaste(&self, on: bool) {
            let Ok(shortcut) = crate::agent::parse_shortcut(REPASTE_SHORTCUT) else {
                return;
            };
            let gs = self.app.global_shortcut();
            if !on {
                let _ = gs.unregister(shortcut);
                return;
            }
            if gs.is_registered(shortcut) {
                return;
            }
            let handler =
                |app: &AppHandle,
                 _: &tauri_plugin_global_shortcut::Shortcut,
                 ev: tauri_plugin_global_shortcut::ShortcutEvent| {
                    if ev.state == ShortcutState::Pressed {
                        if let Some(s) = app.try_state::<DictationService>() {
                            s.repaste_last();
                        }
                    }
                };
            if let Err(e) = gs.on_shortcut(shortcut, handler) {
                log::info!("re-paste shortcut not registered: {e}");
            }
        }
    }

    /// The model chosen in « Transcription » when installed, else Parakeet from the pack, else the
    /// first verified whisper ([`pick_asr`]); each loaded on the first dictation and freed after
    /// [`IDLE_UNLOAD`]. A chosen model that fails to load falls back the same way.
    pub struct AppAsr {
        paths: ModelPaths,
        library: Option<(String, Box<dyn TimedTranscriber>)>,
        parakeet: Option<Parakeet>,
        whisper: Option<Stt>,
    }

    fn models_paths(app: &AppHandle) -> ModelPaths {
        let dir = app
            .path()
            .app_data_dir()
            .map(|d| crate::voice::models_dir(&d))
            .unwrap_or_default();
        ModelPaths { dir }
    }

    /// (Apple Silicon, physical cores), read once.
    fn hardware() -> (bool, u32) {
        static HW: std::sync::OnceLock<(bool, u32)> = std::sync::OnceLock::new();
        *HW.get_or_init(|| {
            let hw = ifa_platform::default_hardware().probe();
            (hw.apple_silicon, hw.physical_cores)
        })
    }

    fn lang_of(lang: &str) -> Lang {
        match lang {
            "en" => Lang::En,
            "fr" => Lang::Fr,
            _ => Lang::Auto,
        }
    }

    struct Live(StreamingSession);

    impl LiveText for Live {
        fn push(&mut self, pcm: &[f32]) -> String {
            self.0.push(pcm)
        }
    }

    impl AppAsr {
        pub fn new(app: &AppHandle) -> Self {
            Self {
                paths: models_paths(app),
                library: None,
                parakeet: None,
                whisper: None,
            }
        }

        fn fallback(&mut self, pcm: &[f32], lang: Lang) -> Result<Vec<TimedWord>, AsrError> {
            let failed = asr_error;
            let pack = self.paths.parakeet().iter().all(|p| p.is_file());
            if pick_asr(None, &|_| false, pack) == AsrPick::Pack {
                let paths = &self.paths;
                let words = self
                    .parakeet
                    .get_or_insert_with(|| Parakeet::new(paths, threads()))
                    .transcribe_timed(pcm, lang)
                    .map_err(failed)?;
                log::info!("dictation: transcribed by Parakeet (pack)");
                return Ok(words);
            }
            if self.whisper.is_none() {
                let size = *verified_whispers(&self.paths)
                    .map_err(failed)?
                    .first()
                    .ok_or(AsrError::NoModel)?;
                self.whisper = Some(Stt::new(&self.paths, size, threads()));
            }
            let words = self
                .whisper
                .as_mut()
                .expect("set above")
                .transcribe_timed(pcm, lang)
                .map_err(failed)?;
            log::info!("dictation: transcribed by whisper");
            Ok(words)
        }
    }

    /// A missing or refused model file is « no model » (the band says where to download one).
    fn asr_error(e: VoiceError) -> AsrError {
        match e {
            VoiceError::ModelMissing(_) | VoiceError::InvalidModel(_) => AsrError::NoModel,
            e => AsrError::Failed(e.to_string()),
        }
    }

    fn threads() -> u32 {
        std::thread::available_parallelism()
            .map(|n| n.get().saturating_sub(1).clamp(1, 4) as u32)
            .unwrap_or(2)
    }

    impl Recognizer for AppAsr {
        fn text(
            &mut self,
            pcm: &[f32],
            lang: &str,
            model: Option<&str>,
        ) -> Result<String, AsrError> {
            let lang = lang_of(lang);
            let paths = self.paths.clone();
            let installed = |m: &ifa_voice::SttModel| m.paths(&paths).iter().all(|p| p.is_file());
            let mut words = None;
            let pick = pick_asr(model, &installed, false);
            if let (Some(chosen), AsrPick::Whisper) = (model, pick) {
                log::info!("dictation model {chosen} not installed here, default model used");
            }
            if let AsrPick::Library(id) = pick {
                if self.library.as_ref().is_none_or(|(have, _)| have != id) {
                    let m = ifa_voice::stt_model(id).expect("picked from the catalog");
                    self.library = Some((id.to_owned(), timed_transcriber(m, &paths, threads())));
                }
                let (_, asr) = self.library.as_mut().expect("set above");
                match asr.transcribe_timed(pcm, lang) {
                    Ok(w) => {
                        log::info!("dictation: transcribed by {id}");
                        words = Some(w);
                    }
                    Err(e) => {
                        log::warn!("dictation model {id} unusable, default model used: {e}");
                        self.library = None;
                    }
                }
            }
            let mut words = match words {
                Some(w) => w,
                None => self.fallback(pcm, lang)?,
            };
            let text = words
                .iter()
                .map(|w| w.text.trim())
                .filter(|w| !w.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            // The caller keeps the text zeroized; the words are wiped here.
            for w in &mut words {
                zeroize::Zeroize::zeroize(&mut w.text);
            }
            Ok(text)
        }

        fn unload_if_idle(&mut self, idle: Duration) {
            if let Some((_, l)) = &mut self.library {
                l.unload_if_idle(idle);
            }
            if let Some(p) = &mut self.parakeet {
                p.unload_if_idle(idle);
            }
            if let Some(w) = &mut self.whisper {
                TimedTranscriber::unload_if_idle(w, idle);
            }
        }
    }
}

#[cfg(test)]
mod tests;
