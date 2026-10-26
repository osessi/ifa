mod synth;

use ifa_taps::{
    matches, Side, SideRule, TapDetector, TapEvent, TapKind, TapParams, TapPattern, FRAME,
};
use std::time::Instant;
use synth::*;

/// Runs `buf` through `det`; returns each event with its time in seconds from the start.
fn run(det: &mut TapDetector, buf: &[f32]) -> Vec<(f64, TapEvent)> {
    let base = Instant::now();
    let (frames, _) = buf.as_chunks::<FRAME>();
    frames
        .iter()
        .enumerate()
        .filter_map(|(i, f)| det.push_frame(f, frame_at(base, i)))
        .map(|ev| (ev.at.duration_since(base).as_secs_f64(), ev))
        .collect()
}

fn detect(buf: &[f32]) -> Vec<(f64, TapEvent)> {
    run(&mut TapDetector::new(TapParams::default()), buf)
}

/// Ten patterns of `count` knocks, 5 s apart, at 75 ± 6 dB over a 40 dB bed.
/// Returns the audio and the time of each pattern's last knock.
fn patterns(count: u32, seed: u64) -> (Vec<f32>, Vec<f64>) {
    let mut r = Rng::new(seed);
    let mut buf = bed(52.0, 40.0, &mut r);
    let lasts = (0..10)
        .map(|i| {
            let (gap, db) = (r.range(0.12, 0.45), 75.0 + r.range(-6.0, 6.0));
            add_pattern(&mut buf, &mut r, 2.0 + 5.0 * i as f64, count, gap, db)
        })
        .collect();
    clip(&mut buf);
    (buf, lasts)
}

fn assert_found(count: u32, seed: u64) {
    let (buf, lasts) = patterns(count, seed);
    let evs = detect(&buf);
    let counts: Vec<u8> = evs.iter().map(|e| e.1.count).collect();
    assert_eq!(
        counts,
        vec![count as u8; lasts.len()],
        "patterns of {count}"
    );
    for ((t, ev), last) in evs.iter().zip(&lasts) {
        assert!(
            *t > *last && *t < last + 1.0,
            "event at {t} s for a pattern ending at {last} s"
        );
        assert_eq!(ev.side, None);
        assert!((0.0..=1.0).contains(&ev.confidence) && ev.confidence > 0.0);
    }
}

#[test]
fn two_knocks_detected() {
    assert_found(2, 1);
}

#[test]
fn stats_count_what_was_heard() {
    let (buf, lasts) = patterns(3, 7);
    let mut det = TapDetector::new(TapParams::default());
    let evs = run(&mut det, &buf);
    let stats = det.take_stats();
    assert_eq!(stats.frames, (buf.len() / FRAME) as u64);
    assert_eq!(stats.patterns as usize, evs.len());
    assert!(stats.knocks as usize >= 3 * lasts.len());
    assert!(stats.best_margin > 0.0 && stats.best_margin <= 1.0);
    // Counted again from zero.
    assert_eq!(det.take_stats().frames, 0);
}

#[test]
fn three_and_four_knocks_detected() {
    assert_found(3, 2);
    assert_found(4, 3);
}

#[test]
fn single_knock_ignored() {
    let (buf, _) = patterns(1, 4);
    assert!(detect(&buf).is_empty());
}

/// Background-only audio over a 40 dB bed must never produce a pattern.
fn assert_no_pattern(minutes: f64, seed: u64, add: impl Fn(&mut [f32], &mut Rng)) {
    let mut r = Rng::new(seed);
    let mut buf = bed(minutes * 60.0, 40.0, &mut r);
    add(&mut buf, &mut r);
    clip(&mut buf);
    let evs: Vec<(f64, u8)> = detect(&buf).iter().map(|(t, e)| (*t, e.count)).collect();
    assert!(evs.is_empty(), "false patterns (s, count): {evs:?}");
}

#[test]
fn typing_burst_not_a_pattern() {
    assert_no_pattern(10.0, 10, add_typing);
}

#[test]
fn drum_loop_not_a_pattern() {
    assert_no_pattern(10.0, 11, add_drums);
}

#[test]
fn single_slam_not_a_pattern() {
    // About 150 slams, 30 % of them with a latch bounce.
    assert_no_pattern(15.0, 12, |b, r| add_slams(b, r, 6.0));
}

#[test]
fn speech_bursts_not_a_pattern() {
    assert_no_pattern(10.0, 13, add_speech);
}

