//! Calibration par utilisateur (enrôlement) : seuils tirés des phrases d'essai du propriétaire,
//! vérifiés contre des voix étrangères ; profil rangé dans le coffre.
//!
//! Le test `#[ignore]` exige les modèles :
//! `IFA_MODELS_DIR=... cargo test -p ifa-voice --test calibration -- --ignored`.

use ifa_voice::calibration::{
    calibrate, one_breath_mixes, owner_threshold, CalibrationError, CalibrationInput, Thresholds,
    VoiceProfile, MAX_ACCEPT, MIN_ACCEPT, MIN_WINDOW, MIX_OWNER_SAMPLES,
};
use ifa_voice::speaker::EMBEDDING_DIM;
use ifa_voice::{
    enroll, init_onnx, verify, AudioSource, Embedder, ModelPaths, SpeakerModel, VoiceError,
    Voiceprint, WavSource, ACCEPT_THRESHOLD, FOLLOW_UP_FLOOR, SAMPLE_RATE, STOP_THRESHOLD,
    WINDOW_THRESHOLD,
};
use std::path::PathBuf;

const SR: usize = SAMPLE_RATE as usize;

fn print() -> Voiceprint {
    let mut v = vec![0.0; EMBEDDING_DIM];
    v[0] = 1.0;
    Voiceprint::from_vec(v)
}

/// Embedding au cosinus `c` de [`print`].
fn at_cosine(c: f32) -> Vec<f32> {
    let mut v = vec![0.0; EMBEDDING_DIM];
    v[0] = c;
    v[1] = (1.0 - c * c).max(0.0).sqrt();
    v
}

/// Clip voisé d'amplitude `amp` (l'amplitude désigne le locuteur pour le faux modèle).
fn clip(amp: f32, seconds: f32) -> Vec<f32> {
    let len = (seconds * SR as f32) as usize;
    (0..len).map(|i| amp * (i as f32 * 0.2).sin()).collect()
}

const OWNER: f32 = 0.5;
const STOP: f32 = 0.4;
const OTHER: f32 = 0.3;
/// Mélange d'un souffle (pour le faux modèle, une amplitude à part).
const MIX: f32 = 0.35;

/// Faux modèle : le score dépend du locuteur (amplitude de crête) et de la durée du clip
/// (entier, fenêtre de 1 s, morceau court de 0,75 s).
struct Scores {
    owner_whole: f32,
    owner_window: f32,
    owner_short: f32,
    stop: f32,
    other_whole: f32,
    other_window: f32,
    other_short: f32,
    mix_whole: f32,
    mix_window: f32,
    mix_short: f32,
}

impl Default for Scores {
    fn default() -> Self {
        Self {
            owner_whole: 0.85,
            owner_window: 0.80,
            owner_short: 0.70,
            stop: 0.60,
            other_whole: 0.30,
            other_window: 0.30,
            other_short: 0.30,
            mix_whole: 0.75,
            mix_window: 0.30,
            mix_short: 0.30,
        }
    }
}

struct FakeModel {
    scores: Scores,
    calls: usize,
}

impl FakeModel {
    fn new(scores: Scores) -> Self {
        Self { scores, calls: 0 }
    }
}

impl Embedder for FakeModel {
    fn embed(&mut self, pcm: &[f32]) -> Result<Vec<f32>, VoiceError> {
        self.calls += 1;
        let peak = pcm.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        let near = |a: f32| (peak - a).abs() < 0.02;
        let s = &self.scores;
        let c = if near(OWNER) {
            match pcm.len() {
                n if n == SR => s.owner_window,
                n if n < SR => s.owner_short,
                _ => s.owner_whole,
            }
        } else if near(STOP) {
            s.stop
        } else if near(MIX) {
            match pcm.len() {
                n if n == SR => s.mix_window,
                n if n < SR => s.mix_short,
                _ => s.mix_whole,
            }
        } else if near(OTHER) {
            match pcm.len() {
                n if n == SR => s.other_window,
                n if n < SR => s.other_short,
                _ => s.other_whole,
            }
        } else {
            0.0
        };
        Ok(at_cosine(c))
    }
}

