//! Paste on Windows. Ported from Handy `src-tauri/src/paste_tx/windows.rs` (MIT, (c) 2025 CJ
//! Pais): full-format snapshot, the text published as delayed rendering (`WM_RENDERFORMAT` is
//! the read receipt) by a message-only window on its own thread, out of clipboard monitoring,
//! Win+V history and cloud sync; restore by that window, guarded by the sequence number.
//! Ctrl+V through `SendInput` from Coucou `windows/src-tauri/src/flow/os_windows.rs`
//! (`send_paste`; MIT, (c) 2026 Louis Raillé). `SendInput` into an elevated window is blocked
//! (UIPI) without an error: no read arrives and the outcome says so.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GlobalFree, SetLastError, ERROR_SUCCESS, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardOwner,
    GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::{
    CF_BITMAP, CF_DSPBITMAP, CF_DSPENHMETAFILE, CF_DSPMETAFILEPICT, CF_DSPTEXT, CF_ENHMETAFILE,
    CF_METAFILEPICT, CF_OWNERDISPLAY, CF_PALETTE, CF_UNICODETEXT,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, VIRTUAL_KEY, VK_CONTROL, VK_RETURN, VK_TAB, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, PostMessageW, PostQuitMessage, RegisterClassW, SetWindowLongPtrW,
    GWLP_USERDATA, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_DESTROYCLIPBOARD,
    WM_RENDERALLFORMATS, WM_RENDERFORMAT, WNDCLASSW,
};

use crate::paste::{Budget, Clipboard, ClipboardAccess, Clock, KeySender, Snapshot};

const CLASS_NAME: PCWSTR = w!("IfaDictationPasteWindow");
/// Restore the snapshot put in `Shared::restore`, then quit.
const WM_RESTORE: u32 = WM_APP + 1;
/// Quit without restoring.
const WM_END: u32 = WM_APP + 2;

#[derive(Default)]
struct Shared {
    /// UTF-16 text with its terminating NUL.
    text: Vec<u16>,
    last_read: Mutex<Option<Instant>>,
    lost: AtomicBool,
    restore: Mutex<Option<Snapshot>>,
    /// The snapshot is back: the window owns it, never render the text over it.
    restored: AtomicBool,
}

struct Tx {
    shared: Arc<Shared>,
    /// The message-only window (HWND is not `Send`).
    hwnd: isize,
    thread: JoinHandle<()>,
}

#[derive(Default)]
pub(crate) struct WinClipboard {
    tx: Option<Tx>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Formats whose handles are not plain global memory, or that Windows synthesises from
/// another one (CF_BITMAP from CF_DIB): skipped, as Handy does.
fn skipped(format: u32) -> bool {
    [
        CF_BITMAP,
        CF_ENHMETAFILE,
        CF_METAFILEPICT,
        CF_DSPENHMETAFILE,
        CF_DSPBITMAP,
        CF_DSPMETAFILEPICT,
        CF_DSPTEXT,
        CF_OWNERDISPLAY,
        CF_PALETTE,
    ]
    .iter()
    .any(|f| u32::from(f.0) == format)
}

/// Opens the clipboard, retrying while another program holds it.
unsafe fn open(hwnd: Option<HWND>) -> bool {
    for _ in 0..10 {
        // SAFETY: caller closes it.
        if unsafe { OpenClipboard(hwnd) }.is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

/// Copies `data` into new global memory and hands it to the clipboard (open).
unsafe fn set_bytes(format: u32, data: &[u8]) {
    // SAFETY: fresh allocation, written within its size, freed if the clipboard refuses it.
    unsafe {
        let Ok(hg) = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1)) else {
            return;
        };
        let ptr = GlobalLock(hg) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(hg));
            return;
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        let _ = GlobalUnlock(hg);
        if SetClipboardData(format, Some(HANDLE(hg.0))).is_err() {
            let _ = GlobalFree(Some(hg));
        }
    }
}

/// Puts a snapshot back (the clipboard is emptied first).
unsafe fn restore_into(hwnd: Option<HWND>, s: &Snapshot) {
    // SAFETY: opened and closed here.
    unsafe {
        if !open(hwnd) {
            return;
        }
        let _ = EmptyClipboard();
        for (format, data) in s.items.iter().flatten() {
            if let Ok(format) = format.parse::<u32>() {
                set_bytes(format, data);
            }
        }
        let _ = CloseClipboard();
    }
}

/// Renders the promised text; the clipboard is already open.
unsafe fn render_text(shared: &Shared) {
    let bytes: Vec<u8> = shared.text.iter().flat_map(|u| u.to_le_bytes()).collect();
    // SAFETY: the clipboard is open (by the system for WM_RENDERFORMAT, by us otherwise).
    unsafe { set_bytes(u32::from(CF_UNICODETEXT.0), &bytes) };
}

