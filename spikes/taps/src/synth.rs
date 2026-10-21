//! Deterministic synthetic audio: knocks, patterns and background classes.
//! Levels are in "dB SPL equivalent" with 94 dB = full-scale RMS 1.0.

use std::f64::consts::PI;

pub const SEG_S: f64 = 600.0;

pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    pub fn u64(&mut self) -> u64 {
        // splitmix64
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
}

pub fn db_rms(db: f64) -> f64 {
    10f64.powf((db - 94.0) / 20.0)
}

/// Sum of exponentially damped sinusoids, rendered analytically (fractional onsets are exact).
#[derive(Clone)]
pub struct Impact {
    parts: Vec<(f64, f64, f64, f64)>, // freq Hz, amp, tau s, phase
    len_s: f64,
}

impl Impact {
    fn new(parts: Vec<(f64, f64, f64, f64)>) -> Self {
        let len_s = parts.iter().map(|p| p.2).fold(0.0, f64::max) * 7.0;
        let mut imp = Impact { parts, len_s };
        // normalise: RMS over the first 10 ms = 1.0
        let sr = 48_000.0;
        let n = (0.010 * sr) as usize;
        let e: f64 = (0..n).map(|i| imp.at(i as f64 / sr).powi(2)).sum::<f64>() / n as f64;
        let g = 1.0 / e.sqrt().max(1e-9);
        for p in &mut imp.parts {
            p.1 *= g;
        }
        imp
    }
    fn at(&self, t: f64) -> f64 {
        self.parts.iter().map(|&(f, a, tau, ph)| a * (-t / tau).exp() * (2.0 * PI * f * t + ph).sin()).sum()
    }
    /// Adds the impact starting at `t0` seconds, scaled so its 10 ms RMS is `gain`.
    pub fn render(&self, buf: &mut [f32], sr: f64, t0: f64, gain: f64) {
        let start = (t0 * sr).ceil().max(0.0) as usize;
        let end = (((t0 + self.len_s) * sr) as usize).min(buf.len());
        for (i, s) in buf.iter_mut().enumerate().take(end).skip(start) {
            *s += (gain * self.at(i as f64 / sr - t0)) as f32;
        }
    }
}

fn ph(r: &mut Rng) -> f64 {
    r.range(0.0, 2.0 * PI)
}

/// Knock: body 150–900 Hz (decay 5–30 ms) + click 2–6 kHz.
pub fn knock(r: &mut Rng) -> Impact {
    let tau = r.range(0.005, 0.030);
    let mut p = Vec::new();
    for _ in 0..r.int(2, 3) {
        p.push((r.range(150.0, 900.0), r.range(0.5, 1.0), tau * r.range(0.7, 1.3), ph(r)));
    }
    for _ in 0..r.int(1, 2) {
        p.push((r.range(2000.0, 6000.0), r.range(0.3, 0.6), r.range(0.0005, 0.002), ph(r)));
    }
    Impact::new(p)
}

/// Key click: short high click + weak "thock" body (overlaps knocks on purpose).
fn key_click(r: &mut Rng) -> Impact {
    let mut p = vec![(r.range(200.0, 600.0), r.range(0.3, 0.6), r.range(0.002, 0.008), ph(r))];
    for _ in 0..2 {
        p.push((r.range(1500.0, 5000.0), 1.0, r.range(0.001, 0.004), ph(r)));
    }
    Impact::new(p)
}

fn mouse_click(r: &mut Rng) -> Impact {
    Impact::new(vec![
        (r.range(2000.0, 6000.0), 1.0, r.range(0.0004, 0.0015), ph(r)),
        (r.range(2000.0, 6000.0), 0.7, r.range(0.0004, 0.0015), ph(r)),
        (r.range(300.0, 800.0), 0.2, r.range(0.001, 0.003), ph(r)),
    ])
}

