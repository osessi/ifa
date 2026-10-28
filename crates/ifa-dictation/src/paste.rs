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
//! text is typed instead and the clipboard is never read. Typing goes in small chunks, each
//! after a check that the focus target is the same and Secure Input is off, and never presses
//! Enter or Tab: text with line breaks, tabs or control characters is not typed.

use std::sync::Mutex;

use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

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
    /// Whether the focused element is a password field could not be read.
    UnknownField,
    /// The focus is on something that never takes text (a list, a button).
    NoFocusedField,
    /// The focus moved (another app, window or field) or Secure Input came on mid-way.
    FocusChanged,
    /// Typing was the only path and the text has line breaks, tabs or control characters:
    /// typed, they would press Enter or Tab (send a message, run a command, leave the field).
    NotTypable,
    /// Nothing read the text before `max_wait`; the clipboard was restored.
    NoRead,
    /// macOS: Accessibility is not granted, so no key can be sent (never a prompt).
    NoAccessibility,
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
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub items: Vec<Vec<(String, Vec<u8>)>>,
}

impl Snapshot {
    /// Bytes of every type of every item.
    pub fn bytes(&self) -> usize {
        self.items.iter().flatten().map(|(_, d)| d.len()).sum()
    }
}

/// Largest snapshot copied to put back after a crash mid-paste.
const CRASH_COPY_MAX: usize = 1 << 20;

// Counts only: the owner's clipboard never reaches a log.
impl std::fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let entries = self.items.iter().flatten();
        f.debug_struct("Snapshot")
            .field("items", &self.items.len())
            .field("types", &entries.clone().count())
            .field("bytes", &entries.map(|(_, d)| d.len()).sum::<usize>())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishError {
    /// The clipboard changed since the snapshot (the owner copied): nothing was published.
    Moved,
    /// Error kind only.
    Failed(String),
}

/// The system clipboard. Implementations never log or keep what they read.
pub trait Clipboard: Send {
    fn access(&self) -> ClipboardAccess;
    /// Everything on the clipboard and its change count, or `None` when over `budget` or
    /// unreadable.
    fn snapshot(&mut self, budget: Budget) -> Option<(Snapshot, u64)>;
    /// Puts `text` up as a promise (rendered on read), marked so clipboard managers skip it,
    /// only if the change count is still `seen` (checked in the same step as the publish).
    /// Returns the change count after the publish.
    fn publish_promise(&mut self, text: &str, seen: u64) -> Result<u64, PublishError>;
    /// When the target last read the promised text.
    fn last_read(&self) -> Option<Instant>;
    fn change_count(&self) -> u64;
    /// Someone else took the clipboard since the publish.
    fn owner_lost(&self) -> bool;
    /// Puts `s` back; with `ours`, only if the clipboard is still ours (checked in the same
    /// step as the restore).
    fn restore(&mut self, s: Snapshot, ours: Option<u64>);
    /// Ends the transaction: the promise's owner goes away.
    fn finish(&mut self);
}

pub trait KeySender: Send {
    /// ⌘V on macOS, Ctrl+V on Windows, to the frontmost app.
    fn send_paste(&mut self) -> Result<(), String>;
    /// Types one short chunk as Unicode key events (no clipboard). Never given control
    /// characters (no Enter, no Tab).
    fn type_text(&mut self, t: &str) -> Result<(), String>;
}

/// Is the focused element a password field?
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FieldCheck {
    Secure,
    NotSecure,
    /// Could not be read: treated as secure.
    #[default]
    Unknown,
}

/// Which app and element had the focus when it was checked (opaque ids: pid and an element
/// hash on macOS, foreground and focus window handles on Windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusTarget {
    pub app: u64,
    pub element: u64,
}

/// What has the keyboard focus, read just before the paste.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FocusGuard {
    pub secure_input: bool,
    pub field: FieldCheck,
    /// `Some(false)` only for elements that clearly never take text; `None` when unknown
    /// (Electron and Chromium report groups while a text box has the focus).
    pub takes_text: Option<bool>,
    /// `None` when it could not be read.
    pub target: Option<FocusTarget>,
    /// The focused element was unreadable and `target` is its app and window standing in
    /// (Chromium, Electron): only ⌘V may run, never typed keys (a web app's one-key shortcuts).
    pub blind: bool,
}

