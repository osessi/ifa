//! Annulation d'écho : passage direct sans référence, réduction de l'écho d'une pièce
//! synthétique, interruption « Fa, stop » entendue par-dessus l'écho.
//!
//! Le test `#[ignore]` exige whisper base et small :
//! `IFA_MODELS_DIR=... cargo test -p ifa-voice --test aec -- --ignored --nocapture`.

use ifa_voice::{
    AudioSource, EchoCanceller, ModelPaths, Segment, TranscriptWake, WakeDetector, WakeMatch,
    WakeWords, WavSource, AEC_TAIL_MS, FRAME, SAMPLE_RATE,
};
use std::path::PathBuf;
use std::time::Instant;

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

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|&v| f64::from(v) * f64::from(v)).sum()
}

fn rms_active(x: &[f32]) -> f32 {
    let active: Vec<f32> = x.iter().copied().filter(|v| v.abs() > 1e-3).collect();
    (energy(&active) / active.len().max(1) as f64).sqrt() as f32
}

fn db(ratio: f64) -> f64 {
    10.0 * ratio.log10()
}

/// Bruit déterministe dans [-1, 1].
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as f32 / 2_147_483_648.0) - 1.0
    }
}

/// Réponse impulsionnelle d'une petite pièce : trajet direct à 40 ms, quelques réflexions,
/// puis une queue diffuse qui décroît de 60 dB en 0,2 s.
fn room_ir() -> Vec<f32> {
    let ms = |t: f32| (t * SAMPLE_RATE as f32 / 1000.0) as usize;
    let mut ir = vec![0.0f32; ms(240.0)];
    for (t, g) in [
        (40.0, 0.8),
        (43.5, -0.35),
        (51.0, 0.25),
        (58.0, -0.18),
        (72.0, 0.12),
    ] {
        ir[ms(t)] += g;
    }
    let mut rnd = Lcg(7);
    let start = ms(45.0);
    for (i, v) in ir.iter_mut().enumerate().skip(start) {
        let t = (i - start) as f32 / SAMPLE_RATE as f32;
        *v += 0.08 * rnd.next() * (-6.9 * t / 0.2).exp();
    }
    ir
}

fn convolve(x: &[f32], h: &[f32]) -> Vec<f32> {
    let mut y = vec![0.0f32; x.len()];
    for (i, &xi) in x.iter().enumerate() {
        if xi == 0.0 {
            continue;
        }
        for (k, &hk) in h.iter().enumerate() {
            if let Some(v) = y.get_mut(i + k) {
                *v += xi * hk;
            }
        }
    }
    y
}

/// Passe `mic` et `reference` trame par trame ; renvoie la sortie et le temps de calcul moyen
/// d'une trame (s).
fn cancel(aec: &mut EchoCanceller, mic: &[f32], reference: &[f32]) -> (Vec<f32>, f64) {
    let mut out = Vec::with_capacity(mic.len());
    let started = Instant::now();
    let mut frames = 0;
    for (m, r) in mic
        .as_chunks::<FRAME>()
        .0
        .iter()
        .zip(reference.as_chunks::<FRAME>().0.iter())
    {
        out.extend(aec.process(m, r));
        frames += 1;
    }
    (
        out,
        started.elapsed().as_secs_f64() / f64::from(frames.max(1)),
    )
}

/// Parole d'Ifa (référence), suivie de 0,5 s de silence, et son écho dans la pièce.
fn echo_scene() -> (Vec<f32>, Vec<f32>) {
    let mut reference = wav_pcm("ifa_speech_ref.wav");
    reference.resize(reference.len().next_multiple_of(FRAME) + 16 * FRAME, 0.0);
    let echo = convolve(&reference, &room_ir());
    (reference, echo)
}

#[test]
fn new_rejects_degenerate_sizes() {
    assert!(EchoCanceller::new(0, AEC_TAIL_MS).is_err());
    assert!(EchoCanceller::new(FRAME, 0).is_err());
    assert!(EchoCanceller::new(FRAME, AEC_TAIL_MS).is_ok());
}

#[test]
fn passthrough_when_no_reference() {
    let mut aec = EchoCanceller::new(FRAME, AEC_TAIL_MS).unwrap();
    let mic = wav_pcm("owner_fa_stop.wav");
    let silence = vec![0.0; FRAME];
    for m in mic.as_chunks::<FRAME>().0.iter() {
        assert_eq!(aec.process(m, &silence), m);
        assert!(!aec.active());
    }
}

