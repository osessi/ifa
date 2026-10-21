//! Side of a knock (left/right) from the arrival-time difference between two microphone
//! channels: GCC-PHAT over a short window of the raw device-rate signal around each knock.
//! Only possible on inputs that expose ≥ 2 raw channels (built-in MacBook mics are often one
//! beamformed channel: then there is no ring and the side stays `None`).

use crate::Side;
use rustfft::{num_complex::Complex, FftPlanner};
use std::cell::RefCell;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

/// PHAT weighting is limited to the knock's energy band: the spike measured 77–96 % side accuracy
/// at 10 dB SNR over the full band, 94–97 % with this one.
const LOW_HZ: f32 = 150.0;
const HIGH_HZ: f32 = 7000.0;
/// The peak must stand this far over the next local maximum, or the delay is ambiguous. (1.5
/// dropped 2–4 % of clear knocks at 20 dB SNR; the coherence test below rejects noise.)
const MIN_PEAK_RATIO: f32 = 1.2;
/// ...and reach this share of a fully coherent peak (1.0 = the same signal on both channels).
/// The ratio alone let half the windows of two independent noises through; with this, 1 in
/// 2000 (synthetic), while 97–99.5 % of knocks at 20 dB SNR keep a delay.
const MIN_COHERENCE: f32 = 0.25;
/// Below this many samples the side is too close to call.
const MIN_LAG: i32 = 3;

thread_local! {
    /// Caches the FFT plans: planning costs more than the transforms.
    static PLANNER: RefCell<FftPlanner<f32>> = RefCell::new(FftPlanner::new());
}

