//! Side of a knock from the inter-channel delay (GCC-PHAT).

use rustfft::{num_complex::Complex, FftPlanner};

pub struct Gcc {
    n: usize,
    band: (usize, usize), // bins kept: knock energy band, 150 Hz - 7 kHz
    fwd: std::sync::Arc<dyn rustfft::Fft<f32>>,
    inv: std::sync::Arc<dyn rustfft::Fft<f32>>,
}

impl Gcc {
    pub fn new(n: usize, sr: f64) -> Self {
        let mut pl = FftPlanner::new();
        let bin = |hz: f64| (hz * n as f64 / sr).round() as usize;
        Gcc { n, band: (bin(150.0), bin(7000.0).min(n / 2)), fwd: pl.plan_fft_forward(n), inv: pl.plan_fft_inverse(n) }
    }

    /// Delay of `b` relative to `a` in samples (> 0: `b` arrives later), searched in ±`max_lag`, sub-sample by parabola.
    pub fn delay(&self, a: &[f32], b: &[f32], max_lag: usize) -> f32 {
        let n = self.n;
        let load = |x: &[f32]| {
            let mut v: Vec<Complex<f32>> = x.iter().take(n / 2).map(|&s| Complex::new(s, 0.0)).collect();
            v.resize(n, Complex::new(0.0, 0.0));
            v
        };
        let (mut fa, mut fb) = (load(a), load(b));
        self.fwd.process(&mut fa);
        self.fwd.process(&mut fb);
        let mut r: Vec<Complex<f32>> = fa
            .iter()
            .zip(&fb)
            .enumerate()
            .map(|(k, (x, y))| {
                let f = k.min(n - k);
                if f < self.band.0 || f > self.band.1 {
                    return Complex::new(0.0, 0.0);
                }
                let c = y * x.conj();
                c / c.norm().max(1e-12)
            })
            .collect();
        self.inv.process(&mut r);
        let at = |lag: i64| r[lag.rem_euclid(n as i64) as usize].re;
        let m = max_lag as i64;
        let best = (-m..=m).max_by(|&x, &y| at(x).total_cmp(&at(y))).unwrap();
        let (l, c, rr) = (at(best - 1), at(best), at(best + 1));
        let den = l - 2.0 * c + rr;
        let frac = if den.abs() > 1e-12 { 0.5 * (l - rr) / den } else { 0.0 };
        best as f32 + frac.clamp(-0.5, 0.5)
    }
}
