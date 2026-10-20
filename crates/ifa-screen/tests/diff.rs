//! Comparaison d'images avant et après une action, et détection d'un écran
//! stable. Images synthétiques générées ici, sans OS.

use ifa_screen::fakes::{FakeCapture, FakeWindows};
use ifa_screen::{
    capture_for_model, frame_change, is_settled, thumbnail, AppInfo, CaptureTarget, Point,
    PrivacyRules, RawFrame, Rect, Thumbnail, WebUrl, WindowInfo, SETTLE_MAX_MS, SETTLE_POLL_MS,
    THUMBNAIL_H, THUMBNAIL_W,
};

/// Écran de 2560 × 1600 points : une cellule de la miniature y fait
/// 16 × 16 points.
const SCREEN: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: 2560.0,
    h: 1600.0,
};
/// Pixels par point : 640 × 400 pixels, 4 × 4 pixels par cellule.
const SCALE: f64 = 0.25;
const CELL_PX: u32 = 4;

/// Image grise unie, avec des cellules repeintes en blanc (`(colonne, ligne)`
/// de la miniature).
fn frame_with(cells: &[(u32, u32)], region: Rect) -> RawFrame {
    let (w, h) = (THUMBNAIL_W * CELL_PX, THUMBNAIL_H * CELL_PX);
    let mut px = [100u8, 100, 100, 255].repeat((w * h) as usize);
    for &(cx, cy) in cells {
        for y in cy * CELL_PX..(cy + 1) * CELL_PX {
            for x in cx * CELL_PX..(cx + 1) * CELL_PX {
                let i = ((y * w + x) * 4) as usize;
                px[i..i + 3].fill(255);
            }
        }
    }
    RawFrame::new(w, h, px, region, SCALE).unwrap()
}

fn thumb(cells: &[(u32, u32)]) -> Thumbnail {
    thumbnail(&frame_with(cells, SCREEN))
}

/// Centre de la cellule `(colonne, ligne)` en points.
fn cell_center(cx: u32, cy: u32) -> Point {
    Point {
        x: f64::from(cx) * 16.0 + 8.0,
        y: f64::from(cy) * 16.0 + 8.0,
    }
}

#[test]
fn thumbnail_has_fixed_size_and_keeps_region() {
    let t = thumb(&[]);
    assert_eq!((t.w(), t.h()), (160, 100));
    assert_eq!(t.region(), SCREEN);
}

#[test]
fn thumbnail_of_small_frame_still_has_fixed_size() {
    let frame =
        RawFrame::new(3, 2, vec![0; 3 * 2 * 4], Rect::new(0.0, 0.0, 3.0, 2.0), 1.0).unwrap();
    let t = thumbnail(&frame);
    assert_eq!((t.w(), t.h()), (160, 100));
}

#[test]
fn identical_frames_unchanged() {
    let a = thumb(&[(10, 10)]);
    let b = thumb(&[(10, 10)]);
    let c = frame_change(&a, &b, Some(cell_center(10, 10)), false);
    assert_eq!(c.global_ratio, 0.0);
    assert_eq!(c.local_ratio, Some(0.0));
    assert!(!c.changed);
}

#[test]
fn caret_blink_is_not_change() {
    // Une cellule isolée qui clignote, loin du point visé.
    let before = thumb(&[]);
    let after = thumb(&[(150, 90)]);
    let c = frame_change(&before, &after, Some(cell_center(20, 20)), false);
    assert_eq!(c.global_ratio, 1.0 / 16_000.0);
    assert_eq!(c.local_ratio, Some(0.0));
    assert!(!c.changed);
}

#[test]
fn small_brightness_drift_is_not_change() {
    // |Δ| ≤ 12 : pas une cellule changée.
    let gray = |level: u8| {
        let px = [level, level, level, 255].repeat(640 * 400);
        thumbnail(&RawFrame::new(640, 400, px, SCREEN, SCALE).unwrap())
    };
    let c = frame_change(&gray(100), &gray(112), None, false);
    assert_eq!(c.global_ratio, 0.0);
    assert!(!c.changed);
    let c = frame_change(&gray(100), &gray(113), None, false);
    assert_eq!(c.global_ratio, 1.0);
    assert!(c.changed);
}

#[test]
fn button_highlight_near_click_is_change() {
    // 4 cellules (un bouton de 32 × 32 points) à moins de 96 points du clic.
    let before = thumb(&[]);
    let after = thumb(&[(40, 40), (41, 40), (40, 41), (41, 41)]);
    let click = Point { x: 660.0, y: 660.0 };
    let c = frame_change(&before, &after, Some(click), false);
    assert!(c.global_ratio < 0.001, "{}", c.global_ratio);
    let local = c.local_ratio.unwrap();
    assert!(local >= 0.02, "{local}");
    assert!(c.changed);
}

#[test]
fn same_highlight_far_from_click_is_not_change() {
    let before = thumb(&[]);
    let after = thumb(&[(40, 40), (41, 40), (40, 41), (41, 41)]);
    let c = frame_change(&before, &after, Some(cell_center(120, 80)), false);
    assert_eq!(c.local_ratio, Some(0.0));
    assert!(!c.changed);
}

