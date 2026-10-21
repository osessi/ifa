//! Stage 1: high-pass + energy per sub-block (full band and > 2 kHz).
//! Stage 2: onsets over an adaptive floor; knock = instant attack, short decay, energy mostly in the body band.

const HI_HZ: f64 = 2000.0;
const BODY_MS: f64 = 16.0; // spectral check window after the onset

#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    /// Second-order high-pass (RBJ, Q = 0.707).
    fn highpass(sr: f64, hz: f64) -> Self {
        let w = 2.0 * std::f64::consts::PI * hz / sr;
        let alpha = w.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        let c = w.cos();
        let a0 = 1.0 + alpha;
        Biquad { b: [(1.0 + c) / 2.0 / a0, -(1.0 + c) / a0, (1.0 + c) / 2.0 / a0], a: [-2.0 * c / a0, (1.0 - alpha) / a0], z: [0.0; 2] }
    }
    fn run(&mut self, s: f64) -> f64 {
        // transposed direct form II
        let y = self.b[0] * s + self.z[0];
        self.z[0] = self.b[1] * s - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * s - self.a[1] * y;
        y
    }
}

/// Mean-square energy per sub-block: `[high-passed at hp_hz, high-passed at 2 kHz]`.
pub struct Energy {
    hp: Biquad,
    hi: Biquad,
    block: usize,
    acc: [f64; 2],
    n: usize,
}

impl Energy {
    pub fn new(sr: f64, hp_hz: f64, block_ms: f64) -> Self {
        Energy { hp: Biquad::highpass(sr, hp_hz), hi: Biquad::highpass(sr, HI_HZ), block: (block_ms * sr / 1000.0).round() as usize, acc: [0.0; 2], n: 0 }
    }
    pub fn feed(&mut self, x: &[f32], out: &mut Vec<[f32; 2]>) {
        for &s in x {
            let y = self.hp.run(s as f64);
            let h = self.hi.run(y);
            self.acc[0] += y * y;
            self.acc[1] += h * h;
            self.n += 1;
            if self.n == self.block {
                let k = self.block as f64;
                out.push([(self.acc[0] / k) as f32 + 1e-12, (self.acc[1] / k) as f32 + 1e-13]);
                self.acc = [0.0; 2];
                self.n = 0;
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub hp_hz: f64,
    pub block_ms: f64,
    pub ratio: f32,          // onset: energy > ratio × floor
    pub rise: f32,           // and energy > rise × energy two blocks earlier
    pub refractory_ms: f64,
    pub max_attack_ms: f64,  // peak within this time after the onset (impulsive)
    pub max_decay_ms: f64,   // decays to -20 dB (or 2× floor) within this time after the peak
    pub body_min: f32,       // energy below 2 kHz / energy above 2 kHz over the first 16 ms
    pub min_gap_ms: f64,
    pub max_gap_ms: f64,
    pub end_ms: f64,         // silence after the last knock that closes the pattern
    pub rate_window_s: f64,  // busy background: > rate_max_per_s onsets over this window before the pattern
    pub rate_max_per_s: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Knock(f64), // onset time, ms
    Other(f64),
}

struct Cand {
    t_on: f64,
    peak: f32,
    t_peak: f64,
    body: [f64; 2], // [full, high] energy over BODY_MS
}

pub struct Onsets {
    p: Params,
    floor: f32,
    hist: [f32; 2],
    refractory_until: f64,
    cand: Option<Cand>,
    a_down: f32,
    a_up: f32,
    pub last: (f64, f64, f32), // attack ms, decay ms (or -1 when it never decayed), body ratio of the last resolved onset
}

impl Onsets {
    pub fn new(p: Params) -> Self {
        Onsets {
            p,
            floor: 0.0,
            hist: [0.0; 2],
            refractory_until: 0.0,
            cand: None,
            a_down: 1.0 - (-p.block_ms / 50.0).exp() as f32,
            a_up: 1.0 - (-p.block_ms / 2000.0).exp() as f32,
            last: (0.0, 0.0, 0.0),
        }
    }
    pub fn pending(&self) -> bool {
        self.cand.is_some()
    }
    /// One sub-block `[full, high]` energy at time `t` (ms). Returns a resolved onset, if any.
    pub fn push(&mut self, eb: [f32; 2], t: f64) -> Option<Event> {
        let p = &self.p;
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
            if e > c.peak {
                c.peak = e;
                c.t_peak = t;
            }
            let decayed = e < (c.peak * 0.01).max(self.floor * 2.0);
            if decayed || t - c.t_peak > p.max_decay_ms {
                let body = ((c.body[0] - c.body[1]) / c.body[1].max(1e-15)) as f32;
                self.last = (c.t_peak - c.t_on, if decayed { t - c.t_peak } else { -1.0 }, body);
                let knock = decayed && c.t_peak - c.t_on <= p.max_attack_ms && body >= p.body_min;
                out = Some(if knock { Event::Knock(c.t_on) } else { Event::Other(c.t_on) });
                self.cand = None;
            }
        } else {
            let a = if e < self.floor { self.a_down } else { self.a_up };
            self.floor = (self.floor + a * (e - self.floor)).max(1e-10);
        }
        if self.cand.is_none() && t >= self.refractory_until && e > p.ratio * self.floor && e > p.rise * self.hist[0] {
            self.cand = Some(Cand { t_on: t, peak: e, t_peak: t, body: [eb[0] as f64, eb[1] as f64] });
            self.refractory_until = t + p.refractory_ms;
        }
        self.hist = [self.hist[1], e];
        out
    }
}
