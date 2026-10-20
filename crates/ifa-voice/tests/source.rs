//! Tests des sources audio, du rééchantillonnage et du tampon circulaire.
//! Aucun test n'ouvre le micro : `MicSource` n'est vérifié que par compilation.

use ifa_voice::{
    AudioSource, MicSource, Resampler, Ring, VoiceError, WavSource, FRAME, SAMPLE_RATE,
};
use std::path::{Path, PathBuf};
use std::time::Instant;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// Écrit un WAV 16 bits (sinus) dans le dossier temporaire et renvoie son chemin.
fn write_sine(name: &str, rate: u32, channels: u16, seconds: f32, freq: f32, amp: f32) -> PathBuf {
    let path = std::env::temp_dir().join(format!("ifa-voice-{}-{name}", std::process::id()));
    let spec = hound::WavSpec {
        channels,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..(rate as f32 * seconds) as usize {
        let v = (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * amp;
        for _ in 0..channels {
            w.write_sample((v * i16::MAX as f32) as i16).unwrap();
        }
    }
    w.finalize().unwrap();
    path
}

fn drain(src: &mut impl AudioSource) -> Vec<[f32; FRAME]> {
    let mut frames = Vec::new();
    while let Some(f) = src.next_frame().unwrap() {
        frames.push(f);
    }
    frames
}

#[test]
fn constants() {
    assert_eq!(SAMPLE_RATE, 16_000);
    assert_eq!(FRAME, 512);
}

#[test]
fn wav_source_yields_512_frames() {
    let path = fixture("owner_ifa_cmd_1.wav");
    let samples = hound::WavReader::open(&path).unwrap().len() as usize;
    let mut src = WavSource::open(&path).unwrap();
    let frames = drain(&mut src);
    // Le dernier bloc partiel est complété par du silence.
    assert_eq!(frames.len(), samples.div_ceil(FRAME));
    assert!(
        frames.iter().flatten().any(|s| s.abs() > 0.05),
        "la voix doit être présente"
    );
    // Après la fin, la source reste à None.
    assert_eq!(src.next_frame().unwrap(), None);
}

#[test]
fn wav_44k_stereo_is_resampled_to_16k_mono() {
    let path = write_sine("44k-stereo.wav", 44_100, 2, 2.0, 440.0, 0.5);
    let mut src = WavSource::open(&path).unwrap();
    let frames = drain(&mut src);
    std::fs::remove_file(&path).ok();
    let expected = 2 * SAMPLE_RATE as usize / FRAME;
    assert!(
        frames.len().abs_diff(expected) <= 1,
        "{} trames, {expected} attendues",
        frames.len()
    );
    // Un sinus d'amplitude 0,5 a un RMS de 0,5/√2 ≈ 0,354 (milieu du signal).
    let mid = &frames[frames.len() / 2];
    let rms = (mid.iter().map(|s| s * s).sum::<f32>() / FRAME as f32).sqrt();
    assert!((rms - 0.354).abs() < 0.05, "rms = {rms}");
    // La fréquence est conservée : 440 Hz → environ 880 passages par zéro par seconde.
    let crossings = mid
        .windows(2)
        .filter(|w| w[0].signum() != w[1].signum())
        .count();
    let expected_crossings = (2.0 * 440.0 * FRAME as f32 / SAMPLE_RATE as f32) as usize;
    assert!(
        crossings.abs_diff(expected_crossings) <= 2,
        "{crossings} passages par zéro"
    );
}

#[test]
fn wav_16k_mono_is_not_altered() {
    let path = write_sine("16k-mono.wav", 16_000, 1, 0.5, 300.0, 0.5);
    let mut src = WavSource::open(&path).unwrap();
    let frames = drain(&mut src);
    std::fs::remove_file(&path).ok();
    assert_eq!(frames.len(), 8000usize.div_ceil(FRAME));
    let expected = (2.0 * std::f32::consts::PI * 300.0 * 100.0 / 16_000.0).sin() * 0.5;
    assert!((frames[0][100] - expected).abs() < 1e-3);
}

#[test]
fn wav_source_missing_file_is_an_audio_error() {
    let err = WavSource::open(Path::new("/nonexistent/x.wav"))
        .err()
        .unwrap();
    assert!(matches!(err, VoiceError::Audio(_)));
}

#[test]
fn wav_source_realtime_is_paced() {
    let path = write_sine("realtime.wav", 16_000, 1, 0.2, 300.0, 0.3);
    let mut src = WavSource::open(&path).unwrap().realtime(true);
    let start = Instant::now();
    let frames = drain(&mut src);
    std::fs::remove_file(&path).ok();
    // 0,2 s = 6,25 trames de 32 ms → 7 trames, cadencées à 32 ms.
    assert_eq!(frames.len(), 7);
    assert!(
        start.elapsed().as_millis() >= 6 * 32 - 5,
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn resampler_48k_to_16k_keeps_duration() {
    let mut r = Resampler::new(48_000).unwrap();
    let input: Vec<f32> = (0..48_000)
        .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin() * 0.5)
        .collect();
    let mut out = Vec::new();
    for chunk in input.chunks(1000) {
        r.process(chunk, &mut out).unwrap();
    }
    r.finish(&mut out).unwrap();
    assert_eq!(out.len(), 16_000);
}

#[test]
fn ring_keeps_last_1_5s() {
    let mut ring = Ring::new();
    assert!(ring.last(10).is_empty());
    ring.push(&[1.0, 2.0, 3.0]);
    assert_eq!(ring.last(10), vec![1.0, 2.0, 3.0]);

    let cap = SAMPLE_RATE as usize * 3 / 2;
    let data: Vec<f32> = (0..cap + 5000).map(|i| i as f32).collect();
    ring.push(&data[..7000]);
    ring.push(&data[7000..]);
    let all = ring.last(cap + 1000);
    assert_eq!(all.len(), cap, "capacité 1,5 s");
    assert_eq!(all, data[data.len() - cap..]);
    let tail = ring.last(100);
    assert_eq!(tail, data[data.len() - 100..]);
    // Un seul gros bloc plus long que la capacité.
    ring.push(&vec![0.5; cap * 2]);
    assert!(ring.last(cap).iter().all(|&s| s == 0.5));
}

#[test]
fn mic_source_compiles_but_is_never_constructed() {
    // Pointeur de fonction uniquement : le micro n'est jamais ouvert dans les tests.
    let _open: fn() -> Result<MicSource, VoiceError> = MicSource::open_default;
    let _dropped: fn(&MicSource) -> u64 = MicSource::dropped_samples;
    let _glitches: fn(&MicSource) -> u64 = MicSource::stream_glitches;
    fn assert_source<T: AudioSource>() {}
    assert_source::<MicSource>();
}

/// Écrit un WAV PCM 16 bits mono minimal avec un en-tête forgé (débit et canaux arbitraires).
fn write_crafted_header(name: &str, rate: u32, channels: u16) -> PathBuf {
    let path = std::env::temp_dir().join(format!("ifa-voice-{}-{name}", std::process::id()));
    let data: Vec<u8> = vec![0; 64];
    let block_align = channels.max(1) * 2;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&channels.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
    b.extend_from_slice(&block_align.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(data.len() as u32).to_le_bytes());
    b.extend_from_slice(&data);
    std::fs::write(&path, b).unwrap();
    path
}

#[test]
fn wav_with_zero_sample_rate_is_an_audio_error() {
    let path = write_crafted_header("rate0.wav", 0, 1);
    let result = WavSource::open(&path);
    std::fs::remove_file(&path).ok();
    assert!(
        matches!(result, Err(VoiceError::Audio(_))),
        "{:?}",
        result.err()
    );
}

#[test]
fn wav_with_zero_channels_is_an_audio_error() {
    let path = write_crafted_header("ch0.wav", 16_000, 0);
    let result = WavSource::open(&path);
    std::fs::remove_file(&path).ok();
    assert!(
        matches!(result, Err(VoiceError::Audio(_))),
        "{:?}",
        result.err()
    );
}

#[test]
fn crafted_header_is_readable_when_valid() {
    // Contrôle du générateur d'en-tête : un en-tête correct s'ouvre.
    let path = write_crafted_header("ok.wav", 16_000, 1);
    let result = WavSource::open(&path);
    std::fs::remove_file(&path).ok();
    assert!(result.is_ok(), "{:?}", result.err());
}