fn input(commands: usize, stops: usize, impostors: usize) -> CalibrationInput {
    CalibrationInput {
        commands: (0..commands).map(|_| clip(OWNER, 2.5)).collect(),
        stops: (0..stops).map(|_| clip(STOP, 0.8)).collect(),
        impostors: (0..impostors).map(|_| clip(OTHER, 2.5)).collect(),
        mixes: Vec::new(),
        voiced_threshold: 0.0,
    }
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-4
}

#[test]
fn owner_threshold_is_the_lower_of_three_sigmas_and_the_5th_percentile_minus_margin() {
    // Constant : μ − 3σ = p5 = 0,80 → 0,75, borné à 0,70.
    assert!(close(owner_threshold(&[0.80; 8]).unwrap(), 0.75));
    // Écart : μ = 0,7, σ = 0,1 → μ − 3σ = 0,4 ; p5 (interpolé) = 0,6 + 0,05×(0,8−0,6)… le plus
    // bas des deux, moins 0,05.
    let scores = [0.6, 0.8, 0.6, 0.8];
    let t = owner_threshold(&scores).unwrap();
    assert!(close(t, 0.4 - 0.05), "{t}");
    assert_eq!(owner_threshold(&[]), None);
}

/// Modèle qui note tout clip comme le propriétaire et garde les clips reçus.
struct Recorder(Vec<Vec<f32>>);

impl Embedder for Recorder {
    fn embed(&mut self, pcm: &[f32]) -> Result<Vec<f32>, VoiceError> {
        self.0.push(pcm.to_vec());
        Ok(at_cosine(0.9))
    }
}

/// Les fenêtres jugées sont celles du moteur : la voix découpée en énoncés par les pauses de
/// 256 ms, fenêtres de 1 s au pas de 0,5 s, reste final de 0,75 à 1 s jugé au plancher.
#[test]
fn calibration_judges_the_engine_windows() {
    let pause = vec![0.0f32; SR * 3 / 10];
    let mut command = clip(OWNER, 1.5);
    command.extend(&pause);
    command.extend(clip(OWNER, 0.8));
    let mut model = Recorder(Vec::new());
    let clips = CalibrationInput {
        commands: vec![command.clone(); 4],
        stops: vec![clip(STOP, 0.8); 2],
        impostors: Vec::new(),
        mixes: Vec::new(),
        voiced_threshold: 0.0,
    };
    let cal = calibrate(&mut model, &print(), &clips).unwrap();
    let per_command: Vec<usize> = model.0[..model.0.len() / 4].iter().map(Vec::len).collect();
    // La voix est découpée par trames de 512 : le premier énoncé fait 47 trames (24 064
    // échantillons) → fenêtres de 1 s à 0, 0,5 s et calée sur la fin ; 5 morceaux de 0,75 s ;
    // le reste (0,8 s → 25 trames, 12 928 échantillons) est jugé seul.
    let (w, s) = (SR, SR * 3 / 4);
    assert_eq!(per_command, [command.len(), w, w, w, s, s, s, s, s, 12_928]);
    // Aucune fenêtre ne contient la pause.
    for judged in &model.0[1..] {
        if judged.len() == command.len() {
            continue;
        }
        assert!(judged.iter().filter(|x| **x == 0.0).count() < 600);
    }
    assert_eq!(cal.report.windows, 12);
    assert_eq!(cal.report.short_chunks, 24);
}

#[test]
fn a_command_without_a_second_of_voice_is_refused() {
    let mut command = clip(OWNER, 0.6);
    command.extend(vec![0.0f32; SR]);
    let mut model = FakeModel::new(Scores::default());
    let mut clips = input(5, 3, 2);
    clips.commands[1] = command;
    let err = calibrate(&mut model, &print(), &clips).unwrap_err();
    assert!(
        matches!(err, CalibrationError::TooShort { index: 1 }),
        "{err:?}"
    );
}

