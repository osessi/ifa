//! Dictation key state machine, on a fake clock (no real key is listened to).
//! Some cases follow Coucou `windows/src-tauri/src/flow/logic.rs` tests (MIT, (c) 2026 Louis Raillé).

use std::time::{Duration, Instant};

use ifa_dictation::keys::{Action, DictKey, KeyEv, KeyMachine, KeyTiming};

fn ms(base: Instant, n: u64) -> Instant {
    base + Duration::from_millis(n)
}

fn machine() -> (KeyMachine, Instant) {
    (KeyMachine::new(KeyTiming::default()), Instant::now())
}

/// Runs `tick` every 10 ms over `[from, to]` and collects what it returns.
fn ticks(k: &mut KeyMachine, base: Instant, from: u64, to: u64) -> Vec<Action> {
    (from..=to)
        .step_by(10)
        .filter_map(|t| k.tick(ms(base, t)))
        .collect()
}

#[test]
fn default_timing_matches_the_plan() {
    let t = KeyTiming::default();
    assert_eq!(t.min_hold, Duration::from_millis(150));
    assert_eq!(t.double_tap, Duration::from_millis(350));
}

#[test]
fn default_key_is_right_command_on_mac_right_ctrl_elsewhere() {
    let want = if cfg!(target_os = "macos") {
        DictKey::RightCommand
    } else {
        DictKey::RightCtrl
    };
    assert_eq!(DictKey::default_for_os(), want);
}

#[test]
fn dict_key_is_stored_as_snake_case() {
    assert_eq!(
        serde_json::to_string(&DictKey::RightCommand).unwrap(),
        "\"right_command\""
    );
    let back: DictKey = serde_json::from_str("\"right_option\"").unwrap();
    assert_eq!(back, DictKey::RightOption);
}

#[test]
fn hold_starts_after_min_hold_and_stops_on_release() {
    let (mut k, b) = machine();
    assert_eq!(k.on(KeyEv::Down, b), None);
    assert_eq!(k.deadline(), Some(ms(b, 150)));
    assert_eq!(k.tick(ms(b, 100)), None);
    assert_eq!(
        k.tick(ms(b, 150)),
        Some(Action::Start { hands_free: false })
    );
    assert_eq!(k.tick(ms(b, 300)), None);
    // Key repeat while held changes nothing.
    assert_eq!(k.on(KeyEv::Down, ms(b, 400)), None);
    assert_eq!(k.on(KeyEv::Up, ms(b, 1200)), Some(Action::Stop));
    assert!(!k.is_active());
}

#[test]
fn chord_cancels_before_start() {
    // ⌘C typed fast: the chord passes through, dictation never starts.
    let (mut k, b) = machine();
    assert_eq!(k.on(KeyEv::Down, b), None);
    assert_eq!(k.on(KeyEv::OtherKey, ms(b, 80)), None);
    assert!(ticks(&mut k, b, 80, 2000).is_empty());
    assert_eq!(k.on(KeyEv::Up, ms(b, 2000)), None);
    assert!(!k.is_active());

    // A slow chord after the start: the listen is cancelled, nothing is pasted.
    let (mut k, b) = machine();
    k.on(KeyEv::Down, b);
    assert_eq!(
        k.tick(ms(b, 150)),
        Some(Action::Start { hands_free: false })
    );
    assert_eq!(k.on(KeyEv::OtherKey, ms(b, 400)), Some(Action::Cancel));
    assert_eq!(k.on(KeyEv::Up, ms(b, 600)), None);
    assert!(!k.is_active());
}

#[test]
fn chord_key_still_held_does_not_restart() {
    // ⌘ still held after the chord: no new dictation until the key is released and pressed again.
    let (mut k, b) = machine();
    k.on(KeyEv::Down, b);
    k.on(KeyEv::OtherKey, ms(b, 50));
    assert_eq!(k.on(KeyEv::Down, ms(b, 300)), None); // key repeat
    assert!(ticks(&mut k, b, 300, 1000).is_empty());
    k.on(KeyEv::Up, ms(b, 1000));
    k.on(KeyEv::Down, ms(b, 2000));
    assert_eq!(
        k.tick(ms(b, 2150)),
        Some(Action::Start { hands_free: false })
    );
}

#[test]
fn double_tap_enters_hands_free() {
    let (mut k, b) = machine();
    assert_eq!(k.on(KeyEv::Down, b), None);
    assert_eq!(k.on(KeyEv::Up, ms(b, 60)), None);
    assert_eq!(
        k.on(KeyEv::Down, ms(b, 200)),
        Some(Action::Start { hands_free: true })
    );
    assert_eq!(k.on(KeyEv::Up, ms(b, 260)), None);
    // Typing while hands-free is fine (a shortcut too).
    assert_eq!(k.on(KeyEv::OtherKey, ms(b, 3000)), None);
    assert!(ticks(&mut k, b, 260, 5000).is_empty());
    assert!(k.is_active());
    // The next press ends it, on its release (the key is up before the paste).
    assert_eq!(k.on(KeyEv::Down, ms(b, 9000)), None);
    assert_eq!(k.on(KeyEv::Up, ms(b, 9080)), Some(Action::Stop));
    assert!(!k.is_active());
}

