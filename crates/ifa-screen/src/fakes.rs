//! Faux de chaque trait, pour les tests (feature `fakes`, et `cfg(test)`).
//! Ils ne touchent jamais l'OS.

use std::sync::Mutex;

use crate::capture::{CaptureRequest, ScreenCapture};
use crate::geometry::{DisplayLayout, DisplaySource};
use crate::image::RawFrame;
use crate::permissions::{PermissionProbe, PermissionRequester};
use crate::privacy::{WebUrl, WindowSource};
use crate::types::{
    AppInfo, DisplayInfo, Permission, PermissionState, PermissionStatus, Rect, WindowInfo,
};
use crate::{Result, ScreenError};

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

/// Fenêtres, application active et URL réglables par le test.
#[derive(Debug, Default)]
pub struct FakeWindows {
    pub windows: Mutex<Vec<WindowInfo>>,
    pub frontmost: Mutex<Option<AppInfo>>,
    pub url: Mutex<WebUrl>,
}

impl FakeWindows {
    pub fn new(windows: Vec<WindowInfo>, frontmost: Option<AppInfo>, url: WebUrl) -> Self {
        Self {
            windows: Mutex::new(windows),
            frontmost: Mutex::new(frontmost),
            url: Mutex::new(url),
        }
    }

    pub fn set_windows(&self, windows: Vec<WindowInfo>) {
        *self.windows.lock().unwrap() = windows;
    }

    pub fn set_frontmost(&self, app: Option<AppInfo>) {
        *self.frontmost.lock().unwrap() = app;
    }

    pub fn set_url(&self, url: WebUrl) {
        *self.url.lock().unwrap() = url;
    }
}

impl WindowSource for FakeWindows {
    fn windows(&self) -> Result<Vec<WindowInfo>> {
        Ok(self.windows.lock().unwrap().clone())
    }

    fn frontmost(&self) -> Result<Option<AppInfo>> {
        Ok(self.frontmost.lock().unwrap().clone())
    }

    /// L'adresse réglée, seulement si `pid` est l'application active du
    /// faux (sinon `Unreadable`, comme l'implémentation réelle).
    fn focused_window_url(&self, pid: i32) -> WebUrl {
        let front = self.frontmost.lock().unwrap().as_ref().map(|a| a.pid);
        if front != Some(pid) {
            return WebUrl::Unreadable;
        }
        self.url.lock().unwrap().clone()
    }
}

/// Capture qui rend toujours la même image (ou la même erreur) et
/// enregistre les demandes reçues.
#[derive(Debug)]
pub struct FakeCapture {
    pub result: Mutex<Result<RawFrame>>,
    pub requests: Mutex<Vec<CaptureRequest>>,
}

impl FakeCapture {
    pub fn new(frame: RawFrame) -> Self {
        Self {
            result: Mutex::new(Ok(frame)),
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn failing(err: ScreenError) -> Self {
        Self {
            result: Mutex::new(Err(err)),
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn set(&self, result: Result<RawFrame>) {
        *self.result.lock().unwrap() = result;
    }

    pub fn requests(&self) -> Vec<CaptureRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl ScreenCapture for FakeCapture {
    fn capture(&self, req: &CaptureRequest) -> Result<RawFrame> {
        self.requests.lock().unwrap().push(req.clone());
        self.result.lock().unwrap().clone()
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

    #[test]
    fn fake_capture_records_requests() {
        use crate::capture::CaptureTarget;
        let frame = RawFrame::new(2, 1, vec![0; 8], Rect::new(0.0, 0.0, 2.0, 1.0), 1.0).unwrap();
        let fake = FakeCapture::new(frame.clone());
        let req = CaptureRequest {
            target: CaptureTarget::Display(1),
            exclude_pids: vec![9],
        };
        let got = fake.capture(&req).unwrap();
        assert_eq!(
            (got.width(), got.height(), got.region()),
            (2, 1, frame.region())
        );
        fake.set(Err(ScreenError::Timeout));
        assert_eq!(fake.capture(&req).err(), Some(ScreenError::Timeout));
        assert_eq!(fake.requests(), vec![req.clone(), req]);
    }

    #[test]
    fn fake_windows_follow_changes() {
        let fake = FakeWindows::default();
        assert_eq!(fake.windows().unwrap(), vec![]);
        assert_eq!(fake.frontmost().unwrap(), None);
        assert_eq!(fake.focused_window_url(7), WebUrl::Unreadable);

        let app = AppInfo {
            pid: 7,
            bundle_id: Some("org.exemple.app".into()),
            name: "Exemple".into(),
        };
        let w = WindowInfo {
            id: 1,
            owner: app.clone(),
            bounds: Rect::new(0.0, 0.0, 10.0, 10.0),
            layer: 0,
            title: None,
            on_screen: true,
        };
        fake.set_windows(vec![w.clone()]);
        fake.set_frontmost(Some(app.clone()));
        fake.set_url(WebUrl::Url("https://exemple.org/".into()));
        assert_eq!(fake.windows().unwrap(), vec![w]);
        assert_eq!(fake.frontmost().unwrap(), Some(app));
        assert_eq!(
            fake.focused_window_url(7),
            WebUrl::Url("https://exemple.org/".into())
        );
        // Autre application au premier plan : adresse écartée.
        assert_eq!(fake.focused_window_url(8), WebUrl::Unreadable);
    }
}
