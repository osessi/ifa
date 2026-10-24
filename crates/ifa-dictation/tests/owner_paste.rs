//! Owner check on the real OS, run only with `--ignored`:
//! `cargo test -p ifa-dictation --test owner_paste -- --ignored`.
//!
//! Own runner (`harness = false`): on macOS the clipboard promise is served by the main
//! thread's run loop, so the main thread runs the paste, as the app's event loop does. Without
//! `--ignored` nothing runs. Needs Accessibility already granted to the terminal (the poster
//! refuses otherwise, without a prompt). The owner copies something first (an image, rich
//! text), clicks into a text field within 3 s, then checks the phrase landed and the clipboard
//! came back.

use std::time::Duration;

use ifa_dictation::paste::{PasteOpts, PasteQueue};

const PHRASE: &str = "Bonjour Awa, voilà le devis — à demain 👍";

fn owner_paste_into_frontmost_app() {
    println!("click into a text field: pasting in 3 s…");
    std::thread::sleep(Duration::from_secs(3));
    let outcome = PasteQueue::system().paste(PHRASE.to_string(), PasteOpts::default());
    println!("outcome: {outcome:?}");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let name = "owner_paste_into_frontmost_app";
    if args.iter().any(|a| a == "--list") {
        println!("{name}: test");
        return;
    }
    let run = args
        .iter()
        .any(|a| a == "--ignored" || a == "--include-ignored");
    let filters: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let selected = filters.is_empty() || filters.iter().any(|f| name.contains(f.as_str()));
    if !run || !selected {
        println!("test {name} ... ignored (owner check)");
        return;
    }
    println!("test {name} ...");
    owner_paste_into_frontmost_app();
    println!("test {name} ... ok");
}
