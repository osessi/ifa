//! Géométrie : écrans Retina, multi-écrans, image réduite ↔ points globaux.

use ifa_screen::{
    fit, DisplayInfo, DisplayLayout, ImageSpace, Point, Rect, ScreenError, MAX_IMAGE_LONG_EDGE,
};

fn p(x: f64, y: f64) -> Point {
    Point { x, y }
}

fn display(id: u32, bounds: Rect, scale: f64, is_main: bool) -> DisplayInfo {
    DisplayInfo {
        id,
        bounds,
        pixel_w: (bounds.w * scale) as u32,
        pixel_h: (bounds.h * scale) as u32,
        scale,
        is_main,
    }
}

fn assert_close(a: Point, b: Point, tol: f64) {
    assert!(
        (a.x - b.x).abs() <= tol && (a.y - b.y).abs() <= tol,
        "{a:?} ≠ {b:?} (tolérance {tol})"
    );
}

#[test]
fn retina_roundtrip() {
    let screen = Rect::new(0.0, 0.0, 1440.0, 900.0);
    let (w, h) = fit(screen, 2.0, MAX_IMAGE_LONG_EDGE);
    assert_eq!((w, h), (1280, 800));
    let space = ImageSpace {
        region: screen,
        image_w: w,
        image_h: h,
        layout_fingerprint: 1,
    };
    assert_eq!(space.to_global(p(640.0, 400.0)), Ok(p(720.0, 450.0)));
    for px in [p(0.0, 0.0), p(1.0, 1.0), p(333.3, 777.7), p(1279.0, 799.0)] {
        let global = space.to_global(px).unwrap();
        let back = space.to_image(global).expect("point dans la région");
        assert_close(back, px, 0.5);
    }
}

#[test]
fn secondary_display_negative_origin() {
    let main = display(1, Rect::new(0.0, 0.0, 1440.0, 900.0), 2.0, true);
    let left = display(2, Rect::new(-1920.0, 0.0, 1920.0, 1080.0), 1.0, false);
    let layout = DisplayLayout {
        displays: vec![main, left],
    };
    assert_eq!(layout.display_at(p(-1000.0, 10.0)).map(|d| d.id), Some(2));
    assert_eq!(layout.display_at(p(0.0, 0.0)).map(|d| d.id), Some(1));
    assert_eq!(layout.display_at(p(-0.5, 0.0)).map(|d| d.id), Some(2));
    assert_eq!(layout.display_at(p(100.0, 1000.0)), None);

    let (w, h) = fit(left.bounds, left.scale, MAX_IMAGE_LONG_EDGE);
    assert_eq!((w, h), (1280, 720));
    let space = ImageSpace {
        region: left.bounds,
        image_w: w,
        image_h: h,
        layout_fingerprint: layout.fingerprint(),
    };
    assert_eq!(space.to_global(p(0.0, 0.0)), Ok(p(-1920.0, 0.0)));
    assert_eq!(space.to_global(p(640.0, 360.0)), Ok(p(-960.0, 540.0)));
    assert_eq!(space.to_image(p(-960.0, 540.0)), Some(p(640.0, 360.0)));
}

#[test]
fn window_region_offset() {
    let window = Rect::new(200.0, 100.0, 800.0, 600.0);
    let (w, h) = fit(window, 1.0, MAX_IMAGE_LONG_EDGE);
    let space = ImageSpace {
        region: window,
        image_w: w,
        image_h: h,
        layout_fingerprint: 1,
    };
    assert_eq!(space.to_global(p(0.0, 0.0)), Ok(p(200.0, 100.0)));
    assert_eq!(space.to_global(p(400.0, 300.0)), Ok(p(600.0, 400.0)));
    // Hors de la fenêtre capturée : pas de point image.
    assert_eq!(space.to_image(p(199.0, 150.0)), None);
    assert_eq!(space.to_image(p(1000.0, 150.0)), None);
    assert_eq!(space.to_image(p(500.0, 700.0)), None);
}

#[test]
fn fit_never_upscales() {
    assert_eq!(
        fit(Rect::new(0.0, 0.0, 800.0, 600.0), 1.0, 1280),
        (800, 600)
    );
    assert_eq!(
        fit(Rect::new(0.0, 0.0, 1512.0, 982.0), 2.0, 1280),
        (1280, 831)
    );
    // Portrait : le grand côté est la hauteur.
    assert_eq!(
        fit(Rect::new(0.0, 0.0, 982.0, 1512.0), 2.0, 1280),
        (831, 1280)
    );
    // Exactement à la limite : inchangé.
    assert_eq!(
        fit(Rect::new(0.0, 0.0, 640.0, 400.0), 2.0, 1280),
        (1280, 800)
    );
    // Bande très fine : jamais zéro pixel.
    assert_eq!(fit(Rect::new(0.0, 0.0, 10000.0, 1.0), 1.0, 1280), (1280, 1));
    // Région vide : image vide.
    assert_eq!(fit(Rect::new(0.0, 0.0, 0.0, 600.0), 1.0, 1280), (0, 0));
}

