//! Tests du propriétaire sur l'OS réel. Tous `#[ignore]` : ils ne tournent
//! que par `cargo test -p ifa-screen -- --ignored`, sur la machine du
//! propriétaire. Aucun n'appelle d'API capable d'afficher une invite.

use ifa_screen::{default_permissions, PermissionState};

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
