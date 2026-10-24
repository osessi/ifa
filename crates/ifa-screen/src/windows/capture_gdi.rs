//! Display capture by `BitBlt` from the screen DC into a top-down 32-bit DIB (BGRA). Windows
//! has no capture permission and no per-process exclusion here: the privacy masks cover Ifa
//! and the denied apps (as macOS's Core Graphics fallback does). Windows only, no prompt.

use ::windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, SRCCOPY,
};

use crate::capture::{CaptureRequest, CaptureTarget, ScreenCapture};
use crate::geometry::DisplaySource;
use crate::image::RawFrame;
use crate::windows::displays::WinDisplays;
use crate::{Result, ScreenError};

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct WinCaptureGdi;

impl ScreenCapture for WinCaptureGdi {
    fn capture(&self, req: &CaptureRequest) -> Result<RawFrame> {
        let CaptureTarget::Display(id) = req.target else {
            // Window captures are the model session's (step 11).
            return Err(ScreenError::Unsupported);
        };
        let layout = WinDisplays.layout()?;
        let display = layout
            .displays
            .iter()
            .find(|d| d.id == id)
            .ok_or_else(|| ScreenError::Failed(format!("écran {id} introuvable")))?;
        let r = display.bounds;
        let (w, h) = (r.w as i32, r.h as i32);
        if w <= 0 || h <= 0 {
            return Err(ScreenError::Failed("écran vide".into()));
        }
        let bgra = blit(r.x as i32, r.y as i32, w, h)?;
        RawFrame::new(w as u32, h as u32, bgra, r, 1.0)
    }
}

fn blit(x: i32, y: i32, w: i32, h: i32) -> Result<Vec<u8>> {
    let failed = |what: &str| ScreenError::Failed(format!("capture impossible ({what})"));
    // SAFETY: every GDI object made here is released before returning; the DIB's bits are
    // read only while it is alive and within its size.
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err(failed("écran"));
        }
        let mem = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                // Negative: top-down rows, as RawFrame wants.
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let out = match CreateDIBSection(Some(mem), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(dib) if !bits.is_null() => {
                let old = SelectObject(mem, dib.into());
                let copied = BitBlt(mem, 0, 0, w, h, Some(screen), x, y, SRCCOPY | CAPTUREBLT);
                let len = w as usize * h as usize * 4;
                let mut px = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
                // GDI leaves alpha at 0: the capture is opaque.
                for p in px.as_chunks_mut::<4>().0 {
                    p[3] = 255;
                }
                SelectObject(mem, old);
                let _ = DeleteObject(dib.into());
                copied.map(|_| px).map_err(|_| failed("BitBlt"))
            }
            _ => Err(failed("DIB")),
        };
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        out
    }
}
