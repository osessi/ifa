//! Image brute capturée et image préparée pour le modèle : masques noirs,
//! réduction, encodage JPEG et budget de taille. Logique pure, testée par
//! `image/tests.rs` avec des images synthétiques.
//!
//! Les pixels d'une [`RawFrame`] ne sont lisibles que dans la crate : hors
//! d'elle, une image ne sort que par `prepare_image` (privée à la crate),
//! masques appliqués.

use std::fmt;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use image::RgbImage;

use crate::geometry::{fit, ImageSpace, MAX_IMAGE_LONG_EDGE};
use crate::types::{PrivacyReason, Rect};
use crate::{Result, ScreenError};

/// Taille maximale du JPEG, avant base64 (un message JSON-RPC fait 1 Mo au plus).
pub const MAX_IMAGE_BYTES: usize = 600_000;
/// Qualité JPEG d'abord essayée.
const QUALITY: u8 = 80;
/// Qualité de repli quand l'image dépasse le budget.
const FALLBACK_QUALITY: u8 = 65;
/// Grand côté de repli quand la qualité de repli ne suffit pas.
const FALLBACK_LONG_EDGE: u32 = 1024;

/// Image capturée, en pixels BGRA (8 bits par composante, lignes contiguës),
/// couvrant `region` (points globaux) à `scale` pixels par point.
///
/// Les pixels ne sont pas lisibles hors de la crate :
///
/// ```compile_fail,E0616
/// # use ifa_screen::{RawFrame, Rect};
/// let frame = RawFrame::new(1, 1, vec![0; 4], Rect::new(0.0, 0.0, 1.0, 1.0), 1.0).unwrap();
/// let _pixels = &frame.bgra;
/// ```
#[derive(Clone)]
pub struct RawFrame {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
    region: Rect,
    scale: f64,
}

impl RawFrame {
    /// Image `width × height` ; `bgra` doit faire `width × height × 4` octets,
    /// `region` être finie et non vide, `scale` fini et positif.
    pub fn new(width: u32, height: u32, bgra: Vec<u8>, region: Rect, scale: f64) -> Result<Self> {
        let invalid = |what: &str| Err(ScreenError::InvalidInput(format!("image brute : {what}")));
        if width == 0 || height == 0 {
            return invalid("image vide");
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4));
        if expected != Some(bgra.len()) {
            return invalid("taille du tampon incohérente");
        }
        let finite = [region.x, region.y, region.w, region.h]
            .iter()
            .all(|v| v.is_finite());
        if !finite || region.w <= 0.0 || region.h <= 0.0 {
            return invalid("région vide ou invalide");
        }
        if !scale.is_finite() || scale <= 0.0 {
            return invalid("échelle invalide");
        }
        Ok(Self {
            width,
            height,
            bgra,
            region,
            scale,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn region(&self) -> Rect {
        self.region
    }

    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// Pixels BGRA, non masqués : réservés à la crate.
    pub(crate) fn bgra(&self) -> &[u8] {
        &self.bgra
    }

    /// Takes the pixels (to paint them): reserved to the crate.
    pub(crate) fn into_bgra(self) -> Vec<u8> {
        self.bgra
    }
}

impl fmt::Debug for RawFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawFrame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("region", &self.region)
            .field("scale", &self.scale)
            .finish_non_exhaustive()
    }
}

/// Image prête pour le modèle : JPEG d'au plus [`MAX_IMAGE_BYTES`] octets et
/// son repère.
#[derive(Clone, PartialEq)]
pub struct PreparedImage {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub space: ImageSpace,
}

impl fmt::Debug for PreparedImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedImage")
            .field("jpeg_bytes", &self.jpeg.len())
            .field("width", &self.width)
            .field("height", &self.height)
            .field("space", &self.space)
            .finish()
    }
}

/// Prépare `frame` pour le modèle :
///
/// 1. les zones de `mask` (points globaux) sont remplies de noir — tout pixel
///    touché, même en partie, l'est entièrement ; une image entièrement
///    masquée est refusée (`PrivacyRefused(DeniedApp)`), pas envoyée noire ;
///    un masque non fini est refusé (`InvalidInput`) ;
/// 2. l'image est réduite (filtre triangle) pour que son grand côté fasse au
///    plus `max_long_edge` (borné à [`MAX_IMAGE_LONG_EDGE`]) ;
/// 3. JPEG qualité 80 ; au-delà de [`MAX_IMAGE_BYTES`], qualité 65 ; puis
///    grand côté 1024 ; toujours trop gros : `Failed("image_too_large")`.
pub(crate) fn prepare_image(
    frame: &RawFrame,
    mask: &[Rect],
    max_long_edge: u32,
    layout_fingerprint: u64,
) -> Result<PreparedImage> {
    if max_long_edge == 0 {
        return Err(ScreenError::InvalidInput(
            "grand côté maximal nul".to_string(),
        ));
    }
    let max_long_edge = max_long_edge.min(MAX_IMAGE_LONG_EDGE);
    let boxes = pixel_boxes(frame, mask)?;
    if covers_everything(&boxes, frame.width, frame.height) {
        return Err(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp));
    }
    let masked = masked_rgb(frame, &boxes);

    let attempts = [
        (max_long_edge, QUALITY),
        (max_long_edge, FALLBACK_QUALITY),
        (max_long_edge.min(FALLBACK_LONG_EDGE), FALLBACK_QUALITY),
    ];
    let mut resized: Option<(u32, RgbImage)> = None;
    for (edge, quality) in attempts {
        if resized.as_ref().map(|(e, _)| *e) != Some(edge) {
            resized = Some((edge, downscale(&masked, edge)));
        }
        let (_, img) = resized.as_ref().expect("image réduite");
        let jpeg = encode(img, quality)?;
        if jpeg.len() <= MAX_IMAGE_BYTES {
            let (width, height) = img.dimensions();
            return Ok(PreparedImage {
                jpeg,
                width,
                height,
                space: ImageSpace {
                    region: frame.region,
                    image_w: width,
                    image_h: height,
                    layout_fingerprint,
                },
            });
        }
    }
    Err(ScreenError::Failed("image_too_large".to_string()))
}

