//! Faux de chaque trait, pour les tests (feature `fakes`, et `cfg(test)`).
//! Ils ne touchent jamais l'OS.

use std::sync::Mutex;

use crate::permissions::PermissionProbe;
use crate::types::{Permission, PermissionState, PermissionStatus};

/// État des autorisations réglable par le test.
#[derive(Debug)]
pub struct FakePermissions {
    pub status: Mutex<PermissionStatus>,
}

impl FakePermissions {
    pub fn new(status: PermissionStatus) -> Self {
        Self {
            status: Mutex::new(status),
        }
    }

    /// Toutes les autorisations accordées.
    pub fn granted() -> Self {
        Self::new(PermissionStatus {
            screen_recording: PermissionState::Granted,
            accessibility: PermissionState::Granted,
        })
    }

    pub fn set(&self, p: Permission, state: PermissionState) {
        self.status.lock().unwrap().set(p, state);
    }
}

impl PermissionProbe for FakePermissions {
    fn status(&self) -> PermissionStatus {
        *self.status.lock().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fakes_permission_status_roundtrip() {
        let fake = FakePermissions::granted();
        assert_eq!(
            fake.status().get(Permission::ScreenRecording),
            PermissionState::Granted
        );

        fake.set(Permission::ScreenRecording, PermissionState::Denied);
        let status = fake.status();
        assert_eq!(status.screen_recording, PermissionState::Denied);
        assert_eq!(status.accessibility, PermissionState::Granted);
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            r#"{"screenRecording":"denied","accessibility":"granted"}"#
        );

        let back: PermissionStatus =
            serde_json::from_str(r#"{"screenRecording":"denied","accessibility":"granted"}"#)
                .unwrap();
        assert_eq!(back, status);
    }
}
