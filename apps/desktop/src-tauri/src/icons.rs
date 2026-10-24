//! Icons the system already shows for an installed app or a file, as small PNG data URLs for the
//! band (a call from FaceTime shows FaceTime's own icon) and the orb (the file being given). Read
//! from the system at run time, never bundled: no third-party logo ships with Ifa.

use std::collections::HashMap;
use std::sync::Mutex;

use base64::Engine;

/// Side of the drawn icon in pixels (shown at 16–40 pt on Retina screens).
pub const ICON_PX: usize = 80;
/// Bounded cache: a few apps call or hold meetings.
const CACHE_MAX: usize = 32;

static APP_ICONS: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);

/// `data:image/png;base64,…` of a PNG.
pub fn data_url(png: &[u8]) -> String {
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png)
    )
}

/// An app id as the core's services name it: a bundle id (`us.zoom.xos`) on macOS, an executable
/// path on Windows. Anything else is not looked up.
pub fn app_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 512
        && !id.contains("..")
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || " ._-:\\/()".contains(c))
}

/// The icon of an installed app (cached), `None` when it is not found.
pub fn app_icon(id: &str) -> Option<String> {
    if !app_id_ok(id) {
        return None;
    }
    let mut cache = APP_ICONS.lock().unwrap_or_else(|e| e.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some(hit) = cache.get(id) {
        return hit.clone();
    }
    let icon = native::app_png(id).map(|png| data_url(&png));
    if cache.len() >= CACHE_MAX {
        cache.clear();
    }
    cache.insert(id.to_owned(), icon.clone());
    icon
}

/// The icon the system shows for this file (its type's, or its own preview icon).
pub fn file_icon(path: &std::path::Path) -> Option<String> {
    native::file_png(path).map(|png| data_url(&png))
}

#[cfg(target_os = "macos")]
mod native {
    use std::path::Path;
    use std::ptr::null_mut;

    use objc2::AllocAnyThread;
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext, NSImage,
        NSWorkspace,
    };
    use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

    use super::ICON_PX;

    /// Draws `image` into an `ICON_PX` square bitmap and encodes it as PNG.
    fn png(image: &NSImage) -> Option<Vec<u8>> {
        let px = ICON_PX as isize;
        // SAFETY: AppKit allocates the planes (null); the sizes describe an 8-bit RGBA bitmap.
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                null_mut(),
                px,
                px,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                0,
                0,
            )
        }?;
        let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&ctx));
        let side = ICON_PX as f64;
        image.drawInRect(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(side, side)));
        ctx.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        // SAFETY: an empty properties dictionary is valid for PNG.
        let data = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        }?;
        Some(data.to_vec())
    }

    pub fn app_png(bundle_id: &str) -> Option<Vec<u8>> {
        let ws = NSWorkspace::sharedWorkspace();
        let url = ws.URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle_id))?;
        let path = url.path()?;
        png(&ws.iconForFile(&path))
    }

    pub fn file_png(path: &Path) -> Option<Vec<u8>> {
        let ws = NSWorkspace::sharedWorkspace();
        png(&ws.iconForFile(&NSString::from_str(path.to_str()?)))
    }
}

#[cfg(not(target_os = "macos"))]
mod native {
    use std::path::Path;

    // shortcut: no system icon outside macOS yet (initials and Ifa's file glyph stand in); the
    // Windows shell icon (SHGetFileInfoW) comes with the desktop app's Windows build, step 11.
    pub fn app_png(_id: &str) -> Option<Vec<u8>> {
        None
    }

    pub fn file_png(_path: &Path) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_app_ids_are_looked_up() {
        assert!(app_id_ok("us.zoom.xos"));
        assert!(app_id_ok("com.apple.FaceTime"));
        assert!(app_id_ok(r"C:\Program Files\WhatsApp\WhatsApp.exe"));
        assert!(!app_id_ok(""));
        assert!(!app_id_ok("../../etc/passwd"));
        assert!(!app_id_ok("x;rm -rf"));
        assert!(!app_id_ok(&"a".repeat(600)));
        assert_eq!(app_icon("bad\u{0}id"), None);
    }

    #[test]
    fn data_url_is_png_base64() {
        assert_eq!(data_url(&[1, 2, 3]), "data:image/png;base64,AQID");
    }
}
