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
