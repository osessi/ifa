//! Parakeet, diarization and the two ONNX Runtimes with the real models (all `#[ignore]`).
//! `IFA_MODELS_DIR` holds the pinned files under their `scripts/models.json` names:
//! `IFA_MODELS_DIR=... cargo test -p ifa-voice --test owner_asr -- --ignored`.
//! The Windows CI job runs `same_process_ort_and_sherpa` with Silero, pyannote and WeSpeaker only.

use ifa_voice::{
    init_onnx, AudioSource, Diarizer, Lang, ModelPaths, Parakeet, Stt, TimedTranscriber,
    Transcriber, Vad, WavSource, WhisperSize, FRAME, SAMPLE_RATE,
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
    while let Some(frame) = source.next_frame().expect("frame") {
        pcm.extend_from_slice(&frame);
    }
    pcm
}

fn models() -> ModelPaths {
    let dir = std::env::var_os("IFA_MODELS_DIR").expect("IFA_MODELS_DIR (see README, « Modèles »)");
    ModelPaths {
        dir: PathBuf::from(dir),
    }
}

const U: [&str; 17] = [
    "zéro", "un", "deux", "trois", "quatre", "cinq", "six", "sept", "huit", "neuf", "dix", "onze",
    "douze", "treize", "quatorze", "quinze", "seize",
];

/// French spelling of 0..=99 (the fixtures' numbers), as `spikes/s3-stt/wer.py` does.
fn spell(n: usize) -> String {
    let tens = [
        "",
        "",
        "vingt",
        "trente",
        "quarante",
        "cinquante",
        "soixante",
    ];
    match n {
        0..=16 => U[n].into(),
        17..=19 => format!("dix {}", U[n - 10]),
        20..=69 => match n % 10 {
            0 => tens[n / 10].into(),
            1 => format!("{} et un", tens[n / 10]),
            u => format!("{} {}", tens[n / 10], U[u]),
        },
        71 => "soixante et onze".into(),
        70..=79 => format!("soixante {}", spell(n - 60)),
        80 => "quatre vingt".into(),
        _ => format!("quatre vingt {}", spell(n - 80)),
    }
}

/// Words compared for the WER: lower case, punctuation, hyphens and apostrophes dropped,
/// digits spelled out (« 15h30 » → « quinze heures trente »).
fn norm(text: &str) -> Vec<String> {
    let mut out = String::new();
    let lower = text.to_lowercase();
    let mut chars = lower.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(d) = c.to_digit(10) {
            let mut n = d as usize;
            while let Some(d) = chars.peek().and_then(|c| c.to_digit(10)) {
                n = n * 10 + d as usize;
                chars.next();
            }
            out.push_str(&format!(" {} ", spell(n)));
            if chars.peek() == Some(&'h') {
                chars.next();
                out.push_str(" heures ");
            }
        } else if c.is_alphanumeric() {
            out.push(c);
        } else {
            out.push(' ');
        }
    }
    out.split_whitespace().map(String::from).collect()
}

fn edits(a: &[String], b: &[String]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, y) in b.iter().enumerate() {
            cur.push(
                (prev[j + 1] + 1)
                    .min(cur[j] + 1)
                    .min(prev[j] + usize::from(x != y)),
            );
        }
        prev = cur;
    }
    prev[b.len()]
}

#[test]
fn wer_normaliser_spells_numbers() {
    assert_eq!(
        norm("Il est 15h30, à 29 ans.").join(" "),
        "il est quinze heures trente à vingt neuf ans"
    );
    assert_eq!(spell(71), "soixante et onze");
    assert_eq!(spell(80), "quatre vingt");
}

/// S3 measured 3.3 % on these 13 clips (Intel, 4 threads); the bar is that plus 2 points.
#[test]
#[ignore = "needs the Parakeet files in IFA_MODELS_DIR"]
fn parakeet_fixtures_wer_within_s3() {
    let manifest: Vec<serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string(fixture("manifest.json")).unwrap()).unwrap();
    let mut asr = Parakeet::new(&models(), 4);
    let (mut errors, mut total) = (0, 0);
    for clip in &manifest {
        let file = clip["file"].as_str().unwrap();
        if matches!(file, "noise_fan_10s.wav" | "silence_5s.wav") {
            continue;
        }
        let pcm = wav_pcm(file);
        let words = asr.transcribe_timed(&pcm, Lang::Fr).expect("Parakeet");
        let length = pcm.len() as f32 / SAMPLE_RATE as f32;
        for w in &words {
            assert!(
                0.0 <= w.start && w.start <= w.end && w.end <= length,
                "{file}: {w:?}"
            );
        }
        assert!(
            words.windows(2).all(|p| p[0].start <= p[1].start),
            "{file}: times in order"
        );
        let heard: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        let (want, got) = (norm(clip["text"].as_str().unwrap()), norm(&heard.join(" ")));
        errors += edits(&want, &got);
        total += want.len();
    }
    let wer = 100.0 * errors as f64 / total as f64;
    println!("Parakeet WER {wer:.1} % ({errors}/{total} words)");
    assert!(wer <= 5.3, "WER {wer:.1} %");
}

