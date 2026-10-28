//! Paste logic with a fake clipboard, fake keys and a fake clock: the owner's clipboard and
//! keyboard are never touched. Receipt cases follow Handy `src-tauri/src/paste_tx/mod.rs`
//! tests (MIT, (c) 2025 CJ Pais).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ifa_dictation::paste::{
    paste_text, Budget, Clipboard, ClipboardAccess, Clock, CopyReason, FieldCheck, FocusGuard,
    FocusProbe, FocusTarget, KeySender, PasteOpts, PasteOutcome, PasteQueue, PublishError,
    Snapshot, TYPING_CHUNK_GRAPHEMES,
};

const TEXT: &str = "Bonjour Awa, voilà le devis — à demain 👍";

struct World {
    now: Instant,
    start: Instant,
    log: Vec<String>,
    clipboard: Snapshot,
    change: u64,
    access: ClipboardAccess,
    over_budget: bool,
    /// Reads of the promise, as delays after the chord (none: the target never reads).
    read_delays: Vec<Duration>,
    reads: Vec<Instant>,
    /// A clipboard manager reads right after the publish, before the chord.
    eager_reader: bool,
    /// The owner copies something this long after the chord.
    user_copy_after: Option<Duration>,
    chord_fails: bool,
    /// The chord crashes (a bug mid-paste).
    chord_panics: bool,
    typed: String,
    /// Each `type_text` call, in order.
    chunks: Vec<String>,
    /// The owner copies something between the snapshot and the publish.
    copy_before_publish: bool,
    /// `FocusProbe::unchanged` answers true this many times, then false.
    focus_stays_for: Option<usize>,
    focus_checks: usize,
}

type Shared = Arc<Mutex<World>>;

fn world() -> Shared {
    let now = Instant::now();
    Arc::new(Mutex::new(World {
        now,
        start: now,
        log: Vec::new(),
        clipboard: owner_clipboard(),
        change: 7,
        access: ClipboardAccess::Allowed,
        over_budget: false,
        read_delays: vec![Duration::from_millis(30)],
        reads: Vec::new(),
        eager_reader: false,
        user_copy_after: None,
        chord_fails: false,
        chord_panics: false,
        typed: String::new(),
        chunks: Vec::new(),
        copy_before_publish: false,
        focus_stays_for: None,
        focus_checks: 0,
    }))
}

/// What the owner had copied: rich text and a PNG, as two items.
fn owner_clipboard() -> Snapshot {
    Snapshot {
        items: vec![
            vec![
                ("public.utf8-plain-text".into(), b"Koffi".to_vec()),
                ("public.rtf".into(), b"{\\rtf1 Koffi}".to_vec()),
            ],
            vec![("public.png".into(), vec![0x89, b'P', b'N', b'G', 1, 2, 3])],
        ],
    }
}

impl World {
    fn ms(&self) -> u128 {
        (self.now - self.start).as_millis()
    }
    /// Applies what happened up to `now` (the owner's copy).
    fn advance(&mut self) {
        if let (Some(after), Some(chord)) = (self.user_copy_after, self.chord_at()) {
            if self.now >= chord + after && !self.log.iter().any(|l| l == "user-copy") {
                self.clipboard = Snapshot {
                    items: vec![vec![("public.utf8-plain-text".into(), b"Awa".to_vec())]],
                };
                self.change += 1;
                self.log.push("user-copy".into());
            }
        }
    }
    fn chord_at(&self) -> Option<Instant> {
        self.log.iter().find_map(|l| {
            l.strip_prefix("chord@")
                .map(|ms| self.start + Duration::from_millis(ms.parse().unwrap()))
        })
    }
}

struct FakeClip(Shared);
struct FakeKeys(Shared);
struct FakeClock(Shared);
struct FakeFocus(Shared, FocusGuard);

impl FocusProbe for FakeFocus {
    fn check(&self) -> FocusGuard {
        self.1
    }
    fn unchanged(&self, before: &FocusGuard) -> bool {
        assert_eq!(*before, self.1);
        let mut w = self.0.lock().unwrap();
        w.focus_checks += 1;
        w.log.push("focus-check".into());
        w.focus_stays_for.is_none_or(|n| w.focus_checks <= n)
    }
}

