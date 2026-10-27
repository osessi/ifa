//! Mot d'éveil : correspondance du début de phrase, `TranscriptWake`, squelette `OwwWake`.
//!
//! Les tests `#[ignore]` exigent les modèles (whisper base et small, ou openWakeWord et ONNX
//! Runtime) : `IFA_MODELS_DIR=... cargo test -p ifa-voice --test wake -- --ignored`.

use ifa_voice::wake::{
    pause_rule, priming_noise, OnnxClassifier, OwwEmbedder, OwwEmbedding, OwwFeatures,
    WakeClassifier, MAX_COMMAND_CHARS, OWW_CHUNK, OWW_EMBEDDING_DIM, OWW_THRESHOLD,
    OWW_WARMUP_CHUNKS, OWW_WINDOW,
};
use ifa_voice::{
    after_wake_word, contains_stop, init_onnx, match_prefix, pinned_sha256, sha256_file,
    wake_detector, AudioSource, Lang, ModelPaths, OwwWake, Segment, Transcriber, TranscriptWake,
    VoiceError, WakeDetector, WakeMatch, WakeModel, WakeWords, WavSource, FRAME, WAKE_PROMPT,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn wav_pcm(name: &str) -> Vec<f32> {
    let mut source = WavSource::open(fixture(name)).expect("fixture WAV");
    let mut pcm = Vec::new();
    while let Some(frame) = source.next_frame().expect("trame") {
        pcm.extend_from_slice(&frame);
    }
    pcm
}

fn models_dir() -> Option<ModelPaths> {
    match std::env::var_os("IFA_MODELS_DIR") {
        Some(dir) => Some(ModelPaths {
            dir: PathBuf::from(dir),
        }),
        None => {
            eprintln!("IFA_MODELS_DIR non défini : test ignoré (voir README, section « Modèles »)");
            None
        }
    }
}

fn segment(pcm: Vec<f32>) -> Segment {
    Segment::whole(pcm, false)
}

fn wake(command: &str) -> WakeMatch {
    WakeMatch::Wake {
        command: command.to_string(),
    }
}

// --- correspondance du début de phrase -------------------------------------------------------

#[test]
fn matcher_accepts_variants() {
    let cases = [
        ("Ifa, ouvre mes documents.", "ouvre mes documents."),
        ("Ifa ouvre mes documents.", "ouvre mes documents."),
        ("IFA, lance la musique", "lance la musique"),
        ("Hé Fa ouvre le navigateur", "ouvre le navigateur"),
        ("Hé Fa, qu'elle aurait-il ?", "qu'elle aurait-il ?"),
        ("hey fa, quelle heure est-il ?", "quelle heure est-il ?"),
        ("He fa, ouvre", "ouvre"),
        ("Eh fa, ouvre", "ouvre"),
        ("Et fa, mets de la musique", "mets de la musique"),
        // Sorties réelles de whisper sur les fixtures (« Ifa, … »).
        ("I fa, ouvre mes deux piments.", "ouvre mes deux piments."),
        (
            "I fa. Envoie un message à pause.",
            "Envoie un message à pause.",
        ),
        ("Y Fa, quel heure est-il ?", "quel heure est-il ?"),
        ("Yfa qu'elle aurait-il ?", "qu'elle aurait-il ?"),
        ("  « Ifa »  — ouvre  ", "ouvre"),
        // Other spellings of « Ifa » whisper writes (accents and case folded).
        ("Ifà, quelle heure est-il ?", "quelle heure est-il ?"),
        ("IFA. Quelle heure est-il ?", "Quelle heure est-il ?"),
        ("If a, ouvre mes documents.", "ouvre mes documents."),
        ("Ifah, ouvre mes documents.", "ouvre mes documents."),
        ("Hifa, ouvre", "ouvre"),
        ("Iffa ouvre", "ouvre"),
        // « Il fa » only with a pause mark and three words or more after it.
        ("Il fa, quelle heure est-il ?", "quelle heure est-il ?"),
        ("Il fa. Ouvre mes documents.", "Ouvre mes documents."),
        ("Hé Ifa, ouvre", "ouvre"),
        ("Hey Ifa ouvre", "ouvre"),
        // Mot d'éveil seul : commande vide.
        ("Ifa.", ""),
        ("Hé Fa !", ""),
    ];
    for (text, command) in cases {
        assert_eq!(match_prefix(text, false), wake(command), "« {text} »");
    }
}

#[test]
fn matcher_rejects_ordinary_french() {
    for text in [
        "il fait beau",
        "Il fait beau aujourd'hui.",
        "en fait",
        "En fait, je ne sais pas.",
        "café",
        "Un café, s'il te plaît.",
        "effacer",
        "Efface tout.",
        "y a du monde",
        "Y a quelqu'un ?",
        "ça va",
        "Ça va, merci.",
        "vas-y",
        "Va s'top",
        "Va voir ailleurs.",
        "Va stopper la musique.",
        "Vaste programme.",
        "I faut partir.",
        "Y faire attention.",
        "Il fa",
        "Il fa.",
        "Il fa beau.",
        "Il fa beau, non ?",
        "Euh, il fait beau.",
        "Oh, il fa",
        "Ah bon ?",
        "Ok, merci.",
        "Euh euh euh Ifa, ouvre",
        // Interjections before the wake word are not skipped (the word-rate check counts
        // from the wake word).
        "Euh, Ifa, quelle heure est-il ?",
        "Oh Ifa, ouvre",
        "Il fa, euh.",
        "Il fa, ouvre.",
        "Il fa, plus tard",
        "Effacer If a",
        "Et fais ça.",
        "Et face à la mer.",
        "Et alors ?",
        "Hé, fais attention.",
        "Effectivement.",
        "Fastoche.",
        "Fa dièse.",
        "Ifade",
        "Stopper.",
        // Le mot d'éveil ailleurs qu'en tête ne compte pas.
        "Bonjour, je m'appelle Ifa.",
        "Dis Ifa, ouvre",
        // Sorties réelles de whisper sur les fixtures sans mot d'éveil reconnu.
        "Réformé de la musique.",
        "Réformer de la musique",
        "Il est 15h30, tu as reçu.",
        "Je suis en train de faire un tour de l'élection.",
        "*Rouhé, rire*",
        "",
        "  ...  ",
    ] {
        for speaking in [false, true] {
            assert_eq!(
                match_prefix(text, speaking),
                WakeMatch::None,
                "« {text} » (parole : {speaking})"
            );
        }
    }
}

#[test]
fn matcher_recognizes_stop() {
    for text in [
        "Fa stop",
        "Fa, stop.",
        "fa stop !",
        "Ifa, stop",
        "Hé Fa, stop.",
        "Y Fa, stop",
        // Sorties réelles de whisper sur « Fa, stop » (amorce d'éveil).
        "Vastop",
        "Vastob.",
        "Vastopes.",
        "va stop",
        "Fastop",
        // Interruption suivie d'un reste (écho mal annulé, par exemple).
        "Fa, stop. Il est quinze heures.",
    ] {
        for speaking in [false, true] {
            assert_eq!(
                match_prefix(text, speaking),
                WakeMatch::Stop,
                "« {text} » (parole : {speaking})"
            );
        }
    }
}

#[test]
fn bare_stop_only_while_speaking() {
    for text in ["stop", "Stop.", "Stop, stop !", "STOP"] {
        assert_eq!(match_prefix(text, true), WakeMatch::Stop, "« {text} »");
        assert_eq!(match_prefix(text, false), WakeMatch::None, "« {text} »");
    }
    // « stop » en tête, suivi d'autres mots : interruption aussi (en mode parole seulement).
    for text in ["Stop, attends une seconde", "Stop la musique"] {
        assert_eq!(match_prefix(text, true), WakeMatch::Stop, "« {text} »");
        assert_eq!(match_prefix(text, false), WakeMatch::None, "« {text} »");
    }
    // Mot entier : « stoppe » ne compte pas.
    assert_eq!(match_prefix("Stoppe tout", true), WakeMatch::None);
}

#[test]
fn speaking_mode_only_looks_for_stop() {
    // Pendant la parole d'Ifa, seul l'arrêt compte (le moteur n'évalue rien d'autre).
    assert_eq!(
        match_prefix("Ifa, ouvre mes documents", true),
        WakeMatch::None
    );
    assert_eq!(match_prefix("Hé Fa", true), WakeMatch::None);
}

#[test]
fn echoed_prompt_counts_as_empty() {
    // Sur un quasi-silence, whisper peut recopier l'amorce.
    // Recopie entière ou partielle (début de l'amorce, au moins 3 mots).
    for text in [
        WAKE_PROMPT,
        "Ifa, hé fa, fa stop",
        "ifa hé fa fa stop",
        "Ifa. Hé Fa.",
        "Ifa. Hé Fa. Fa",
    ] {
        for speaking in [false, true] {
            assert_eq!(match_prefix(text, speaking), WakeMatch::None, "« {text} »");
        }
    }
    // Le mot d'éveil seul n'est pas une recopie.
    assert_eq!(match_prefix("Ifa.", false), wake(""));
    // Amorce recopiée en tête, puis la vraie phrase : l'amorce est ignorée.
    assert_eq!(
        match_prefix("Ifa. Hé Fa. Fa, stop. Ifa, ouvre mes documents.", false),
        wake("ouvre mes documents.")
    );
    assert_eq!(
        match_prefix("Ifa. Hé Fa. Fa, stop. Il fait beau.", false),
        WakeMatch::None
    );
}

#[test]
fn matcher_folds_diacritics() {
    for text in [
        "Ifà, ouvre",
        "Ifá, ouvre",
        "Hè Fa, ouvre",
        "Hê fà ouvre",
        "ÏFA ouvre",
    ] {
        assert_eq!(match_prefix(text, false), wake("ouvre"), "« {text} »");
    }
    assert_eq!(match_prefix("Fà, stöp", false), WakeMatch::Stop);
    // Alias sans accent : il reçoit les variantes de « hé fa ».
    let words = WakeWords {
        primary: "ifa".into(),
        aliases: vec!["He Fa".into()],
    };
    assert_eq!(words.match_prefix("Hey fa, ouvre", false), wake("ouvre"));
    assert_eq!(words.match_prefix("Hé Fa, ouvre", false), wake("ouvre"));
}

#[test]
fn wake_words_are_configurable() {
    let words = WakeWords::default();
    assert_eq!(words.primary, "ifa");
    assert_eq!(words.aliases, vec!["hé fa".to_string()]);

    let custom = WakeWords {
        primary: "Ama".into(),
        aliases: vec!["dis Ama".into()],
    };
    assert_eq!(custom.match_prefix("Ama, ouvre", false), wake("ouvre"));
    assert_eq!(custom.match_prefix("Dis ama ouvre", false), wake("ouvre"));
    // Les variantes de transcription d'« Ifa » ne s'appliquent qu'à « Ifa ».
    assert_eq!(custom.match_prefix("Ifa, ouvre", false), WakeMatch::None);
    assert_eq!(custom.match_prefix("Y fa, ouvre", false), WakeMatch::None);
    // « Fa, stop » reste l'interruption.
    assert_eq!(custom.match_prefix("Fa, stop", false), WakeMatch::Stop);
    assert_eq!(custom.match_prefix("Ama, stop", false), WakeMatch::Stop);
}

// --- TranscriptWake (transcripteurs factices) ------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Call {
    samples: usize,
    lang: Lang,
    prompt: Option<String>,
}

