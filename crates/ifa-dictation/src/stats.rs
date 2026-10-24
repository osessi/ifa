//! The numbers of the dictation page: words, speed, time saved, streak. Only numbers per day are
//! stored, in a small JSON file on this computer; never the dictated text.
//!
//! Ported from Coucou `windows/src-tauri/src/flow/text.rs` and `flow/store.rs` (MIT): see
//! `docs/third-party-origins.md`.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Typing speed used to tell how much time dictating saved (Coucou's constant).
pub const TYPING_WORDS_PER_MINUTE: f64 = 45.0;

/// Words as people count them: « c'est » is one word, a lone « ? » none.
pub fn word_count(s: &str) -> usize {
    s.split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .count()
}

pub fn words_per_minute(words: u64, seconds: f64) -> u64 {
    if words == 0 || seconds.is_nan() || seconds < 1.0 {
        return 0;
    }
    (words as f64 / (seconds / 60.0)).round() as u64
}

/// What typing the words would have taken, less the time spent speaking them.
pub fn minutes_saved(words: u64, seconds: f64) -> f64 {
    // f64::max ignores NaN, so a bad duration gives 0, never NaN.
    (words as f64 / TYPING_WORDS_PER_MINUTE - seconds / 60.0).max(0.0)
}

/// Days in a row with at least one dictation, ending today (or yesterday if today has none yet).
/// Days are "YYYY-MM-DD"; a malformed `today` gives 0.
pub fn streak(days: &HashSet<String>, today: &str) -> u32 {
    let Some(mut day) = Day::parse(today) else {
        return 0;
    };
    if !days.contains(&day.key()) {
        day = day.minus(1);
    }
    let mut count = 0;
    while days.contains(&day.key()) {
        count += 1;
        day = day.minus(1);
    }
    count
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DayStats {
    pub words: u64,
    pub seconds: f64,
    pub dictations: u64,
    /// Words per app dictated into (bundle id or exe name), at most [`APPS_PER_DAY_MAX`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub apps: BTreeMap<String, u64>,
}

/// Apps kept per day; words into more apps still count in the day's total.
pub const APPS_PER_DAY_MAX: usize = 50;
const APP_ID_MAX: usize = 128;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Totals {
    pub words: u64,
    pub seconds: f64,
    pub dictations: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    /// "2026-10-14" → that day's numbers.
    pub days: BTreeMap<String, DayStats>,
}

impl Stats {
    /// Counts one dictation; an empty one or a malformed day is ignored, a bad duration counts 0 s.
    pub fn record(&mut self, words: u64, seconds: f64, day: &str) {
        if words == 0 || Day::parse(day).is_none() {
            return;
        }
        let d = self.days.entry(day.to_string()).or_default();
        d.words += words;
        d.seconds += if seconds.is_finite() && seconds > 0.0 {
            seconds
        } else {
            0.0
        };
        d.dictations += 1;
    }

    /// Counts `words` dictated into `app` on `day` (after [`Stats::record`] of the same dictation).
    pub fn record_app(&mut self, words: u64, day: &str, app: &str) {
        let app = app.trim();
        if words == 0
            || app.is_empty()
            || app.chars().count() > APP_ID_MAX
            || Day::parse(day).is_none()
        {
            return;
        }
        let apps = &mut self.days.entry(day.to_string()).or_default().apps;
        if apps.len() < APPS_PER_DAY_MAX || apps.contains_key(app) {
            *apps.entry(app.to_string()).or_default() += words;
        }
    }

    /// The `n` apps with the most words over every day, most first (ties by name).
    pub fn top_apps(&self, n: usize) -> Vec<(String, u64)> {
        let mut all: BTreeMap<&str, u64> = BTreeMap::new();
        for d in self.days.values() {
            for (app, w) in &d.apps {
                *all.entry(app).or_default() += w;
            }
        }
        let mut list: Vec<(String, u64)> =
            all.into_iter().map(|(a, w)| (a.to_string(), w)).collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        list.truncate(n);
        list
    }

    /// Sums over every day, or from `from` ("YYYY-MM-DD", included) on.
    pub fn totals(&self, from: Option<&str>) -> Totals {
        let mut t = Totals::default();
        for (_, d) in self
            .days
            .iter()
            .filter(|(k, _)| from.is_none_or(|f| k.as_str() >= f))
        {
            t.words += d.words;
            t.seconds += d.seconds;
            t.dictations += d.dictations;
        }
        t
    }

    pub fn streak(&self, today: &str) -> u32 {
        let days: HashSet<String> = self
            .days
            .iter()
            .filter(|(_, d)| d.words > 0)
            .map(|(k, _)| k.clone())
            .collect();
        streak(&days, today)
    }

    /// No file yet is empty stats; a corrupt file is an error, so the caller never overwrites it blindly.
    pub fn load(path: &Path) -> io::Result<Stats> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Stats::default()),
            Err(e) => Err(e),
        }
    }

    /// Written to a temporary file then renamed, so a crash never leaves half a file.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(self)?)?;
        std::fs::rename(&tmp, path)
    }
}

/// A calendar day without a time zone (proleptic Gregorian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Day {
    year: i32,
    month: u32,
    day: u32,
}

impl Day {
    fn key(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// "YYYY-MM-DD" and a real date (no 2026-02-30).
    fn parse(key: &str) -> Option<Day> {
        let mut parts = key.split('-');
        let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() || y.len() != 4 || m.len() != 2 || d.len() != 2 {
            return None;
        }
        let day = Day {
            year: y.parse().ok()?,
            month: m.parse().ok()?,
            day: d.parse().ok()?,
        };
        (day.month >= 1 && day.day >= 1 && Day::from_ordinal(day.ordinal()) == day).then_some(day)
    }

    /// Days since 1970-01-01.
    fn ordinal(self) -> i64 {
        let (y, m, d) = (self.year as i64, self.month as i64, self.day as i64);
        let y = if m <= 2 { y - 1 } else { y };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let mp = (m + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146097 + doe - 719468
    }

    fn from_ordinal(z: i64) -> Day {
        let z = z + 719468;
        let era = if z >= 0 { z } else { z - 146096 } / 146097;
        let doe = z - era * 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        Day {
            year: (if m <= 2 { y + 1 } else { y }) as i32,
            month: m as u32,
            day: d as u32,
        }
    }

    fn minus(self, days: i64) -> Day {
        Day::from_ordinal(self.ordinal() - days)
    }
}
