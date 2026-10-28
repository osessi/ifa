mod synth;

use ifa_taps::{KnockFilter, OnsetFeatures, TapDetector, TapParams, FRAME, MAX_DECAY_MS};
use std::time::Instant;
use synth::*;

fn counts(buf: &[f32], sensitivity: f32) -> Vec<(u8, f32)> {
    let mut det = TapDetector::new(TapParams {
        sensitivity,
        ..TapParams::default()
    });
    let base = Instant::now();
    let (frames, _) = buf.as_chunks::<FRAME>();
    frames
        .iter()
        .enumerate()
        .filter_map(|(i, f)| det.push_frame(f, frame_at(base, i)))
        .map(|e| (e.count, e.confidence))
        .collect()
}

#[test]
fn door_slam_rejected_by_filter() {
    let f = KnockFilter::new(0.5);
    // A slam rings long.
    let slam = OnsetFeatures {
        peak_db: -10.0,
        decay_ms: MAX_DECAY_MS + 200.0,
    };
    assert!(!f.accept(&slam));
    // Through the detector: slams with a latch bounce, loud, never a pattern.
    let mut r = Rng::new(12);
    let mut buf = bed(120.0, 40.0, &mut r);
    add_slams(&mut buf, &mut r, 4.0);
    clip(&mut buf);
    assert_eq!(counts(&buf, 1.0), []);
}

#[test]
fn bounces_of_an_object_set_down_not_a_pattern() {
    // A cup set down: one weak bounce soon after; a dropped object: weaker and sooner each time.
    for (n, seed, drop_db, gap_s) in [(2, 1, 12.0, 0.16), (3, 2, 6.0, 0.27), (4, 3, 6.0, 0.27)] {
        let mut r = Rng::new(60 + seed);
        let mut buf = bed(32.0, 40.0, &mut r);
        for i in 0..6 {
            add_bounces(
                &mut buf,
                &mut r,
                2.0 + 5.0 * i as f64,
                n,
                80.0,
                drop_db,
                gap_s,
            );
        }
        clip(&mut buf);
        assert_eq!(counts(&buf, 0.5), [], "{n} bounces");
    }
}

#[test]
fn knock_still_accepted_by_filter() {
    let f = KnockFilter::new(0.5);
    let knock = OnsetFeatures {
        peak_db: -25.0,
        decay_ms: 40.0,
    };
    assert!(f.accept(&knock));
    // Even knocks, steady rhythm.
    let t = [0.0, 300.0, 610.0];
    assert!(f.accept_group(&t, &[-25.0, -26.5, -24.0], 0.9));
    // A knock pattern slowing down while getting softer is still knocks.
    assert!(f.accept_group(&t, &[-22.0, -26.0, -30.0], 0.9));
    // Through the detector: knock patterns at 75 ± 6 dB are all found.
    let mut r = Rng::new(7);
    let mut buf = bed(52.0, 40.0, &mut r);
    for i in 0..10 {
        let db = 75.0 + r.range(-6.0, 6.0);
        add_pattern(&mut buf, &mut r, 2.0 + 5.0 * i as f64, 2 + i % 3, 0.3, db);
    }
    clip(&mut buf);
    let found: Vec<u8> = counts(&buf, 0.5).iter().map(|c| c.0).collect();
    assert_eq!(found, [2, 3, 4, 2, 3, 4, 2, 3, 4, 2]);
}

/// Owner session: two knocks heard at confidence 0.87 fired; a three-knock pattern at 0.14 must not.
#[test]
fn low_confidence_pattern_dropped() {
    let t = [0.0, 300.0, 600.0];
    let db = [-30.0, -30.0, -30.0];
    let default = KnockFilter::new(TapParams::default().sensitivity);
    assert!(!default.accept_group(&t, &db, 0.14));
    assert!(default.accept_group(&t[..2], &db[..2], 0.87));
    // The highest sensitivity takes soft knocks, never noise; the lowest wants clear ones.
    assert!(KnockFilter::new(1.0).accept_group(&t, &db, 0.26));
    assert!(!KnockFilter::new(1.0).accept_group(&t, &db, 0.14));
    assert!(!KnockFilter::new(0.0).accept_group(&t, &db, 0.6));
    assert!(KnockFilter::new(0.0).accept_group(&t, &db, 0.66));
}

/// Owner log, 2026-10-27: typing and desk noise fired at 0.25-0.37 (each opened a window that
/// heard nothing); real knocks were 0.6-0.8.
#[test]
fn desk_noise_never_fires_at_the_default() {
    let t = [0.0, 300.0, 600.0];
    let db = [-30.0, -30.0, -30.0];
    let default = KnockFilter::new(TapParams::default().sensitivity);
    for noise in [0.25, 0.29, 0.31, 0.32, 0.37] {
        assert!(!default.accept_group(&t, &db, noise), "{noise}");
    }
    for knock in [0.6, 0.64, 0.79, 0.8] {
        assert!(default.accept_group(&t, &db, knock), "{knock}");
    }
    // Out-of-range sensitivities are clamped to 0..1.
    assert_eq!(KnockFilter::new(-3.0), KnockFilter::new(0.0));
    assert_eq!(KnockFilter::new(7.0), KnockFilter::new(1.0));
}