/// Transcripteur factice : mémorise les appels et renvoie `reply`.
#[derive(Clone)]
struct FakeStt {
    calls: Arc<Mutex<Vec<Call>>>,
    reply: Arc<Mutex<Result<String, VoiceError>>>,
    unloads: Arc<Mutex<Vec<Duration>>>,
}

impl FakeStt {
    fn new(reply: &str) -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            reply: Arc::new(Mutex::new(Ok(reply.to_string()))),
            unloads: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    fn reply(&self, reply: &str) {
        *self.reply.lock().unwrap() = Ok(reply.to_string());
    }
}

impl Transcriber for FakeStt {
    fn transcribe(
        &mut self,
        pcm: &[f32],
        lang: Lang,
        prompt: Option<&str>,
    ) -> Result<String, VoiceError> {
        self.calls.lock().unwrap().push(Call {
            samples: pcm.len(),
            lang,
            prompt: prompt.map(str::to_string),
        });
        self.reply.lock().unwrap().clone()
    }

    fn unload_if_idle(&mut self, idle: Duration) {
        self.unloads.lock().unwrap().push(idle);
    }
}

fn transcript_wake(detect: &FakeStt, command: &FakeStt) -> TranscriptWake {
    TranscriptWake::new(
        Box::new(detect.clone()),
        Box::new(command.clone()),
        WakeWords::default(),
    )
}

#[test]
fn transcript_wake_detects_on_2s_then_transcribes_the_whole_segment() {
    let detect = FakeStt::new("Hé Fa, ouvre mes deux piments.");
    let command = FakeStt::new("Ifa, ouvre mes documents.");
    let mut wake_detector = transcript_wake(&detect, &command);
    let seg = segment(vec![0.1; 16_000 * 5]);
    assert_eq!(
        wake_detector.check(&seg).unwrap(),
        wake("ouvre mes documents.")
    );
    let prompt = Some(WAKE_PROMPT.to_string());
    assert_eq!(
        detect.calls(),
        vec![Call {
            samples: 32_000,
            lang: Lang::Fr,
            prompt: prompt.clone()
        }],
        "détection sur les 2 premières secondes"
    );
    assert_eq!(
        command.calls(),
        vec![Call {
            samples: 80_000,
            lang: Lang::Fr,
            prompt
        }],
        "commande sur le segment entier"
    );
}

#[test]
fn transcript_wake_short_segment_is_detected_whole() {
    let detect = FakeStt::new("Ifa");
    let command = FakeStt::new("Ifa.");
    let mut wake_detector = transcript_wake(&detect, &command);
    assert_eq!(
        wake_detector.check(&segment(vec![0.1; 12_000])).unwrap(),
        wake("")
    );
    assert_eq!(detect.calls()[0].samples, 12_000);
    assert_eq!(command.calls()[0].samples, 12_000);
}

#[test]
fn transcript_wake_requires_the_command_pass_to_confirm() {
    // La passe rapide a cru entendre le mot d'éveil, la passe précise non : rien.
    // Mesuré : « If I go there tomorrow. » → base « Ifa, goûter tomorot. », small « Il fait
    // goûter tomorot. ».
    for (heard, reply) in [
        ("Ifa, goûter tomorot.", "Il fait goûter tomorot."),
        ("Hé Fa, mets de la musique", "Réformer de la musique"),
        ("Ifa, ouvre", ""),
        ("Ifa, ouvre", WAKE_PROMPT),
        ("Ifa, ouvre", "Ifa. Hé Fa."),
    ] {
        let detect = FakeStt::new(heard);
        let command = FakeStt::new(reply);
        let mut wake_detector = transcript_wake(&detect, &command);
        assert_eq!(
            wake_detector
                .check(&segment(vec![0.1; 16_000 * 2]))
                .unwrap(),
            WakeMatch::None,
            "« {heard} » / « {reply} »"
        );
        assert_eq!(command.calls().len(), 1);
    }
    // Confirmé, mot d'éveil seul : commande vide.
    let detect = FakeStt::new("Hé Fa");
    let command = FakeStt::new("Ifa.");
    let mut wake_detector = transcript_wake(&detect, &command);
    assert_eq!(
        wake_detector
            .check(&segment(vec![0.1; 16_000 * 2]))
            .unwrap(),
        wake("")
    );
}

#[test]
fn command_length_is_capped() {
    let long = format!("Ifa, {}", "ouvre le dossier ".repeat(60));
    let detect = FakeStt::new("Ifa");
    let command = FakeStt::new(&long);
    let mut wake_detector = transcript_wake(&detect, &command);
    let WakeMatch::Wake { command } = wake_detector.check(&segment(vec![0.1; 16_000])).unwrap()
    else {
        panic!("éveil attendu");
    };
    assert!(
        command.chars().count() <= MAX_COMMAND_CHARS,
        "{}",
        command.len()
    );
    assert!(command.starts_with("ouvre le dossier"));
    assert!(!command.ends_with(' '));
}

#[test]
fn transcript_wake_no_wake_skips_command_transcription() {
    let detect = FakeStt::new("Il fait beau.");
    let command = FakeStt::new("Ifa, ouvre");
    let mut wake_detector = transcript_wake(&detect, &command);
    let seg = segment(vec![0.1; 16_000 * 3]);
    assert_eq!(wake_detector.check(&seg).unwrap(), WakeMatch::None);
    detect.reply("Vastop");
    assert_eq!(wake_detector.check(&seg).unwrap(), WakeMatch::Stop);
    assert!(command.calls().is_empty(), "pas de seconde transcription");
}

