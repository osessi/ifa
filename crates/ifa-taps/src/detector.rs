use crate::onset::{BlockEnergy, Onsets, BLOCK_MS};
use crate::rhythm::Rhythm;
use crate::{TapEvent, TapParams, FRAME};
use std::time::Instant;

/// Streaming knock-pattern detector over 16 kHz mono frames. No allocation per frame.
pub struct TapDetector {
    params: TapParams,
    energy: BlockEnergy,
    onsets: Onsets,
    rhythm: Rhythm,
    blocks: u64,
}

impl TapDetector {
    pub fn new(params: TapParams) -> Self {
        TapDetector {
            energy: BlockEnergy::new(params.highpass_hz),
            onsets: Onsets::new(&params),
            rhythm: Rhythm::new(&params),
            blocks: 0,
            params,
        }
    }

    /// Feeds one frame stamped `at`; returns a pattern when one closes in this frame.
    pub fn push_frame(&mut self, frame: &[f32; FRAME], at: Instant) -> Option<TapEvent> {
        let mut out = None;
        for &s in frame {
            let Some(e) = self.energy.feed(s) else {
                continue;
            };
            let t = self.blocks as f64 * BLOCK_MS;
            self.blocks += 1;
            if let Some(onset) = self.onsets.push(e, t) {
                out = out.or(self.rhythm.on_onset(onset));
            }
            out = out.or(self.rhythm.tick(t, self.onsets.pending()));
        }
        out.map(|g| TapEvent {
            count: g.count,
            side: None,
            at,
            confidence: g.confidence,
        })
    }

    pub fn set_sensitivity(&mut self, s: f32) {
        self.params.sensitivity = s;
        self.onsets.set_ratio(self.params.effective_onset_ratio());
    }

    /// Drops all state (partial group, floor, history), keeping the parameters.
    pub fn reset(&mut self) {
        *self = TapDetector::new(self.params);
    }
}
