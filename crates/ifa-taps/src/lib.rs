//! Knock patterns ("taps") on the 16 kHz mono microphone stream: 2 to 4 knocks, optionally on
//! the left or right side. Pure signal processing, no device access.

mod detector;
mod onset;
mod params;
mod rhythm;
mod side;

pub use detector::{TapDetector, TapStats};
pub use params::TapParams;
pub use side::{gcc_phat, RawRing, RingWriter, SideError, SideEstimator};

use std::time::Instant;

/// Sample rate of the frames, the voice engine's (`ifa_voice::SAMPLE_RATE`).
pub const SAMPLE_RATE: u32 = 16_000;
/// Samples per frame, the voice engine's (`ifa_voice::FRAME`). The engine glue asserts both
/// constants match at compile time.
pub const FRAME: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideRule {
    Left,
    Right,
    Any,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapPattern {
    /// 2..=4
    pub count: u8,
    pub side: SideRule,
}

#[derive(Clone, Copy, Debug)]
pub struct TapEvent {
    pub count: u8,
    /// `None` when the side is unknown (one channel, or no clear delay).
    pub side: Option<Side>,
    /// Timestamp of the frame in which the pattern closed.
    pub at: Instant,
    /// 0.0..=1.0: how far the softest knock rose above its onset threshold.
    pub confidence: f32,
}

/// `Left`/`Right` match only an event measured on that side; `Any` matches every event.
pub fn matches(pattern: &TapPattern, ev: &TapEvent) -> bool {
    pattern.count == ev.count
        && match pattern.side {
            SideRule::Any => true,
            SideRule::Left => ev.side == Some(Side::Left),
            SideRule::Right => ev.side == Some(Side::Right),
        }
}
