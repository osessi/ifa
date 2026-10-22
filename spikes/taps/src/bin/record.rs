//! Owner-run (microphone prompt). `record <label> <seconds>`: records the default input, every raw
//! channel, to ~/Library/Caches/ifa-build/tap-fixtures/<label>.wav (32-bit float).
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::{Arc, Mutex};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (label, secs) = match (args.get(1), args.get(2).and_then(|s| s.parse::<f64>().ok())) {
        (Some(l), Some(s)) if l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') => (l.clone(), s),
        _ => {
            eprintln!("usage: record <label: letters, digits, - or _> <seconds>");
            std::process::exit(2);
        }
    };
    let dir = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join("Library/Caches/ifa-build/tap-fixtures");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{label}.wav"));
    let dev = cpal::default_host().default_input_device().expect("no input device");
    let cfg = dev.default_input_config().expect("input config");
    let (ch, sr) = (cfg.channels(), cfg.sample_rate());
    let spec = hound::WavSpec { channels: ch, sample_rate: sr, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let writer = Arc::new(Mutex::new(Some(hound::WavWriter::create(&path, spec).unwrap())));
    let w2 = writer.clone();
    let err = |e| eprintln!("stream error: {e}");
    let format = cfg.sample_format();
    let sc: cpal::StreamConfig = cfg.into();
    let stream = match format {
        cpal::SampleFormat::F32 => dev.build_input_stream(sc, move |d: &[f32], _: &_| {
            if let Some(w) = w2.lock().unwrap().as_mut() {
                d.iter().for_each(|&s| w.write_sample(s).unwrap());
            }
        }, err, None),
        cpal::SampleFormat::I16 => dev.build_input_stream(sc, move |d: &[i16], _: &_| {
            if let Some(w) = w2.lock().unwrap().as_mut() {
                d.iter().for_each(|&s| w.write_sample(s as f32 / 32768.0).unwrap());
            }
        }, err, None),
        f => panic!("unsupported sample format {f:?}"),
    }
    .expect("open input stream");
    println!("recording {ch} ch at {sr} Hz for {secs} s -> {}", path.display());
    stream.play().unwrap();
    std::thread::sleep(std::time::Duration::from_secs_f64(secs));
    drop(stream);
    writer.lock().unwrap().take().unwrap().finalize().unwrap();
    println!("done");
}
