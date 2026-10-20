//! Tests du propriétaire sur l'OS réel. Tous `#[ignore]` : ils ne tournent
//! que par `cargo test -p ifa-screen -- --ignored`, sur la machine du
//! propriétaire. Aucun n'appelle d'API capable d'afficher une invite.

use ifa_screen::{default_displays, default_permissions, PermissionState};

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