fn slam(r: &mut Rng) -> Impact {
    let mut p = Vec::new();
    for _ in 0..3 {
        p.push((r.range(40.0, 150.0), 1.0, r.range(0.08, 0.25), ph(r)));
    }
    for _ in 0..2 {
        p.push((r.range(200.0, 600.0), 0.5, r.range(0.02, 0.06), ph(r)));
    }
    Impact::new(p)
}

fn kick(r: &mut Rng) -> Impact {
    Impact::new(vec![
        (r.range(50.0, 70.0), 1.0, r.range(0.08, 0.15), 0.0),
        (r.range(800.0, 1500.0), 0.2, 0.002, ph(r)),
    ])
}

fn noise_burst(buf: &mut [f32], sr: f64, t0: f64, tau: f64, gain: f64, r: &mut Rng, highpass: bool) {
    let start = (t0 * sr).ceil().max(0.0) as usize;
    let end = (((t0 + tau * 7.0) * sr) as usize).min(buf.len());
    let mut prev = 0.0;
    for (i, s) in buf.iter_mut().enumerate().take(end).skip(start) {
        let w = r.normal();
        let v = if highpass { (w - prev) * 0.7 } else { w };
        prev = w;
        *s += (gain * v * (-(i as f64 / sr - t0) / tau).exp()) as f32;
    }
}

/// Pink noise (Paul Kellet filter), unit RMS.
pub fn pink(n: usize, r: &mut Rng) -> Vec<f32> {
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
    out.iter_mut().for_each(|x| *x /= rms as f32);
    out
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Class {
    Noise,
    Typing,
    Mouse,
    Speech,
    Drums,
    Slams,
}
pub const CLASSES: [Class; 6] = [Class::Noise, Class::Typing, Class::Mouse, Class::Speech, Class::Drums, Class::Slams];

impl Class {
    pub fn name(self) -> &'static str {
        match self {
            Class::Noise => "pink noise 30-60 dB",
            Class::Typing => "typing + noise",
            Class::Mouse => "mouse clicks",
            Class::Speech => "speech-like",
            Class::Drums => "drum loops",
            Class::Slams => "single slams",
        }
    }
    pub fn slug(self) -> &'static str {
        match self {
            Class::Noise => "noise",
            Class::Typing => "typing",
            Class::Mouse => "mouse",
            Class::Speech => "speech",
            Class::Drums => "drums",
            Class::Slams => "slams",
        }
    }
    /// Seconds of background-only audio used for false triggers.
    pub fn false_hours(self) -> f64 {
        if self == Class::Typing { 2.0 } else { 1.0 }
    }
}

#[derive(Clone, Debug)]
pub struct Label {
    pub start_s: f64,
    pub last_s: f64,
    pub count: u32,
    pub side: &'static str,
    pub snr_db: f64,
}

fn free(t: f64, quiet: &[(f64, f64)]) -> bool {
    !quiet.iter().any(|&(a, b)| t >= a && t <= b)
}

