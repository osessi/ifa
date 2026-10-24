//! Spike S3 (step 12): Parakeet TDT 0.6B v3 through sherpa-onnx next to Ifa's whisper.cpp and
//! ONNX Runtime 1.23.2 (load-dynamic) in ONE process. Throwaway measurement code.
//!
//! Usage: s3-stt-spike <mode> <threads> <args...>
//!   parakeet|whisper <threads> <wav>...      per-clip latency, RTF, text
//!   mixed <threads> <wav>                     Silero (ort) + whisper + Parakeet interleaved
//!   long parakeet|whisper <threads> <wav>     VAD-chunked long file (sherpa Silero VAD)
//!   diar <threads> <wav> <speakers> <seg.onnx> <emb.onnx>
//!   live <threads> <wav>                      re-decode a growing 10 s buffer every 1 s
//! Env: S3_PARAKEET (model dir), S3_IFA_MODELS (dir with silero_vad.onnx, ggml-small-q5_1.bin,
//! libonnxruntime.1.23.2.dylib).
use ifa_voice::{init_onnx, Lang, ModelPaths, Stt, Transcriber, Vad, WhisperSize};
use sherpa_onnx as so;
use std::path::PathBuf;
use std::time::Instant;

const SR: usize = 16_000;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let threads: i32 = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(2);
    match a.first().map(String::as_str) {
        Some("parakeet") => clips(Engine::parakeet(threads), &a[2..]),
        Some("whisper") => clips(Engine::whisper(threads), &a[2..]),
        Some("mixed") => mixed(threads, &a[2]),
        Some("long") => {
            let threads: i32 = a[2].parse().unwrap();
            let e = if a[1] == "whisper" { Engine::whisper(threads) } else { Engine::parakeet(threads) };
            long(e, &a[3]);
        }
        Some("diar") => diar(threads, &a[2], a[3].parse().unwrap(), &a[4], &a[5]),
        Some("live") => live(Engine::parakeet(threads), &a[2]),
        _ => eprintln!("see the header of src/main.rs for usage"),
    }
}

fn read_wav(p: &str) -> Vec<f32> {
    let mut r = hound::WavReader::open(p).expect("wav");
    let spec = r.spec();
    assert_eq!((spec.sample_rate, spec.channels), (16_000, 1), "{p}: 16 kHz mono expected");
    r.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect()
}

fn ifa_paths() -> ModelPaths {
    ModelPaths { dir: PathBuf::from(std::env::var("S3_IFA_MODELS").expect("S3_IFA_MODELS")) }
}

enum Engine {
    Parakeet(so::OfflineRecognizer),
    Whisper(Stt),
}

impl Engine {
    fn parakeet(threads: i32) -> Self {
        let d = std::env::var("S3_PARAKEET").expect("S3_PARAKEET");
        let mut c = so::OfflineRecognizerConfig::default();
        c.model_config.transducer = so::OfflineTransducerModelConfig {
            encoder: Some(format!("{d}/encoder.int8.onnx")),
            decoder: Some(format!("{d}/decoder.int8.onnx")),
            joiner: Some(format!("{d}/joiner.int8.onnx")),
        };
        c.model_config.tokens = Some(format!("{d}/tokens.txt"));
        c.model_config.model_type = Some("nemo_transducer".into());
        c.model_config.num_threads = threads;
        let t = Instant::now();
        let r = so::OfflineRecognizer::create(&c).expect("parakeet recognizer");
        println!("LOAD parakeet {:.2}s", t.elapsed().as_secs_f64());
        Engine::Parakeet(r)
    }

    fn whisper(threads: i32) -> Self {
        let mut s = Stt::new(&ifa_paths(), WhisperSize::SmallQ5_1, threads as u32);
        // Stt loads lazily: force the load on 1 s of silence so it is timed apart.
        let t = Instant::now();
        let _ = s.transcribe(&vec![0.0; SR], Lang::Fr, None);
        println!("LOAD whisper {:.2}s (incl. 1 s silence pass)", t.elapsed().as_secs_f64());
        Engine::Whisper(s)
    }

    /// Text and the number of token timestamps (0 for whisper here).
    fn run(&mut self, pcm: &[f32]) -> (String, usize) {
        match self {
            Engine::Parakeet(r) => {
                // S3_PAD_MS: silence added before and after the clip (onset-word check).
                let pad = vec![0.0; pad_ms() * SR / 1000];
                let padded: Vec<f32> = [&pad[..], pcm, &pad[..]].concat();
                let s = r.create_stream();
                s.accept_waveform(SR as i32, &padded);
                r.decode(&s);
                let res = s.get_result().expect("result");
                (res.text.trim().to_string(), res.timestamps.map_or(0, |t| t.len()))
            }
            Engine::Whisper(s) => (s.transcribe(pcm, Lang::Fr, None).expect("whisper"), 0),
        }
    }
}