#[test]
fn consistent_owner_gets_the_highest_threshold_allowed() {
    let mut model = FakeModel::new(Scores::default());
    let cal = calibrate(&mut model, &print(), &input(5, 3, 2)).unwrap();
    // 0,80 (fenêtres) − 0,05 = 0,75 → borné à 0,70.
    assert!(
        close(cal.thresholds.accept, MAX_ACCEPT),
        "{:?}",
        cal.thresholds
    );
    assert!(close(MAX_ACCEPT, 0.70) && close(MIN_ACCEPT, ACCEPT_THRESHOLD));
    // Plancher : morceaux courts 0,70 − 0,05.
    assert!(
        close(cal.thresholds.follow_up_floor, 0.65),
        "{:?}",
        cal.thresholds
    );
    // Interruption : 0,60 − 0,05, mais jamais au-dessus du seuil par défaut (n'importe qui peut
    // interrompre Ifa).
    assert!(
        close(cal.thresholds.stop, STOP_THRESHOLD),
        "{:?}",
        cal.thresholds
    );
    assert!(close(cal.report.max_impostor, 0.30));
}

#[test]
fn windows_of_the_commands_pull_the_threshold_down() {
    let mut model = FakeModel::new(Scores {
        owner_whole: 0.85,
        owner_window: 0.62,
        ..Scores::default()
    });
    let cal = calibrate(&mut model, &print(), &input(5, 3, 2)).unwrap();
    assert!(
        cal.thresholds.accept <= 0.62 && cal.thresholds.accept >= MIN_ACCEPT,
        "{:?}",
        cal.thresholds
    );
}

/// Règle : la calibration ne peut que monter les seuils par défaut, jamais les baisser.
#[test]
fn threshold_never_goes_below_the_default() {
    let mut model = FakeModel::new(Scores {
        owner_whole: 0.80,
        owner_window: 0.52,
        ..Scores::default()
    });
    let cal = calibrate(&mut model, &print(), &input(5, 3, 2)).unwrap();
    assert!(
        close(cal.thresholds.accept, ACCEPT_THRESHOLD),
        "{:?}",
        cal.thresholds
    );
}

#[test]
fn floor_never_goes_below_the_default() {
    let mut model = FakeModel::new(Scores {
        owner_short: 0.45,
        ..Scores::default()
    });
    let cal = calibrate(&mut model, &print(), &input(5, 3, 2)).unwrap();
    assert!(
        close(cal.thresholds.follow_up_floor, FOLLOW_UP_FLOOR),
        "{:?}",
        cal.thresholds
    );
}

fn with_mixes(n: usize) -> CalibrationInput {
    CalibrationInput {
        mixes: (0..n).map(|_| clip(MIX, 2.5)).collect(),
        ..input(5, 3, 2)
    }
}

/// Un mélange d'un souffle est jugé par sa plus basse fenêtre, comme le moteur le fait : c'est
/// ce score qui doit rester 0,10 sous le seuil.
#[test]
fn one_breath_mix_is_judged_by_its_lowest_window() {
    let mut model = FakeModel::new(Scores {
        owner_window: 0.68,
        mix_whole: 0.80,
        mix_window: 0.55,
        ..Scores::default()
    });
    let cal = calibrate(&mut model, &print(), &with_mixes(2)).unwrap();
    assert!(close(cal.report.max_impostor, 0.55), "{:?}", cal.report);
    assert!(close(cal.thresholds.accept, 0.65), "{:?}", cal.thresholds);
}

#[test]
fn owner_window_too_close_to_a_mix_is_refused() {
    let mut model = FakeModel::new(Scores {
        owner_window: 0.66,
        mix_whole: 0.80,
        mix_window: 0.65,
        ..Scores::default()
    });
    let err = calibrate(&mut model, &print(), &with_mixes(1)).unwrap_err();
    assert!(
        matches!(err, CalibrationError::ThinMargin { .. }),
        "{err:?}"
    );
}

