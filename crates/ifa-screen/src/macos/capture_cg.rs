//! Capture de repli par `CGWindowListCreateImage` (macOS 12.3–13, ou échec
//! de ScreenCaptureKit), résolue par `dlsym` car obsolète dans le SDK
//! macOS 15. Les processus exclus ne peuvent pas être retirés : les masques
//! de la confidentialité les couvrent. Outils communs aux deux captures :
//! vérification de l'autorisation, résolution de la cible, conversion en BGRA.

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    kCGNullWindowID, CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGPreflightScreenCaptureAccess, CGWindowID, CGWindowImageOption,
    CGWindowListOption,
};

use crate::capture::{front_window, CaptureRequest, CaptureTarget, ScreenCapture};
use crate::geometry::DisplaySource;
use crate::image::RawFrame;
use crate::macos::displays::MacDisplays;
use crate::macos::windows::MacWindows;
use crate::privacy::WindowSource;
use crate::types::{Permission, Rect};
use crate::{Result, ScreenError};

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct MacCaptureCg;

impl ScreenCapture for MacCaptureCg {
    fn capture(&self, req: &CaptureRequest) -> Result<RawFrame> {
        ensure_permission()?;
        capture(req)
    }
}

/// Sans Enregistrement de l'écran, aucune API de capture n'est appelée :
/// elles afficheraient une invite.
pub(crate) fn ensure_permission() -> Result<()> {
    // Lecture d'état, sans invite.
    if CGPreflightScreenCaptureAccess() {
        Ok(())
    } else {
        Err(ScreenError::PermissionMissing(Permission::ScreenRecording))
    }
}

/// Cible résolue : identifiant, région en points globaux, pixels par point.
pub(crate) enum Resolved {
    Display { id: u32, region: Rect, scale: f64 },
    Window { id: u32, region: Rect, scale: f64 },
}

/// Résout la cible avec Core Graphics (sans invite).
pub(crate) fn resolve(target: CaptureTarget) -> Result<Resolved> {
    let layout = MacDisplays.layout()?;
    let max_scale = layout
        .displays
        .iter()
        .map(|d| d.scale)
        .fold(1.0_f64, f64::max);
    let window = |id: u32, windows: &[crate::types::WindowInfo]| -> Result<Resolved> {
        let w = windows
            .iter()
            .find(|w| w.id == id)
            .ok_or_else(|| ScreenError::Failed(format!("fenêtre {id} introuvable")))?;
        let scale = layout
            .display_at(w.bounds.center())
            .map_or(max_scale, |d| d.scale);
        Ok(Resolved::Window {
            id,
            region: w.bounds,
            scale,
        })
    };
    match target {
        CaptureTarget::Display(id) => {
            let d = layout
                .displays
                .iter()
                .find(|d| d.id == id)
                .ok_or_else(|| ScreenError::Failed(format!("écran {id} introuvable")))?;
            Ok(Resolved::Display {
                id,
                region: d.bounds,
                scale: d.scale,
            })
        }
        CaptureTarget::Window(id) => window(id, &MacWindows.windows()?),
        CaptureTarget::FrontWindow => {
            let front = MacWindows
                .frontmost()?
                .ok_or_else(|| ScreenError::Failed("aucune application active".into()))?;
            let windows = MacWindows.windows()?;
            let id = front_window(&windows, &front)
                .ok_or_else(|| ScreenError::Failed("aucune fenêtre active".into()))?
                .id;
            window(id, &windows)
        }
    }
}

fn cg_rect(r: Rect) -> CGRect {
    CGRect::new(CGPoint::new(r.x, r.y), CGSize::new(r.w, r.h))
}

type CreateImageFn = unsafe extern "C-unwind" fn(
    CGRect,
    CGWindowListOption,
    CGWindowID,
    CGWindowImageOption,
) -> Option<NonNull<CGImage>>;

/// `CGWindowListCreateImage`, si le système la fournit encore.
fn create_image_fn() -> Option<CreateImageFn> {
    // SAFETY : recherche d'un symbole par son nom, chaîne terminée par NUL.
    let sym = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"CGWindowListCreateImage".as_ptr()) };
    if sym.is_null() {
        return None;
    }
    // SAFETY : le symbole est la fonction C de Core Graphics, de signature
    // (CGRect, uint32_t, uint32_t, uint32_t) -> CGImageRef (+1).
    Some(unsafe { std::mem::transmute::<*mut c_void, CreateImageFn>(sym) })
}

/// Capture de repli ; `req.exclude_pids` est ignoré (les masques le remplacent).
pub(crate) fn capture(req: &CaptureRequest) -> Result<RawFrame> {
    let create = create_image_fn().ok_or_else(|| {
        ScreenError::Failed("capture de repli indisponible sur ce système".into())
    })?;
    let (bounds, list, window_id, options, region) = match resolve(req.target)? {
        Resolved::Display { region, .. } => (
            cg_rect(region),
            CGWindowListOption::OptionOnScreenOnly,
            kCGNullWindowID,
            CGWindowImageOption::BestResolution,
            region,
        ),
        Resolved::Window { id, region, .. } => (
            // CGRectNull : les bornes de la fenêtre.
            CGRect::new(
                CGPoint::new(f64::INFINITY, f64::INFINITY),
                CGSize::new(0.0, 0.0),
            ),
            CGWindowListOption::OptionIncludingWindow,
            id,
            CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::BestResolution,
            region,
        ),
    };
    // SAFETY : arguments valides ; l'image rendue nous appartient (+1).
    let image = unsafe { create(bounds, list, window_id, options) }
        .ok_or_else(|| ScreenError::Failed("capture impossible".into()))?;
    // SAFETY : pointeur non nul rendu par une fonction « Create ».
    let image = unsafe { CFRetained::from_raw(image) };
    frame_from_image(&image, region)
}

/// Pixels BGRA de `image`, couvrant `region` (points globaux).
pub(crate) fn frame_from_image(image: &CGImage, region: Rect) -> Result<RawFrame> {
    let w = CGImage::width(Some(image));
    let h = CGImage::height(Some(image));
    let (Ok(width), Ok(height)) = (u32::try_from(w), u32::try_from(h)) else {
        return Err(ScreenError::Failed("image capturée trop grande".into()));
    };
    if w == 0 || h == 0 {
        return Err(ScreenError::Failed("image capturée vide".into()));
    }
    let mut bgra = vec![0u8; w * h * 4];
    let space = CGColorSpace::new_device_rgb()
        .ok_or_else(|| ScreenError::Failed("espace colorimétrique indisponible".into()))?;
    // BGRA en mémoire : alpha en premier, ordre 32 bits petit-boutiste.
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    // SAFETY : `bgra` a la place de `h` lignes de `w × 4` octets et survit au
    // contexte, libéré à la fin du bloc.
    {
        let ctx = unsafe {
            CGBitmapContextCreate(bgra.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&space), info)
        }
        .ok_or_else(|| ScreenError::Failed("contexte d'image indisponible".into()))?;
        let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64));
        CGContext::draw_image(Some(&ctx), rect, Some(image));
    }
    RawFrame::new(width, height, bgra, region, width as f64 / region.w)
}
