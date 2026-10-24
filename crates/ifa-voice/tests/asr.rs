//! Timed recognition for dictation and meetings (no model needed: fake engines and tampered
//! files). With the models: `tests/owner_asr.rs`.

use ifa_voice::asr::AsrEngine;
use ifa_voice::stt::Engine;
use ifa_voice::{
    default_asr, split_for_model, transcribe_chunks, AsrModel, Diarizer, Lang, ModelPaths,
    Parakeet, Stt, TimedTranscriber, TimedWord, VoiceError, PARAKEET_SUPPORTED, SAMPLE_RATE,
};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

const SR: usize = SAMPLE_RATE as usize;

fn word(text: &str, start: f32, end: f32) -> TimedWord {
    TimedWord {
        text: text.into(),
        start,
        end,
    }
}

#[test]
fn default_asr_prefers_parakeet_when_present() {
    let all = [AsrModel::WhisperSmall, AsrModel::ParakeetV3];
    let expected = if PARAKEET_SUPPORTED {
        AsrModel::ParakeetV3
    } else {
        AsrModel::WhisperSmall
    };
    assert_eq!(default_asr(false, 8, &all), expected);
    assert_eq!(default_asr(true, 16, &all), expected);
}

#[test]
fn default_asr_falls_back_to_whisper_small() {
    assert_eq!(default_asr(false, 8, &[]), AsrModel::WhisperSmall);
    assert_eq!(
        default_asr(true, 32, &[AsrModel::WhisperTurbo]),
        AsrModel::WhisperSmall
    );
}

fn temp_models(name: &str) -> ModelPaths {
    let dir = std::env::temp_dir().join(format!("ifa-asr-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    ModelPaths { dir }
}

#[test]
fn unverified_model_never_loads() {
    let paths = temp_models("tampered");
    for f in paths
        .parakeet()
        .iter()
        .chain([&paths.pyannote_segmentation(), &paths.wespeaker()])
    {
        std::fs::write(f, b"not the pinned model").unwrap();
    }
    // Refused before sherpa-onnx sees the files (on every platform, linked or not).
    let err = Parakeet::new(&paths, 4)
        .transcribe_timed(&[0.0; SR], Lang::Fr)
        .unwrap_err();
    assert!(matches!(err, VoiceError::InvalidModel(_)), "{err:?}");
    let err = Diarizer::new(&paths, 4)
        .diarize(&vec![0.0; 3 * SR])
        .unwrap_err();
    assert!(matches!(err, VoiceError::InvalidModel(_)), "{err:?}");
    let _ = std::fs::remove_dir_all(&paths.dir);

    let empty = temp_models("missing");
    let err = Parakeet::new(&empty, 4)
        .transcribe_timed(&[0.0; SR], Lang::Fr)
        .unwrap_err();
    assert!(matches!(err, VoiceError::ModelMissing(_)), "{err:?}");
    let _ = std::fs::remove_dir_all(&empty.dir);
}

#[test]
fn diarizer_skips_clips_under_two_seconds() {
    // No model is touched for a clip too short to tell voices apart.
    let paths = temp_models("short");
    assert_eq!(Diarizer::new(&paths, 2).diarize(&[0.0; SR]), Ok(vec![]));
    let _ = std::fs::remove_dir_all(&paths.dir);
}

#[test]
fn split_for_model_bounds_chunks() {
    // 90 min of a tone with a 200 ms pause every 7 s: each cut must land in a pause.
    let total = 90 * 60 * SR;
    let (period, gap) = (7 * SR, SR / 5);
    let pcm: Vec<f32> = (0..total)
        .map(|i| {
            if i % period < period - gap {
                ((i % 37) as f32 / 37.0 - 0.5) * 0.4
            } else {
                0.0
            }
        })
        .collect();
    let max_s = 20.0;
    let chunks = split_for_model(&pcm, SAMPLE_RATE, max_s);
    assert!(chunks.len() > 270, "{} chunks", chunks.len());
    let mut next = 0;
    for &(offset, chunk) in &chunks {
        assert_eq!(offset, next, "chunks are contiguous and in order");
        assert!(
            chunk.len() as f64 <= max_s * SR as f64,
            "chunk of {} samples",
            chunk.len()
        );
        assert!(!chunk.is_empty());
        if offset > 0 {
            assert!(
                offset % period >= period - gap,
                "cut at {offset} is not in a pause"
            );
        }
        next = offset + chunk.len();
    }
    assert_eq!(next, pcm.len());
    assert_eq!(
        split_for_model(&pcm[..1000], SAMPLE_RATE, max_s),
        vec![(0, &pcm[..1000])]
    );
    assert!(split_for_model(&[], SAMPLE_RATE, max_s).is_empty());
    // A degenerate length still moves forward.
    assert!(split_for_model(&pcm[..SR], SAMPLE_RATE, 0.0).len() >= 10);
}

/// Answers one word at 0.30–0.50 s of whatever it is handed, and records the clip lengths.
struct OneWord(Vec<usize>);

impl TimedTranscriber for OneWord {
    fn transcribe_timed(&mut self, pcm: &[f32], _: Lang) -> Result<Vec<TimedWord>, VoiceError> {
        self.0.push(pcm.len());
        Ok(vec![word("mot", 0.30, 0.50), word("bord", 0.0, 0.05)])
    }
}

#[test]
fn words_offset_by_chunk_start() {
    let audio = vec![0.0; 6 * SR];
    let chunks = [(SR, &audio[SR..2 * SR]), (3 * SR, &audio[3 * SR..5 * SR])];
    let mut asr = OneWord(Vec::new());
    let words = transcribe_chunks(&mut asr, &chunks, 250, Lang::Fr).unwrap();
    // Each clip carries 250 ms of silence on both sides.
    assert_eq!(asr.0, vec![SR + SR / 2, 2 * SR + SR / 2]);
    let at = |i: usize| (words[i].start, words[i].end);
    let close =
        |(a, b): (f32, f32), (x, y): (f32, f32)| (a - x).abs() < 1e-4 && (b - y).abs() < 1e-4;
    assert!(close(at(0), (1.05, 1.25)), "{:?}", at(0));
    assert!(close(at(2), (3.05, 3.25)), "{:?}", at(2));
    // A word in the padding stays inside its stretch.
    assert!(close(at(1), (1.0, 1.0)), "{:?}", at(1));
    assert_eq!(words.len(), 4);
}

/// Hears one word at 0.5–0.7 s of each stretch.
struct FakeEngine;

impl AsrEngine for FakeEngine {
    fn decode(&mut self, _: &[f32]) -> Result<Vec<TimedWord>, VoiceError> {
        Ok(vec![word("mot", 0.5, 0.7)])
    }
}

fn fake_parakeet() -> (Parakeet, Arc<AtomicU32>) {
    let loads = Arc::new(AtomicU32::new(0));
    let counter = loads.clone();
    let p = Parakeet::with_loader(Box::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FakeEngine) as Box<dyn AsrEngine>)
    }));
    (p, loads)
}