#[test]
fn transcript_wake_speaking_mode() {
    let detect = FakeStt::new("Stop.");
    let command = FakeStt::new("Ifa, ouvre");
    let mut wake_detector = transcript_wake(&detect, &command);
    let seg = segment(vec![0.1; 16_000]);
    assert_eq!(wake_detector.check(&seg).unwrap(), WakeMatch::None);
    wake_detector.set_speaking(true);
    assert_eq!(wake_detector.check(&seg).unwrap(), WakeMatch::Stop);
    detect.reply("Ifa, ouvre mes documents");
    assert_eq!(wake_detector.check(&seg).unwrap(), WakeMatch::None);
    wake_detector.set_speaking(false);
    assert_eq!(wake_detector.check(&seg).unwrap(), wake("ouvre"));
    assert_eq!(
        command.calls().len(),
        1,
        "commande transcrite hors parole seulement"
    );
}

#[test]
fn transcript_wake_empty_segment_is_none() {
    let detect = FakeStt::new("Ifa");
    let command = FakeStt::new("Ifa");
    let mut wake_detector = transcript_wake(&detect, &command);
    assert_eq!(
        wake_detector.check(&segment(Vec::new())).unwrap(),
        WakeMatch::None
    );
    assert!(detect.calls().is_empty());
}

#[test]
fn transcript_wake_propagates_errors() {
    let detect = FakeStt::new("");
    let command = FakeStt::new("");
    *detect.reply.lock().unwrap() = Err(VoiceError::Stt("panne".into()));
    let mut wake_detector = transcript_wake(&detect, &command);
    let seg = segment(vec![0.1; 16_000]);
    assert_eq!(
        wake_detector.check(&seg).unwrap_err(),
        VoiceError::Stt("panne".into())
    );
    detect.reply("Ifa, ouvre");
    *command.reply.lock().unwrap() = Err(VoiceError::Stt("panne 2".into()));
    assert_eq!(
        wake_detector.check(&seg).unwrap_err(),
        VoiceError::Stt("panne 2".into())
    );
}

fn assert_send<T: Send + ?Sized>() {}

#[test]
fn detectors_are_send() {
    // Le moteur (tâche 9) déplace le détecteur sur son propre fil.
    assert_send::<TranscriptWake>();
    assert_send::<OwwWake>();
    assert_send::<Box<dyn WakeDetector>>();
}

// --- OwwWake (fake models) -------------------------------------------------------------------

/// Value of every embedding of the fake primed window (below every fake classifier's
/// threshold, and never the mean of a test chunk).
const PRIMED: f32 = 0.0625;

/// Fake features: a chunk's embedding repeats its mean value; the primed window is
/// [`PRIMED`].
#[derive(Clone, Default)]
struct FakeFeatures {
    pushes: Arc<Mutex<usize>>,
    resets: Arc<Mutex<usize>>,
    /// Pushes (counted from 1) that fail.
    fail: Vec<usize>,
}

impl OwwFeatures for FakeFeatures {
    fn reset(&mut self) {
        *self.resets.lock().unwrap() += 1;
    }

    fn push(&mut self, chunk: &[f32]) -> Result<OwwEmbedding, VoiceError> {
        assert_eq!(chunk.len(), OWW_CHUNK);
        let mut pushes = self.pushes.lock().unwrap();
        *pushes += 1;
        if self.fail.contains(&pushes) {
            return Err(VoiceError::Onnx("fake failure".into()));
        }
        let mean = chunk.iter().sum::<f32>() / chunk.len() as f32;
        Ok([mean; OWW_EMBEDDING_DIM])
    }

    fn primed_window(&self) -> [OwwEmbedding; OWW_WINDOW] {
        [[PRIMED; OWW_EMBEDDING_DIM]; OWW_WINDOW]
    }
}

#[derive(Clone, Copy)]
enum Rule {
    /// Share of the window's embeddings whose value has this sign (> 0.25 in absolute value).
    Share(f32),
    Constant(f32),
    /// Value of the last embedding, times this factor.
    Last(f32),
}

/// Fake classifier: records the first value of each embedding of every window it scores.
#[derive(Clone)]
struct FakeClassifier {
    rule: Rule,
    threshold: f32,
    windows: Arc<Mutex<Vec<Vec<f32>>>>,
}

impl FakeClassifier {
    fn new(rule: Rule) -> Self {
        Self::with_threshold(rule, OWW_THRESHOLD)
    }