#[test]
fn pattern_emitted_within_end_timeout() {
    let end_s = TapParams::default().end_ms as f64 / 1000.0;
    let frame_s = FRAME as f64 / 16_000.0;
    for count in 2..=4 {
        let (buf, lasts) = patterns(count, 20 + count as u64);
        let evs = detect(&buf);
        assert_eq!(evs.len(), lasts.len());
        for ((t, _), last) in evs.iter().zip(&lasts) {
            assert!(
                *t <= last + end_s + frame_s,
                "event at {t} s, last knock at {last} s"
            );
        }
    }
}

#[test]
fn gap_too_long_splits_patterns() {
    let mut r = Rng::new(30);
    let mut buf = bed(6.0, 40.0, &mut r);
    let last = add_pattern(&mut buf, &mut r, 1.0, 2, 0.25, 75.0);
    add_pattern(&mut buf, &mut r, last + 1.0, 2, 0.25, 75.0);
    let counts: Vec<u8> = detect(&buf).iter().map(|e| e.1.count).collect();
    assert_eq!(counts, vec![2, 2]);
}

#[test]
fn sensitivity_low_ignores_soft_knocks() {
    // Soft knocks: 47 dB over the 40 dB bed.
    let mut r = Rng::new(40);
    let mut buf = bed(26.0, 40.0, &mut r);
    for i in 0..5 {
        add_pattern(&mut buf, &mut r, 2.0 + 5.0 * i as f64, 2, 0.3, 47.0);
    }
    let heard = |s| {
        let mut det = TapDetector::new(TapParams::default());
        det.set_sensitivity(s);
        run(&mut det, &buf).len()
    };
    assert_eq!(heard(1.0), 5, "high sensitivity hears soft knocks");
    assert_eq!(heard(0.0), 0, "low sensitivity ignores them");
}

#[test]
fn reset_drops_partial_group() {
    let mut r = Rng::new(50);
    let mut buf = bed(4.0, 40.0, &mut r);
    add_pattern(&mut buf, &mut r, 1.0, 2, 0.3, 75.0);
    let (frames, _) = buf.as_chunks::<FRAME>();
    let base = Instant::now();
    // Reset between the two knocks (after frame 40 = 1.28 s).
    for (reset, expected) in [(false, 1), (true, 0)] {
        let mut det = TapDetector::new(TapParams::default());
        let mut n = 0;
        for (i, f) in frames.iter().enumerate() {
            if reset && i == 40 {
                det.reset();
            }
            n += det.push_frame(f, frame_at(base, i)).is_some() as usize;
        }
        assert_eq!(n, expected, "reset = {reset}");
    }
}

#[test]
fn matches_side_rules() {
    let ev = |count, side| TapEvent {
        count,
        side,
        at: Instant::now(),
        confidence: 1.0,
        kind: TapKind::Knock,
    };
    let pat = |count, side| TapPattern {
        count,
        side,
        kind: TapKind::Knock,
    };
    assert!(matches(&pat(2, SideRule::Any), &ev(2, None)));
    assert!(matches(&pat(2, SideRule::Any), &ev(2, Some(Side::Left))));
    assert!(matches(&pat(3, SideRule::Any), &ev(3, Some(Side::Right))));
    assert!(!matches(&pat(2, SideRule::Any), &ev(3, None)));
    assert!(matches(&pat(2, SideRule::Left), &ev(2, Some(Side::Left))));
    assert!(!matches(&pat(2, SideRule::Left), &ev(2, Some(Side::Right))));
    assert!(!matches(&pat(2, SideRule::Left), &ev(2, None)));
    assert!(matches(&pat(4, SideRule::Right), &ev(4, Some(Side::Right))));
    assert!(!matches(&pat(4, SideRule::Right), &ev(4, None)));
    assert!(!matches(
        &pat(4, SideRule::Right),
        &ev(3, Some(Side::Right))
    ));
    // Two claps are not two knocks.
    let clap = TapEvent {
        kind: TapKind::Clap,
        ..ev(2, None)
    };
    assert!(!matches(&pat(2, SideRule::Any), &clap));
    let clap_pat = TapPattern {
        kind: TapKind::Clap,
        ..pat(2, SideRule::Any)
    };
    assert!(matches(&clap_pat, &clap));
    assert!(!matches(&clap_pat, &ev(2, None)));
}
