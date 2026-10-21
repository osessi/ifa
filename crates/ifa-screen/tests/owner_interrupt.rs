//! Test du propriétaire : écoute réelle de la souris. `#[ignore]` : il ne
//! tourne que par `cargo test -p ifa-screen -- --ignored`, sur la machine du
//! propriétaire. Sans Accessibilité il s'arrête sans rien créer ; aucun
//! événement clavier n'est écouté (pas de « Surveillance des entrées »).

use std::sync::mpsc;
use std::time::Duration;

use ifa_screen::{
    default_activity_watch, default_event_poster, default_permissions, InputEvent, PermissionState,
    Point,
};

#[test]
#[ignore = "propriétaire : ne pas toucher la souris 1 s, puis la bouger dans les 5 s"]
fn owner_tap_detects_real_mouse() {
    if !cfg!(target_os = "macos") {
        return;
    }
    if default_permissions().status().accessibility != PermissionState::Granted {
        println!("Accessibilité non accordée : aucune écoute créée.");
        return;
    }

    // 1. Déplacements envoyés par Ifa (marqués) : jamais une interruption.
    let (tx, rx) = mpsc::channel();
    let guard = default_activity_watch()
        .start(Box::new(move || {
            let _ = tx.send(());
        }))
        .expect("écoute de la souris");
    println!("Ne pas toucher la souris pendant 1 s…");
    std::thread::sleep(Duration::from_millis(200));
    let poster = default_event_poster();
    let start = poster.cursor().expect("position du pointeur");
    for step in 1..=10 {
        let x = start.x + 8.0 * f64::from(step);
        poster
            .post(&InputEvent::MouseMove(Point { x, y: start.y }))
            .expect("envoi du déplacement");
        std::thread::sleep(Duration::from_millis(20));
    }
    poster
        .post(&InputEvent::MouseMove(start))
        .expect("retour du pointeur");
    assert!(
        rx.recv_timeout(Duration::from_millis(300)).is_err(),
        "un déplacement envoyé par Ifa a été pris pour l'utilisateur"
    );

    // 2. Vraie souris : interruption.
    println!("Bouger la souris dans les 5 s…");
    let detected = rx.recv_timeout(Duration::from_secs(5)).is_ok();
    drop(guard);
    assert!(detected, "aucun mouvement réel détecté en 5 s");
}
