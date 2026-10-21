//! Foreground-app activity for screen time: which app was in front, from when to when. App
//! name and bundle id only (never window titles or contents); nothing here needs a permission.
//! `SpanBuilder` turns activations, power events and idle checks into closed spans.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::{PowerEvent, Result, SignalsGuard};

/// Idle this long (seconds) ends the current span at the last input.
pub const IDLE_CUTOFF_S: f64 = 300.0;
/// Shorter spans are dropped (app switcher flicks, launch screens).
pub const MIN_SPAN_MS: u64 = 5_000;
/// `name` cap, in UTF-16 units (the protocol's `max(120)`).
pub const NAME_MAX: usize = 120;

/// Password managers and the keychain: never tracked, whatever the settings say. Entries also
/// cover their helpers (`<entry>.…`).
// Same six ids as step 4's `ALWAYS_DENIED_BUNDLES`: deduplicated into one constant at its merge.
pub const DEFAULT_NEVER_TRACKED: [&str; 6] = [
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "com.bitwarden.desktop",
    "com.apple.keychainaccess",
    "com.apple.passwords",
    "com.lastpass.lastpass",
];

/// The app that just came to the front.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppActivated {
    pub bundle_id: String,
    pub name: String,
}

/// Mirror of `ActivitySpan` (`packages/protocol/src/daily.ts`); times in ms since the epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivitySpan {
    pub bundle_id: String,
    pub name: String,
    pub start: u64,
    pub end: u64,
}