#[test]
fn fit_non_finite_gives_empty_image() {
    let r = Rect::new(0.0, 0.0, 800.0, 600.0);
    assert_eq!(fit(r, f64::INFINITY, 1280), (0, 0));
    assert_eq!(fit(r, f64::NAN, 1280), (0, 0));
    assert_eq!(
        fit(Rect::new(0.0, 0.0, f64::INFINITY, 600.0), 1.0, 1280),
        (0, 0)
    );
    assert_eq!(fit(Rect::new(0.0, 0.0, 800.0, f64::MAX), 2.0, 1280), (0, 0));
}

#[test]
fn out_of_bounds_rejected() {
    let space = ImageSpace {
        region: Rect::new(0.0, 0.0, 1440.0, 900.0),
        image_w: 1280,
        image_h: 800,
        layout_fingerprint: 1,
    };
    for px in [
        p(1281.0, 10.0),
        p(1280.0, 10.0),
        p(10.0, 800.0),
        p(-1.0, 10.0),
        p(10.0, -0.1),
        p(f64::NAN, 10.0),
        p(10.0, f64::INFINITY),
    ] {
        assert_eq!(space.to_global(px), Err(ScreenError::OutOfBounds), "{px:?}");
    }
    assert!(space.to_global(p(1279.9, 799.9)).is_ok());

    let empty = ImageSpace {
        region: Rect::new(0.0, 0.0, 0.0, 0.0),
        image_w: 0,
        image_h: 0,
        layout_fingerprint: 1,
    };
    assert_eq!(empty.to_global(p(0.0, 0.0)), Err(ScreenError::OutOfBounds));
    assert_eq!(empty.to_image(p(0.0, 0.0)), None);
}

#[test]
fn display_change_invalidates_snapshot() {
    let main = display(1, Rect::new(0.0, 0.0, 1440.0, 900.0), 2.0, true);
    let left = display(2, Rect::new(-1920.0, 0.0, 1920.0, 1080.0), 1.0, false);
    let both = DisplayLayout {
        displays: vec![main, left],
    };

    // Même configuration : même empreinte, quel que soit l'ordre de la liste.
    let reordered = DisplayLayout {
        displays: vec![left, main],
    };
    assert_eq!(both.fingerprint(), both.clone().fingerprint());
    assert_eq!(both.fingerprint(), reordered.fingerprint());

    // Échelle changée.
    let rescaled = DisplayLayout {
        displays: vec![display(1, main.bounds, 1.0, true), left],
    };
    assert_ne!(both.fingerprint(), rescaled.fingerprint());

    // Écran retiré.
    let unplugged = DisplayLayout {
        displays: vec![main],
    };
    assert_ne!(both.fingerprint(), unplugged.fingerprint());

    // Écran déplacé ou résolution changée.
    let moved = DisplayLayout {
        displays: vec![
            main,
            display(2, Rect::new(1440.0, 0.0, 1920.0, 1080.0), 1.0, false),
        ],
    };
    assert_ne!(both.fingerprint(), moved.fingerprint());
    let resized = DisplayLayout {
        displays: vec![
            display(1, Rect::new(0.0, 0.0, 1280.0, 800.0), 2.0, true),
            left,
        ],
    };
    assert_ne!(both.fingerprint(), resized.fingerprint());

    // Même place, autre écran.
    let swapped = DisplayLayout {
        displays: vec![main, DisplayInfo { id: 3, ..left }],
    };
    assert_ne!(both.fingerprint(), swapped.fingerprint());

    // Aucun écran.
    assert_ne!(
        DisplayLayout { displays: vec![] }.fingerprint(),
        unplugged.fingerprint()
    );
}

#[test]
fn display_info_scale_from_native_pixels() {
    let retina = DisplayInfo::from_native(7, Rect::new(0.0, 0.0, 1512.0, 982.0), 3024, 1964, true);
    assert_eq!(retina.scale, 2.0);
    assert_eq!((retina.pixel_w, retina.pixel_h), (3024, 1964));
    assert_eq!(retina.id, 7);
    assert!(retina.is_main);

    let standard = DisplayInfo::from_native(
        8,
        Rect::new(-1920.0, 0.0, 1920.0, 1080.0),
        1920,
        1080,
        false,
    );
    assert_eq!(standard.scale, 1.0);

    // Bornes vides ou pixels inconnus : échelle 1 par défaut.
    let unknown = DisplayInfo::from_native(9, Rect::new(0.0, 0.0, 0.0, 0.0), 0, 0, false);
    assert_eq!(unknown.scale, 1.0);
}

#[test]
fn display_layout_serializes_camel_case() {
    let layout = DisplayLayout {
        displays: vec![display(1, Rect::new(0.0, 0.0, 1440.0, 900.0), 2.0, true)],
    };
    let json = serde_json::to_string(&layout).unwrap();
    assert_eq!(
        json,
        r#"{"displays":[{"id":1,"bounds":{"x":0.0,"y":0.0,"w":1440.0,"h":900.0},"pixelW":2880,"pixelH":1800,"scale":2.0,"isMain":true}]}"#
    );
    let back: DisplayLayout = serde_json::from_str(&json).unwrap();
    assert_eq!(back, layout);
}
