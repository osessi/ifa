//! Empreinte vocale : fbank, enrôlement, vérification, sérialisation.
//!
//! Les tests `#[ignore]` exigent WeSpeaker ResNet34 et ONNX Runtime :
//! `IFA_MODELS_DIR=... cargo test -p ifa-voice --test speaker -- --ignored`.

use ifa_voice::speaker::EMBEDDING_DIM;
use ifa_voice::{
    enroll, fbank, init_onnx, verify, AudioSource, Embedder, ModelPaths, SpeakerModel, VoiceError,
    Voiceprint, WavSource, ACCEPT_THRESHOLD, SAMPLE_RATE, STOP_THRESHOLD,
};
use std::path::PathBuf;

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

fn seconds(s: f32) -> usize {
    (s * SAMPLE_RATE as f32) as usize
}

/// Signal de parole factice (au-dessus du plancher d'énergie).
fn tone(len: usize) -> Vec<f32> {
    (0..len).map(|i| 0.2 * (i as f32 * 0.05).sin()).collect()
}

fn unit(dim: usize, axis: usize) -> Vec<f32> {
    let mut v = vec![0.0; dim];
    v[axis] = 1.0;
    v
}

/// Embedder factice : compte les fenêtres reçues et renvoie des vecteurs non normalisés.
struct FakeEmbedder {
    lens: Vec<usize>,
}

impl Embedder for FakeEmbedder {
    fn embed(&mut self, pcm: &[f32]) -> Result<Vec<f32>, VoiceError> {
        self.lens.push(pcm.len());
        // Alterne deux directions : la moyenne normalisée doit tomber entre les deux.
        let axis = self.lens.len() % 2;
        let mut v = vec![0.0; EMBEDDING_DIM];
        v[axis] = 2.0;
        Ok(v)
    }
}

// --- fbank ---------------------------------------------------------------------------------

#[test]
fn fbank_shape_follows_kaldi_framing() {
    // Fenêtre 25 ms (400), pas 10 ms (160), sans remplissage des bords : 1 + (n − 400) / 160.
    assert_eq!(fbank(&tone(16_000)).dim(), (98, 80));
    assert_eq!(fbank(&tone(400)).dim(), (1, 80));
    assert_eq!(fbank(&tone(399)).dim(), (0, 80));
    assert_eq!(fbank(&[]).dim(), (0, 80));
}

#[test]
fn fbank_subtracts_the_mean_of_each_band() {
    let pcm: Vec<f32> = (0..32_000)
        .map(|i| 0.3 * (i as f32 * 0.07).sin() * (1.0 + (i as f32 * 0.0003).sin()))
        .collect();
    let feats = fbank(&pcm);
    assert!(feats.iter().all(|v| v.is_finite()));
    for band in feats.columns() {
        let mean = band.mean().unwrap();
        assert!(mean.abs() < 1e-3, "moyenne de bande {mean}");
    }
    // Le signal varie dans le temps : les bandes ne sont pas toutes nulles.
    assert!(feats.iter().any(|v| v.abs() > 0.1));
}

#[test]
fn fbank_of_silence_is_finite() {
    let feats = fbank(&vec![0.0; 8_000]);
    assert!(feats.iter().all(|v| v.is_finite()));
}

// --- vérification ----------------------------------------------------------------------------

#[test]
fn verify_uses_cosine_and_threshold() {
    let print = Voiceprint(unit(EMBEDDING_DIM, 0));
    let (ok, score) = verify(&print, &unit(EMBEDDING_DIM, 0), ACCEPT_THRESHOLD);
    assert!(ok);
    assert!((score - 1.0).abs() < 1e-6);

    let (ok, score) = verify(&print, &unit(EMBEDDING_DIM, 1), ACCEPT_THRESHOLD);
    assert!(!ok);
    assert!(score.abs() < 1e-6);

    // Cosinus 0,6 (vecteur non normalisé) : accepté à 0,50, refusé à 0,65.
    let mut emb = vec![0.0; EMBEDDING_DIM];
    emb[0] = 3.0;
    emb[1] = 4.0;
    let (ok, score) = verify(&print, &emb, ACCEPT_THRESHOLD);
    assert!(ok);
    assert!((score - 0.6).abs() < 1e-6);
    assert!(!verify(&print, &emb, 0.65).0);
    // Le seuil est inclusif.
    assert!(verify(&print, &emb, score).0);
}