/// Bundle id shape (`[A-Za-z0-9.-]`, 1 to 255 bytes); anything else is not tracked.
fn valid_bundle(id: &str) -> bool {
    (1..=255).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// One plain line of at most [`NAME_MAX`] UTF-16 units: control and format characters (line
/// breaks, bidi overrides, zero-width marks) dropped. App names are third-party strings.
pub fn clean_name(name: &str) -> String {
    let mut out = String::new();
    let mut units = 0;
    for c in name.chars().filter(|c| !c.is_control() && !is_format(*c)) {
        units += c.len_utf16();
        if units > NAME_MAX {
            break;
        }
        out.push(c);
    }
    out.trim().to_string()
}

/// Unicode format characters that change how text renders (bidi, zero-width, BOM).
fn is_format(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{feff}' | '\u{2028}' | '\u{2029}')
}

/// `id` is `entry` or one of its helpers (`entry.…`); `entry` is lower-case.
fn covered(id: &str, entry: &str) -> bool {
    id.strip_prefix(entry)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// Turns foreground events into closed spans. A span ends at an app switch, sleep, lock, or
/// once idle reaches [`IDLE_CUTOFF_S`] (it then ends at the last input); spans shorter than
/// [`MIN_SPAN_MS`] and excluded apps never come out.
#[derive(Default)]
pub struct SpanBuilder {
    /// The front app, kept while idle, asleep or locked so tracking resumes on return.
    front: Option<AppActivated>,
    open_since: Option<u64>,
    asleep: bool,
    locked: bool,
    /// Lower-case bundle ids (with their helpers).
    excluded: Vec<String>,
}

impl SpanBuilder {
    pub fn new(excluded: &[String]) -> Self {
        let mut b = Self::default();
        b.set_excluded(excluded);
        b
    }

    pub fn set_excluded(&mut self, ids: &[String]) {
        self.excluded = ids.iter().map(|s| s.to_lowercase()).collect();
    }

    fn close(&mut self, end: u64) -> Option<ActivitySpan> {
        let since = self.open_since.take()?;
        let app = self.front.as_ref()?;
        let id = app.bundle_id.to_lowercase();
        if end < since + MIN_SPAN_MS || self.excluded.iter().any(|e| covered(&id, e)) {
            return None;
        }
        Some(ActivitySpan {
            bundle_id: app.bundle_id.clone(),
            name: app.name.clone(),
            start: since,
            end,
        })
    }

    pub fn on_activate(&mut self, app: AppActivated, at: u64) -> Option<ActivitySpan> {
        let span = self.close(at);
        if !valid_bundle(&app.bundle_id) {
            self.front = None;
            return span;
        }
        let name = clean_name(&app.name);
        self.front = Some(AppActivated {
            name: if name.is_empty() {
                app.bundle_id.clone()
            } else {
                name
            },
            bundle_id: app.bundle_id,
        });
        if !self.asleep && !self.locked {
            self.open_since = Some(at);
        }
        span
    }

    pub fn on_power(&mut self, e: PowerEvent, at: u64) -> Option<ActivitySpan> {
        match e {
            PowerEvent::Sleep => self.asleep = true,
            PowerEvent::Lock => self.locked = true,
            PowerEvent::Wake => self.asleep = false,
            PowerEvent::Unlock => self.locked = false,
            PowerEvent::TimeZone => return None,
        }
        let span = self.close(at);
        if !self.asleep && !self.locked && self.front.is_some() {
            self.open_since = Some(at);
        }
        span
    }

    /// `idle_s`: seconds since the last input, read at `at`.
    pub fn on_idle_check(&mut self, idle_s: f64, at: u64) -> Option<ActivitySpan> {
        let last_input = at.saturating_sub((idle_s.max(0.0) * 1000.0) as u64);
        if idle_s >= IDLE_CUTOFF_S {
            let since = self.open_since?;
            return self.close(last_input.max(since));
        }
        // Back from idle: the span starts again at the latest input.
        // shortcut: the return time is known only to the 60 s check period, fine for screen time.
        if self.open_since.is_none() && !self.asleep && !self.locked && self.front.is_some() {
            self.open_since = Some(last_input);
        }
        None
    }

    /// Closes the open span at `at` and opens it again (periodic batches carry the time spent
    /// so far; the brain merges the pieces). Nothing while the open span is still too short.
    pub fn cut(&mut self, at: u64) -> Option<ActivitySpan> {
        let since = self.open_since?;
        if at < since + MIN_SPAN_MS {
            return None;
        }
        let span = self.close(at);
        self.open_since = Some(at);
        span
    }

    /// Forgets everything (tracking switched off).
    pub fn reset(&mut self) {
        let excluded = std::mem::take(&mut self.excluded);
        *self = Self {
            excluded,
            ..Self::default()
        };
    }
}

pub type ActivateCallback = Box<dyn Fn(AppActivated) + Send + Sync>;

pub trait ActivitySource: Send + Sync {
    /// Calls `on_activate` each time another app comes to the front, until the guard is
    /// dropped. Event-driven (on macOS on the main thread's run loop).
    fn subscribe(&self, on_activate: ActivateCallback) -> Result<SignalsGuard>;
    /// Seconds since the last keyboard, mouse or trackpad input. No permission needed.
    fn idle_seconds(&self) -> f64;
}

type Subscribers = Arc<Mutex<Vec<(u64, Arc<dyn Fn(AppActivated) + Send + Sync>)>>>;

/// Test double: `activate` calls every live subscriber; `idle` is what `idle_seconds` returns.
#[derive(Default)]
pub struct FakeActivity {
    subs: Subscribers,
    pub idle: Mutex<f64>,
    next_id: AtomicU64,
}

impl FakeActivity {
    pub fn activate(&self, app: AppActivated) {
        let subs: Vec<_> = self
            .subs
            .lock()
            .unwrap()
            .iter()
            .map(|(_, f)| f.clone())
            .collect();
        for f in subs {
            f(app.clone());
        }
    }

    pub fn subscribers(&self) -> usize {
        self.subs.lock().unwrap().len()
    }
}

impl ActivitySource for FakeActivity {
    fn subscribe(&self, on_activate: ActivateCallback) -> Result<SignalsGuard> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.subs.lock().unwrap().push((id, on_activate.into()));
        let subs = self.subs.clone();
        Ok(SignalsGuard::new(move || {
            subs.lock().unwrap().retain(|(i, _)| *i != id)
        }))
    }

    fn idle_seconds(&self) -> f64 {
        *self.idle.lock().unwrap()
    }
}

/// No activation ever; never idle.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnsupportedActivity;

impl ActivitySource for UnsupportedActivity {
    fn subscribe(&self, _on_activate: ActivateCallback) -> Result<SignalsGuard> {
        Ok(SignalsGuard::new(|| {}))
    }

    fn idle_seconds(&self) -> f64 {
        0.0
    }
}
