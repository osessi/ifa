//! Capture pour le modèle : verdict de confidentialité, capture, nouvelle
//! vérification juste après, puis masques. Faux uniquement, sans OS.

use std::sync::{Arc, Mutex};

use ifa_screen::fakes::{FakeCapture, FakeWindows};
use ifa_screen::{
    capture_for_model, AppInfo, CaptureRequest, CaptureTarget, PrivacyReason, PrivacyRules,
    RawFrame, Rect, Result, ScreenCapture, ScreenError, WebUrl, WindowInfo, WindowSource,
};

const OWN_PID: i32 = 900;
const SCREEN: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: 1440.0,
    h: 900.0,
};

fn app(pid: i32, bundle: &str) -> AppInfo {
    AppInfo {
        pid,
        bundle_id: Some(bundle.into()),
        name: bundle.into(),
    }
}

fn editor() -> AppInfo {
    app(100, "org.exemple.editeur")
}

fn vault() -> AppInfo {
    app(300, "com.1password.1password")
}

fn window(id: u32, owner: &AppInfo, bounds: Rect, title: &str) -> WindowInfo {
    WindowInfo {
        id,
        owner: owner.clone(),
        bounds,
        layer: 0,
        title: Some(title.into()),
        on_screen: true,
    }
}

/// Écran blanc Retina de 1440 × 900 points.
fn screen_frame() -> RawFrame {
    RawFrame::new(2880, 1800, vec![255; 2880 * 1800 * 4], SCREEN, 2.0).unwrap()
}

fn editor_scene() -> FakeWindows {
    FakeWindows::new(
        vec![window(
            1,
            &editor(),
            Rect::new(0.0, 0.0, 800.0, 600.0),
            "Notes",
        )],
        Some(editor()),
        WebUrl::NoWebArea,
    )
}