#[test]
fn verify_never_accepts_degenerate_inputs() {
    let print = Voiceprint(unit(EMBEDDING_DIM, 0));
    assert_eq!(verify(&print, &[1.0, 0.0], 0.0), (false, 0.0), "dimension");
    assert_eq!(
        verify(&print, &vec![0.0; EMBEDDING_DIM], -1.0),
        (false, 0.0),
        "vecteur nul"
    );
    let mut nan = unit(EMBEDDING_DIM, 0);
    nan[3] = f32::NAN;
    assert_eq!(verify(&print, &nan, -1.0), (false, 0.0), "NaN");
}

#[test]
fn default_thresholds() {
    assert_eq!(ACCEPT_THRESHOLD, 0.50);
    assert_eq!(STOP_THRESHOLD, 0.40);
}

// --- sérialisation ---------------------------------------------------------------------------

#[test]
fn voiceprint_roundtrip_bytes() {
    let values: Vec<f32> = (0..EMBEDDING_DIM)
        .map(|i| (i as f32 - 128.0) / 300.0)
        .collect();
    let print = Voiceprint(values.clone());
    let bytes = print.to_bytes();
    assert_eq!(bytes.len(), EMBEDDING_DIM * 4);
    // f32 petit-boutiste.
    assert_eq!(&bytes[..4], &values[0].to_le_bytes());
    assert_eq!(Voiceprint::from_bytes(&bytes).unwrap(), print);
}

#[test]
fn voiceprint_rejects_wrong_length() {
    for len in [0, 3, EMBEDDING_DIM * 4 - 1, EMBEDDING_DIM * 4 + 4, 512] {
        let err = Voiceprint::from_bytes(&vec![0u8; len]).unwrap_err();
        assert!(
            matches!(err, VoiceError::Audio(_)),
            "{len} octets : {err:?}"
        );
    }
}

#[test]
fn voiceprint_rejects_non_finite_values() {
    let mut values = vec![0.1; EMBEDDING_DIM];
    values[7] = f32::INFINITY;
    let bytes = Voiceprint(values).to_bytes();
    assert!(Voiceprint::from_bytes(&bytes).is_err());
}

#[test]
fn voiceprint_debug_hides_values() {
    let print = Voiceprint(vec![0.123_456; EMBEDDING_DIM]);
    let shown = format!("{print:?}");
    assert!(!shown.contains("0.123"), "{shown}");
    assert!(shown.contains("256"), "{shown}");
}

// --- enrôlement (embedder factice) -----------------------------------------------------------

#[test]
fn enroll_averages_3s_windows_with_1_5s_hop() {
    let mut fake = FakeEmbedder { lens: Vec::new() };
    let print = enroll(&mut fake, &tone(seconds(24.0))).unwrap();
    // Fenêtres de 3 s tous les 1,5 s sur 24 s : départs 0, 1,5 … 21 s → 15 fenêtres.
    assert_eq!(fake.lens.len(), 15);
    assert!(fake.lens.iter().all(|&n| n == seconds(3.0)));
    // 8 fenêtres sur l'axe 1, 7 sur l'axe 0, moyenne renormalisée.
    assert_eq!(print.0.len(), EMBEDDING_DIM);
    let norm = print.0.iter().map(|v| v * v).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-5, "norme {norm}");
    let expected = (7.0f32 / 113.0f32.sqrt(), 8.0f32 / 113.0f32.sqrt());
    assert!((print.0[0] - expected.0).abs() < 1e-5);
    assert!((print.0[1] - expected.1).abs() < 1e-5);
}