/// Zone masquée en pixels de l'image : `x0..x1`, `y0..y1`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PixelBox {
    pub(crate) x0: u32,
    pub(crate) y0: u32,
    pub(crate) x1: u32,
    pub(crate) y1: u32,
}

/// Masques convertis en pixels, élargis aux pixels entiers et bornés à
/// l'image ; ceux hors de l'image sont ignorés.
pub(crate) fn pixel_boxes(frame: &RawFrame, mask: &[Rect]) -> Result<Vec<PixelBox>> {
    let (w, h) = (f64::from(frame.width), f64::from(frame.height));
    let sx = w / frame.region.w;
    let sy = h / frame.region.h;
    let mut out = Vec::with_capacity(mask.len());
    for m in mask {
        if ![m.x, m.y, m.w, m.h].iter().all(|v| v.is_finite()) {
            return Err(ScreenError::InvalidInput("masque non fini".to_string()));
        }
        let m = m.normalized();
        let to_px = |v: f64, max: f64| v.clamp(0.0, max) as u32;
        let x0 = to_px(((m.x - frame.region.x) * sx).floor(), w);
        let x1 = to_px(((m.x + m.w - frame.region.x) * sx).ceil(), w);
        let y0 = to_px(((m.y - frame.region.y) * sy).floor(), h);
        let y1 = to_px(((m.y + m.h - frame.region.y) * sy).ceil(), h);
        if x1 > x0 && y1 > y0 {
            out.push(PixelBox { x0, y0, x1, y1 });
        }
    }
    Ok(out)
}

/// Vrai si l'union des zones couvre toute l'image `w × h`.
pub(crate) fn covers_everything(boxes: &[PixelBox], w: u32, h: u32) -> bool {
    if boxes.is_empty() {
        return false;
    }
    // Bandes horizontales entre bords de zones : dans chacune, les zones
    // actives sont les mêmes sur toutes les lignes.
    let mut edges: Vec<u32> = boxes.iter().flat_map(|b| [b.y0, b.y1]).collect();
    edges.extend([0, h]);
    edges.sort_unstable();
    edges.dedup();
    edges.windows(2).all(|band| {
        let y = band[0];
        let mut spans: Vec<(u32, u32)> = boxes
            .iter()
            .filter(|b| b.y0 <= y && y < b.y1)
            .map(|b| (b.x0, b.x1))
            .collect();
        spans.sort_unstable();
        let mut reached = 0;
        for (x0, x1) in spans {
            if x0 > reached {
                return false;
            }
            reached = reached.max(x1);
        }
        reached >= w
    })
}

/// Image RGB (alpha ignoré) avec les zones masquées en noir.
fn masked_rgb(frame: &RawFrame, boxes: &[PixelBox]) -> RgbImage {
    let mut rgb = Vec::with_capacity(frame.width as usize * frame.height as usize * 3);
    for px in frame.bgra.as_chunks::<4>().0 {
        rgb.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    let stride = frame.width as usize * 3;
    for b in boxes {
        for y in b.y0..b.y1 {
            let row = y as usize * stride;
            rgb[row + b.x0 as usize * 3..row + b.x1 as usize * 3].fill(0);
        }
    }
    RgbImage::from_raw(frame.width, frame.height, rgb).expect("tampon RGB de la bonne taille")
}

/// Réduction à `fit(...)` (jamais d'agrandissement).
fn downscale(img: &RgbImage, max_long_edge: u32) -> RgbImage {
    let (w, h) = img.dimensions();
    let (tw, th) = fit(
        Rect::new(0.0, 0.0, f64::from(w), f64::from(h)),
        1.0,
        max_long_edge,
    );
    if (tw, th) == (w, h) {
        img.clone()
    } else {
        imageops::resize(img, tw, th, FilterType::Triangle)
    }
}

fn encode(img: &RgbImage, quality: u8) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality)
        .encode_image(img)
        .map_err(|e| ScreenError::Failed(format!("encodage JPEG : {e}")))?;
    Ok(out)
}

#[cfg(test)]
mod tests;
