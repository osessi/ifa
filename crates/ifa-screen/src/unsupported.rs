//! Implémentations pour les systèmes sans contrôle de la machine
//! (Windows et Linux, jusqu'à l'étape 11).

use crate::ax::{AxAttrs, AxRef, AxSource};
use crate::capture::{CaptureRequest, ScreenCapture};
use crate::geometry::{DisplayLayout, DisplaySource};
use crate::image::RawFrame;
use crate::interrupt::{ActivityWatch, WatchGuard};
use crate::permissions::{PermissionProbe, PermissionRequester};
use crate::privacy::{WebUrl, WindowSource};
use crate::types::{AppInfo, Permission, PermissionState, PermissionStatus, Point, WindowInfo};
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

/// Fenêtres inconnues : `Unsupported`.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedWindows;

impl WindowSource for UnsupportedWindows {
    fn windows(&self) -> Result<Vec<WindowInfo>> {
        Err(ScreenError::Unsupported)
    }

    fn frontmost(&self) -> Result<Option<AppInfo>> {
        Err(ScreenError::Unsupported)
    }

    fn focused_window_url(&self, _pid: i32) -> WebUrl {
        WebUrl::Unreadable
    }
}

/// Capture impossible : `Unsupported`.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedCapture;

impl ScreenCapture for UnsupportedCapture {
    fn capture(&self, _req: &CaptureRequest) -> Result<RawFrame> {
        Err(ScreenError::Unsupported)
    }
}

/// Écoute impossible : `Unsupported`.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedActivityWatch;

impl ActivityWatch for UnsupportedActivityWatch {
    fn start(&self, _on_interrupt: Box<dyn Fn() + Send + Sync>) -> Result<WatchGuard> {
        Err(ScreenError::Unsupported)
    }
}

/// No banner observer on this system: `Unsupported`.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedBannerWatch;

impl crate::banners::BannerWatch for UnsupportedBannerWatch {
    fn start(
        &self,
        _on: Box<dyn Fn(crate::banners::Banner) + Send + Sync>,
        _ended: Box<dyn Fn() + Send + Sync>,
    ) -> Result<WatchGuard> {
        Err(ScreenError::Unsupported)
    }
}

/// Opening an address is not supported: `Unsupported`.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedOpener;

impl crate::open::UrlOpener for UnsupportedOpener {
    fn open(&self, _url: &str) -> Result<()> {
        Err(ScreenError::Unsupported)
    }
}

/// Accessibilité impossible : `Unsupported`.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedAx;

impl AxSource for UnsupportedAx {
    fn focused_window(&self, _pid: i32) -> Result<Option<AxRef>> {
        Err(ScreenError::Unsupported)
    }

    fn children(&self, _e: AxRef) -> Result<Vec<AxRef>> {
        Err(ScreenError::Unsupported)
    }

    fn attrs(&self, _e: AxRef, _want_value: bool) -> Result<AxAttrs> {
        Err(ScreenError::Unsupported)
    }

    fn element_at(&self, _p: Point) -> Result<Option<AxRef>> {
        Err(ScreenError::Unsupported)
    }

    fn focused_element(&self) -> Result<Option<AxRef>> {
        Err(ScreenError::Unsupported)
    }

    fn pid_of(&self, _e: AxRef) -> Result<Option<i32>> {
        Err(ScreenError::Unsupported)
    }

    fn press(&self, _e: AxRef) -> Result<()> {
        Err(ScreenError::Unsupported)
    }

    fn set_focus(&self, _e: AxRef) -> Result<()> {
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

    #[test]
    fn unsupported_windows_reports_unsupported() {
        assert_eq!(UnsupportedWindows.windows(), Err(ScreenError::Unsupported));
        assert_eq!(
            UnsupportedWindows.frontmost(),
            Err(ScreenError::Unsupported)
        );
        assert_eq!(UnsupportedWindows.focused_window_url(1), WebUrl::Unreadable);
    }

    #[test]
    fn unsupported_ax_reports_unsupported() {
        let e = AxRef(1);
        assert_eq!(
            UnsupportedAx.focused_window(1),
            Err(ScreenError::Unsupported)
        );
        assert_eq!(UnsupportedAx.children(e), Err(ScreenError::Unsupported));
        assert_eq!(UnsupportedAx.attrs(e, false), Err(ScreenError::Unsupported));
        let p = Point { x: 0.0, y: 0.0 };
        assert_eq!(UnsupportedAx.element_at(p), Err(ScreenError::Unsupported));
        assert_eq!(
            UnsupportedAx.focused_element(),
            Err(ScreenError::Unsupported)
        );
        assert_eq!(UnsupportedAx.press(e), Err(ScreenError::Unsupported));
        assert_eq!(UnsupportedAx.set_focus(e), Err(ScreenError::Unsupported));
    }

    #[test]
    fn unsupported_capture_reports_unsupported() {
        let req = CaptureRequest {
            target: crate::capture::CaptureTarget::FrontWindow,
            exclude_pids: vec![],
        };
        assert_eq!(
            UnsupportedCapture.capture(&req).err(),
            Some(ScreenError::Unsupported)
        );
    }

    #[test]
    fn unsupported_watch_reports_unsupported() {
        assert_eq!(
            UnsupportedActivityWatch.start(Box::new(|| {})).err(),
            Some(ScreenError::Unsupported)
        );
    }
}

/// Envoi d'événements indisponible : `Unsupported`.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedPoster;

impl crate::input::EventPoster for UnsupportedPoster {
    fn post(&self, _ev: &crate::input::InputEvent) -> Result<()> {
        Err(ScreenError::Unsupported)
    }

    fn cursor(&self) -> Result<crate::types::Point> {
        Err(ScreenError::Unsupported)
    }
}
