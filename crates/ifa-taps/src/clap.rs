//! Double hand clap on the 16 kHz mono stream. Stage 1, per 5 ms block: energy above 1.5 kHz
//! against its running median. Only an onset passing it is judged (broadband, short), and two
//! claps 150–600 ms apart, alone in the quiet around them, make the gesture.

use crate::onset::Biquad;
use crate::{TapEvent, TapKind, FRAME, SAMPLE_RATE};
use std::time::Instant;

const BLOCK: usize = 80; // 5 ms
const BLOCK_MS: f64 = BLOCK as f64 * 1000.0 / SAMPLE_RATE as f64;
const HIGH_HZ: f64 = 1500.0;
const FULL_HZ: f64 = 100.0;
/// Onset: high-band energy over this many times its running median (and rising).
const ONSET_RATIO: f32 = 8.0;
const RISE: f32 = 3.0;
/// The median follows the high-band level by this many dB per block (40 dB/s).
const MEDIAN_STEP_DB: f32 = 0.2;
/// A clap peaks within 10 ms and falls 20 dB within 150 ms of its peak, all bands together, but
/// not before 20 ms: a key click is shorter.
const MAX_ATTACK_MS: f64 = 10.0;
const MIN_DECAY_MS: f64 = 20.0;
const MAX_DECAY_MS: f64 = 150.0;
/// Broadband: at the peak, at least this share of the energy lies above 1.5 kHz (a knock's or a
/// vowel's lies below).
const MIN_HIGH_SHARE: f32 = 0.5;
const MIN_GAP_MS: f64 = 150.0;
const MAX_GAP_MS: f64 = 600.0;
/// Quiet needed after the second clap (a third one is applause, not the gesture).
const END_MS: f64 = 600.0;
/// Two claps of one gesture are within this many dB of each other.
const MAX_LEVEL_SPREAD_DB: f32 = 10.0;
/// Onsets of any kind in the 2 s before the first clap: more is a busy room (speech, music).
const BUSY_WINDOW_MS: f64 = 2000.0;
const BUSY_MAX: usize = 3;
const REFRACTORY_MS: f64 = 60.0;

struct Candidate {
    t_on: f64,
    t_peak: f64,
    peak_full: f32,
    peak_high: f32,
    high_share: f32,
}

/// Streaming double-clap detector. No allocation per frame.
pub struct ClapDetector {
    full: Biquad,
    high: Biquad,
    acc: [f64; 2],
    n: usize,
    blocks: u64,
    median_db: f32,
    prev_high: f32,
    refractory_until: f64,
    cand: Option<Candidate>,
    /// Onset times (ms) of the last few onsets, clap or not (busy-room rule).
    recent: [f64; 8],
    recent_head: usize,
    /// The claps of the gesture being formed: time (ms) and high-band peak level (dB).
    claps: [(f64, f32); 2],
    count: usize,
    spoiled: bool,
}

impl Default for ClapDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl ClapDetector {
    pub fn new() -> Self {
        ClapDetector {
            full: Biquad::highpass(FULL_HZ),
            high: Biquad::highpass(HIGH_HZ),
            acc: [0.0; 2],
            n: 0,
            blocks: 0,
            median_db: f32::NAN,
            prev_high: f32::INFINITY,
            refractory_until: 0.0,
            cand: None,
            recent: [f64::NEG_INFINITY; 8],
            recent_head: 0,
            claps: [(0.0, 0.0); 2],
            count: 0,
            spoiled: false,
        }
    }

    /// Feeds one frame whose first sample was captured at `at`; returns the gesture when it
    /// closes in this frame.
    pub fn push_frame(&mut self, frame: &[f32; FRAME], at: Instant) -> Option<TapEvent> {
        let mut out = None;
        for &s in frame {
            let y = self.full.run(s as f64);
            let h = self.high.run(y);
            self.acc[0] += y * y;
            self.acc[1] += h * h;
            self.n += 1;
            if self.n < BLOCK {
                continue;
            }
            let e = [
                (self.acc[0] / BLOCK as f64) as f32 + 1e-12,
                (self.acc[1] / BLOCK as f64) as f32 + 1e-13,
            ];
            self.acc = [0.0; 2];
            self.n = 0;
            let t = self.blocks as f64 * BLOCK_MS;
            self.blocks += 1;
            if let Some(level) = self.block(e, t) {
                out = out.or(level.map(|confidence| TapEvent {
                    count: 2,
                    side: None,
                    at,
                    confidence,
                    kind: TapKind::Clap,
                }));
            }
        }
        out
    }

