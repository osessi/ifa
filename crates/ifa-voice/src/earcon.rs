//! Two soft earcons (listening starts, stop). They are played through the speech output, so the
//! echo canceller's reference holds them and they never reach a transcription.

use std::f32::consts::PI;

/// Which earcon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Earcon {
    /// Rising pair (660 → 880 Hz): Ifa listens for the command.
    Listen,
    /// Falling pair (880 → 660 Hz): Ifa stopped.
    Stop,
}

/// Length of an earcon.
pub const EARCON_MS: u32 = 120;
/// Raised-cosine attack and release.
const RAMP_MS: u32 = 10;
/// Peak level: −24 dBFS.
pub const EARCON_PEAK: f32 = 0.063_095_73;

/// Mono PCM of `kind` at `sample_rate`: two 60 ms sine tones with a continuous phase.
pub fn earcon(kind: Earcon, sample_rate: u32) -> Vec<f32> {
    let (first, second) = match kind {
        Earcon::Listen => (660.0, 880.0),
        Earcon::Stop => (880.0, 660.0),
    };
    let len = (sample_rate * EARCON_MS / 1000) as usize;
    let ramp = ((sample_rate * RAMP_MS / 1000) as usize).max(1);
    let rate = sample_rate as f32;
    let mut phase = 0.0f32;
    (0..len)
        .map(|i| {
            let freq = if i < len / 2 { first } else { second };
            phase = (phase + 2.0 * PI * freq / rate) % (2.0 * PI);
            let edge = i.min(len - 1 - i);
            let gain = if edge < ramp {
                0.5 - 0.5 * (PI * edge as f32 / ramp as f32).cos()
            } else {
                1.0
            };
            phase.sin() * gain * EARCON_PEAK
        })
        .collect()
}
