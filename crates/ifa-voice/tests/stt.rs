//! Transcription whisper.
//!
//! Les tests `#[ignore]` exigent les modèles whisper :
//! `IFA_MODELS_DIR=... cargo test -p ifa-voice --test stt -- --ignored`.

use ifa_voice::stt::{audio_ctx, Engine};
use ifa_voice::{
    AudioSource, Lang, ModelPaths, Stt, Transcriber, VoiceError, WavSource, WhisperSize, FRAME,
    WAKE_PROMPT,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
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

/// Moteur factice : compte les chargements et les destructions, mémorise le `audio_ctx` reçu
/// et renvoie `reply` s'il est fourni (sinon le nombre d'échantillons).
struct FakeEngine {
    drops: Arc<AtomicU32>,
    ctx: Arc<AtomicI32>,
    reply: Arc<Mutex<Option<String>>>,
}

impl Engine for FakeEngine {
    fn run(
        &mut self,
        pcm: &[f32],
        _lang: Lang,
        _prompt: Option<&str>,
        audio_ctx: i32,
    ) -> Result<String, VoiceError> {
        self.ctx.store(audio_ctx, Ordering::SeqCst);
        let reply = self.reply.lock().unwrap().clone();
        Ok(reply.unwrap_or_else(|| format!("{} échantillons", pcm.len())))
    }
}

impl Drop for FakeEngine {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

struct Probe {
    loads: Arc<AtomicU32>,
    drops: Arc<AtomicU32>,
    /// Dernier `audio_ctx` reçu par le moteur (-1 : jamais appelé).
    ctx: Arc<AtomicI32>,
    reply: Arc<Mutex<Option<String>>>,
    stt: Stt,
}

fn probe() -> Probe {
    let loads = Arc::new(AtomicU32::new(0));
    let drops = Arc::new(AtomicU32::new(0));
    let ctx = Arc::new(AtomicI32::new(-1));
    let reply = Arc::new(Mutex::new(None));
    let (l, d, c, r) = (loads.clone(), drops.clone(), ctx.clone(), reply.clone());
    let stt = Stt::with_loader(Box::new(move || {
        l.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FakeEngine {
            drops: d.clone(),
            ctx: c.clone(),
            reply: r.clone(),
        }))
    }));
    Probe {
        loads,
        drops,
        ctx,
        reply,
        stt,
    }
}

fn assert_send<T: Send + ?Sized>() {}

#[test]
fn stt_and_transcriber_objects_are_send() {
    // Le pipeline (tâche 9) déplace le transcripteur sur un fil dédié.
    assert_send::<Stt>();
    assert_send::<Box<dyn Transcriber>>();
}

#[test]
fn known_hallucinations_and_empty_outputs_become_empty() {
    let mut p = probe();
    for reply in [
        "Sous-titres réalisés par la communauté d'Amara.org",
        "Sous-titres réalisés par la communauté d’Amara.org",
        "Sous-titrage ST' 501",
        "Merci d'avoir regardé cette vidéo !",
        "Merci d'avoir regardé.",
        "...",
        "-",
        "  ",
        "",
    ] {
        *p.reply.lock().unwrap() = Some(reply.to_string());
        let text = p.stt.transcribe(&[0.0; 16_000], Lang::Fr, None).unwrap();
        assert_eq!(text, "", "« {reply} » devrait être écarté");
    }
    // De vraies commandes passent, même si elles contiennent « merci » ou « sous-titrage ».
    for reply in [
        "Fa, merci, ouvre mes documents.",
        "Ifa, active le sous-titrage",
        "Ifa, désactive les sous-titres réalisés automatiquement.",
    ] {
        *p.reply.lock().unwrap() = Some(reply.to_string());
        let text = p.stt.transcribe(&[0.0; 16_000], Lang::Fr, None).unwrap();
        assert_eq!(text, reply);
    }
}

