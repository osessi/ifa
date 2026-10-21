//! Screen-time spans from foreground events, with fakes only (no OS call).

use std::sync::{Arc, Mutex};

use ifa_platform::{
    clean_name, ActivitySource, ActivitySpan, AppActivated, FakeActivity, PowerEvent, SpanBuilder,
    DEFAULT_NEVER_TRACKED, IDLE_CUTOFF_S, NAME_MAX,
};

const S: u64 = 1_000;
const T0: u64 = 1_800_000_000_000;

fn app(id: &str, name: &str) -> AppActivated {
    AppActivated {
        bundle_id: id.into(),
        name: name.into(),
    }
}

fn span(id: &str, name: &str, start: u64, end: u64) -> ActivitySpan {
    ActivitySpan {
        bundle_id: id.into(),
        name: name.into(),
        start,
        end,
    }
}

fn defaults() -> Vec<String> {
    DEFAULT_NEVER_TRACKED
        .iter()
        .map(|s| s.to_string())
        .collect()
}

#[test]
fn span_ends_on_switch_sleep_and_idle() {
    let mut b = SpanBuilder::new(&defaults());
    assert_eq!(b.on_activate(app("com.apple.Safari", "Safari"), T0), None);
    // Switch.
    assert_eq!(
        b.on_activate(app("com.apple.Notes", "Notes"), T0 + 60 * S),
        Some(span("com.apple.Safari", "Safari", T0, T0 + 60 * S))
    );
    // Sleep, then wake: tracking resumes on the same front app.
    assert_eq!(
        b.on_power(PowerEvent::Sleep, T0 + 120 * S),
        Some(span("com.apple.Notes", "Notes", T0 + 60 * S, T0 + 120 * S))
    );
    assert_eq!(
        b.on_idle_check(0.0, T0 + 500 * S),
        None,
        "asleep: nothing opens"
    );
    assert_eq!(b.on_power(PowerEvent::Wake, T0 + 1_000 * S), None);
    // Lock.
    assert_eq!(
        b.on_power(PowerEvent::Lock, T0 + 1_100 * S),
        Some(span(
            "com.apple.Notes",
            "Notes",
            T0 + 1_000 * S,
            T0 + 1_100 * S
        ))
    );
    assert_eq!(
        b.on_power(PowerEvent::Wake, T0 + 1_200 * S),
        None,
        "still locked"
    );
    assert_eq!(b.on_power(PowerEvent::Unlock, T0 + 1_300 * S), None);
    // Idle under the cutoff keeps the span; at the cutoff it ends.
    assert_eq!(b.on_idle_check(IDLE_CUTOFF_S - 1.0, T0 + 1_700 * S), None);
    assert_eq!(
        b.on_idle_check(IDLE_CUTOFF_S, T0 + 1_900 * S),
        Some(span(
            "com.apple.Notes",
            "Notes",
            T0 + 1_300 * S,
            T0 + 1_600 * S
        ))
    );
    // Back from idle: a new span from the latest input.
    assert_eq!(b.on_idle_check(10.0, T0 + 2_000 * S), None);
    assert_eq!(
        b.on_activate(app("com.apple.Safari", "Safari"), T0 + 2_100 * S),
        Some(span(
            "com.apple.Notes",
            "Notes",
            T0 + 1_990 * S,
            T0 + 2_100 * S
        ))
    );
    assert_eq!(b.on_power(PowerEvent::TimeZone, T0 + 2_200 * S), None);
}

#[test]
fn idle_end_is_last_input() {
    let mut b = SpanBuilder::new(&[]);
    b.on_activate(app("com.apple.Safari", "Safari"), T0);
    // Checked 7 min after the last input: the span ends at that input, not at the check.
    assert_eq!(
        b.on_idle_check(420.0, T0 + 1_000 * S),
        Some(span("com.apple.Safari", "Safari", T0, T0 + 580 * S))
    );
    assert_eq!(
        b.on_idle_check(900.0, T0 + 1_500 * S),
        None,
        "already closed"
    );
    // Idle since before the span started: never ends before its start (then too short).
    b.on_activate(app("com.apple.Notes", "Notes"), T0 + 2_000 * S);
    assert_eq!(b.on_idle_check(400.0, T0 + 2_100 * S), None);
}