/// One 600 s segment at `sr`: background of `class`, plus knock patterns when `patterns`.
pub fn segment(class: Class, r: &mut Rng, patterns: bool, sr: f64) -> (Vec<f32>, Vec<Label>) {
    let n = (SEG_S * sr) as usize;
    // Pattern plan first, so backgrounds can leave the hands-off windows quiet.
    let mut plan: Vec<(Vec<f64>, f64, Impact)> = Vec::new();
    if patterns {
        let mut t = r.range(2.0, 4.0);
        while t < SEG_S - 5.0 {
            let count = r.int(2, 4);
            let base = r.range(0.120, 0.450);
            let mut times = vec![t];
            for _ in 1..count {
                let last = *times.last().unwrap();
                times.push(last + base * r.range(0.85, 1.15));
            }
            let level = 75.0 + r.range(-12.0, 12.0);
            let last = *times.last().unwrap();
            plan.push((times, level, knock(r)));
            t = last + r.range(3.5, 6.0);
        }
    }
    // Typing and mouse stop 2 s before the owner knocks (hands move to the palm rest).
    let quiet: Vec<(f64, f64)> = match class {
        Class::Typing | Class::Mouse => plan.iter().map(|p| (p.0[0] - 2.0, p.0.last().unwrap() + 1.0)).collect(),
        _ => vec![],
    };

    // Noise bed: level in dB over time.
    let mut buf = pink(n, r);
    let mut levels: Vec<(f64, f64)> = Vec::new(); // (time, dB) breakpoints
    match class {
        Class::Noise => {
            let mut t = 0.0;
            while t <= SEG_S + 30.0 {
                levels.push((t, r.range(30.0, 60.0)));
                t += 30.0;
            }
        }
        Class::Slams => levels.push((0.0, 40.0)),
        _ => levels.push((0.0, r.range(35.0, 45.0))),
    }
    let level_at = |t: f64| -> f64 {
        if levels.len() == 1 {
            return levels[0].1;
        }
        let k = ((t / 30.0) as usize).min(levels.len() - 2);
        let (t0, a) = levels[k];
        let b = levels[k + 1].1;
        let x = ((t - t0 - 28.0) / 2.0).clamp(0.0, 1.0); // 2 s ramp at the end of each 30 s step
        a + (b - a) * x
    };
    for (i, s) in buf.iter_mut().enumerate() {
        *s *= db_rms(level_at(i as f64 / sr)) as f32;
    }

    match class {
        Class::Noise => {}
        Class::Typing => typing(&mut buf, sr, r, &quiet),
        Class::Mouse => mouse(&mut buf, sr, r, &quiet),
        Class::Speech => speech(&mut buf, sr, r),
        Class::Drums => drums(&mut buf, sr, r),
        Class::Slams => slams(&mut buf, sr, r),
    }

    let mut labels = Vec::new();
    for (times, level, imp) in &plan {
        for &t in times {
            imp.render(&mut buf, sr, t, db_rms(level + r.range(-2.0, 2.0)));
        }
        labels.push(Label {
            start_s: times[0],
            last_s: *times.last().unwrap(),
            count: times.len() as u32,
            side: "any",
            snr_db: level - level_at(times[0]),
        });
    }
    buf.iter_mut().for_each(|x| *x = x.clamp(-1.0, 1.0));
    (buf, labels)
}

fn typing(buf: &mut [f32], sr: f64, r: &mut Rng, quiet: &[(f64, f64)]) {
    let mut t = r.range(0.0, 3.0);
    while t < SEG_S {
        let keys = r.int(5, 40);
        let rate = r.range(3.0, 8.0);
        for _ in 0..keys {
            if free(t, quiet) {
                key_click(r).render(buf, sr, t, db_rms(69.0 + r.range(-6.0, 6.0)));
            }
            // irregular: log-normal gaps around 1/rate, occasional hesitation
            let g = (1.0 / rate) * (0.45 * r.normal()).exp() * if r.chance(0.08) { r.range(2.0, 4.0) } else { 1.0 };
            t += g.max(0.04);
        }
        t += r.range(0.5, 5.0);
    }
}

fn mouse(buf: &mut [f32], sr: f64, r: &mut Rng, quiet: &[(f64, f64)]) {
    let mut t = r.range(0.0, 3.0);
    while t < SEG_S {
        if free(t, quiet) {
            let gain = db_rms(55.0 + r.range(-6.0, 6.0));
            let c = mouse_click(r);
            c.render(buf, sr, t, gain);
            if r.chance(0.2) {
                c.render(buf, sr, t + r.range(0.080, 0.200), gain); // double click
            }
        }
        t += r.range(1.0, 10.0);
    }
}

