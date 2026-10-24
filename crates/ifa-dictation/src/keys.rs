//! The dictation key: which key, its state machine (pure, no OS), and the OS listeners.
//!
//! State machine ported from Coucou `windows/src-tauri/src/flow/logic.rs` and
//! `NotchBuddy/Sources/App/FlowKeyLogic.swift` (MIT, (c) 2026 Louis Raillé), changed for Ifa:
//! listening starts only once the key has been held alone for `min_hold`, so a shortcut typed
//! with the key (⌘C with right ⌘) never opens the microphone.
//!
//! - Hold the key alone: dictation starts after `min_hold`; release: stop and paste.
//! - Two quick taps: hands-free, until the next press is released.
//! - Esc cancels what has started. Another key (or a click) while the key is held cancels too;
//!   before the start it simply means "this was a shortcut" and nothing happens.

use std::fmt;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// The key held to dictate. Each one is a modifier on its own, so holding it alone does
/// nothing in any app. Stored in the settings as snake_case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DictKey {
    RightOption,
    RightCommand,
    RightCtrl,
    Fn,
}

impl DictKey {
    /// Right ⌘ on macOS, right Ctrl elsewhere (right Alt is AltGr on French Windows keyboards).
    pub fn default_for_os() -> DictKey {
        if cfg!(target_os = "macos") {
            DictKey::RightCommand
        } else {
            DictKey::RightCtrl
        }
    }
}

/// What the listener reports, with the time it saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEv {
    /// The dictation key went down (repeats allowed).
    Down,
    /// The dictation key went up.
    Up,
    /// Any other key, or a mouse click, from the user (never Ifa's own synthetic events).
    OtherKey,
    Esc,
}

/// What the dictation service does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Start listening; `hands_free` keeps listening after the key is released.
    Start { hands_free: bool },
    /// Stop listening and paste what was said.
    Stop,
    /// Stop listening and paste nothing.
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyTiming {
    /// The key must be held alone this long before dictation starts.
    pub min_hold: Duration,
    /// The second tap of a double tap comes within this after the first release.
    pub double_tap: Duration,
}