#[test]
fn one_breath_mixes_join_the_owner_start_and_the_other_voice() {
    let mut owner = vec![0.0f32; SR / 2];
    owner.extend(clip(OWNER, 2.0));
    let mut other = clip(OTHER, 1.0);
    other.extend(vec![0.0f32; SR / 2]);
    other.extend(clip(OTHER, 0.5));
    let mixes = one_breath_mixes(&[owner], &[other], 0.0);
    assert_eq!(mixes.len(), MIX_OWNER_SAMPLES.len());
    for (mix, owner_len) in mixes.iter().zip(MIX_OWNER_SAMPLES) {
        // Début du propriétaire, puis l'autre voix sans ses silences : aucune pause.
        assert!(mix[..owner_len].iter().any(|x| x.abs() > 0.45));
        assert!(mix[owner_len..].iter().all(|x| x.abs() <= 0.31));
        // Seules les trames de 512 à cheval sur un bord gardent quelques zéros (3 bords) ; la
        // pause de 0,5 s (8 000 zéros) a disparu.
        let zeros = mix.iter().filter(|x| **x == 0.0).count();
        assert!(zeros < 3 * 512, "{zeros} zéros : une pause est restée");
    }
}

#[test]
fn weak_owner_scores_ask_to_record_again() {
    // μ − 0,50 < 0,20.
    let mut model = FakeModel::new(Scores {
        owner_whole: 0.68,
        owner_window: 0.68,
        ..Scores::default()
    });
    let err = calibrate(&mut model, &print(), &input(5, 3, 2)).unwrap_err();
    assert!(matches!(err, CalibrationError::WeakVoice { .. }), "{err:?}");
}

#[test]
fn impostor_too_close_raises_the_threshold() {
    // Propriétaire : fenêtres de 0,62 à 0,90 → seuil ≈ 0,5x ; voix étrangère à 0,52 : le seuil
    // monte à 0,62 (marge de 0,10).
    let mut model = FakeModel::new(Scores {
        owner_whole: 0.90,
        owner_window: 0.66,
        other_whole: 0.52,
        other_window: 0.52,
        ..Scores::default()
    });
    let cal = calibrate(&mut model, &print(), &input(5, 3, 2)).unwrap();
    assert!(close(cal.thresholds.accept, 0.62), "{:?}", cal.thresholds);
}

#[test]
fn impostor_above_the_owner_refuses_the_calibration() {
    let mut model = FakeModel::new(Scores {
        owner_whole: 0.85,
        owner_window: 0.80,
        other_whole: 0.65,
        other_window: 0.65,
        ..Scores::default()
    });
    let err = calibrate(&mut model, &print(), &input(5, 3, 2)).unwrap_err();
    assert!(
        matches!(err, CalibrationError::ThinMargin { .. }),
        "{err:?}"
    );
}

#[test]
fn floor_stays_above_short_impostor_chunks() {
    let mut model = FakeModel::new(Scores {
        owner_short: 0.60,
        other_short: 0.52,
        ..Scores::default()
    });
    let cal = calibrate(&mut model, &print(), &input(5, 3, 2)).unwrap();
    // 0,60 − 0,05 = 0,55 < 0,52 + 0,05 → 0,57, sous le 5e centile du propriétaire (0,60).
    assert!(
        close(cal.thresholds.follow_up_floor, 0.57),
        "{:?}",
        cal.thresholds
    );
    assert!(cal.thresholds.follow_up_floor <= cal.thresholds.accept);
}

#[test]
fn quiet_stop_phrases_lower_the_stop_threshold() {
    let mut model = FakeModel::new(Scores {
        stop: 0.38,
        ..Scores::default()
    });
    let cal = calibrate(&mut model, &print(), &input(5, 3, 2)).unwrap();
    assert!(close(cal.thresholds.stop, 0.33), "{:?}", cal.thresholds);
}

#[test]
fn without_impostor_clips_the_threshold_never_drops_below_the_default() {
    let mut model = FakeModel::new(Scores {
        owner_window: 0.58,
        ..Scores::default()
    });
    let cal = calibrate(&mut model, &print(), &input(5, 3, 0)).unwrap();
    assert!(
        close(cal.thresholds.accept, ACCEPT_THRESHOLD),
        "{:?}",
        cal.thresholds
    );
}

#[test]
fn phrase_counts_are_checked_before_any_embedding() {
    for (c, s) in [(3, 3), (7, 3), (5, 1), (5, 5)] {
        let mut model = FakeModel::new(Scores::default());
        let err = calibrate(&mut model, &print(), &input(c, s, 2)).unwrap_err();
        assert!(
            matches!(err, CalibrationError::PhraseCount { .. }),
            "{c} {s}: {err:?}"
        );
        assert_eq!(model.calls, 0);
    }
}