#[test]
fn second_tap_too_late_starts_afresh() {
    let (mut k, b) = machine();
    k.on(KeyEv::Down, b);
    k.on(KeyEv::Up, ms(b, 60));
    // The wait ran out without a tick: a press after it is a new hold.
    assert_eq!(k.on(KeyEv::Down, ms(b, 1000)), None);
    assert_eq!(
        k.tick(ms(b, 1150)),
        Some(Action::Start { hands_free: false })
    );
}

#[test]
fn esc_cancels_in_any_state() {
    // Holding.
    let (mut k, b) = machine();
    k.on(KeyEv::Down, b);
    k.tick(ms(b, 150));
    assert_eq!(k.on(KeyEv::Esc, ms(b, 500)), Some(Action::Cancel));
    assert!(!k.is_active());
    assert_eq!(k.on(KeyEv::Up, ms(b, 700)), None);

    // Hands-free.
    let (mut k, b) = machine();
    k.on(KeyEv::Down, b);
    k.on(KeyEv::Up, ms(b, 50));
    k.on(KeyEv::Down, ms(b, 150));
    k.on(KeyEv::Up, ms(b, 200));
    assert_eq!(k.on(KeyEv::Esc, ms(b, 4000)), Some(Action::Cancel));
    assert!(!k.is_active());

    // Pressed but not started yet, or between two taps: nothing started, nothing to cancel.
    let (mut k, b) = machine();
    k.on(KeyEv::Down, b);
    assert_eq!(k.on(KeyEv::Esc, ms(b, 50)), None);
    assert!(ticks(&mut k, b, 50, 1000).is_empty());
    let (mut k, b) = machine();
    k.on(KeyEv::Down, b);
    k.on(KeyEv::Up, ms(b, 50));
    assert_eq!(k.on(KeyEv::Esc, ms(b, 100)), None);
    assert_eq!(k.on(KeyEv::Down, ms(b, 200)), None);
}

#[test]
fn esc_when_idle_is_ignored() {
    let (mut k, b) = machine();
    assert_eq!(k.on(KeyEv::Esc, b), None);
    assert!(!k.is_active());
    assert_eq!(k.deadline(), None);
}

#[test]
fn short_tap_alone_does_nothing() {
    let (mut k, b) = machine();
    assert_eq!(k.on(KeyEv::Down, b), None);
    assert_eq!(k.on(KeyEv::Up, ms(b, 80)), None);
    assert_eq!(k.deadline(), Some(ms(b, 80 + 350)));
    assert!(ticks(&mut k, b, 80, 2000).is_empty());
    assert!(!k.is_active());
    assert_eq!(k.deadline(), None);
}

#[test]
fn chord_between_two_taps_is_not_hands_free() {
    let (mut k, b) = machine();
    k.on(KeyEv::Down, b);
    k.on(KeyEv::Up, ms(b, 50));
    assert_eq!(k.on(KeyEv::OtherKey, ms(b, 100)), None);
    assert_eq!(k.on(KeyEv::Down, ms(b, 200)), None);
    assert_eq!(
        k.tick(ms(b, 350)),
        Some(Action::Start { hands_free: false })
    );
}

#[test]
fn reset_returns_to_idle() {
    let (mut k, b) = machine();
    k.on(KeyEv::Down, b);
    k.tick(ms(b, 150));
    k.reset();
    assert!(!k.is_active());
    // The key is still physically down: its release is ignored, the next press works.
    assert_eq!(k.on(KeyEv::Up, ms(b, 300)), None);
    k.on(KeyEv::Down, ms(b, 500));
    assert_eq!(
        k.tick(ms(b, 650)),
        Some(Action::Start { hands_free: false })
    );
}

#[test]
fn shortcut_during_hands_free_keeps_listening() {
    // ⌘C with right ⌘ while hands-free: the press was for the shortcut, not the end.
    let (mut k, b) = machine();
    k.on(KeyEv::Down, b);
    k.on(KeyEv::Up, ms(b, 50));
    k.on(KeyEv::Down, ms(b, 150));
    k.on(KeyEv::Up, ms(b, 200));
    assert_eq!(k.on(KeyEv::Down, ms(b, 3000)), None);
    assert_eq!(k.on(KeyEv::OtherKey, ms(b, 3050)), None);
    assert_eq!(k.on(KeyEv::Up, ms(b, 3100)), None);
    assert!(k.is_active());
    // A plain press and release still ends it.
    k.on(KeyEv::Down, ms(b, 5000));
    assert_eq!(k.on(KeyEv::Up, ms(b, 5080)), Some(Action::Stop));
}
