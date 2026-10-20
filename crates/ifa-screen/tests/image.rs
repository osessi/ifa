//! Préparation de l'image envoyée au modèle : masques, réduction, encodage
//! JPEG et budget de taille. Images synthétiques générées ici, sans OS.

use ifa_screen::{
    prepare_image, CaptureRequest, CaptureTarget, Point, PreparedImage, PrivacyReason, RawFrame,
    Rect, ScreenError, MAX_IMAGE_BYTES, MAX_IMAGE_LONG_EDGE,
};

/// Image unie `w × h` (BGRA) couvrant `region`.
fn solid(w: u32, h: u32, bgra: [u8; 4], region: Rect, scale: f64) -> RawFrame {
    let pixels = bgra.repeat((w * h) as usize);
    RawFrame::new(w, h, pixels, region, scale).unwrap()
}

/// Bruit pseudo-aléatoire (xorshift), reproductible.
fn noise(w: u32, h: u32, region: Rect, scale: f64) -> RawFrame {
    noise_with_amplitude(w, h, region, scale, 256)
}

/// Bruit d'amplitude `amp` autour du gris moyen.
fn noise_with_amplitude(w: u32, h: u32, region: Rect, scale: f64, amp: u64) -> RawFrame {
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..w * h {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let b = state.to_le_bytes();
        let level = |v: u8| (128 + u64::from(v) % amp - amp / 2) as u8;
        pixels.extend_from_slice(&[level(b[0]), level(b[1]), level(b[2]), 255]);
    }
    RawFrame::new(w, h, pixels, region, scale).unwrap()
}

/// Tables de quantification (segments DQT) : elles ne dépendent que de la
/// qualité d'encodage.
fn quant_tables(jpeg: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 2;
    while i + 4 <= jpeg.len() && jpeg[i] == 0xff {
        let marker = jpeg[i + 1];
        let len = usize::from(u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]));
        if marker == 0xdb {
            out.extend_from_slice(&jpeg[i + 4..i + 2 + len]);
        }
        if marker == 0xda {
            break; // début des données
        }
        i += 2 + len;
    }
    assert!(!out.is_empty(), "aucune table de quantification");
    out
}

fn decode(img: &PreparedImage) -> image::RgbImage {
    image::load_from_memory_with_format(&img.jpeg, image::ImageFormat::Jpeg)
        .expect("JPEG valide")
        .to_rgb8()
}

fn is_black(p: &image::Rgb<u8>) -> bool {
    p.0.iter().all(|&c| c < 24)
}

fn is_white(p: &image::Rgb<u8>) -> bool {
    p.0.iter().all(|&c| c > 231)
}

const WHITE: [u8; 4] = [255, 255, 255, 255];

#[test]
fn mask_blacks_out_region() {
    let frame = solid(200, 100, WHITE, Rect::new(0.0, 0.0, 100.0, 50.0), 2.0);
    let img = prepare_image(&frame, &[Rect::new(10.0, 10.0, 20.0, 20.0)], 1280, 7).unwrap();
    assert_eq!((img.width, img.height), (200, 100));
    let px = decode(&img);
    assert_eq!(px.dimensions(), (200, 100));
    // Les bords du masque peuvent baver d'un ou deux pixels (JPEG) : on
    // vérifie l'intérieur et l'extérieur avec une marge.
    for y in 0..100 {
        for x in 0..200 {
            let p = px.get_pixel(x, y);
            let inside = (20..60).contains(&x) && (20..60).contains(&y);
            let near_edge = (17..63).contains(&x) && (17..63).contains(&y) && !inside
                || inside && !((23..57).contains(&x) && (23..57).contains(&y));
            if near_edge {
                continue;
            }
            if inside {
                assert!(is_black(p), "({x}, {y}) devrait être noir : {p:?}");
            } else {
                assert!(is_white(p), "({x}, {y}) devrait être blanc : {p:?}");
            }
        }
    }
}

#[test]
fn mask_offset_region_and_partial_pixels_are_covered() {
    // Région décalée (écran secondaire à gauche) : le masque est en points
    // globaux ; un masque à cheval sur un pixel le noircit entièrement.
    let region = Rect::new(-100.0, 20.0, 100.0, 50.0);
    let frame = solid(200, 100, WHITE, region, 2.0);
    let img = prepare_image(&frame, &[Rect::new(-89.75, 30.25, 9.5, 9.5)], 1280, 0).unwrap();
    let px = decode(&img);
    // −89,75 → pixel 20,5 et −80,25 → 39,5 : bornes élargies à 20..40.
    for y in 22..38 {
        for x in 22..38 {
            assert!(is_black(px.get_pixel(x, y)), "({x}, {y})");
        }
    }
    assert!(is_white(px.get_pixel(5, 5)));
    assert!(is_white(px.get_pixel(150, 80)));
}