#[test]
fn too_short_command_is_refused() {
    let mut model = FakeModel::new(Scores::default());
    let mut clips = input(5, 3, 2);
    clips.commands[2] = clip(OWNER, 0.4);
    let err = calibrate(&mut model, &print(), &clips).unwrap_err();
    assert!(
        matches!(err, CalibrationError::TooShort { index: 2 }),
        "{err:?}"
    );
}

#[test]
fn profile_round_trips_through_the_vault_bytes() {
    let profile = VoiceProfile {
        print: print(),
        thresholds: Thresholds {
            accept: 0.63,
            window: 0.58,
            stop: 0.35,
            follow_up_floor: 0.52,
        },
        wake_verifier: None,
    };
    let bytes = profile.to_bytes();
    assert_eq!(VoiceProfile::from_bytes(&bytes).unwrap(), profile);
    // Debug ne montre jamais l'empreinte.
    assert!(!format!("{profile:?}").contains("1.0"));
}

fn verifier(threshold: f32) -> ifa_voice::WakeVerifier {
    ifa_voice::WakeVerifier {
        weights: (0..ifa_voice::wake_verifier::VERIFIER_DIM)
            .map(|i| i as f32 / 1000.0)
            .collect(),
        bias: -0.25,
        threshold,
    }
}

#[test]
fn the_wake_verifier_is_stored_with_the_voiceprint() {
    let profile = VoiceProfile {
        print: print(),
        thresholds: Thresholds::default(),
        wake_verifier: Some(verifier(0.42)),
    };
    let bytes = profile.to_bytes();
    assert_eq!(VoiceProfile::from_bytes(&bytes).unwrap(), profile);
    // Never shown in logs either.
    assert!(!format!("{profile:?}").contains("0.001"));
    // Out of bounds, not finite or truncated: refused.
    for bad in [
        verifier(0.9),
        verifier(f32::NAN),
        ifa_voice::WakeVerifier {
            bias: f32::INFINITY,
            ..verifier(0.5)
        },
    ] {
        let bytes = VoiceProfile {
            wake_verifier: Some(bad),
            ..profile.clone()
        }
        .to_bytes();
        assert!(VoiceProfile::from_bytes(&bytes).is_err());
    }
    assert!(VoiceProfile::from_bytes(&bytes[..bytes.len() - 4]).is_err());
}

#[test]
fn a_bare_voiceprint_gets_the_default_thresholds() {
    let bytes = print().to_bytes();
    let profile = VoiceProfile::from_bytes(&bytes).unwrap();
    assert_eq!(profile.print, print());
    assert_eq!(profile.thresholds, Thresholds::default());
    assert_eq!(
        Thresholds::default(),
        Thresholds {
            accept: ACCEPT_THRESHOLD,
            window: WINDOW_THRESHOLD,
            stop: STOP_THRESHOLD,
            follow_up_floor: FOLLOW_UP_FLOOR
        }
    );
}

#[test]
fn stored_thresholds_out_of_range_are_refused() {
    for t in [
        Thresholds {
            accept: 0.10,
            ..Thresholds::default()
        },
        Thresholds {
            accept: f32::NAN,
            ..Thresholds::default()
        },
        Thresholds {
            stop: 0.9,
            ..Thresholds::default()
        },
        Thresholds {
            follow_up_floor: 0.95,
            ..Thresholds::default()
        },
        Thresholds {
            window: 0.30,
            ..Thresholds::default()
        },
        Thresholds {
            window: 0.55,
            ..Thresholds::default()
        },
        Thresholds {
            window: 0.65,
            ..Thresholds::default()
        },
        Thresholds {
            window: f32::NAN,
            ..Thresholds::default()
        },
    ] {
        let bytes = VoiceProfile {
            print: print(),
            thresholds: t,
            wake_verifier: None,
        }
        .to_bytes();
        assert!(VoiceProfile::from_bytes(&bytes).is_err(), "{t:?}");
    }
    assert!(VoiceProfile::from_bytes(&[1, 2, 3]).is_err());
}

