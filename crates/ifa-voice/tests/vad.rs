//! Porte d'énergie, segmenteur et chaîne VAD.
//!
//! Les tests `#[ignore]` exigent Silero : `IFA_MODELS_DIR=... cargo test -p ifa-voice -- --ignored`.

use ifa_voice::{
    init_onnx, AudioSource, EnergyGate, ModelPaths, ProbSource, Segmenter, SegmenterCfg,
    VadPipeline, VoiceError, WavSource, FRAME, SAMPLE_RATE,
};
use std::path::PathBuf;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn wav_frames(name: &str) -> Vec<[f32; FRAME]> {
    let mut source = WavSource::open(fixture(name)).expect("fixture WAV");
    std::iter::from_fn(|| source.next_frame().expect("trame")).collect()
}

fn silence_frames(seconds: f32) -> Vec<[f32; FRAME]> {
    vec![[0.0; FRAME]; (seconds * SAMPLE_RATE as f32 / FRAME as f32) as usize]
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

/// Source de probabilités qui compte ses appels (remplace Silero).
struct CountingProb {
    calls: usize,
}

impl ProbSource for CountingProb {
    fn prob(&mut self, _frame: &[f32]) -> Result<f32, VoiceError> {
        self.calls += 1;
        Ok(0.9)
    }
    fn reset(&mut self) {}
}

fn tone(amplitude: f32) -> [f32; FRAME] {
    let mut frame = [0.0; FRAME];
    for (i, s) in frame.iter_mut().enumerate() {
        *s = amplitude * (i as f32 * 0.3).sin();
    }
    frame
}

#[test]
fn gate_opens_on_signal_and_holds_one_second() {
    let mut gate = EnergyGate::new();
    assert!(!gate.open(&[0.0; FRAME]));
    assert!(gate.open(&tone(0.3)));
    // 1 s de maintien (32 trames), puis fermeture.
    let held = (0..40).filter(|_| gate.open(&[0.0; FRAME])).count();
    assert_eq!(held, 32);
}

#[test]
fn gate_ignores_signal_below_floor() {
    let mut gate = EnergyGate::new();
    // Amplitude 0,001 : RMS ≈ −63 dBFS, sous le plancher de −50 dBFS.
    assert!(!gate.open(&tone(0.001)));
}

#[test]
fn silence_gives_no_segment() {
    let mut pipeline = VadPipeline::with_prob_source(CountingProb { calls: 0 });
    let mut segments = 0;
    for frame in silence_frames(5.0) {
        segments += usize::from(pipeline.push(&frame).unwrap().is_some());
    }
    assert_eq!(segments, 0);
    assert_eq!(
        pipeline.prob_source().calls,
        0,
        "Silero ne doit jamais être appelé"
    );
}

#[test]
fn long_speech_is_cut_at_15s() {
    let mut segmenter = Segmenter::new(SegmenterCfg::default());
    let frame = tone(0.3);
    let mut segments = Vec::new();
    // 20 s de parole forcée à 0,9, puis du silence.
    for _ in 0..625 {
        segments.extend(segmenter.push(&frame, 0.9));
    }
    assert_eq!(segments.len(), 1, "coupure unique à 15 s");
    assert!(segments[0].truncated);
    assert_eq!(segments[0].pcm.len(), 15 * SAMPLE_RATE as usize);
    assert_eq!(segments[0].start_ms, 0);
    for _ in 0..20 {
        segments.extend(segmenter.push(&[0.0; FRAME], 0.0));
    }
    assert_eq!(segments.len(), 2, "reprise après la coupure");
    assert!(!segments[1].truncated);
    assert_eq!(segments[1].start_ms, 15_000);
    assert!(segments[1].pcm.len() >= 5 * SAMPLE_RATE as usize);
}

#[test]
fn a_probability_equal_to_the_open_threshold_is_speech() {
    let cfg = SegmenterCfg::default();
    let mut segmenter = Segmenter::new(cfg);
    let frame = tone(0.3);
    let mut out = Vec::new();
    // Exactement au seuil d'ouverture : la parole commence et compte comme parole.
    for _ in 0..10 {
        out.extend(segmenter.push(&frame, cfg.open));
    }
    assert!(segmenter.in_speech(), "prob = open ouvre le segment");
    for _ in 0..10 {
        out.extend(segmenter.push(&[0.0; FRAME], 0.0));
    }
    assert_eq!(out.len(), 1);
    assert_eq!(
        out[0].speech_ms,
        10 * 32,
        "les 10 trames au seuil sont de la parole"
    );
}

#[test]
fn segmenter_applies_hysteresis_pre_roll_and_min_silence() {
    let mut segmenter = Segmenter::new(SegmenterCfg::default());
    let frame = tone(0.3);
    let mut out = Vec::new();
    for _ in 0..20 {
        out.extend(segmenter.push(&[0.0; FRAME], 0.0)); // 20 trames de silence (640 ms)
    }
    for _ in 0..10 {
        out.extend(segmenter.push(&frame, 0.9)); // parole
    }
    for _ in 0..5 {
        out.extend(segmenter.push(&frame, 0.4)); // entre 0,35 et 0,5 : ne clôt pas
    }
    for _ in 0..7 {
        out.extend(segmenter.push(&[0.0; FRAME], 0.1)); // 224 ms < 250 ms : ne clôt pas
    }
    assert!(out.is_empty());
    out.extend(segmenter.push(&frame, 0.9)); // la parole reprend, le silence repart de zéro
    for _ in 0..8 {
        out.extend(segmenter.push(&[0.0; FRAME], 0.1)); // 8 × 32 ms = 256 ms : clôture
    }
    assert_eq!(out.len(), 1);
    let seg = &out[0];
    assert!(!seg.truncated);
    // Pré-roll : 10 trames (≥ 300 ms) avant la 21e trame (index 20, à 640 ms).
    assert_eq!(seg.start_ms, 10 * 32);
    assert_eq!(seg.pcm.len(), (10 + 10 + 5 + 7 + 1 + 8) * FRAME);
}

#[test]
fn segment_speech_bounds() {
    // Same scenario as above: speech bounds are the first and last frames at or above the
    // opening threshold, in samples of `pcm` (pre-roll and closing silence excluded).
    let mut segmenter = Segmenter::new(SegmenterCfg::default());
    let frame = tone(0.3);
    let mut out = Vec::new();
    for _ in 0..20 {
        out.extend(segmenter.push(&[0.0; FRAME], 0.0));
    }
    for _ in 0..10 {
        out.extend(segmenter.push(&frame, 0.9));
    }
    for _ in 0..5 {
        out.extend(segmenter.push(&frame, 0.4)); // below the opening threshold: not speech
    }
    for _ in 0..7 {
        out.extend(segmenter.push(&[0.0; FRAME], 0.1));
    }
    out.extend(segmenter.push(&frame, 0.9));
    for _ in 0..8 {
        out.extend(segmenter.push(&[0.0; FRAME], 0.1));
    }
    assert_eq!(out.len(), 1);
    let seg = &out[0];
    assert_eq!(seg.start_sample, 10 * FRAME as u64);
    assert_eq!(seg.speech_start, 10 * FRAME, "after the 10 pre-roll frames");
    assert_eq!(seg.speech_end, (10 + 10 + 5 + 7 + 1) * FRAME);
}

#[test]
fn speech_bounds_of_truncated_and_flushed_segments() {
    let mut segmenter = Segmenter::new(SegmenterCfg::default());
    let frame = tone(0.3);
    let mut segments = Vec::new();
    for _ in 0..625 {
        segments.extend(segmenter.push(&frame, 0.9));
    }
    let max = 15 * SAMPLE_RATE as usize;
    assert_eq!((segments[0].speech_start, segments[0].speech_end), (0, max));
    // The cut falls inside frame 468: the next segment's speech starts at its next frame
    // (same rule as `segment_stream` in tools/wakeword).
    let flushed = segmenter.flush().expect("open segment flushed");
    assert_eq!(flushed.start_sample, max as u64);
    assert_eq!(flushed.speech_start, 469 * FRAME - max);
    assert_eq!(flushed.speech_end, 625 * FRAME - max);
    assert_eq!(flushed.speech_end, flushed.pcm.len());
    assert!(!flushed.truncated);
}

fn run_pipeline(pipeline: &mut VadPipeline, frames: &[[f32; FRAME]]) -> (usize, Vec<bool>) {
    let mut segments = 0;
    let mut gate = Vec::new();
    for frame in frames {
        segments += usize::from(pipeline.push(frame).expect("trame").is_some());
        gate.push(pipeline.gate_open());
    }
    (segments, gate)
}

#[test]
#[ignore = "exige les modèles : IFA_MODELS_DIR"]
fn four_commands_give_four_segments() {
    let Some(paths) = models_dir() else { return };
    init_onnx(&paths.onnxruntime_dylib()).expect("init ONNX Runtime");
    let mut pipeline = VadPipeline::new(&paths).expect("pipeline");
    let mut frames = silence_frames(0.5);
    for i in 1..=4 {
        frames.extend(wav_frames(&format!("owner_ifa_cmd_{i}.wav")));
        frames.extend(silence_frames(0.5));
    }
    let (segments, _) = run_pipeline(&mut pipeline, &frames);
    assert_eq!(segments, 4);
}

#[test]
#[ignore = "exige les modèles : IFA_MODELS_DIR"]
fn fan_noise_does_not_open_forever() {
    let Some(paths) = models_dir() else { return };
    init_onnx(&paths.onnxruntime_dylib()).expect("init ONNX Runtime");
    let mut pipeline = VadPipeline::new(&paths).expect("pipeline");
    let frames = wav_frames("noise_fan_10s.wav");
    assert!(frames.len() > 300);
    let (segments, gate) = run_pipeline(&mut pipeline, &frames);
    assert_eq!(segments, 0);
    let three_seconds = 3 * SAMPLE_RATE as usize / FRAME;
    assert!(
        gate[three_seconds..].iter().all(|open| !open),
        "la porte doit rester fermée après 3 s de bruit appris"
    );
}

fn rms_of(frame: &[f32]) -> f32 {
    (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt()
}

#[test]
fn speech_without_leading_silence_does_not_deafen_the_gate() {
    for name in [
        "owner_ifa_cmd_1.wav",
        "owner_ifa_cmd_2.wav",
        "owner_ifa_cmd_3.wav",
        "owner_ifa_cmd_4.wav",
        "owner_enroll_30s.wav",
    ] {
        let frames = wav_frames(name);
        let start = frames.iter().position(|f| rms_of(f) > 0.01).unwrap();
        let mut gate = EnergyGate::new();
        let mut speech_levels = Vec::new();
        for frame in &frames[start..] {
            let open = gate.open(frame);
            if rms_of(frame) > 0.02 {
                assert!(open, "{name} : parole ignorée par la porte");
                speech_levels.push(rms_of(frame));
            }
        }
        speech_levels.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = speech_levels[speech_levels.len() / 2];
        assert!(
            gate.noise_floor() < median / 6.0,
            "{name} : bruit appris {} trop proche de la parole {median}",
            gate.noise_floor()
        );
    }
}

fn quiet_fan() -> Vec<[f32; FRAME]> {
    let gain = 10f32.powf(-15.0 / 20.0);
    wav_frames("noise_fan_10s.wav")
        .into_iter()
        .map(|mut f| {
            f.iter_mut().for_each(|s| *s *= gain);
            f
        })
        .collect()
}

#[test]
fn quieter_fan_closes_the_gate_and_speech_still_opens_it() {
    let mut frames = quiet_fan();
    // Parole superposée au ventilateur à partir de 6 s.
    let speech_start = 6 * SAMPLE_RATE as usize / FRAME;
    let speech = wav_frames("owner_ifa_cmd_1.wav");
    for (frame, voice) in frames[speech_start..].iter_mut().zip(&speech) {
        frame.iter_mut().zip(voice).for_each(|(a, b)| *a += b);
    }
    let mut gate = EnergyGate::new();
    let opened: Vec<bool> = frames.iter().map(|f| gate.open(f)).collect();
    let three_seconds = 3 * SAMPLE_RATE as usize / FRAME;
    assert!(
        opened[three_seconds..speech_start].iter().all(|o| !o),
        "la porte doit se fermer sur le ventilateur seul"
    );
    assert!(
        opened[speech_start..speech_start + speech.len()]
            .iter()
            .any(|o| *o),
        "la parole doit rouvrir la porte"
    );
}

#[test]
fn flush_emits_the_command_cut_by_the_end_of_stream() {
    let mut segmenter = Segmenter::new(SegmenterCfg::default());
    let frame = tone(0.3);
    assert!(segmenter.flush().is_none(), "rien à émettre au repos");
    for _ in 0..10 {
        assert!(segmenter.push(&frame, 0.9).is_none());
    }
    let seg = segmenter.flush().expect("segment en cours");
    assert!(!seg.truncated);
    assert_eq!(seg.pcm.len(), 10 * FRAME);
    assert!(segmenter.flush().is_none());
}

#[test]
#[ignore = "exige les modèles : IFA_MODELS_DIR"]
fn command_at_end_of_wav_is_flushed() {
    let Some(paths) = models_dir() else { return };
    init_onnx(&paths.onnxruntime_dylib()).expect("init ONNX Runtime");
    let mut pipeline = VadPipeline::new(&paths).expect("pipeline");
    let mut frames = silence_frames(0.5);
    let command = wav_frames("owner_ifa_cmd_1.wav");
    // Le flux s'arrête sur la dernière trame audible : aucun silence derrière.
    let last_audible = command.iter().rposition(|f| rms_of(f) > 0.01).unwrap();
    frames.extend(&command[..=last_audible]);
    let (segments, _) = run_pipeline(&mut pipeline, &frames);
    assert_eq!(segments, 0, "pas de silence final : rien avant flush");
    let seg = pipeline.flush().expect("segment vidé en fin de flux");
    assert!(!seg.truncated);
    assert!(seg.pcm.len() > SAMPLE_RATE as usize);
}

#[test]
fn default_min_speech_is_250ms() {
    assert_eq!(SegmenterCfg::default().min_speech_ms, 250);
}

#[test]
fn single_click_gives_no_segment() {
    let click = tone(0.8);
    // Clic isolé (une trame), suivi de silence puis de la fin du flux.
    let mut segmenter = Segmenter::new(SegmenterCfg::default());
    let mut out = Vec::new();
    for _ in 0..10 {
        out.extend(segmenter.push(&[0.0; FRAME], 0.0));
    }
    out.extend(segmenter.push(&click, 0.95));
    for _ in 0..20 {
        out.extend(segmenter.push(&[0.0; FRAME], 0.0));
    }
    assert!(out.is_empty(), "clic de 32 ms : aucun segment");
    // Même chose quand le flux s'arrête juste après le clic.
    let mut segmenter = Segmenter::new(SegmenterCfg::default());
    assert!(segmenter.push(&click, 0.95).is_none());
    assert!(
        segmenter.flush().is_none(),
        "clic en fin de flux : aucun segment"
    );
}

#[test]
fn speech_ms_counts_frames_above_the_open_threshold() {
    let mut segmenter = Segmenter::new(SegmenterCfg::default());
    let frame = tone(0.3);
    let mut out = Vec::new();
    for _ in 0..10 {
        out.extend(segmenter.push(&frame, 0.9)); // 320 ms de parole
    }
    for _ in 0..3 {
        out.extend(segmenter.push(&frame, 0.4)); // entre les seuils : pas comptées
    }
    for _ in 0..8 {
        out.extend(segmenter.push(&[0.0; FRAME], 0.0));
    }
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].speech_ms, 320);
}