    fn with_threshold(rule: Rule, threshold: f32) -> Self {
        Self {
            rule,
            threshold,
            windows: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn calls(&self) -> usize {
        self.windows.lock().unwrap().len()
    }

    fn windows(&self) -> Vec<Vec<f32>> {
        self.windows.lock().unwrap().clone()
    }
}

impl WakeClassifier for FakeClassifier {
    fn score(&mut self, window: &[OwwEmbedding]) -> Result<f32, VoiceError> {
        assert_eq!(window.len(), OWW_WINDOW);
        self.windows
            .lock()
            .unwrap()
            .push(window.iter().map(|e| e[0]).collect());
        Ok(match self.rule {
            Rule::Share(sign) => {
                window.iter().filter(|e| e[0] * sign > 0.25).count() as f32 / window.len() as f32
            }
            Rule::Constant(v) => v,
            Rule::Last(factor) => window[OWW_WINDOW - 1][0] * factor,
        })
    }

    fn threshold(&self) -> f32 {
        self.threshold
    }
}

struct OwwProbe {
    features: FakeFeatures,
    wake: FakeClassifier,
    detector: OwwWake,
}

fn oww_probe_with(wake: Rule, stop: Rule) -> OwwProbe {
    oww_probe_from(FakeFeatures::default(), wake, stop)
}

fn oww_probe_from(features: FakeFeatures, wake: Rule, stop: Rule) -> OwwProbe {
    let wake = FakeClassifier::new(wake);
    let detector = OwwWake::new(
        Box::new(features.clone()),
        vec![Box::new(wake.clone())],
        Box::new(FakeClassifier::new(stop)),
    );
    OwwProbe {
        features,
        wake,
        detector,
    }
}

fn oww_probe() -> OwwProbe {
    oww_probe_with(Rule::Share(1.0), Rule::Share(-1.0))
}

/// Feeds `pcm` in frames of 512 samples, like the engine.
fn feed(detector: &mut OwwWake, pcm: &[f32]) {
    for frame in pcm.chunks(FRAME) {
        detector.feed(frame).expect("feed");
    }
}

/// Segment of `pcm` starting at stream sample `start`, all of it speech.
fn segment_at(start: usize, pcm: &[f32]) -> Segment {
    Segment {
        start_sample: start as u64,
        start_ms: start as u64 / 16,
        ..segment(pcm.to_vec())
    }
}

/// Segment of `pcm` starting at stream sample `start`, with speech in `speech` (samples of
/// `pcm`).
fn segment_speech(start: usize, pcm: &[f32], speech: std::ops::Range<usize>) -> Segment {
    Segment {
        speech_start: speech.start,
        speech_end: speech.end,
        ..segment_at(start, pcm)
    }
}

/// `seconds` of constant signal `value`, after 1 s of silence.
fn signal(value: f32, seconds: f32) -> Vec<f32> {
    let mut pcm = vec![0.0; 16_000];
    pcm.extend(std::iter::repeat_n(value, (seconds * 16_000.0) as usize));
    pcm
}

/// Feeds `pcm` as a whole stream and checks it as one segment, all of it speech.
fn check_stream(p: &mut OwwProbe, pcm: &[f32]) -> WakeMatch {
    feed(&mut p.detector, pcm);
    p.detector.check(&segment_at(0, pcm)).unwrap()
}

fn bare_wake() -> WakeMatch {
    wake("")
}

#[test]
fn oww_wake_scores_every_chunk() {
    let mut p = oww_probe();
    let pcm = signal(0.5, 2.0);
    feed(&mut p.detector, &pcm);
    let peaks = p.detector.peaks(&segment_at(0, &pcm)).unwrap();
    assert_eq!(peaks.wake[0].score, 1.0);
    // 3 s = 37 chunks of 80 ms (the pending half chunk is not scored yet).
    assert_eq!(*p.features.pushes.lock().unwrap(), 37);
    assert_eq!(
        *p.features.resets.lock().unwrap(),
        1,
        "reset at stream start only"
    );
    // Every chunk after the warm-up is scored (the window starts full).
    assert_eq!(p.wake.calls(), 37 - OWW_WARMUP_CHUNKS);
    // 2 s of speech after the peak: never a wake word alone.
    assert_eq!(
        p.detector.check(&segment_at(0, &pcm)).unwrap(),
        WakeMatch::None
    );
}

#[test]
fn oww_wake_stop_and_silence() {
    let mut p = oww_probe();
    p.detector.set_speaking(true);
    assert_eq!(check_stream(&mut p, &signal(-0.5, 1.5)), WakeMatch::Stop);
    let mut p = oww_probe();
    assert_eq!(check_stream(&mut p, &signal(0.0, 2.0)), WakeMatch::None);
    // Too short to fill half a window: nothing.
    let mut p = oww_probe();
    assert_eq!(check_stream(&mut p, &signal(0.5, 0.4)), WakeMatch::None);
}

#[test]
fn oww_wake_speaking_mode_only_decides_stop() {
    let mut p = oww_probe_with(Rule::Last(1.0), Rule::Share(-1.0));
    p.detector.set_speaking(true);
    let pcm = isolated_word();
    feed(&mut p.detector, &pcm);
    assert_eq!(
        p.detector.check(&isolated_segment(&pcm)).unwrap(),
        WakeMatch::None
    );
    assert!(p.wake.calls() > 0, "scores follow the stream in every mode");
    let stop = signal(-0.5, 2.0);
    feed(&mut p.detector, &stop);
    assert_eq!(
        p.detector.check(&segment_at(pcm.len(), &stop)).unwrap(),
        WakeMatch::Stop
    );
}

#[test]
fn first_five_scores_ignored() {
    let mut p = oww_probe_with(Rule::Constant(1.0), Rule::Constant(0.0));
    let pcm = vec![0.0; OWW_WARMUP_CHUNKS * OWW_CHUNK];
    assert_eq!(check_stream(&mut p, &pcm), WakeMatch::None);
    let peaks = p.detector.peaks(&segment_at(0, &pcm)).unwrap();
    assert_eq!(
        (peaks.wake[0].score, peaks.chunks),
        (0.0, OWW_WARMUP_CHUNKS)
    );
    assert_eq!(p.wake.calls(), 0, "warm-up chunks are not scored");
    // The sixth chunk of the stream is scored.
    feed(&mut p.detector, &[0.0; OWW_CHUNK]);
    let pcm = vec![0.0; (OWW_WARMUP_CHUNKS + 1) * OWW_CHUNK];
    assert_eq!(p.detector.check(&segment_at(0, &pcm)).unwrap(), bare_wake());
}

#[test]
fn warmup_once_per_stream() {
    let mut p = oww_probe_with(Rule::Constant(1.0), Rule::Constant(0.0));
    let first = vec![0.0; 48_000];
    feed(&mut p.detector, &first);
    // A second segment of the same stream, from its very first chunk: no score forced to 0.
    let second = vec![0.0; 16_000];
    feed(&mut p.detector, &second);
    let seg = segment_at(first.len(), &second[..2 * OWW_CHUNK]);
    let peaks = p.detector.peaks(&seg).unwrap();
    // Chunks ending in ]48 000, 48 000 + 2 560 + 3 840].
    assert_eq!(peaks.chunks, 5);
    assert_eq!(peaks.wake[0].score, 1.0);
    // First chunk on a tie, ending 640 samples into the segment (stream grid).
    assert_eq!(peaks.wake[0].end, 640);
    assert_eq!(p.detector.check(&seg).unwrap(), bare_wake());
    assert_eq!(*p.features.resets.lock().unwrap(), 1);
    // A new stream warms up again.
    p.detector.start_stream();
    assert_eq!(*p.features.resets.lock().unwrap(), 2);
    let third = vec![0.0; OWW_WARMUP_CHUNKS * OWW_CHUNK];
    feed(&mut p.detector, &third);
    let peaks = p
        .detector
        .peaks(&segment_at(first.len() + second.len(), &third))
        .unwrap();
    assert_eq!(
        (peaks.wake[0].score, peaks.chunks),
        (0.0, OWW_WARMUP_CHUNKS)
    );
}

#[test]
fn state_continuous_across_segments() {
    // 1 s silence, 1 s "word", 1 s silence, 1.5 s "word", 0.5 s silence.
    let mut pcm = signal(0.5, 1.0);
    pcm.extend(signal(0.5, 1.5));
    pcm.extend(vec![0.0; 8_000]);
    let first = (11_200, 36_800);
    let second = (43_200, pcm.len());
    let seg = |(a, b): (usize, usize)| segment_at(a, &pcm[a..b]);

    // One stream over all the audio, segments checked afterwards.
    let mut whole = oww_probe();
    feed(&mut whole.detector, &pcm);
    let whole_results = [
        whole.detector.check(&seg(first)).unwrap(),
        whole.detector.check(&seg(second)).unwrap(),
    ];
    let whole_peaks = whole.detector.peaks(&seg(second)).unwrap();

    // Engine order: each segment checked as soon as it is fed, nothing reset in between.
    let mut live = oww_probe();
    feed(&mut live.detector, &pcm[..first.1]);
    let first_result = live.detector.check(&seg(first)).unwrap();
    feed(&mut live.detector, &pcm[first.1..]);
    let live_results = [first_result, live.detector.check(&seg(second)).unwrap()];

    assert_eq!(live_results, whole_results);
    assert_eq!(live.detector.peaks(&seg(second)).unwrap(), whole_peaks);
    assert_eq!(whole_peaks.wake[0].score, 1.0);
    assert_eq!(live.wake.windows(), whole.wake.windows());
    assert_eq!(*live.features.resets.lock().unwrap(), 1);
    assert_eq!(*live.features.pushes.lock().unwrap(), pcm.len() / OWW_CHUNK);
    // From the 16th chunk on, every window holds real audio only: the priming is gone and
    // never comes back between segments.
    let windows = live.wake.windows();
    assert!(windows[OWW_WINDOW - 1 - OWW_WARMUP_CHUNKS..]
        .iter()
        .flatten()
        .all(|&v| v != PRIMED));
}

#[test]
fn trailing_chunk_scored() {
    let mut p = oww_probe_with(Rule::Last(1.0), Rule::Constant(0.0));
    // The "word" is in the last 600 samples of a stopped stream.
    let mut pcm = vec![0.0; 20 * OWW_CHUNK];
    pcm.extend(vec![2.0; 600]);
    let start = 19_200;
    let seg = segment_speech(start, &pcm[start..], 6_400..7_000);
    feed(&mut p.detector, &pcm);
    assert_eq!(
        p.detector.check(&seg).unwrap(),
        WakeMatch::None,
        "partial chunk pending"
    );
    p.detector.end_stream().unwrap();
    assert_eq!(p.detector.check(&seg).unwrap(), bare_wake());
    let peaks = p.detector.peaks(&seg).unwrap();
    // Padded with zeros: mean 2 × 600 / 1280.
    assert!(
        (peaks.wake[0].score - 2.0 * 600.0 / 1280.0).abs() < 1e-6,
        "{peaks:?}"
    );
    assert_eq!(peaks.wake[0].end, 21 * OWW_CHUNK - start);
    assert_eq!(*p.features.pushes.lock().unwrap(), 21);
    // Nothing left to score.
    p.detector.end_stream().unwrap();
    assert_eq!(*p.features.pushes.lock().unwrap(), 21);
}

#[test]
fn window_primed_on_reset() {
    let mut p = oww_probe_with(Rule::Constant(0.0), Rule::Constant(0.0));
    let expected = |v: f32| {
        let mut w = vec![PRIMED; OWW_WINDOW - OWW_WARMUP_CHUNKS - 1];
        w.extend(vec![v; OWW_WARMUP_CHUNKS + 1]);
        w
    };
    feed(
        &mut p.detector,
        &[0.25; (OWW_WARMUP_CHUNKS + 1) * OWW_CHUNK],
    );
    // First scored window: the primed embeddings, then the stream's 6 chunks.
    assert_eq!(p.wake.windows(), vec![expected(0.25)]);
    // A new stream (half a chunk pending is dropped) starts from the priming again.
    feed(&mut p.detector, &[0.5; 640]);
    p.detector.start_stream();
    feed(
        &mut p.detector,
        &[0.75; (OWW_WARMUP_CHUNKS + 1) * OWW_CHUNK],
    );
    assert_eq!(p.wake.windows()[1], expected(0.75));
    assert_eq!(*p.features.resets.lock().unwrap(), 2);
}

#[test]
fn feature_error_keeps_the_window() {
    let features = FakeFeatures {
        fail: vec![8],
        ..FakeFeatures::default()
    };
    let mut p = oww_probe_from(features, Rule::Last(1.0), Rule::Constant(0.0));
    let pcm = steps(12);
    let errors = pcm
        .chunks(OWW_CHUNK)
        .filter(|chunk| p.detector.feed(chunk).is_err())
        .count();
    assert_eq!(errors, 1);
    let windows = p.wake.windows();
    // Chunks 5..=11 scored, except chunk 7 (failed).
    assert_eq!(windows.len(), 6);
    assert!(windows.iter().all(|w| w.len() == OWW_WINDOW));
    // The last window ends with chunks 6, 8, 9, 10, 11: chunk 7 is missing, nothing else.
    let tail: Vec<f32> = windows.last().unwrap()[OWW_WINDOW - 5..].to_vec();
    let expected = [0.06, 0.08, 0.09, 0.10, 0.11];
    assert!(
        tail.iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-5),
        "{tail:?}"
    );
    let peaks = p.detector.peaks(&segment_at(0, &pcm)).unwrap();
    assert_eq!(peaks.chunks, 11);
    assert!((peaks.wake[0].score - 0.11).abs() < 1e-5);
}

#[test]
fn repeated_feature_errors_are_reported_once() {
    let features = FakeFeatures {
        fail: vec![3, 4, 5, 6, 7, 8, 11],
        ..FakeFeatures::default()
    };
    let mut p = oww_probe_from(features, Rule::Constant(0.0), Rule::Constant(0.0));
    let failed: Vec<usize> = steps(12)
        .chunks(OWW_CHUNK)
        .enumerate()
        .filter(|(_, chunk)| p.detector.feed(chunk).is_err())
        .map(|(k, _)| k + 1)
        .collect();
    // The first failure of each run (a success in between reports the next one again).
    assert_eq!(failed, vec![3, 11]);
}

#[test]
fn feed_after_end_stream_starts_a_new_stream() {
    let mut p = oww_probe_with(Rule::Constant(1.0), Rule::Constant(0.0));
    let first = vec![0.0; 10 * OWW_CHUNK + 304];
    feed(&mut p.detector, &first);
    p.detector.end_stream().unwrap();
    assert_eq!(*p.features.resets.lock().unwrap(), 1);
    let second = vec![0.0; OWW_WARMUP_CHUNKS * OWW_CHUNK];
    feed(&mut p.detector, &second);
    assert_eq!(*p.features.resets.lock().unwrap(), 2);
    // The new stream's grid starts where it starts (13 104) and warms up again: its 5 chunks
    // after the end of the first stream's padded chunk (14 080) all score 0.
    let offset = 11 * OWW_CHUNK - first.len();
    let peaks = p
        .detector
        .peaks(&segment_at(11 * OWW_CHUNK, &second[offset..]))
        .unwrap();
    assert_eq!(
        (peaks.wake[0].score, peaks.chunks),
        (0.0, OWW_WARMUP_CHUNKS)
    );
}

#[test]
fn evicted_scores_are_an_error() {
    let mut p = oww_probe();
    let pcm = vec![0.0; 300 * OWW_CHUNK];
    feed(&mut p.detector, &pcm);
    let err = p
        .detector
        .peaks(&segment_at(0, &pcm[..OWW_CHUNK]))
        .expect_err("scores evicted");
    assert!(matches!(err, VoiceError::Audio(_)), "{err:?}");
    // The last 20 s are still there.
    let start = pcm.len() - 15 * 16_000;
    assert!(p.detector.peaks(&segment_at(start, &pcm[start..])).is_ok());
}

/// `n` chunks, chunk `k` at the constant value `k / 100`.
fn steps(n: usize) -> Vec<f32> {
    (0..n)
        .flat_map(|k| std::iter::repeat_n(k as f32 / 100.0, OWW_CHUNK))
        .collect()
}

#[test]
fn peaks_follow_the_shared_chunk_rule() {
    let mut p = oww_probe_with(Rule::Last(1.0), Rule::Constant(0.0));
    // Chunk k holds k / 100: its score is k / 100 (from the sixth chunk on).
    let pcm = steps(30);
    feed(&mut p.detector, &pcm);
    // a = 4 800 (inside chunk 3), b = a + speech_end = 11 200: chunks ending in
    // ]4 800, 15 040], k = 3..=10.
    let seg = segment_at(4_800, &pcm[4_800..11_200]);
    let peaks = p.detector.peaks(&seg).unwrap();
    assert_eq!(peaks.chunks, 8);
    assert!((peaks.wake[0].score - 0.10).abs() < 1e-5, "{peaks:?}");
    assert_eq!(peaks.wake[0].end, 11 * OWW_CHUNK - 4_800);
    // A chunk ending exactly at a is not counted; one ending exactly at b + 240 ms is.
    let seg = segment_at(5_120, &pcm[5_120..(14_080 - 3_840)]);
    let peaks = p.detector.peaks(&seg).unwrap();
    assert_eq!(peaks.chunks, 7, "k = 4..=10");
    assert_eq!(peaks.wake[0].end, 14_080 - 5_120);
    // b is the end of speech, not of the segment (its closing silence is not counted).
    let seg = segment_speech(5_120, &pcm[5_120..20_000], 0..(14_080 - 3_840 - 5_120));
    assert_eq!(p.detector.peaks(&seg).unwrap().chunks, 7);
}

#[test]
fn segment_beyond_fed_stream_is_an_error() {
    let mut p = oww_probe();
    feed(&mut p.detector, &[0.0; 4_000]);
    let err = p
        .detector
        .check(&segment_at(0, &[0.0; 4_096]))
        .expect_err("not fed yet");
    assert!(matches!(err, VoiceError::Audio(_)), "{err:?}");
}

#[test]
fn priming_noise_is_pinned() {
    // Same values as `ifa_ww.features.priming_noise` (tools/wakeword/tests/test_features.py).
    let noise = priming_noise();
    assert_eq!(noise.len(), 64_000);
    assert!(noise
        .iter()
        .all(|v| v.fract() == 0.0 && (-1000.0..1000.0).contains(v)));
    assert_eq!(noise[..5], [-179.0, 226.0, -748.0, -598.0, 710.0]);
    assert_eq!(noise.iter().map(|&v| v as i64).sum::<i64>(), -6896);
    assert_eq!(noise.iter().copied().fold(f32::MAX, f32::min), -1000.0);
    assert_eq!(noise.iter().copied().fold(f32::MIN, f32::max), 999.0);
}

// --- pause rule (fake models) ---------------------------------------------------------------

/// 3 s of stream, silent except chunk 25 (samples 32 000..33 280) at 0.9: with
/// `Rule::Last(1.0)`, the peak is that chunk (score 0.9, stream end 33 280).
fn isolated_word() -> Vec<f32> {
    let mut pcm = vec![0.0; 48_000];
    pcm[32_000..33_280].fill(0.9);
    pcm
}

/// Segment from 28 800 (pre-roll) to the end of the stream; `peak_end` = 4 480.
const ISOLATED_START: usize = 28_800;
const ISOLATED_PEAK_END: usize = 33_280 - ISOLATED_START;

fn isolated_speech(pcm: &[f32], speech: std::ops::Range<usize>) -> Segment {
    segment_speech(ISOLATED_START, &pcm[ISOLATED_START..], speech)
}

/// Speech from 100 ms into the segment to 1 000 samples after the peak.
fn isolated_segment(pcm: &[f32]) -> Segment {
    isolated_speech(pcm, 1_600..ISOLATED_PEAK_END + 1_000)
}

fn pause_probe() -> (OwwProbe, Vec<f32>) {
    let mut p = oww_probe_with(Rule::Last(1.0), Rule::Constant(0.0));
    let pcm = isolated_word();
    feed(&mut p.detector, &pcm);
    (p, pcm)
}

#[test]
fn wake_accepts_isolated() {
    let (mut p, pcm) = pause_probe();
    let peaks = p.detector.peaks(&isolated_segment(&pcm)).unwrap();
    assert_eq!(peaks.wake[0].end, ISOLATED_PEAK_END);
    assert_eq!(
        p.detector.check(&isolated_segment(&pcm)).unwrap(),
        bare_wake(),
        "empty command: it comes in the follow-up window"
    );
    // Speech ending exactly 240 ms after the peak chunk: still isolated.
    let seg = isolated_speech(&pcm, 1_600..ISOLATED_PEAK_END + 3_840);
    assert_eq!(p.detector.check(&seg).unwrap(), bare_wake());
}

#[test]
fn wake_requires_pause() {
    let (mut p, pcm) = pause_probe();
    // Speech continues 500 ms after the peak chunk (« Ifa, ouvre… » in one breath).
    let seg = isolated_speech(&pcm, 1_600..ISOLATED_PEAK_END + 8_000);
    assert_eq!(p.detector.check(&seg).unwrap(), WakeMatch::None);
    let seg = isolated_speech(&pcm, 1_600..ISOLATED_PEAK_END + 3_841);
    assert_eq!(p.detector.check(&seg).unwrap(), WakeMatch::None);
    assert!(pause_rule(4_480, 0, 4_480 + 3_840));
    assert!(!pause_rule(4_480, 0, 4_480 + 3_841));
}

#[test]
fn wake_rejects_long_lead() {
    let (mut p, pcm) = pause_probe();
    // More than 1 s of speech before the end of the peak chunk (« … consulter Ifa »).
    let seg = segment_speech(12_800, &pcm[12_800..], 4_479..21_480);
    assert_eq!(p.detector.peaks(&seg).unwrap().wake[0].end, 20_480);
    assert_eq!(p.detector.check(&seg).unwrap(), WakeMatch::None);
    let seg = segment_speech(12_800, &pcm[12_800..], 4_480..21_480);
    assert_eq!(p.detector.check(&seg).unwrap(), bare_wake());
}

#[test]
fn truncated_segment_never_wakes() {
    let (mut p, pcm) = pause_probe();
    let seg = Segment {
        truncated: true,
        ..isolated_segment(&pcm)
    };
    assert_eq!(p.detector.check(&seg).unwrap(), WakeMatch::None);
}

#[test]
fn stop_ignores_pause_rule() {
    let mut p = oww_probe_with(Rule::Constant(0.0), Rule::Last(1.0));
    let pcm = isolated_word();
    feed(&mut p.detector, &pcm);
    // Speech goes on for a long time on both sides of the stop peak: still a stop while
    // speaking, even truncated.
    let seg = Segment {
        truncated: true,
        ..segment_at(0, &pcm)
    };
    p.detector.set_speaking(true);
    assert_eq!(p.detector.check(&seg).unwrap(), WakeMatch::Stop);
}

#[test]
fn stop_model_never_hides_a_wake_in_normal_mode() {
    // Both models fire on the isolated « Ifa »: outside speaking mode the stop model is ignored.
    let mut p = oww_probe_with(Rule::Last(1.0), Rule::Last(1.0));
    let pcm = isolated_word();
    feed(&mut p.detector, &pcm);
    assert_eq!(
        p.detector.check(&isolated_segment(&pcm)).unwrap(),
        bare_wake()
    );
    // A stop hit alone, outside speaking mode: nothing.
    let mut p = oww_probe_with(Rule::Constant(0.0), Rule::Last(1.0));
    feed(&mut p.detector, &pcm);
    assert_eq!(
        p.detector.check(&isolated_segment(&pcm)).unwrap(),
        WakeMatch::None
    );
}

#[test]
fn each_wake_model_has_its_own_threshold() {
    let detector = |thresholds: [f32; 2]| {
        let mut detector = OwwWake::new(
            Box::new(FakeFeatures::default()),
            vec![
                // Peak 0.9 against its threshold, and 0.45 (0.9 × 0.5) against its own.
                Box::new(FakeClassifier::with_threshold(
                    Rule::Last(1.0),
                    thresholds[0],
                )),
                Box::new(FakeClassifier::with_threshold(
                    Rule::Last(0.5),
                    thresholds[1],
                )),
            ],
            Box::new(FakeClassifier::new(Rule::Constant(0.0))),
        );
        let pcm = isolated_word();
        feed(&mut detector, &pcm);
        let seg = isolated_segment(&pcm);
        let peaks = detector.peaks(&seg).unwrap();
        assert_eq!(peaks.wake.len(), 2);
        (detector.check(&seg).unwrap(), peaks)
    };
    assert_eq!(detector([0.95, 0.5]).0, WakeMatch::None);
    assert_eq!(detector([0.95, 0.4]).0, bare_wake(), "second model wakes");
    assert_eq!(detector([0.85, 0.5]).0, bare_wake(), "first model wakes");
    let peaks = detector([0.95, 0.5]).1;
    assert!((peaks.wake[0].score - 0.9).abs() < 1e-4, "{peaks:?}");
    assert!((peaks.wake[1].score - 0.45).abs() < 1e-4);
}

#[test]
fn oww_wake_runs_before_the_voiceprint() {
    let p = oww_probe();
    assert!(p.detector.before_speaker());
    let (detect, command) = (FakeStt::new(""), FakeStt::new(""));
    assert!(!transcript_wake(&detect, &command).before_speaker());
}

// --- model loading (no ONNX Runtime needed) --------------------------------------------------

/// Fresh empty folder under the system temp folder.
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ifa-wake-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn oww_models_missing_are_typed_errors() {
    let paths = ModelPaths {
        dir: PathBuf::from("/nonexistent-ifa-models"),
    };
    let err = OwwEmbedder::new(&paths).err().expect("erreur attendue");
    assert!(matches!(err, VoiceError::ModelMissing(_)), "{err:?}");
    let err = OnnxClassifier::new(&paths.dir.join("ifa.onnx"), WakeModel::Ifa, "00")
        .err()
        .expect("erreur attendue");
    assert!(matches!(err, VoiceError::ModelMissing(_)), "{err:?}");
    let err = OnnxClassifier::pinned(&paths, WakeModel::Ifa)
        .err()
        .expect("erreur attendue");
    assert!(matches!(err, VoiceError::ModelMissing(_)), "{err:?}");
}

#[test]
fn classifier_with_another_sha256_is_refused() {
    let path = fixture("oww_tiny_classifier.onnx");
    let wrong = "0".repeat(64);
    let err = OnnxClassifier::new(&path, WakeModel::Ifa, &wrong)
        .err()
        .expect("refused");
    assert!(matches!(err, VoiceError::InvalidModel(_)), "{err:?}");
}

#[test]
fn unpinned_wake_model_is_refused() {
    // No wake-word model is pinned in scripts/models.json yet: any file is refused.
    let dir = temp_dir("unpinned");
    std::fs::copy(
        fixture("oww_tiny_classifier.onnx"),
        dir.join(WakeModel::Ifa.file()),
    )
    .unwrap();
    let paths = ModelPaths { dir: dir.clone() };
    let err = OnnxClassifier::pinned(&paths, WakeModel::Ifa)
        .err()
        .expect("refused");
    assert!(matches!(err, VoiceError::InvalidModel(_)), "{err:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn feature_models_must_match_their_pins() {
    let dir = temp_dir("features");
    std::fs::write(dir.join("melspectrogram.onnx"), b"not the pinned model").unwrap();
    std::fs::write(dir.join("embedding_model.onnx"), b"not the pinned model").unwrap();
    let err = OwwEmbedder::new(&ModelPaths { dir: dir.clone() })
        .err()
        .expect("refused");
    assert!(matches!(err, VoiceError::InvalidModel(_)), "{err:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn feature_model_pins_come_from_models_json() {
    assert_eq!(
        pinned_sha256("melspectrogram.onnx"),
        Some("ba2b0e0f8b7b875369a2c89cb13360ff53bac436f2895cced9f479fa65eb176f")
    );
    assert_eq!(
        pinned_sha256("embedding_model.onnx"),
        Some("70d164290c1d095d1d4ee149bc5e00543250a7316b59f31d056cff7bd3075c1f")
    );
    assert_eq!(pinned_sha256(WakeModel::Ifa.file()), None);
}

// --- modèles réels ---------------------------------------------------------------------------

/// Sorties mesurées (whisper base sur 2 s puis small sur le segment, amorce d'éveil, Mac
/// Intel, processeur seul). « Hé Fa, mets de la musique » (cmd_3) est entendu « Réformé de la
/// musique » : « Hé Fa » n'est pas fiable par transcription et viendra du modèle de l'étape 2b.
#[test]
#[ignore = "exige ggml-base.bin et ggml-small-q5_1.bin (IFA_MODELS_DIR)"]
fn owner_cmd_triggers_wake() {
    let Some(paths) = models_dir() else { return };
    let mut detector = TranscriptWake::with_models(&paths, 8, WakeWords::default());
    let cases = [
        ("owner_ifa_cmd_1.wav", wake("ouvre mes documents.")),
        ("owner_ifa_cmd_2.wav", wake("quel heure est-il ?")),
        ("owner_ifa_cmd_3.wav", WakeMatch::None),
        ("owner_ifa_cmd_4.wav", wake("quel temps fait-il demain?")),
        ("owner_fa_stop.wav", WakeMatch::Stop),
        // Le détecteur ne vérifie pas le locuteur (c'est le rôle de l'empreinte).
        ("other_ifa_cmd_1.wav", wake("ouvre mes documents.")),
        ("other_ifa_cmd_2.wav", wake("envoie un message à Paul.")),
        ("ifa_speech_ref.wav", WakeMatch::None),
        ("owner_enroll_30s.wav", WakeMatch::None),
        ("silence_5s.wav", WakeMatch::None),
        ("noise_fan_10s.wav", WakeMatch::None),
    ];
    for (name, expected) in cases {
        let got = detector.check(&segment(wav_pcm(name))).unwrap();
        eprintln!("{name} : {got:?}");
        assert_eq!(got, expected, "{name}");
    }
    detector.set_speaking(true);
    for (name, expected) in [
        ("owner_fa_stop.wav", WakeMatch::Stop),
        ("owner_ifa_cmd_1.wav", WakeMatch::None),
        ("ifa_speech_ref.wav", WakeMatch::None),
    ] {
        let got = detector.check(&segment(wav_pcm(name))).unwrap();
        eprintln!("{name} (parole) : {got:?}");
        assert_eq!(got, expected, "{name} (parole)");
    }
}

#[test]
#[ignore = "exige melspectrogram.onnx, embedding_model.onnx (étape 2b) et ONNX Runtime (IFA_MODELS_DIR)"]
fn oww_embedder_streams_one_embedding_per_chunk() {
    let Some(paths) = models_dir() else { return };
    // Les modèles openWakeWord ne sont listés dans scripts/models.json qu'à partir de l'étape 2b.
    if !paths.mel().exists() || !paths.oww_embedding().exists() {
        eprintln!("modèles openWakeWord absents (ajoutés à l'étape 2b) : test ignoré");
        return;
    }
    init_onnx(&paths.onnxruntime_dylib()).expect("init ONNX Runtime");
    let mut embedder = OwwEmbedder::new(&paths).expect("openWakeWord");
    assert!(matches!(
        embedder.push(&[0.0; 100]),
        Err(VoiceError::Audio(_))
    ));
    let pcm = wav_pcm("owner_ifa_cmd_1.wav");
    let mut embeddings = Vec::new();
    for chunk in pcm.as_chunks::<OWW_CHUNK>().0 {
        let emb = embedder.push(chunk).expect("embedding");
        assert!(emb.iter().all(|v| v.is_finite()));
        embeddings.push(emb);
    }
    assert_eq!(embeddings.len(), pcm.len() / OWW_CHUNK);
    let (first, last) = (&embeddings[0], &embeddings[embeddings.len() - 1]);
    assert_ne!(first, last, "les embeddings suivent le signal");
    // Après remise à zéro, le même début redonne le même embedding.
    embedder.reset();
    let again = embedder.push(&pcm[..OWW_CHUNK]).expect("embedding");
    assert_eq!(&again, first);
}

/// Models folder with the openWakeWord feature models, ONNX Runtime loaded.
fn oww_models() -> Option<ModelPaths> {
    let paths = models_dir()?;
    if !paths.mel().exists() || !paths.oww_embedding().exists() {
        eprintln!("openWakeWord feature models missing (node scripts/fetch-models.mjs): skipped");
        return None;
    }
    init_onnx(&paths.onnxruntime_dylib()).expect("init ONNX Runtime");
    Some(paths)
}

/// Exact samples of a 16-bit WAV fixture (`WavSource` pads the last frame to 512).
fn wav_exact(name: &str) -> Vec<f32> {
    let mut reader = hound::WavReader::open(fixture(name)).expect("fixture WAV");
    reader
        .samples::<i16>()
        .map(|s| f32::from(s.expect("sample")) / 32768.0)
        .collect()
}

fn json_fixture(name: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(fixture(name)).expect("JSON fixture");
    serde_json::from_str(&text).expect("valid JSON")
}

/// The JSON fixture's `key` is the SHA-256 of fixture `file`: otherwise the fixture is stale.
fn assert_fresh(json: &serde_json::Value, key: &str, file: &str) {
    assert_eq!(
        json[key].as_str(),
        Some(sha256_file(&fixture(file)).unwrap().as_str()),
        "stale fixture: {file} changed since the parity fixtures were generated; rerun \
         scripts/gen-oww-fixtures.py (see tests/fixtures/README.md)"
    );
}

fn floats(value: &serde_json::Value) -> Vec<f32> {
    value
        .as_array()
        .expect("array")
        .iter()
        .map(|v| v.as_f64().expect("number") as f32)
        .collect()
}

fn max_diff<'a>(a: impl IntoIterator<Item = &'a f32>, b: impl IntoIterator<Item = &'a f32>) -> f32 {
    a.into_iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f32::max)
}

/// Streamed embeddings of `owner_ifa_cmd_1.wav` = those of the Python reference
/// (`ifa_ww.features.Embedder.stream`, `scripts/gen-oww-fixtures.py`), final partial chunk
/// padded with zeros; same primed window.
#[test]
#[ignore = "requires melspectrogram.onnx, embedding_model.onnx and ONNX Runtime (IFA_MODELS_DIR)"]
fn embedder_matches_python_golden() {
    let Some(paths) = oww_models() else { return };
    let golden = json_fixture("oww_golden_owner_ifa_cmd_1.json");
    assert_fresh(&golden, "sha256_wav", "owner_ifa_cmd_1.wav");
    assert_eq!(golden["priming"], "xorshift32:0x1FA");
    assert_eq!(golden["chunk"], OWW_CHUNK);
    let mut embedder = OwwEmbedder::new(&paths).expect("openWakeWord");

    let primed: Vec<Vec<f32>> = golden["primed_window"]
        .as_array()
        .unwrap()
        .iter()
        .map(floats)
        .collect();
    assert_eq!(primed.len(), OWW_WINDOW);
    let diff = max_diff(
        primed.iter().flatten(),
        embedder.primed_window().iter().flatten(),
    );
    eprintln!("primed window: max difference {diff:e}");
    assert!(diff <= 1e-4, "primed window: {diff}");

    let expected: Vec<Vec<f32>> = golden["embeddings"]
        .as_array()
        .unwrap()
        .iter()
        .map(floats)
        .collect();
    let pcm = wav_exact("owner_ifa_cmd_1.wav");
    let got: Vec<OwwEmbedding> = pcm
        .chunks(OWW_CHUNK)
        .map(|chunk| {
            let mut chunk = chunk.to_vec();
            chunk.resize(OWW_CHUNK, 0.0);
            embedder.push(&chunk).expect("embedding")
        })
        .collect();
    assert_eq!(got.len(), expected.len());
    assert_eq!(got.len(), pcm.len().div_ceil(OWW_CHUNK));
    for (k, (g, e)) in got.iter().zip(&expected).enumerate() {
        let diff = max_diff(g, e);
        assert!(diff <= 1e-4, "embedding {k}: {diff}");
    }
    let diff = max_diff(got.iter().flatten(), expected.iter().flatten());
    eprintln!("{} embeddings: max difference {diff:e}", got.len());
}

/// Wraps a classifier and records every score.
struct Recording {
    inner: OnnxClassifier,
    scores: Arc<Mutex<Vec<f32>>>,
}

impl WakeClassifier for Recording {
    fn score(&mut self, window: &[OwwEmbedding]) -> Result<f32, VoiceError> {
        let score = self.inner.score(window)?;
        self.scores.lock().unwrap().push(score);
        Ok(score)
    }

