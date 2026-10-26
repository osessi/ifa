use crate::onset::{BlockEnergy, Onset, Onsets, BLOCK, BLOCK_MS};
use crate::rhythm::{Group, Rhythm};
use crate::{RawRing, Side, SideEstimator, TapEvent, TapKind, TapParams, FRAME, SAMPLE_RATE};
use std::time::{Duration, Instant};

/// Raw window read around a knock: from 4 ms before the onset to 20 ms after.
const SIDE_WINDOW_MS: u32 = 24;
const SIDE_CENTER: Duration = Duration::from_millis(8);
const SIDE_AFTER: Duration = Duration::from_millis(20);
const FRAME_DURATION: Duration =
    Duration::from_nanos(FRAME as u64 * 1_000_000_000 / SAMPLE_RATE as u64);

/// Per-knock sides of the group being formed.
#[derive(Clone, Copy, Default)]
struct Tally {
    left: u8,
    right: u8,
    unknown: bool,
}

impl Tally {
    fn add(&mut self, side: Option<Side>) {
        match side {
            Some(Side::Left) => self.left = self.left.saturating_add(1),
            Some(Side::Right) => self.right = self.right.saturating_add(1),
            None => self.unknown = true,
        }
    }

    /// Majority side; `None` on a tie or when any knock had no side.
    fn side(&self) -> Option<Side> {
        use std::cmp::Ordering::*;
        match (self.unknown, self.left.cmp(&self.right)) {
            (false, Greater) => Some(Side::Left),
            (false, Less) => Some(Side::Right),
            _ => None,
        }
    }
}

struct SideState {
    est: SideEstimator,
    ring: RawRing,
    tally: Tally,
    /// Onset instant of the last knock, until its whole raw window has been captured.
    pending: Option<Instant>,
}

impl SideState {
    fn resolve(&mut self) {
        if let Some(k) = self.pending.take() {
            let side = self
                .ring
                .window(k + SIDE_CENTER, SIDE_WINDOW_MS)
                .and_then(|([a, b], _)| self.est.estimate(&a, &b));
            self.tally.add(side);
        }
    }
}

/// What the detector heard since the last [`TapDetector::take_stats`] (diagnostics; no audio).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TapStats {
    pub frames: u64,
    /// Onsets judged knocks, and their best margin over the onset threshold (0..1).
    pub knocks: u32,
    pub best_margin: f32,
    /// Onsets judged something else (a click, a voice, a slam, or refused by the knock filter).
    pub others: u32,
    /// Patterns heard and closed.
    pub patterns: u32,
    /// Groups dropped: `[busy background, mixed or badly spaced, wrong count, filtered]`.
    pub dropped: [u32; 4],
}

/// Streaming knock-pattern detector over 16 kHz mono frames. No allocation per frame (with a
/// side: one small allocation per knock, to read its raw window).
pub struct TapDetector {
    params: TapParams,
    energy: BlockEnergy,
    onsets: Onsets,
    rhythm: Rhythm,
    blocks: u64,
    side: Option<SideState>,
    stats: TapStats,
}

impl TapDetector {
    pub fn new(params: TapParams) -> Self {
        TapDetector {
            energy: BlockEnergy::new(params.highpass_hz),
            onsets: Onsets::new(&params),
            rhythm: Rhythm::new(&params),
            blocks: 0,
            params,
            side: None,
            stats: TapStats::default(),
        }
    }

    /// Measures the side of each knock from `ring` (≥ 2 raw channels, filled by the microphone
    /// callback on the same clock as the frames' timestamps).
    pub fn with_side(mut self, est: SideEstimator, ring: RawRing) -> Self {
        self.side = Some(SideState {
            est,
            ring,
            tally: Tally::default(),
            pending: None,
        });
        self
    }

    /// Feeds one frame whose first sample was captured at `at`; returns a pattern when one
    /// closes in this frame.
    pub fn push_frame(&mut self, frame: &[f32; FRAME], at: Instant) -> Option<TapEvent> {
        let frame_block = self.blocks;
        self.stats.frames += 1;
        let mut out = None;
        for &s in frame {
            let Some(e) = self.energy.feed(s) else {
                continue;
            };
            let t = self.blocks as f64 * BLOCK_MS;
            self.blocks += 1;
            if let Some(onset) = self.onsets.push(e, t) {
                let onset = self.rhythm.judge(onset);
                match onset {
                    Onset::Knock { margin, .. } => {
                        self.stats.knocks += 1;
                        self.stats.best_margin = self.stats.best_margin.max(margin);
                    }
                    Onset::Other { .. } => self.stats.others += 1,
                }
                let closed = self.rhythm.on_onset(onset);
                self.close(closed, &mut out);
                if let Onset::Knock { t, .. } = onset {
                    self.on_knock(t, frame_block, at);
                }
            }
            let closed = self.rhythm.tick(t, self.onsets.pending());
            self.close(closed, &mut out);
        }
        if let Some(s) = &mut self.side {
            // The ring is written by the callback before the frame is assembled, so it holds
            // everything up to this frame's end.
            if s.pending
                .is_some_and(|k| k + SIDE_AFTER <= at + FRAME_DURATION)
            {
                s.resolve();
            }
        }
        if out.is_some() {
            self.stats.patterns += 1;
        }
        out.map(|(g, side)| TapEvent {
            count: g.count,
            side,
            at,
            confidence: g.confidence,
            kind: TapKind::Knock,
        })
    }

    fn close(&mut self, closed: Option<Group>, out: &mut Option<(Group, Option<Side>)>) {
        if let Some(g) = closed {
            let side = self
                .side
                .as_ref()
                .and_then(|s| s.pending.is_none().then(|| s.tally.side()).flatten());
            out.get_or_insert((g, side));
        }
    }

    /// A knock with onset at `t` ms; the frame being fed started at block `frame_block`, at `at`.
    fn on_knock(&mut self, t: f64, frame_block: u64, at: Instant) {
        let first = self.rhythm.count() == 1;
        let Some(s) = &mut self.side else {
            return;
        };
        s.resolve(); // a previous knock still waiting: read what the ring has
        if first {
            s.tally = Tally::default();
        }
        let blocks = (t / BLOCK_MS).round() as i64 - frame_block as i64;
        let d = Duration::from_nanos(
            blocks.unsigned_abs() * BLOCK as u64 * 1_000_000_000 / SAMPLE_RATE as u64,
        );
        s.pending = Some(if blocks >= 0 {
            at + d
        } else {
            at.checked_sub(d).unwrap_or(at)
        });
    }

    /// What was heard since the last call (then counted again from zero).
    pub fn take_stats(&mut self) -> TapStats {
        let mut stats = std::mem::take(&mut self.stats);
        stats.dropped = self.rhythm.take_dropped();
        stats
    }

    /// Energy ratio over the adaptive floor an onset needs (at the current sensitivity).
    pub fn onset_ratio(&self) -> f32 {
        self.params.effective_onset_ratio()
    }

    pub fn set_sensitivity(&mut self, s: f32) {
        self.params.sensitivity = s;
        self.onsets.set_ratio(self.params.effective_onset_ratio());
        self.rhythm.set_sensitivity(s);
    }

    /// Drops all state (partial group, floor, history), keeping the parameters and the side
    /// setup.
    pub fn reset(&mut self) {
        let side = self.side.take().map(|s| SideState {
            tally: Tally::default(),
            pending: None,
            ..s
        });
        *self = TapDetector::new(self.params);
        self.side = side;
    }
}
