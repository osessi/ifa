//! Empreinte vocale : fbank, enrôlement, vérification, sérialisation.
//!
//! Les tests `#[ignore]` exigent WeSpeaker ResNet34 et ONNX Runtime :
//! `IFA_MODELS_DIR=... cargo test -p ifa-voice --test speaker -- --ignored`.

use ifa_voice::speaker::EMBEDDING_DIM;
use ifa_voice::{
    enroll, fbank, init_onnx, verify, verify_segment, AudioSource, Embedder, ModelPaths,
    SpeakerModel, VoiceError, Voiceprint, WavSource, ACCEPT_THRESHOLD, FOLLOW_UP_FLOOR,
    FOLLOW_UP_MIN_SAMPLES, MIN_ACCEPT_MS, SAMPLE_RATE, STOP_THRESHOLD,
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
    let print = Voiceprint::from_vec(unit(EMBEDDING_DIM, 0));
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
    let (ok, score) = verify(&print, &emb, 0.50);
    assert!(ok);
    assert!((score - 0.6).abs() < 1e-6);
    assert!(!verify(&print, &emb, 0.65).0);
    // Le seuil est inclusif.
    assert!(verify(&print, &emb, score).0);
}

#[test]
fn verify_never_accepts_degenerate_inputs() {
    let print = Voiceprint::from_vec(unit(EMBEDDING_DIM, 0));
    assert_eq!(verify(&print, &[1.0, 0.0], 0.0), (false, 0.0), "dimension");
    assert_eq!(
        verify(&print, &vec![0.0; EMBEDDING_DIM], -1.0),
        (false, 0.0),
        "vecteur nul"
    );
    let mut nan = unit(EMBEDDING_DIM, 0);
    nan[3] = f32::NAN;
    assert_eq!(verify(&print, &nan, -1.0), (false, 0.0), "NaN");
    let empty = Voiceprint::from_vec(vec![0.0; EMBEDDING_DIM]);
    assert_eq!(
        verify(&empty, &unit(EMBEDDING_DIM, 0), -1.0),
        (false, 0.0),
        "empreinte nulle"
    );
}

#[test]
fn verify_segment_requires_one_second_of_speech() {
    assert_eq!(MIN_ACCEPT_MS, 1000);
    let print = Voiceprint::from_vec(unit(EMBEDDING_DIM, 0));
    let emb = unit(EMBEDDING_DIM, 0);
    // Score parfait mais segment trop court : refusé, le score reste disponible.
    let (ok, score) = verify_segment(&print, &emb, 999, ACCEPT_THRESHOLD);
    assert!(!ok);
    assert!((score - 1.0).abs() < 1e-6);
    assert!(!verify_segment(&print, &emb, 0, -1.0).0);
    assert_eq!(
        verify_segment(&print, &emb, 1000, ACCEPT_THRESHOLD),
        verify(&print, &emb, ACCEPT_THRESHOLD)
    );
    assert!(!verify_segment(&print, &unit(EMBEDDING_DIM, 1), 5000, ACCEPT_THRESHOLD).0);
}

#[test]
fn default_thresholds() {
    assert_eq!(ACCEPT_THRESHOLD, 0.60);
    assert_eq!(STOP_THRESHOLD, 0.40);
}

// --- sérialisation ---------------------------------------------------------------------------

#[test]
fn voiceprint_roundtrip_bytes() {
    let values: Vec<f32> = (0..EMBEDDING_DIM)
        .map(|i| (i as f32 - 128.0) / 300.0)
        .collect();
    let print = Voiceprint::from_vec(values.clone());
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
    let bytes = Voiceprint::from_vec(values).to_bytes();
    assert!(Voiceprint::from_bytes(&bytes).is_err());
}

#[test]
fn voiceprint_debug_hides_values() {
    let print = Voiceprint::from_vec(vec![0.123_456; EMBEDDING_DIM]);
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
    assert_eq!(print.as_slice().len(), EMBEDDING_DIM);
    let norm = print.as_slice().iter().map(|v| v * v).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-5, "norme {norm}");
    let expected = (7.0f32 / 113.0f32.sqrt(), 8.0f32 / 113.0f32.sqrt());
    assert!((print.as_slice()[0] - expected.0).abs() < 1e-5);
    assert!((print.as_slice()[1] - expected.1).abs() < 1e-5);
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

#[test]
fn enroll_skips_mostly_silent_windows() {
    let mut fake = FakeEmbedder { lens: Vec::new() };
    // 24,75 s de signal puis 30 s de zéros : seules les fenêtres au moins à moitié voisées
    // comptent (départs 0 … 22,5 s → 16 fenêtres ; celle de 24 s n'a que 0,75 s de signal).
    let mut pcm = tone(seconds(24.75));
    pcm.resize(pcm.len() + seconds(30.0), 0.0);
    enroll(&mut fake, &pcm).unwrap();
    assert_eq!(fake.lens.len(), 16);
}