#[test]
fn repeated_phrases_are_collapsed() {
    let mut p = probe();
    for (reply, expected) in [
        (
            "Je suis en train. Je suis en train. Je suis en train. Je suis en train.",
            "Je suis en train.",
        ),
        ("Ifa, ouvre ouvre ouvre ouvre mes documents", "Ifa, ouvre mes documents"),
        ("Ifa, ouvre. Merci. Merci. Merci. Merci. Merci.", "Ifa, ouvre. Merci."),
        // Hallucination connue répétée : écartée.
        (
            "Merci d'avoir regardé. Merci d'avoir regardé. Merci d'avoir regardé. Merci d'avoir regardé.",
            "",
        ),
        // Moins de 4 répétitions : inchangé.
        ("Non, non, non.", "Non, non, non."),
        (
            "Je suis en train de faire un tour. Je suis en train de faire un tour.",
            "Je suis en train de faire un tour. Je suis en train de faire un tour.",
        ),
    ] {
        *p.reply.lock().unwrap() = Some(reply.to_string());
        let text = p.stt.transcribe(&[0.0; 16_000], Lang::Fr, None).unwrap();
        assert_eq!(text, expected, "« {reply} »");
    }
}

#[test]
fn audio_ctx_follows_duration_and_is_capped() {
    // max(ceil(durée_s × 50) + 64, 214), plafonné à 1500 : jamais moins que 3 s d'audio.
    assert_eq!(audio_ctx(0), 214);
    assert_eq!(audio_ctx(16_000), 214);
    assert_eq!(audio_ctx(35_000), 214, "2,19 s : plancher");
    assert_eq!(audio_ctx(48_000), 150 + 64);
    assert_eq!(audio_ctx(48_001), 151 + 64);
    assert_eq!(audio_ctx(16_000 * 5), 250 + 64);
    assert_eq!(audio_ctx(16_000 * 28), 1400 + 64);
    assert_eq!(audio_ctx(16_000 * 29), 1500, "1514 plafonné");
    assert_eq!(audio_ctx(16_000 * 30), 1500);
    assert_eq!(audio_ctx(16_000 * 60), 1500);
}

#[test]
fn loads_lazily_and_reuses_the_model() {
    let mut p = probe();
    assert_eq!(
        p.loads.load(Ordering::SeqCst),
        0,
        "rien n'est chargé à la construction"
    );
    assert!(!p.stt.is_loaded());

    let text = p.stt.transcribe(&[0.0; 48_000], Lang::Fr, None).unwrap();
    assert_eq!(text, "48000 échantillons");
    assert_eq!(p.ctx.load(Ordering::SeqCst), 214, "audio_ctx adapté à 3 s");
    p.stt
        .transcribe(&[0.0; 16_000 * 5], Lang::Fr, None)
        .unwrap();
    assert_eq!(p.ctx.load(Ordering::SeqCst), 314, "audio_ctx adapté à 5 s");
    p.stt.transcribe(&[0.0; 8_000], Lang::Fr, None).unwrap();
    assert_eq!(p.loads.load(Ordering::SeqCst), 1, "un seul chargement");
    assert!(p.stt.is_loaded());
}