    fn threshold(&self) -> f32 {
        self.inner.threshold()
    }
}

/// A test classifier fixture loaded into `slot`, pinned to its own SHA-256.
fn load_test_classifier(name: &str, slot: WakeModel) -> Result<OnnxClassifier, VoiceError> {
    let path = fixture(name);
    OnnxClassifier::new(&path, slot, &sha256_file(&path)?)
}

fn tiny_classifier() -> OnnxClassifier {
    load_test_classifier("oww_tiny_classifier.onnx", WakeModel::Ifa).expect("tiny classifier")
}

/// `OwwWake` over a stream = the Python reference (`evaluate.scores_stream`), with the tiny
/// test classifier: primed window, 5 warm-up scores at 0, final partial chunk scored.
#[test]
#[ignore = "requires melspectrogram.onnx, embedding_model.onnx and ONNX Runtime (IFA_MODELS_DIR)"]
fn oww_wake_matches_python_scores() {
    let Some(paths) = oww_models() else { return };
    let reference = json_fixture("oww_tiny_scores_owner_ifa_cmd_1.json");
    assert_fresh(&reference, "sha256_wav", "owner_ifa_cmd_1.wav");
    assert_fresh(&reference, "sha256_model", "oww_tiny_classifier.onnx");
    assert_eq!(reference["warmup_chunks"], OWW_WARMUP_CHUNKS);
    let expected = floats(&reference["scores"]);
    assert!(expected[..OWW_WARMUP_CHUNKS].iter().all(|&s| s == 0.0));

    let scores = Arc::new(Mutex::new(Vec::new()));
    let mut detector = OwwWake::new(
        Box::new(OwwEmbedder::new(&paths).expect("openWakeWord")),
        vec![Box::new(Recording {
            inner: tiny_classifier(),
            scores: scores.clone(),
        })],
        Box::new(tiny_classifier()),
    );
    let pcm = wav_exact("owner_ifa_cmd_1.wav");
    feed(&mut detector, &pcm);
    detector.end_stream().unwrap();

    let got = scores.lock().unwrap().clone();
    assert_eq!(got.len(), expected.len() - OWW_WARMUP_CHUNKS);
    let diff = max_diff(&got, &expected[OWW_WARMUP_CHUNKS..]);
    eprintln!("{} scores: max difference {diff:e}", got.len());
    assert!(diff <= 1e-4, "{diff}");
    // Every chunk of the stream counts for a segment covering it.
    let peaks = detector.peaks(&segment_at(0, &pcm)).unwrap();
    assert_eq!(peaks.chunks, expected.len());
    let max = expected.iter().copied().fold(0.0, f32::max);
    assert!(
        (peaks.wake[0].score - max).abs() <= 1e-4,
        "{peaks:?} vs {max}"
    );
}

/// ONNX Runtime only, for the metadata checks of [`OnnxClassifier`].
fn onnx_runtime() -> bool {
    let Some(paths) = models_dir() else {
        return false;
    };
    init_onnx(&paths.onnxruntime_dylib()).expect("init ONNX Runtime");
    true
}

#[test]
#[ignore = "requires ONNX Runtime (IFA_MODELS_DIR)"]
fn classifier_threshold_from_metadata() {
    if !onnx_runtime() {
        return;
    }
    // `ifa.threshold` 0.55 in the fixture, not the 0.5 default.
    assert_eq!(tiny_classifier().threshold(), 0.55);
}

#[test]
#[ignore = "requires ONNX Runtime (IFA_MODELS_DIR)"]
fn classifier_contract_violations_are_refused() {
    if !onnx_runtime() {
        return;
    }
    for (name, slot, why) in [
        ("oww_test_no_meta.onnx", WakeModel::Ifa, "no ifa.* metadata"),
        (
            "oww_tiny_classifier.onnx",
            WakeModel::FaStop,
            "ifa.model of another slot",
        ),
        (
            "oww_tiny_classifier.onnx",
            WakeModel::HeFa,
            "ifa.model of another slot",
        ),
        (
            "oww_test_bad_threshold.onnx",
            WakeModel::Ifa,
            "ifa.threshold 1.5",
        ),
        (
            "oww_test_bad_shape.onnx",
            WakeModel::Ifa,
            "input [1, 16, 32]",
        ),
    ] {
        let err = load_test_classifier(name, slot).err().expect(why);
        eprintln!("{name} as {slot:?}: {err}");
        assert!(matches!(err, VoiceError::InvalidModel(_)), "{why}: {err:?}");
    }
}

/// The app's detector is `OwwWake` once the trained models are shipped (fetched and pinned).
/// Fails while they are not (step 2b Task 8), as soon as `IFA_MODELS_DIR` is set.
#[test]
#[ignore = "requires the step 2b wake models and ONNX Runtime (IFA_MODELS_DIR)"]
fn real_models_wake_on_fixture() {
    let Some(paths) = oww_models() else { return };
    let (detect, command) = (FakeStt::new(""), FakeStt::new(""));
    let fallback = Box::new(transcript_wake(&detect, &command));
    let (mut detector, error) = wake_detector(&paths, &WakeWords::default(), fallback);
    assert!(error.is_none(), "{error:?}");
    assert!(
        detector.before_speaker(),
        "trained models not shipped: transcript detector"
    );
    // « Ifa », 500 ms of silence: the wake word alone, heard on the stream.
    let pcm = wav_exact("owner_ifa_pause_cmd.wav");
    for frame in pcm.chunks(FRAME) {
        detector.feed(frame).unwrap();
    }
    let ifa_end = 16_000;
    let seg = Segment {
        speech_end: 9_600,
        speech_start: 1_600,
        ..Segment::whole(pcm[..ifa_end].to_vec(), false)
    };
    assert_eq!(detector.check(&seg).unwrap(), wake(""));
}

/// CPU cost of the continuous feed: mel + embedding + 3 classifiers on every chunk. Run alone
/// (`--test-threads=1`): the whole process is measured.
#[cfg(unix)]
#[test]
#[ignore = "requires melspectrogram.onnx, embedding_model.onnx and ONNX Runtime (IFA_MODELS_DIR)"]
fn oww_stream_cpu_cost() {
    fn process_cpu() -> Duration {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: `usage` is a valid buffer of the right size, filled by getrusage.
        let usage = unsafe {
            assert_eq!(libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()), 0);
            usage.assume_init()
        };
        let tv = |t: libc::timeval| {
            Duration::from_secs(t.tv_sec as u64) + Duration::from_micros(t.tv_usec as u64)
        };
        tv(usage.ru_utime) + tv(usage.ru_stime)
    }

