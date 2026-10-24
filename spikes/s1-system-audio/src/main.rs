//! Spike S1 (step 12): can Ifa capture the computer's sound (loopback) on macOS and Windows?
//!
//! `info`    lists the host and default devices and checks the process-tap symbols. No stream
//!           is opened, so no permission prompt can appear.
//! `bench`   runs the B1 pipeline (2 channels, 48 kHz stereo -> 16 kHz mono) on synthetic audio
//!           and prints its CPU cost. No device is touched.
//! `capture` OWNER ONLY: opens the default output device as a loopback input (a Core Audio
//!           process tap on macOS, WASAPI loopback on Windows) and, with `--mic`, the default
//!           microphone. macOS asks for permission when the stream starts.
//!
//! Nothing is ever written to disk: the probe prints levels and metadata only, never audio.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler as _};

const OUT_RATE: u32 = 16_000;
const CHUNK: usize = 1024;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("info") => info(),
        Some("bench") => {
            let secs = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(600);
            bench(secs);
            Ok(())
        }
        Some("capture") => {
            let secs = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(20);
            capture(secs, args.iter().any(|a| a == "--mic"))
        }
        _ => Err("usage: s1-system-audio info | bench [secs] | capture [secs] [--mic]".into()),
    };
    if let Err(e) = r {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

// ---------------------------------------------------------------- info (prompt-free)

fn info() -> Result<(), String> {
    println!("os: {} {}", std::env::consts::OS, std::env::consts::ARCH);
    #[cfg(target_os = "macos")]
    macos::report();
    let host = cpal::default_host();
    println!("host: {:?}", host.id());
    match host.default_output_device() {
        Some(d) => {
            println!("default output: {d}");
            println!("  output config: {:?}", d.default_output_config());
            // cpal opens a real input instead of a tap when the output device also has inputs.
            println!(
                "  supports_input: {} (true = cpal would NOT use loopback for this device)",
                d.supports_input()
            );
        }
        None => println!("default output: none"),
    }
    match host.default_input_device() {
        Some(d) => println!("default input: {d}\n  input config: {:?}", d.default_input_config()),
        None => println!("default input: none"),
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{c_char, c_void, CStr};

    #[link(name = "objc")]
    extern "C" {
        fn objc_getClass(name: *const c_char) -> *const c_void;
    }

    fn sym(name: &CStr) -> bool {
        // SAFETY: dlsym with RTLD_DEFAULT and a NUL-terminated name only looks the symbol up.
        !unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) }.is_null()
    }

    pub fn report() {
        let v = std::process::Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        println!("macos: {v}");
        for s in [c"AudioHardwareCreateProcessTap", c"AudioHardwareDestroyProcessTap"] {
            println!("  symbol {}: {}", s.to_string_lossy(), sym(s));
        }
        // SAFETY: objc_getClass only reads the runtime's class table.
        let class = !unsafe { objc_getClass(c"CATapDescription".as_ptr()) }.is_null();
        println!("  class CATapDescription: {class}");
    }
}

// ---------------------------------------------------------------- pipeline

/// Downmix to mono, resample to 16 kHz, and keep only levels (no audio is stored).
struct Channel {
    name: &'static str,
    rate_in: u32,
    fft: Option<Fft<f32>>,
    pending: Vec<f32>,
    scratch: Vec<f32>,
    out: Vec<f32>,
    in_frames: u64,
    out_frames: u64,
    zero_run: u64,
    longest_zero_run: u64,
    seconds: Vec<(f32, f32)>, // (peak dBFS, rms dBFS) per second of 16 kHz output
}

impl Channel {
    fn new(name: &'static str, rate_in: u32) -> Self {
        let fft = (rate_in != OUT_RATE).then(|| {
            Fft::<f32>::new(rate_in as usize, OUT_RATE as usize, CHUNK, 1, FixedSync::Input)
                .expect("resampler")
        });
        let scratch = vec![0.0; fft.as_ref().map_or(0, |f| f.output_frames_max())];
        Self {
            name,
            rate_in,
            fft,
            pending: Vec::new(),
            scratch,
            out: Vec::new(),
            in_frames: 0,
            out_frames: 0,
            zero_run: 0,
            longest_zero_run: 0,
            seconds: Vec::new(),
        }
    }

