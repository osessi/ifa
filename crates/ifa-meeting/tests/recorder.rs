//! Recorder with fake devices: synthetic samples are fed through the sinks, nothing is opened.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ifa_meeting::{
    read_wav, AudioBackend, MeetingError, Recorder, Sink, StreamGuard, SystemAudio, SAMPLE_RATE,
};

#[derive(Default)]
struct Fake {
    mic_fails: bool,
    /// `Some(state)`: opening the loopback gives this error.
    system_err: Option<SystemAudio>,
    mic: Mutex<Option<Sink>>,
    system: Mutex<Option<Sink>>,
}

impl Fake {
    fn feed_mic(&self, samples: &[f32], rate: u32) {
        let mut sink = self.mic.lock().unwrap();
        for c in samples.chunks(rate as usize / 100) {
            (sink.as_mut().unwrap())(c, rate);
        }
    }

    fn feed_system(&self, samples: &[f32], rate: u32) {
        let mut sink = self.system.lock().unwrap();
        for c in samples.chunks(rate as usize / 100) {
            (sink.as_mut().unwrap())(c, rate);
        }
    }

    /// Both channels in 10 ms blocks, interleaved as real callbacks arrive.
    fn feed_both(&self, mic: &[f32], system: &[f32], rate: u32) {
        let n = rate as usize / 100;
        for (m, s) in mic.chunks(n).zip(system.chunks(n)) {
            self.feed_mic(m, rate);
            self.feed_system(s, rate);
        }
    }
}

impl AudioBackend for Fake {
    fn open_mic(&self, sink: Sink) -> Result<StreamGuard, String> {
        if self.mic_fails {
            return Err("no microphone".into());
        }
        *self.mic.lock().unwrap() = Some(sink);
        Ok(Box::new(()))
    }

    fn open_system(&self, sink: Sink) -> Result<StreamGuard, SystemAudio> {
        if let Some(state) = self.system_err {
            return Err(state);
        }
        *self.system.lock().unwrap() = Some(sink);
        Ok(Box::new(()))
    }
}

fn noise(seconds: f64, rate: u32, amp: f32, seed: u32) -> Vec<f32> {
    let mut x = seed.max(1);
    (0..(seconds * rate as f64) as usize)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32 * 2.0 - 1.0) * amp
        })
        .collect()
}

fn wait_for(cond: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn approx_secs(samples: usize, secs: f64) -> bool {
    (samples as f64 / SAMPLE_RATE as f64 - secs).abs() < 0.1
}

#[test]
fn refused_loopback_records_mic_only() {
    for state in [SystemAudio::Refused, SystemAudio::Unsupported] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("m1");
        let fake = Arc::new(Fake {
            system_err: Some(state),
            ..Fake::default()
        });
        let rec = Recorder::start_with(&dir, &*fake).unwrap();
        assert_eq!(rec.system_state(), state);
        fake.feed_mic(&noise(2.0, 48_000, 0.2, 7), 48_000);
        let r = rec.stop().unwrap();
        assert_eq!(r.system, None);
        assert_eq!(r.system_state, state);
        assert!(!dir.join("system.wav").exists());
        assert!(approx_secs(read_wav(&r.mic).unwrap().len(), 2.0));
        assert!((r.seconds - 2.0).abs() < 0.1, "{}", r.seconds);
    }
}

#[test]
fn microphone_failure_leaves_no_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("m1");
    let fake = Arc::new(Fake {
        mic_fails: true,
        ..Fake::default()
    });
    let err = Recorder::start_with(&dir, &*fake).err().unwrap();
    assert!(matches!(err, MeetingError::Microphone(_)));
    assert!(!dir.exists());
}

#[test]
fn two_channels_written_at_16k_and_aligned() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let rec = Recorder::start_with(&tmp.path().join("m1"), &*fake).unwrap();
    // 48 kHz mic and 44.1 kHz computer sound, as on a real Mac.
    let mic = noise(3.0, 48_000, 0.3, 1);
    let sys = noise(3.0, 44_100, 0.3, 2);
    let (mn, sn) = (480, 441);
    for (m, s) in mic.chunks(mn).zip(sys.chunks(sn)) {
        fake.feed_mic(m, 48_000);
        fake.feed_system(s, 44_100);
    }
    assert!(wait_for(|| rec.levels().0 > 0.1 && rec.levels().1 > 0.1));
    let r = rec.stop().unwrap();
    assert_eq!(r.system_state, SystemAudio::Capturing);
    let m = read_wav(&r.mic).unwrap();
    let s = read_wav(r.system.as_ref().unwrap()).unwrap();
    assert!(approx_secs(m.len(), 3.0), "{}", m.len());
    assert!(approx_secs(s.len(), 3.0), "{}", s.len());
}

