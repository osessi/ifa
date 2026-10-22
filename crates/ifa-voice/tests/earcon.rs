//! The earcons: length, level, soft edges.

use ifa_voice::{earcon, Earcon, EARCON_PEAK, SAMPLE_RATE};

#[test]
fn earcon_length_and_peak() {
    let limit = 10f32.powf(-24.0 / 20.0);
    for kind in [Earcon::Listen, Earcon::Stop] {
        let pcm = earcon(kind, SAMPLE_RATE);
        assert_eq!(pcm.len(), 1920);
        let peak = pcm.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak <= limit + 1e-6, "{peak}");
        assert!(peak > limit * 0.9, "{peak}");
        assert!((EARCON_PEAK - limit).abs() < 1e-6);
    }
}

#[test]
fn earcon_starts_and_ends_in_silence() {
    let pcm = earcon(Earcon::Listen, 48_000);
    assert_eq!(pcm.len(), 5760);
    assert!(pcm[0].abs() < 1e-4 && pcm[pcm.len() - 1].abs() < 1e-4);
    // No click: neighbouring samples stay close everywhere (continuous phase at the tone change).
    let max_step = pcm
        .windows(2)
        .fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
    assert!(max_step < EARCON_PEAK * 0.2, "{max_step}");
}

#[test]
fn listen_rises_and_stop_falls() {
    // Zero crossings per half: the higher tone crosses more often.
    let crossings = |s: &[f32]| s.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    let up = earcon(Earcon::Listen, SAMPLE_RATE);
    let down = earcon(Earcon::Stop, SAMPLE_RATE);
    assert!(crossings(&up[..960]) < crossings(&up[960..]));
    assert!(crossings(&down[..960]) > crossings(&down[960..]));
}
