//! Paste dictated text where the owner types, like a human: clipboard + ⌘V / Ctrl+V, then the
//! owner's clipboard back. The decision logic is pure (fakes in `tests/paste.rs`); the OS sides
//! live in `macos/` and `windows/`.
//!
//! Receipt-sequenced restore ported from Handy `src-tauri/src/paste_tx/mod.rs` (MIT, (c) 2025
//! CJ Pais): the text goes up as a promise, so a read by the target is seen; only reads after
//! the chord count; the restore waits for `quiet` after the last read (capped by `max_wait`)
//! and happens only while the clipboard is still ours, so a copy by the owner always wins.
//! Ifa adds (spike S2): nothing is touched for a secure field or Secure Input; when reading the
//! clipboard would raise macOS's pasteboard-privacy alert, or the snapshot is too large, the
//! text is typed instead and the clipboard is never read.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Most a clipboard snapshot may cost before Ifa types instead (another app's lazy data can be
/// huge or slow to render).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub max_bytes: usize,
    pub max_time: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteOpts {
    /// From publishing the text to sending the paste chord.
    pub settle: Duration,
    /// The restore waits this long after the last read of the text.
    pub quiet: Duration,
    /// Longest the text stays on the clipboard after the chord.
    pub max_wait: Duration,
    pub snapshot_budget: Budget,
    /// Adds a space after the text (dictating sentence after sentence).
    pub trailing_space: bool,
}