// --- vrais modèles ------------------------------------------------------------------------------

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

#[test]
#[ignore = "exige les modèles (IFA_MODELS_DIR)"]
fn fixtures_calibrate_within_bounds_and_still_reject_the_other_voice() {
    let Some(dir) = std::env::var_os("IFA_MODELS_DIR") else {
        eprintln!("IFA_MODELS_DIR non défini : test ignoré");
        return;
    };
    let paths = ModelPaths {
        dir: PathBuf::from(dir),
    };
    init_onnx(&paths.onnxruntime_dylib()).expect("ONNX Runtime");
    let mut model = SpeakerModel::new(&paths).expect("WeSpeaker");
    let print = enroll(&mut model, &wav_pcm("owner_enroll_30s.wav")).expect("enrôlement");
    let clips = CalibrationInput {
        commands: (1..=4)
            .map(|i| wav_pcm(&format!("owner_ifa_cmd_{i}.wav")))
            .collect(),
        stops: vec![wav_pcm("owner_fa_stop.wav"), wav_pcm("owner_fa_stop.wav")],
        impostors: vec![wav_pcm("other_ifa_cmd_1.wav")],
        mixes: one_breath_mixes(
            &[wav_pcm("owner_ifa_cmd_1.wav")],
            &[wav_pcm("other_ifa_cmd_1.wav")],
            0.0,
        ),
        voiced_threshold: 0.0,
    };
    let cal = calibrate(&mut model, &print, &clips).expect("calibration");
    eprintln!("{:?} {:?}", cal.thresholds, cal.report);
    let t = cal.thresholds;
    assert!((MIN_ACCEPT..=MAX_ACCEPT).contains(&t.accept));
    assert!(t.follow_up_floor <= t.accept);
    assert!(t.stop <= STOP_THRESHOLD);
    // La voix étrangère qui n'a pas servi à calibrer reste refusée.
    let other = model.embed(&wav_pcm("other_ifa_cmd_2.wav")).unwrap();
    let (ok, score) = verify(&print, &other, t.accept);
    assert!(!ok, "autre voix acceptée à {score} (seuil {})", t.accept);
}

/// Plancher relevé au-dessus du propriétaire : refusé, comme pour l'acceptation.
#[test]
fn floor_above_the_owner_refuses_the_calibration() {
    let mut model = FakeModel::new(Scores {
        owner_short: 0.60,
        other_short: 0.56,
        ..Scores::default()
    });
    let err = calibrate(&mut model, &print(), &input(5, 3, 2)).unwrap_err();
    assert!(
        matches!(err, CalibrationError::ThinMargin { .. }),
        "{err:?}"
    );
}

/// Un mélange compte par son segment entier et ses fenêtres de 1 s (pas ses morceaux de
/// 0,75 s) ; son reste final court est jugé au plancher.
#[test]
fn mix_counts_its_windows_and_its_trailing_part_at_the_floor() {
    let mut mix = clip(MIX, 1.5);
    mix.extend(vec![0.0f32; SR * 3 / 10]);
    mix.extend(clip(MIX, 0.8));
    let mut model = FakeModel::new(Scores {
        mix_whole: 0.75,
        mix_window: 0.30,
        mix_short: 0.62,
        ..Scores::default()
    });
    let clips = CalibrationInput {
        mixes: vec![mix],
        ..input(5, 3, 2)
    };
    let cal = calibrate(&mut model, &print(), &clips).unwrap();
    assert!(close(cal.report.max_mix, 0.30), "{:?}", cal.report);
    // Plancher : 0,70 − 0,05 = 0,65 < 0,62 + 0,05 → 0,67.
    assert!(
        close(cal.thresholds.follow_up_floor, 0.67),
        "{:?}",
        cal.thresholds
    );
}

// --- window threshold ------------------------------------------------------------------------

