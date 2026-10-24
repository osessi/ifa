//! The dictation key on Windows: a low-level keyboard hook on its own thread (watch only, it
//! never swallows a key). Ported from Coucou `windows/src-tauri/src/flow/os_windows.rs`
//! (`listen`, `is_modifier`; MIT, (c) 2026 Louis Raillé). Injected events (`LLKHF_INJECTED`),
//! Ifa's own Ctrl+V among them, are ignored. A low-level mouse hook on the same thread makes a
//! click count as "another key" (Ctrl-click with right Ctrl is a shortcut, not dictation).

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED, MSG,
    MSLLHOOKSTRUCT, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN,
    WM_MBUTTONDOWN, WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN,
};

use crate::keys::{DictKey, KeyEv, ListenError};

const VK_ESCAPE: u32 = 0x1B;
const VK_LSHIFT: u32 = 0xA0;
const VK_RCONTROL: u32 = 0xA3;
const VK_RMENU: u32 = 0xA5;
const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;

/// Modifier keys never count as "another key": AltGr even sends a fake left Ctrl with every
/// right Alt.
fn is_modifier(vk: u32) -> bool {
    matches!(
        vk,
        0x10 | 0x11 | 0x12 | VK_LSHIFT..=VK_RMENU | VK_LWIN | VK_RWIN | 0x14
    )
}

/// Right ⌘ has no Windows twin (the Windows key opens Start on release), and fn is invisible.
fn virtual_key(key: DictKey) -> Option<u32> {
    match key {
        DictKey::RightCtrl => Some(VK_RCONTROL),
        DictKey::RightOption => Some(VK_RMENU),
        DictKey::RightCommand | DictKey::Fn => None,
    }
}

// One hook at a time (the hook callback has no context argument). The sink carries its
// listener's generation, so dropping an older listener never silences a newer one.
type Sink = (u64, Sender<(KeyEv, Instant)>);
static SINK: Mutex<Option<Sink>> = Mutex::new(None);
static NEXT_GEN: AtomicU64 = AtomicU64::new(1);
static KEY: AtomicU32 = AtomicU32::new(VK_RCONTROL);

fn send(ev: KeyEv) {
    if let Some((_, tx)) = SINK.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        // Never block the hook (Windows drops a slow hook silently).
        let _ = tx.try_send((ev, Instant::now()));
    }
}

fn clear_sink(generation: u64) {
    let mut sink = SINK.lock().unwrap_or_else(|e| e.into_inner());
    if sink.as_ref().is_some_and(|(g, _)| *g == generation) {
        *sink = None;
    }
}

unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_KEYBOARD_LL, lparam points to a KBDLLHOOKSTRUCT.
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if info.flags.0 & LLKHF_INJECTED.0 == 0 {
            let msg = wparam.0 as u32;
            let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
            let up = matches!(msg, WM_KEYUP | WM_SYSKEYUP);
            if info.vkCode == KEY.load(Ordering::Relaxed) {
                if down {
                    send(KeyEv::Down);
                } else if up {
                    send(KeyEv::Up);
                }
            } else if down && info.vkCode == VK_ESCAPE {
                send(KeyEv::Esc);
            } else if down && !is_modifier(info.vkCode) {
                send(KeyEv::OtherKey);
            }
        }
    }
    // SAFETY: passes the event on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_MOUSE_LL, lparam points to an MSLLHOOKSTRUCT.
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let down = matches!(
            wparam.0 as u32,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        );
        if down && info.flags & LLMHF_INJECTED == 0 {
            send(KeyEv::OtherKey);
        }
    }
    // SAFETY: passes the event on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// The hook's thread; it ends when dropped.
pub(crate) struct Listener {
    generation: u64,
    thread_id: u32,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        // SAFETY: posts WM_QUIT to the hook thread's message loop.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        clear_sink(self.generation);
    }
}

pub(crate) fn listen(key: DictKey, tx: Sender<(KeyEv, Instant)>) -> Result<Listener, ListenError> {
    let vk = virtual_key(key).ok_or(ListenError::Unsupported)?;
    KEY.store(vk, Ordering::Relaxed);
    let generation = NEXT_GEN.fetch_add(1, Ordering::Relaxed);
    *SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some((generation, tx));
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();
    let thread = std::thread::Builder::new()
        .name("ifa-dictation-keys".into())
        .spawn(move || {
            // SAFETY: hook installed and removed on this thread, which runs its message loop.
            unsafe {
                let module = GetModuleHandleW(None).ok();
                let handle = match SetWindowsHookExW(
                    WH_KEYBOARD_LL,
                    Some(hook),
                    module.map(Into::into),
                    0,
                ) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.to_string()));
                        return;
                    }
                };
                let mouse = match SetWindowsHookExW(
                    WH_MOUSE_LL,
                    Some(mouse_hook),
                    module.map(Into::into),
                    0,
                ) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = UnhookWindowsHookEx(handle);
                        let _ = ready_tx.send(Err(e.to_string()));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(GetCurrentThreadId()));
                let mut msg = MSG::default();
                // 0 is WM_QUIT, -1 an error: both end the loop.
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = UnhookWindowsHookEx(mouse);
                let _ = UnhookWindowsHookEx(handle);
            }
        })
        .map_err(|e| ListenError::Os(e.to_string()))?;
    match ready_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(thread_id)) => Ok(Listener {
            generation,
            thread_id,
            thread: Some(thread),
        }),
        Ok(Err(e)) => {
            clear_sink(generation);
            Err(ListenError::Os(e))
        }
        Err(_) => {
            // shortcut: a hook thread that starts later stays deaf (no sink) until the app quits.
            clear_sink(generation);
            Err(ListenError::Os("keyboard hook did not start".into()))
        }
    }
}
