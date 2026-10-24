//! Zone capture: crop geometry, masks painted before the crop, sensitive-app policy, the PNG the
//! editor sends back. Fakes only, no OS.

use std::sync::Arc;

use ifa_screen::fakes::{model_capture, FakeCapture, FakeWindows};
use ifa_screen::{
    check_png, crop_region, model_image, AppInfo, CaptureRequest, CaptureTarget, PrivacyReason,
    PrivacyRules, RawFrame, Rect, ScreenError, SensitiveAccess, SensitiveRule, WebUrl, WindowInfo,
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

fn editor() -> AppInfo {
    app(100, "org.exemple.editeur")
}

/// White Retina screen of 1440 × 900 points.
fn white() -> RawFrame {
    RawFrame::new(2880, 1800, vec![255; 2880 * 1800 * 4], SCREEN, 2.0).unwrap()
}

/// A 4 × 2 point frame at 2 px per point whose pixel (x, y) is (x, y, 0).
fn gradient(region: Rect) -> RawFrame {
    let (w, h) = (8u32, 4u32);
    let mut bgra = Vec::new();
    for y in 0..h {
        for x in 0..w {
            bgra.extend_from_slice(&[0, y as u8, x as u8, 255]);
        }
    }
    RawFrame::new(w, h, bgra, region, 2.0).unwrap()
}

fn scene(windows: Vec<WindowInfo>, front: AppInfo) -> FakeWindows {
    FakeWindows::new(windows, Some(front), WebUrl::NoWebArea)
}

fn pixel(png: &[u8], x: u32, y: u32) -> [u8; 4] {
    image::load_from_memory(png)
        .unwrap()
        .to_rgba8()
        .get_pixel(x, y)
        .0
}

#[test]
fn crop_respects_scale_and_bounds() {
    // A display placed right of the main one: global points are offset.
    let frame = gradient(Rect::new(1440.0, 0.0, 4.0, 2.0));
    let crop = crop_region(&frame, Rect::new(1441.0, 0.5, 2.0, 1.0)).unwrap();
    assert_eq!((crop.width(), crop.height()), (4, 2));
    assert_eq!(crop.region(), Rect::new(1441.0, 0.5, 2.0, 1.0));
    assert_eq!(crop.scale(), 2.0);

    // Partial pixels are kept whole; a rectangle drawn backwards is the same rectangle.
    let crop = crop_region(&frame, Rect::new(1443.0, 1.5, -1.75, -1.0)).unwrap();
    assert_eq!((crop.width(), crop.height()), (4, 2));
    assert_eq!(crop.region(), Rect::new(1441.0, 0.5, 2.0, 1.0));

    // Clamped to the frame.
    let crop = crop_region(&frame, Rect::new(1442.0, -10.0, 100.0, 100.0)).unwrap();
    assert_eq!((crop.width(), crop.height()), (4, 4));
    assert_eq!(crop.region(), Rect::new(1442.0, 0.0, 2.0, 2.0));

    // Nothing left.
    for r in [
        Rect::new(0.0, 0.0, 10.0, 10.0),
        Rect::new(1441.0, 1.0, 0.0, 1.0),
        Rect::new(f64::NAN, 0.0, 1.0, 1.0),
    ] {
        assert_eq!(
            crop_region(&frame, r).map(|_| ()),
            Err(ScreenError::OutOfBounds)
        );
    }
}

#[test]
fn crop_keeps_the_right_pixels() {
    let frame = gradient(Rect::new(0.0, 0.0, 4.0, 2.0));
    let shot_frame = crop_region(&frame, Rect::new(1.0, 1.0, 1.0, 1.0)).unwrap();
    assert_eq!((shot_frame.width(), shot_frame.height()), (2, 2));
    let capture = Arc::new(FakeCapture::new(frame));
    let windows = scene(vec![], editor());
    let shot = model_capture(capture)
        .capture_zone(&windows, &PrivacyRules::new(OWN_PID), 1)
        .unwrap();
    let png = shot.crop_png(Rect::new(1.0, 1.0, 1.0, 1.0)).unwrap();
    assert_eq!((png.width, png.height), (2, 2));
    // Pixel (0, 0) of the crop is pixel (2, 2) of the frame: red 2, green 2.
    assert_eq!(pixel(&png.png, 0, 0), [2, 2, 0, 255]);
    assert_eq!(pixel(&png.png, 1, 1), [3, 3, 0, 255]);
}

#[test]
fn privacy_masks_applied_before_crop() {
    let vault = app(300, "com.1password.1password");
    let vault_bounds = Rect::new(900.0, 100.0, 300.0, 300.0);
    let windows = scene(
        vec![
            window(1, &editor(), Rect::new(0.0, 0.0, 800.0, 600.0), "Notes"),
            window(2, &vault, vault_bounds, "Coffre"),
        ],
        editor(),
    );
    let capture = Arc::new(FakeCapture::new(white()));
    let shot = model_capture(capture.clone())
        .capture_zone(&windows, &PrivacyRules::new(OWN_PID), 7)
        .unwrap();
    assert!(shot.masked);
    assert_eq!(shot.app, editor());
    // Ifa and the denied app are left out of the capture itself.
    assert_eq!(
        capture.requests(),
        vec![CaptureRequest {
            target: CaptureTarget::Display(7),
            exclude_pids: vec![300, OWN_PID],
        }]
    );
    // A zone across the editor and the vault: the vault's part is black, the rest is not.
    let png = shot.crop_png(Rect::new(700.0, 50.0, 400.0, 200.0)).unwrap();
    assert_eq!((png.width, png.height), (800, 400));
    assert_eq!(pixel(&png.png, 10, 10), [255, 255, 255, 255]);
    // (1000, 200) points → (300, 150) points into the zone → (600, 300) px.
    assert_eq!(pixel(&png.png, 600, 300), [0, 0, 0, 255]);
}

#[test]
fn ifa_windows_are_masked_too() {
    let ifa = app(OWN_PID, "app.ifa.desktop");
    let windows = scene(
        vec![
            window(9, &ifa, Rect::new(20.0, 20.0, 160.0, 160.0), "Ifa"),
            window(1, &editor(), SCREEN, "Notes"),
        ],
        editor(),
    );
    let shot = model_capture(Arc::new(FakeCapture::new(white())))
        .capture_zone(&windows, &PrivacyRules::new(OWN_PID), 1)
        .unwrap();
    let png = shot.crop_png(Rect::new(0.0, 0.0, 200.0, 200.0)).unwrap();
    assert_eq!(pixel(&png.png, 200, 200), [0, 0, 0, 255]);
    assert_eq!(pixel(&png.png, 390, 390), [255, 255, 255, 255]);
}

#[test]
fn refused_front_app_is_never_captured() {
    let vault = app(300, "com.1password.1password");
    let windows = scene(vec![window(2, &vault, SCREEN, "Coffre")], vault);
    let capture = Arc::new(FakeCapture::new(white()));
    let got = model_capture(capture.clone()).capture_zone(&windows, &PrivacyRules::new(OWN_PID), 1);
    assert_eq!(
        got.map(|_| ()),
        Err(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp))
    );
    assert!(capture.requests().is_empty());
}