fn pad_ms() -> usize {
    std::env::var("S3_PAD_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0)
}

fn clips(mut e: Engine, wavs: &[String]) {
    let (mut audio, mut spent) = (0.0, 0.0);
    for w in wavs {
        let pcm = read_wav(w);
        let dur = pcm.len() as f64 / SR as f64;
        let t = Instant::now();
        let (text, ts) = e.run(&pcm);
        let secs = t.elapsed().as_secs_f64();
        audio += dur;
        spent += secs;
        let name = w.rsplit('/').next().unwrap();
        println!("CLIP {name}\t{dur:.2}\t{secs:.3}\t{ts}\t{text}");
    }
    println!("TOTAL audio {audio:.1}s decode {spent:.2}s speed {:.1}x real time", audio / spent);
}

fn mixed(threads: i32, wav: &str) {
    let paths = ifa_paths();
    // S3_ORDER=rev: sherpa's static ORT is initialised before ort dlopens the 1.23.2 dylib.
    let early = (std::env::var("S3_ORDER").as_deref() == Ok("rev")).then(|| Engine::parakeet(threads));
    init_onnx(&paths.onnxruntime_dylib()).expect("ort 1.23.2 dylib");
    let pcm = read_wav(wav);
    let mut vad = Vad::new(&paths).expect("silero via ort");
    let vad_pass = |vad: &mut Vad| {
        vad.reset();
        let speech = pcm.chunks_exact(512).filter(|f| vad.prob(f).unwrap() > 0.5).count();
        println!("VAD (ort 1.23.2 dylib) speech frames {speech}/{}", pcm.len() / 512);
    };
    vad_pass(&mut vad);
    let mut w = Engine::whisper(threads);
    println!("WHISPER {}", w.run(&pcm).0);
    let mut p = early.unwrap_or_else(|| Engine::parakeet(threads));
    println!("PARAKEET {}", p.run(&pcm).0);
    vad_pass(&mut vad);
    println!("WHISPER again {}", w.run(&pcm).0);
    // sherpa's own Silero session, on its statically linked ORT, next to ort's.
    let mut c = so::VadModelConfig::default();
    c.silero_vad.model = Some(paths.silero().to_string_lossy().into_owned());
    c.silero_vad.threshold = 0.5;
    c.silero_vad.window_size = 512;
    c.silero_vad.min_silence_duration = 0.25;
    c.silero_vad.min_speech_duration = 0.25;
    c.silero_vad.max_speech_duration = 20.0;
    c.sample_rate = SR as i32;
    c.num_threads = 1;
    let v = so::VoiceActivityDetector::create(&c, 60.0).expect("sherpa vad");
    v.accept_waveform(&pcm);
    v.flush();
    let mut n = 0;
    while !v.is_empty() {
        n += 1;
        v.pop();
    }
    println!("SHERPA VAD segments {n}");
    println!("MIXED OK");
}

fn sherpa_vad() -> so::VoiceActivityDetector {
    let mut c = so::VadModelConfig::default();
    c.silero_vad.model = Some(ifa_paths().silero().to_string_lossy().into_owned());
    c.silero_vad.threshold = 0.5;
    c.silero_vad.window_size = 512;
    c.silero_vad.min_silence_duration = 0.5;
    c.silero_vad.min_speech_duration = 0.25;
    c.silero_vad.max_speech_duration = 20.0;
    c.sample_rate = SR as i32;
    c.num_threads = 1;
    so::VoiceActivityDetector::create(&c, 60.0).expect("sherpa vad")
}

fn long(mut e: Engine, wav: &str) {
    let pcm = read_wav(wav);
    let dur = pcm.len() as f64 / SR as f64;
    let v = sherpa_vad();
    let t = Instant::now();
    let mut first: Option<f64> = None;
    let mut out = String::new();
    // Feed like a live recorder (512-sample frames) and decode each segment as it closes.
    for f in pcm.chunks(512) {
        v.accept_waveform(f);
        while !v.is_empty() {
            let seg = v.front().expect("segment");
            let (text, _) = e.run(seg.samples());
            first.get_or_insert(t.elapsed().as_secs_f64());
            out.push_str(&text);
            out.push(' ');
            v.pop();
        }
    }
    v.flush();
    while !v.is_empty() {
        out.push_str(&e.run(v.front().expect("segment").samples()).0);
        out.push(' ');
        v.pop();
    }
    let secs = t.elapsed().as_secs_f64();
    println!("FIRST segment text after {:.2}s of processing", first.unwrap_or(0.0));
    println!("LONG audio {dur:.1}s wall {secs:.1}s speed {:.1}x real time (VAD included)", dur / secs);
    println!("TEXT {}", out.trim());
}

fn diar(threads: i32, wav: &str, speakers: i32, seg: &str, emb: &str) {
    let pcm = read_wav(wav);
    let dur = pcm.len() as f64 / SR as f64;
    let mut c = so::OfflineSpeakerDiarizationConfig::default();
    c.segmentation.pyannote.model = Some(seg.into());
    c.segmentation.num_threads = threads;
    c.embedding.model = Some(emb.into());
    c.embedding.num_threads = threads;
    c.clustering.num_clusters = speakers;
    c.clustering.threshold = 0.5;
    c.min_duration_on = 0.3;
    c.min_duration_off = 0.5;
    let d = so::OfflineSpeakerDiarization::create(&c).expect("diarizer");
    let t = Instant::now();
    let r = d.process(&pcm).expect("diarization");
    let secs = t.elapsed().as_secs_f64();
    println!("DIAR audio {dur:.1}s wall {secs:.1}s speed {:.1}x real time speakers {}", dur / secs, r.num_speakers());
    for s in r.sort_by_start_time() {
        println!("SEG {:.2}\t{:.2}\tspk{}", s.start, s.end, s.speaker);
    }
}

fn live(mut e: Engine, wav: &str) {
    let pcm = read_wav(wav);
    // Handy-style preview: every 1 s of new audio, re-decode the last <= 10 s.
    let (mut spent, mut passes, mut worst) = (0.0f64, 0, 0.0f64);
    let mut end = SR;
    while end <= pcm.len() {
        let start = end.saturating_sub(10 * SR);
        let t = Instant::now();
        let _ = e.run(&pcm[start..end]);
        let s = t.elapsed().as_secs_f64();
        spent += s;
        worst = worst.max(s);
        passes += 1;
        end += SR;
    }
    let audio = passes as f64;
    println!(
        "LIVE passes {passes} decode {spent:.1}s over {audio:.0}s audio = {:.0}% of the wall clock, worst pass {worst:.2}s",
        100.0 * spent / audio
    );
}
