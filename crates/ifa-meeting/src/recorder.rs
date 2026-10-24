//! Two-channel meeting recorder: the microphone and the computer's sound (the others' voices),
//! each written as a 16 kHz mono WAV in the meeting folder while the meeting goes on.
//!
//! Ported from Coucou `windows/src-tauri/src/notes/mod.rs` (`Channel`, start/stop: a missing
//! computer sound leaves a mic-only recording) and `speech/audio.rs` (`WavWriter`, `read_wav`).
//! Devices sit behind [`AudioBackend`], so tests feed synthetic audio and never open one.

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler as _};

use crate::{MeetingError, SAMPLE_RATE};

/// What happens to the computer's sound in a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemAudio {
    Capturing,
    /// The loopback could not start (permission declined, device error): mic only.
    Refused,
    /// No loopback on this system (macOS below 14.4, an output device with its own inputs): mic only.
    Unsupported,
    /// More than 60 s without a single non-zero sample (nothing plays, or a refused tap gives zeros).
    Silent,
}

impl SystemAudio {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Refused,
            2 => Self::Unsupported,
            3 => Self::Silent,
            _ => Self::Capturing,
        }
    }
}

/// A finished recording, in `dir`.
#[derive(Debug, Clone)]
pub struct Recording {
    pub dir: PathBuf,
    pub mic: PathBuf,
    /// `None` when the computer's sound was refused or unsupported.
    pub system: Option<PathBuf>,
    /// Length of the microphone channel (the system channel is aligned to it).
    pub seconds: f64,
    pub system_state: SystemAudio,
    /// When Ifa itself spoke (start, end in seconds): its voice is on the system channel.
    pub ifa_spans: Vec<(f64, f64)>,
}

/// Receives mono samples and their rate, from the audio thread.
pub type Sink = Box<dyn FnMut(&[f32], u32) + Send>;
/// Keeps a stream open; dropping it closes the device.
pub type StreamGuard = Box<dyn Send>;

/// Opens the two inputs. [`crate::CpalBackend`] is the real one.
pub trait AudioBackend {
    fn open_mic(&self, sink: Sink) -> Result<StreamGuard, String>;
    /// `Err(Unsupported)` must be decided without touching the device (no prompt);
    /// `Err(Refused)` when opening failed.
    fn open_system(&self, sink: Sink) -> Result<StreamGuard, SystemAudio>;
}

const SILENT_AFTER_SECONDS: f64 = 60.0;
/// The system channel is padded with zeros when it falls this far behind the microphone
/// (WASAPI loopback sends nothing while nothing plays), so both channels stay aligned.
const ALIGN_SLACK: u64 = SAMPLE_RATE as u64 / 2;

enum Msg {
    Mic(Vec<f32>, u32),
    System(Vec<f32>, u32),
    Ifa(bool),
    Stop,
}

#[derive(Default)]
struct Shared {
    mic_level: AtomicU32,
    system_level: AtomicU32,
    state: AtomicU8,
}

struct Written {
    seconds: f64,
    system_state: SystemAudio,
    ifa_spans: Vec<(f64, f64)>,
}

/// A meeting being recorded. [`Recorder::stop`] closes the files.
pub struct Recorder {
    dir: PathBuf,
    tx: Sender<Msg>,
    mic_stream: StreamGuard,
    system_stream: Option<StreamGuard>,
    /// Refused or Unsupported when the loopback did not open.
    closed_state: Option<SystemAudio>,
    shared: Arc<Shared>,
    writer: JoinHandle<io::Result<Written>>,
}

impl Recorder {
    /// Records the default microphone and the computer's sound into `dir` (created 0700,
    /// files 0600). May show the system-audio prompt and block about 65 s: see the crate docs
    /// (pending id first, off the main thread, only from the owner's click or verified voice).
    pub fn start(dir: &Path) -> Result<Recorder, MeetingError> {
        Self::start_with(dir, &crate::CpalBackend)
    }