fn speech(buf: &mut [f32], sr: f64, r: &mut Rng) {
    let mut t = r.range(0.0, 2.0);
    while t < SEG_S {
        let phrase_end = t + r.range(1.0, 4.0);
        let level = db_rms(65.0 + r.range(-6.0, 6.0));
        while t < phrase_end {
            let dur = r.range(0.12, 0.30);
            let f0 = r.range(100.0, 220.0);
            let glide = r.range(-0.15, 0.15);
            let start = (t * sr) as usize;
            let len = (dur * sr) as usize;
            let mut phase = 0.0f64;
            for i in 0..len {
                let k = start + i;
                if k >= buf.len() {
                    break;
                }
                let x = i as f64 / len as f64;
                let env = (x / 0.12).min(1.0).min((1.0 - x) / 0.2).max(0.0); // ~25 ms attack
                let env = 0.5 - 0.5 * (PI * env).cos();
                phase += 2.0 * PI * f0 * (1.0 + glide * x) / sr;
                let mut s = 0.0;
                for h in 1..=12 {
                    s += (h as f64 * phase).sin() / h as f64;
                }
                buf[k] += (level * env * s / 0.89) as f32;
            }
            if r.chance(0.3) {
                noise_burst(buf, sr, t, r.range(0.005, 0.010), level * 0.3, r, true); // plosive
            }
            t += dur + r.range(0.02, 0.10);
        }
        t += if r.chance(0.2) { r.range(2.0, 8.0) } else { r.range(0.3, 2.0) };
    }
}

fn drums(buf: &mut [f32], sr: f64, r: &mut Rng) {
    let mut t = r.range(0.0, 2.0);
    while t < SEG_S {
        let bpm = r.range(80.0, 140.0);
        let beat = 60.0 / bpm;
        let bars = r.int(4, 16);
        let level = 70.0 + r.range(-6.0, 6.0);
        let (k, hat) = (kick(r), r.range(0.008, 0.025));
        for b in 0..bars * 4 {
            let tb = t + b as f64 * beat;
            if tb >= SEG_S {
                break;
            }
            if b % 2 == 0 || r.chance(0.2) {
                k.render(buf, sr, tb, db_rms(level));
            }
            if b % 2 == 1 {
                let g = db_rms(level - 3.0);
                Impact::new(vec![(r.range(180.0, 220.0), 1.0, r.range(0.03, 0.06), 0.0)]).render(buf, sr, tb, g * 0.6);
                noise_burst(buf, sr, tb, r.range(0.03, 0.06), g, r, false);
            }
            for h in 0..2 {
                noise_burst(buf, sr, tb + h as f64 * beat / 2.0, hat, db_rms(level - 8.0), r, true);
            }
        }
        t += (bars * 4) as f64 * beat + if r.chance(0.5) { r.range(2.0, 20.0) } else { 0.0 };
    }
}

fn slams(buf: &mut [f32], sr: f64, r: &mut Rng) {
    let mut t = r.range(5.0, 30.0);
    while t < SEG_S {
        let s = slam(r);
        let g = db_rms(r.range(80.0, 95.0));
        s.render(buf, sr, t, g);
        if r.chance(0.3) {
            s.render(buf, sr, t + r.range(0.08, 0.30), g * 0.5); // latch bounce
        }
        t += r.range(15.0, 90.0);
    }
}

/// Stereo 48 kHz knock with an inter-channel delay (`delay` samples, > 0 = right channel late = knock on the left),
/// independent per-channel noise and two early reflections per channel.
pub fn stereo_knock(r: &mut Rng, delay: f64, snr_db: f64, len: usize) -> (Vec<f32>, Vec<f32>, f64) {
    let sr = 48_000.0;
    let imp = knock(r);
    let t0 = 0.005 + r.range(0.0, 0.001);
    let mut ch = [vec![0f32; len], vec![0f32; len]];
    for (c, buf) in ch.iter_mut().enumerate() {
        let start = t0 + if c == 1 { delay / sr } else { 0.0 };
        imp.render(buf, sr, start, 1.0);
        for _ in 0..2 {
            imp.render(buf, sr, start + r.range(0.001, 0.005), r.range(0.2, 0.5));
        }
        let noise = pink(len, r);
        let g = 10f64.powf(-snr_db / 20.0) as f32;
        buf.iter_mut().zip(noise).for_each(|(s, n)| *s += n * g);
    }
    let [a, b] = ch;
    (a, b, t0)
}
