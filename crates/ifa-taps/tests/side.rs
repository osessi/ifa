//! Left/right side of a knock from the arrival-time difference between two channels.

mod synth;

use ifa_taps::{gcc_phat, RawRing, Side, SideError, SideEstimator, TapDetector, TapParams, FRAME};
use std::time::{Duration, Instant};
use synth::*;

const RATE: u32 = 48_000;
/// 20 ms at 48 kHz, the window the detector takes around a knock.
const WIN: usize = 960;
const MAX_LAG: usize = 16;

/// A 20 ms window starting 2 ms (±1 ms of onset jitter) before a knock delayed by `delay`
/// samples on channel 1.
fn knock_window(r: &mut Rng, delay: f64, snr_db: f64) -> (Vec<f32>, Vec<f32>) {
    let (a, b, t0) = stereo_knock(r, delay, snr_db, 2400);
    let start = ((t0 - 0.002 + r.range(-0.001, 0.001)) * SR_RAW) as usize;
    (
        a[start..start + WIN].to_vec(),
        b[start..start + WIN].to_vec(),
    )
}

/// Synthetic 20 dB SNR, two reflections per channel: about 97 % of knocks within ±1 sample.
#[test]
fn gcc_phat_finds_injected_delay() {
    let mut r = Rng::new(3);
    let trials = 50;
    let mut total = 0;
    for d in 3..=12 {
        for sign in [1, -1] {
            let delay = d * sign;
            let hits = (0..trials)
                .filter(|_| {
                    let (a, b) = knock_window(&mut r, delay as f64, 20.0);
                    gcc_phat(&a, &b, RATE, MAX_LAG).is_some_and(|(lag, _)| lag.abs_diff(delay) <= 1)
                })
                .count();
            assert!(
                hits >= trials * 90 / 100,
                "delay {delay}: {hits}/{trials} within ±1 sample"
            );
            total += hits;
        }
    }
    let cells = 10 * 2 * trials;
    assert!(
        total * 100 >= cells * 95,
        "{total}/{cells} within ±1 sample"
    );
}

#[test]
fn noise_only_returns_none() {
    let mut r = Rng::new(4);
    let found = (0..200)
        .filter(|_| {
            let (a, b) = (pink(WIN, 40.0, &mut r), pink(WIN, 40.0, &mut r));
            gcc_phat(&a, &b, RATE, MAX_LAG).is_some()
        })
        .count();
    assert_eq!(
        found, 0,
        "independent noise gave a delay {found} times out of 200"
    );
}

#[test]
fn small_lag_is_none() {
    let mut r = Rng::new(5);
    let est = SideEstimator::new(RATE, 1);
    for delay in [-2.0, -1.0, 0.0, 1.0, 2.0] {
        let (a, b) = knock_window(&mut r, delay, 30.0);
        assert!(
            gcc_phat(&a, &b, RATE, MAX_LAG).is_some(),
            "a clear knock has a peak"
        );
        assert_eq!(
            est.estimate(&a, &b),
            None,
            "delay {delay} is too small to tell"
        );
    }
}

#[test]
fn calibrated_sign_flips_sides() {
    let mut r = Rng::new(6);
    // Channel 1 late: the knock is nearer channel 0.
    let (a, b) = knock_window(&mut r, 6.0, 20.0);
    let lag = SideEstimator::new(RATE, 1)
        .lag(&a, &b)
        .expect("clear delay");
    assert!((5..=7).contains(&lag), "{lag}");
    let sign = SideEstimator::calibrate(&[lag, lag - 1, lag + 1]).unwrap();
    assert_eq!(sign, 1);
    assert_eq!(
        SideEstimator::new(RATE, sign).estimate(&a, &b),
        Some(Side::Left)
    );
    // Channel 0 is on the right: the owner's left knocks arrive late on channel 0.
    let sign = SideEstimator::calibrate(&[-5, -6, -4]).unwrap();
    assert_eq!(sign, -1);
    assert_eq!(
        SideEstimator::new(RATE, sign).estimate(&a, &b),
        Some(Side::Right)
    );

    assert_eq!(
        SideEstimator::calibrate(&[5, 6]),
        Err(SideError::TooFewKnocks)
    );
    assert_eq!(
        SideEstimator::calibrate(&[5, 1, 6]),
        Err(SideError::NoClearDelay)
    );
    assert_eq!(
        SideEstimator::calibrate(&[5, -6, 4]),
        Err(SideError::Inconsistent)
    );
}

