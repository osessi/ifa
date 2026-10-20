//! Tests du propriétaire : synthèse réelle des entrées. Tous `#[ignore]` :
//! ils ne tournent que par `cargo test -p ifa-screen -- --ignored`, sur la
//! machine du propriétaire. Sans Accessibilité ils s'arrêtent sans rien
//! envoyer (l'envoi afficherait une invite).

use std::time::Duration;

use ifa_screen::{
    default_event_poster, default_permissions, typing_plan, PermissionState, TypingPace,
};

/// Phrase accentuée tapée dans TextEdit ; le propriétaire vérifie qu'elle
/// apparaît telle quelle, quelle que soit la disposition du clavier.
const PHRASE: &str = "Ça marche : été, garçon, œuf, déjà-vu 👍🏽\nDeuxième ligne.";

#[test]
#[ignore = "propriétaire : ouvre TextEdit et y tape une phrase accentuée"]
fn owner_type_in_textedit() {
    if !cfg!(target_os = "macos") {
        return;
    }
    if default_permissions().status().accessibility != PermissionState::Granted {
        println!("Accessibilité non accordée : rien n'est envoyé.");
        return;
    }
    let file = std::env::temp_dir().join("ifa-owner-input.txt");
    std::fs::write(&file, "").expect("fichier temporaire");
    let status = std::process::Command::new("open")
        .args(["-a", "TextEdit"])
        .arg(&file)
        .status()
        .expect("ouverture de TextEdit");
    assert!(status.success());
    std::thread::sleep(Duration::from_secs(2));

    let poster = default_event_poster();
    let plan = typing_plan(PHRASE, TypingPace::default(), &mut fastrand::Rng::new()).unwrap();
    for ev in &plan {
        poster.post(ev).expect("envoi de l'événement");
    }
    println!("Vérifier dans TextEdit :\n{PHRASE}");
    println!("pointeur : {:?}", poster.cursor());
}