#[test]
#[ignore = "exige les modèles : IFA_MODELS_DIR"]
fn real_command_has_plausible_speech_ms() {
    let Some(paths) = models_dir() else { return };
    init_onnx(&paths.onnxruntime_dylib()).expect("init ONNX Runtime");
    let mut pipeline = VadPipeline::new(&paths).expect("pipeline");
    let mut frames = silence_frames(0.5);
    let command = wav_frames("owner_ifa_cmd_1.wav");
    let audible_ms = command.iter().filter(|f| rms_of(&f[..]) > 0.01).count() as u64 * 32;
    frames.extend(&command);
    frames.extend(silence_frames(1.0));
    let mut segments = Vec::new();
    for frame in &frames {
        segments.extend(pipeline.push(frame).expect("trame"));
    }
    assert_eq!(segments.len(), 1);
    let seg = &segments[0];
    let pcm_ms = seg.pcm.len() as u64 * 1000 / u64::from(SAMPLE_RATE);
    eprintln!(
        "speech_ms = {}, audible = {audible_ms} ms, segment = {pcm_ms} ms",
        seg.speech_ms
    );
    assert!(seg.speech_ms >= 500, "{}", seg.speech_ms);
    assert!(seg.speech_ms <= pcm_ms, "{} > {pcm_ms}", seg.speech_ms);
    assert!(
        seg.speech_ms.abs_diff(audible_ms) * 2 <= audible_ms,
        "speech_ms {} trop loin de l'audible {audible_ms}",
        seg.speech_ms
    );
}

