//! A zone capture on the Windows clipboard: the registered « PNG » format (kept by browsers,
//! Office, Slack) and `CF_DIB` (every other app), out of clipboard history and cloud sync for a
//! paste; Ctrl+V by `SendInput`. Clipboard calls follow `ifa-dictation`'s Windows paste, from
//! Coucou `windows/src-tauri/src/flow/os_windows.rs` (`send_paste`; MIT, (c) 2026 Louis Raillé).

use std::time::Duration;

use ::windows::core::w;
use ::windows::Win32::Foundation::{GlobalFree, HANDLE};
use ::windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use ::windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use ::windows::Win32::System::Ole::CF_DIB;
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_CONTROL, VK_V,
};

use crate::clipboard::{ImageClipboard, SavedClipboard};
use crate::{Result, ScreenError};

pub(crate) struct WinImageClipboard;

fn open() -> bool {
    for _ in 0..10 {
        // SAFETY: closed by the caller.
        if unsafe { OpenClipboard(None) }.is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

/// Copies `data` into new global memory and hands it to the open clipboard.
unsafe fn set_bytes(format: u32, data: &[u8]) -> bool {
    // SAFETY: fresh allocation written within its size, freed if the clipboard refuses it.
    unsafe {
        let Ok(hg) = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1)) else {
            return false;
        };
        let ptr = GlobalLock(hg) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(hg));
            return false;
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        let _ = GlobalUnlock(hg);
        if SetClipboardData(format, Some(HANDLE(hg.0))).is_err() {
            let _ = GlobalFree(Some(hg));
            return false;
        }
        true
    }
}

/// A bottom-up 32-bit `BITMAPINFOHEADER` + BGRA rows, as `CF_DIB` holds them.
fn dib(png: &[u8]) -> Option<Vec<u8>> {
    let rgba = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = Vec::with_capacity(40 + w as usize * h as usize * 4);
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]); // BI_RGB, size, resolution, palette: all zero.
    for row in rgba.rows().rev() {
        for p in row {
            out.extend_from_slice(&[p.0[2], p.0[1], p.0[0], 255]);
        }
    }
    Some(out)
}

fn key(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

impl ImageClipboard for WinImageClipboard {
    fn put_png(&self, png: &[u8], transient: bool) -> Result<u64> {
        let failed = || ScreenError::Failed("presse-papiers non écrit".into());
        let dib = dib(png).ok_or_else(failed)?;
        if !open() {
            return Err(failed());
        }
        // SAFETY: the clipboard is open (closed below); formats registered by name.
        let ok = unsafe {
            let _ = EmptyClipboard();
            let mut ok = set_bytes(RegisterClipboardFormatW(w!("PNG")), png)
                && set_bytes(u32::from(CF_DIB.0), &dib);
            if transient {
                // Out of Win+V history, cloud clipboard and clipboard monitors.
                for name in [
                    w!("ExcludeClipboardContentFromMonitorProcessing"),
                    w!("CanIncludeInClipboardHistory"),
                    w!("CanUploadToCloudClipboard"),
                ] {
                    ok &= set_bytes(RegisterClipboardFormatW(name), &0u32.to_le_bytes());
                }
            }
            let _ = CloseClipboard();
            ok
        };
        if !ok {
            return Err(failed());
        }
        // SAFETY: no arguments.
        Ok(u64::from(unsafe { GetClipboardSequenceNumber() }))
    }

    // shortcut: no snapshot on Windows (the image stays after a paste); port ifa-dictation's
    // full-format snapshot when the owner asks for the restore there.
    fn save(&self) -> Option<SavedClipboard> {
        None
    }

    fn restore(&self, _saved: SavedClipboard, _ours: u64) {}

    fn paste_chord(&self) -> Result<()> {
        let none = KEYBD_EVENT_FLAGS(0);
        let inputs = [
            key(VK_CONTROL, none),
            key(VK_V, none),
            key(VK_V, KEYEVENTF_KEYUP),
            key(VK_CONTROL, KEYEVENTF_KEYUP),
        ];
        // SAFETY: a valid INPUT array.
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize == inputs.len() {
            Ok(())
        } else {
            Err(ScreenError::Failed("touches refusées".into()))
        }
    }
}
