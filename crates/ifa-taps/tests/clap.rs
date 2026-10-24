mod synth;

use ifa_taps::{ClapDetector, TapDetector, TapEvent, TapKind, TapParams, FRAME};
use std::time::Instant;
use synth::*;

fn claps(buf: &[f32]) -> Vec<(f64, TapEvent)> {
    let mut det = ClapDetector::new();
    let base = Instant::now();
    let (frames, _) = buf.as_chunks::<FRAME>();
    frames
        .iter()
        .enumerate()
        .filter_map(|(i, f)| det.push_frame(f, frame_at(base, i)))
        .map(|ev| (ev.at.duration_since(base).as_secs_f64(), ev))
        .collect()
}

/// Ten double claps, 5 s apart, at 80 ± 6 dB over a 40 dB bed. Returns the second claps' times.
fn doubles(seed: u64) -> (Vec<f32>, Vec<f64>) {
    let mut r = Rng::new(seed);
    let mut buf = bed(52.0, 40.0, &mut r);
    let seconds = (0..10)
        .map(|i| {
            let t = 2.0 + 5.0 * i as f64;
            let gap = r.range(0.18, 0.55);
            let db = 80.0 + r.range(-6.0, 6.0);
            let (a, b) = (db + r.range(-2.0, 2.0), db + r.range(-2.0, 2.0));
            add_clap(&mut buf, &mut r, t, a);
            add_clap(&mut buf, &mut r, t + gap, b);
            t + gap
        })
        .collect();
    clip(&mut buf);
    (buf, seconds)
}

#[test]
fn double_clap_detected() {
    let (buf, seconds) = doubles(1);
    let evs = claps(&buf);
    assert_eq!(evs.len(), seconds.len(), "{evs:?}");
    for ((t, ev), second) in evs.iter().zip(&seconds) {
        assert!(
            *t > *second && *t < second + 1.0,
            "event at {t} s, second clap at {second} s"
        );
        assert_eq!((ev.count, ev.kind, ev.side), (2, TapKind::Clap, None));
        assert!(ev.confidence > 0.0 && ev.confidence <= 1.0);
    }
    // The knock detector does not take claps for knocks.
    let mut det = TapDetector::new(TapParams::default());
    let base = Instant::now();
    let (frames, _) = buf.as_chunks::<FRAME>();
    let knocks = frames
        .iter()
        .enumerate()
        .filter(|(i, f)| det.push_frame(f, frame_at(base, *i)).is_some())
        .count();
    assert_eq!(knocks, 0);
}

#[test]
fn single_clap_ignored() {
    let mut r = Rng::new(2);
    let mut buf = bed(30.0, 40.0, &mut r);
    for i in 0..5 {
        add_clap(&mut buf, &mut r, 2.0 + 5.0 * i as f64, 82.0);
    }
    clip(&mut buf);
    assert!(claps(&buf).is_empty());
}

#[test]
fn applause_and_slow_claps_ignored() {
    let mut r = Rng::new(3);
    let mut buf = bed(40.0, 40.0, &mut r);
    // Four claps in a row (applause), then two claps 1 s apart (too slow), then two 100 ms apart.
    for k in 0..4 {
        add_clap(&mut buf, &mut r, 2.0 + 0.3 * k as f64, 82.0);
    }
    add_clap(&mut buf, &mut r, 10.0, 82.0);
    add_clap(&mut buf, &mut r, 11.0, 82.0);
    add_clap(&mut buf, &mut r, 20.0, 82.0);
    add_clap(&mut buf, &mut r, 20.1, 82.0);
    clip(&mut buf);
    assert!(claps(&buf).is_empty(), "{:?}", claps(&buf));
}

#[test]
fn speech_plosives_not_claps() {
    let mut r = Rng::new(13);
    let mut buf = bed(600.0, 40.0, &mut r);
    add_speech(&mut buf, &mut r);
    clip(&mut buf);
    let evs: Vec<f64> = claps(&buf).iter().map(|e| e.0).collect();
    assert!(evs.is_empty(), "false claps at (s): {evs:?}");
}

#[test]
fn knocks_typing_and_drums_not_claps() {
    let mut r = Rng::new(14);
    let mut buf = bed(600.0, 40.0, &mut r);
    add_typing(&mut buf, &mut r);
    for i in 0..60 {
        add_pattern(&mut buf, &mut r, 5.0 + 9.0 * i as f64, 2, 0.3, 78.0);
    }
    clip(&mut buf);
    assert!(claps(&buf).is_empty(), "knocks or typing");
    let mut buf = bed(600.0, 40.0, &mut r);
    add_drums(&mut buf, &mut r);
    clip(&mut buf);
    let evs: Vec<f64> = claps(&buf).iter().map(|e| e.0).collect();
    assert!(evs.is_empty(), "drums at (s): {evs:?}");
}