#[test]
fn enroll_rejects_less_than_20s_of_speech() {
    let mut fake = FakeEmbedder { lens: Vec::new() };
    let err = enroll(&mut fake, &tone(seconds(19.0))).unwrap_err();
    assert_eq!(err, VoiceError::Audio("enrôlement trop court".into()));

    // 30 s d'enregistrement dont seulement 10 s de signal (micro refusé : zéros).
    let mut pcm = tone(seconds(10.0));
    pcm.resize(seconds(30.0), 0.0);
    let err = enroll(&mut fake, &pcm).unwrap_err();
    assert_eq!(err, VoiceError::Audio("enrôlement trop court".into()));
    assert!(fake.lens.is_empty(), "aucun calcul d'empreinte");

    assert!(enroll(&mut fake, &tone(seconds(20.0))).is_ok());
}

fn assert_send<T: Send + ?Sized>() {}

#[test]
fn speaker_model_and_embedder_objects_are_send() {
    // Le moteur (tâche 9) déplace le modèle sur son propre fil.
    assert_send::<SpeakerModel>();
    assert_send::<Box<dyn Embedder>>();
}

#[test]
fn missing_model_is_typed_error() {
    let paths = ModelPaths {
        dir: PathBuf::from("/nonexistent-ifa-models"),
    };
    let err = SpeakerModel::new(&paths).err().expect("erreur attendue");
    assert!(matches!(err, VoiceError::ModelMissing(_)), "{err:?}");
}

// --- modèle réel -----------------------------------------------------------------------------

fn load_model() -> Option<SpeakerModel> {
    let paths = models_dir()?;
    init_onnx(&paths.onnxruntime_dylib()).expect("init ONNX Runtime");
    Some(SpeakerModel::new(&paths).expect("WeSpeaker"))
}

#[test]
#[ignore = "exige WeSpeaker ResNet34 (IFA_MODELS_DIR)"]
fn owner_accepted_other_rejected() {
    let Some(mut model) = load_model() else {
        return;
    };
    let print = enroll(&mut model, &wav_pcm("owner_enroll_30s.wav")).expect("enrôlement");
    assert_eq!(print.0.len(), EMBEDDING_DIM);

    let score = |model: &mut SpeakerModel, name: &str| {
        let emb = model.embed(&wav_pcm(name)).expect("embedding");
        let norm = emb.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4, "{name} : norme {norm}");
        verify(&print, &emb, ACCEPT_THRESHOLD)
    };
    for i in 1..=4 {
        let name = format!("owner_ifa_cmd_{i}.wav");
        let (ok, s) = score(&mut model, &name);
        eprintln!("{name} : {s:.3}");
        assert!(ok, "{name} refusé ({s:.3})");
    }
    for i in 1..=2 {
        let name = format!("other_ifa_cmd_{i}.wav");
        let (ok, s) = score(&mut model, &name);
        eprintln!("{name} : {s:.3}");
        assert!(!ok, "{name} accepté ({s:.3})");
    }
    let (_, s) = score(&mut model, "owner_fa_stop.wav");
    eprintln!("owner_fa_stop.wav : {s:.3}");
    assert!(s >= STOP_THRESHOLD, "« Fa, stop » du propriétaire : {s:.3}");
}

#[test]
#[ignore = "exige WeSpeaker ResNet34 (IFA_MODELS_DIR)"]
fn enroll_rejects_short_audio() {
    let Some(mut model) = load_model() else {
        return;
    };
    let mut pcm = wav_pcm("owner_enroll_30s.wav");
    pcm.truncate(seconds(5.0));
    let err = enroll(&mut model, &pcm).unwrap_err();
    assert_eq!(err, VoiceError::Audio("enrôlement trop court".into()));
}

#[test]
#[ignore = "exige WeSpeaker ResNet34 (IFA_MODELS_DIR)"]
fn embed_rejects_clip_without_frames() {
    let Some(mut model) = load_model() else {
        return;
    };
    assert!(matches!(
        model.embed(&[0.0; 100]),
        Err(VoiceError::Audio(_))
    ));
}
