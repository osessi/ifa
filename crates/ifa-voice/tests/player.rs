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
    // L'énoncé commence dans la référence à l'instant de restitution de son premier
    // échantillon : la fenêtre part de là, échantillon pour échantillon.
    let start = handle.started_at().expect("lecture commencée");
    let mut got = vec![0.0; tone.len() + SAMPLE_RATE as usize / 10];
    assert_eq!(tap.pull(&mut got, start), tone.len());
    for (i, (g, t)) in got.iter().zip(&tone).enumerate() {
        assert!(
            (g - t * 0.5).abs() < 1e-6,
            "échantillon {i} : {g} au lieu de {}",
            t * 0.5
        );
    }
    assert!(got[tone.len()..].iter().all(|&s| s == 0.0));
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
