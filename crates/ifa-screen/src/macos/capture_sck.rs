//! Capture par ScreenCaptureKit (`SCScreenshotManager`, macOS 14+) : les
//! processus exclus sont retirés par le filtre. Repli Core Graphics avant
//! macOS 14 ou en cas d'échec. Rien n'est appelé sans Enregistrement de
//! l'écran (ces API afficheraient une invite).

use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{available, AllocAnyThread};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCRunningApplication, SCScreenshotManager, SCShareableContent,
    SCStreamConfiguration,
};

use crate::capture::{CaptureRequest, ScreenCapture};
use crate::image::RawFrame;
use crate::macos::capture_cg::{self, ensure_permission, frame_from_image, resolve, Resolved};
use crate::{Result, ScreenError};

/// Attente maximale d'une réponse de ScreenCaptureKit.
const SCK_TIMEOUT: Duration = Duration::from_secs(3);
/// `kCVPixelFormatType_32BGRA`.
const PIXEL_FORMAT_BGRA: u32 = u32::from_be_bytes(*b"BGRA");

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct MacCapture;

impl ScreenCapture for MacCapture {
    fn capture(&self, req: &CaptureRequest) -> Result<RawFrame> {
        ensure_permission()?;
        if !available!(macos = 14.0) {
            return capture_cg::capture(req);
        }
        match capture_sck(req) {
            Ok(frame) => Ok(frame),
            Err(e) => {
                log::warn!("ScreenCaptureKit en échec ({e}) : capture de repli");
                capture_cg::capture(req)
            }
        }
    }
}

/// Valeur transmise d'un fil de ScreenCaptureKit au fil appelant.
struct Sendable<T>(T);
// SAFETY : les objets transmis (contenu partageable, image) sont immuables
// et ne sont plus utilisés par le fil qui les envoie.
unsafe impl<T> Send for Sendable<T> {}

fn sck_error(what: &str, err: *mut NSError) -> ScreenError {
    // SAFETY : `err` est nul ou une NSError valide pendant l'appel.
    let code = unsafe { err.as_ref() }.map(|e| e.code());
    ScreenError::Failed(match code {
        Some(code) => format!("{what} (erreur {code})"),
        None => what.to_string(),
    })
}

fn wait<T>(rx: mpsc::Receiver<Sendable<Result<T>>>) -> Result<T> {
    match rx.recv_timeout(SCK_TIMEOUT) {
        Ok(Sendable(result)) => result,
        Err(_) => Err(ScreenError::Timeout),
    }
}

fn shareable_content() -> Result<Retained<SCShareableContent>> {
    let (tx, rx) = mpsc::channel();
    let block = RcBlock::new(move |content: *mut SCShareableContent, err: *mut NSError| {
        // SAFETY : `content` est nul ou un objet valide, retenu ici.
        let result = unsafe { Retained::retain(content) }
            .ok_or_else(|| sck_error("contenu de l'écran indisponible", err));
        let _ = tx.send(Sendable(result));
    });
    // SAFETY : le bloc reste valide le temps de l'appel ; il est copié par
    // ScreenCaptureKit.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&block) };
    wait(rx)
}

fn screenshot(
    filter: &SCContentFilter,
    config: &SCStreamConfiguration,
) -> Result<CFRetained<CGImage>> {
    let (tx, rx) = mpsc::channel();
    let block = RcBlock::new(move |image: *mut CGImage, err: *mut NSError| {
        // SAFETY : `image` est nul ou une image valide, retenue ici.
        let result = std::ptr::NonNull::new(image)
            .map(|p| unsafe { CFRetained::retain(p) })
            .ok_or_else(|| sck_error("capture impossible", err));
        let _ = tx.send(Sendable(result));
    });
    // SAFETY : filtre, configuration et bloc valides pendant l'appel.
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            filter,
            config,
            Some(&block),
        )
    };
    wait(rx)
}

fn capture_sck(req: &CaptureRequest) -> Result<RawFrame> {
    let resolved = resolve(req.target)?;
    let content = shareable_content()?;
    // SAFETY : accès en lecture à un objet valide.
    let (filter, region, scale) = unsafe {
        match resolved {
            Resolved::Display { id, region, scale } => {
                let display = content
                    .displays()
                    .to_vec()
                    .into_iter()
                    .find(|d| d.displayID() == id)
                    .ok_or_else(|| ScreenError::Failed(format!("écran {id} introuvable")))?;
                let excluded: Vec<Retained<SCRunningApplication>> = content
                    .applications()
                    .to_vec()
                    .into_iter()
                    .filter(|a| req.exclude_pids.contains(&a.processID()))
                    .collect();
                let filter =
                    SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                        SCContentFilter::alloc(),
                        &display,
                        &NSArray::from_retained_slice(&excluded),
                        &NSArray::new(),
                    );
                (filter, region, scale)
            }
            Resolved::Window { id, region, scale } => {
                let window = content
                    .windows()
                    .to_vec()
                    .into_iter()
                    .find(|w| w.windowID() == id)
                    .ok_or_else(|| ScreenError::Failed(format!("fenêtre {id} introuvable")))?;
                let filter = SCContentFilter::initWithDesktopIndependentWindow(
                    SCContentFilter::alloc(),
                    &window,
                );
                (filter, region, scale)
            }
        }
    };
    let config = unsafe { SCStreamConfiguration::new() };
    let px = |points: f64| (points * scale).round().max(1.0) as usize;
    // SAFETY : réglages d'une configuration à nous.
    unsafe {
        config.setWidth(px(region.w));
        config.setHeight(px(region.h));
        config.setPixelFormat(PIXEL_FORMAT_BGRA);
        config.setShowsCursor(false);
        config.setIgnoreShadowsSingleWindow(true);
    }
    let image = screenshot(&filter, &config)?;
    frame_from_image(&image, region)
}