fn chat_rule(access: SensitiveAccess) -> SensitiveRule {
    SensitiveRule {
        source: "whatsapp".into(),
        bundles: vec!["net.whatsapp.WhatsApp".into()],
        hosts: vec![],
        names: vec!["WhatsApp".into()],
        access,
    }
}

#[test]
fn sensitive_app_follows_its_policy() {
    let chat = app(400, "net.whatsapp.WhatsApp");
    let chat_scene = || scene(vec![window(3, &chat, SCREEN, "Awa")], chat.clone());

    // Local: captured, tagged for an on-device model only.
    let mut rules = PrivacyRules::new(OWN_PID);
    rules.sensitive = vec![chat_rule(SensitiveAccess::Local)];
    let shot = model_capture(Arc::new(FakeCapture::new(white())))
        .capture_zone(&chat_scene(), &rules, 1)
        .unwrap();
    assert!(shot.local_only);
    assert_eq!(shot.source.as_deref(), Some("whatsapp"));

    // Refused: never captured.
    rules.sensitive = vec![chat_rule(SensitiveAccess::Refuse)];
    let capture = Arc::new(FakeCapture::new(white()));
    assert_eq!(
        model_capture(capture.clone())
            .capture_zone(&chat_scene(), &rules, 1)
            .map(|_| ()),
        Err(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp))
    );
    assert!(capture.requests().is_empty());

    // Local, in the background of another app: blacked out (it would reach an online model).
    rules.sensitive = vec![chat_rule(SensitiveAccess::Local)];
    let windows = scene(
        vec![
            window(1, &editor(), Rect::new(0.0, 0.0, 700.0, 900.0), "Notes"),
            window(3, &chat, Rect::new(800.0, 0.0, 640.0, 900.0), "Awa"),
        ],
        editor(),
    );
    let shot = model_capture(Arc::new(FakeCapture::new(white())))
        .capture_zone(&windows, &rules, 1)
        .unwrap();
    assert!(!shot.local_only);
    let png = shot.crop_png(SCREEN).unwrap();
    assert_eq!(pixel(&png.png, 2000, 900), [0, 0, 0, 255]);
    assert_eq!(pixel(&png.png, 100, 900), [255, 255, 255, 255]);
}

#[test]
fn zone_png_back_from_the_editor_is_checked() {
    let shot = model_capture(Arc::new(FakeCapture::new(white())))
        .capture_zone(&scene(vec![], editor()), &PrivacyRules::new(OWN_PID), 1)
        .unwrap();
    let png = shot.crop_png(Rect::new(10.0, 10.0, 300.0, 100.0)).unwrap();
    assert_eq!(check_png(&png.png, (600, 200)), Ok(()));
    let jpeg = model_image(&png.png, (600, 200)).unwrap();
    assert_eq!((jpeg.width, jpeg.height), (600, 200));
    assert!(jpeg.jpeg.starts_with(&[0xFF, 0xD8]));

    // Another size (another picture), garbage, or an absurd size: refused.
    assert!(matches!(
        check_png(&png.png, (601, 200)),
        Err(ScreenError::InvalidInput(_))
    ));
    assert!(matches!(
        check_png(b"not a png", (600, 200)),
        Err(ScreenError::InvalidInput(_))
    ));
    assert!(matches!(
        check_png(&png.png, (0, 200)),
        Err(ScreenError::InvalidInput(_))
    ));
    assert!(matches!(
        model_image(&png.png, (100_000, 200)),
        Err(ScreenError::InvalidInput(_))
    ));
}

#[test]
fn zone_debug_shows_no_pixels() {
    let shot = model_capture(Arc::new(FakeCapture::new(white())))
        .capture_zone(&scene(vec![], editor()), &PrivacyRules::new(OWN_PID), 1)
        .unwrap();
    let png = shot.crop_png(Rect::new(0.0, 0.0, 2.0, 2.0)).unwrap();
    let text = format!("{shot:?} {png:?}");
    assert!(text.contains("png_bytes"), "{text}");
    assert!(!text.contains("255, 255"), "{text}");
}
