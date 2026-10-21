//! The detector runs on the voice engine thread for every frame: it must stay cheap
//! (≤ 30 µs per 32 ms frame, 0.1 % of one core) and never allocate.

mod synth;

use ifa_taps::{TapDetector, TapParams, FRAME};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Instant;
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