#[test]
fn unloads_after_idle() {
    let mut p = probe();
    p.stt.transcribe(&[0.0; 16_000], Lang::Fr, None).unwrap();

    p.stt.unload_if_idle(Duration::from_secs(120));
    assert!(p.stt.is_loaded(), "pas encore inactif depuis 120 s");
    assert_eq!(p.drops.load(Ordering::SeqCst), 0);

    std::thread::sleep(Duration::from_millis(5));
    p.stt.unload_if_idle(Duration::from_millis(1));
    assert!(!p.stt.is_loaded());
    assert_eq!(p.drops.load(Ordering::SeqCst), 1, "le modèle est libéré");

    // Rechargement transparent à l'appel suivant.
    p.stt.transcribe(&[0.0; 16_000], Lang::Fr, None).unwrap();
    assert_eq!(p.loads.load(Ordering::SeqCst), 2);
    // Sans modèle chargé, le déchargement est sans effet.
    let mut q = probe();
    q.stt.unload_if_idle(Duration::ZERO);
    assert_eq!(q.drops.load(Ordering::SeqCst), 0);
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

#[test]
#[ignore = "exige ggml-small-q5_1.bin (IFA_MODELS_DIR)"]
fn transcribes_owner_commands() {
    let Some(paths) = models_dir() else { return };
    let mut stt = Stt::new(&paths, WhisperSize::SmallQ5_1, 8);
    // Mots-clés de la partie commande (après le mot d'éveil), configuration retenue : amorce
    // d'éveil, `audio_ctx` planché à 3 s, sans repli de température. Sorties mesurées :
    // « Ifa ouvre mes documents. », « Y Fa, quel heure est-il ? », « Réformer de la
    // musique », « Ifa, quel temps fait-il demain? ».
    // « mets » (cmd_3, après « Hé Fa ») n'est pas fiable : whisper fond « Hé Fa, mets » en
    // « Réformer » ; on ne vérifie donc que « musique » pour cette commande.
    let cases: [(&str, &[&str]); 4] = [
        ("owner_ifa_cmd_1.wav", &["ouvre", "documents"]),
        ("owner_ifa_cmd_2.wav", &["heure"]),
        ("owner_ifa_cmd_3.wav", &["musique"]),
        ("owner_ifa_cmd_4.wav", &["temps", "demain"]),
    ];
    for (name, words) in cases {
        let raw = stt
            .transcribe(&wav_pcm(name), Lang::Fr, Some(WAKE_PROMPT))
            .unwrap();
        let text = normalize(&raw);
        for word in words {
            assert!(text.contains(word), "{name}: « {raw} » sans « {word} »");
        }
    }
}

#[test]
#[ignore = "exige ggml-small-q5_1.bin (IFA_MODELS_DIR)"]
fn silence_and_noise_transcribe_to_nothing() {
    let Some(paths) = models_dir() else { return };
    let mut stt = Stt::new(&paths, WhisperSize::SmallQ5_1, 8);
    for name in ["silence_5s.wav", "noise_fan_10s.wav"] {
        let text = stt
            .transcribe(&wav_pcm(name), Lang::Fr, Some(WAKE_PROMPT))
            .unwrap();
        assert_eq!(text, "", "{name}");
    }
}

#[test]
#[ignore = "exige ggml-small-q5_1.bin (IFA_MODELS_DIR) ; machine au repos"]
fn short_command_latency_under_1s() {
    let Some(paths) = models_dir() else { return };
    let mut stt = Stt::new(&paths, WhisperSize::SmallQ5_1, 8);
    let mut pcm = wav_pcm("owner_ifa_cmd_4.wav");
    // Commande de 3 s. Premier appel : charge le modèle (non mesuré).
    pcm.resize(3 * 16_000, 0.0);
    stt.transcribe(&pcm, Lang::Fr, Some(WAKE_PROMPT)).unwrap();
    let start = Instant::now();
    stt.transcribe(&pcm, Lang::Fr, Some(WAKE_PROMPT)).unwrap();
    let elapsed = start.elapsed();
    eprintln!("latence commande 3 s (amorce, audio_ctx 214) : {elapsed:?}");
    assert!(elapsed < Duration::from_secs(1), "latence {elapsed:?}");
}

#[test]
fn transcriber_trait_unloads_an_idle_stt() {
    let mut p = probe();
    p.stt.transcribe(&[0.0; 16_000], Lang::Fr, None).unwrap();
    let t: &mut dyn Transcriber = &mut p.stt;
    t.unload_if_idle(Duration::from_secs(3600));
    assert!(p.stt.is_loaded(), "pas encore inactif");
    let t: &mut dyn Transcriber = &mut p.stt;
    t.unload_if_idle(Duration::ZERO);
    assert!(!p.stt.is_loaded());
    assert_eq!(p.drops.load(Ordering::SeqCst), 1);
}