#[test]
fn enroll_requires_eight_voiced_windows() {
    let mut fake = FakeEmbedder { lens: Vec::new() };
    // 20 s de parole éparpillée (1 s de signal, 2 s de silence, 20 fois) : aucune fenêtre de
    // 3 s n'est voisée à 50 %.
    let mut pcm = Vec::new();
    for _ in 0..20 {
        pcm.extend(tone(seconds(1.0)));
        pcm.resize(pcm.len() + seconds(2.0), 0.0);
    }
    let err = enroll(&mut fake, &pcm).unwrap_err();
    assert_eq!(err, VoiceError::Audio("enrôlement trop court".into()));
    assert!(fake.lens.is_empty(), "aucun calcul d'empreinte");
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
    assert_eq!(print.as_slice().len(), EMBEDDING_DIM);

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
fn embed_rejects_too_short_clip_before_onnx() {
    let Some(mut model) = load_model() else {
        return;
    };
    for len in [100, 1600, 8_239] {
        let err = model.embed(&vec![0.1; len]).unwrap_err();
        assert!(matches!(err, VoiceError::Audio(_)), "{len} : {err:?}");
    }
}

#[test]
#[ignore = "exige WeSpeaker ResNet34 (IFA_MODELS_DIR)"]
fn trailing_silence_does_not_change_the_print() {
    let Some(mut model) = load_model() else {
        return;
    };
    let pcm = wav_pcm("owner_enroll_30s.wav");
    let clean = enroll(&mut model, &pcm).expect("enrôlement");
    let mut padded = pcm.clone();
    padded.resize(pcm.len() + seconds(30.0), 0.0);
    let with_silence = enroll(&mut model, &padded).expect("enrôlement + silence");
    let (_, cos) = verify(&clean, with_silence.as_slice(), 0.0);
    eprintln!("cosinus empreinte propre / + 30 s de silence : {cos:.4}");
    assert!(cos >= 0.99, "{cos}");
}

/// Morceaux de `len_s` secondes (pas de 0,25 s) d'un clip.
fn chunks(pcm: &[f32], len_s: f32) -> Vec<&[f32]> {
    let (len, hop) = (seconds(len_s), seconds(0.25));
    (0..)
        .map(|i| i * hop)
        .take_while(|start| start + len <= pcm.len())
        .map(|start| &pcm[start..start + len])
        .collect()
}

/// Scores triés des morceaux de `len_s` secondes des commandes `{prefix}_ifa_cmd_{1..=count}`.
fn chunk_scores(
    model: &mut SpeakerModel,
    print: &Voiceprint,
    prefix: &str,
    count: usize,
    len_s: f32,
) -> Vec<f32> {
    let mut scores = Vec::new();
    for i in 1..=count {
        let pcm = wav_pcm(&format!("{prefix}_ifa_cmd_{i}.wav"));
        for chunk in chunks(&pcm, len_s) {
            let emb = model.embed(chunk).expect("embedding");
            scores.push(verify(print, &emb, ACCEPT_THRESHOLD).1);
        }
    }
    scores.sort_by(f32::total_cmp);
    scores
}

fn show(v: &[f32]) -> String {
    v.iter()
        .map(|s| format!("{s:.3}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Segments courts (1,5 s) : le seuil d'acceptation par défaut les sépare, mais un autre
/// locuteur dépasse le seuil d'interruption, ce qui est voulu (n'importe qui peut couper la
/// parole d'Ifa). Il dépasse aussi 0,50 (0,513 mesuré), d'où le défaut à 0,60.
#[test]
#[ignore = "exige WeSpeaker ResNet34 (IFA_MODELS_DIR)"]
fn short_chunks_overlap_between_speakers() {
    let Some(mut model) = load_model() else {
        return;
    };
    let print = enroll(&mut model, &wav_pcm("owner_enroll_30s.wav")).expect("enrôlement");
    let owner = chunk_scores(&mut model, &print, "owner", 4, 1.5);
    let other = chunk_scores(&mut model, &print, "other", 2, 1.5);
    eprintln!("propriétaire 1,5 s ({}) : {}", owner.len(), show(&owner));
    eprintln!("autre voix 1,5 s ({}) : {}", other.len(), show(&other));
    assert!(!owner.is_empty() && !other.is_empty());
    let (owner_min, other_max) = (owner[0], other[other.len() - 1]);
    eprintln!("min propriétaire {owner_min:.3}, max autre {other_max:.3}");
    // Au seuil par défaut, tous les morceaux du propriétaire sont acceptés et tous ceux de
    // l'autre voix refusés…
    assert!(owner_min >= ACCEPT_THRESHOLD, "propriétaire {owner_min:.3}");
    assert!(other_max < ACCEPT_THRESHOLD, "autre voix {other_max:.3}");
    // … mais l'autre voix dépasse le seuil d'interruption : STOP_THRESHOLD ne vérifie pas
    // le locuteur.
    assert!(other_max >= STOP_THRESHOLD, "autre voix {other_max:.3}");
}

/// Marges au seuil par défaut selon la durée des morceaux bruts (silences compris). À 1 s,
/// le pire morceau du propriétaire frôle le seuil (0,647 mesuré) ; à partir de 1,25 s, chaque
/// côté en reste à 0,05 au moins. Les morceaux bruts contiennent moins de parole que leur
/// durée : 1 s de parole (`MIN_ACCEPT_MS`) correspond à ~1,4 s d'audio (voir `speaker.rs`).
#[test]
#[ignore = "exige WeSpeaker ResNet34 (IFA_MODELS_DIR)"]
fn margins_by_chunk_length() {
    let Some(mut model) = load_model() else {
        return;
    };
    let print = enroll(&mut model, &wav_pcm("owner_enroll_30s.wav")).expect("enrôlement");
    // Toutes les durées sont mesurées et affichées avant la moindre vérification.
    let mut margins = Vec::new();
    for len_s in [1.0, 1.25, 1.5] {
        let owner = chunk_scores(&mut model, &print, "owner", 4, len_s);
        let other = chunk_scores(&mut model, &print, "other", 2, len_s);
        assert!(!owner.is_empty() && !other.is_empty());
        let (owner_min, other_max) = (owner[0], other[other.len() - 1]);
        eprintln!(
            "{len_s} s : propriétaire min {owner_min:.3} ({} morceaux), autre max {other_max:.3} \
             ({}), marges au seuil {:.3} / {:.3}",
            owner.len(),
            other.len(),
            owner_min - ACCEPT_THRESHOLD,
            ACCEPT_THRESHOLD - other_max
        );
        margins.push((len_s, owner_min, other_max));
    }
    for (len_s, owner_min, other_max) in margins {
        // Même à 1 s, les deux voix restent séparées.
        assert!(owner_min - other_max >= 0.05, "{len_s} s");
        if len_s >= 1.25 {
            assert!(
                owner_min - ACCEPT_THRESHOLD >= 0.05 && ACCEPT_THRESHOLD - other_max >= 0.05,
                "{len_s} s : propriétaire {owner_min:.3}, autre {other_max:.3}"
            );
        }
    }
}

/// Plancher de la suite d'un « Ifa » seul (moins de `MIN_ACCEPT_MS` de parole) : sur des
/// morceaux bruts de 0,75 à 1,25 s (la durée minimale d'un segment du VAD est d'environ 0,8 s :
/// pré-roll, 250 ms de parole, 250 ms de silence de clôture), il sépare le propriétaire d'une
/// autre voix. À 0,52 s, les deux se chevauchent (propriétaire min 0,214, autre max 0,369) :
/// le moteur refuse une suite plus courte que `FOLLOW_UP_MIN_SAMPLES`.
#[test]
#[ignore = "exige WeSpeaker ResNet34 (IFA_MODELS_DIR)"]
fn follow_up_floor_separates_short_chunks() {
    let Some(mut model) = load_model() else {
        return;
    };
    let print = enroll(&mut model, &wav_pcm("owner_enroll_30s.wav")).expect("enrôlement");
    let mut measured = Vec::new();
    for len_s in [0.75, 1.0, 1.25, 1.5, 1.75] {
        let owner = chunk_scores(&mut model, &print, "owner", 4, len_s);
        let other = chunk_scores(&mut model, &print, "other", 2, len_s);
        let (owner_min, other_max) = (owner[0], other[other.len() - 1]);
        eprintln!(
            "{len_s} s : propriétaire min {owner_min:.3} ({}), autre max {other_max:.3} ({})",
            owner.len(),
            other.len()
        );
        measured.push((len_s, owner_min, other_max));
    }
    assert_eq!(seconds(0.75), FOLLOW_UP_MIN_SAMPLES);
    // Le seuil appliqué par le moteur dépend de la durée de l'audio jugé : plancher de 0,75 à
    // 1 s, seuil d'acceptation au-delà.
    for (len_s, owner_min, other_max) in measured {
        let threshold = if len_s < 1.0 {
            FOLLOW_UP_FLOOR
        } else {
            ACCEPT_THRESHOLD
        };
        assert!(
            owner_min > threshold && other_max < threshold,
            "{len_s} s : propriétaire {owner_min:.3}, autre {other_max:.3}, seuil {threshold}"
        );
    }
}