#[test]
fn mono_device_has_no_ring() {
    assert!(RawRing::new(1, RATE).is_none());
    assert!(RawRing::new(0, RATE).is_none());
    let ring = RawRing::new(2, RATE).unwrap();
    assert_eq!(ring.rate(), RATE);
}

/// Writes `secs` of callbacks of 512 frames from `t0`: channel 0 = sample index, channel 1 = −index.
fn fill(ring: &RawRing, t0: Instant, secs: f64) {
    let n = (secs * SR_RAW) as usize;
    for start in (0..n).step_by(512) {
        let at = t0 + Duration::from_secs_f64(start as f64 / SR_RAW);
        let mut w = ring.writer(at).expect("uncontended");
        for i in start..(start + 512).min(n) {
            w.push(i as f32, -(i as f32));
        }
    }
}

#[test]
fn ring_keeps_last_250ms_two_channels() {
    let ring = RawRing::new(2, RATE).unwrap();
    let t0 = Instant::now();
    fill(&ring, t0, 0.5);
    let ms = |m: u64| t0 + Duration::from_millis(m);

    // 20 ms around 400 ms: samples 18 720..19 680.
    let ([a, b], rate) = ring.window(ms(400), 20).unwrap();
    assert_eq!(rate, RATE);
    assert_eq!(a.len(), 960);
    assert_eq!(a[0], 18_720.0);
    assert_eq!(a[959], 19_679.0);
    assert!(a.iter().zip(&b).all(|(x, y)| *x == -*y));

    // The oldest retained sample is 250 ms back from the last one written (500 ms).
    assert!(ring.window(ms(262), 20).is_some());
    assert!(
        ring.window(ms(255), 20).is_none(),
        "partly older than 250 ms"
    );
    assert!(ring.window(ms(100), 20).is_none(), "older than 250 ms");
    assert!(ring.window(ms(495), 20).is_none(), "not written yet");

    // A callback that does not follow on from the last one (samples lost while the reader held
    // the lock, dropped device data) breaks the timeline: the ring restarts rather than
    // stitching samples across the gap.
    fill(&ring, ms(520), 0.05);
    assert!(
        ring.window(ms(400), 20).is_none(),
        "samples before the gap are dropped"
    );
    let ([a, _], _) = ring.window(ms(545), 20).unwrap();
    assert_eq!(a[0], 720.0, "520 ms + 15 ms → sample 720 of the new run");
}

/// One knock per entry of `sides` (true = left), 300 ms apart from `t0` s. Renders the 16 kHz
/// mono stream for the detector and the 48 kHz two-channel stream for the ring.
fn add_sided_pattern(
    mono: &mut [f32],
    raw: &mut [Vec<f32>; 2],
    r: &mut Rng,
    t0: f64,
    sides: &[bool],
) {
    let imp = knock(r);
    for (k, &left) in sides.iter().enumerate() {
        let t = t0 + 0.3 * k as f64;
        let g = db_rms(75.0 + r.range(-2.0, 2.0));
        imp.render(mono, t, g);
        // 6 samples (125 µs) later on the far channel.
        let late = 6.0 / SR_RAW;
        let (t_a, t_b) = if left { (t, t + late) } else { (t + late, t) };
        imp.render_at(&mut raw[0], SR_RAW, t_a, g);
        imp.render_at(&mut raw[1], SR_RAW, t_b, g);
    }
}

