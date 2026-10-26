//! Groups knocks into patterns of 2–4 and drops groups heard over a busy background.

use crate::filter::KnockFilter;
use crate::onset::Onset;
use crate::TapParams;

/// Onset times kept for the busy-background rule. With the default 90 ms refractory time a 3 s
/// window holds at most 34 onsets; when full, the oldest is overwritten, which can only
/// undercount a background that is already far over the limit.
const RECENT: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Group {
    pub count: u8,
    /// Smallest knock margin, 0..1.
    pub confidence: f32,
}

pub struct Rhythm {
    filter: KnockFilter,
    /// Onset times (ms) and peak levels (dB) of the group's first four knocks.
    times: [f64; 4],
    levels: [f32; 4],
    min_gap_ms: f64,
    max_gap_ms: f64,
    end_ms: f64,
    busy_window_ms: f64,
    busy_max: f64,
    /// Ring of recent onset times (knock or not), ms.
    recent: [f64; RECENT],
    recent_len: usize,
    recent_head: usize,
    count: u32,
    last: f64,
    confidence: f32,
    /// Time of the last non-knock onset, ms.
    last_other: f64,
    /// A gap under `min_gap_ms`, or a non-knock onset inside the group or within `max_gap_ms`
    /// before it (the ringing tail of a slam re-triggers like knocks).
    bad: bool,
    busy_before: bool,
    /// Groups dropped since the last [`take_dropped`](Self::take_dropped): busy background,
    /// mixed with other sounds or badly spaced, too many or too few knocks, refused by the
    /// knock filter (too faint, or a bounce).
    dropped: [u32; 4],
}

impl Rhythm {
    pub fn new(p: &TapParams) -> Self {
        Rhythm {
            filter: KnockFilter::new(p.sensitivity),
            times: [0.0; 4],
            levels: [0.0; 4],
            min_gap_ms: p.min_gap_ms as f64,
            max_gap_ms: p.max_gap_ms as f64,
            end_ms: p.end_ms as f64,
            busy_window_ms: p.busy_window_ms as f64,
            busy_max: p.busy_max_per_s as f64 * p.busy_window_ms as f64 / 1000.0,
            recent: [0.0; RECENT],
            recent_len: 0,
            recent_head: 0,
            count: 0,
            last: 0.0,
            last_other: f64::NEG_INFINITY,
            confidence: 1.0,
            bad: false,
            busy_before: false,
            dropped: [0; 4],
        }
    }

    fn close(&mut self) -> Option<Group> {
        let n = (self.count as usize).min(4);
        let shaped = !self.bad && !self.busy_before && (2..=4).contains(&self.count);
        let ok = shaped
            && self
                .filter
                .accept_group(&self.times[..n], &self.levels[..n], self.confidence);
        if !ok && self.count > 0 {
            let reason = match () {
                _ if self.busy_before => 0,
                _ if self.bad => 1,
                _ if !shaped => 2,
                _ => 3,
            };
            self.dropped[reason] += 1;
        }
        let out = ok.then_some(Group {
            count: self.count as u8,
            confidence: self.confidence,
        });
        self.count = 0;
        self.bad = false;
        self.confidence = 1.0;
        out
    }

    /// Onsets (knock or not) in the busy window before `t`.
    fn recent_before(&self, t: f64) -> usize {
        (0..self.recent_len)
            .filter(|i| {
                self.recent[(self.recent_head + RECENT - 1 - i) % RECENT] >= t - self.busy_window_ms
            })
            .count()
    }

    fn remember(&mut self, t: f64) {
        self.recent[self.recent_head] = t;
        self.recent_head = (self.recent_head + 1) % RECENT;
        self.recent_len = (self.recent_len + 1).min(RECENT);
    }

    /// The second stage: a knock it refuses counts as something else (call before `on_onset`).
    pub fn judge(&self, onset: Onset) -> Onset {
        match onset {
            Onset::Knock { t, feat, .. } if !self.filter.accept(&feat) => Onset::Other { t },
            o => o,
        }
    }

    pub fn set_sensitivity(&mut self, s: f32) {
        self.filter = KnockFilter::new(s);
    }

    /// Groups dropped since the last call:
    /// `[busy, mixed or badly spaced, wrong count, refused by the knock filter]`.
    pub fn take_dropped(&mut self) -> [u32; 4] {
        std::mem::take(&mut self.dropped)
    }

    /// Knocks in the group being formed.
    pub fn count(&self) -> u32 {
        self.count
    }

    /// A judged onset. Returns the previous group if this onset comes too late to extend it.
    pub fn on_onset(&mut self, onset: Onset) -> Option<Group> {
        let t = match onset {
            Onset::Knock { t, .. } | Onset::Other { t } => t,
        };
        let mut out = None;
        if self.count > 0 && t - self.last > self.max_gap_ms {
            out = self.close();
        }
        match onset {
            Onset::Knock { margin, feat, .. } => {
                if self.count == 0 {
                    self.busy_before = self.recent_before(t) as f64 > self.busy_max;
                    self.bad = t - self.last_other <= self.max_gap_ms;
                } else if t - self.last < self.min_gap_ms {
                    self.bad = true;
                }
                if let Some(i) = (self.count < 4).then_some(self.count as usize) {
                    self.times[i] = t;
                    self.levels[i] = feat.peak_db;
                }
                self.count += 1;
                self.last = t;
                self.confidence = self.confidence.min(margin);
            }
            Onset::Other { .. } => {
                self.bad |= self.count > 0;
                self.last_other = t;
            }
        }
        self.remember(t);
        out
    }

    /// Called every block; closes the group after `end_ms` with no new onset and none pending.
    pub fn tick(&mut self, now: f64, pending: bool) -> Option<Group> {
        if self.count > 0 && !pending && now - self.last >= self.end_ms {
            self.close()
        } else {
            None
        }
    }
}