#[test]
fn parakeet_loads_on_first_use_and_unloads_when_idle() {
    let (mut p, loads) = fake_parakeet();
    assert!(!p.is_loaded());
    assert_eq!(
        loads.load(Ordering::SeqCst),
        0,
        "nothing loaded before the first clip"
    );
    p.transcribe_timed(&[0.0; SR], Lang::Fr).unwrap();
    p.transcribe_timed(&[0.0; SR], Lang::Fr).unwrap();
    assert_eq!(loads.load(Ordering::SeqCst), 1);
    p.unload_if_idle(Duration::from_secs(3600));
    assert!(p.is_loaded(), "used just now");
    p.unload_if_idle(Duration::ZERO);
    assert!(!p.is_loaded());
    p.transcribe_timed(&[0.0; SR], Lang::Fr).unwrap();
    assert_eq!(loads.load(Ordering::SeqCst), 2, "reloaded on the next clip");
}

#[test]
fn long_dictation_is_cut_and_words_shifted() {
    let (mut p, _) = fake_parakeet();
    // 150 s (hands-free) with a pause at 115–116 s: two stretches, the second starting in it.
    let mut pcm = vec![0.3f32; 150 * SR];
    pcm[115 * SR..116 * SR].fill(0.0);
    let words = p.transcribe_timed(&pcm, Lang::Fr).unwrap();
    assert_eq!(words.len(), 2);
    assert!((words[0].start - 0.5).abs() < 1e-4);
    let cut = words[1].start - 0.5;
    assert!(
        (115.0..=116.0).contains(&cut),
        "second stretch starts at {cut}"
    );
    // A usual clip (here 40 s) is decoded whole, with no padding.
    let (mut p, _) = fake_parakeet();
    assert_eq!(
        p.transcribe_timed(&vec![0.1; 40 * SR], Lang::Fr).unwrap(),
        vec![word("mot", 0.5, 0.7)]
    );
}

struct TimedWhisper(Vec<TimedWord>);

impl Engine for TimedWhisper {
    fn run(&mut self, _: &[f32], _: Lang, _: Option<&str>, _: i32) -> Result<String, VoiceError> {
        unreachable!("the timed path never calls the command decoder")
    }

    fn run_timed(&mut self, _: &[f32], _: Lang) -> Result<Vec<TimedWord>, VoiceError> {
        Ok(self.0.clone())
    }
}

#[test]
fn whisper_timed_words_and_hallucination_filter() {
    let said = vec![word("Bonjour", 0.1, 0.4), word("Awa.", 0.4, 0.8)];
    let reply = said.clone();
    let mut stt = Stt::with_loader(Box::new(move || Ok(Box::new(TimedWhisper(reply.clone())))));
    assert_eq!(stt.transcribe_timed(&[0.0; SR], Lang::Fr).unwrap(), said);

    let credits = vec![
        word("Merci", 0.0, 0.2),
        word("d'avoir", 0.2, 0.4),
        word("regardé", 0.4, 0.8),
    ];
    let mut stt = Stt::with_loader(Box::new(move || {
        Ok(Box::new(TimedWhisper(credits.clone())))
    }));
    assert!(stt
        .transcribe_timed(&[0.0; SR], Lang::Fr)
        .unwrap()
        .is_empty());
}