#[test]
fn no_focus_means_no_local_ratio() {
    let c = frame_change(&thumb(&[]), &thumb(&[(1, 1)]), None, false);
    assert_eq!(c.local_ratio, None);
}

#[test]
fn focus_outside_the_image_means_no_local_ratio() {
    let p = Point { x: -500.0, y: 10.0 };
    let c = frame_change(&thumb(&[]), &thumb(&[(1, 1)]), Some(p), false);
    assert_eq!(c.local_ratio, None);
}

#[test]
fn page_navigation_is_change() {
    // 30 % des cellules : 30 lignes entières sur 100.
    let cells: Vec<(u32, u32)> = (0..30)
        .flat_map(|y| (0..THUMBNAIL_W).map(move |x| (x, y)))
        .collect();
    let c = frame_change(&thumb(&[]), &thumb(&cells), None, false);
    assert!((c.global_ratio - 0.3).abs() < 1e-12, "{}", c.global_ratio);
    assert!(c.changed);
}

#[test]
fn global_threshold_is_one_per_thousand() {
    // 16 cellules sur 16 000 = 0,001 : changé ; 15 : non.
    let row = |n: u32| -> Vec<(u32, u32)> { (0..n).map(|x| (x, 99)).collect() };
    let c = frame_change(&thumb(&[]), &thumb(&row(16)), None, false);
    assert!(c.changed);
    let c = frame_change(&thumb(&[]), &thumb(&row(15)), None, false);
    assert!(!c.changed);
}

#[test]
fn ax_change_alone_counts() {
    let a = thumb(&[]);
    let c = frame_change(&a, &a.clone(), None, true);
    assert_eq!(c.global_ratio, 0.0);
    assert!(c.changed);
}

#[test]
fn moved_window_is_change() {
    let a = thumbnail(&frame_with(&[], Rect::new(0.0, 0.0, 2560.0, 1600.0)));
    let b = thumbnail(&frame_with(&[], Rect::new(40.0, 0.0, 2560.0, 1600.0)));
    let c = frame_change(&a, &b, None, false);
    assert!(c.changed);
    assert!(!is_settled(&a, &b));
}

#[test]
fn settled_after_two_equal_frames() {
    let a = thumb(&[(3, 3)]);
    let b = thumb(&[(3, 3)]);
    assert!(is_settled(&a, &b));
    // Une seule cellule sur 16 000 (< 0,0005) : encore stable.
    assert!(is_settled(&a, &thumb(&[(3, 3), (9, 9)])));
    // 8 cellules = 0,0005 : pas encore stable.
    let moving: Vec<(u32, u32)> = (0..8).map(|x| (x, 50)).collect();
    assert!(!is_settled(&a, &thumb(&moving)));
}

#[test]
fn settle_constants() {
    assert_eq!(SETTLE_POLL_MS, 150);
    assert_eq!(SETTLE_MAX_MS, 2000);
}

// --- Miniature de la capture pour le modèle : masques appliqués ---

fn app(pid: i32, bundle: &str) -> AppInfo {
    AppInfo {
        pid,
        bundle_id: Some(bundle.into()),
        name: bundle.into(),
    }
}

fn window(id: u32, owner: &AppInfo, bounds: Rect) -> WindowInfo {
    WindowInfo {
        id,
        owner: owner.clone(),
        bounds,
        layer: 0,
        title: Some("Fenêtre".into()),
        on_screen: true,
    }
}

#[test]
fn model_capture_thumbnail_ignores_masked_windows() {
    let editor = app(100, "org.exemple.editeur");
    let vault = app(300, "com.1password.1password");
    // Le coffre occupe les cellules 80..120 × 40..60 (1280..1920 × 640..960 points).
    let windows = FakeWindows::new(
        vec![
            window(1, &editor, Rect::new(0.0, 0.0, 1200.0, 800.0)),
            window(2, &vault, Rect::new(1280.0, 640.0, 640.0, 320.0)),
        ],
        Some(editor),
        WebUrl::NoWebArea,
    );
    let rules = PrivacyRules::new(900);
    let shot = |frame: RawFrame| {
        capture_for_model(
            &FakeCapture::new(frame),
            &windows,
            &rules,
            CaptureTarget::Display(1),
            1280,
            0,
        )
        .unwrap()
    };
    // Tout le contenu du coffre change : rien ne doit en transparaître.
    let vault_cells: Vec<(u32, u32)> = (40..60)
        .flat_map(|y| (80..120).map(move |x| (x, y)))
        .collect();
    let before = shot(frame_with(&[], SCREEN));
    let after = shot(frame_with(&vault_cells, SCREEN));
    assert!(before.masked);
    let c = frame_change(&before.thumbnail, &after.thumbnail, None, false);
    assert_eq!(c.global_ratio, 0.0);
    assert!(!c.changed);

    // Un changement hors du coffre reste visible.
    let after = shot(frame_with(&[(5, 5)], SCREEN));
    let c = frame_change(&before.thumbnail, &after.thumbnail, None, false);
    assert_eq!(c.global_ratio, 1.0 / 16_000.0);
}