/// La référence se tait : l'annulation continue le temps de la queue d'écho, puis repasse en
/// passage direct au bout de 500 ms.
#[test]
fn goes_idle_500ms_after_the_reference_stops() {
    let mut aec = EchoCanceller::new(FRAME, AEC_TAIL_MS).unwrap();
    let mut rnd = Lcg(11);
    let reference: Vec<f32> = (0..32 * FRAME).map(|_| 0.1 * rnd.next()).collect();
    let echo = convolve(&reference, &room_ir());
    let silence = vec![0.0; FRAME];
    for (m, r) in echo
        .as_chunks::<FRAME>()
        .0
        .iter()
        .zip(reference.as_chunks::<FRAME>().0.iter())
    {
        aec.process(m, r);
        assert!(aec.active());
    }
    let mic = vec![0.01; FRAME];
    // 15 trames (480 ms) de référence muette : toujours actif ; à la 16e (512 ms) : repos.
    for i in 1..=16 {
        aec.process(&mic, &silence);
        assert_eq!(aec.active(), i < 16, "trame silencieuse {i}");
    }
    assert_eq!(aec.process(&mic, &silence), mic);
}

#[test]
fn reduces_echo() {
    let (reference, echo) = echo_scene();
    let mut rnd = Lcg(3);
    let mic: Vec<f32> = echo.iter().map(|&e| e + 1e-4 * rnd.next()).collect();
    let mut aec = EchoCanceller::new(FRAME, AEC_TAIL_MS).unwrap();
    let (out, per_frame) = cancel(&mut aec, &mic, &reference);
    let half = mic.len() / 2;
    let erle = db(energy(&mic[half..]) / energy(&out[half..]));
    eprintln!(
        "ERLE seconde moitié : {erle:.1} dB ; {:.3} ms par trame de 32 ms ({:.2} % d'un cœur)",
        per_frame * 1e3,
        per_frame * 100.0 / 0.032
    );
    assert!(erle >= 10.0, "ERLE {erle:.1} dB");
}

/// L'utilisateur parle par-dessus l'écho (double parole) : sa voix sort de l'annulation
/// presque intacte (l'écart à sa voix seule reste bien en dessous de sa voix).
#[test]
fn keeps_the_near_end_voice_during_double_talk() {
    let (reference, echo) = echo_scene();
    let (mic, user, at) = with_user_voice(&echo, 0.0);
    let mut aec = EchoCanceller::new(FRAME, AEC_TAIL_MS).unwrap();
    let (out, _) = cancel(&mut aec, &mic, &reference);
    let window = at..at + wav_pcm("owner_fa_stop.wav").len();
    let residual: Vec<f32> = window.clone().map(|i| out[i] - user[i]).collect();
    let raw: Vec<f32> = window.clone().map(|i| mic[i] - user[i]).collect();
    let user_e = energy(&user[window]);
    let after = db(energy(&residual) / user_e);
    let before = db(energy(&raw) / user_e);
    eprintln!("écho résiduel / voix : {before:.1} dB au micro, {after:.1} dB après annulation");
    assert!(after <= before - 6.0, "{before:.1} → {after:.1} dB");
}

/// Ajoute « Fa, stop » à `echo`, `echo_db` au-dessus de la voix (écho actif contre voix
/// active) ; renvoie (micro, voix seule, début de la voix).
fn with_user_voice(echo: &[f32], echo_db: f32) -> (Vec<f32>, Vec<f32>, usize) {
    let stop = wav_pcm("owner_fa_stop.wav");
    let gain = rms_active(&stop) * 10f32.powf(echo_db / 20.0) / rms_active(echo);
    let at = (2.4 * SAMPLE_RATE as f32) as usize;
    let mut user = vec![0.0f32; echo.len()];
    user[at..at + stop.len()].copy_from_slice(&stop);
    let mic = echo
        .iter()
        .zip(&user)
        .map(|(&e, &u)| e * gain + u)
        .collect();
    (mic, user, at)
}

fn segment(pcm: Vec<f32>) -> Segment {
    let speech_ms = pcm.len() as u64 * 1000 / u64::from(SAMPLE_RATE);
    Segment {
        pcm,
        start_ms: 0,
        truncated: false,
        speech_ms,
    }
}