/// The S3 three-voice meeting (`spikes/s3-stt/gen_audio.py`, macOS `say`, not committed) in
/// `IFA_MEETING_WAV`: S3 found the 3 voices (plus a 2 s stray), DER 9.4 %.
#[test]
#[ignore = "needs pyannote and WeSpeaker in IFA_MODELS_DIR and IFA_MEETING_WAV"]
fn diarizer_finds_the_meeting_voices() {
    let wav = std::env::var_os("IFA_MEETING_WAV").expect("IFA_MEETING_WAV");
    let mut source = WavSource::open(PathBuf::from(wav)).expect("16 kHz mono WAV");
    let mut pcm = Vec::new();
    while let Some(frame) = source.next_frame().expect("frame") {
        pcm.extend_from_slice(&frame);
    }
    let turns = Diarizer::new(&models(), 4)
        .diarize(&pcm)
        .expect("diarization");
    let length = pcm.len() as f32 / SAMPLE_RATE as f32;
    assert!(
        turns.windows(2).all(|p| p[0].start <= p[1].start),
        "turns by start time"
    );
    assert!(turns
        .iter()
        .all(|t| 0.0 <= t.start && t.start < t.end && t.end <= length + 0.1));
    let mut speech = std::collections::BTreeMap::<u32, f32>::new();
    for t in &turns {
        *speech.entry(t.speaker).or_default() += t.end - t.start;
    }
    println!("speech per speaker: {speech:?}");
    assert!(
        speech.values().filter(|&&s| s >= 5.0).count() >= 3,
        "{speech:?}"
    );
}

/// ONNX Runtime 1.23.2 loaded by `ort` and sherpa-onnx's static ONNX Runtime in one process,
/// interleaved, plus whisper.cpp and Parakeet when their files are there (S3 « mixed »).
#[test]
#[ignore = "needs ONNX Runtime, Silero, pyannote and WeSpeaker in IFA_MODELS_DIR"]
fn same_process_ort_and_sherpa() {
    let paths = models();
    let ort = if cfg!(windows) {
        paths.dir.join("onnxruntime.dll")
    } else {
        paths.onnxruntime_dylib()
    };
    init_onnx(&ort).expect("ONNX Runtime 1.23.2");
    let speech = wav_pcm("owner_enroll_30s.wav");
    let mut vad = Vad::new(&paths).expect("Silero through ort");
    let mut vad_pass = || {
        vad.reset();
        let frames = speech
            .as_chunks::<FRAME>()
            .0
            .iter()
            .filter(|f| vad.prob(&f[..]).unwrap() > 0.5)
            .count();
        assert!(frames > 100, "speech frames {frames}");
    };
    vad_pass();
    let turns = Diarizer::new(&paths, 2)
        .diarize(&speech)
        .expect("sherpa diarizer");
    assert!(!turns.is_empty());
    vad_pass();
    if paths.parakeet().iter().all(|p| p.is_file()) {
        let words = Parakeet::new(&paths, 4)
            .transcribe_timed(&speech, Lang::Fr)
            .expect("Parakeet");
        assert!(words.len() > 50, "{} words", words.len());
        vad_pass();
    }
    if paths.whisper(WhisperSize::SmallQ5_1).is_file() {
        let cmd = wav_pcm("owner_ifa_cmd_1.wav");
        let mut stt = Stt::new(&paths, WhisperSize::SmallQ5_1, 4);
        assert!(!stt
            .transcribe(&cmd, Lang::Fr, None)
            .expect("whisper")
            .is_empty());
        // Whisper's word timestamps (the « Whisper » choice of dictation).
        let words = stt.transcribe_timed(&cmd, Lang::Fr).expect("whisper timed");
        let length = cmd.len() as f32 / SAMPLE_RATE as f32;
        assert!(words.len() >= 2, "{} words", words.len());
        assert!(words
            .iter()
            .all(|w| 0.0 <= w.start && w.start <= w.end && w.end <= length + 0.1));
        vad_pass();
    }
}
