//! Owner tests for step 5 tasks on the real system. `#[ignore]`: run only by
//! `cargo test -p ifa-screen --test owner_tasks -- --ignored`. Nothing here asks the system
//! for a permission.

use ifa_screen::{default_banner_watch, default_url_opener};

#[test]
#[ignore = "owner: opens https://example.com/ in the default browser"]
fn owner_open_url_default_browser() {
    if !cfg!(target_os = "macos") {
        return;
    }
    default_url_opener()
        .open("https://example.com/")
        .expect("the default browser opens example.com");
    println!("Check: example.com is open in the default browser, with no prompt.");
}

#[test]
#[ignore = "owner: send yourself a WhatsApp message within 60 s; Accessibility already granted"]
fn owner_banner_watch_reads_a_banner() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _guard = default_banner_watch()
        .start(
            Box::new(move |b| {
                let _ = tx.lock().unwrap().send(b);
            }),
            Box::new(|| println!("Notification Center ended")),
        )
        .expect("the banner watch starts (Accessibility already granted)");
    let b = rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("a banner within 60 s");
    let len = |t: &Option<String>| t.as_ref().map(|t| t.chars().count());
    println!(
        "Check the layout: app {:?}, title {:?} chars, subtitle {:?} chars, body {:?} chars.",
        b.app_name,
        len(&b.title),
        len(&b.subtitle),
        len(&b.body)
    );
}
