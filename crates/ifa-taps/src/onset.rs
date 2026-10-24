//! Stage 1: high-passed energy per 2 ms block, full band and above 2 kHz.
//! Stage 2: onsets over an adaptive floor, each judged a knock (impulsive, short, energy mostly
//! below 2 kHz) or something else.

use crate::filter::OnsetFeatures;
use crate::{TapParams, SAMPLE_RATE};

pub const BLOCK: usize = 32;
pub const BLOCK_MS: f64 = BLOCK as f64 * 1000.0 / SAMPLE_RATE as f64;
const HIGH_BAND_HZ: f64 = 2000.0;
/// Window after the onset over which the body ratio is measured.
const BODY_MS: f64 = 16.0;
/// An onset also needs this energy rise over the block two blocks earlier.
const RISE: f32 = 3.0;
/// A decay is judged over the last 8 ms, not one block: a 2 ms block of a low tone dips at each
/// zero crossing, and such a dip alone let slam tails pass as knocks. The peak test uses the
/// window's max (no dip counts), the floor test its mean (noise blocks above 2 × floor do not
/// block the decay).
const DECAY_BLOCKS: usize = 4;
const DECAY_WINDOW_MS: f64 = (DECAY_BLOCKS - 1) as f64 * BLOCK_MS;
const FLOOR_TAU_DOWN_MS: f64 = 50.0;
const FLOOR_TAU_UP_MS: f64 = 2000.0;

/// Second-order high-pass (RBJ cookbook, Q 0.707), transposed direct form II.
#[derive(Clone, Copy)]
pub(crate) struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    pub(crate) fn highpass(hz: f64) -> Self {
        let w = 2.0 * std::f64::consts::PI * hz / SAMPLE_RATE as f64;
        let alpha = w.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        let c = w.cos();
        let a0 = 1.0 + alpha;
        let b0 = (1.0 + c) / 2.0 / a0;
        Biquad {
            b: [b0, -2.0 * b0, b0],
            a: [-2.0 * c / a0, (1.0 - alpha) / a0],
            z: [0.0; 2],
        }
    }

    pub(crate) fn run(&mut self, s: f64) -> f64 {
        let y = self.b[0] * s + self.z[0];
        self.z[0] = self.b[1] * s - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * s - self.a[1] * y;
        y
    }
}

/// Mean-square energy per block: `[full band, above 2 kHz]`.
pub struct BlockEnergy {
    full: Biquad,
    high: Biquad,
    acc: [f64; 2],
    n: usize,
}

impl BlockEnergy {
    pub fn new(highpass_hz: f32) -> Self {
        BlockEnergy {
            full: Biquad::highpass(highpass_hz as f64),
            high: Biquad::highpass(HIGH_BAND_HZ),
            acc: [0.0; 2],
            n: 0,
        }
    }

