//! Mot d'éveil : correspondance du début de phrase, `TranscriptWake`, squelette `OwwWake`.
//!
//! Les tests `#[ignore]` exigent les modèles (whisper base et small, ou openWakeWord et ONNX
//! Runtime) : `IFA_MODELS_DIR=... cargo test -p ifa-voice --test wake -- --ignored`.

use ifa_voice::wake::{
    OnnxClassifier, OwwEmbedder, OwwEmbedding, OwwFeatures, WakeClassifier, MAX_COMMAND_CHARS,
    OWW_CHUNK, OWW_EMBEDDING_DIM, OWW_WINDOW,
};
use ifa_voice::{
    contains_stop, init_onnx, match_prefix, AudioSource, Lang, ModelPaths, OwwWake, Segment,
    Transcriber, TranscriptWake, VoiceError, WakeDetector, WakeMatch, WakeWords, WavSource,
    WAKE_PROMPT,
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
    let speech_ms = pcm.len() as u64 * 1000 / 16_000;
    Segment {
        pcm,
        start_ms: 0,
        truncated: false,
        speech_ms,
    }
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

// --- OwwWake (modèles factices) --------------------------------------------------------------

/// Caractéristiques factices : l'embedding d'un morceau répète sa valeur moyenne.
#[derive(Clone, Default)]
struct FakeFeatures {
    pushes: Arc<Mutex<usize>>,
    resets: Arc<Mutex<usize>>,
}

impl OwwFeatures for FakeFeatures {
    fn reset(&mut self) {
        *self.resets.lock().unwrap() += 1;
    }

    fn push(&mut self, chunk: &[f32]) -> Result<OwwEmbedding, VoiceError> {
        assert_eq!(chunk.len(), OWW_CHUNK);
        *self.pushes.lock().unwrap() += 1;
        let mean = chunk.iter().sum::<f32>() / chunk.len() as f32;
        Ok([mean; OWW_EMBEDDING_DIM])
    }
}

/// Classifieur factice : part des embeddings de la fenêtre dont la valeur a le signe voulu
/// (> 0,25 pour l'éveil, < −0,25 pour l'arrêt).
#[derive(Clone)]
struct FakeClassifier {
    sign: f32,
    calls: Arc<Mutex<usize>>,
}

impl FakeClassifier {
    fn new(sign: f32) -> Self {
        Self {
            sign,
            calls: Arc::new(Mutex::new(0)),
        }
    }
}

impl WakeClassifier for FakeClassifier {
    fn score(&mut self, window: &[OwwEmbedding]) -> Result<f32, VoiceError> {
        assert_eq!(window.len(), OWW_WINDOW);
        *self.calls.lock().unwrap() += 1;
        let hits = window.iter().filter(|e| e[0] * self.sign > 0.25).count();
        Ok(hits as f32 / window.len() as f32)
    }
}

struct OwwProbe {
    features: FakeFeatures,
    wake: FakeClassifier,
    stop: FakeClassifier,
    command: FakeStt,
    detector: OwwWake,
}

fn oww_probe() -> OwwProbe {
    let features = FakeFeatures::default();
    let wake = FakeClassifier::new(1.0);
    let stop = FakeClassifier::new(-1.0);
    let command = FakeStt::new("Ifa, ouvre mes documents.");
    let detector = OwwWake::new(
        Box::new(features.clone()),
        vec![Box::new(wake.clone())],
        Box::new(stop.clone()),
        Box::new(command.clone()),
        WakeWords::default(),
    );
    OwwProbe {
        features,
        wake,
        stop,
        command,
        detector,
    }
}

/// `seconds` de signal constant `value`, précédées d'1 s de silence.
fn signal(value: f32, seconds: f32) -> Segment {
    let mut pcm = vec![0.0; 16_000];
    pcm.extend(std::iter::repeat_n(value, (seconds * 16_000.0) as usize));
    segment(pcm)
}

#[test]
fn oww_wake_scores_windows_and_transcribes_the_command() {
    let mut p = oww_probe();
    let seg = signal(0.5, 2.0);
    assert_eq!(
        p.detector.check(&seg).unwrap(),
        wake("ouvre mes documents.")
    );
    // 3 s = 37 morceaux de 80 ms (le reste est ignoré).
    assert_eq!(*p.features.pushes.lock().unwrap(), 37);
    assert_eq!(*p.features.resets.lock().unwrap(), 1, "état remis à zéro");
    // Une fenêtre de 16 embeddings à partir du 16e morceau.
    assert_eq!(*p.wake.calls.lock().unwrap(), 37 - OWW_WINDOW + 1);
    assert_eq!(
        p.command.calls(),
        vec![Call {
            samples: seg.pcm.len(),
            lang: Lang::Fr,
            prompt: Some(WAKE_PROMPT.to_string())
        }]
    );
}

#[test]
fn oww_wake_stop_and_silence() {
    let mut p = oww_probe();
    assert_eq!(
        p.detector.check(&signal(-0.5, 1.5)).unwrap(),
        WakeMatch::Stop
    );
    assert_eq!(
        p.detector.check(&signal(0.0, 2.0)).unwrap(),
        WakeMatch::None
    );
    // Trop bref pour dominer une fenêtre : rien.
    assert_eq!(
        p.detector.check(&signal(0.5, 0.4)).unwrap(),
        WakeMatch::None
    );
    assert!(p.command.calls().is_empty());
}

#[test]
fn oww_wake_pads_short_segments_to_one_window() {
    let mut p = oww_probe();
    // 1,2 s sans silence = 15 morceaux : complété en tête jusqu'à une fenêtre.
    let seg = segment(vec![0.5; 19_200]);
    assert_eq!(
        p.detector.check(&seg).unwrap(),
        wake("ouvre mes documents.")
    );
    assert_eq!(*p.features.pushes.lock().unwrap(), OWW_WINDOW);
    assert_eq!(*p.wake.calls.lock().unwrap(), 1);
}

#[test]
fn oww_wake_speaking_mode_only_scores_stop() {
    let mut p = oww_probe();
    p.detector.set_speaking(true);
    assert_eq!(
        p.detector.check(&signal(0.5, 2.0)).unwrap(),
        WakeMatch::None
    );
    assert_eq!(*p.wake.calls.lock().unwrap(), 0, "éveil non évalué");
    assert!(p.command.calls().is_empty());
    assert_eq!(
        p.detector.check(&signal(-0.5, 2.0)).unwrap(),
        WakeMatch::Stop
    );
    assert!(*p.stop.calls.lock().unwrap() > 0);
}

#[test]
fn oww_models_missing_are_typed_errors() {
    let paths = ModelPaths {
        dir: PathBuf::from("/nonexistent-ifa-models"),
    };
    let err = OwwEmbedder::new(&paths).err().expect("erreur attendue");
    assert!(matches!(err, VoiceError::ModelMissing(_)), "{err:?}");
    let err = OnnxClassifier::new(&paths.dir.join("ifa.onnx"))
        .err()
        .expect("erreur attendue");
    assert!(matches!(err, VoiceError::ModelMissing(_)), "{err:?}");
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