/// Feeds the ring one 32 ms callback ahead of each frame, like the microphone does.
fn run_sided(
    det: &mut TapDetector,
    ring: &RawRing,
    mono: &[f32],
    raw: &[Vec<f32>; 2],
) -> Vec<(u8, Option<Side>)> {
    let base = Instant::now();
    let (frames, _) = mono.as_chunks::<FRAME>();
    let per = FRAME * 3;
    frames
        .iter()
        .enumerate()
        .filter_map(|(i, f)| {
            let at = frame_at(base, i);
            let mut w = ring.writer(at).unwrap();
            let span = i * per..(i + 1) * per;
            for (a, b) in raw[0][span.clone()].iter().zip(&raw[1][span]) {
                w.push(*a, *b);
            }
            drop(w);
            det.push_frame(f, at)
        })
        .map(|ev| (ev.count, ev.side))
        .collect()
}

#[test]
fn pattern_side_is_majority() {
    let mut r = Rng::new(8);
    let secs = 32.0;
    let mut mono = bed(secs, 40.0, &mut r);
    let n = (secs * SR_RAW) as usize;
    let mut raw = [pink(n, 40.0, &mut r), pink(n, 40.0, &mut r)];
    let (l, rt) = (true, false);
    let patterns: [&[bool]; 6] = [
        &[l, l, l],
        &[rt, rt],
        &[l, rt],
        &[l, l, rt],
        &[rt, l, rt],
        &[rt, rt, rt, rt],
    ];
    for (i, sides) in patterns.iter().enumerate() {
        add_sided_pattern(&mut mono, &mut raw, &mut r, 2.0 + 5.0 * i as f64, sides);
    }
    let ring = RawRing::new(2, RATE).unwrap();
    let mut det =
        TapDetector::new(TapParams::default()).with_side(SideEstimator::new(RATE, 1), ring.clone());
    let got = run_sided(&mut det, &ring, &mono, &raw);
    use Side::{Left, Right};
    assert_eq!(
        got,
        vec![
            (3, Some(Left)),
            (2, Some(Right)),
            (2, None), // tie
            (3, Some(Left)),
            (3, Some(Right)),
            (4, Some(Right)),
        ]
    );

    // Same audio, the other calibration: every side flips, the tie stays unknown.
    let ring = RawRing::new(2, RATE).unwrap();
    let mut det = TapDetector::new(TapParams::default())
        .with_side(SideEstimator::new(RATE, -1), ring.clone());
    let flipped: Vec<Option<Side>> = run_sided(&mut det, &ring, &mono, &raw)
        .into_iter()
        .map(|e| e.1)
        .collect();
    assert_eq!(
        flipped,
        vec![
            Some(Right),
            Some(Left),
            None,
            Some(Right),
            Some(Left),
            Some(Left)
        ]
    );
}

#[test]
fn pattern_side_is_none_when_a_knock_has_no_window() {
    let mut r = Rng::new(9);
    let mut mono = bed(8.0, 40.0, &mut r);
    let n = (8.0 * SR_RAW) as usize;
    let mut raw = [pink(n, 40.0, &mut r), pink(n, 40.0, &mut r)];
    add_sided_pattern(&mut mono, &mut raw, &mut r, 2.0, &[true, true, true]);
    // The ring is never written (the reader fell behind): no side, the count is still found.
    let ring = RawRing::new(2, RATE).unwrap();
    let mut det =
        TapDetector::new(TapParams::default()).with_side(SideEstimator::new(RATE, 1), ring);
    let base = Instant::now();
    let (frames, _) = mono.as_chunks::<FRAME>();
    let got: Vec<_> = frames
        .iter()
        .enumerate()
        .filter_map(|(i, f)| det.push_frame(f, frame_at(base, i)))
        .map(|ev| (ev.count, ev.side))
        .collect();
    assert_eq!(got, vec![(3, None)]);
}
