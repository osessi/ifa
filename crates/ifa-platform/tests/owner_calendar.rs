//! Owner-only: shows the real calendar prompt, then reads today. Run by hand:
//! `cargo test -p ifa-platform --test owner_calendar -- --ignored --nocapture`.

#![cfg(target_os = "macos")]

use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ifa_platform::macos::{request::request_calendar_access, MacCalendar};
use ifa_platform::{read_events, CalendarAuth, CalendarReader};

#[test]
#[ignore = "shows the macOS calendar prompt; owner only"]
fn owner_calendar_request_and_read() {
    let cal = MacCalendar;
    println!("status before: {:?}", cal.status());
    if cal.status() == CalendarAuth::NotDetermined {
        let (tx, rx) = mpsc::channel();
        request_calendar_access(Box::new(move |ok| {
            let _ = tx.send(ok);
        }));
        let granted = rx
            .recv_timeout(Duration::from_secs(120))
            .expect("no answer");
        println!("granted: {granted}");
    }
    assert_eq!(
        cal.status(),
        CalendarAuth::Granted,
        "grant access to run the read"
    );
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let events = read_events(&cal, now - 12 * 3_600_000, now + 12 * 3_600_000, 50).unwrap();
    // Count only: titles stay off the test output.
    println!("events in the next/last 12 h: {}", events.len());
}
