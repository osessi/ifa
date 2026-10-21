//! The orb's eyes follow the cursor anywhere on screen. A global monitor of mouse moves (no
//! permission and no prompt: only key events need Accessibility) wakes an emitter thread that
//! sends `orb-cursor` (the cursor's offset from the orb's centre, logical points, y down) at most
//! 30 times per second, and nothing while the mouse is still. Only while the orb asks for it
//! (`orb_watch`: visible, motion welcome), never in Low Power Mode.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::{bounded, Receiver, Sender};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

use crate::window::ORB_LABEL;

/// At most 30 cursor events per second.
pub const MIN_INTERVAL: Duration = Duration::from_millis(33);

/// Answer of `orb_watch`: what the orb needs to pace itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrbEnv {
    pub following: bool,
    pub low_power: bool,
    /// Full rendering quality on Apple silicon, the lighter tier on Intel graphics.
    pub apple_silicon: bool,
}

/// Payload of `orb-cursor`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct CursorOffset {
    pub dx: f64,
    pub dy: f64,
}

/// Offset of the cursor from the orb's centre in logical points; all inputs physical pixels.
pub fn cursor_offset(
    cursor: (f64, f64),
    orb_pos: (f64, f64),
    orb_size: (f64, f64),
    scale: f64,
) -> CursorOffset {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    CursorOffset {
        dx: (cursor.0 - (orb_pos.0 + orb_size.0 / 2.0)) / scale,
        dy: (cursor.1 - (orb_pos.1 + orb_size.1 / 2.0)) / scale,
    }
}

/// Follower state (managed by Tauri).
#[derive(Default)]
pub struct CursorFollow {
    active: Arc<AtomicBool>,
    /// Wakes the emitter; created with it at the first `orb_watch(true)`.
    moves: Mutex<Option<Sender<()>>>,
}

impl CursorFollow {
    fn set(&self, app: &AppHandle, on: bool) {
        self.active.store(on, Ordering::Release);
        if !on {
            let _ = app.run_on_main_thread(native::stop);
            return;
        }
        let tx = {
            let mut moves = self.moves.lock().unwrap_or_else(|e| e.into_inner());
            moves
                .get_or_insert_with(|| {
                    // One pending wake-up is enough: moves during a send are coalesced.
                    let (tx, rx) = bounded(1);
                    spawn_emitter(app.clone(), rx, Arc::clone(&self.active));
                    tx
                })
                .clone()
        };
        let _ = app.run_on_main_thread(move || native::start(tx));
    }
}

fn spawn_emitter(app: AppHandle, moves: Receiver<()>, active: Arc<AtomicBool>) {
    let spawned = std::thread::Builder::new()
        .name("ifa-orb-cursor".into())
        .spawn(move || {
            // Blocks while the mouse is still; a move during the pause is sent after it.
            while moves.recv().is_ok() {
                if !active.load(Ordering::Acquire) || native::low_power() {
                    continue;
                }
                if let Some(offset) = read_offset(&app) {
                    let _ = app.emit_to(ORB_LABEL, "orb-cursor", offset);
                }
                std::thread::sleep(MIN_INTERVAL);
            }
        });
    if let Err(e) = spawned {
        log::warn!("orb cursor follower not started: {e}");
    }
}

fn read_offset(app: &AppHandle) -> Option<CursorOffset> {
    let orb = app.get_webview_window(ORB_LABEL)?;
    let cursor = app.cursor_position().ok()?;
    let pos = orb.outer_position().ok()?;
    let size = orb.outer_size().ok()?;
    let scale = orb.scale_factor().ok()?;
    Some(cursor_offset(
        (cursor.x, cursor.y),
        (f64::from(pos.x), f64::from(pos.y)),
        (f64::from(size.width), f64::from(size.height)),
        scale,
    ))
}

/// The orb asks for the cursor (visible, motion welcome) or stops; the answer paces the orb.
#[tauri::command]
pub fn orb_watch(
    app: AppHandle,
    window: WebviewWindow,
    follow: bool,
    state: State<'_, CursorFollow>,
) -> Result<OrbEnv, String> {
    if window.label() != ORB_LABEL {
        return Err("fenêtre non autorisée".into());
    }
    let low_power = native::low_power();
    let following = follow && !low_power;
    state.set(&app, following);
    Ok(OrbEnv {
        following,
        low_power,
        apple_silicon: cfg!(target_arch = "aarch64"),
    })
}

#[cfg(target_os = "macos")]
mod native {
    use std::cell::RefCell;
    use std::ptr::NonNull;

    use block2::RcBlock;
    use crossbeam_channel::Sender;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{NSEvent, NSEventMask};
    use objc2_foundation::NSProcessInfo;

    thread_local! {
        // Main thread only: the monitor token is not `Send`.
        static MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    }

    pub fn start(moves: Sender<()>) {
        MONITOR.with(|m| {
            if m.borrow().is_some() {
                return;
            }
            let block = RcBlock::new(move |_: NonNull<NSEvent>| {
                let _ = moves.try_send(());
            });
            let mask = NSEventMask::MouseMoved
                | NSEventMask::LeftMouseDragged
                | NSEventMask::RightMouseDragged;
            *m.borrow_mut() = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &block);
        });
    }

    pub fn stop() {
        MONITOR.with(|m| {
            if let Some(monitor) = m.borrow_mut().take() {
                // SAFETY: the token comes from `addGlobalMonitorForEventsMatchingMask_handler`.
                unsafe { NSEvent::removeMonitor(&monitor) };
            }
        });
    }

    pub fn low_power() -> bool {
        NSProcessInfo::processInfo().isLowPowerModeEnabled()
    }
}

#[cfg(not(target_os = "macos"))]
mod native {
    use crossbeam_channel::Sender;
    // shortcut: no global cursor outside macOS yet; the orb follows the pointer over itself (step 11).
    pub fn start(_moves: Sender<()>) {}
    pub fn stop() {}
    pub fn low_power() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_is_from_the_orb_centre_in_logical_points() {
        // Orb 160 pt at (100, 200) pt on a 2× screen; cursor 40 pt right and 20 pt above its centre.
        let o = cursor_offset(
            (2.0 * 220.0, 2.0 * 260.0),
            (200.0, 400.0),
            (320.0, 320.0),
            2.0,
        );
        assert_eq!(
            o,
            CursorOffset {
                dx: 40.0,
                dy: -20.0
            }
        );
        let centre = cursor_offset((180.0, 280.0), (100.0, 200.0), (160.0, 160.0), 1.0);
        assert_eq!(centre, CursorOffset { dx: 0.0, dy: 0.0 });
    }

    #[test]
    fn rate_is_capped_at_30_per_second() {
        assert!(MIN_INTERVAL >= Duration::from_millis(1000 / 30));
    }

    #[test]
    fn env_serializes_for_the_orb() {
        let env = OrbEnv {
            following: true,
            low_power: false,
            apple_silicon: true,
        };
        assert_eq!(
            serde_json::to_value(env).unwrap(),
            serde_json::json!({ "following": true, "lowPower": false, "appleSilicon": true })
        );
    }
}