    pub fn start_with(dir: &Path, backend: &dyn AudioBackend) -> Result<Recorder, MeetingError> {
        create_private_dir(dir)?;
        let mic_path = dir.join("mic.wav");
        let system_path = dir.join("system.wav");
        let mic_wav = WavWriter::create(&mic_path)?;
        let (tx, rx) = mpsc::channel();

        let t = tx.clone();
        let mic_stream = match backend.open_mic(Box::new(move |s, rate| {
            let _ = t.send(Msg::Mic(s.to_vec(), rate));
        })) {
            Ok(s) => s,
            Err(e) => {
                drop(mic_wav);
                let _ = std::fs::remove_file(&mic_path);
                let _ = std::fs::remove_dir(dir); // only if it is empty
                return Err(MeetingError::Microphone(e));
            }
        };

        let system_wav = WavWriter::create(&system_path)?;
        let t = tx.clone();
        let (system_stream, system_wav, closed_state) =
            match backend.open_system(Box::new(move |s, rate| {
                let _ = t.send(Msg::System(s.to_vec(), rate));
            })) {
                Ok(s) => (Some(s), Some(system_wav), None),
                Err(state) => {
                    drop(system_wav);
                    let _ = std::fs::remove_file(&system_path);
                    (None, None, Some(state))
                }
            };

        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        let writer = std::thread::Builder::new()
            .name("ifa-meeting-writer".into())
            .spawn(move || write_loop(rx, mic_wav, system_wav, &s))?;
        Ok(Recorder {
            dir: dir.to_path_buf(),
            tx,
            mic_stream,
            system_stream,
            closed_state,
            shared,
            writer,
        })
    }

    /// Current RMS level of the microphone and of the computer's sound (0..1).
    pub fn levels(&self) -> (f32, f32) {
        let l = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Relaxed));
        (l(&self.shared.mic_level), l(&self.shared.system_level))
    }

    pub fn system_state(&self) -> SystemAudio {
        self.closed_state
            .unwrap_or_else(|| SystemAudio::from_u8(self.shared.state.load(Ordering::Relaxed)))
    }

    /// Ifa starts or stops speaking: its voice lands on the system channel, so the spans are kept.
    pub fn ifa_speaking(&self, speaking: bool) {
        let _ = self.tx.send(Msg::Ifa(speaking));
    }

    /// Closes the devices, then the files.
    pub fn stop(self) -> Result<Recording, MeetingError> {
        let Recorder {
            dir,
            tx,
            mic_stream,
            system_stream,
            closed_state,
            writer,
            ..
        } = self;
        drop(mic_stream);
        drop(system_stream);
        let _ = tx.send(Msg::Stop);
        let written = writer
            .join()
            .map_err(|_| io::Error::other("meeting writer panicked"))??;
        Ok(Recording {
            mic: dir.join("mic.wav"),
            system: closed_state.is_none().then(|| dir.join("system.wav")),
            dir,
            seconds: written.seconds,
            system_state: closed_state.unwrap_or(written.system_state),
            ifa_spans: written.ifa_spans,
        })
    }
}

/// One channel on disk: resampled to 16 kHz, counted in output samples.
struct Track {
    wav: WavWriter,
    resampler: Option<Resample>,
    total: u64,
}

impl Track {
    fn new(wav: WavWriter) -> Self {
        Self {
            wav,
            resampler: None,
            total: 0,
        }
    }

    fn push(&mut self, samples: &[f32], rate: u32, out: &mut Vec<f32>) -> io::Result<()> {
        // A device reopened after a route change may run at another rate.
        if self.resampler.as_ref().is_none_or(|r| r.rate_in != rate) {
            self.resampler = Some(Resample::new(rate)?);
        }
        out.clear();
        if let Some(r) = self.resampler.as_mut() {
            r.process(samples, out)?;
        }
        self.write(out)
    }

    fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        self.total += samples.len() as u64;
        self.wav.write(samples)
    }

    fn pad_to(&mut self, total: u64) -> io::Result<u64> {
        let missing = total.saturating_sub(self.total);
        if missing > 0 {
            self.write(&vec![0.0; missing as usize])?;
        }
        Ok(missing)
    }
}

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

fn write_loop(
    rx: Receiver<Msg>,
    mic_wav: WavWriter,
    system_wav: Option<WavWriter>,
    shared: &Shared,
) -> io::Result<Written> {
    let mut mic = Track::new(mic_wav);
    let mut system = system_wav.map(Track::new);
    let mut out = Vec::new();
    let mut zero_seconds = 0.0f64;
    let mut heard = false;
    let mut ifa_since: Option<f64> = None;
    let mut ifa_spans = Vec::new();
    let mut failed: Option<io::Error> = None;
    let secs = |n: u64| n as f64 / SAMPLE_RATE as f64;
    let set_state = |zero: f64| {
        let silent = zero >= SILENT_AFTER_SECONDS;
        let state = if silent {
            SystemAudio::Silent
        } else {
            SystemAudio::Capturing
        };
        shared.state.store(state as u8, Ordering::Relaxed);
    };

    // Ends on Stop, or when every sender is gone (a Recorder dropped without stop).
    while let Ok(msg) = rx.recv() {
        if matches!(msg, Msg::Stop) {
            break;
        }
        let r: io::Result<()> = (|| {
            match msg {
                Msg::Stop => {}
                Msg::Mic(s, rate) => {
                    shared.mic_level.store(rms(&s).to_bits(), Ordering::Relaxed);
                    mic.push(&s, rate, &mut out)?;
                    if let Some(sys) = system.as_mut() {
                        if sys.total + ALIGN_SLACK < mic.total {
                            zero_seconds += secs(sys.pad_to(mic.total)?);
                            set_state(zero_seconds);
                        }
                    }
                }
                Msg::System(s, rate) => {
                    let Some(sys) = system.as_mut() else {
                        return Ok(());
                    };
                    shared
                        .system_level
                        .store(rms(&s).to_bits(), Ordering::Relaxed);
                    match s.iter().rposition(|&v| v != 0.0) {
                        None => zero_seconds += s.len() as f64 / rate as f64,
                        Some(last) => {
                            heard = true;
                            zero_seconds = (s.len() - 1 - last) as f64 / rate as f64;
                        }
                    }
                    set_state(zero_seconds);
                    sys.push(&s, rate, &mut out)?;
                }
                Msg::Ifa(true) => {
                    ifa_since.get_or_insert(secs(mic.total));
                }
                Msg::Ifa(false) => {
                    if let Some(start) = ifa_since.take() {
                        ifa_spans.push((start, secs(mic.total)));
                    }
                }
            }
            Ok(())
        })();
        if let Err(e) = r {
            // Disk full or similar: keep draining the streams, report it at stop.
            failed.get_or_insert(e);
        }
    }

    if let Some(start) = ifa_since {
        ifa_spans.push((start, secs(mic.total)));
    }
    if let Some(sys) = system.as_mut() {
        zero_seconds += secs(sys.pad_to(mic.total)?);
    }
    if let Some(e) = failed {
        return Err(e);
    }
    let seconds = secs(mic.total);
    mic.wav.finish()?;
    if let Some(sys) = system {
        sys.wav.finish()?;
    }
    let system_state = if !heard && zero_seconds >= SILENT_AFTER_SECONDS {
        SystemAudio::Silent
    } else {
        SystemAudio::Capturing
    };
    Ok(Written {
        seconds,
        system_state,
        ifa_spans,
    })
}

/// Mono `rate_in` → 16 kHz (rubato FFT, as in `ifa-voice`), with the filter delay removed so
/// two channels at different rates stay aligned.
struct Resample {
    rate_in: u32,
    fft: Option<Fft<f32>>,
    pending: Vec<f32>,
    scratch: Vec<f32>,
    skip: usize,
}

