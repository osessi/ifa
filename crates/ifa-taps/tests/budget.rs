//! The detector runs on the voice engine thread for every frame: it must stay cheap
//! (≤ 30 µs per 32 ms frame, 0.1 % of one core) and never allocate.

mod synth;

use ifa_taps::{ClapDetector, RawRing, SideEstimator, TapDetector, TapParams, FRAME};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::{Duration, Instant};
use synth::*;

/// Counts the current thread's allocations (same idea as ifa-voice's test allocator).
struct Counting;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.with(|n| n.set(n.get() + 1));
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// 10 000 frames (320 s) over noise: typing for the first 160 s, then a knock pattern every 5 s.
fn audio() -> Vec<f32> {
    let mut r = Rng::new(99);
    let mut buf = bed(10_000.0 * FRAME as f64 / SR, 40.0, &mut r);
    add_typing(&mut buf[..(160.0 * SR) as usize], &mut r);
    for i in 0..31 {
        add_pattern(
            &mut buf,
            &mut r,
            164.0 + 5.0 * i as f64,
            2 + i % 3,
            0.3,
            75.0,
        );
    }
    clip(&mut buf);
    buf
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "timing is only meaningful in release: --release --test budget"
)]
fn push_frame_under_30us() {
    let buf = audio();
    let (frames, _) = buf.as_chunks::<FRAME>();
    let mut det = TapDetector::new(TapParams::default());
    let base = Instant::now();
    let start = Instant::now();
    let events = frames
        .iter()
        .enumerate()
        .filter(|(i, f)| det.push_frame(f, frame_at(base, *i)).is_some())
        .count();
    let per_frame_us = start.elapsed().as_secs_f64() * 1e6 / frames.len() as f64;
    eprintln!(
        "push_frame: {per_frame_us:.2} µs per frame over {} frames, {events} events",
        frames.len()
    );
    assert!(events > 0, "the bench audio must exercise the knock path");
    assert!(per_frame_us <= 30.0, "{per_frame_us:.2} µs per frame");
}

#[test]
fn push_frame_does_not_allocate() {
    let buf = audio();
    let (frames, _) = buf.as_chunks::<FRAME>();
    let mut det = TapDetector::new(TapParams::default());
    let base = Instant::now();
    let mut events = 0;
    let before = ALLOCS.with(Cell::get);
    for (i, f) in frames.iter().enumerate() {
        events += det.push_frame(f, frame_at(base, i)).is_some() as usize;
    }
    det.reset();
    det.set_sensitivity(0.8);
    let allocs = ALLOCS.with(Cell::get) - before;
    assert!(events > 0, "the audio must exercise the knock path");
    assert_eq!(
        allocs, 0,
        "allocations during push_frame / reset / set_sensitivity"
    );
}

/// The clap detector runs next to the knock one, under the same rules: cheap, no allocation.
#[test]
fn clap_push_frame_cheap_and_without_allocation() {
    let mut buf = audio();
    let mut r = Rng::new(98);
    for i in 0..20 {
        let t = 4.0 + 8.0 * i as f64;
        add_clap(&mut buf, &mut r, t, 82.0);
        add_clap(&mut buf, &mut r, t + 0.3, 82.0);
    }
    clip(&mut buf);
    let (frames, _) = buf.as_chunks::<FRAME>();
    let mut det = ClapDetector::new();
    let base = Instant::now();
    let before = ALLOCS.with(Cell::get);
    let start = Instant::now();
    let events = frames
        .iter()
        .enumerate()
        .filter(|(i, f)| det.push_frame(f, frame_at(base, *i)).is_some())
        .count();
    let per_frame_us = start.elapsed().as_secs_f64() * 1e6 / frames.len() as f64;
    det.reset();
    assert_eq!(
        ALLOCS.with(Cell::get) - before,
        0,
        "allocations in the clap detector"
    );
    assert!(events > 0, "the audio must exercise the clap path");
    if !cfg!(debug_assertions) {
        assert!(per_frame_us <= 30.0, "{per_frame_us:.2} µs per frame");
    }
}

/// The microphone callback writes the raw two-channel ring: it must never allocate.
#[test]
fn ring_callback_does_not_allocate() {
    let ring = RawRing::new(2, 48_000).unwrap();
    let t0 = Instant::now();
    let callback = |k: usize| {
        let at = t0 + Duration::from_secs_f64((k * 512) as f64 / 48_000.0);
        let mut w = ring.writer(at).unwrap();
        for i in 0..512 {
            w.push(i as f32, -(i as f32));
        }
    };
    callback(0); // the first lock may set up the mutex
    let before = ALLOCS.with(Cell::get);
    (1..200).for_each(callback);
    assert_eq!(
        ALLOCS.with(Cell::get) - before,
        0,
        "allocations in the ring callback"
    );
    assert!(ring.window(t0 + Duration::from_millis(2_000), 20).is_some());
}

/// The side costs one GCC-PHAT per knock (not per frame), on a 24 ms window at 48 kHz.
#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "timing is only meaningful in release: --release --test budget"
)]
fn side_estimate_under_1ms_per_knock() {
    let mut r = Rng::new(5);
    let n = 1152;
    let (mut a, mut b) = (pink(n, 40.0, &mut r), pink(n, 40.0, &mut r));
    let imp = knock(&mut r);
    imp.render_at(&mut a, SR_RAW, 0.004, 0.1);
    imp.render_at(&mut b, SR_RAW, 0.004 + 6.0 / SR_RAW, 0.1);
    let est = SideEstimator::new(48_000, 1);
    let start = Instant::now();
    let runs = 200;
    for _ in 0..runs {
        assert!(std::hint::black_box(est.estimate(&a, &b)).is_some());
    }
    let us = start.elapsed().as_secs_f64() * 1e6 / runs as f64;
    eprintln!("side estimate: {us:.0} µs per knock");
    assert!(us <= 1000.0, "{us:.0} µs per knock");
}
