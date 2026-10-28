//! Second stage, run only on onsets the first stage judged knocks (never per frame): drops what
//! knocks like but is not the owner knocking — a slam's long ring, an object set down that bounces (each impact weaker and sooner than the one before) —
//! and patterns whose softest knock barely rose over the noise.
//!
//! shortcut: hand-set features, not a learned classifier (YAMNet, Apache-2.0, would need a
//! model download and a runtime); upgrade if owner sessions still show false patterns.

/// What the first stage measured of one knock-like onset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OnsetFeatures {
    /// Peak block energy, dB (full scale 0): compared between the knocks of a group.
    pub peak_db: f32,
    /// From the peak to −20 dB (or to the floor), ms.
    pub decay_ms: f32,
}

/// Longest decay of a knock; a slam or a dropped object rings longer.
pub const MAX_DECAY_MS: f32 = 400.0;
/// A 3–4 impact group whose every impact is this much weaker than the previous one …
const BOUNCE_DROP_DB: f32 = 3.0;
/// … and whose every gap is this much shorter than the previous one is a bounce.
const BOUNCE_GAP_RATIO: f32 = 0.85;
/// Two impacts: the second this much weaker, this soon after, is a bounce or a latch.
const BOUNCE2_DROP_DB: f32 = 9.0;
const BOUNCE2_GAP_MS: f64 = 250.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KnockFilter {
    /// Patterns whose confidence (softest knock's margin) is below this are dropped.
    pub min_confidence: f32,
}

impl KnockFilter {
    /// The confidence needed at `sensitivity` (0..1): 0.65 at 0, 0.45 at the default 0.5, 0.25
    /// at 1. Owner log: typing and desk noise fired patterns at 0.25-0.37, real knocks at 0.6-0.8.
    pub fn new(sensitivity: f32) -> Self {
        KnockFilter {
            min_confidence: 0.65 - 0.4 * sensitivity.clamp(0.0, 1.0),
        }
    }

    /// One knock-like onset: `false` turns it into a non-knock (which also spoils its group).
    pub fn accept(&self, f: &OnsetFeatures) -> bool {
        f.decay_ms <= MAX_DECAY_MS
    }

    /// A closed group of knocks at times `t` (ms) with levels `db`, and its confidence.
    pub fn accept_group(&self, t: &[f64], db: &[f32], confidence: f32) -> bool {
        confidence >= self.min_confidence && !is_bounce(t, db)
    }
}

/// Impacts getting weaker and closer together: something dropped or set down, not knocks.
fn is_bounce(t: &[f64], db: &[f32]) -> bool {
    match db.len() {
        0 | 1 => false,
        2 => db[0] - db[1] >= BOUNCE2_DROP_DB && t[1] - t[0] < BOUNCE2_GAP_MS,
        _ => {
            let weaker = db.windows(2).all(|w| w[0] - w[1] >= BOUNCE_DROP_DB);
            // No allocation: this runs on the voice engine thread.
            let sooner = (2..t.len())
                .all(|i| t[i] - t[i - 1] < (t[i - 1] - t[i - 2]) * BOUNCE_GAP_RATIO as f64);
            weaker && sooner
        }
    }
}