    fn push(&mut self, interleaved: &[f32], channels: usize) {
        for frame in interleaved.chunks_exact(channels) {
            let m = frame.iter().sum::<f32>() / channels as f32;
            if frame.iter().all(|&s| s == 0.0) {
                self.zero_run += 1;
                self.longest_zero_run = self.longest_zero_run.max(self.zero_run);
            } else {
                self.zero_run = 0;
            }
            self.pending.push(m);
        }
        self.in_frames += (interleaved.len() / channels) as u64;
        match self.fft.as_mut() {
            None => self.out.append(&mut self.pending),
            Some(fft) => loop {
                let need = fft.input_frames_next();
                if self.pending.len() < need {
                    break;
                }
                let input = InterleavedSlice::new(&self.pending[..need], 1, need).unwrap();
                let n = self.scratch.len();
                let mut output = InterleavedSlice::new_mut(&mut self.scratch, 1, n).unwrap();
                let (used, produced) = fft.process_into_buffer(&input, &mut output, None).unwrap();
                self.pending.drain(..used);
                self.out.extend_from_slice(&self.scratch[..produced]);
            },
        }
        while self.out.len() >= OUT_RATE as usize {
            let sec: Vec<f32> = self.out.drain(..OUT_RATE as usize).collect();
            self.out_frames += sec.len() as u64;
            let peak = sec.iter().fold(0f32, |a, s| a.max(s.abs()));
            let rms = (sec.iter().map(|s| s * s).sum::<f32>() / sec.len() as f32).sqrt();
            self.seconds.push((db(peak), db(rms)));
        }
    }

    fn report(&self) {
        let rate_in = self.rate_in;
        println!(
            "[{}] in {} frames ({:.2} s at {rate_in} Hz), out {} s at 16 kHz, longest exact-zero run {:.2} s",
            self.name,
            self.in_frames,
            self.in_frames as f64 / rate_in as f64,
            self.out_frames / OUT_RATE as u64,
            self.longest_zero_run as f64 / rate_in as f64,
        );
        let line: Vec<String> =
            self.seconds.iter().map(|(p, r)| format!("{p:.0}/{r:.0}")).collect();
        println!("[{}] per second peak/rms dBFS: {}", self.name, line.join(" "));
    }
}

fn db(x: f32) -> f32 {
    if x <= 0.0 {
        -120.0
    } else {
        (20.0 * x.log10()).max(-120.0)
    }
}

/// CPU seconds (user + system) used by this process so far.
#[cfg(unix)]
fn cpu_seconds() -> Option<f64> {
    // SAFETY: getrusage fills the zeroed struct we own.
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    (unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) } == 0).then(|| {
        let t = |tv: libc::timeval| tv.tv_sec as f64 + tv.tv_usec as f64 / 1e6;
        t(u.ru_utime) + t(u.ru_stime)
    })
}

// shortcut: no process CPU time on Windows; read it in Task Manager during the owner run.
#[cfg(not(unix))]
fn cpu_seconds() -> Option<f64> {
    None
}

// ---------------------------------------------------------------- bench (prompt-free)

fn bench(secs: u32) {
    let rate = 48_000u32;
    let block = 480; // 10 ms callbacks, typical of Core Audio / WASAPI
    let mut sys = Channel::new("system", rate);
    let mut mic = Channel::new("mic", rate);
    let mut buf = vec![0f32; block * 2];
    let mut phase = 0f32;
    let cpu0 = cpu_seconds();
    let t0 = Instant::now();
    for _ in 0..(secs as usize * rate as usize / block) {
        for f in buf.as_chunks_mut::<2>().0 {
            phase += 440.0 * std::f32::consts::TAU / rate as f32;
            let s = 0.25 * phase.sin();
            f[0] = s;
            f[1] = s;
        }
        sys.push(&buf, 2);
        mic.push(&buf, 2);
    }
    let wall = t0.elapsed().as_secs_f64();
    let cpu = cpu0.and_then(|c0| cpu_seconds().map(|c| c - c0)).unwrap_or(wall);
    println!(
        "bench: {secs} s of audio x 2 channels (48 kHz stereo -> 16 kHz mono) in {wall:.3} s wall, {cpu:.3} s CPU"
    );
    println!("bench: {:.3} % of one core in real time", 100.0 * cpu / secs as f64);
}

