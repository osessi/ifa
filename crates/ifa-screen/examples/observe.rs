//! Outil du propriétaire : une observation réelle de la fenêtre active,
//! écrite dans un dossier (`observation.json` et `capture.jpg`, masques de
//! confidentialité appliqués).
//!
//! ```text
//! cargo run -p ifa-screen --example observe -- <dossier>
//! ```
//!
//! Les autorisations sont lues sans invite : s'il en manque une, l'outil
//! s'arrête avec un message, sans rien demander au système.

use std::path::PathBuf;
use std::process::ExitCode;

use ifa_screen::{
    default_permissions, default_screen, ObserveRequest, PermissionState, PrivacyRules,
    ScreenSession,
};

fn main() -> ExitCode {
    let Some(dir) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage : cargo run -p ifa-screen --example observe -- <dossier>");
        return ExitCode::FAILURE;
    };
    let status = default_permissions().status();
    let missing: Vec<&str> = [
        (status.screen_recording, "Enregistrement de l'écran"),
        (status.accessibility, "Accessibilité"),
    ]
    .into_iter()
    .filter(|(state, _)| *state != PermissionState::Granted)
    .map(|(_, name)| name)
    .collect();
    if !missing.is_empty() {
        eprintln!(
            "autorisation manquante : {} (Réglages Système › Confidentialité et sécurité) ; rien n'est demandé.",
            missing.join(", ")
        );
        return ExitCode::FAILURE;
    }

    let rules = PrivacyRules::new(std::process::id() as i32);
    let mut session = match ScreenSession::start(default_screen(), rules, Box::new(|| {})) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("session impossible : {e}");
            return ExitCode::FAILURE;
        }
    };
    // Laisse le temps de passer à la fenêtre à observer.
    eprintln!("observation dans 3 s : passez à la fenêtre voulue…");
    std::thread::sleep(std::time::Duration::from_secs(3));
    let started = std::time::Instant::now();
    let obs = match session.observe(ObserveRequest::default()) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("observation refusée : {e}");
            return ExitCode::FAILURE;
        }
    };
    let elapsed_ms = started.elapsed().as_millis();
    session.end();

    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("dossier {} : {e}", dir.display());
        return ExitCode::FAILURE;
    }
    let json = serde_json::json!({
        "snapshotId": obs.snapshot_id,
        "app": obs.app,
        "windowTitle": obs.window_title,
        "url": obs.url,
        "masked": obs.masked,
        "elapsedMs": elapsed_ms,
        "image": obs.image.as_ref().map(|i| serde_json::json!({
            "width": i.width,
            "height": i.height,
            "jpegBytes": i.jpeg.len(),
            "region": i.space.region,
        })),
        "ax": obs.ax,
    });
    let written = std::fs::write(
        dir.join("observation.json"),
        serde_json::to_vec_pretty(&json).expect("JSON"),
    )
    .and_then(|()| match &obs.image {
        Some(i) => std::fs::write(dir.join("capture.jpg"), &i.jpeg),
        None => Ok(()),
    });
    if let Err(e) = written {
        eprintln!("écriture : {e}");
        return ExitCode::FAILURE;
    }
    println!(
        "{} — {:?} : {} nœuds, {} ms → {}",
        obs.app.name,
        obs.window_title,
        obs.ax.as_ref().map_or(0, |a| a.nodes.len()),
        elapsed_ms,
        dir.display()
    );
    ExitCode::SUCCESS
}