#[test]
fn allowed_capture_is_prepared_with_exclusions() {
    let windows = editor_scene();
    let capture = FakeCapture::new(screen_frame());
    let out = capture_for_model(
        &capture,
        &windows,
        &PrivacyRules::new(OWN_PID),
        CaptureTarget::Display(1),
        1280,
        5,
    )
    .unwrap();
    assert_eq!(out.app, editor());
    assert!(!out.masked);
    assert_eq!((out.image.width, out.image.height), (1280, 800));
    assert_eq!(out.image.space.layout_fingerprint, 5);
    assert_eq!(
        capture.requests(),
        vec![CaptureRequest {
            target: CaptureTarget::Display(1),
            exclude_pids: vec![OWN_PID],
        }]
    );
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn denied_background_window_is_masked_and_excluded() {
    let windows = editor_scene();
    let mut list = windows.windows().unwrap();
    list.push(window(
        2,
        &vault(),
        Rect::new(900.0, 100.0, 300.0, 300.0),
        "Coffre",
    ));
    windows.set_windows(list);
    let capture = FakeCapture::new(screen_frame());
    let out = capture_for_model(
        &capture,
        &windows,
        &PrivacyRules::new(OWN_PID),
        CaptureTarget::Display(1),
        1280,
        0,
    )
    .unwrap();
    assert!(out.masked);
    assert_eq!(capture.requests()[0].exclude_pids, vec![300, OWN_PID]);
    // Centre du coffre (1050, 250) points → (933, 222) dans l'image : noir.
    let img = image::load_from_memory(&out.image.jpeg).unwrap().to_rgb8();
    let p = img.get_pixel(933, 222);
    assert!(p.0.iter().all(|&c| c < 24), "{p:?}");
    assert!(img.get_pixel(200, 200).0.iter().all(|&c| c > 231));
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn denied_frontmost_app_is_refused_without_capture() {
    let windows = FakeWindows::new(
        vec![window(
            2,
            &vault(),
            Rect::new(0.0, 0.0, 800.0, 600.0),
            "Coffre",
        )],
        Some(vault()),
        WebUrl::NoWebArea,
    );
    let capture = FakeCapture::new(screen_frame());
    assert_eq!(
        capture_for_model(
            &capture,
            &windows,
            &PrivacyRules::new(OWN_PID),
            CaptureTarget::FrontWindow,
            1280,
            0,
        )
        .map(|_| ()),
        Err(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp))
    );
    assert!(capture.requests().is_empty(), "aucune capture");
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn denied_window_target_is_refused_not_masked() {
    // L'application active est permise, mais la fenêtre visée (en arrière-plan)
    // appartient à une application interdite : l'image serait entièrement
    // noire, elle est refusée.
    let windows = editor_scene();
    let mut list = windows.windows().unwrap();
    let vault_bounds = Rect::new(900.0, 100.0, 300.0, 300.0);
    list.push(window(2, &vault(), vault_bounds, "Coffre"));
    windows.set_windows(list);
    let frame = RawFrame::new(600, 600, vec![255; 600 * 600 * 4], vault_bounds, 2.0).unwrap();
    let capture = FakeCapture::new(frame);
    assert_eq!(
        capture_for_model(
            &capture,
            &windows,
            &PrivacyRules::new(OWN_PID),
            CaptureTarget::Window(2),
            1280,
            0,
        )
        .map(|_| ()),
        Err(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp))
    );
}

#[test]
fn front_window_target_is_resolved_before_capture() {
    let windows = editor_scene();
    let frame = RawFrame::new(
        1600,
        1200,
        vec![255; 1600 * 1200 * 4],
        Rect::new(0.0, 0.0, 800.0, 600.0),
        2.0,
    )
    .unwrap();
    let capture = FakeCapture::new(frame);
    capture_for_model(
        &capture,
        &windows,
        &PrivacyRules::new(OWN_PID),
        CaptureTarget::FrontWindow,
        1280,
        0,
    )
    .unwrap();
    assert_eq!(capture.requests()[0].target, CaptureTarget::Window(1));
}

/// Modification de la scène appliquée pendant la capture.
type SceneChange = Box<dyn FnOnce(&FakeWindows) + Send>;

/// Capture qui modifie la scène pendant qu'elle a lieu.
struct ChangingCapture {
    frame: RawFrame,
    windows: Arc<FakeWindows>,
    change: Mutex<Option<SceneChange>>,
}

impl ScreenCapture for ChangingCapture {
    fn capture(&self, _req: &CaptureRequest) -> Result<RawFrame> {
        if let Some(change) = self.change.lock().unwrap().take() {
            change(&self.windows);
        }
        Ok(self.frame.clone())
    }
}

fn run_with_change(change: impl FnOnce(&FakeWindows) + Send + 'static) -> Result<()> {
    let windows = Arc::new(editor_scene());
    let capture = ChangingCapture {
        frame: screen_frame(),
        windows: windows.clone(),
        change: Mutex::new(Some(Box::new(change))),
    };
    capture_for_model(
        &capture,
        windows.as_ref(),
        &PrivacyRules::new(OWN_PID),
        CaptureTarget::Display(1),
        1280,
        0,
    )
    .map(|_| ())
}

#[test]
fn frontmost_change_during_capture_discards_frame() {
    // Une autre application (permise) passe au premier plan pendant la capture.
    let other = app(400, "org.exemple.autre");
    let result = run_with_change(move |w| {
        let mut list = w.windows().unwrap();
        list.insert(
            0,
            window(4, &other, Rect::new(0.0, 0.0, 500.0, 500.0), "Autre"),
        );
        w.set_windows(list);
        w.set_frontmost(Some(other));
    });
    assert_eq!(result, Err(ScreenError::StaleSnapshot));
}

#[test]
fn denied_app_to_front_during_capture_is_refused() {
    let result = run_with_change(|w| {
        let mut list = w.windows().unwrap();
        list.insert(
            0,
            window(2, &vault(), Rect::new(0.0, 0.0, 500.0, 500.0), "Coffre"),
        );
        w.set_windows(list);
        w.set_frontmost(Some(vault()));
    });
    assert!(
        matches!(
            result,
            Err(ScreenError::StaleSnapshot) | Err(ScreenError::PrivacyRefused(_))
        ),
        "{result:?}"
    );
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn verdict_change_during_capture_discards_frame() {
    // Même application active, mais une fenêtre interdite apparaît : le masque
    // calculé avant la capture ne la couvrirait pas.
    let result = run_with_change(|w| {
        let mut list = w.windows().unwrap();
        list.push(window(
            2,
            &vault(),
            Rect::new(900.0, 100.0, 300.0, 300.0),
            "Coffre",
        ));
        w.set_windows(list);
    });
    assert_eq!(result, Err(ScreenError::StaleSnapshot));
}

#[test]
fn front_window_turning_private_during_capture_is_refused() {
    let result = run_with_change(|w| {
        let mut list = w.windows().unwrap();
        list[0].title = Some("Notes — Navigation privée".into());
        w.set_windows(list);
    });
    assert_eq!(
        result,
        Err(ScreenError::PrivacyRefused(PrivacyReason::PrivateWindow))
    );
}

#[test]
fn capture_errors_are_returned() {
    let windows = editor_scene();
    let capture = FakeCapture::failing(ScreenError::Timeout);
    assert_eq!(
        capture_for_model(
            &capture,
            &windows,
            &PrivacyRules::new(OWN_PID),
            CaptureTarget::Display(1),
            1280,
            0,
        )
        .map(|_| ()),
        Err(ScreenError::Timeout)
    );
}