/// « Fa, stop » dit pendant qu'Ifa parle, au même niveau que l'écho et 6 dB en dessous : après annulation, `TranscriptWake` en mode parole entend l'interruption ;
/// l'écho seul ne déclenche rien.
#[test]
#[ignore = "exige ggml-base.bin et ggml-small-q5_1.bin (IFA_MODELS_DIR)"]
fn stop_survives_echo() {
    let Some(dir) = std::env::var_os("IFA_MODELS_DIR") else {
        eprintln!("IFA_MODELS_DIR non défini : test ignoré (voir README, section « Modèles »)");
        return;
    };
    let paths = ModelPaths {
        dir: PathBuf::from(dir),
    };
    let mut detector = TranscriptWake::with_models(&paths, 8, WakeWords::default());
    detector.set_speaking(true);
    let (reference, echo) = echo_scene();
    let len = wav_pcm("owner_fa_stop.wav").len();
    // Segment tel que le découperait le VAD autour de la voix : 0,2 s avant, 0,3 s après.
    let around = |x: &[f32], at: usize| x[at - 3_200..at + len + 4_800].to_vec();
    let mut outcomes = Vec::new();
    for echo_db in [0.0f32, 6.0] {
        let (mic, _, at) = with_user_voice(&echo, echo_db);
        let gain = rms_active(&wav_pcm("owner_fa_stop.wav")) * 10f32.powf(echo_db / 20.0)
            / rms_active(&echo);
        let echo_only: Vec<f32> = echo.iter().map(|&e| e * gain).collect();
        let mut aec = EchoCanceller::new(FRAME, AEC_TAIL_MS).unwrap();
        let (out, _) = cancel(&mut aec, &mic, &reference);
        let mut aec = EchoCanceller::new(FRAME, AEC_TAIL_MS).unwrap();
        let (out_echo, _) = cancel(&mut aec, &echo_only, &reference);
        let raw = detector.check(&segment(around(&mic, at))).unwrap();
        let cancelled = detector.check(&segment(around(&out, at))).unwrap();
        let echo_alone = detector.check(&segment(around(&out_echo, at))).unwrap();
        eprintln!(
            "écho {echo_db:+} dB : micro brut {raw:?}, après annulation {cancelled:?}, \
             écho seul après annulation {echo_alone:?}"
        );
        outcomes.push((echo_db, cancelled, echo_alone));
    }
    for (echo_db, cancelled, echo_alone) in outcomes {
        assert_eq!(cancelled, WakeMatch::Stop, "écho {echo_db:+} dB");
        assert_eq!(echo_alone, WakeMatch::None, "écho seul {echo_db:+} dB");
    }
}

/// Référence de bruit (6 s) et son écho, pour faire converger le filtre.
fn noise_scene(seconds: usize, seed: u64) -> (Vec<f32>, Vec<f32>) {
    let mut rnd = Lcg(seed);
    let reference: Vec<f32> = (0..seconds * SAMPLE_RATE as usize)
        .map(|_| 0.1 * rnd.next())
        .collect();
    let echo = convolve(&reference, &room_ir());
    (reference, echo)
}

/// Le chemin d'écho change d'un coup (casque branché, volume baissé) : le filtre convergé
/// n'ajoute pas l'écho d'avant à la sortie. Au plus 3 dB de plus que le micro sur les trois
/// premières trames, puis jamais plus que le micro (0,5 dB de marge).
#[test]
fn output_is_never_louder_than_the_mic_after_an_echo_path_change() {
    for gain in [0.0f32, 0.1] {
        let (reference, echo) = noise_scene(9, 21);
        let change = (6 * SAMPLE_RATE as usize).next_multiple_of(FRAME);
        let mut rnd = Lcg(4);
        let mic: Vec<f32> = echo
            .iter()
            .enumerate()
            .map(|(i, &e)| if i < change { e } else { e * gain } + 1e-3 * rnd.next())
            .collect();
        let mut aec = EchoCanceller::new(FRAME, AEC_TAIL_MS).unwrap();
        let (out, _) = cancel(&mut aec, &mic, &reference);
        let before = change - 2 * SAMPLE_RATE as usize..change;
        assert!(
            db(energy(&mic[before.clone()]) / energy(&out[before])) > 10.0,
            "convergence avant le changement"
        );
        for (i, start) in (change..out.len() - FRAME).step_by(FRAME).enumerate() {
            let frame = start..start + FRAME;
            let louder = db(energy(&out[frame.clone()]) / energy(&mic[frame]));
            let limit = if i < 3 { 3.0 } else { 0.5 };
            assert!(
                louder <= limit,
                "gain {gain} : trame {i} après le changement, sortie {louder:+.1} dB au-dessus du micro"
            );
        }
    }
}

