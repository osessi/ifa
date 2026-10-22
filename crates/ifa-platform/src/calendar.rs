//! Calendar read behind a trait. Reading never asks for the permission: only the settings
//! button does, through `macos::request`.

use std::sync::atomic::{AtomicU32, Ordering};

use serde::Serialize;

use crate::{PlatformError, Result};

/// Widest range one `events` call may cover (mirrors `CALENDAR_MAX_RANGE_MS` of the protocol).
pub const CALENDAR_MAX_RANGE_MS: i64 = 8 * 86_400_000;
/// Events per call at most (protocol cap).
pub const CALENDAR_MAX_EVENTS: usize = 200;
const TEXT_MAX: usize = 200;
const CALENDAR_NAME_MAX: usize = 80;
const ID_MAX: usize = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarAuth {
    Granted,
    Denied,
    NotDetermined,
    Restricted,
    Unsupported,
}

/// Mirror of `CalendarEvent` (`packages/protocol/src/daily.ts`). Times in epoch ms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalEvent {
    pub id: String,
    pub title: String,
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    pub location: Option<String>,
    pub calendar: String,
}

pub trait CalendarReader: Send + Sync {
    /// Reads the authorization status only; never prompts.
    fn status(&self) -> CalendarAuth;
    /// `InvalidInput("permission")` unless `status()` is `Granted`; never calls an API that could
    /// prompt.
    fn events(&self, from_ms: i64, to_ms: i64, limit: usize) -> Result<Vec<CalEvent>>;
}

pub(crate) fn permission() -> PlatformError {
    PlatformError::InvalidInput("permission".into())
}

/// Largest time the protocol's JSON numbers carry exactly (`Number.MAX_SAFE_INTEGER`).
const MS_MAX: i64 = (1 << 53) - 1;

/// Invisible format characters (bidi overrides and isolates, zero-width marks, BOM, tag characters) and line
/// separators, as the brain's `cleanText` (`\p{Cf}` + U+2028/U+2029); the zero-width joiner stays (emoji).
pub(crate) fn invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}' | '\u{070F}' | '\u{0890}'..='\u{0891}'
        | '\u{08E2}' | '\u{180E}' | '\u{200B}'..='\u{200C}' | '\u{200E}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{110BD}' | '\u{110CD}' | '\u{13430}'..='\u{1343F}' | '\u{1BCA0}'..='\u{1BCA3}'
        | '\u{1D173}'..='\u{1D17A}' | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

/// Control and invisible characters become spaces (invitations are attacker-written), then cut to `max` chars.
fn clean(s: &str, max: usize) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() || invisible(c) {
                ' '
            } else {
                c
            }
        })
        .take(max)
        .collect()
}

/// What the core serves: range checked again (ordered, at most 8 days), at most `limit`
/// (≤ 200) events, sorted by start, texts cut to the protocol limits.
pub fn read_events(
    reader: &dyn CalendarReader,
    from_ms: i64,
    to_ms: i64,
    limit: usize,
) -> Result<Vec<CalEvent>> {
    if from_ms < 0 || to_ms < from_ms || to_ms - from_ms > CALENDAR_MAX_RANGE_MS {
        return Err(PlatformError::InvalidInput("range".into()));
    }
    if limit == 0 || limit > CALENDAR_MAX_EVENTS {
        return Err(PlatformError::InvalidInput("limit".into()));
    }
    let mut events = reader.events(from_ms, to_ms, limit)?;
    events.retain(|e| e.end >= e.start && !e.id.is_empty());
    events.sort_by_key(|e| e.start);
    events.truncate(limit);
    Ok(events
        .into_iter()
        .map(|e| CalEvent {
            id: e.id.chars().take(ID_MAX).collect(),
            title: clean(&e.title, TEXT_MAX),
            location: e.location.map(|l| clean(&l, TEXT_MAX)),
            calendar: clean(&e.calendar, CALENDAR_NAME_MAX),
            // EventKit returns every overlapping event: one that began before 1970 is kept, from 0, rather than
            // making the whole result invalid (the protocol's times are non-negative).
            start: e.start.clamp(0, MS_MAX),
            end: e.end.clamp(e.start.clamp(0, MS_MAX), MS_MAX),
            ..e
        })
        .collect())
}

/// Test calendar: answers `events` only when `status` is `Granted`; counts the reads that
/// reached the "API".
#[derive(Debug)]
pub struct FakeCalendar {
    pub status: CalendarAuth,
    pub events: Vec<CalEvent>,
    api_calls: AtomicU32,
}

impl FakeCalendar {
    pub fn new(status: CalendarAuth, events: Vec<CalEvent>) -> Self {
        Self {
            status,
            events,
            api_calls: AtomicU32::new(0),
        }
    }

    pub fn api_calls(&self) -> u32 {
        self.api_calls.load(Ordering::SeqCst)
    }
}

impl CalendarReader for FakeCalendar {
    fn status(&self) -> CalendarAuth {
        self.status
    }
    fn events(&self, from_ms: i64, to_ms: i64, _limit: usize) -> Result<Vec<CalEvent>> {
        if self.status != CalendarAuth::Granted {
            return Err(permission());
        }
        self.api_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .events
            .iter()
            .filter(|e| e.end >= from_ms && e.start <= to_ms)
            .cloned()
            .collect())
    }
}

/// Platforms without a calendar.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnsupportedCalendar;

impl CalendarReader for UnsupportedCalendar {
    fn status(&self) -> CalendarAuth {
        CalendarAuth::Unsupported
    }
    fn events(&self, _from_ms: i64, _to_ms: i64, _limit: usize) -> Result<Vec<CalEvent>> {
        Err(permission())
    }
}