    /// One block's `[full, high]` energy at `t` ms. `Some(Some(confidence))` when the gesture
    /// closes, `Some(None)` when a group was dropped.
    fn block(&mut self, e: [f32; 2], t: f64) -> Option<Option<f32>> {
        let high_db = 10.0 * e[1].log10();
        if self.median_db.is_nan() {
            self.median_db = high_db;
        }
        let mut closed = None;
        if let Some(c) = &mut self.cand {
            if e[1] > c.peak_high {
                c.peak_high = e[1];
                c.t_peak = t;
            }
            if e[0] > c.peak_full {
                c.peak_full = e[0];
                c.high_share = e[1] / e[0];
            }
            let decayed = e[0] < c.peak_full * 0.01;
            if decayed || t - c.t_peak > MAX_DECAY_MS {
                let clap = decayed
                    && t - c.t_peak >= MIN_DECAY_MS
                    && c.t_peak - c.t_on <= MAX_ATTACK_MS
                    && c.high_share >= MIN_HIGH_SHARE;
                let (t_on, peak_db) = (c.t_on, 10.0 * c.peak_high.log10());
                self.cand = None;
                closed = self.on_onset(t_on, clap.then_some(peak_db));
            }
        } else {
            // The median is frozen while an onset is judged.
            self.median_db += MEDIAN_STEP_DB * (high_db - self.median_db).signum();
            let threshold = ONSET_RATIO * 10f32.powf(self.median_db / 10.0);
            if t >= self.refractory_until && e[1] > threshold && e[1] > RISE * self.prev_high {
                self.cand = Some(Candidate {
                    t_on: t,
                    t_peak: t,
                    peak_full: e[0],
                    peak_high: e[1],
                    high_share: e[1] / e[0],
                });
                self.refractory_until = t + REFRACTORY_MS;
            }
        }
        self.prev_high = e[1];
        closed.or_else(|| self.tick(t))
    }

    /// A judged onset at `t` ms: a clap at `peak_db`, or something else (`None`).
    fn on_onset(&mut self, t: f64, peak_db: Option<f32>) -> Option<Option<f32>> {
        let busy = self
            .recent
            .iter()
            .filter(|&&r| r >= t - BUSY_WINDOW_MS)
            .count()
            > BUSY_MAX;
        self.recent[self.recent_head] = t;
        self.recent_head = (self.recent_head + 1) % self.recent.len();
        let Some(db) = peak_db else {
            self.spoiled |= self.count > 0;
            return None;
        };
        match self.count {
            0 => {
                self.claps[0] = (t, db);
                self.count = 1;
                self.spoiled = busy;
            }
            1 => {
                let gap = t - self.claps[0].0;
                // (A clap later than MAX_GAP_MS never gets here: `tick` closed the first alone.)
                self.spoiled |= gap < MIN_GAP_MS;
                self.claps[1] = (t, db);
                self.count = 2;
            }
            _ => self.spoiled = true,
        }
        None
    }

    /// Closes the gesture after [`END_MS`] of quiet past its last clap.
    fn tick(&mut self, t: f64) -> Option<Option<f32>> {
        if self.count == 0 || self.cand.is_some() {
            return None;
        }
        let last = self.claps[self.count - 1].0;
        let wait = if self.count == 1 { MAX_GAP_MS } else { END_MS };
        if t - last < wait {
            return None;
        }
        let ok = self.count == 2
            && !self.spoiled
            && (self.claps[0].1 - self.claps[1].1).abs() <= MAX_LEVEL_SPREAD_DB;
        self.count = 0;
        self.spoiled = false;
        if !ok {
            return Some(None);
        }
        // How far the softer clap rose over the median, 0 at the onset ratio, 1 at 30 dB more.
        let softer = self.claps[0].1.min(self.claps[1].1);
        let over = softer - self.median_db - 10.0 * ONSET_RATIO.log10();
        Some(Some((over / 30.0).clamp(0.0, 1.0)))
    }

    /// Drops all state.
    pub fn reset(&mut self) {
        *self = ClapDetector::new();
    }
}
