//! Tests du propriétaire : capture réelle de l'écran principal. Tous
//! `#[ignore]` : ils ne tournent que par `cargo test -p ifa-screen -- --ignored`.
//! Sans Enregistrement de l'écran, la capture rend `PermissionMissing` sans
//! rien appeler : aucune invite. Le JPEG (confidentialité appliquée) est
//! écrit dans le dossier temporaire du système, jamais dans le dépôt.

use std::time::Instant;

use ifa_screen::{
    capture_for_model, default_capture, default_capture_fallback, default_displays,
    default_windows, CaptureTarget, PrivacyRules, ScreenCapture, MAX_IMAGE_BYTES,
    MAX_IMAGE_LONG_EDGE,
};

fn capture_main_display(capture: &dyn ScreenCapture, name: &str) {
    let layout = default_displays().layout().expect("écrans");
    let main = layout
        .displays
        .iter()
        .find(|d| d.is_main)
        .expect("écran principal");
    let start = Instant::now();
    let result = capture_for_model(
        capture,
        default_windows().as_ref(),
        &PrivacyRules::new(std::process::id() as i32),
        CaptureTarget::Display(main.id),
        MAX_IMAGE_LONG_EDGE,
        layout.fingerprint(),
    );
    let elapsed = start.elapsed();
    match result {
        Ok(out) => {
            let path = std::env::temp_dir().join(format!("ifa-{name}.jpg"));
            std::fs::write(&path, &out.image.jpeg).expect("écriture du JPEG");
            println!(
                "{name} : {}×{}, {} octets, masquée : {}, {} ms (cible ≤ 250 ms) → {}",
                out.image.width,
                out.image.height,
                out.image.jpeg.len(),
                out.masked,
                elapsed.as_millis(),
                path.display()
            );
            assert!(out.image.jpeg.len() <= MAX_IMAGE_BYTES);
            assert!(out.image.width.max(out.image.height) <= MAX_IMAGE_LONG_EDGE);
        }
        // Refus de confidentialité, autorisation absente : rien à écrire.
        Err(e) => println!("{name} : {e} ({} ms)", elapsed.as_millis()),
    }
}

#[test]
#[ignore = "propriétaire : capture réelle (Enregistrement de l'écran requis, sinon refus sans invite)"]
fn owner_capture_main_display_sck() {
    capture_main_display(default_capture().as_ref(), "capture-sck");
}

#[test]
#[ignore = "propriétaire : capture réelle par le repli Core Graphics"]
fn owner_capture_fallback_cg() {
    capture_main_display(default_capture_fallback().as_ref(), "capture-cg");
}