impl Default for PasteOpts {
    /// Spike S2's values: no settle on macOS (Coucou), 40 ms on Windows (Coucou).
    fn default() -> Self {
        Self {
            settle: Duration::from_millis(if cfg!(windows) { 40 } else { 0 }),
            quiet: Duration::from_millis(200),
            max_wait: Duration::from_secs(3),
            snapshot_budget: Budget {
                max_bytes: 32 << 20,
                max_time: Duration::from_millis(250),
            },
            trailing_space: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteOutcome {
    /// The target read the text `read_ms` after the chord; the clipboard is back.
    Pasted { read_ms: u32 },
    /// Typed as key events; the clipboard was never touched.
    Typed,
    /// Not pasted: the band keeps the text for an explicit « Copier ».
    CopiedOnly(CopyReason),
    /// Error kind only, never the text.
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyReason {
    /// macOS Secure Input is on (a password field, Terminal's Secure Keyboard Entry).
    SecureInput,
    /// The focused element is a password field.
    SecureField,
    /// The focus is on something that never takes text (a list, a button).
    NoFocusedField,
    /// Nothing read the text before `max_wait`; the clipboard was restored.
    NoRead,
}

/// Whether the clipboard may be read without a system alert (macOS 15.4+ pasteboard privacy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardAccess {
    Allowed,
    WouldAsk,
    Denied,
}

/// Every item of the clipboard with every type's bytes, in order (Windows: one item, keyed by
/// clipboard format number).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub items: Vec<Vec<(String, Vec<u8>)>>,
}

/// The system clipboard. Implementations never log or keep what they read.
pub trait Clipboard: Send {
    fn access(&self) -> ClipboardAccess;
    /// Everything on the clipboard, or `None` when over `budget` or unreadable.
    fn snapshot(&mut self, budget: Budget) -> Option<Snapshot>;
    /// Puts `text` up as a promise (rendered on read), marked so clipboard managers skip it.
    /// Returns the clipboard's change count after the publish.
    fn publish_promise(&mut self, text: &str) -> Result<u64, String>;
    /// When the target last read the promised text.
    fn last_read(&self) -> Option<Instant>;
    fn change_count(&self) -> u64;
    /// Someone else took the clipboard since the publish.
    fn owner_lost(&self) -> bool;
    fn restore(&mut self, s: Snapshot);
    /// Ends the transaction: the promise's owner goes away.
    fn finish(&mut self);
}

pub trait KeySender: Send {
    /// ⌘V on macOS, Ctrl+V on Windows, to the frontmost app.
    fn send_paste(&mut self) -> Result<(), String>;
    /// Types `t` as Unicode key events (no clipboard).
    fn type_text(&mut self, t: &str) -> Result<(), String>;
}

/// What has the keyboard focus, read just before the paste.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FocusGuard {
    pub secure_input: bool,
    pub secure_field: bool,
    /// `Some(false)` only for elements that clearly never take text; `None` when unknown
    /// (Electron and Chromium report groups while a text box has the focus).
    pub takes_text: Option<bool>,
}

pub trait Clock: Send {
    fn now(&self) -> Instant;
    /// Waits `d`; on macOS's main thread it turns the run loop (promises are served there).
    fn sleep(&self, d: Duration);
}

/// Polling step of the receipt wait.
const STEP: Duration = Duration::from_millis(10);

/// Pastes `text` into the focused app. Order: secure input or field → nothing touched; focus
/// that never takes text → nothing touched; clipboard read would ask or snapshot over budget →
/// typed; otherwise promise, chord, receipt wait, guarded restore.
pub fn paste_text(
    text: &str,
    opts: &PasteOpts,
    clip: &mut dyn Clipboard,
    keys: &mut dyn KeySender,
    guard: &FocusGuard,
    clock: &dyn Clock,
) -> PasteOutcome {
    if guard.secure_input {
        return PasteOutcome::CopiedOnly(CopyReason::SecureInput);
    }
    if guard.secure_field {
        return PasteOutcome::CopiedOnly(CopyReason::SecureField);
    }
    if guard.takes_text == Some(false) {
        return PasteOutcome::CopiedOnly(CopyReason::NoFocusedField);
    }
    if text.is_empty() {
        return PasteOutcome::Failed("nothing to paste".into());
    }
    let owned;
    let text = if opts.trailing_space {
        owned = format!("{text} ");
        owned.as_str()
    } else {
        text
    };
    let typed = |keys: &mut dyn KeySender| match keys.type_text(text) {
        Ok(()) => PasteOutcome::Typed,
        Err(e) => PasteOutcome::Failed(e),
    };
    if clip.access() != ClipboardAccess::Allowed {
        return typed(keys);
    }
    let Some(saved) = clip.snapshot(opts.snapshot_budget) else {
        return typed(keys);
    };
    let outcome = promise_paste(text, opts, clip, keys, clock, saved);
    clip.finish();
    outcome
}

fn promise_paste(
    text: &str,
    opts: &PasteOpts,
    clip: &mut dyn Clipboard,
    keys: &mut dyn KeySender,
    clock: &dyn Clock,
    saved: Snapshot,
) -> PasteOutcome {
    let ours = match clip.publish_promise(text) {
        Ok(c) => c,
        Err(e) => {
            // The publish may have emptied the clipboard: put the owner's back.
            clip.restore(saved);
            return PasteOutcome::Failed(e);
        }
    };
    let still_ours = |clip: &dyn Clipboard| !clip.owner_lost() && clip.change_count() == ours;
    clock.sleep(opts.settle);
    let chord = clock.now();
    if let Err(e) = keys.send_paste() {
        if still_ours(clip) {
            clip.restore(saved);
        }
        return PasteOutcome::Failed(e);
    }
    let mut first_read: Option<Instant> = None;
    loop {
        let now = clock.now();
        let last = clip.last_read().filter(|r| *r >= chord);
        if first_read.is_none() {
            first_read = last;
        }
        if !still_ours(clip) {
            break; // the owner copied something: their copy wins, no restore
        }
        let quiet = last.is_some_and(|r| now.duration_since(r) >= opts.quiet);
        if quiet || now.duration_since(chord) >= opts.max_wait {
            clip.restore(saved);
            break;
        }
        clock.sleep(STEP);
    }
    match first_read {
        Some(r) => PasteOutcome::Pasted {
            read_ms: u32::try_from(r.duration_since(chord).as_millis()).unwrap_or(u32::MAX),
        },
        None => PasteOutcome::CopiedOnly(CopyReason::NoRead),
    }
}

struct Backends {
    clip: Box<dyn Clipboard>,
    keys: Box<dyn KeySender>,
    focus: Box<dyn Fn() -> FocusGuard + Send>,
    clock: Box<dyn Clock>,
}

/// Runs pastes one at a time (a paste ends with its restore before the next one snapshots),
/// owning the clipboard and the key sender.
pub struct PasteQueue {
    inner: Mutex<Backends>,
}

impl PasteQueue {
    pub fn new(
        clip: Box<dyn Clipboard>,
        keys: Box<dyn KeySender>,
        focus: Box<dyn Fn() -> FocusGuard + Send>,
        clock: Box<dyn Clock>,
    ) -> Self {
        Self {
            inner: Mutex::new(Backends {
                clip,
                keys,
                focus,
                clock,
            }),
        }
    }