/// A real voice's 1 s windows score well under its whole commands: the window threshold stays
/// at the default even when the owner's own windows are high (never raised by them).
#[test]
fn owner_windows_never_raise_the_window_threshold() {
    let mut model = FakeModel::new(Scores::default());
    let cal = calibrate(&mut model, &print(), &input(5, 3, 2)).unwrap();
    assert!(
        close(cal.thresholds.window, WINDOW_THRESHOLD),
        "{:?}",
        cal.thresholds
    );
    assert!(cal.thresholds.window < cal.thresholds.accept);
}

/// Low owner windows never bring it down: under the default, another voice could pass.
#[test]
fn low_owner_windows_never_lower_the_window_threshold() {
    assert!(close(MIN_WINDOW, WINDOW_THRESHOLD));
    for owner_window in [0.52, 0.40] {
        let mut model = FakeModel::new(Scores {
            owner_window,
            ..Scores::default()
        });
        let cal = calibrate(&mut model, &print(), &input(5, 3, 0)).unwrap();
        assert!(
            close(cal.thresholds.window, MIN_WINDOW),
            "{owner_window}: {:?}",
            cal.thresholds
        );
    }
}

/// Other voices' windows and a mix's lowest window keep it 0.05 below them.
#[test]
fn other_voice_windows_raise_the_window_threshold() {
    let mut model = FakeModel::new(Scores {
        other_window: 0.52,
        ..Scores::default()
    });
    let cal = calibrate(&mut model, &print(), &input(5, 3, 2)).unwrap();
    assert!(close(cal.thresholds.window, 0.57), "{:?}", cal.thresholds);
    assert!(
        close(cal.report.max_impostor_window, 0.52),
        "{:?}",
        cal.report
    );
    let mut model = FakeModel::new(Scores {
        mix_window: 0.53,
        ..Scores::default()
    });
    let cal = calibrate(&mut model, &print(), &with_mixes(1)).unwrap();
    assert!(close(cal.thresholds.window, 0.58), "{:?}", cal.thresholds);
}

/// A profile stored before the window threshold (versions 1 and 2) reads with the default.
#[test]
fn an_older_profile_gets_the_default_window_threshold() {
    let mut v1 = b"IFVP".to_vec();
    v1.push(1);
    for t in [0.60f32, 0.35, 0.52] {
        v1.extend_from_slice(&t.to_le_bytes());
    }
    v1.extend_from_slice(&print().to_bytes());
    let profile = VoiceProfile::from_bytes(&v1).unwrap();
    assert_eq!(
        profile.thresholds,
        Thresholds {
            accept: 0.60,
            window: WINDOW_THRESHOLD,
            stop: 0.35,
            follow_up_floor: 0.52,
        }
    );
    assert_eq!(profile.print, print());
    assert_eq!(profile.wake_verifier, None);
    // Written back with its window threshold, it reads the same.
    assert_eq!(
        VoiceProfile::from_bytes(&profile.to_bytes()).unwrap(),
        profile
    );
    let mut v2 = v1.clone();
    v2[4] = 2;
    for x in verifier(0.42).weights.iter().chain([&-0.25, &0.42]) {
        v2.extend_from_slice(&x.to_le_bytes());
    }
    let profile = VoiceProfile::from_bytes(&v2).unwrap();
    assert_eq!(profile.thresholds.window, WINDOW_THRESHOLD);
    assert_eq!(profile.wake_verifier, Some(verifier(0.42)));
}

/// An old profile whose acceptance was raised by another voice (its windows ≤ accept − 0.10)
/// keeps the window threshold 0.05 above them: accept 0.68 → 0.63; 0.60 → the default.
#[test]
fn an_older_profile_raised_by_another_voice_keeps_its_window_margin() {
    for (accept, window) in [(0.60f32, WINDOW_THRESHOLD), (0.68, 0.63), (0.70, 0.65)] {
        let mut v1 = b"IFVP".to_vec();
        v1.push(1);
        for t in [accept, 0.35, 0.52] {
            v1.extend_from_slice(&t.to_le_bytes());
        }
        v1.extend_from_slice(&print().to_bytes());
        let t = VoiceProfile::from_bytes(&v1).unwrap().thresholds;
        assert!(close(t.window, window), "{accept}: {t:?}");
        assert!(t.is_valid());
    }
}
