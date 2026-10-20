//! Tests du propriétaire sur l'OS réel. Tous `#[ignore]` : ils ne tournent
//! que par `cargo test -p ifa-screen -- --ignored`, sur la machine du
//! propriétaire. Aucun n'appelle d'API capable d'afficher une invite.

use ifa_screen::{
    default_displays, default_permissions, default_windows, privacy_verdict, PermissionState,
    PrivacyRules, WebUrl,
};

#[test]
#[ignore = "propriétaire : lit l'état réel des autorisations"]
fn owner_permissions_status_reads_without_prompt() {
    let status = default_permissions().status();
    println!("état des autorisations : {status:?}");
    if cfg!(target_os = "macos") {
        assert_ne!(status.screen_recording, PermissionState::Unsupported);
        assert_ne!(status.accessibility, PermissionState::Unsupported);
    }
}

#[test]
#[ignore = "propriétaire : lit la configuration réelle des écrans"]
fn owner_display_layout() {
    let layout = default_displays().layout();
    println!("écrans : {layout:?}");
    if cfg!(target_os = "macos") {
        let layout = layout.expect("liste des écrans");
        assert!(!layout.displays.is_empty());
        assert_eq!(layout.displays.iter().filter(|d| d.is_main).count(), 1);
        for d in &layout.displays {
            assert!(d.scale >= 1.0, "{d:?}");
            // Écrans en miroir : mêmes bornes, display_at rend le premier.
            let mirrored = layout
                .displays
                .iter()
                .any(|o| o.id != d.id && o.bounds == d.bounds);
            if mirrored {
                continue;
            }
            assert_eq!(
                layout.display_at(d.bounds.center()).map(|x| x.id),
                Some(d.id)
            );
        }
        assert_eq!(
            layout.fingerprint(),
            default_displays().layout().unwrap().fingerprint()
        );
    }
}

#[test]
#[ignore = "propriétaire : liste les fenêtres réelles (titres seulement avec Enregistrement de l'écran)"]
fn owner_list_windows() {
    let source = default_windows();
    let windows = source.windows();
    let front = source.frontmost();
    let front_pid = front.as_ref().ok().and_then(|a| a.as_ref()).map(|a| a.pid);
    let url = front_pid.map_or(WebUrl::Unreadable, |pid| source.focused_window_url(pid));
    // Pas de titres ni d'URL dans la sortie : seulement des comptes.
    println!(
        "fenêtres : {:?} ; application active : {:?} ; URL lue : {}",
        windows.as_ref().map(Vec::len),
        front
            .as_ref()
            .map(|a| a.as_ref().map(|a| a.bundle_id.clone())),
        matches!(url, WebUrl::Url(_))
    );
    if cfg!(target_os = "macos") {
        let windows = windows.expect("liste des fenêtres");
        assert!(!windows.is_empty());
        assert!(windows
            .iter()
            .all(|w| w.bounds.w >= 0.0 && w.bounds.h >= 0.0));
        // Sans Enregistrement de l'écran, seuls quelques titres (fenêtres du
        // système, du processus lui-même) restent lisibles.
        println!(
            "titres connus : {} / {} (Enregistrement de l'écran : {:?})",
            windows.iter().filter(|w| w.title.is_some()).count(),
            windows.len(),
            default_permissions().status().screen_recording
        );
        let front = front
            .expect("application active")
            .expect("une application active");
        assert!(front.pid > 0);
        let layout = default_displays().layout().unwrap();
        let main = layout.displays.iter().find(|d| d.is_main).unwrap();
        let verdict = privacy_verdict(
            &windows,
            Some(&front),
            &url,
            &PrivacyRules::new(std::process::id() as i32),
            main.bounds,
        );
        println!("verdict : {verdict:?}");
    }
}
