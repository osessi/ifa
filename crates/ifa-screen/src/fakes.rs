//! Faux de chaque trait, pour les tests (feature `fakes`, et `cfg(test)`).
//! Ils ne touchent jamais l'OS.

use std::sync::Mutex;

use crate::geometry::{DisplayLayout, DisplaySource};
use crate::permissions::{PermissionProbe, PermissionRequester};
use crate::types::{DisplayInfo, Permission, PermissionState, PermissionStatus, Rect};
use crate::Result;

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

/// Appel reçu par [`FakeRequester`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequesterCall {
    Request(Permission),
    OpenSettings(Permission),
}

/// Requêtes enregistrées, sans effet sur l'OS.
#[derive(Debug, Default)]
pub struct FakeRequester {
    pub calls: Mutex<Vec<RequesterCall>>,
}

impl FakeRequester {
    pub fn calls(&self) -> Vec<RequesterCall> {
        self.calls.lock().unwrap().clone()
    }
}

impl PermissionRequester for FakeRequester {
    fn request(&self, p: Permission) {
        self.calls.lock().unwrap().push(RequesterCall::Request(p));
    }

    fn open_settings(&self, p: Permission) {
        self.calls
            .lock()
            .unwrap()
            .push(RequesterCall::OpenSettings(p));
    }
}

/// Configuration d'écrans réglable par le test (branchement, échelle…).
#[derive(Debug)]
pub struct FakeDisplays {
    pub layout: Mutex<DisplayLayout>,
}

impl FakeDisplays {
    pub fn new(layout: DisplayLayout) -> Self {
        Self {
            layout: Mutex::new(layout),
        }
    }

    /// Un écran principal Retina de 1440 × 900 points.
    pub fn retina() -> Self {
        Self::new(DisplayLayout {
            displays: vec![DisplayInfo::from_native(
                1,
                Rect::new(0.0, 0.0, 1440.0, 900.0),
                2880,
                1800,
                true,
            )],
        })
    }

    pub fn set(&self, layout: DisplayLayout) {
        *self.layout.lock().unwrap() = layout;
    }
}

impl DisplaySource for FakeDisplays {
    fn layout(&self) -> Result<DisplayLayout> {
        Ok(self.layout.lock().unwrap().clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_displays_follow_changes() {
        let fake = FakeDisplays::retina();
        let before = fake.layout().unwrap();
        assert_eq!(before.displays[0].scale, 2.0);

        let mut after = before.clone();
        after.displays[0] =
            DisplayInfo::from_native(1, Rect::new(0.0, 0.0, 1440.0, 900.0), 1440, 900, true);
        fake.set(after.clone());
        assert_eq!(fake.layout().unwrap(), after);
        assert_ne!(before.fingerprint(), after.fingerprint());
    }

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

    #[test]
    fn fake_requester_records_calls() {
        let fake = FakeRequester::default();
        fake.request(Permission::Accessibility);
        fake.open_settings(Permission::ScreenRecording);
        assert_eq!(
            fake.calls(),
            vec![
                RequesterCall::Request(Permission::Accessibility),
                RequesterCall::OpenSettings(Permission::ScreenRecording),
            ]
        );
    }
}