impl Clipboard for FakeClip {
    fn access(&self) -> ClipboardAccess {
        self.0.lock().unwrap().access
    }
    fn snapshot(&mut self, _budget: Budget) -> Option<(Snapshot, u64)> {
        let mut w = self.0.lock().unwrap();
        w.log.push("snapshot".into());
        if w.over_budget {
            None
        } else {
            Some((w.clipboard.clone(), w.change))
        }
    }
    fn publish_promise(&mut self, text: &str, seen: u64) -> Result<u64, PublishError> {
        let mut w = self.0.lock().unwrap();
        if w.copy_before_publish {
            w.change += 1;
        }
        if w.change != seen {
            w.log.push("publish-refused".into());
            return Err(PublishError::Moved);
        }
        let ms = w.ms();
        w.log.push(format!("publish@{ms}"));
        w.clipboard = Snapshot {
            items: vec![vec![(
                "public.utf8-plain-text".into(),
                text.as_bytes().to_vec(),
            )]],
        };
        w.change += 1;
        if w.eager_reader {
            let now = w.now;
            w.reads.push(now);
        }
        Ok(w.change)
    }
    fn last_read(&self) -> Option<Instant> {
        let w = self.0.lock().unwrap();
        w.reads.iter().copied().filter(|r| *r <= w.now).max()
    }
    fn change_count(&self) -> u64 {
        let mut w = self.0.lock().unwrap();
        w.advance();
        w.change
    }
    fn owner_lost(&self) -> bool {
        false
    }
    fn restore(&mut self, s: Snapshot, ours: Option<u64>) {
        let mut w = self.0.lock().unwrap();
        // The platform re-checks ownership inside the restore itself.
        if ours.is_some_and(|c| c != w.change) {
            w.log.push("restore-skipped".into());
            return;
        }
        let ms = w.ms();
        w.log.push(format!("restore@{ms}"));
        w.clipboard = s;
        w.change += 1;
    }
    fn finish(&mut self) {
        self.0.lock().unwrap().log.push("finish".into());
    }
}