#[test]
fn mask_outside_region_is_ignored() {
    let frame = solid(200, 100, WHITE, Rect::new(0.0, 0.0, 100.0, 50.0), 2.0);
    let img = prepare_image(&frame, &[Rect::new(500.0, 500.0, 20.0, 20.0)], 1280, 0).unwrap();
    let px = decode(&img);
    assert!(px.pixels().all(is_white));
}

#[test]
fn fully_masked_frame_is_refused_not_blacked_out() {
    let region = Rect::new(0.0, 0.0, 100.0, 50.0);
    let frame = solid(200, 100, WHITE, region, 2.0);
    // Un masque qui déborde de la région.
    assert_eq!(
        prepare_image(&frame, &[Rect::new(-5.0, -5.0, 200.0, 200.0)], 1280, 0),
        Err(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp))
    );
    // Deux masques qui, ensemble, couvrent tout.
    let halves = [
        Rect::new(0.0, 0.0, 60.0, 50.0),
        Rect::new(40.0, 0.0, 60.0, 50.0),
    ];
    assert_eq!(
        prepare_image(&frame, &halves, 1280, 0),
        Err(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp))
    );
    // Presque tout : permis, une ligne reste visible.
    let almost = [Rect::new(0.0, 0.0, 100.0, 49.0)];
    assert!(prepare_image(&frame, &almost, 1280, 0).is_ok());
}

#[test]
fn invalid_mask_fails_closed() {
    let frame = solid(200, 100, WHITE, Rect::new(0.0, 0.0, 100.0, 50.0), 2.0);
    for bad in [
        Rect::new(f64::NAN, 0.0, 10.0, 10.0),
        Rect::new(0.0, 0.0, f64::INFINITY, 10.0),
    ] {
        assert!(
            matches!(
                prepare_image(&frame, &[bad], 1280, 0),
                Err(ScreenError::InvalidInput(_))
            ),
            "{bad:?}"
        );
    }
}

#[test]
fn downscale_respects_long_edge() {
    let frame = solid(
        3024,
        1964,
        [40, 120, 200, 255],
        Rect::new(0.0, 0.0, 1512.0, 982.0),
        2.0,
    );
    let img = prepare_image(&frame, &[], MAX_IMAGE_LONG_EDGE, 0).unwrap();
    assert_eq!((img.width, img.height), (1280, 831));
    assert_eq!(decode(&img).dimensions(), (1280, 831));
    assert_eq!((img.space.image_w, img.space.image_h), (1280, 831));
}

#[test]
fn never_upscales_and_caps_long_edge() {
    let frame = solid(300, 200, WHITE, Rect::new(0.0, 0.0, 300.0, 200.0), 1.0);
    let img = prepare_image(&frame, &[], 1280, 0).unwrap();
    assert_eq!((img.width, img.height), (300, 200));
    // Au-delà du maximum du protocole : ramené au maximum.
    let big = solid(3000, 1000, WHITE, Rect::new(0.0, 0.0, 3000.0, 1000.0), 1.0);
    let img = prepare_image(&big, &[], 4000, 0).unwrap();
    assert_eq!(img.width, MAX_IMAGE_LONG_EDGE);
    // Zéro : invalide.
    assert!(matches!(
        prepare_image(&frame, &[], 0, 0),
        Err(ScreenError::InvalidInput(_))
    ));
}

#[test]
fn budget_falls_back_to_quality_then_size() {
    let frame = noise(2880, 1800, Rect::new(0.0, 0.0, 1440.0, 900.0), 2.0);
    let img = prepare_image(&frame, &[], MAX_IMAGE_LONG_EDGE, 0).unwrap();
    assert!(
        img.jpeg.len() <= MAX_IMAGE_BYTES,
        "{} octets",
        img.jpeg.len()
    );
    assert_eq!(decode(&img).dimensions(), (img.width, img.height));
    // Réduit à 1024 seulement si la qualité 65 ne suffit pas à 1280.
    assert!(matches!((img.width, img.height), (1280, 800) | (1024, 640)));
}

#[test]
fn raw_noise_needs_smaller_size() {
    // Bruit à la taille finale (aucune réduction ne le lisse) : ni la qualité
    // 80 ni la qualité 65 ne tiennent à 1280, l'image passe à 1024.
    let frame = noise(1280, 800, Rect::new(0.0, 0.0, 1280.0, 800.0), 1.0);
    let img = prepare_image(&frame, &[], MAX_IMAGE_LONG_EDGE, 0).unwrap();
    assert!(
        img.jpeg.len() <= MAX_IMAGE_BYTES,
        "{} octets",
        img.jpeg.len()
    );
    assert_eq!((img.width, img.height), (1024, 640));
    assert_eq!(decode(&img).dimensions(), (1024, 640));
}

