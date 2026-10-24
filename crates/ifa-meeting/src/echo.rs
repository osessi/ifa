//! Without headphones, the others' voices come out of the speakers and back into the
//! microphone. The computer's own sound is the reference: where the microphone holds no more
//! energy than the echo of that sound explains, it heard the others, not the owner.
//!
//! Ported from Coucou `NotchBuddy/Sources/App/NoteEcho.swift` (pure functions on 16 kHz samples).

use crate::SAMPLE_RATE;

/// Levels are measured on 20 ms frames.
const FRAME: usize = SAMPLE_RATE as usize / 50;
/// How much louder than the echo the microphone must be to be the owner's (amplitude ×3 ≈ 10 dB).
const MARGIN: f32 = 3.0;
/// The microphone lags behind what the computer plays: searched from −100 ms to +500 ms.
const LAGS: std::ops::RangeInclusive<isize> = -5..=25;
/// Fewer active frames than this (1 s) and the echo cannot be estimated.
const MIN_FRAMES: usize = 50;

pub struct EchoFilter;

impl EchoFilter {
    /// One flag per 20 ms frame of `mic`: `false` when the microphone holds only the echo of
    /// the computer's sound (the others' voices), `true` otherwise (the owner speaking, or the
    /// computer playing nothing then). All `true` when the computer played too little to tell.
    pub fn mine_mask(mic: &[f32], system: &[f32]) -> Vec<bool> {
        let mic = levels(mic);
        let sys = levels(system);
        match Analysis::new(&mic, &sys) {
            None => vec![true; mic.len()],
            Some(a) => (0..mic.len()).map(|f| !a.is_echo(f, &mic, &sys)).collect(),
        }
    }
}

/// RMS level of each 20 ms frame.
fn levels(samples: &[f32]) -> Vec<f32> {
    samples
        .chunks(FRAME)
        .map(|c| (c.iter().map(|s| s * s).sum::<f32>() / c.len() as f32).sqrt())
        .collect()
}

fn percentile(values: &[f32], p: f64) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    let i = ((sorted.len() - 1) as f64 * p) as usize;
    sorted[i.min(sorted.len() - 1)]
}

fn pearson(xs: &[f32], ys: &[f32]) -> f32 {
    let n = xs.len() as f32;
    let mx = xs.iter().sum::<f32>() / n;
    let my = ys.iter().sum::<f32>() / n;
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (x, y) in xs.iter().zip(ys) {
        let (dx, dy) = (x - mx, y - my);
        sxy += dx * dy;
        sxx += dx * dx;
        syy += dy * dy;
    }
    if sxx > 0.0 && syy > 0.0 {
        sxy / (sxx * syy).sqrt()
    } else {
        0.0
    }
}

/// How the computer's sound reaches the microphone: the delay and the strength of the echo.
struct Analysis {
    /// Frames the microphone lags behind the computer's sound.
    lag: isize,
    /// The microphone's level for one unit of the computer's sound (≈ 0 with headphones).
    gain: f32,
    /// Below this, the computer plays nothing.
    sys_active: f32,
    /// The microphone's level in silence.
    mic_floor: f32,
}

impl Analysis {
    fn new(mic: &[f32], sys: &[f32]) -> Option<Self> {
        if mic.is_empty() || sys.is_empty() {
            return None;
        }
        let sys_active = (percentile(sys, 0.1) * 4.0).max(0.004);
        let active: Vec<usize> = (0..sys.len()).filter(|&t| sys[t] > sys_active).collect();
        if active.len() < MIN_FRAMES {
            return None;
        }
        let mic_floor = percentile(mic, 0.1);
        let pairs = |lag: isize| {
            active.iter().filter_map(move |&t| {
                let f = t as isize + lag;
                (f >= 0 && (f as usize) < mic.len()).then(|| (sys[t], mic[f as usize]))
            })
        };

        // The delay: where the microphone's levels follow the computer's best. Correlated in
        // dB (unlike Coucou), so the owner talking over the others does not pull the lag away.
        let db = |v: f32| (v + 1e-6).ln();
        let mut best = (0isize, f32::NEG_INFINITY);
        for lag in LAGS {
            let (xs, ys): (Vec<f32>, Vec<f32>) = pairs(lag).map(|(s, m)| (db(s), db(m))).unzip();
            if xs.len() < MIN_FRAMES {
                continue;
            }
            let corr = pearson(&xs, &ys);
            if corr > best.1 {
                best = (lag, corr);
            }
        }

        // The echo's strength: while only the others speak, the microphone is the computer's
        // sound times this. When the owner speaks over them the ratio is far higher, so a low
        // percentile skips those moments.
        let ratios: Vec<f32> = pairs(best.0).map(|(s, m)| m / s).collect();
        if ratios.len() < MIN_FRAMES {
            return None;
        }
        Some(Self {
            lag: best.0,
            gain: percentile(&ratios, 0.35),
            sys_active,
            mic_floor,
        })
    }

    /// True when mic frame `f` holds nothing more than the echo; false when the computer plays
    /// nothing then.
    fn is_echo(&self, f: usize, mic: &[f32], sys: &[f32]) -> bool {
        let t = f as isize - self.lag;
        if t < 0 || t as usize >= sys.len() || sys[t as usize] <= self.sys_active {
            return false;
        }
        mic[f] <= MARGIN * self.gain * sys[t as usize] + 2.0 * self.mic_floor
    }
}
