//! Speed, memory and French word error rate of the transcription library's models on the
//! fixtures (`#[ignore]`: needs the pinned files). One model per run, so the peak memory is
//! that model's:
//! `IFA_MODELS_DIR=... IFA_STT_MODEL=canary_180m_flash cargo test -p ifa-voice --release \
//!  --test owner_stt_library -- --ignored --nocapture`.
//! Prints one JSON line: load seconds, × real time (audio seconds / decode seconds), peak RSS.

use ifa_voice::{
    stt_model, timed_transcriber, AudioSource, Lang, ModelPaths, Streaming, WavSource, SAMPLE_RATE,
};
use std::path::PathBuf;
use std::time::Instant;

mod common;
use common::{edits, norm};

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

fn peak_rss_mb() -> f64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: getrusage fills the struct it is handed.
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    // Bytes on macOS, kilobytes on Linux.
    let scale = if cfg!(target_os = "macos") {
        1024.0 * 1024.0
    } else {
        1024.0
    };
    usage.ru_maxrss as f64 / scale
}

#[test]
#[ignore = "needs the model's files in IFA_MODELS_DIR and IFA_STT_MODEL"]
fn measure_one_model() {
    let id = std::env::var("IFA_STT_MODEL").expect("IFA_STT_MODEL");
    let model = stt_model(&id).expect("catalog model");
    let paths = ModelPaths {
        dir: PathBuf::from(std::env::var_os("IFA_MODELS_DIR").expect("IFA_MODELS_DIR")),
    };
    let manifest: Vec<serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string(fixture("manifest.json")).unwrap()).unwrap();
    let clips: Vec<(Vec<f32>, String)> = manifest
        .iter()
        .filter(|c| {
            !matches!(
                c["file"].as_str().unwrap(),
                "noise_fan_10s.wav" | "silence_5s.wav"
            )
        })
        .map(|c| {
            (
                wav_pcm(c["file"].as_str().unwrap()),
                c["text"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let threads = 4;
    let base_rss = peak_rss_mb();
    let (mut errors, mut total, mut audio_s, mut decode_s) = (0, 0, 0.0, 0.0);
    let load_s;
    if model.streaming {
        let t = Instant::now();
        let live = Streaming::new(model, &paths, threads).expect("load");
        load_s = t.elapsed().as_secs_f64();
        for (pcm, text) in &clips {
            let mut s = live.session(Lang::Fr);
            let t = Instant::now();
            // 100 ms at a time, as the microphone hands them over.
            for chunk in pcm.chunks(SAMPLE_RATE as usize / 10) {
                s.push(chunk);
            }
            let words = s.finish();
            decode_s += t.elapsed().as_secs_f64();
            audio_s += pcm.len() as f64 / SAMPLE_RATE as f64;
            let heard: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
            let (want, got) = (norm(text), norm(&heard.join(" ")));
            errors += edits(&want, &got);
            total += want.len();
        }
    } else {
        let mut asr = timed_transcriber(model, &paths, threads);
        let t = Instant::now();
        asr.transcribe_timed(&clips[0].0[..SAMPLE_RATE as usize], Lang::Fr)
            .expect("load");
        load_s = t.elapsed().as_secs_f64();
        for (pcm, text) in &clips {
            let t = Instant::now();
            let words = asr.transcribe_timed(pcm, Lang::Fr).expect("transcribe");
            decode_s += t.elapsed().as_secs_f64();
            audio_s += pcm.len() as f64 / SAMPLE_RATE as f64;
            let heard: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
            let (want, got) = (norm(text), norm(&heard.join(" ")));
            errors += edits(&want, &got);
            total += want.len();
        }
    }
    println!(
        "{}",
        serde_json::json!({
            "model": id,
            "loadS": (load_s * 10.0).round() / 10.0,
            "xRealTime": (audio_s / decode_s * 10.0).round() / 10.0,
            "audioS": audio_s.round(),
            "peakRssMb": peak_rss_mb().round(),
            "rssBeforeMb": base_rss.round(),
            "werFrFixtures": (1000.0 * errors as f64 / total as f64).round() / 10.0,
        })
    );
}