unsafe fn shared_of(hwnd: HWND) -> *const Shared {
    // SAFETY: GWLP_USERDATA holds the Arc pointer set at creation, or 0.
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Shared }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: the pointer outlives the window (released after DestroyWindow).
    let shared = unsafe { shared_of(hwnd).as_ref() };
    match (msg, shared) {
        (WM_RENDERFORMAT, Some(s)) => {
            if wparam.0 as u32 == u32::from(CF_UNICODETEXT.0) {
                *lock(&s.last_read) = Some(Instant::now());
                // SAFETY: the system opened the clipboard for us.
                unsafe { render_text(s) };
            }
            LRESULT(0)
        }
        (WM_RENDERALLFORMATS, Some(s)) => {
            // The window goes away with the promise still up: not a read. Render it if ours.
            // SAFETY: opened and closed here.
            unsafe {
                if OpenClipboard(Some(hwnd)).is_ok() {
                    let ours = GetClipboardOwner().map(|o| o == hwnd).unwrap_or(false);
                    if ours && !s.restored.load(Ordering::SeqCst) {
                        render_text(s);
                    }
                    let _ = CloseClipboard();
                }
            }
            LRESULT(0)
        }
        (WM_DESTROYCLIPBOARD, Some(s)) => {
            s.lost.store(true, Ordering::SeqCst);
            LRESULT(0)
        }
        (WM_RESTORE, Some(s)) => {
            if let Some(snap) = lock(&s.restore).take() {
                // SAFETY: our own window owns the restored data.
                unsafe { restore_into(Some(hwnd), &snap) };
                s.restored.store(true, Ordering::SeqCst);
            }
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        (WM_END, _) => {
            // SAFETY: as above.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: default handling.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Empties the clipboard, marks it private and puts the text up as delayed rendering.
unsafe fn publish_formats() -> Result<(), String> {
    // SAFETY: the caller opened the clipboard with our window.
    unsafe {
        EmptyClipboard().map_err(|e| e.to_string())?;
        for (name, value) in [
            (w!("ExcludeClipboardContentFromMonitorProcessing"), 1u32),
            (w!("CanIncludeInClipboardHistory"), 0u32),
            (w!("CanUploadToCloudClipboard"), 0u32),
        ] {
            let format = RegisterClipboardFormatW(name);
            if format != 0 {
                set_bytes(format, &value.to_le_bytes());
            }
        }
        // A NULL handle is delayed rendering; success also returns NULL, which the crate reports
        // as an error carrying GetLastError: only a nonzero thread error is a failure.
        SetLastError(ERROR_SUCCESS);
        if let Err(e) = SetClipboardData(u32::from(CF_UNICODETEXT.0), None) {
            if e.code().is_err() {
                return Err(e.to_string());
            }
        }
    }
    Ok(())
}

fn pump(shared: Arc<Shared>, ready: std::sync::mpsc::Sender<Result<(isize, u32), String>>) {
    static CLASS: Once = Once::new();
    // SAFETY: window created, used and destroyed on this thread; the Arc given to the window is
    // released after DestroyWindow.
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            let _ = ready.send(Err("no module handle".into()));
            return;
        };
        CLASS.call_once(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: module.into(),
                lpszClassName: CLASS_NAME,
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS_NAME,
            w!("Ifa paste"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(module.into()),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready.send(Err(e.to_string()));
                return;
            }
        };
        let raw = Arc::into_raw(shared);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        let published = if open(Some(hwnd)) {
            let r = publish_formats();
            let _ = CloseClipboard();
            r
        } else {
            Err("clipboard busy".into())
        };
        match published {
            Ok(()) => {
                let _ = ready.send(Ok((hwnd.0 as isize, GetClipboardSequenceNumber())));
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
            Err(e) => {
                let _ = ready.send(Err(e));
            }
        }
        let _ = DestroyWindow(hwnd);
        drop(Arc::from_raw(raw));
    }
}

impl WinClipboard {
    /// Sends `msg` to the transaction's window and waits for its thread to end.
    fn end_with(&mut self, msg: u32) {
        if let Some(tx) = self.tx.take() {
            // SAFETY: posting to our own window; its thread ends on the message.
            let posted =
                unsafe { PostMessageW(Some(HWND(tx.hwnd as *mut _)), msg, WPARAM(0), LPARAM(0)) };
            if posted.is_ok() {
                let _ = tx.thread.join();
            }
        }
    }
}

impl Clipboard for WinClipboard {
    fn access(&self) -> ClipboardAccess {
        ClipboardAccess::Allowed
    }

    fn snapshot(&mut self, budget: Budget) -> Option<Snapshot> {
        let start = Instant::now();
        // SAFETY: opened and closed here; each handle read under GlobalLock within its size.
        unsafe {
            if !open(None) {
                return None;
            }
            let mut entry = Vec::new();
            let mut total = 0usize;
            let mut format = 0u32;
            let mut ok = true;
            loop {
                format = EnumClipboardFormats(format);
                if format == 0 {
                    break;
                }
                if skipped(format) {
                    continue;
                }
                // Another app's delayed data renders here: the cost lands in the budget.
                let handle = GetClipboardData(format);
                if start.elapsed() > budget.max_time {
                    ok = false;
                    break;
                }
                let Ok(handle) = handle else { continue };
                let hg = HGLOBAL(handle.0);
                let size = GlobalSize(hg);
                if size == 0 {
                    continue;
                }
                total += size;
                if total > budget.max_bytes {
                    ok = false;
                    break;
                }
                let ptr = GlobalLock(hg) as *const u8;
                if ptr.is_null() {
                    continue;
                }
                entry.push((
                    format.to_string(),
                    std::slice::from_raw_parts(ptr, size).to_vec(),
                ));
                let _ = GlobalUnlock(hg);
            }
            let _ = CloseClipboard();
            ok.then(|| Snapshot {
                items: if entry.is_empty() {
                    Vec::new()
                } else {
                    vec![entry]
                },
            })
        }
    }

    fn publish_promise(&mut self, text: &str) -> Result<u64, String> {
        self.end_with(WM_END);
        let shared = Arc::new(Shared {
            text: text.encode_utf16().chain(std::iter::once(0)).collect(),
            ..Default::default()
        });
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let for_pump = shared.clone();
        let thread = std::thread::Builder::new()
            .name("ifa-dictation-paste".into())
            .spawn(move || pump(for_pump, ready_tx))
            .map_err(|e| e.to_string())?;
        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok((hwnd, seq))) => {
                self.tx = Some(Tx {
                    shared,
                    hwnd,
                    thread,
                });
                Ok(u64::from(seq))
            }
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err("paste window did not start".into()),
        }
    }

    fn last_read(&self) -> Option<Instant> {
        self.tx.as_ref().and_then(|t| *lock(&t.shared.last_read))
    }

    fn change_count(&self) -> u64 {
        // SAFETY: no arguments.
        u64::from(unsafe { GetClipboardSequenceNumber() })
    }

    fn owner_lost(&self) -> bool {
        self.tx
            .as_ref()
            .is_none_or(|t| t.shared.lost.load(Ordering::SeqCst))
    }

    fn restore(&mut self, s: Snapshot) {
        match &self.tx {
            Some(tx) => {
                *lock(&tx.shared.restore) = Some(s);
                self.end_with(WM_RESTORE);
            }
            // The publish failed part way: best effort without an owner window.
            // SAFETY: opened and closed inside.
            None => unsafe { restore_into(None, &s) },
        }
    }

    fn finish(&mut self) {
        self.end_with(WM_END);
    }
}

