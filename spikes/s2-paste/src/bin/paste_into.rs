//! OWNER-RUN ONLY. Pastes into the frontmost app after a 3 s countdown and reports what
//! happened. Touches the real clipboard (restored) and sends ⌘V or typing to the app in front.
//! Refuses to run without Accessibility already granted (an untrusted post would prompt).
//!
//! paste_into <transient|promise|ax|type> [--settle MS] [--restore MS] [--text TEXT]
#[cfg(target_os = "macos")]
fn main() {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use ifa_screen::{
        default_event_poster, default_keyboard_layout, parse_shortcut, shortcut_plan, typing_plan,
        TypingPace,
    };
    use objc2_app_kit::NSPasteboard;
    use s2_paste_spike::mac::*;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let method = args.first().cloned().unwrap_or_else(|| "promise".into());
    let opt = |k: &str| {
        args.iter()
            .position(|a| a == k)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let settle = Duration::from_millis(opt("--settle").map_or(0, |v| v.parse().unwrap()));
    let restore_after = Duration::from_millis(opt("--restore").map_or(700, |v| v.parse().unwrap()));
    let text = opt("--text").unwrap_or_else(|| "Bonjour Awa, voilà le devis — à demain 👍".into());

    if !ax_trusted() {
        eprintln!("Accessibility not granted to this terminal: nothing sent (no prompt).");
        std::process::exit(2);
    }
    for n in (1..=3).rev() {
        eprintln!("{n}… click into the target field now");
        std::thread::sleep(Duration::from_secs(1));
    }
    let secure = secure_input_active();
    let focus = focus();
    println!(
        "secure input: {secure} (holder pid {:?})",
        secure_input_pid()
    );
    match &focus {
        Ok(f) => println!(
            "focus: pid {} role {:?} subrole {:?} secure_field {} takes_text {:?} value_settable {} selected_text_settable {}",
            f.pid, f.role, f.subrole, f.is_secure_field(), f.takes_text(), f.value_settable, f.selected_text_settable
        ),
        Err(e) => println!("focus: unreadable ({e:?})"),
    }
    if secure || focus.as_ref().is_ok_and(|f| f.is_secure_field()) {
        println!(
            "outcome: REFUSED (secure input / secure field): nothing pasted, clipboard untouched"
        );
        return;
    }

    let poster = default_event_poster();
    let send_cmd_v = || -> Result<(), String> {
        let layout = default_keyboard_layout().map_err(|e| e.to_string())?;
        let plan = shortcut_plan(&parse_shortcut("cmd+v").unwrap(), layout.as_ref())
            .map_err(|e| e.to_string())?;
        plan.iter()
            .try_for_each(|ev| poster.post(ev))
            .map_err(|e| e.to_string())
    };

    let pb = NSPasteboard::generalPasteboard();
    let t0 = Instant::now();
    match method.as_str() {
        "ax" => {
            let r = insert_selected_text(&text);
            println!(
                "outcome: AX insert {:?} in {:?} (check the field: inserted at the caret?)",
                r,
                t0.elapsed()
            );
            return;
        }
        "type" => {
            let plan = typing_plan(
                &text,
                TypingPace {
                    min_ms: 0,
                    max_ms: 0,
                },
                &mut fastrand::Rng::new(),
            )
            .unwrap();
            let r = plan.iter().try_for_each(|ev| poster.post(ev));
            println!(
                "outcome: typed {:?} in {:?}",
                r.map_err(|e| e.to_string()),
                t0.elapsed()
            );
            return;
        }
        _ => {}
    }

    let saved = snapshot(&pb);
    let summary = |s: &Snapshot| -> Vec<Vec<String>> {
        s.iter()
            .map(|i| i.iter().map(|(t, _)| t.clone()).collect())
            .collect()
    };
    println!(
        "clipboard before: {} items, {} bytes, types {:?} (read in {:?})",
        saved.len(),
        snapshot_bytes(&saved),
        summary(&saved),
        t0.elapsed()
    );

    let receipts = Arc::new(Receipts::default());
    let (cc, provider) = if method == "promise" {
        let (cc, p) = publish_promise(&pb, &text, receipts.clone());
        (cc, Some(p))
    } else {
        (publish_transient(&pb, &text), None)
    };
    pump_until(settle, || false);
    let injected = Instant::now();
    let sent = send_cmd_v();
    println!("⌘V sent: {sent:?}");

    if provider.is_some() {
        // Handy's rule: restore after 200 ms of quiet following the last read, 8 s at most.
        pump_until(Duration::from_secs(8), || {
            let at = receipts.at.lock().unwrap();
            receipts.lost.load(std::sync::atomic::Ordering::SeqCst)
                || at
                    .last()
                    .is_some_and(|l| *l >= injected && l.elapsed() >= Duration::from_millis(200))
        });
        let at = receipts.at.lock().unwrap().clone();
        let reads: Vec<u128> = at
            .iter()
            .filter(|t| **t >= injected)
            .map(|t| t.duration_since(injected).as_millis())
            .collect();
        println!(
            "reads after ⌘V (ms): {reads:?}{}",
            if reads.is_empty() {
                "  <- NO READ: paste did not reach the app"
            } else {
                ""
            }
        );
    } else {
        pump_until(restore_after, || false);
    }
    if pb.changeCount() != cc {
        println!("clipboard changed by someone else: left untouched");
    } else {
        restore(&pb, &saved);
        let back = snapshot(&pb) == saved;
        println!("clipboard restored: identical = {back}");
    }
    drop(provider);
    println!("total {:?}", t0.elapsed());
}

#[cfg(windows)]
fn main() {
    // OWNER-RUN ONLY: paste_into [--settle MS] [--restore MS] [--text TEXT]
    use std::time::Duration;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opt = |k: &str| {
        args.iter()
            .position(|a| a == k)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let settle = Duration::from_millis(opt("--settle").map_or(40, |v| v.parse().unwrap()));
    let restore = Duration::from_millis(opt("--restore").map_or(700, |v| v.parse().unwrap()));
    let text = opt("--text").unwrap_or_else(|| "Bonjour Awa, voilà le devis — à demain 👍".into());
    for n in (1..=3).rev() {
        eprintln!("{n}… click into the target field now");
        std::thread::sleep(Duration::from_secs(1));
    }
    match s2_paste_spike::win::paste(&text, settle, restore) {
        Ok(true) => println!("pasted, clipboard text restored"),
        Ok(false) => println!("pasted, clipboard changed meanwhile: left untouched"),
        Err(e) => println!("failed: {e}"),
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn main() {}
