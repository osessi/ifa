//! Test du propriétaire : session réelle dans TextEdit. `#[ignore]` : ne
//! tourne que par `cargo test -p ifa-screen -- --ignored`. Sans
//! Accessibilité ou Enregistrement de l'écran, il s'arrête sans rien
//! demander au système (aucune invite).

use std::time::Duration;

use ifa_screen::{
    default_permissions, default_screen, ActionRisk, MouseButton, ObserveRequest, PermissionState,
    PrivacyRules, ScreenAction, ScreenSession, Target,
};

#[test]
#[ignore = "propriétaire : ouvre TextEdit, clique le document et y tape « Bonjour »"]
fn owner_session_click_in_textedit() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let status = default_permissions().status();
    if status.accessibility != PermissionState::Granted
        || status.screen_recording != PermissionState::Granted
    {
        println!("Accessibilité ou Enregistrement de l'écran non accordés : rien n'est fait.");
        return;
    }
    let file = std::env::temp_dir().join("ifa-owner-session.txt");
    std::fs::write(&file, "").expect("fichier temporaire");
    let opened = std::process::Command::new("open")
        .args(["-a", "TextEdit"])
        .arg(&file)
        .status()
        .expect("ouverture de TextEdit");
    assert!(opened.success());
    std::thread::sleep(Duration::from_secs(2));

    let rules = PrivacyRules::new(std::process::id() as i32);
    let mut session = ScreenSession::start(
        default_screen(),
        rules,
        Box::new(|| println!("interruption par l'utilisateur")),
    )
    .expect("session");
    let obs = session
        .observe(ObserveRequest::default())
        .expect("observation");
    println!(
        "{} — {:?}, {} nœuds",
        obs.app.name,
        obs.window_title,
        obs.ax.as_ref().map_or(0, |a| a.nodes.len())
    );
    let document = obs
        .ax
        .as_ref()
        .and_then(|a| a.nodes.iter().find(|n| n.role == "AXTextArea"))
        .expect("zone de texte de TextEdit")
        .id;
    let click = ScreenAction::Click {
        target: Target::Element { id: document },
        button: MouseButton::Left,
        count: 1,
    };
    let out = session
        .act(obs.snapshot_id, &click, ActionRisk::Financial)
        .expect("clic");
    println!("clic : {out:?}");

    let obs = session
        .observe(ObserveRequest::default())
        .expect("observation");
    let typing = ScreenAction::Type {
        text: "Bonjour".into(),
        target: None,
    };
    let out = session
        .act(obs.snapshot_id, &typing, ActionRisk::Financial)
        .expect("frappe");
    println!("frappe : {out:?}");
    assert!(out.change.changed, "« Bonjour » devait changer l'écran");
    session.end();
}