/// Un échantillon non fini (micro ou référence) ne contamine pas le filtre : la sortie reste
/// finie et l'annulation reprend.
#[test]
fn recovers_from_non_finite_samples() {
    let (mut reference, echo) = noise_scene(8, 5);
    let mut mic = echo.clone();
    mic[2 * SAMPLE_RATE as usize + 7] = f32::NAN;
    reference[3 * SAMPLE_RATE as usize + 11] = f32::INFINITY;
    mic[4 * SAMPLE_RATE as usize] = f32::NEG_INFINITY;
    let mut aec = EchoCanceller::new(FRAME, AEC_TAIL_MS).unwrap();
    let (out, _) = cancel(&mut aec, &mic, &reference);
    assert!(out.iter().all(|v| v.is_finite()), "sortie non finie");
    let tail = 6 * SAMPLE_RATE as usize..out.len();
    let erle = db(energy(&echo[tail.clone()]) / energy(&out[tail]));
    assert!(erle >= 10.0, "ERLE après reprise {erle:.1} dB");
}

/// Une trame micro d'une autre taille ressort telle quelle, mais le temps passe : 500 ms de
/// trames muettes, quelle que soit leur taille, mettent l'annulation au repos.
#[test]
fn wrong_size_frames_pass_through_and_count_as_time() {
    let (reference, echo) = noise_scene(1, 9);
    let mut aec = EchoCanceller::new(FRAME, AEC_TAIL_MS).unwrap();
    cancel(&mut aec, &echo, &reference);
    assert!(aec.active());
    let mic = vec![0.02f32; 256];
    let silence = vec![0.0f32; 256];
    for i in 1..=32 {
        assert_eq!(aec.process(&mic, &silence), mic);
        // 31 × 256 = 7 936 < 8 000 échantillons ; 32 × 256 = 8 192.
        assert_eq!(aec.active(), i < 32, "trame courte {i}");
    }
}

/// Le filtre a convergé (sortie ≥ 10 dB sous le micro pendant la lecture) : l'état reste acquis
/// d'une réponse à l'autre (la pièce n'a pas changé), même après la mise au repos.
#[test]
fn convergence_is_kept_across_replies() {
    let (reference, echo) = echo_scene();
    let mut aec = EchoCanceller::new(FRAME, AEC_TAIL_MS).unwrap();
    assert!(!aec.converged());
    let mut converged_at = None;
    for (i, (m, r)) in echo
        .as_chunks::<FRAME>()
        .0
        .iter()
        .zip(reference.as_chunks::<FRAME>().0.iter())
        .enumerate()
    {
        aec.process(m, r);
        if aec.converged() && converged_at.is_none() {
            converged_at = Some(i);
        }
    }
    let at = converged_at.expect("convergé pendant la phrase");
    eprintln!("convergé après {} ms", at * 32);
    assert!(at > 3, "pas de convergence instantanée");
    // Repos (1 s sans référence), puis nouvelle réponse : toujours convergé dès la 1re trame.
    let silence = vec![0.0; FRAME];
    for _ in 0..32 {
        aec.process(&silence, &silence);
    }
    assert!(!aec.active());
    assert!(aec.converged());
    let (m, r) = (&echo[..FRAME], &reference[..FRAME]);
    aec.process(m, r);
    assert!(aec.converged());
}

/// Sans écho dans le micro (casque), rien ne converge : la sortie n'est pas sous le micro.
#[test]
fn no_echo_means_not_converged() {
    let (reference, _) = echo_scene();
    let mut rnd = Lcg(5);
    let mut aec = EchoCanceller::new(FRAME, AEC_TAIL_MS).unwrap();
    for r in reference.as_chunks::<FRAME>().0.iter() {
        let mic: Vec<f32> = (0..FRAME).map(|_| 0.01 * rnd.next()).collect();
        aec.process(&mic, r);
        assert!(!aec.converged());
    }
}
