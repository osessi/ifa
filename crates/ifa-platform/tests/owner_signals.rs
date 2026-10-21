//! Owner checks on the real OS, run only with `--ignored` (or `--include-ignored`):
//! `cargo test -p ifa-platform --test owner_signals -- --ignored [filter]`.
//!
//! Own runner (`harness = false`): lock and sleep notifications arrive on the main thread's run
//! loop, so the main thread must run it, as the app's event loop does. Without `--ignored`
//! nothing runs. Owner verifies that no permission prompt appears.

/// Prints the raw probe and its verdict; start a recording or join a video call to compare.
fn owner_quiet_probe_prints() {
    let signals = ifa_platform::default_signals();
    let raw = signals.quiet();
    let apps: Vec<String> = ifa_platform::DEFAULT_QUIET_APPS
        .iter()
        .map(|s| s.to_string())
        .collect();
    println!("raw: {raw:#?}");
    println!("verdict: {:?}", ifa_platform::quiet_verdict(&raw, &apps));
}

/// Lock the screen and unlock it within 60 s. Task 18 repeats this with the real app in the
/// background (events must arrive while Ifa is not the active app).
#[cfg(target_os = "macos")]
fn owner_lock_unlock_events() {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use core_foundation::runloop::{kCFRunLoopDefaultMode, CFRunLoop};
    use ifa_platform::PowerEvent;

    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let signals = ifa_platform::default_signals();
    let guard = signals
        .subscribe(Box::new(move |e| {
            println!("event: {e:?}");
            sink.lock().unwrap().push(e);
        }))
        .unwrap();
    println!("lock the screen, then unlock it (60 s)…");
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline && !seen.lock().unwrap().contains(&PowerEvent::Unlock) {
        // SAFETY: framework-provided run loop mode constant.
        CFRunLoop::run_in_mode(
            unsafe { kCFRunLoopDefaultMode },
            Duration::from_millis(500),
            false,
        );
    }
    drop(guard);
    let seen = seen.lock().unwrap();
    assert!(seen.contains(&PowerEvent::Lock), "no lock event: {seen:?}");
    assert!(
        seen.contains(&PowerEvent::Unlock),
        "no unlock event: {seen:?}"
    );
}

/// Switch between a few apps for 60 s, then stay idle: prints each activation and the idle
/// seconds (owner checks no prompt appears and idle CPU stays flat).
#[cfg(target_os = "macos")]
fn owner_activity_live() {
    use std::time::{Duration, Instant};

    use core_foundation::runloop::{kCFRunLoopDefaultMode, CFRunLoop};

    let source = ifa_platform::default_activity();
    let guard = source
        .subscribe(Box::new(|a| {
            println!("front: {} ({})", a.name, a.bundle_id)
        }))
        .unwrap();
    println!("switch apps for 60 s…");
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        // SAFETY: framework-provided run loop mode constant.
        CFRunLoop::run_in_mode(
            unsafe { kCFRunLoopDefaultMode },
            Duration::from_secs(5),
            false,
        );
        println!("idle: {:.1} s", source.idle_seconds());
    }
    drop(guard);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let names: Vec<&str> = vec![
        "owner_quiet_probe_prints",
        #[cfg(target_os = "macos")]
        "owner_lock_unlock_events",
        #[cfg(target_os = "macos")]
        "owner_activity_live",
    ];
    if args.iter().any(|a| a == "--list") {
        for n in &names {
            println!("{n}: test");
        }
        return;
    }
    let run = args
        .iter()
        .any(|a| a == "--ignored" || a == "--include-ignored");
    let filters: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    for name in names {
        let selected = filters.is_empty() || filters.iter().any(|f| name.contains(f.as_str()));
        if !run || !selected {
            println!("test {name} ... ignored (owner check)");
            continue;
        }
        println!("test {name} ...");
        match name {
            "owner_quiet_probe_prints" => owner_quiet_probe_prints(),
            #[cfg(target_os = "macos")]
            "owner_lock_unlock_events" => owner_lock_unlock_events(),
            #[cfg(target_os = "macos")]
            "owner_activity_live" => owner_activity_live(),
            _ => unreachable!(),
        }
        println!("test {name} ... ok");
    }
}
