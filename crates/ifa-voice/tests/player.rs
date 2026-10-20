//! Lecteur sur la vraie sortie audio : jamais en test automatique (ouvre un flux de sortie).
//! Lancer explicitement : `cargo test -p ifa-voice --test player -- --ignored`.

use ifa_voice::tts::Player;
use ifa_voice::SAMPLE_RATE;
use std::time::{Duration, Instant};

fn tone(seconds: f32) -> Vec<f32> {
    (0..(SAMPLE_RATE as f32 * seconds) as usize)
        .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / SAMPLE_RATE as f32).sin() * 0.2)
        .collect()
}

#[test]
#[ignore = "ouvre la sortie audio"]
fn player_plays_and_publishes_the_reference() {
    let player = Player::new().unwrap();
    let mut tap = player.reference();
    player.set_gain(0.5);
    let tone = tone(0.5);
    let handle = player.play(tone.clone());
    assert!(handle.wait(Duration::from_secs(3)));
    assert!(!handle.was_stopped());
    // Fenêtre de 3 s qui finit après la restitution du dernier échantillon.
    let until = Instant::now() + tap.output_latency() + Duration::from_millis(50);
    let mut got = vec![0.0; 3 * SAMPLE_RATE as usize];
    assert_eq!(tap.pull(&mut got, until), tone.len());
    // tone[0] vaut 0 : le premier échantillon non nul de la référence est tone[1].
    let first = got.iter().position(|&s| s != 0.0).unwrap();
    for (g, t) in got[first..].iter().zip(&tone[1..]) {
        assert!((g - t * 0.5).abs() < 1e-6);
    }
}

#[test]
#[ignore = "ouvre la sortie audio"]
fn player_stop_cuts_quickly() {
    let player = Player::new().unwrap();
    let handle = player.play(tone(3.0));
    std::thread::sleep(Duration::from_millis(300));
    let start = Instant::now();
    player.stop();
    assert!(
        handle.wait(Duration::from_millis(200)),
        "{:?}",
        start.elapsed()
    );
    assert!(handle.was_stopped());
}