impl KeySender for FakeKeys {
    fn send_paste(&mut self) -> Result<(), String> {
        let mut w = self.0.lock().unwrap();
        let ms = w.ms();
        w.log.push(format!("chord@{ms}"));
        if w.chord_panics {
            drop(w);
            panic!("chord bug");
        }
        if w.chord_fails {
            return Err("refused".into());
        }
        let now = w.now;
        let delays = w.read_delays.clone();
        w.reads.extend(delays.into_iter().map(|d| now + d));
        Ok(())
    }
    fn type_text(&mut self, t: &str) -> Result<(), String> {
        let mut w = self.0.lock().unwrap();
        w.log.push("type".into());
        w.typed.push_str(t);
        w.chunks.push(t.to_string());
        Ok(())
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Instant {
        self.0.lock().unwrap().now
    }
    fn sleep(&self, d: Duration) {
        self.0.lock().unwrap().now += d;
        std::thread::yield_now();
    }
}

fn opts() -> PasteOpts {
    PasteOpts {
        settle: Duration::ZERO,
        quiet: Duration::from_millis(200),
        max_wait: Duration::from_secs(3),
        snapshot_budget: Budget {
            max_bytes: 32 << 20,
            max_time: Duration::from_millis(250),
        },
        trailing_space: false,
    }
}

const OPEN: FocusGuard = FocusGuard {
    secure_input: false,
    field: FieldCheck::NotSecure,
    takes_text: None,
    target: None,
    blind: false,
};

fn run(w: &Shared, text: &str, opts: &PasteOpts, guard: &FocusGuard) -> PasteOutcome {
    let mut clip = FakeClip(w.clone());
    let mut keys = FakeKeys(w.clone());
    let clock = FakeClock(w.clone());
    let focus = FakeFocus(w.clone(), *guard);
    paste_text(text, opts, &mut clip, &mut keys, &focus, &clock)
}

fn log(w: &Shared) -> Vec<String> {
    w.lock()
        .unwrap()
        .log
        .iter()
        .filter(|l| *l != "focus-check")
        .cloned()
        .collect()
}

fn restore_ms(w: &Shared) -> Option<u128> {
    log(w)
        .iter()
        .find_map(|l| l.strip_prefix("restore@").map(|ms| ms.parse().unwrap()))
}

#[test]
fn restores_all_types_after_paste() {
    let w = world();
    assert_eq!(
        run(&w, TEXT, &opts(), &OPEN),
        PasteOutcome::Pasted { read_ms: 30 }
    );
    assert_eq!(w.lock().unwrap().clipboard, owner_clipboard());
    // The read came 30 ms after the chord: restore 200 ms of quiet later.
    assert_eq!(restore_ms(&w), Some(230));
    assert_eq!(log(&w).last().map(String::as_str), Some("finish"));
}

#[test]
fn waits_for_quiet_after_the_last_read() {
    // Chromium probes, then reads.
    let w = world();
    w.lock().unwrap().read_delays = vec![Duration::from_millis(30), Duration::from_millis(150)];
    assert_eq!(
        run(&w, TEXT, &opts(), &OPEN),
        PasteOutcome::Pasted { read_ms: 30 }
    );
    assert_eq!(restore_ms(&w), Some(350));
}

#[test]
fn read_before_the_chord_does_not_count() {
    // A clipboard manager reading at the publish is not the target.
    let w = world();
    {
        let mut g = w.lock().unwrap();
        g.eager_reader = true;
        g.read_delays.clear();
    }
    let mut o = opts();
    o.settle = Duration::from_millis(40);
    assert_eq!(
        run(&w, TEXT, &o, &OPEN),
        PasteOutcome::CopiedOnly(CopyReason::NoRead)
    );
    assert_eq!(restore_ms(&w), Some(40 + 3000));
}

#[test]
fn user_copy_during_paste_wins() {
    let w = world();
    {
        let mut g = w.lock().unwrap();
        g.read_delays = vec![Duration::from_millis(30)];
        g.user_copy_after = Some(Duration::from_millis(100));
    }
    assert_eq!(
        run(&w, TEXT, &opts(), &OPEN),
        PasteOutcome::Pasted { read_ms: 30 }
    );
    assert_eq!(restore_ms(&w), None);
    let clip = w.lock().unwrap().clipboard.clone();
    assert_eq!(clip.items[0][0].1, b"Awa".to_vec());
    assert_eq!(log(&w).last().map(String::as_str), Some("finish"));
}

#[test]
fn secure_input_never_pastes() {
    let w = world();
    let guard = FocusGuard {
        secure_input: true,
        ..OPEN
    };
    assert_eq!(
        run(&w, TEXT, &opts(), &guard),
        PasteOutcome::CopiedOnly(CopyReason::SecureInput)
    );
    // Nothing touched: no snapshot, no publish, no key, the owner's clipboard as it was.
    assert!(log(&w).is_empty());
    assert_eq!(w.lock().unwrap().clipboard, owner_clipboard());
}

#[test]
fn secure_field_never_touches_clipboard() {
    let w = world();
    let guard = FocusGuard {
        field: FieldCheck::Secure,
        ..OPEN
    };
    assert_eq!(
        run(&w, TEXT, &opts(), &guard),
        PasteOutcome::CopiedOnly(CopyReason::SecureField)
    );
    assert!(log(&w).is_empty());
    // Even when typing would be the path (clipboard privacy).
    w.lock().unwrap().access = ClipboardAccess::WouldAsk;
    assert_eq!(
        run(&w, TEXT, &opts(), &guard),
        PasteOutcome::CopiedOnly(CopyReason::SecureField)
    );
    assert!(log(&w).is_empty());
}

#[test]
fn no_focused_field_copies_only() {
    let w = world();
    let guard = FocusGuard {
        takes_text: Some(false),
        ..OPEN
    };
    assert_eq!(
        run(&w, TEXT, &opts(), &guard),
        PasteOutcome::CopiedOnly(CopyReason::NoFocusedField)
    );
    assert!(log(&w).is_empty());
}

#[test]
fn would_ask_types_instead() {
    for access in [ClipboardAccess::WouldAsk, ClipboardAccess::Denied] {
        let w = world();
        w.lock().unwrap().access = access;
        assert_eq!(run(&w, TEXT, &opts(), &OPEN), PasteOutcome::Typed);
        // Never a snapshot (that read would raise the system alert).
        assert_eq!(log(&w), vec!["type".to_string()]);
        assert_eq!(w.lock().unwrap().typed, TEXT);
    }
}

#[test]
fn over_budget_types_instead() {
    let w = world();
    w.lock().unwrap().over_budget = true;
    assert_eq!(run(&w, TEXT, &opts(), &OPEN), PasteOutcome::Typed);
    assert_eq!(log(&w), vec!["snapshot".to_string(), "type".to_string()]);
    assert_eq!(w.lock().unwrap().clipboard, owner_clipboard());
}

#[test]
fn no_read_restores_and_reports() {
    let w = world();
    w.lock().unwrap().read_delays.clear();
    assert_eq!(
        run(&w, TEXT, &opts(), &OPEN),
        PasteOutcome::CopiedOnly(CopyReason::NoRead)
    );
    assert_eq!(restore_ms(&w), Some(3000));
    assert_eq!(w.lock().unwrap().clipboard, owner_clipboard());
}

#[test]
fn failed_chord_restores_at_once() {
    let w = world();
    w.lock().unwrap().chord_fails = true;
    assert!(matches!(
        run(&w, TEXT, &opts(), &OPEN),
        PasteOutcome::Failed(_)
    ));
    assert_eq!(restore_ms(&w), Some(0));
    assert_eq!(w.lock().unwrap().clipboard, owner_clipboard());
}

#[test]
fn settle_comes_between_publish_and_chord() {
    let w = world();
    let mut o = opts();
    o.settle = Duration::from_millis(40);
    run(&w, TEXT, &o, &OPEN);
    let l = log(&w);
    assert_eq!(&l[..3], ["snapshot", "publish@0", "chord@40"]);
}

#[test]
fn trailing_space_is_added() {
    let w = world();
    w.lock().unwrap().access = ClipboardAccess::WouldAsk;
    let mut o = opts();
    o.trailing_space = true;
    run(&w, "Awa", &o, &OPEN);
    assert_eq!(w.lock().unwrap().typed, "Awa ");
}

#[test]
fn empty_text_touches_nothing() {
    let w = world();
    assert!(matches!(
        run(&w, "", &opts(), &OPEN),
        PasteOutcome::Failed(_)
    ));
    assert!(log(&w).is_empty());
}

#[test]
fn default_opts_follow_the_spike() {
    let o = PasteOpts::default();
    let settle = if cfg!(windows) { 40 } else { 0 };
    assert_eq!(o.settle, Duration::from_millis(settle));
    assert_eq!(o.quiet, Duration::from_millis(200));
    assert_eq!(o.max_wait, Duration::from_secs(3));
    assert_eq!(o.snapshot_budget.max_bytes, 32 << 20);
    assert_eq!(o.snapshot_budget.max_time, Duration::from_millis(250));
    assert!(!o.trailing_space);
}

#[test]
fn pastes_are_serialised() {
    let w = world();
    let queue = Arc::new(PasteQueue::new(
        Box::new(FakeClip(w.clone())),
        Box::new(FakeKeys(w.clone())),
        Box::new(FakeFocus(w.clone(), OPEN)),
        Box::new(FakeClock(w.clone())),
    ));
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let q = queue.clone();
            std::thread::spawn(move || q.paste(TEXT, opts()))
        })
        .collect();
    for t in threads {
        assert_eq!(t.join().unwrap(), PasteOutcome::Pasted { read_ms: 30 });
    }
    // Each paste runs snapshot → publish → chord → restore → finish before the next starts.
    let steps: Vec<String> = log(&w)
        .into_iter()
        .map(|l| l.split('@').next().unwrap().to_string())
        .collect();
    let one = ["snapshot", "publish", "chord", "restore", "finish"];
    assert_eq!(steps.len(), 4 * one.len());
    for chunk in steps.chunks(one.len()) {
        assert_eq!(chunk, one);
    }
    assert_eq!(w.lock().unwrap().clipboard, owner_clipboard());
}

