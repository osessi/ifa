//! Accessibility display preferences through the fake source (no OS call).

use std::sync::{Arc, Mutex};

use ifa_platform::{A11yPrefs, A11yPrefsSource, FakeA11y, UnsupportedA11y};

#[test]
fn a11y_prefs_fake_roundtrip() {
    let fake = FakeA11y::default();
    assert_eq!(fake.read(), A11yPrefs::default());

    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let guard = fake.watch(Box::new(move |p| sink.lock().unwrap().push(p)));

    let on = A11yPrefs {
        reduce_motion: true,
        increase_contrast: false,
        reduce_transparency: true,
        accent: Some([0, 122, 255]),
    };
    fake.set(on);
    assert_eq!(fake.read(), on);
    assert_eq!(*seen.lock().unwrap(), vec![on]);

    // Dropping the guard stops the notifications.
    drop(guard);
    fake.set(A11yPrefs::default());
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn a11y_prefs_serialize_as_protocol_shape() {
    let p = A11yPrefs {
        reduce_motion: true,
        increase_contrast: true,
        reduce_transparency: false,
        accent: Some([140, 140, 140]),
    };
    assert_eq!(
        serde_json::to_value(p).unwrap(),
        serde_json::json!({ "reduceMotion": true, "increaseContrast": true, "reduceTransparency": false, "accent": [140, 140, 140] })
    );
}

#[test]
fn unsupported_source_reports_everything_off() {
    let src = UnsupportedA11y;
    assert_eq!(src.read(), A11yPrefs::default());
    let _guard = src.watch(Box::new(|_| panic!("never notified")));
}