#[test]
fn short_spans_dropped() {
    let mut b = SpanBuilder::new(&[]);
    b.on_activate(app("com.apple.Safari", "Safari"), T0);
    assert_eq!(
        b.on_activate(app("com.apple.Notes", "Notes"), T0 + 4_999),
        None
    );
    assert_eq!(
        b.on_activate(app("com.apple.Safari", "Safari"), T0 + 4_999 + 5 * S),
        Some(span("com.apple.Notes", "Notes", T0 + 4_999, T0 + 9_999))
    );
    // A cut while the open span is too short keeps it open.
    assert_eq!(b.cut(T0 + 10 * S), None);
    assert_eq!(
        b.cut(T0 + 300 * S),
        Some(span("com.apple.Safari", "Safari", T0 + 9_999, T0 + 300 * S))
    );
    assert_eq!(
        b.on_activate(app("com.apple.Notes", "Notes"), T0 + 400 * S),
        Some(span(
            "com.apple.Safari",
            "Safari",
            T0 + 300 * S,
            T0 + 400 * S
        ))
    );
}

#[test]
fn excluded_bundle_never_spans() {
    let mut excluded = defaults();
    excluded.push("com.Example.Diary".into());
    let mut b = SpanBuilder::new(&excluded);
    let mut out = Vec::new();
    let mut at = T0;
    for a in [
        app("com.1password.1password", "1Password"),
        app("com.1password.1password.helper", "1Password Helper"),
        app("com.apple.keychainaccess", "Trousseau d’accès"),
        app("com.example.diary", "Diary"),
        app("com.apple.Safari", "Safari"),
        // Not a helper of an excluded id.
        app("com.lastpass.lastpassx", "Other"),
        app("bad id with spaces", "x"),
        app("com.apple.Notes", "Notes"),
    ] {
        out.extend(b.on_activate(a, at));
        at += 60 * S;
    }
    out.extend(b.on_power(PowerEvent::Sleep, at));
    let ids: Vec<&str> = out.iter().map(|s| s.bundle_id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "com.apple.Safari",
            "com.lastpass.lastpassx",
            "com.apple.Notes"
        ]
    );
    // The list can change at any time: the open span is checked when it closes.
    b.on_activate(app("com.apple.Safari", "Safari"), at);
    b.set_excluded(&["com.apple.safari".to_string()]);
    assert_eq!(b.on_power(PowerEvent::Lock, at + 60 * S), None);
}

#[test]
fn names_are_one_capped_line() {
    assert_eq!(clean_name(" Mail\n\u{202e}x\u{200b} "), "Mailx");
    let long = "é".repeat(200);
    assert_eq!(clean_name(&long).encode_utf16().count(), NAME_MAX);
    // Never half an emoji (2 UTF-16 units each).
    assert_eq!(
        clean_name(&"😀".repeat(61)).encode_utf16().count(),
        NAME_MAX
    );
    let mut b = SpanBuilder::new(&[]);
    b.on_activate(app("com.example.noname", "\u{200b}"), T0);
    let s = b.on_power(PowerEvent::Lock, T0 + 60 * S).unwrap();
    assert_eq!(s.name, "com.example.noname", "empty name → bundle id");
    assert_eq!(
        serde_json::to_value(&s).unwrap(),
        serde_json::json!({ "bundleId": "com.example.noname", "name": "com.example.noname", "start": T0, "end": T0 + 60 * S })
    );
}

#[test]
fn reset_forgets_the_open_span() {
    let mut b = SpanBuilder::new(&[]);
    b.on_activate(app("com.apple.Safari", "Safari"), T0);
    b.reset();
    assert_eq!(b.on_power(PowerEvent::Lock, T0 + 60 * S), None);
    assert_eq!(b.on_idle_check(0.0, T0 + 120 * S), None);
}

#[test]
fn fake_source_delivers_until_guard_dropped() {
    let fake = FakeActivity::default();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let guard = fake
        .subscribe(Box::new(move |a| sink.lock().unwrap().push(a.bundle_id)))
        .unwrap();
    fake.activate(app("com.apple.Safari", "Safari"));
    *fake.idle.lock().unwrap() = 12.5;
    assert_eq!(fake.idle_seconds(), 12.5);
    drop(guard);
    fake.activate(app("com.apple.Notes", "Notes"));
    assert_eq!(fake.subscribers(), 0);
    assert_eq!(*seen.lock().unwrap(), ["com.apple.Safari"]);
}
