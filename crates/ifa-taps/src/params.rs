/// Detector tuning. Defaults are the spike's chosen set (docs/spikes/2026-10-taps.md).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TapParams {
    /// High-pass cutoff before the energy (2nd order, Q 0.707).
    pub highpass_hz: f32,
    /// Onset: block energy over the adaptive floor (energy ratio, at sensitivity 0.5).
    pub onset_ratio: f32,
    pub refractory_ms: u32,
    /// Max time from onset to energy peak (a knock is impulsive).
    pub max_attack_ms: u32,
    /// Max time from the peak to -20 dB (a knock is short).
    pub max_decay_ms: u32,
    /// Energy below 2 kHz over energy above 2 kHz in the first 16 ms (removes key and mouse clicks).
    pub min_body_ratio: f32,
    pub min_gap_ms: u32,
    pub max_gap_ms: u32,
    /// Silence after the last knock that closes the pattern.
    pub end_ms: u32,
    /// Busy background: a pattern is dropped when more than `busy_max_per_s` onsets per second
    /// occurred over the `busy_window_ms` before its first knock.
    pub busy_window_ms: u32,
    pub busy_max_per_s: f32,
    /// 0.0..=1.0, scales `onset_ratio` (higher = softer knocks accepted).
    pub sensitivity: f32,
}

impl Default for TapParams {
    fn default() -> Self {
        TapParams {
            highpass_hz: 100.0,
            onset_ratio: 20.0,
            refractory_ms: 90,
            max_attack_ms: 16,
            max_decay_ms: 100,
            min_body_ratio: 2.0,
            min_gap_ms: 100,
            max_gap_ms: 560,
            end_ms: 560,
            busy_window_ms: 3000,
            busy_max_per_s: 1.5,
            sensitivity: 0.5,
        }
    }
}

impl TapParams {
    /// `onset_ratio` scaled by sensitivity: ×4 at 0.0, ×1 at 0.5, ×½ at 1.0 (lower ratios
    /// trigger on the noise bed).
    pub fn effective_onset_ratio(&self) -> f32 {
        let s = self.sensitivity.clamp(0.0, 1.0);
        let base: f32 = if s < 0.5 { 4.0 } else { 2.0 };
        self.onset_ratio * base.powf(1.0 - 2.0 * s)
    }
}