    let Some(paths) = oww_models() else { return };
    let classifiers: Vec<Box<dyn WakeClassifier>> =
        vec![Box::new(tiny_classifier()), Box::new(tiny_classifier())];
    let mut detector = OwwWake::new(
        Box::new(OwwEmbedder::new(&paths).expect("openWakeWord")),
        classifiers,
        Box::new(tiny_classifier()),
    );
    let mut pcm = wav_pcm("noise_fan_10s.wav");
    pcm.extend(wav_pcm("owner_enroll_30s.wav"));
    pcm.extend(wav_pcm("silence_5s.wav"));
    let audio = Duration::from_secs_f64(pcm.len() as f64 / 16_000.0);
    let (cpu, wall) = (process_cpu(), std::time::Instant::now());
    feed(&mut detector, &pcm);
    let (cpu, wall) = (process_cpu() - cpu, wall.elapsed());
    let chunks = pcm.len() / OWW_CHUNK;
    eprintln!(
        "{:.1} s of audio, {chunks} chunks: {:.2} ms CPU per chunk ({:.2} ms wall), {:.2} % of one core",
        audio.as_secs_f64(),
        cpu.as_secs_f64() * 1000.0 / chunks as f64,
        wall.as_secs_f64() * 1000.0 / chunks as f64,
        100.0 * cpu.as_secs_f64() / audio.as_secs_f64()
    );
    let share = cpu.as_secs_f64() / audio.as_secs_f64();
    assert!(
        share < 0.03,
        "CPU budget: {:.2} % of one core ≥ 3 %",
        100.0 * share
    );
}