// ---------------------------------------------------------------- capture (OWNER ONLY)

enum Msg {
    System(Vec<f32>),
    Mic(Vec<f32>),
    Error(&'static str, String),
}

fn open(
    device: &cpal::Device,
    config: cpal::SupportedStreamConfig,
    tx: mpsc::Sender<Msg>,
    wrap: fn(Vec<f32>) -> Msg,
    name: &'static str,
) -> Result<cpal::Stream, String> {
    let err_tx = tx.clone();
    let on_err = move |e: cpal::Error| {
        let _ = err_tx.send(Msg::Error(name, e.to_string()));
    };
    let cfg: cpal::StreamConfig = config.config();
    let r = match config.sample_format() {
        cpal::SampleFormat::F32 => device.build_input_stream(
            cfg,
            move |d: &[f32], _: &_| {
                let _ = tx.send(wrap(d.to_vec()));
            },
            on_err,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_input_stream(
            cfg,
            move |d: &[i16], _: &_| {
                let _ = tx.send(wrap(d.iter().map(|&s| s as f32 / 32768.0).collect()));
            },
            on_err,
            None,
        ),
        f => return Err(format!("{name}: sample format {f:?} not handled by the probe")),
    };
    r.map_err(|e| format!("{name}: build_input_stream failed: {e}"))
}

fn capture(secs: u64, with_mic: bool) -> Result<(), String> {
    info()?;
    let host = cpal::default_host();
    let out = host.default_output_device().ok_or("no default output device")?;
    let out_cfg = out.default_output_config().map_err(|e| e.to_string())?;
    let (sys_rate, sys_ch) = (out_cfg.sample_rate(), out_cfg.channels() as usize);
    println!("loopback config: {out_cfg:?}");
    let (tx, rx) = mpsc::channel();

    let t_open = Instant::now();
    let sys_stream = open(&out, out_cfg, tx.clone(), Msg::System, "system");
    println!("system stream built in {:?}: {}", t_open.elapsed(), status(&sys_stream));
    let mic_parts = if with_mic {
        let d = host.default_input_device().ok_or("no default input device")?;
        let c = d.default_input_config().map_err(|e| e.to_string())?;
        let (r, ch) = (c.sample_rate(), c.channels() as usize);
        let s = open(&d, c, tx.clone(), Msg::Mic, "mic");
        println!("mic stream built: {}", status(&s));
        Some((s, r, ch))
    } else {
        None
    };
    drop(tx);

    let t_play = Instant::now();
    if let Ok(s) = &sys_stream {
        println!("system play(): {:?} after {:?}", s.play(), t_play.elapsed());
    }
    if let Some((Ok(s), ..)) = &mic_parts {
        println!("mic play(): {:?}", s.play());
    }

    let mut sys = Channel::new("system", sys_rate);
    let mut mic = mic_parts.as_ref().map(|(_, r, _)| Channel::new("mic", *r));
    let mic_ch = mic_parts.as_ref().map_or(1, |p| p.2);
    let mut first_system: Option<Duration> = None;
    let cpu0 = cpu_seconds();
    let t0 = Instant::now();
    let end = t0 + Duration::from_secs(secs);
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(Msg::System(d)) => {
                first_system.get_or_insert_with(|| t0.elapsed());
                sys.push(&d, sys_ch);
            }
            Ok(Msg::Mic(d)) => {
                if let Some(m) = mic.as_mut() {
                    m.push(&d, mic_ch);
                }
            }
            Ok(Msg::Error(n, e)) => println!("{n} stream error at {:?}: {e}", t0.elapsed()),
            Err(_) => break,
        }
    }
    let wall = t0.elapsed().as_secs_f64();
    drop(sys_stream);
    drop(mic_parts);

    println!("first system callback after: {first_system:?}");
    sys.report();
    if let Some(m) = &mic {
        m.report();
    }
    match cpu0.and_then(|c0| cpu_seconds().map(|c| c - c0)) {
        Some(cpu) => println!("cpu: {cpu:.3} s over {wall:.1} s = {:.2} % of one core", 100.0 * cpu / wall),
        None => println!("cpu: not measured on this OS (read it in Task Manager)"),
    }
    Ok(())
}

fn status<T>(r: &Result<T, String>) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err(e) => e.clone(),
    }
}