#[test]
fn unknown_field_never_pastes() {
    for access in [ClipboardAccess::Allowed, ClipboardAccess::WouldAsk] {
        let w = world();
        w.lock().unwrap().access = access;
        let guard = FocusGuard {
            field: FieldCheck::Unknown,
            ..OPEN
        };
        assert_eq!(
            run(&w, TEXT, &opts(), &guard),
            PasteOutcome::CopiedOnly(CopyReason::UnknownField)
        );
        assert!(log(&w).is_empty());
        assert_eq!(w.lock().unwrap().clipboard, owner_clipboard());
    }
}

/// A dictation long enough to need several typing chunks.
fn long_text() -> String {
    "Awa vient demain à 15 h, avec Koffi. ".repeat(10)
}

#[test]
fn typing_is_chunked_and_checked() {
    let w = world();
    w.lock().unwrap().access = ClipboardAccess::WouldAsk;
    let text = long_text();
    assert_eq!(run(&w, &text, &opts(), &OPEN), PasteOutcome::Typed);
    let g = w.lock().unwrap();
    assert_eq!(g.typed, text);
    assert!(g.chunks.len() > 1);
    for c in &g.chunks {
        assert!(c.chars().count() <= TYPING_CHUNK_GRAPHEMES);
    }
    // One focus check before every chunk.
    let mut seen_check = false;
    for l in &g.log {
        match l.as_str() {
            "focus-check" => seen_check = true,
            "type" => {
                assert!(seen_check, "a chunk typed without a focus check");
                seen_check = false;
            }
            _ => {}
        }
    }
}

