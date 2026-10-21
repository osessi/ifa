//! Owner measurements on the bench pages (`node bench/screen/serve.mjs`). `#[ignore]`: run only
//! by `cargo test -p ifa-screen --test owner_bench -- --ignored --nocapture`. Without
//! Accessibility or Screen Recording it stops without asking the system (no prompt).
//!
//! Open a bench page in the browser (scroll.html for the settle and change-area figures,
//! canvas.html for the point check), bring it to the front, then run within 5 s.

use std::time::{Duration, Instant};

use ifa_screen::{
    default_permissions, default_screen, ActionRisk, MouseButton, ObserveRequest, PermissionState,
    PrivacyRules, ScreenAction, ScreenSession, Target,
};

fn median(mut v: Vec<u128>) -> u128 {
    v.sort_unstable();
    v[v.len() / 2]
}

#[test]
#[ignore = "owner: measures observe, tree-only observe, settle and change areas on the frontmost bench page"]
fn owner_bench_page_costs() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let status = default_permissions().status();
    if status.accessibility != PermissionState::Granted
        || status.screen_recording != PermissionState::Granted
    {
        println!("Accessibility or Screen Recording not granted: nothing done.");
        return;
    }
    std::thread::sleep(Duration::from_secs(5));
    let mut session = ScreenSession::start(
        default_screen(),
        PrivacyRules::new(std::process::id() as i32),
        Box::new(|| println!("interrupted by the user")),
    )
    .expect("session");

    // Full observation (image + tree), then tree only (what follows a credential fill).
    let mut full = Vec::new();
    let mut obs = None;
    for _ in 0..5 {
        let t = Instant::now();
        obs = Some(session.observe(ObserveRequest::default()).expect("observe"));
        full.push(t.elapsed().as_millis());
    }
    let obs = obs.expect("observation");
    let mut tree_only = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        session
            .observe(ObserveRequest {
                image: false,
                ..ObserveRequest::default()
            })
            .expect("tree-only observe");
        tree_only.push(t.elapsed().as_millis());
    }
    println!(
        "{} — {:?}: {} nodes (truncated {}), jpeg {} bytes",
        obs.app.name,
        obs.url,
        obs.ax.as_ref().map_or(0, |a| a.nodes.len()),
        obs.ax.as_ref().is_some_and(|a| a.truncated),
        obs.image.as_ref().map_or(0, |i| i.jpeg.len()),
    );
    println!(
        "observe p50 {} ms, tree-only observe p50 {} ms",
        median(full),
        median(tree_only)
    );

    // A point far from any node (canvas.html: the drawn button) must fail closed.
    if let Some(img) = &obs.image {
        let point = ScreenAction::Click {
            target: Target::Point {
                x: f64::from(img.width) / 2.0,
                y: f64::from(img.height) / 2.0,
            },
            button: MouseButton::Left,
            count: 1,
        };
        match session.classify(obs.snapshot_id, &point) {
            Ok((risk, reason, target)) => println!(
                "centre click: {risk:?} / {} (node {:?})",
                reason.code,
                target.map(|n| n.role)
            ),
            Err(e) => println!("centre click refused: {e}"),
        }
    }

    // Scroll down and back: settle time and changed areas (thresholds of Task 5).
    for dy in [5, -5] {
        let obs = session.observe(ObserveRequest::default()).expect("observe");
        let scroll = ScreenAction::Scroll {
            target: None,
            dx: 0,
            dy,
        };
        let t = Instant::now();
        let out = session
            .act(obs.snapshot_id, &scroll, ActionRisk::Navigate)
            .expect("scroll");
        println!(
            "scroll {dy}: {} ms total, settled {} ms, global {:.3}, local {:?}, changed {}",
            t.elapsed().as_millis(),
            out.settled_ms,
            out.change.global_ratio,
            out.change.local_ratio,
            out.change.changed
        );
    }
    session.end();
}