#[test]
fn transcript_wake_unloads_both_models_when_idle() {
    let (detect, command) = (FakeStt::new(""), FakeStt::new(""));
    let mut detector = transcript_wake(&detect, &command);
    detector.unload_if_idle(Duration::from_secs(120));
    assert_eq!(
        *detect.unloads.lock().unwrap(),
        vec![Duration::from_secs(120)]
    );
    assert_eq!(
        *command.unloads.lock().unwrap(),
        vec![Duration::from_secs(120)]
    );
}

#[test]
fn after_wake_word_keeps_only_what_follows_the_first_wake_word() {
    assert_eq!(
        after_wake_word("Efface Ifa, mes documents."),
        Some("mes documents.".into())
    );
    assert_eq!(
        after_wake_word("Ifa, ouvre mes documents"),
        Some("ouvre mes documents".into())
    );
    assert_eq!(
        after_wake_word("Bon, hé Fa, la musique"),
        Some("la musique".into())
    );
    assert_eq!(
        after_wake_word("Ifa ? Ifa, la météo"),
        Some("Ifa, la météo".into())
    );
    assert_eq!(after_wake_word("Efface mes documents."), None);
    assert_eq!(after_wake_word("il fait beau"), None);
    // The echoed prompt is not a wake word.
    assert_eq!(
        after_wake_word("Ifa. Hé Fa. Fa, stop. Ifa, la météo"),
        Some("la météo".into())
    );
}

#[test]
fn contains_stop_finds_the_stop_vocabulary_anywhere() {
    for text in [
        "Stop.",
        "Je ne vais pas m'arrêter, stop ou encore ?",
        "Le panneau stop est rouge.",
        "Fa, stop",
        "Il a dit vastop hier.",
        "Ifa stop",
        "STOP !",
    ] {
        assert!(contains_stop(text), "{text}");
    }
    for text in [
        "Il est quinze heures trente.",
        "Arrête-toi au stopper.",
        "",
        "Les stops sont fermés.",
    ] {
        assert!(!contains_stop(text), "{text}");
    }
}