/// Delay of `b` relative to `a` in samples (> 0: `b` arrives later), searched over ±`max_lag`,
/// with the ratio of the correlation peak to the next local maximum. `None` when the delay is
/// unclear (e.g. noise only): a ratio under 1.2 or a peak under 0.25 of full coherence. Allocates: called once per knock, off the audio
/// callback.
pub fn gcc_phat(a: &[f32], b: &[f32], rate: u32, max_lag: usize) -> Option<(i32, f32)> {
    let len = a.len().min(b.len());
    if len == 0 || rate == 0 {
        return None;
    }
    let n = (2 * len).next_power_of_two();
    // Tukey taper (10 % per edge): both channels are cut at the same samples, and the step
    // where a still-ringing knock is cut is coherent at lag 0; PHAT would boost it.
    let taper = (len / 10).max(1);
    let gain = |i: usize| {
        let e = i.min(len - 1 - i);
        if e >= taper {
            1.0
        } else {
            0.5 - 0.5 * (std::f32::consts::PI * e as f32 / taper as f32).cos()
        }
    };
    let load = |x: &[f32]| {
        let mut v = vec![Complex::new(0.0, 0.0); n];
        for (i, (d, &s)) in v.iter_mut().zip(&x[..len]).enumerate() {
            d.re = s * gain(i);
        }
        v
    };
    let (mut fa, mut fb) = (load(a), load(b));
    let (fwd, inv) = PLANNER.with_borrow_mut(|p| (p.plan_fft_forward(n), p.plan_fft_inverse(n)));
    fwd.process(&mut fa);
    fwd.process(&mut fb);
    let bin = |hz: f32| (hz * n as f32 / rate as f32).round() as usize;
    let (lo, hi) = (bin(LOW_HZ), bin(HIGH_HZ).min(n / 2));
    for (k, (x, y)) in fa.iter_mut().zip(&fb).enumerate() {
        let f = k.min(n - k);
        *x = if f < lo || f > hi {
            Complex::new(0.0, 0.0)
        } else {
            let c = y * x.conj();
            c / c.norm().max(1e-12)
        };
    }
    inv.process(&mut fa);
    let at = |lag: i32| fa[lag.rem_euclid(n as i32) as usize].re;
    let m = max_lag.min(n / 2 - 1) as i32;
    let best = (-m..=m).max_by(|&x, &y| at(x).total_cmp(&at(y)))?;
    let peak = at(best);
    let second = (-m..=m)
        .filter(|&l| l != best && at(l) >= at(l - 1) && at(l) >= at(l + 1))
        .map(at)
        .fold(0.0f32, f32::max);
    let ratio = peak / second.max(peak * 1e-6);
    // A fully coherent peak sums one unit per bin kept.
    let coherence = peak / (2 * (hi + 1 - lo)) as f32;
    (coherence >= MIN_COHERENCE && ratio >= MIN_PEAK_RATIO).then_some((best, ratio))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideError {
    /// Calibration needs three knocks.
    TooFewKnocks,
    /// A calibration knock had no clear delay (too soft, or the mics are too close).
    NoClearDelay,
    /// The calibration knocks did not all arrive first on the same channel.
    Inconsistent,
}

/// Turns the delay between channels 0 and 1 into a side, once calibrated.
#[derive(Clone, Copy, Debug)]
pub struct SideEstimator {
    rate: u32,
    max_lag: usize,
    /// +1: channel 0 is the owner's left; −1: channel 0 is the right.
    sign: i8,
}

impl SideEstimator {
    /// `sign` comes from [`calibrate`](Self::calibrate).
    pub fn new(rate: u32, sign: i8) -> Self {
        SideEstimator {
            rate,
            // shortcut: the spike's search range (±16 samples at 48 kHz, mics ≤ ~11 cm apart);
            // widen it if owner recordings show larger delays.
            max_lag: rate.div_ceil(3000) as usize,
            sign: if sign < 0 { -1 } else { 1 },
        }
    }

    /// Delay of channel 1 behind channel 0, when clear and at least 3 samples.
    pub fn lag(&self, a: &[f32], b: &[f32]) -> Option<i32> {
        gcc_phat(a, b, self.rate, self.max_lag)
            .map(|(lag, _)| lag)
            .filter(|lag| lag.abs() >= MIN_LAG)
    }

    pub fn estimate(&self, a: &[f32], b: &[f32]) -> Option<Side> {
        let lag = self.lag(a, b)?;
        // lag > 0: the knock reached channel 0 first.
        Some(if (lag > 0) == (self.sign > 0) {
            Side::Left
        } else {
            Side::Right
        })
    }

    /// The sign from the lags of three knocks on the owner's left.
    pub fn calibrate(left_lags: &[i32]) -> Result<i8, SideError> {
        if left_lags.len() < 3 {
            return Err(SideError::TooFewKnocks);
        }
        if left_lags.iter().any(|l| l.abs() < MIN_LAG) {
            return Err(SideError::NoClearDelay);
        }
        let first = left_lags[0].signum();
        if left_lags.iter().any(|l| l.signum() != first) {
            return Err(SideError::Inconsistent);
        }
        Ok(first as i8)
    }
}

/// A callback whose first sample is further than this from where the previous one ended
/// (samples lost while the reader held the lock, or dropped by the device) restarts the ring.
const GAP: Duration = Duration::from_millis(5);

/// The last 250 ms of channels 0 and 1 at the device rate, written by the microphone callback
/// and read around each knock by the detector. Cloning shares the same ring.
#[derive(Clone)]
pub struct RawRing {
    inner: Arc<Mutex<Ring>>,
    rate: u32,
}

struct Ring {
    rate: u32,
    buf: Box<[[f32; 2]]>,
    /// Next slot written.
    head: usize,
    /// Valid samples before `head` (the run since the last restart, at most `buf.len()`).
    filled: usize,
    /// Samples written since creation (index of the next one).
    written: u64,
    /// `(sample index, capture instant)` of the latest callback's first sample.
    anchor: Option<(u64, Instant)>,
}

fn samples_to_duration(n: u64, rate: u32) -> Duration {
    Duration::from_nanos((u128::from(n) * 1_000_000_000 / u128::from(rate)) as u64)
}

/// Signed `to − from` in samples, rounded.
fn samples_between(from: Instant, to: Instant, rate: u32) -> i128 {
    let (d, sign) = match to.checked_duration_since(from) {
        Some(d) => (d, 1),
        None => (from - to, -1),
    };
    sign * ((d.as_nanos() * u128::from(rate) + 500_000_000) / 1_000_000_000) as i128
}

impl RawRing {
    pub const KEEP_MS: u32 = 250;

    /// `None` on a device with fewer than 2 channels: the side cannot be measured.
    pub fn new(channels: u16, rate: u32) -> Option<Self> {
        if channels < 2 || rate == 0 {
            return None;
        }
        let cap = (rate as usize * Self::KEEP_MS as usize).div_ceil(1000);
        let ring = Ring {
            rate,
            buf: vec![[0.0; 2]; cap].into_boxed_slice(),
            head: 0,
            filled: 0,
            written: 0,
            anchor: None,
        };
        Some(RawRing {
            inner: Arc::new(Mutex::new(ring)),
            rate,
        })
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// For the audio callback: never blocks or allocates. `first` is the capture instant of the
    /// first frame pushed. `None` while the reader holds the ring (those samples are lost and the
    /// next callback restarts the ring).
    pub fn writer(&self, first: Instant) -> Option<RingWriter<'_>> {
        let mut ring = match self.inner.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        if let Some((idx, t)) = ring.anchor {
            let expected = t + samples_to_duration(ring.written - idx, ring.rate);
            let off = first.max(expected) - first.min(expected);
            if off > GAP {
                ring.filled = 0;
            }
        }
        ring.anchor = Some((ring.written, first));
        Some(RingWriter { ring })
    }

    /// `ms` of both channels centred on `around`, with the rate; `None` unless all of it is in
    /// the ring (not yet written, older than 250 ms, or across a restart).
    pub fn window(&self, around: Instant, ms: u32) -> Option<([Vec<f32>; 2], u32)> {
        let ring = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let (idx, t) = ring.anchor?;
        let len = (u64::from(ms) * u64::from(ring.rate) / 1000) as usize;
        let center = idx as i128 + samples_between(t, around, ring.rate);
        let start = center - len as i128 / 2;
        let oldest = (ring.written - ring.filled as u64) as i128;
        if len == 0 || start < oldest || start + len as i128 > ring.written as i128 {
            return None;
        }
        let cap = ring.buf.len();
        let back = (ring.written as i128 - start) as usize;
        let first_slot = (ring.head + cap - back) % cap;
        let mut out = [Vec::with_capacity(len), Vec::with_capacity(len)];
        for i in 0..len {
            let [a, b] = ring.buf[(first_slot + i) % cap];
            out[0].push(a);
            out[1].push(b);
        }
        Some((out, ring.rate))
    }
}

/// Holds the ring for one audio callback.
pub struct RingWriter<'a> {
    ring: MutexGuard<'a, Ring>,
}

impl RingWriter<'_> {
    /// Appends one frame: channel 0, channel 1.
    pub fn push(&mut self, ch0: f32, ch1: f32) {
        let r = &mut *self.ring;
        r.buf[r.head] = [ch0, ch1];
        r.head = (r.head + 1) % r.buf.len();
        r.filled = (r.filled + 1).min(r.buf.len());
        r.written += 1;
    }
}
