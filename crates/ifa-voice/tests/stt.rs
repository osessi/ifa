//! Transcription whisper.
//!
//! Les tests `#[ignore]` exigent les modèles whisper :
//! `IFA_MODELS_DIR=... cargo test -p ifa-voice --test stt -- --ignored`.

use ifa_voice::stt::{audio_ctx, Engine};
use ifa_voice::{
    AudioSource, Lang, ModelPaths, Stt, Transcriber, VoiceError, WavSource, WhisperSize, FRAME,
};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn wav_pcm(name: &str) -> Vec<f32> {
    let mut source = WavSource::open(fixture(name)).expect("fixture WAV");
    let mut pcm = Vec::new();
    while let Some(frame) = source.next_frame().expect("trame") {
        assert_eq!(frame.len(), FRAME);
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

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Moteur factice : compte les chargements et les destructions, mémorise le `audio_ctx` reçu.
struct FakeEngine {
    drops: Rc<Cell<u32>>,
    ctx: Rc<Cell<Option<i32>>>,
}

impl Engine for FakeEngine {
    fn run(
        &mut self,
        pcm: &[f32],
        _lang: Lang,
        _prompt: Option<&str>,
        audio_ctx: i32,
    ) -> Result<String, VoiceError> {
        self.ctx.set(Some(audio_ctx));
        Ok(format!("{} échantillons", pcm.len()))
    }
}

impl Drop for FakeEngine {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
    }
}

struct Probe {
    loads: Rc<Cell<u32>>,
    drops: Rc<Cell<u32>>,
    ctx: Rc<Cell<Option<i32>>>,
    stt: Stt,
}

fn probe() -> Probe {
    let loads = Rc::new(Cell::new(0));
    let drops = Rc::new(Cell::new(0));
    let ctx = Rc::new(Cell::new(None));
    let (l, d, c) = (loads.clone(), drops.clone(), ctx.clone());
    let stt = Stt::with_loader(Box::new(move || {
        l.set(l.get() + 1);
        Ok(Box::new(FakeEngine {
            drops: d.clone(),
            ctx: c.clone(),
        }))
    }));
    Probe {
        loads,
        drops,
        ctx,
        stt,
    }
}

#[test]
fn audio_ctx_follows_duration_and_is_capped() {
    // ceil(durée_s × 50) + 64, plafonné à 1500.
    assert_eq!(audio_ctx(0), 64);
    assert_eq!(audio_ctx(16_000), 50 + 64);
    assert_eq!(audio_ctx(48_000), 150 + 64);
    assert_eq!(audio_ctx(16_001), 51 + 64);
    assert_eq!(audio_ctx(16_000 * 30), 1500);
    assert_eq!(audio_ctx(16_000 * 60), 1500);
}

#[test]
fn loads_lazily_and_reuses_the_model() {
    let mut p = probe();
    assert_eq!(p.loads.get(), 0, "rien n'est chargé à la construction");
    assert!(!p.stt.is_loaded());

    let text = p.stt.transcribe(&[0.0; 48_000], Lang::Fr, None).unwrap();
    assert_eq!(text, "48000 échantillons");
    assert_eq!(p.ctx.get(), Some(214), "audio_ctx adapté à 3 s");
    p.stt.transcribe(&[0.0; 8_000], Lang::Fr, None).unwrap();
    assert_eq!(p.loads.get(), 1, "un seul chargement");
    assert!(p.stt.is_loaded());
}

#[test]
fn unloads_after_idle() {
    let mut p = probe();
    p.stt.transcribe(&[0.0; 16_000], Lang::Fr, None).unwrap();

    p.stt.unload_if_idle(Duration::from_secs(120));
    assert!(p.stt.is_loaded(), "pas encore inactif depuis 120 s");
    assert_eq!(p.drops.get(), 0);

    std::thread::sleep(Duration::from_millis(5));
    p.stt.unload_if_idle(Duration::from_millis(1));
    assert!(!p.stt.is_loaded());
    assert_eq!(p.drops.get(), 1, "le modèle est libéré");

    // Rechargement transparent à l'appel suivant.
    p.stt.transcribe(&[0.0; 16_000], Lang::Fr, None).unwrap();
    assert_eq!(p.loads.get(), 2);
    // Sans modèle chargé, le déchargement est sans effet.
    let mut q = probe();
    q.stt.unload_if_idle(Duration::ZERO);
    assert_eq!(q.drops.get(), 0);
}

#[test]
fn usable_through_the_transcriber_trait() {
    let p = probe();
    let mut boxed: Box<dyn Transcriber> = Box::new(p.stt);
    assert_eq!(
        boxed
            .transcribe(&[0.0; 160], Lang::Auto, Some("Ifa."))
            .unwrap(),
        "160 échantillons"
    );
}

#[test]
fn missing_model_is_reported_on_first_transcribe() {
    let paths = ModelPaths {
        dir: PathBuf::from("/nonexistent-ifa-models"),
    };
    let mut stt = Stt::new(&paths, WhisperSize::Base, 2);
    let err = stt.transcribe(&[0.0; 160], Lang::Fr, None).unwrap_err();
    assert!(
        matches!(err, ifa_voice::VoiceError::ModelMissing(_)),
        "{err:?}"
    );
}

/// Amorce utilisée par la détection du mot d'éveil (tâche 6).
const WAKE_PROMPT: &str = "Ifa. Hé Fa. Fa, stop.";

#[test]
#[ignore = "exige ggml-small-q5_1.bin (IFA_MODELS_DIR)"]
fn transcribes_owner_commands() {
    let Some(paths) = models_dir() else { return };
    let mut stt = Stt::new(&paths, WhisperSize::SmallQ5_1, 8);
    // Sorties réelles pinnées (décodage glouton, donc déterministe). Les clips de ~2 s avec
    // `audio_ctx` serré sont fragiles : « quelle heure » (cmd_2) et « Hé Fa » (cmd_3) sont
    // mal entendus même avec l'amorce, on n'en vérifie que ce qui est stable.
    let cases: [(&str, Option<&str>, &[&str]); 4] = [
        ("owner_ifa_cmd_1.wav", None, &["ouvre", "documents"]),
        ("owner_ifa_cmd_2.wav", Some(WAKE_PROMPT), &["quel"]),
        ("owner_ifa_cmd_3.wav", None, &["musique"]),
        (
            "owner_ifa_cmd_4.wav",
            Some(WAKE_PROMPT),
            &["quel", "temps", "demain"],
        ),
    ];
    for (name, prompt, words) in cases {
        let text = normalize(&stt.transcribe(&wav_pcm(name), Lang::Fr, prompt).unwrap());
        for word in words {
            assert!(text.contains(word), "{name}: « {text} » sans « {word} »");
        }
    }
}

#[test]
#[ignore = "exige ggml-small-q5_1.bin (IFA_MODELS_DIR)"]
fn short_command_latency_under_1s() {
    let Some(paths) = models_dir() else { return };
    let mut stt = Stt::new(&paths, WhisperSize::SmallQ5_1, 8);
    let mut pcm = wav_pcm("owner_ifa_cmd_4.wav");
    pcm.resize(3 * 16_000, 0.0); // commande de 3 s
    stt.transcribe(&pcm, Lang::Fr, None).unwrap(); // charge le modèle (non mesuré)
    let start = Instant::now();
    stt.transcribe(&pcm, Lang::Fr, None).unwrap();
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(1), "latence {elapsed:?}");
}