/// Reads the focus. Never prompts.
pub trait FocusProbe: Send {
    /// The full check before a paste.
    fn check(&self) -> FocusGuard;
    /// Cheap re-check before each typing chunk and before the paste chord: the same target
    /// as in `before`, and Secure Input still off.
    fn unchanged(&self, before: &FocusGuard) -> bool;
}

pub trait Clock: Send {
    fn now(&self) -> Instant;
    /// Waits `d`; on macOS's main thread it turns the run loop (promises are served there).
    fn sleep(&self, d: Duration);
}

/// Polling step of the receipt wait.
const STEP: Duration = Duration::from_millis(10);

/// Graphemes typed between two focus checks (about 0.2 s of typing).
pub const TYPING_CHUNK_GRAPHEMES: usize = 64;

/// Pastes `text` into the focused app. Order: Secure Input, a password field or an unreadable
/// field → nothing touched; focus that never takes text → nothing touched; clipboard read would
/// ask, snapshot over budget, or the owner copied meanwhile → typed (refused if the text has
/// control characters); otherwise promise, focus re-check, chord, receipt wait, guarded restore.
pub fn paste_text(
    text: &str,
    opts: &PasteOpts,
    clip: &mut dyn Clipboard,
    keys: &mut dyn KeySender,
    focus: &dyn FocusProbe,
    clock: &dyn Clock,
) -> PasteOutcome {
    let guard = focus.check();
    if guard.secure_input {
        return PasteOutcome::CopiedOnly(CopyReason::SecureInput);
    }
    match guard.field {
        FieldCheck::Secure => return PasteOutcome::CopiedOnly(CopyReason::SecureField),
        FieldCheck::Unknown => return PasteOutcome::CopiedOnly(CopyReason::UnknownField),
        FieldCheck::NotSecure => {}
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
    let unchanged = || focus.unchanged(&guard);
    let type_or_refuse = |keys: &mut dyn KeySender| {
        if guard.blind {
            return PasteOutcome::CopiedOnly(CopyReason::UnknownField);
        }
        type_text(text, keys, &unchanged)
    };
    if clip.access() != ClipboardAccess::Allowed {
        return type_or_refuse(keys);
    }
    let Some((saved, seen)) = clip.snapshot(opts.snapshot_budget) else {
        return type_or_refuse(keys);
    };
    let ours = match clip.publish_promise(text, seen) {
        Ok(c) => c,
        Err(PublishError::Moved) => return type_or_refuse(keys),
        Err(PublishError::Failed(e)) => {
            // The publish may have emptied the clipboard: put the owner's back.
            clip.restore(saved, None);
            return PasteOutcome::Failed(e);
        }
    };
    // A crash mid-paste puts the owner's clipboard back (if still ours) before going on; a large
    // one is not copied for that (left as the text, the owner's next copy replaces it).
    let kept = (saved.bytes() <= CRASH_COPY_MAX).then(|| saved.clone());
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        promise_paste(opts, clip, keys, clock, &unchanged, saved, ours)
    }));
    match outcome {
        Ok(outcome) => {
            clip.finish();
            outcome
        }
        Err(crash) => {
            if let Some(kept) = kept {
                clip.restore(kept, Some(ours));
            }
            clip.finish();
            std::panic::resume_unwind(crash)
        }
    }
}

fn type_text(text: &str, keys: &mut dyn KeySender, unchanged: &dyn Fn() -> bool) -> PasteOutcome {
    if text.chars().any(char::is_control) {
        return PasteOutcome::CopiedOnly(CopyReason::NotTypable);
    }
    let graphemes: Vec<&str> = text.graphemes(true).collect();
    for chunk in graphemes.chunks(TYPING_CHUNK_GRAPHEMES) {
        if !unchanged() {
            return PasteOutcome::CopiedOnly(CopyReason::FocusChanged);
        }
        if let Err(e) = keys.type_text(&chunk.concat()) {
            return PasteOutcome::Failed(e);
        }
    }
    PasteOutcome::Typed
}

