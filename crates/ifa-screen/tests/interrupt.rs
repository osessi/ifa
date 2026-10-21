//! Interruption par l'utilisateur : détecteur pur (souris réelle contre
//! événements synthétiques), drapeau d'annulation partagé et faux de
//! l'écoute. Aucune écoute réelle (voir `owner_interrupt.rs`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use ifa_screen::fakes::FakeActivityWatch;
use ifa_screen::{
    ActivityWatch, CancelFlag, InterruptConfig, InterruptDetector, ObservedEvent, ObservedKind,
    Point,
};

fn ev(kind: ObservedKind, x: f64, y: f64, synthetic: bool, t_ms: u64) -> ObservedEvent {
    ObservedEvent {
        kind,
        at: Point { x, y },
        synthetic,
        t_ms,
    }
}

fn real_move(x: f64, y: f64, t_ms: u64) -> ObservedEvent {
    ev(ObservedKind::Moved, x, y, false, t_ms)
}

fn detector() -> InterruptDetector {
    InterruptDetector::new(InterruptConfig::default())
}

#[test]
fn config_defaults_match_plan() {
    let cfg = InterruptConfig::default();
    assert_eq!(cfg.min_move_pts, 6.0);
    assert_eq!(cfg.window_ms, 300);
}

#[test]
fn synthetic_moves_ignored() {
    let mut d = detector();
    for i in 0..100u32 {
        let x = 100.0 + 50.0 * f64::from(i);
        for kind in [
            ObservedKind::Moved,
            ObservedKind::Dragged,
            ObservedKind::Down,
            ObservedKind::Scrolled,
        ] {
            let e = ev(kind, x, 200.0, true, u64::from(i));
            assert!(!d.observe(&e), "événement synthétique compté : {e:?}");
        }
    }
}

#[test]
fn small_jitter_ignored() {
    let mut d = detector();
    assert!(!d.observe(&real_move(100.0, 100.0, 0)));
    assert!(!d.observe(&real_move(103.0, 100.0, 50)));
    // Aller-retour de 3 points : 6 points parcourus, mais sur 300 ms ou plus.
    assert!(!d.observe(&real_move(100.0, 100.0, 400)));
}

#[test]
fn real_move_interrupts() {
    let mut d = detector();
    assert!(!d.observe(&real_move(100.0, 100.0, 0)));
    assert!(!d.observe(&real_move(104.0, 100.0, 100)));
    assert!(d.observe(&real_move(104.0, 103.0, 200)));

    // Mêmes déplacements espacés de 400 ms : jamais 6 points en 300 ms.
    let mut d = detector();
    assert!(!d.observe(&real_move(100.0, 100.0, 0)));
    assert!(!d.observe(&real_move(104.0, 100.0, 400)));
    assert!(!d.observe(&real_move(104.0, 103.0, 800)));
}

#[test]
fn real_drag_counts_as_movement() {
    let mut d = detector();
    assert!(!d.observe(&ev(ObservedKind::Dragged, 0.0, 0.0, false, 0)));
    assert!(d.observe(&ev(ObservedKind::Dragged, 10.0, 0.0, false, 10)));
}

#[test]
fn synthetic_jump_not_counted_in_next_real_move() {
    // L'agent déplace le pointeur de 400 points ; l'utilisateur effleure
    // ensuite la souris de 2 points : seul ce dernier déplacement compte.
    let mut d = detector();
    assert!(!d.observe(&real_move(100.0, 100.0, 0)));
    assert!(!d.observe(&ev(ObservedKind::Moved, 500.0, 100.0, true, 10)));
    assert!(!d.observe(&real_move(502.0, 100.0, 20)));
}

#[test]
fn real_click_interrupts_immediately() {
    let mut d = detector();
    assert!(d.observe(&ev(ObservedKind::Down, 10.0, 10.0, false, 0)));
}

#[test]
fn real_scroll_interrupts_immediately() {
    let mut d = detector();
    assert!(d.observe(&ev(ObservedKind::Scrolled, 10.0, 10.0, false, 0)));
}

#[test]
fn non_finite_positions_are_not_counted() {
    let mut d = detector();
    assert!(!d.observe(&real_move(0.0, 0.0, 0)));
    assert!(!d.observe(&real_move(f64::NAN, 0.0, 10)));
    assert!(!d.observe(&real_move(f64::INFINITY, 0.0, 20)));
    assert!(!d.observe(&real_move(1.0, 0.0, 30)));
}

#[test]
fn cancel_flag_shared_between_clones() {
    let a = CancelFlag::new();
    let b = a.clone();
    assert!(!a.is_cancelled() && !b.is_cancelled());
    b.cancel();
    assert!(a.is_cancelled() && b.is_cancelled());
    assert!(!CancelFlag::default().is_cancelled());
}

#[test]
fn fake_watch_calls_back_until_guard_dropped() {
    let watch = FakeActivityWatch::new();
    assert!(!watch.is_watching());
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let flag = CancelFlag::new();
    let cancel = flag.clone();
    let guard = watch
        .start(Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            cancel.cancel();
        }))
        .unwrap();
    assert!(watch.is_watching());
    watch.interrupt();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(flag.is_cancelled());

    drop(guard);
    assert!(!watch.is_watching());
    watch.interrupt();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn watch_is_object_safe_and_shareable() {
    fn assert_send_sync<T: Send + Sync + ?Sized>() {}
    assert_send_sync::<dyn ActivityWatch>();
    assert_send_sync::<CancelFlag>();
}
