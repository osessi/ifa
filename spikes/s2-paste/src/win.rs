//! Windows back-end of the spike, type-checked from the Mac (`cargo check --target
//! x86_64-pc-windows-msvc`); the owner runs it at the end. Ported from Coucou
//! `windows/src-tauri/src/flow/paste.rs` and `os_windows.rs::send_paste` (MIT, (c) 2026 Louis
//! Raillé). Text-only restore here; A3 takes Handy's full-format snapshot and delayed-render
//! receipts from `src-tauri/src/paste_tx/windows.rs` (MIT, (c) 2025 CJ Pais).

use std::time::Duration;

use arboard::{Clipboard, SetExtWindows};
use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_CONTROL, VK_V,
};

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Ctrl+V to the foreground window (SendInput needs no permission on Windows; UIPI blocks it
/// into an elevated window, which the owner checklist covers).
pub fn send_ctrl_v() -> Result<(), String> {
    let inputs = [
        key(VK_CONTROL, false),
        key(VK_V, false),
        key(VK_V, true),
        key(VK_CONTROL, true),
    ];
    // SAFETY: valid INPUT array.
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        Ok(())
    } else {
        Err(format!("SendInput sent {sent} of {}", inputs.len()))
    }
}

/// Clipboard text out of Win+V history and cloud sync, Ctrl+V, restore unless someone copied.
pub fn paste(text: &str, settle: Duration, restore_after: Duration) -> Result<bool, String> {
    let mut cb = Clipboard::new().map_err(|e| e.to_string())?;
    let previous = cb.get_text().ok();
    cb.set()
        .exclude_from_history()
        .exclude_from_cloud()
        .text(text.to_string())
        .map_err(|e| e.to_string())?;
    // SAFETY: no arguments.
    let seq = unsafe { GetClipboardSequenceNumber() };
    std::thread::sleep(settle);
    send_ctrl_v()?;
    std::thread::sleep(restore_after);
    // SAFETY: no arguments.
    if unsafe { GetClipboardSequenceNumber() } != seq {
        return Ok(false);
    }
    if let Some(p) = previous {
        cb.set_text(p).map_err(|e| e.to_string())?;
    }
    Ok(true)
}