fn promise_paste(
    opts: &PasteOpts,
    clip: &mut dyn Clipboard,
    keys: &mut dyn KeySender,
    clock: &dyn Clock,
    unchanged: &dyn Fn() -> bool,
    saved: Snapshot,
    ours: u64,
) -> PasteOutcome {
    let still_ours = |clip: &dyn Clipboard| !clip.owner_lost() && clip.change_count() == ours;
    clock.sleep(opts.settle);
    if !unchanged() {
        clip.restore(saved, Some(ours));
        return PasteOutcome::CopiedOnly(CopyReason::FocusChanged);
    }
    let chord = clock.now();
    if let Err(e) = keys.send_paste() {
        clip.restore(saved, Some(ours));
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
            clip.restore(saved, Some(ours));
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
    focus: Box<dyn FocusProbe>,
    clock: Box<dyn Clock>,
}

/// Runs pastes one at a time (a paste ends with its restore before the next one snapshots),
/// owning the clipboard and the key sender.
pub struct PasteQueue {
    inner: Mutex<Backends>,
    /// Keys may be sent (macOS: Accessibility granted, read without a prompt).
    can_post: fn() -> bool,
}

impl PasteQueue {
    pub fn new(
        clip: Box<dyn Clipboard>,
        keys: Box<dyn KeySender>,
        focus: Box<dyn FocusProbe>,
        clock: Box<dyn Clock>,
    ) -> Self {
        Self {
            inner: Mutex::new(Backends {
                clip,
                keys,
                focus,
                clock,
            }),
            can_post: || true,
        }
    }

    /// The system clipboard and keyboard. macOS: posting needs Accessibility already granted
    /// (refused without it, never a prompt). Linux: every paste is refused (later step).
    pub fn system() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::new(
                Box::new(crate::macos::paste::MacClipboard::default()),
                Box::new(crate::macos::paste::MacKeys),
                Box::new(crate::macos::secure::MacFocus),
                Box::new(crate::macos::paste::SystemClock),
            )
            .with_can_post(crate::macos::accessibility_trusted)
        }
        #[cfg(windows)]
        {
            Self::new(
                Box::new(crate::windows::paste::WinClipboard::default()),
                Box::new(crate::windows::paste::WinKeys),
                Box::new(crate::windows::secure::WinFocus),
                Box::new(crate::windows::paste::SystemClock),
            )
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            Self::new(
                Box::new(unsupported::NoClipboard),
                Box::new(unsupported::NoKeys),
                Box::new(unsupported::NoFocus),
                Box::new(unsupported::SystemClock),
            )
        }
    }

    /// Whether keys may be sent, asked before each paste (none sent and nothing touched when not).
    pub fn with_can_post(mut self, can_post: fn() -> bool) -> Self {
        self.can_post = can_post;
        self
    }

    /// Puts `text` on the clipboard as a plain copy (the owner's « Copier »), after any paste in
    /// progress has restored the clipboard.
    pub fn copy(&self, text: &str) -> Result<(), String> {
        let _one = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(target_os = "macos")]
        {
            crate::macos::paste::copy_text(text)
        }
        #[cfg(windows)]
        {
            crate::windows::paste::copy_text(text)
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = text;
            Err("clipboard unsupported".into())
        }
    }

    /// Blocks until the paste (and its restore) is done.
    pub fn paste(&self, text: &str, opts: PasteOpts) -> PasteOutcome {
        if !(self.can_post)() {
            return PasteOutcome::CopiedOnly(CopyReason::NoAccessibility);
        }
        let mut b = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Backends {
            clip,
            keys,
            focus,
            clock,
        } = &mut *b;
        paste_text(
            text,
            &opts,
            clip.as_mut(),
            keys.as_mut(),
            focus.as_ref(),
            clock.as_ref(),
        )
    }
}

/// Some process holds Secure Input (macOS), or the focused element is (or may be) a password
/// field (Windows, UI Automation; unreadable counts as yes). Never prompts.
pub fn secure_input_active() -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::macos::secure::secure_input_enabled()
    }
    #[cfg(windows)]
    {
        crate::windows::secure::password_check() != FieldCheck::NotSecure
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
    pub struct NoFocus;
    pub struct SystemClock;

    impl Clipboard for NoClipboard {
        fn access(&self) -> ClipboardAccess {
            ClipboardAccess::Denied
        }
        fn snapshot(&mut self, _: Budget) -> Option<(Snapshot, u64)> {
            None
        }
        fn publish_promise(&mut self, _: &str, _: u64) -> Result<u64, PublishError> {
            Err(PublishError::Failed("unsupported".into()))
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
        fn restore(&mut self, _: Snapshot, _: Option<u64>) {}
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

    impl FocusProbe for NoFocus {
        fn check(&self) -> FocusGuard {
            FocusGuard::default() // unknown field: nothing is pasted
        }
        fn unchanged(&self, _: &FocusGuard) -> bool {
            false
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
