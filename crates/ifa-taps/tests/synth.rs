//! Deterministic synthetic audio for the tests (ported from spikes/taps/src/synth.rs).
//! Levels are in "dB SPL equivalent": 94 dB = full-scale RMS 1.0. 16 kHz mono.
#![allow(dead_code)] // each test target uses a different subset

use std::f64::consts::PI;
use std::time::{Duration, Instant};

pub const SR: f64 = 16_000.0;

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    /// splitmix64
    pub fn u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn f(&mut self) -> f64 {
        (self.u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    pub fn range(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.f()
    }
    pub fn int(&mut self, a: u64, b_incl: u64) -> u64 {
        a + self.u64() % (b_incl - a + 1)
    }
    pub fn normal(&mut self) -> f64 {
        let u = self.f().max(1e-12);
        (-2.0 * u.ln()).sqrt() * (2.0 * PI * self.f()).cos()
    }
    pub fn chance(&mut self, p: f64) -> bool {
        self.f() < p
    }
    fn phase(&mut self) -> f64 {
        self.range(0.0, 2.0 * PI)
    }
}

pub fn db_rms(db: f64) -> f64 {
    10f64.powf((db - 94.0) / 20.0)
}

/// Sum of exponentially damped sinusoids `(freq Hz, amp, tau s, phase)`, normalised so the RMS
/// over its first 10 ms is 1.0.
pub struct Impact {
    parts: Vec<(f64, f64, f64, f64)>,
    len_s: f64,
}

impl Impact {
    fn new(parts: Vec<(f64, f64, f64, f64)>) -> Self {
        let len_s = parts.iter().map(|p| p.2).fold(0.0, f64::max) * 7.0;
        let mut imp = Impact { parts, len_s };
        let n = (0.010 * 48_000.0) as usize;
        let e = (0..n)
            .map(|i| imp.at(i as f64 / 48_000.0).powi(2))
            .sum::<f64>()
            / n as f64;
        let g = 1.0 / e.sqrt().max(1e-9);
        imp.parts.iter_mut().for_each(|p| p.1 *= g);
        imp
    }
    fn at(&self, t: f64) -> f64 {
        self.parts
            .iter()
            .map(|&(f, a, tau, ph)| a * (-t / tau).exp() * (2.0 * PI * f * t + ph).sin())
            .sum()
    }
    /// Adds the impact at `t0` seconds with a 10 ms RMS of `gain`.
    pub fn render(&self, buf: &mut [f32], t0: f64, gain: f64) {
        self.render_at(buf, SR, t0, gain);
    }
    /// [`render`](Self::render) into a buffer sampled at `sr`.
    pub fn render_at(&self, buf: &mut [f32], sr: f64, t0: f64, gain: f64) {
        let start = (t0 * sr).ceil().max(0.0) as usize;
        let end = (((t0 + self.len_s) * sr) as usize).min(buf.len());
        for (i, s) in buf.iter_mut().enumerate().take(end).skip(start) {
            *s += (gain * self.at(i as f64 / sr - t0)) as f32;
        }
    }
}

/// Knock: body 150–900 Hz (decay 5–30 ms) plus a 2–6 kHz click.
pub fn knock(r: &mut Rng) -> Impact {
    let tau = r.range(0.005, 0.030);
    let mut p = Vec::new();
    for _ in 0..r.int(2, 3) {
        p.push((
            r.range(150.0, 900.0),
            r.range(0.5, 1.0),
            tau * r.range(0.7, 1.3),
            r.phase(),
        ));
    }
    for _ in 0..r.int(1, 2) {
        p.push((
            r.range(2000.0, 6000.0),
            r.range(0.3, 0.6),
            r.range(0.0005, 0.002),
            r.phase(),
        ));
    }
    Impact::new(p)
}

/// Key click: short high click plus a weak body (overlaps knocks on purpose).
fn key_click(r: &mut Rng) -> Impact {
    let mut p = vec![(
        r.range(200.0, 600.0),
        r.range(0.3, 0.6),
        r.range(0.002, 0.008),
        r.phase(),
    )];
    for _ in 0..2 {
        p.push((
            r.range(1500.0, 5000.0),
            1.0,
            r.range(0.001, 0.004),
            r.phase(),
        ));
    }
    Impact::new(p)
}

fn slam(r: &mut Rng) -> Impact {
    let mut p = Vec::new();
    for _ in 0..3 {
        p.push((r.range(40.0, 150.0), 1.0, r.range(0.08, 0.25), r.phase()));
    }
    for _ in 0..2 {
        p.push((r.range(200.0, 600.0), 0.5, r.range(0.02, 0.06), r.phase()));
    }
    Impact::new(p)
}

fn kick(r: &mut Rng) -> Impact {
    Impact::new(vec![
        (r.range(50.0, 70.0), 1.0, r.range(0.08, 0.15), 0.0),
        (r.range(800.0, 1500.0), 0.2, 0.002, r.phase()),
    ])
}

fn noise_burst(buf: &mut [f32], t0: f64, tau: f64, gain: f64, r: &mut Rng, highpass: bool) {
    let start = (t0 * SR).ceil().max(0.0) as usize;
    let end = (((t0 + tau * 7.0) * SR) as usize).min(buf.len());
    let mut prev = 0.0;
    for (i, s) in buf.iter_mut().enumerate().take(end).skip(start) {
        let w = r.normal();
        let v = if highpass { (w - prev) * 0.7 } else { w };
        prev = w;
        *s += (gain * v * (-(i as f64 / SR - t0) / tau).exp()) as f32;
    }
}

/// `secs` of pink noise (Paul Kellet filter) at `db`.
pub fn bed(secs: f64, db: f64, r: &mut Rng) -> Vec<f32> {
    pink((secs * SR) as usize, db, r)
}

/// `n` samples of pink noise at `db` (the filter is the same at any rate).
pub fn pink(n: usize, db: f64, r: &mut Rng) -> Vec<f32> {
    let mut b = [0f64; 7];
    let mut out: Vec<f32> = Vec::with_capacity(n);
    for _ in 0..n {
        let w = r.normal();
        b[0] = 0.99886 * b[0] + w * 0.0555179;
        b[1] = 0.99332 * b[1] + w * 0.0750759;
        b[2] = 0.96900 * b[2] + w * 0.1538520;
        b[3] = 0.86650 * b[3] + w * 0.3104856;
        b[4] = 0.55000 * b[4] + w * 0.5329522;
        b[5] = -0.7616 * b[5] - w * 0.0168980;
        let v = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
        b[6] = w * 0.115926;
        out.push(v as f32);
    }
    let rms = (out.iter().map(|&x| (x as f64).powi(2)).sum::<f64>() / n.max(1) as f64).sqrt();
    let g = (db_rms(db) / rms) as f32;
    out.iter_mut().for_each(|x| *x *= g);
    out
}

/// One knock pattern from `t0` s: `count` knocks, `gap_s` apart with ±15 % jitter, at `db` (±2 dB
/// per knock). Returns the time of the last knock, in seconds.
pub fn add_pattern(buf: &mut [f32], r: &mut Rng, t0: f64, count: u32, gap_s: f64, db: f64) -> f64 {
    let imp = knock(r);
    let mut t = t0;
    for k in 0..count {
        if k > 0 {
            t += gap_s * r.range(0.85, 1.15);
        }
        imp.render(buf, t, db_rms(db + r.range(-2.0, 2.0)));
    }
    t
}

/// An object set down that bounces: `n` impacts from `t0` s, the first at `db`, each `drop_db`
/// weaker and 30 % sooner than the one before, the first gap `gap_s` (±10 %).
pub fn add_bounces(
    buf: &mut [f32],
    r: &mut Rng,
    t0: f64,
    n: u32,
    db: f64,
    drop_db: f64,
    gap_s: f64,
) {
    let imp = knock(r);
    let (mut t, mut gap, mut level) = (t0, gap_s * r.range(0.9, 1.1), db);
    for _ in 0..n {
        imp.render(buf, t, db_rms(level));
        t += gap;
        gap *= 0.7;
        level -= drop_db;
    }
}

/// A hand clap at `t0` s: a broadband noise burst (5–12 ms decay) and a short room tail.
pub fn add_clap(buf: &mut [f32], r: &mut Rng, t0: f64, db: f64) {
    let g = db_rms(db) * 1.6;
    noise_burst(buf, t0, r.range(0.005, 0.012), g, r, false);
    noise_burst(buf, t0 + 0.004, 0.03, g * 0.08, r, false);
}

/// Irregular typing over the whole buffer: bursts of 5–40 keys at 3–8 keys/s, 69 ± 6 dB.
pub fn add_typing(buf: &mut [f32], r: &mut Rng) {
    let end = buf.len() as f64 / SR;
    let mut t = r.range(0.0, 3.0);
    while t < end {
        let rate = r.range(3.0, 8.0);
        for _ in 0..r.int(5, 40) {
            key_click(r).render(buf, t, db_rms(69.0 + r.range(-6.0, 6.0)));
            let hesitation = if r.chance(0.08) {
                r.range(2.0, 4.0)
            } else {
                1.0
            };
            t += ((1.0 / rate) * (0.45 * r.normal()).exp() * hesitation).max(0.04);
        }
        t += r.range(0.5, 5.0);
    }
}

/// Speech-like phrases: harmonic syllables (f0 100–220 Hz) with plosives, 65 ± 6 dB.
pub fn add_speech(buf: &mut [f32], r: &mut Rng) {
    let end = buf.len() as f64 / SR;
    let mut t = r.range(0.0, 2.0);
    while t < end {
        let phrase_end = t + r.range(1.0, 4.0);
        let level = db_rms(65.0 + r.range(-6.0, 6.0));
        while t < phrase_end {
            let dur = r.range(0.12, 0.30);
            let f0 = r.range(100.0, 220.0);
            let glide = r.range(-0.15, 0.15);
            let start = (t * SR) as usize;
            let len = (dur * SR) as usize;
            let mut phase = 0.0f64;
            for i in 0..len.min(buf.len().saturating_sub(start)) {
                let x = i as f64 / len as f64;
                let env = (x / 0.12).min(1.0).min((1.0 - x) / 0.2).max(0.0);
                let env = 0.5 - 0.5 * (PI * env).cos();
                phase += 2.0 * PI * f0 * (1.0 + glide * x) / SR;
                let s: f64 = (1..=12).map(|h| (h as f64 * phase).sin() / h as f64).sum();
                buf[start + i] += (level * env * s / 0.89) as f32;
            }
            if r.chance(0.3) {
                noise_burst(buf, t, r.range(0.005, 0.010), level * 0.3, r, true);
            }
            t += dur + r.range(0.02, 0.10);
        }
        t += if r.chance(0.2) {
            r.range(2.0, 8.0)
        } else {
            r.range(0.3, 2.0)
        };
    }
}

/// Drum loops at 80–140 BPM: kick, snare, hats.
pub fn add_drums(buf: &mut [f32], r: &mut Rng) {
    let end = buf.len() as f64 / SR;
    let mut t = r.range(0.0, 2.0);
    while t < end {
        let beat = 60.0 / r.range(80.0, 140.0);
        let bars = r.int(4, 16);
        let level = 70.0 + r.range(-6.0, 6.0);
        let (k, hat) = (kick(r), r.range(0.008, 0.025));
        for b in 0..bars * 4 {
            let tb = t + b as f64 * beat;
            if tb >= end {
                break;
            }
            if b % 2 == 0 || r.chance(0.2) {
                k.render(buf, tb, db_rms(level));
            }
            if b % 2 == 1 {
                let g = db_rms(level - 3.0);
                Impact::new(vec![(r.range(180.0, 220.0), 1.0, r.range(0.03, 0.06), 0.0)]).render(
                    buf,
                    tb,
                    g * 0.6,
                );
                noise_burst(buf, tb, r.range(0.03, 0.06), g, r, false);
            }
            for h in 0..2 {
                noise_burst(
                    buf,
                    tb + h as f64 * beat / 2.0,
                    hat,
                    db_rms(level - 8.0),
                    r,
                    true,
                );
            }
        }
        t += (bars * 4) as f64 * beat
            + if r.chance(0.5) {
                r.range(2.0, 20.0)
            } else {
                0.0
            };
    }
}

/// One slam (80–95 dB, 30 % with a latch bounce) every `every_s` seconds on average (±50 %).
pub fn add_slams(buf: &mut [f32], r: &mut Rng, every_s: f64) {
    let end = buf.len() as f64 / SR;
    let mut t = r.range(1.0, every_s);
    while t < end - 2.0 {
        let s = slam(r);
        let g = db_rms(r.range(80.0, 95.0));
        s.render(buf, t, g);
        if r.chance(0.3) {
            s.render(buf, t + r.range(0.08, 0.30), g * 0.5);
        }
        t += every_s * r.range(0.5, 1.5);
    }
}

/// Clips to full scale like a real input would.
pub fn clip(buf: &mut [f32]) {
    buf.iter_mut().for_each(|x| *x = x.clamp(-1.0, 1.0));
}

/// Frame `i` is stamped `base + i × 32 ms`.
pub fn frame_at(base: Instant, i: usize) -> Instant {
    base + Duration::from_micros(i as u64 * 32_000)
}

/// Rate of the raw two-channel input in the side tests.
pub const SR_RAW: f64 = 48_000.0;

/// One knock on two channels at 48 kHz, `len` samples, channel 1 delayed by `delay` samples
/// (negative: channel 0 late). Each channel gets two early reflections (1–5 ms, gain 0.2–0.5)
/// and its own pink noise `snr_db` below the knock. Returns both channels and the onset (s).
pub fn stereo_knock(r: &mut Rng, delay: f64, snr_db: f64, len: usize) -> (Vec<f32>, Vec<f32>, f64) {
    let imp = knock(r);
    let t0 = 0.005 + r.range(0.0, 0.001);
    let mut ch = [vec![0f32; len], vec![0f32; len]];
    for (c, buf) in ch.iter_mut().enumerate() {
        let start = t0 + if c == 1 { delay / SR_RAW } else { 0.0 };
        imp.render_at(buf, SR_RAW, start, 1.0);
        for _ in 0..2 {
            imp.render_at(
                buf,
                SR_RAW,
                start + r.range(0.001, 0.005),
                r.range(0.2, 0.5),
            );
        }
        let noise = pink(len, 94.0 - snr_db, r);
        buf.iter_mut().zip(noise).for_each(|(s, n)| *s += n);
    }
    let [a, b] = ch;
    (a, b, t0)
}