#[test]
fn quality_fallback_keeps_size() {
    // Assez de bruit pour dépasser le budget en qualité 80, pas en qualité 65.
    let region = Rect::new(0.0, 0.0, 1280.0, 800.0);
    let mid = prepare_image(
        &noise_with_amplitude(1280, 800, region, 1.0, 96),
        &[],
        1280,
        0,
    )
    .unwrap();
    assert_eq!((mid.width, mid.height), (1280, 800));
    assert!(mid.jpeg.len() <= MAX_IMAGE_BYTES);
    // Image légère : qualité 80 ; bruit pur réduit à 1024 : qualité 65.
    let light = prepare_image(
        &noise_with_amplitude(1280, 800, region, 1.0, 16),
        &[],
        1280,
        0,
    )
    .unwrap();
    let heavy = prepare_image(&noise(1280, 800, region, 1.0), &[], 1280, 0).unwrap();
    assert_eq!((light.width, heavy.width), (1280, 1024));
    assert_ne!(quant_tables(&light.jpeg), quant_tables(&heavy.jpeg));
    assert_eq!(
        quant_tables(&mid.jpeg),
        quant_tables(&heavy.jpeg),
        "qualité 65"
    );
}

#[test]
fn too_large_even_at_1024_fails() {
    // Bruit de 1024 × 1024 sans réduction possible : trop gros à tous les essais.
    let frame = noise(1024, 1024, Rect::new(0.0, 0.0, 1024.0, 1024.0), 1.0);
    let r = prepare_image(&frame, &[], 1024, 0);
    assert_eq!(r, Err(ScreenError::Failed("image_too_large".into())));
}

#[test]
fn simple_image_keeps_full_size() {
    let frame = solid(2880, 1800, WHITE, Rect::new(0.0, 0.0, 1440.0, 900.0), 2.0);
    let img = prepare_image(&frame, &[], MAX_IMAGE_LONG_EDGE, 0).unwrap();
    assert_eq!((img.width, img.height), (1280, 800));
    assert!(img.jpeg.len() <= MAX_IMAGE_BYTES);
    assert!(img.jpeg.starts_with(&[0xff, 0xd8]), "en-tête JPEG");
}

#[test]
fn prepared_space_maps_back() {
    let region = Rect::new(-1920.0, -100.0, 1920.0, 1080.0);
    let frame = solid(3840, 2160, WHITE, region, 2.0);
    let img = prepare_image(&frame, &[], MAX_IMAGE_LONG_EDGE, 42).unwrap();
    assert_eq!(img.space.region, region);
    assert_eq!(img.space.layout_fingerprint, 42);
    assert_eq!(
        (img.space.image_w, img.space.image_h),
        (img.width, img.height)
    );
    let center = Point {
        x: f64::from(img.width) / 2.0,
        y: f64::from(img.height) / 2.0,
    };
    assert_eq!(img.space.to_global(center).unwrap(), region.center());
}

#[test]
fn raw_frame_rejects_inconsistent_input() {
    let region = Rect::new(0.0, 0.0, 10.0, 10.0);
    // Taille du tampon ≠ largeur × hauteur × 4.
    assert!(matches!(
        RawFrame::new(10, 10, vec![0; 399], region, 1.0),
        Err(ScreenError::InvalidInput(_))
    ));
    // Image vide.
    assert!(matches!(
        RawFrame::new(0, 10, vec![], region, 1.0),
        Err(ScreenError::InvalidInput(_))
    ));
    // Région vide ou non finie, échelle non positive.
    for (r, s) in [
        (Rect::new(0.0, 0.0, 0.0, 10.0), 1.0),
        (Rect::new(f64::NAN, 0.0, 10.0, 10.0), 1.0),
        (region, 0.0),
        (region, f64::NAN),
    ] {
        assert!(
            matches!(
                RawFrame::new(10, 10, vec![0; 400], r, s),
                Err(ScreenError::InvalidInput(_))
            ),
            "{r:?} {s}"
        );
    }
    let ok = RawFrame::new(10, 10, vec![0; 400], region, 1.0).unwrap();
    assert_eq!((ok.width(), ok.height()), (10, 10));
    assert_eq!(ok.region(), region);
    assert_eq!(ok.scale(), 1.0);
}

#[test]
fn raw_frame_debug_omits_pixels() {
    let frame = solid(4, 4, [1, 2, 3, 255], Rect::new(0.0, 0.0, 4.0, 4.0), 1.0);
    let text = format!("{frame:?}");
    assert!(text.contains("width: 4"), "{text}");
    assert!(!text.contains("[1, 2, 3"), "{text}");
}

#[test]
fn capture_request_targets() {
    let req = CaptureRequest {
        target: CaptureTarget::FrontWindow,
        exclude_pids: vec![900],
    };
    assert_eq!(req.target, CaptureTarget::FrontWindow);
    assert_ne!(CaptureTarget::Display(1), CaptureTarget::Window(1));
}
