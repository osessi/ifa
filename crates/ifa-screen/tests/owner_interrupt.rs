//! Test du propriétaire : écoute réelle de la souris. `#[ignore]` : il ne
//! tourne que par `cargo test -p ifa-screen -- --ignored`, sur la machine du
//! propriétaire. Sans Accessibilité il s'arrête sans rien créer ; aucun
//! événement clavier n'est écouté (pas de « Surveillance des entrées »).

use std::sync::mpsc;
use std::time::Duration;

use ifa_screen::{default_activity_watch, default_permissions, PermissionState};

#[test]
#[ignore = "propriétaire : bouger la souris dans les 5 s"]
fn owner_tap_detects_real_mouse() {
    if !cfg!(target_os = "macos") {
        return;
    }
    if default_permissions().status().accessibility != PermissionState::Granted {
        println!("Accessibilité non accordée : aucune écoute créée.");
        return;
    }
    let (tx, rx) = mpsc::channel();
    let guard = default_activity_watch()
        .start(Box::new(move || {
            let _ = tx.send(());
        }))
        .expect("écoute de la souris");
    println!("Bouger la souris dans les 5 s…");
    let detected = rx.recv_timeout(Duration::from_secs(5)).is_ok();
    drop(guard);
    assert!(detected, "aucun mouvement réel détecté en 5 s");
}