impl Resample {
    fn new(rate_in: u32) -> io::Result<Self> {
        if rate_in == 0 {
            return Err(io::Error::other("audio rate is zero"));
        }
        let fft = if rate_in == SAMPLE_RATE {
            None
        } else {
            let f = Fft::<f32>::new(
                rate_in as usize,
                SAMPLE_RATE as usize,
                1024,
                1,
                FixedSync::Input,
            )
            .map_err(io::Error::other)?;
            Some(f)
        };
        let skip = fft.as_ref().map_or(0, |f| f.output_delay());
        let scratch = vec![0.0; fft.as_ref().map_or(0, |f| f.output_frames_max())];
        Ok(Self {
            rate_in,
            fft,
            pending: Vec::new(),
            scratch,
            skip,
        })
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) -> io::Result<()> {
        let Some(fft) = self.fft.as_mut() else {
            out.extend_from_slice(input);
            return Ok(());
        };
        self.pending.extend_from_slice(input);
        loop {
            let need = fft.input_frames_next();
            if self.pending.len() < need {
                return Ok(());
            }
            let input =
                InterleavedSlice::new(&self.pending[..need], 1, need).map_err(io::Error::other)?;
            let n = self.scratch.len();
            let mut output =
                InterleavedSlice::new_mut(&mut self.scratch, 1, n).map_err(io::Error::other)?;
            let (used, produced) = fft
                .process_into_buffer(&input, &mut output, None)
                .map_err(io::Error::other)?;
            self.pending.drain(..used);
            let dropped = self.skip.min(produced);
            self.skip -= dropped;
            out.extend_from_slice(&self.scratch[dropped..produced]);
        }
    }
}

// ── Files ────────────────────────────────────────────────────────────────────

fn create_private_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn create_private_file(path: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

/// A 16 kHz mono 16-bit WAV written as the samples come in (file mode 0600).
pub struct WavWriter {
    out: BufWriter<File>,
    samples: u32,
}

impl WavWriter {
    pub fn create(path: &Path) -> io::Result<WavWriter> {
        let mut out = BufWriter::new(create_private_file(path)?);
        write_header(&mut out, 0)?;
        Ok(WavWriter { out, samples: 0 })
    }

    pub fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        for &s in samples {
            let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
            self.out.write_all(&v.to_le_bytes())?;
        }
        self.samples = self.samples.saturating_add(samples.len() as u32);
        Ok(())
    }

    /// Writes the sizes into the header and closes the file.
    pub fn finish(mut self) -> io::Result<()> {
        self.out.flush()?;
        let mut file = self.out.into_inner().map_err(|e| e.into_error())?;
        file.seek(SeekFrom::Start(0))?;
        write_header(&mut file, self.samples)?;
        file.sync_all()
    }
}

fn write_header(out: &mut impl Write, samples: u32) -> io::Result<()> {
    let data = samples.saturating_mul(2);
    out.write_all(b"RIFF")?;
    out.write_all(&36u32.saturating_add(data).to_le_bytes())?;
    out.write_all(b"WAVEfmt ")?;
    out.write_all(&16u32.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?; // PCM
    out.write_all(&1u16.to_le_bytes())?; // mono
    out.write_all(&SAMPLE_RATE.to_le_bytes())?;
    out.write_all(&(SAMPLE_RATE * 2).to_le_bytes())?;
    out.write_all(&2u16.to_le_bytes())?;
    out.write_all(&16u16.to_le_bytes())?;
    out.write_all(b"data")?;
    out.write_all(&data.to_le_bytes())
}

/// Reads a WAV written by [`WavWriter`]. A file cut short by a crash still reads: the data
/// runs to the end of the file whatever the header says.
pub fn read_wav(path: &Path) -> io::Result<Vec<f32>> {
    let mut bytes = Vec::new();
    File::open(path)?.read_to_end(&mut bytes)?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a WAV file"));
    }
    Ok(bytes[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| i16::from_le_bytes(b) as f32 / 32768.0)
        .collect())
}
