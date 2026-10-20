//! Implémentations pour les systèmes sans contrôle de la machine
//! (Windows et Linux, jusqu'à l'étape 11).

use crate::geometry::{DisplayLayout, DisplaySource};
use crate::permissions::{PermissionProbe, PermissionRequester};
use crate::types::{Permission, PermissionState, PermissionStatus};
use crate::{Result, ScreenError};

#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedPermissions;

impl PermissionProbe for UnsupportedPermissions {
    fn status(&self) -> PermissionStatus {
        PermissionStatus {
            screen_recording: PermissionState::Unsupported,
            accessibility: PermissionState::Unsupported,
        }
    }
}

/// Requêtes sans effet.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedRequester;

impl PermissionRequester for UnsupportedRequester {
    fn request(&self, _p: Permission) {}
    fn open_settings(&self, _p: Permission) {}
}

/// Écrans inconnus : `Unsupported`.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedDisplays;

impl DisplaySource for UnsupportedDisplays {
    fn layout(&self) -> Result<DisplayLayout> {
        Err(ScreenError::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_reports_unsupported() {
        let s = UnsupportedPermissions.status();
        assert_eq!(s.screen_recording, PermissionState::Unsupported);
        assert_eq!(s.accessibility, PermissionState::Unsupported);
        // Sans effet, ne panique pas.
        UnsupportedRequester.request(Permission::Accessibility);
        UnsupportedRequester.open_settings(Permission::ScreenRecording);
    }

    #[test]
    fn unsupported_displays_reports_unsupported() {
        assert_eq!(UnsupportedDisplays.layout(), Err(ScreenError::Unsupported));
    }
}
