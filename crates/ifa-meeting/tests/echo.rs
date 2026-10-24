//! Echo filter on synthetic speech: the others leak into the mic 15 dB down, 60 ms late.

use ifa_meeting::EchoFilter;

const RATE: usize = 16_000;

/// Irregular syllables: each 100 ms block is on or off, from a hash (no period, so the
/// lag search has one answer).
fn block_on(b: usize, seed: u32) -> bool {
    (b as u32 ^ seed).wrapping_mul(2_654_435_761) >> 30 != 0
}

/// Noise bursts shaped like syllables.
fn speech(seconds: f64, amp: f32, seed: u32) -> Vec<f32> {
    let mut x = seed.max(1);
    (0..(seconds * RATE as f64) as usize)
        .map(|i| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let b = i * 10 / RATE;
            if block_on(b, seed) {
                // Syllables vary in loudness, as speech does.
                let loud =
                    0.3 + 0.7 * ((b as u32 ^ seed).wrapping_mul(40_503) % 100) as f32 / 100.0;
                (x as f32 / u32::MAX as f32 * 2.0 - 1.0) * amp * loud
            } else {
                0.0
            }
        })
        .collect()
}

/// Whether 20 ms frame `f` of a `speech(.., seed)` signal is sounding.
fn frame_on(f: usize, seed: u32) -> bool {
    block_on(f / 5, seed)
}

#[test]
fn echo_mask_marks_leak_as_not_mine() {
    let secs = 20.0;
    let n = (secs * RATE as f64) as usize;
    // Others speak 0..10 s through the speakers; silence after.
    let mut system = speech(10.0, 0.3, 11);
    system.resize(n, 0.0);
    let lag = RATE * 60 / 1000;
    let leak = 10f32.powf(-15.0 / 20.0);
    let mut mic = vec![0.0f32; n];
    for (i, &s) in system.iter().enumerate() {
        if i + lag < n {
            mic[i + lag] += s * leak;
        }
    }
    // The owner speaks over the others (5..7 s) and alone (12..18 s), as loud as they are.
    let owner = speech(2.0, 0.3, 21);
    for (i, &s) in owner.iter().enumerate() {
        mic[5 * RATE + i] += s;
    }
    let owner2 = speech(6.0, 0.3, 22);
    for (i, &s) in owner2.iter().enumerate() {
        mic[12 * RATE + i] += s;
    }
    let mask = EchoFilter::mine_mask(&mic, &system);
    assert_eq!(mask.len(), n / 320);

    // Echo of the others (mic frame f echoes system frame f - 3).
    let echo: Vec<usize> = (50..225).filter(|&f| frame_on(f - 3, 11)).collect();
    let not_mine = echo.iter().filter(|&&f| !mask[f]).count();
    assert!(
        not_mine * 100 >= echo.len() * 90,
        "{not_mine}/{}",
        echo.len()
    );

    // The owner over the others.
    let over: Vec<usize> = (250..350).filter(|&f| frame_on(f - 250, 21)).collect();
    let mine = over.iter().filter(|&&f| mask[f]).count();
    assert!(mine * 100 >= over.len() * 90, "{mine}/{}", over.len());

    // The owner alone: always theirs.
    assert!((600..900).all(|f| mask[f]));
}

#[test]
fn no_computer_sound_means_all_mine() {
    let mic = speech(5.0, 0.3, 3);
    let mask = EchoFilter::mine_mask(&mic, &vec![0.0; mic.len()]);
    assert!(mask.iter().all(|&m| m));
    assert!(EchoFilter::mine_mask(&mic, &[]).iter().all(|&m| m));
}