#[test]
fn focus_change_stops_typing() {
    let w = world();
    {
        let mut g = w.lock().unwrap();
        g.access = ClipboardAccess::WouldAsk;
        g.focus_stays_for = Some(2);
    }
    assert_eq!(
        run(&w, &long_text(), &opts(), &OPEN),
        PasteOutcome::CopiedOnly(CopyReason::FocusChanged)
    );
    assert_eq!(w.lock().unwrap().chunks.len(), 2);
}

#[test]
fn focus_change_before_chord_restores_and_sends_nothing() {
    let w = world();
    w.lock().unwrap().focus_stays_for = Some(0);
    assert_eq!(
        run(&w, TEXT, &opts(), &OPEN),
        PasteOutcome::CopiedOnly(CopyReason::FocusChanged)
    );
    let l = log(&w);
    assert!(!l.iter().any(|e| e.starts_with("chord")));
    assert_eq!(restore_ms(&w), Some(0));
    assert_eq!(w.lock().unwrap().clipboard, owner_clipboard());
}

#[test]
fn typed_text_never_presses_enter() {
    for text in [
        "Bonne journée,\nAwa",
        "Awa\r\nKoffi",
        "Awa\tKoffi",
        "Awa\u{7}",
    ] {
        let w = world();
        w.lock().unwrap().access = ClipboardAccess::WouldAsk;
        assert_eq!(
            run(&w, text, &opts(), &OPEN),
            PasteOutcome::CopiedOnly(CopyReason::NotTypable)
        );
        assert!(log(&w).is_empty(), "nothing typed for {text:?}");
    }
    // A paste keeps its line breaks (the app gets them as pasted text, not as Enter).
    let w = world();
    assert_eq!(
        run(&w, "Bonne journée,\nAwa", &opts(), &OPEN),
        PasteOutcome::Pasted { read_ms: 30 }
    );
}

#[test]
fn copy_between_snapshot_and_publish_types_instead() {
    let w = world();
    w.lock().unwrap().copy_before_publish = true;
    assert_eq!(run(&w, TEXT, &opts(), &OPEN), PasteOutcome::Typed);
    let l = log(&w);
    assert_eq!(l, ["snapshot", "publish-refused", "type"]);
    // The owner's new copy is left alone.
    assert!(restore_ms(&w).is_none());
}

#[test]
fn debug_never_shows_contents() {
    let shown = format!("{:?}", owner_clipboard());
    assert!(!shown.contains("Koffi") && !shown.contains("rtf") && !shown.contains("80"));
    assert!(shown.contains('2'), "counts are shown: {shown}");
}

#[test]
fn a_crash_mid_paste_puts_the_clipboard_back() {
    let w = world();
    w.lock().unwrap().chord_panics = true;
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(&w, TEXT, &opts(), &OPEN)
    }));
    assert!(crashed.is_err());
    let world = w.lock().unwrap();
    assert_eq!(world.clipboard, owner_clipboard());
    assert_eq!(world.log.last().map(String::as_str), Some("finish"));
}

#[test]
fn queue_without_key_access_touches_nothing() {
    let w = world();
    let queue = PasteQueue::new(
        Box::new(FakeClip(w.clone())),
        Box::new(FakeKeys(w.clone())),
        Box::new(FakeFocus(w.clone(), OPEN)),
        Box::new(FakeClock(w.clone())),
    )
    .with_can_post(|| false);
    assert_eq!(
        queue.paste(TEXT, opts()),
        PasteOutcome::CopiedOnly(CopyReason::NoAccessibility)
    );
    assert!(log(&w).is_empty());
}

/// A blind guard (an unreadable Chromium focus, its window standing in) never types: typed keys
/// outside a field would be a web app's one-key shortcuts. Only ⌘V may run.
#[test]
fn a_blind_guard_never_types() {
    let blind = FocusGuard {
        target: Some(FocusTarget {
            app: 42,
            element: 7,
        }),
        blind: true,
        ..OPEN
    };
    for (access, over_budget) in [
        (ClipboardAccess::WouldAsk, false),
        (ClipboardAccess::Allowed, true),
    ] {
        let w = world();
        {
            let mut world = w.lock().unwrap();
            world.access = access;
            world.over_budget = over_budget;
        }
        assert_eq!(
            run(&w, TEXT, &opts(), &blind),
            PasteOutcome::CopiedOnly(CopyReason::UnknownField)
        );
        let world = w.lock().unwrap();
        assert!(world.typed.is_empty() && !world.log.iter().any(|l| l == "type"));
        assert!(world.chord_at().is_none());
    }
    // The clipboard path still pastes.
    let w = world();
    assert!(matches!(
        run(&w, TEXT, &opts(), &blind),
        PasteOutcome::Pasted { .. }
    ));
}