pub(crate) struct WinKeys;

fn key(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send(inputs: &[INPUT]) -> Result<(), String> {
    // SAFETY: a valid INPUT array.
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        Ok(())
    } else {
        Err("SendInput refused the keys".into())
    }
}

impl KeySender for WinKeys {
    fn send_paste(&mut self) -> Result<(), String> {
        let none = KEYBD_EVENT_FLAGS(0);
        send(&[
            key(VK_CONTROL, 0, none),
            key(VK_V, 0, none),
            key(VK_V, 0, KEYEVENTF_KEYUP),
            key(VK_CONTROL, 0, KEYEVENTF_KEYUP),
        ])
    }

    fn type_text(&mut self, t: &str) -> Result<(), String> {
        let none = KEYBD_EVENT_FLAGS(0);
        let mut inputs = Vec::new();
        for c in t.chars() {
            match c {
                '\r' => {}
                '\n' | '\t' => {
                    let vk = if c == '\n' { VK_RETURN } else { VK_TAB };
                    inputs.push(key(vk, 0, none));
                    inputs.push(key(vk, 0, KEYEVENTF_KEYUP));
                }
                _ => {
                    let mut units = [0u16; 2];
                    for u in c.encode_utf16(&mut units) {
                        inputs.push(key(VIRTUAL_KEY(0), *u, KEYEVENTF_UNICODE));
                        inputs.push(key(VIRTUAL_KEY(0), *u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                    }
                }
            }
        }
        // In slices, so a busy target keeps up.
        for chunk in inputs.chunks(64) {
            send(chunk)?;
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }
}

pub(crate) struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }
}
