//! OS signals: power and lock events, and the prompt-free quiet-moment probe (camera in use,
//! full-screen front window, recording app running, microphone used by another app). Nothing
//! here captures anything, reads window titles or opens a device.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PowerEvent {
    Sleep,
    Wake,
    Lock,
    Unlock,
    /// The system time zone changed (travel, manual change): reminders are reconciled.
    TimeZone,
}

/// Rectangle in global display points, origin at the top-left of the main display (the
/// CoreGraphics convention shared by window and display bounds).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Bounds of the frontmost app's front window.
pub type WindowBounds = Rect;

/// An active display and its top safe-area inset (the camera housing on notched MacBooks,
/// 0 elsewhere); a full-screen window starts below the inset.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Display {
    pub bounds: Rect,
    pub top_inset: f64,
}

/// Raw probe readings; `quiet_verdict` turns them into `QuietSignals`. A reading that fails
/// is left at its default (false, empty or `None`): by design a failed probe never makes the
/// moment quiet.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct QuietRaw {
    pub camera_running: bool,
    pub front_window: Option<WindowBounds>,
    pub displays: Vec<Display>,
    pub running_bundles: Vec<String>,
    /// `None`: no prompt-free way to tell on this system.
    pub mic_in_use_by_other: Option<bool>,
}

/// Mirror of `QuietSignals` (`packages/protocol/src/daily.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietSignals {
    pub camera_in_use: bool,
    pub fullscreen: bool,
    pub recording_app: Option<String>,
    pub mic_in_use_by_other: Option<bool>,
}

/// Screen recorders and streaming apps, bundle ids read from the vendors' bundles or cask
/// metadata (both Cap ids and both ScreenFlow majors in use).
pub const DEFAULT_QUIET_APPS: [&str; 7] = [
    "com.obsproject.obs-studio",
    "so.cap.desktop",
    "com.cap.desktop",
    "com.loom.desktop",
    "net.telestream.screenflow10",
    "net.telestream.screenflow9",
    "com.techsmith.camtasia",
];

/// Edge tolerance, in points, for a window to count as covering a display.
const FULLSCREEN_SLACK: f64 = 2.0;

fn covers(w: &Rect, display: &Display) -> bool {
    let d = &display.bounds;
    w.x <= d.x + FULLSCREEN_SLACK
        && w.y <= d.y + display.top_inset.max(0.0) + FULLSCREEN_SLACK
        && w.x + w.width >= d.x + d.width - FULLSCREEN_SLACK
        && w.y + w.height >= d.y + d.height - FULLSCREEN_SLACK
}

pub fn quiet_verdict(raw: &QuietRaw, quiet_apps: &[String]) -> QuietSignals {
    let quiet: Vec<String> = quiet_apps.iter().map(|a| a.to_lowercase()).collect();
    QuietSignals {
        camera_in_use: raw.camera_running,
        fullscreen: raw
            .front_window
            .is_some_and(|w| raw.displays.iter().any(|d| covers(&w, d))),
        recording_app: raw
            .running_bundles
            .iter()
            .find(|b| quiet.contains(&b.to_lowercase()))
            .cloned(),
        mic_in_use_by_other: raw.mic_in_use_by_other,
    }
}

/// Keeps a subscription alive; dropping it removes the observers.
pub struct SignalsGuard(Option<Box<dyn FnOnce() + Send>>);

impl SignalsGuard {
    pub fn new(on_drop: impl FnOnce() + Send + 'static) -> Self {
        Self(Some(Box::new(on_drop)))
    }
}

impl Drop for SignalsGuard {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

impl std::fmt::Debug for SignalsGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignalsGuard")
    }
}

pub type PowerCallback = Box<dyn Fn(PowerEvent) + Send + Sync>;
/// Receives the bundle id of each app brought to the front.
pub type AppCallback = Box<dyn Fn(String) + Send + Sync>;

pub trait SystemSignals: Send + Sync {
    /// Calls `on_event` for each power or lock event until the guard is dropped. Event-driven:
    /// on macOS the events arrive on the main thread, whose run loop must be running.
    fn subscribe(&self, on_event: PowerCallback) -> Result<SignalsGuard>;
    /// Calls `on_app` with the bundle id of each app brought to the front, until the guard is
    /// dropped (same thread rules as `subscribe`). Nothing is reported where unsupported.
    fn subscribe_apps(&self, _on_app: AppCallback) -> Result<SignalsGuard> {
        Ok(SignalsGuard::new(|| {}))
    }
    /// Reads the quiet-moment signals now. Never shows a permission prompt.
    fn quiet(&self) -> QuietRaw;
    /// Whether the login session's screen is locked, read now (`None`: unknown). Prompt-free.
    fn screen_locked(&self) -> Option<bool> {
        None
    }
}

type Subscribers = Arc<Mutex<Vec<(u64, Arc<dyn Fn(PowerEvent) + Send + Sync>)>>>;
type AppSubscribers = Arc<Mutex<Vec<(u64, Arc<dyn Fn(String) + Send + Sync>)>>>;

/// Test double: `emit` calls every live subscriber in order; `raw` is what `quiet` returns.
#[derive(Default)]
pub struct FakeSignals {
    pub events: Subscribers,
    pub apps: AppSubscribers,
    pub raw: Mutex<QuietRaw>,
    /// What `screen_locked` returns.
    pub locked: Mutex<Option<bool>>,
    next_id: AtomicU64,
}

impl FakeSignals {
    pub fn emit(&self, e: PowerEvent) {
        let subs: Vec<_> = self
            .events
            .lock()
            .unwrap()
            .iter()
            .map(|(_, f)| f.clone())
            .collect();
        for f in subs {
            f(e);
        }
    }

    pub fn emit_app(&self, bundle_id: &str) {
        let subs: Vec<_> = self
            .apps
            .lock()
            .unwrap()
            .iter()
            .map(|(_, f)| f.clone())
            .collect();
        for f in subs {
            f(bundle_id.to_string());
        }
    }

    pub fn subscribers(&self) -> usize {
        self.events.lock().unwrap().len()
    }
}

impl SystemSignals for FakeSignals {
    fn subscribe(&self, on_event: PowerCallback) -> Result<SignalsGuard> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.events.lock().unwrap().push((id, on_event.into()));
        let events = self.events.clone();
        Ok(SignalsGuard::new(move || {
            events.lock().unwrap().retain(|(i, _)| *i != id)
        }))
    }

    fn subscribe_apps(&self, on_app: AppCallback) -> Result<SignalsGuard> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.apps.lock().unwrap().push((id, on_app.into()));
        let apps = self.apps.clone();
        Ok(SignalsGuard::new(move || {
            apps.lock().unwrap().retain(|(i, _)| *i != id)
        }))
    }

    fn quiet(&self) -> QuietRaw {
        self.raw.lock().unwrap().clone()
    }

    fn screen_locked(&self) -> Option<bool> {
        *self.locked.lock().unwrap()
    }
}