#[test]
fn louder_steady_noise_mid_stream_is_relearned() {
    // 3 s de silence (bruit appris : nul), puis un ventilateur fort qui démarre et ne
    // s'arrête plus : la porte s'ouvre, puis le réapprentissage doit la refermer.
    let fan = wav_frames("noise_fan_10s.wav");
    let mut frames = silence_frames(3.0);
    let noise_start = frames.len();
    frames.extend(fan.iter().cycle().take(fan.len() * 2));
    let mut gate = EnergyGate::new();
    let opened: Vec<bool> = frames.iter().map(|f| gate.open(f)).collect();
    assert!(
        opened[noise_start],
        "le bruit nouveau ouvre d'abord la porte"
    );
    let closes_at = noise_start + (4.5 * SAMPLE_RATE as f32 / FRAME as f32) as usize;
    let first_closed = opened[noise_start..]
        .iter()
        .position(|o| !o)
        .expect("la porte ne se referme jamais : bruit stationnaire non réappris");
    eprintln!(
        "porte refermée {} ms après le début du bruit",
        first_closed * 32
    );
    assert!(
        opened[closes_at..].iter().all(|o| !o),
        "la porte doit rester fermée 4,5 s après le début du bruit"
    );
}

#[test]
fn discard_drops_the_open_segment_and_its_pre_roll() {
    let mut segmenter = Segmenter::new(SegmenterCfg::default());
    let frame = tone(0.3);
    for _ in 0..20 {
        assert!(segmenter.push(&[0.0; FRAME], 0.0).is_none());
    }
    assert!(!segmenter.in_speech());
    for _ in 0..20 {
        assert!(segmenter.push(&frame, 0.9).is_none());
    }
    assert!(segmenter.in_speech());
    segmenter.discard();
    assert!(!segmenter.in_speech());
    // Plus rien du segment abandonné : le silence ne clôt rien, et la parole suivante repart
    // d'un segment neuf, sans l'ancien pré-roll.
    for _ in 0..10 {
        assert!(segmenter.push(&[0.0; FRAME], 0.0).is_none());
    }
    assert!(segmenter.flush().is_none());
    for _ in 0..10 {
        segmenter.push(&frame, 0.9);
    }
    let seg = segmenter.flush().expect("nouveau segment");
    assert_eq!(seg.pcm.len(), (10 + 10) * FRAME);
    assert_eq!(seg.speech_ms, 10 * 32);
}

#[test]
fn shorter_pre_roll_applies_to_the_audio_already_kept() {
    let mut segmenter = Segmenter::new(SegmenterCfg::default());
    let frame = tone(0.3);
    for _ in 0..20 {
        segmenter.push(&[0.0; FRAME], 0.0);
    }
    segmenter.set_pre_roll_ms(96);
    for _ in 0..10 {
        segmenter.push(&frame, 0.9);
    }
    let seg = segmenter.flush().expect("segment");
    // 3 trames (96 ms) de pré-roll au lieu de 10.
    assert_eq!(seg.pcm.len(), (3 + 10) * FRAME);
    assert_eq!(seg.start_ms, (20 - 3) * 32);

    let mut segmenter = Segmenter::new(SegmenterCfg::default());
    segmenter.set_pre_roll_ms(0);
    for _ in 0..5 {
        segmenter.push(&[0.0; FRAME], 0.0);
    }
    segmenter.push(&frame, 0.9);
    assert_eq!(segmenter.flush(), None, "trop peu de parole");
}
