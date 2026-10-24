//! Real devices through cpal: the default microphone, and the computer's sound as a loopback
//! input (a Core Audio process tap on macOS 14.4+, WASAPI loopback on Windows).
//!
//! Ported from Coucou `windows/src-tauri/src/speech/audio.rs` (`system_device`, `Capture`,
//! `build_stream`); the version gate, the input-device guard and the reopen follow spike S1.
//! Nothing here runs in tests: opening a loopback stream may show the system-audio prompt.

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::recorder::{AudioBackend, Sink, StreamGuard, SystemAudio};

/// Whether this OS has a loopback Ifa may use. Decided without touching the audio HAL.
pub fn loopback_supported() -> bool {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSOperatingSystemVersion, NSProcessInfo};
        // Process taps exist from 14.2, but their permission flow is documented from 14.4.
        NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(NSOperatingSystemVersion {
            majorVersion: 14,
            minorVersion: 4,
            patchVersion: 0,
        })
    }
    #[cfg(windows)]
    {
        true
    }
    // shortcut: Linux monitor sources (Coucou's path) come with the Linux port.
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        false
    }
}

/// The default output device and its default output config, used as the loopback input config.
/// `None` on macOS when that device also has inputs (USB headset, virtual device): cpal would
/// then record its microphone, not the computer's sound.
pub fn system_device(host: &cpal::Host) -> Option<(cpal::Device, cpal::SupportedStreamConfig)> {
    let device = host.default_output_device()?;
    if cfg!(target_os = "macos") && device.supports_input() {
        return None;
    }
    let config = device.default_output_config().ok()?;
    Some((device, config))
}

/// The real [`AudioBackend`].
pub struct CpalBackend;

impl AudioBackend for CpalBackend {
    fn open_mic(&self, sink: Sink) -> Result<StreamGuard, String> {
        Ok(Box::new(Capture::start(Kind::Mic, sink)?))
    }

    fn open_system(&self, sink: Sink) -> Result<StreamGuard, SystemAudio> {
        if !loopback_supported() || system_device(&cpal::default_host()).is_none() {
            return Err(SystemAudio::Unsupported);
        }
        match Capture::start(Kind::System, sink) {
            Ok(c) => Ok(Box::new(c)),
            Err(_) => Err(SystemAudio::Refused),
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Mic,
    System,
}

enum Ctl {
    Stop,
    Reopen,
}

/// How often the default device is checked: a tap stays on the device it was opened on, so a
/// switch to other headphones would otherwise go quiet.
const DEVICE_CHECK: Duration = Duration::from_secs(2);

/// One open input on its own thread (cpal streams cannot move between threads).
struct Capture {
    ctl: Sender<Ctl>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.ctl.send(Ctl::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

type Open = (cpal::Stream, Option<cpal::DeviceId>);

impl Capture {
    fn start(kind: Kind, sink: Sink) -> Result<Capture, String> {
        let sink = Arc::new(Mutex::new(sink));
        let (ctl, ctl_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let on_error = ctl.clone();
        let thread = std::thread::Builder::new()
            .name("ifa-meeting-audio".into())
            .spawn(move || {
                let host = cpal::default_host();
                let mut current = match open(&host, kind, &sink, &on_error) {
                    Ok(o) => Some(o),
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                loop {
                    let reopen = match ctl_rx.recv_timeout(DEVICE_CHECK) {
                        Ok(Ctl::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                        Ok(Ctl::Reopen) => true,
                        Err(RecvTimeoutError::Timeout) => match &current {
                            None => true,
                            Some((_, id)) => default_id(&host, kind) != *id,
                        },
                    };
                    if reopen {
                        drop(current.take()); // close the old stream first
                        current = open(&host, kind, &sink, &on_error).ok();
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        // The system-audio prompt may hold the first loopback open until the owner answers it.
        let wait = match kind {
            Kind::Mic => Duration::from_secs(5),
            Kind::System => Duration::from_secs(60),
        };
        match ready_rx.recv_timeout(wait) {
            Ok(Ok(())) => Ok(Capture {
                ctl,
                thread: Some(thread),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => {
                let _ = ctl.send(Ctl::Stop); // the thread may still open it late: close it then
                Err("the audio device did not answer".into())
            }
        }
    }
}

fn default_id(host: &cpal::Host, kind: Kind) -> Option<cpal::DeviceId> {
    match kind {
        Kind::Mic => host.default_input_device(),
        Kind::System => system_device(host).map(|(d, _)| d),
    }
    .and_then(|d| d.id().ok())
}

fn open(
    host: &cpal::Host,
    kind: Kind,
    sink: &Arc<Mutex<Sink>>,
    ctl: &Sender<Ctl>,
) -> Result<Open, String> {
    let (device, supported) = match kind {
        Kind::Mic => {
            let d = host.default_input_device().ok_or("no microphone")?;
            let c = d.default_input_config().map_err(|e| e.to_string())?;
            (d, c)
        }
        Kind::System => system_device(host).ok_or("no loopback device")?,
    };
    let id = device.id().ok();
    let channels = supported.channels().max(1) as usize;
    let rate = supported.sample_rate();
    let config = supported.config();
    let ctl = ctl.clone();
    let on_error = move |e: cpal::Error| {
        if matches!(
            e.kind(),
            cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated
        ) {
            let _ = ctl.send(Ctl::Reopen);
        }
    };
    let s = sink.clone();
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => build(&device, config, channels, rate, s, on_error, |v: f32| v),
        cpal::SampleFormat::I16 => build(&device, config, channels, rate, s, on_error, |v: i16| {
            v as f32 / 32_768.0
        }),
        cpal::SampleFormat::I32 => build(&device, config, channels, rate, s, on_error, |v: i32| {
            v as f32 / 2_147_483_648.0
        }),
        cpal::SampleFormat::U16 => build(&device, config, channels, rate, s, on_error, |v: u16| {
            (v as f32 - 32_768.0) / 32_768.0
        }),
        other => return Err(format!("unsupported sample format {other:?}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, id))
}

/// An input stream that downmixes to mono and hands the samples to `sink`.
fn build<T: cpal::SizedSample + 'static>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    rate: u32,
    sink: Arc<Mutex<Sink>>,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
    to_f32: fn(T) -> f32,
) -> Result<cpal::Stream, cpal::Error> {
    let mut mono = Vec::new();
    device.build_input_stream::<T, _, _>(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            mono.clear();
            mono.extend(
                data.chunks_exact(channels)
                    .map(|f| f.iter().map(|&v| to_f32(v)).sum::<f32>() / channels as f32),
            );
            if let Ok(mut sink) = sink.lock() {
                sink(&mono, rate);
            }
        },
        on_error,
        None,
    )
}