impl Default for KeyTiming {
    fn default() -> Self {
        Self {
            min_hold: Duration::from_millis(150),
            double_tap: Duration::from_millis(350),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    /// Down, alone, not started yet.
    Pressed {
        since: Instant,
    },
    /// Started by a hold; the release stops.
    Holding,
    /// A quick tap; a second press before `until` goes hands-free.
    TapWait {
        until: Instant,
    },
    /// Started hands-free.
    HandsFree,
    /// Hands-free, the ending press is down; its release stops.
    HandsFreeEnding,
}

/// The dictation key state machine. Call [`KeyMachine::on`] for each listener event and
/// [`KeyMachine::tick`] when [`KeyMachine::deadline`] passes.
#[derive(Debug, Clone)]
pub struct KeyMachine {
    timing: KeyTiming,
    phase: Phase,
    /// The key is physically down (to drop key repeats and a key still held after a chord).
    key_down: bool,
}

impl KeyMachine {
    pub fn new(timing: KeyTiming) -> Self {
        Self {
            timing,
            phase: Phase::Idle,
            key_down: false,
        }
    }

    /// Dictation has started (or may start: the key is pressed alone).
    pub fn is_active(&self) -> bool {
        self.phase != Phase::Idle
    }

    /// When [`KeyMachine::tick`] must next be called, if ever.
    pub fn deadline(&self) -> Option<Instant> {
        match self.phase {
            Phase::Pressed { since } => Some(since + self.timing.min_hold),
            Phase::TapWait { until } => Some(until),
            _ => None,
        }
    }

    pub fn on(&mut self, ev: KeyEv, at: Instant) -> Option<Action> {
        match ev {
            KeyEv::Down => {
                if self.key_down {
                    return None; // key repeat, or still held after a chord
                }
                self.key_down = true;
                self.key_pressed(at)
            }
            KeyEv::Up => {
                if !self.key_down {
                    return None;
                }
                self.key_down = false;
                self.key_released(at)
            }
            KeyEv::OtherKey => match self.phase {
                Phase::Pressed { .. } | Phase::TapWait { .. } => {
                    self.phase = Phase::Idle;
                    None
                }
                Phase::Holding => {
                    self.phase = Phase::Idle;
                    Some(Action::Cancel)
                }
                // The press was for a shortcut (⌘C), not the end: keep listening.
                Phase::HandsFreeEnding => {
                    self.phase = Phase::HandsFree;
                    None
                }
                // Typing while hands-free is fine.
                Phase::Idle | Phase::HandsFree => None,
            },
            KeyEv::Esc => match self.phase {
                Phase::Holding | Phase::HandsFree | Phase::HandsFreeEnding => {
                    self.phase = Phase::Idle;
                    Some(Action::Cancel)
                }
                Phase::Pressed { .. } | Phase::TapWait { .. } => {
                    self.phase = Phase::Idle;
                    None
                }
                Phase::Idle => None,
            },
        }
    }

    pub fn tick(&mut self, at: Instant) -> Option<Action> {
        match self.phase {
            Phase::Pressed { since } if at >= since + self.timing.min_hold => {
                self.phase = Phase::Holding;
                Some(Action::Start { hands_free: false })
            }
            Phase::TapWait { until } if at > until => {
                self.phase = Phase::Idle;
                None
            }
            _ => None,
        }
    }

    /// Back to idle without an action (the listen ended on its own).
    pub fn reset(&mut self) {
        self.phase = Phase::Idle;
    }

    fn key_pressed(&mut self, at: Instant) -> Option<Action> {
        match self.phase {
            Phase::Idle => {
                self.phase = Phase::Pressed { since: at };
                None
            }
            Phase::TapWait { until } if at <= until => {
                self.phase = Phase::HandsFree;
                Some(Action::Start { hands_free: true })
            }
            Phase::TapWait { .. } => {
                // The wait ran out unnoticed: a new hold.
                self.phase = Phase::Pressed { since: at };
                None
            }
            Phase::HandsFree => {
                self.phase = Phase::HandsFreeEnding;
                None
            }
            Phase::Pressed { .. } | Phase::Holding | Phase::HandsFreeEnding => None,
        }
    }

    fn key_released(&mut self, at: Instant) -> Option<Action> {
        match self.phase {
            Phase::Pressed { since } => {
                // A release after `min_hold` with no tick: nothing was started, so nothing to do.
                self.phase = if at < since + self.timing.min_hold {
                    Phase::TapWait {
                        until: at + self.timing.double_tap,
                    }
                } else {
                    Phase::Idle
                };
                None
            }
            Phase::Holding | Phase::HandsFreeEnding => {
                self.phase = Phase::Idle;
                Some(Action::Stop)
            }
            Phase::Idle | Phase::TapWait { .. } | Phase::HandsFree => None,
        }
    }
}

/// Why the key cannot be listened to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListenError {
    /// macOS: Accessibility is not granted (checked without a prompt).
    NeedsAccessibility,
    /// This key does not exist on this system, or there is no listener here.
    Unsupported,
    Os(String),
}

impl fmt::Display for ListenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ListenError::NeedsAccessibility => f.write_str("accessibility not granted"),
            ListenError::Unsupported => f.write_str("dictation key unsupported here"),
            ListenError::Os(e) => write!(f, "key listener failed: {e}"),
        }
    }
}

impl std::error::Error for ListenError {}

/// A running key listener; dropping it stops listening.
pub struct KeyListener {
    #[cfg(target_os = "macos")]
    _inner: crate::macos::listen::Listener,
    #[cfg(windows)]
    _inner: crate::windows::listen::Listener,
}

/// Listens to `key` system-wide (watch only: no key is ever swallowed) and sends each event
/// with its time to `tx` (dropped, never blocking, when a bounded `tx` is full). macOS needs Accessibility already granted (never prompts); Windows
/// needs nothing. Ifa's own synthetic events are ignored. One listener at a time: drop the old
/// one before listening to a new key.
pub fn listen(
    key: DictKey,
    tx: crossbeam_channel::Sender<(KeyEv, Instant)>,
) -> Result<KeyListener, ListenError> {
    #[cfg(target_os = "macos")]
    {
        Ok(KeyListener {
            _inner: crate::macos::listen::listen(key, tx)?,
        })
    }
    #[cfg(windows)]
    {
        Ok(KeyListener {
            _inner: crate::windows::listen::listen(key, tx)?,
        })
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (key, tx);
        Err(ListenError::Unsupported)
    }
}