#[test]
fn long_zero_run_flags_system_silent() {
    // A refused tap that delivers zeros.
    let tmp = tempfile::tempdir().unwrap();
    // 30 s of zeros is not enough. Checked after stop, once every sample was processed
    // (Capturing is also the initial value, so a live check would prove nothing).
    let fake = Arc::new(Fake::default());
    let rec = Recorder::start_with(&tmp.path().join("m0"), &*fake).unwrap();
    fake.feed_both(
        &noise(30.0, 16_000, 0.2, 3),
        &vec![0.0; 30 * 16_000],
        16_000,
    );
    let r = rec.stop().unwrap();
    assert!((r.seconds - 30.0).abs() < 0.1, "{}", r.seconds);
    assert_eq!(r.system_state, SystemAudio::Capturing);

    let fake = Arc::new(Fake::default());
    let rec = Recorder::start_with(&tmp.path().join("m1"), &*fake).unwrap();
    fake.feed_both(
        &noise(30.0, 16_000, 0.2, 3),
        &vec![0.0; 30 * 16_000],
        16_000,
    );
    fake.feed_both(
        &noise(31.0, 16_000, 0.2, 4),
        &vec![0.0; 31 * 16_000],
        16_000,
    );
    assert!(wait_for(|| rec.system_state() == SystemAudio::Silent));
    let r = rec.stop().unwrap();
    assert_eq!(r.system_state, SystemAudio::Silent);
    assert!(r.system.is_some());
}

#[test]
fn no_loopback_packets_pad_zeros_and_flag_silent() {
    // WASAPI loopback sends nothing while nothing plays: the channel is padded to the mic.
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let rec = Recorder::start_with(&tmp.path().join("m1"), &*fake).unwrap();
    fake.feed_mic(&noise(61.0, 16_000, 0.2, 5), 16_000);
    let r = rec.stop().unwrap();
    assert_eq!(r.system_state, SystemAudio::Silent);
    let s = read_wav(r.system.as_ref().unwrap()).unwrap();
    assert!(approx_secs(s.len(), 61.0));
    assert!(s.iter().all(|&v| v == 0.0));
}

#[test]
fn sound_after_a_long_pause_is_capturing_again() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let rec = Recorder::start_with(&tmp.path().join("m1"), &*fake).unwrap();
    fake.feed_mic(&noise(61.0, 16_000, 0.2, 5), 16_000);
    assert!(wait_for(|| rec.system_state() == SystemAudio::Silent));
    fake.feed_both(
        &noise(2.0, 16_000, 0.2, 6),
        &noise(2.0, 16_000, 0.2, 7),
        16_000,
    );
    assert!(wait_for(|| rec.system_state() == SystemAudio::Capturing));
    let r = rec.stop().unwrap();
    assert_eq!(r.system_state, SystemAudio::Capturing);
    let s = read_wav(r.system.as_ref().unwrap()).unwrap();
    // 61 s of padding, then the 2 s of sound right after it.
    assert!(approx_secs(s.len(), 63.0), "{}", s.len());
    assert!(s[(61.1 * 16_000.0) as usize..].iter().any(|&v| v != 0.0));
}

#[test]
fn ifa_speaking_spans_are_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let rec = Recorder::start_with(&tmp.path().join("m1"), &*fake).unwrap();
    let block = |s| noise(s, 16_000, 0.1, 9);
    fake.feed_both(&block(1.0), &block(1.0), 16_000);
    rec.ifa_speaking(true);
    fake.feed_both(&block(2.0), &block(2.0), 16_000);
    rec.ifa_speaking(false);
    fake.feed_both(&block(1.0), &block(1.0), 16_000);
    rec.ifa_speaking(true);
    fake.feed_both(&block(0.5), &block(0.5), 16_000);
    let r = rec.stop().unwrap();
    assert_eq!(r.ifa_spans.len(), 2);
    let near = |a: f64, b: f64| (a - b).abs() < 0.02;
    assert!(
        near(r.ifa_spans[0].0, 1.0) && near(r.ifa_spans[0].1, 3.0),
        "{:?}",
        r.ifa_spans
    );
    assert!(
        near(r.ifa_spans[1].0, 4.0) && near(r.ifa_spans[1].1, 4.5),
        "{:?}",
        r.ifa_spans
    );
}

#[cfg(unix)]
#[test]
fn wav_files_are_0600() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("m1");
    let fake = Arc::new(Fake::default());
    let rec = Recorder::start_with(&dir, &*fake).unwrap();
    fake.feed_both(
        &noise(0.5, 16_000, 0.1, 1),
        &noise(0.5, 16_000, 0.1, 2),
        16_000,
    );
    let r = rec.stop().unwrap();
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&r.mic), 0o600);
    assert_eq!(mode(r.system.as_ref().unwrap()), 0o600);
    assert_eq!(mode(&dir), 0o700);
}

#[test]
fn wav_reads_back_and_survives_a_crash() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("a.wav");
    let mut w = ifa_meeting::WavWriter::create(&path).unwrap();
    w.write(&[0.0, 0.5, -0.5, 1.0]).unwrap();
    w.finish().unwrap();
    let back = read_wav(&path).unwrap();
    assert_eq!(back.len(), 4);
    assert!((back[1] - 0.5).abs() < 1e-3 && (back[2] + 0.5).abs() < 1e-3);
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 8);

    // Header never rewritten (crash): the data still reads to the end of the file.
    let mut w = ifa_meeting::WavWriter::create(&path).unwrap();
    w.write(&[0.25; 100]).unwrap();
    drop(w);
    assert_eq!(read_wav(&path).unwrap().len(), 100);
}
