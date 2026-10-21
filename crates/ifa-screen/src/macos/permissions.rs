//! Lecture de l'état des autorisations, **sans invite**.

use objc2_application_services::AXIsProcessTrusted;
use objc2_core_graphics::CGPreflightScreenCaptureAccess;

use crate::permissions::PermissionProbe;
use crate::types::{PermissionState, PermissionStatus};

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct MacPermissions;

fn state(granted: bool) -> PermissionState {
    if granted {
        PermissionState::Granted
    } else {
        PermissionState::Denied
    }
}

impl PermissionProbe for MacPermissions {
    fn status(&self) -> PermissionStatus {
        // Ces deux fonctions lisent l'état sans jamais afficher d'invite.
        PermissionStatus {
            screen_recording: state(CGPreflightScreenCaptureAccess()),
            accessibility: state(unsafe { AXIsProcessTrusted() }),
        }
    }
}