    /// Feeds one sample; returns the block's energies when the block is complete.
    pub fn feed(&mut self, s: f32) -> Option<[f32; 2]> {
        let y = self.full.run(s as f64);
        let h = self.high.run(y);
        self.acc[0] += y * y;
        self.acc[1] += h * h;
        self.n += 1;
        if self.n < BLOCK {
            return None;
        }
        let e = [
            (self.acc[0] / BLOCK as f64) as f32 + 1e-12,
            (self.acc[1] / BLOCK as f64) as f32 + 1e-13,
        ];
        self.acc = [0.0; 2];
        self.n = 0;
        Some(e)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Onset {
    /// Onset time (ms), margin 0..1 of the peak over the onset threshold, and what the second
    /// stage reads.
    Knock {
        t: f64,
        margin: f32,
        feat: OnsetFeatures,
    },
    Other {
        t: f64,
    },
}

/// An onset being judged.
struct Candidate {
    t_on: f64,
    threshold: f32,
    peak: f32,
    /// When the energy last doubled: the peak to within 3 dB, so a knock whose beating partials
    /// edge slightly higher later still counts as impulsive.
    t_peak: f64,
    e_at_t_peak: f32,
    /// `[full, high]` energy summed over `BODY_MS`.
    body: [f64; 2],
}

pub struct Onsets {
    ratio: f32,
    refractory_ms: f64,
    max_attack_ms: f64,
    max_decay_ms: f64,
    min_body_ratio: f32,
    floor: f32,
    /// Energies of the previous blocks, most recent last (the rise test reads two blocks back).
    hist: [f32; DECAY_BLOCKS],
    refractory_until: f64,
    cand: Option<Candidate>,
    a_down: f32,
    a_up: f32,
}

impl Onsets {
    pub fn new(p: &TapParams) -> Self {
        Onsets {
            ratio: p.effective_onset_ratio(),
            refractory_ms: p.refractory_ms as f64,
            max_attack_ms: p.max_attack_ms as f64,
            max_decay_ms: p.max_decay_ms as f64,
            min_body_ratio: p.min_body_ratio,
            floor: 0.0,
            hist: [0.0; DECAY_BLOCKS],
            refractory_until: 0.0,
            cand: None,
            a_down: 1.0 - (-BLOCK_MS / FLOOR_TAU_DOWN_MS).exp() as f32,
            a_up: 1.0 - (-BLOCK_MS / FLOOR_TAU_UP_MS).exp() as f32,
        }
    }

    pub fn set_ratio(&mut self, ratio: f32) {
        self.ratio = ratio;
    }

    /// True while an onset is being judged.
    pub fn pending(&self) -> bool {
        self.cand.is_some()
    }

    /// One block's `[full, high]` energy at time `t` (ms). Returns an onset once judged.
    pub fn push(&mut self, eb: [f32; 2], t: f64) -> Option<Onset> {
        let e = eb[0];
        let mut out = None;
        if self.floor == 0.0 {
            self.floor = e;
        }
        if let Some(c) = &mut self.cand {
            if t - c.t_on < BODY_MS {
                c.body[0] += eb[0] as f64;
                c.body[1] += eb[1] as f64;
            }
            c.peak = c.peak.max(e);
            if e > 2.0 * c.e_at_t_peak {
                c.t_peak = t;
                c.e_at_t_peak = e;
            }
            let window = &self.hist[1..];
            let max = window.iter().fold(e, |m, &x| m.max(x));
            let mean = (window.iter().sum::<f32>() + e) / DECAY_BLOCKS as f32;
            let decayed = max < c.peak * 0.01 || mean < self.floor * 2.0;
            // The decay must start within `max_decay_ms` of the peak.
            if decayed || t - c.t_peak > self.max_decay_ms + DECAY_WINDOW_MS {
                let body = ((c.body[0] - c.body[1]) / c.body[1].max(1e-15)) as f32;
                let knock = decayed
                    && c.t_peak - c.t_on <= self.max_attack_ms
                    && body >= self.min_body_ratio;
                out = Some(if knock {
                    Onset::Knock {
                        t: c.t_on,
                        margin: 1.0 - c.threshold / c.peak,
                        feat: OnsetFeatures {
                            peak_db: 10.0 * c.peak.log10(),
                            decay_ms: (t - c.t_peak) as f32,
                        },
                    }
                } else {
                    Onset::Other { t: c.t_on }
                });
                self.cand = None;
            }
        } else {
            // The floor is frozen while an onset is judged.
            let a = if e < self.floor {
                self.a_down
            } else {
                self.a_up
            };
            self.floor = (self.floor + a * (e - self.floor)).max(1e-10);
        }
        let threshold = self.ratio * self.floor;
        if self.cand.is_none()
            && t >= self.refractory_until
            && e > threshold
            && e > RISE * self.hist[DECAY_BLOCKS - 2]
        {
            self.cand = Some(Candidate {
                t_on: t,
                threshold,
                peak: e,
                t_peak: t,
                e_at_t_peak: e,
                body: [eb[0] as f64, eb[1] as f64],
            });
            self.refractory_until = t + self.refractory_ms;
        }
        self.hist.rotate_left(1);
        self.hist[DECAY_BLOCKS - 1] = e;
        out
    }
}
