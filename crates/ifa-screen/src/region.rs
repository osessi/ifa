//! Zone capture (« capture de zone »): one display captured through the same privacy checks as
//! the model's captures, masks painted black before anything leaves the crate, then the owner's
//! zone cropped out at full resolution. Pure logic, tested by `tests/region.rs`.
//!
//! The raw pixels never leave the crate: a [`ZoneShot`] only hands out PNG bytes of a crop of
//! its already-masked frame, and [`model_image`] turns the owner's (possibly annotated) PNG into
//! the model's JPEG.

use std::fmt;

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};

use crate::image::{covers_everything, pixel_boxes, prepare_image, PreparedImage, RawFrame};
use crate::types::{AppInfo, PrivacyReason, Rect};
use crate::{Result, ScreenError, MAX_IMAGE_LONG_EDGE};

/// Largest side of a zone PNG the core accepts back from the editor, in pixels (a 6K display).
pub const ZONE_MAX_SIDE: u32 = 8192;

/// `frame` cut to `rect` (global points), at the frame's own pixels per point. The rectangle is
/// clamped to the frame; partial pixels are kept whole. Nothing left (outside, empty or not
/// finite): `OutOfBounds`.
pub fn crop_region(frame: &RawFrame, rect: Rect) -> Result<RawFrame> {
    if ![rect.x, rect.y, rect.w, rect.h]
        .iter()
        .all(|v| v.is_finite())
    {
        return Err(ScreenError::OutOfBounds);
    }
    let region = frame.region();
    let Some(r) = rect.normalized().intersection(&region) else {
        return Err(ScreenError::OutOfBounds);
    };
    let boxes = pixel_boxes(frame, &[r])?;
    let Some(b) = boxes.first() else {
        return Err(ScreenError::OutOfBounds);
    };
    let (w, h) = (b.x1 - b.x0, b.y1 - b.y0);
    let stride = frame.width() as usize * 4;
    let mut bgra = Vec::with_capacity(w as usize * h as usize * 4);
    for y in b.y0..b.y1 {
        let row = y as usize * stride;
        bgra.extend_from_slice(&frame.bgra()[row + b.x0 as usize * 4..row + b.x1 as usize * 4]);
    }
    // The crop's own region: its whole pixels, back in points.
    let sx = region.w / f64::from(frame.width());
    let sy = region.h / f64::from(frame.height());
    let crop_region = Rect::new(
        region.x + f64::from(b.x0) * sx,
        region.y + f64::from(b.y0) * sy,
        f64::from(w) * sx,
        f64::from(h) * sy,
    );
    RawFrame::new(w, h, bgra, crop_region, frame.scale())
}

/// `frame` with every `mask` rectangle painted black (whole pixels). Everything masked: refused
/// (`PrivacyRefused(DeniedApp)`), never an all-black picture.
pub(crate) fn paint_masks(frame: RawFrame, mask: &[Rect]) -> Result<RawFrame> {
    let boxes = pixel_boxes(&frame, mask)?;
    if covers_everything(&boxes, frame.width(), frame.height()) {
        return Err(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp));
    }
    if boxes.is_empty() {
        return Ok(frame);
    }
    let (w, h, region, scale) = (frame.width(), frame.height(), frame.region(), frame.scale());
    let mut bgra = frame.into_bgra();
    let stride = w as usize * 4;
    for b in &boxes {
        for y in b.y0..b.y1 {
            let row = y as usize * stride;
            for px in bgra[row + b.x0 as usize * 4..row + b.x1 as usize * 4]
                .as_chunks_mut::<4>()
                .0
            {
                px.copy_from_slice(&[0, 0, 0, 255]);
            }
        }
    }
    RawFrame::new(w, h, bgra, region, scale)
}

/// One display captured for a zone, masks already painted: what the owner selects from.
pub struct ZoneShot {
    frame: RawFrame,
    /// The front app when it was taken: a paste goes back there.
    pub app: AppInfo,
    /// Source of the local-only app or page in front (as `screen.observe`).
    pub source: Option<String>,
    /// Only an on-device model may see it.
    pub local_only: bool,
    /// At least one area was blacked out.
    pub masked: bool,
}

impl ZoneShot {
    pub(crate) fn new(
        frame: RawFrame,
        app: AppInfo,
        source: Option<String>,
        local_only: bool,
        masked: bool,
    ) -> Self {
        Self {
            frame,
            app,
            source,
            local_only,
            masked,
        }
    }

    /// The display it covers, in global points.
    pub fn region(&self) -> Rect {
        self.frame.region()
    }

    /// The owner's zone `rect` (global points) as a full-resolution PNG.
    pub fn crop_png(&self, rect: Rect) -> Result<ZonePng> {
        let crop = crop_region(&self.frame, rect)?;
        Ok(ZonePng {
            png: encode_png(&crop)?,
            width: crop.width(),
            height: crop.height(),
            region: crop.region(),
        })
    }
}

impl fmt::Debug for ZoneShot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZoneShot")
            .field("frame", &self.frame)
            .field("local_only", &self.local_only)
            .field("masked", &self.masked)
            .finish_non_exhaustive()
    }
}

/// A cropped zone: PNG bytes (masks included), its size in pixels and where it was on screen.
#[derive(Clone, PartialEq)]
pub struct ZonePng {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub region: Rect,
}

impl fmt::Debug for ZonePng {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZonePng")
            .field("png_bytes", &self.png.len())
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

/// The owner's zone PNG (back from the editor, maybe annotated) checked and made into the
/// model's JPEG: it must decode as a PNG of exactly `expect` pixels (the cropped zone's size),
/// so the editor can only send the picture it was given, drawn on.
pub fn model_image(png: &[u8], expect: (u32, u32)) -> Result<PreparedImage> {
    let frame = decode_png(png, expect)?;
    prepare_image(&frame, &[], MAX_IMAGE_LONG_EDGE, 0)
}

/// Checks that `png` decodes as a PNG of exactly `expect` pixels (sides ≤ [`ZONE_MAX_SIDE`]).
pub fn check_png(png: &[u8], expect: (u32, u32)) -> Result<()> {
    decode_png(png, expect).map(|_| ())
}

fn decode_png(png: &[u8], expect: (u32, u32)) -> Result<RawFrame> {
    let invalid = |what: &str| ScreenError::InvalidInput(format!("image de la zone : {what}"));
    if expect.0 == 0 || expect.1 == 0 || expect.0 > ZONE_MAX_SIDE || expect.1 > ZONE_MAX_SIDE {
        return Err(invalid("taille hors limites"));
    }
    let decoded = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .map_err(|_| invalid("PNG illisible"))?;
    if (decoded.width(), decoded.height()) != expect {
        return Err(invalid("taille inattendue"));
    }
    let rgba = decoded.into_rgba8();
    let (w, h) = rgba.dimensions();
    let mut bgra = rgba.into_raw();
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    RawFrame::new(
        w,
        h,
        bgra,
        Rect::new(0.0, 0.0, f64::from(w), f64::from(h)),
        1.0,
    )
}

fn encode_png(frame: &RawFrame) -> Result<Vec<u8>> {
    let mut rgba = frame.bgra().to_vec();
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        // The capture is opaque: a stray alpha would make the PNG see-through when pasted.
        px[3] = 255;
    }
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(
            &rgba,
            frame.width(),
            frame.height(),
            ExtendedColorType::Rgba8,
        )
        .map_err(|e| ScreenError::Failed(format!("encodage PNG : {e}")))?;
    Ok(out)
}