    /// The system clipboard and keyboard. macOS: posting needs Accessibility already granted
    /// (refused without it, never a prompt). Linux: every paste fails (later step).
    pub fn system() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::new(
                Box::new(crate::macos::paste::MacClipboard::default()),
                Box::new(crate::macos::paste::MacKeys),
                Box::new(crate::macos::secure::focus_guard),
                Box::new(crate::macos::paste::SystemClock),
            )
        }
        #[cfg(windows)]
        {
            Self::new(
                Box::new(crate::windows::paste::WinClipboard::default()),
                Box::new(crate::windows::paste::WinKeys),
                Box::new(crate::windows::secure::focus_guard),
                Box::new(crate::windows::paste::SystemClock),
            )
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            Self::new(
                Box::new(unsupported::NoClipboard),
                Box::new(unsupported::NoKeys),
                Box::new(FocusGuard::default),
                Box::new(unsupported::SystemClock),
            )
        }
    }

    /// Blocks until the paste (and its restore) is done.
    pub fn paste(&self, text: String, opts: PasteOpts) -> PasteOutcome {
        let mut b = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Backends {
            clip,
            keys,
            focus,
            clock,
        } = &mut *b;
        let guard = focus();
        paste_text(
            &text,
            &opts,
            clip.as_mut(),
            keys.as_mut(),
            &guard,
            clock.as_ref(),
        )
    }
}

/// Some process holds Secure Input (macOS), or the focused element is a password field
/// (Windows, UI Automation). Never prompts.
pub fn secure_input_active() -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::macos::secure::secure_input_enabled()
    }
    #[cfg(windows)]
    {
        crate::windows::secure::focused_is_password()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        false
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod unsupported {
    use super::*;

    pub struct NoClipboard;
    pub struct NoKeys;
    pub struct SystemClock;

    impl Clipboard for NoClipboard {
        fn access(&self) -> ClipboardAccess {
            ClipboardAccess::Denied
        }
        fn snapshot(&mut self, _: Budget) -> Option<Snapshot> {
            None
        }
        fn publish_promise(&mut self, _: &str) -> Result<u64, String> {
            Err("unsupported".into())
        }
        fn last_read(&self) -> Option<Instant> {
            None
        }
        fn change_count(&self) -> u64 {
            0
        }
        fn owner_lost(&self) -> bool {
            true
        }
        fn restore(&mut self, _: Snapshot) {}
        fn finish(&mut self) {}
    }

    impl KeySender for NoKeys {
        fn send_paste(&mut self) -> Result<(), String> {
            Err("unsupported".into())
        }
        fn type_text(&mut self, _: &str) -> Result<(), String> {
            Err("unsupported".into())
        }
    }

    impl Clock for SystemClock {
        fn now(&self) -> Instant {
            Instant::now()
        }
        fn sleep(&self, d: Duration) {
            std::thread::sleep(d);
        }
    }
}
