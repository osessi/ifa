//! Quiet-moment verdict and power-event plumbing, with fakes only (no OS call).

use std::sync::{Arc, Mutex};

use ifa_platform::{
    quiet_verdict, Display, FakeSignals, PowerEvent, QuietRaw, QuietSignals, Rect, SystemSignals,
    UnsupportedSignals, DEFAULT_QUIET_APPS,
};

fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn flat(bounds: Rect) -> Display {
    Display {
        bounds,
        top_inset: 0.0,
    }
}

fn fullscreen(window: Rect, displays: Vec<Rect>) -> bool {
    fullscreen_on(window, displays.into_iter().map(flat).collect())
}

fn fullscreen_on(window: Rect, displays: Vec<Display>) -> bool {
    let raw = QuietRaw {
        front_window: Some(window),
        displays,
        ..QuietRaw::default()
    };
    quiet_verdict(&raw, &[]).fullscreen
}

#[test]
fn fullscreen_detected_from_bounds() {
    let main = rect(0.0, 0.0, 1920.0, 1080.0);
    assert!(fullscreen(rect(0.0, 0.0, 1920.0, 1080.0), vec![main]));
    assert!(fullscreen(rect(1.0, 0.0, 1918.5, 1081.0), vec![main]));
    assert!(!fullscreen(rect(0.0, 0.0, 1900.0, 1000.0), vec![main]));
    // Zoomed window below the menu bar is not full screen.
    assert!(!fullscreen(rect(0.0, 25.0, 1920.0, 1055.0), vec![main]));
    // Secondary display left of the main one.
    let left = rect(-2560.0, -200.0, 2560.0, 1440.0);
    assert!(fullscreen(
        rect(-2560.0, -200.0, 2560.0, 1440.0),
        vec![main, left]
    ));
    assert!(!fullscreen(
        rect(-2560.0, -200.0, 1280.0, 1440.0),
        vec![main, left]
    ));
    // No front window, or no display known.
    let raw = QuietRaw {
        displays: vec![flat(main)],
        ..QuietRaw::default()
    };
    assert!(!quiet_verdict(&raw, &[]).fullscreen);
    assert!(!fullscreen(main, vec![]));
}

#[test]
fn fullscreen_on_notched_display_starts_below_the_inset() {
    // 14-inch MacBook Pro: full-screen apps sit below the 32 pt camera housing.
    let notched = Display {
        bounds: rect(0.0, 0.0, 1512.0, 982.0),
        top_inset: 32.0,
    };
    assert!(fullscreen_on(rect(0.0, 32.0, 1512.0, 950.0), vec![notched]));
    assert!(fullscreen_on(rect(0.0, 0.0, 1512.0, 982.0), vec![notched]));
    // Still every other edge within 2 pt, and nothing lower than the inset.
    assert!(!fullscreen_on(
        rect(0.0, 32.0, 1512.0, 900.0),
        vec![notched]
    ));
    assert!(!fullscreen_on(
        rect(0.0, 32.0, 1400.0, 950.0),
        vec![notched]
    ));
    assert!(!fullscreen_on(
        rect(0.0, 60.0, 1512.0, 922.0),
        vec![notched]
    ));
    // The same window on a display without a notch is below the menu bar: not full screen.
    assert!(!fullscreen(
        rect(0.0, 32.0, 1512.0, 950.0),
        vec![rect(0.0, 0.0, 1512.0, 982.0)]
    ));
}

#[test]
fn recording_app_matched_case_insensitive() {
    let raw = QuietRaw {
        running_bundles: vec![
            "com.apple.finder".into(),
            "COM.OBSProject.OBS-Studio".into(),
            "com.loom.desktop".into(),
        ],
        ..QuietRaw::default()
    };
    let apps: Vec<String> = DEFAULT_QUIET_APPS.iter().map(|s| s.to_string()).collect();
    assert_eq!(
        quiet_verdict(&raw, &apps).recording_app.as_deref(),
        Some("COM.OBSProject.OBS-Studio")
    );
    assert_eq!(
        quiet_verdict(&raw, &["Com.Loom.Desktop".into()])
            .recording_app
            .as_deref(),
        Some("com.loom.desktop")
    );
    assert_eq!(quiet_verdict(&raw, &[]).recording_app, None);
}

#[test]
fn no_signal_is_not_quiet() {
    let apps: Vec<String> = DEFAULT_QUIET_APPS.iter().map(|s| s.to_string()).collect();
    let raw = QuietRaw {
        running_bundles: vec!["com.apple.finder".into()],
        displays: vec![flat(rect(0.0, 0.0, 1440.0, 900.0))],
        front_window: Some(rect(100.0, 100.0, 800.0, 600.0)),
        ..QuietRaw::default()
    };
    assert_eq!(quiet_verdict(&raw, &apps), QuietSignals::default());
    assert_eq!(
        UnsupportedSignals.quiet(),
        QuietRaw::default(),
        "unsupported probe is all-false"
    );

    let busy = QuietRaw {
        camera_running: true,
        mic_in_use_by_other: Some(true),
        ..QuietRaw::default()
    };
    let v = quiet_verdict(&busy, &apps);
    assert!(v.camera_in_use);
    assert_eq!(v.mic_in_use_by_other, Some(true));
    assert_eq!(
        serde_json::to_value(&v).unwrap(),
        serde_json::json!({
            "cameraInUse": true,
            "fullscreen": false,
            "recordingApp": null,
            "micInUseByOther": true
        })
    );
}

fn recorder(
    signals: &dyn SystemSignals,
) -> (Arc<Mutex<Vec<PowerEvent>>>, ifa_platform::SignalsGuard) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let guard = signals
        .subscribe(Box::new(move |e| sink.lock().unwrap().push(e)))
        .unwrap();
    (seen, guard)
}

#[test]
fn fake_emits_events_in_order() {
    let fake = FakeSignals::default();
    let (seen, _guard) = recorder(&fake);
    for e in [
        PowerEvent::Lock,
        PowerEvent::Sleep,
        PowerEvent::Wake,
        PowerEvent::Unlock,
    ] {
        fake.emit(e);
    }
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            PowerEvent::Lock,
            PowerEvent::Sleep,
            PowerEvent::Wake,
            PowerEvent::Unlock
        ]
    );
}

#[test]
fn guard_drop_unsubscribes() {
    let fake = FakeSignals::default();
    let (first, g1) = recorder(&fake);
    let (second, _g2) = recorder(&fake);
    assert_eq!(fake.subscribers(), 2);
    drop(g1);
    assert_eq!(fake.subscribers(), 1);
    fake.emit(PowerEvent::Sleep);
    assert!(first.lock().unwrap().is_empty());
    assert_eq!(*second.lock().unwrap(), vec![PowerEvent::Sleep]);

    // The unsupported source subscribes without ever emitting.
    let (none, guard) = recorder(&UnsupportedSignals);
    drop(guard);
    assert!(none.lock().unwrap().is_empty());
}
