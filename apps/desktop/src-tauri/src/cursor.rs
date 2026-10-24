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

/// Offset of the cursor from the orb's centre in logical points. Each position is physical in
/// its own scale (tao reports the cursor with the primary screen's scale, the window with its
/// own), so both become points before the subtraction.
pub fn cursor_offset(
    cursor: (f64, f64),
    cursor_scale: f64,
    orb_pos: (f64, f64),
    orb_size: (f64, f64),
    orb_scale: f64,
) -> CursorOffset {
    let points = |v: f64, scale: f64| if scale > 0.0 { v / scale } else { v };
    let (cx, cy) = (
        points(cursor.0, cursor_scale),
        points(cursor.1, cursor_scale),
    );
    let ox = points(orb_pos.0 + orb_size.0 / 2.0, orb_scale);
    let oy = points(orb_pos.1 + orb_size.1 / 2.0, orb_scale);
    CursorOffset {
        dx: cx - ox,
        dy: cy - oy,
    }
}

/// Runs `step` once per wake-up, then pauses `interval`: wake-ups during the pause are coalesced
/// (bounded(1) channel) and the last one is still served. Returns when the sender is gone.
pub fn follow_loop(moves: &Receiver<()>, interval: Duration, mut step: impl FnMut()) {
    while moves.recv().is_ok() {
        step();
        std::thread::sleep(interval);
    }
}

/// Follower state (managed by Tauri).
#[derive(Default)]
pub struct CursorFollow {
    active: Arc<AtomicBool>,
    /// The orb window lets clicks through (the pointer is off its live shape): the monitor watches
    /// for the pointer coming back onto it.
    through: Arc<AtomicBool>,
    /// Wakes the emitter; created with it at the first `orb_watch(true)`.
    moves: Mutex<Option<Sender<()>>>,
}

impl CursorFollow {
    fn set(&self, app: &AppHandle, on: bool) {
        self.active.store(on, Ordering::Release);
        self.sync(app);
    }

    /// The monitor runs while the eyes follow the cursor or while clicks go through the orb window.
    fn sync(&self, app: &AppHandle) {
        if !self.active.load(Ordering::Acquire) && !self.through.load(Ordering::Acquire) {
            let _ = app.run_on_main_thread(native::stop);
            return;
        }
        let tx = {
            let mut moves = self.moves.lock().unwrap_or_else(|e| e.into_inner());
            moves
                .get_or_insert_with(|| {
                    // One pending wake-up is enough: moves during a send are coalesced.
                    let (tx, rx) = bounded(1);
                    spawn_emitter(
                        app.clone(),
                        rx,
                        Arc::clone(&self.active),
                        Arc::clone(&self.through),
                    );
                    tx
                })
                .clone()
        };
        let _ = app.run_on_main_thread(move || native::start(tx));
    }
}

/// Low Power Mode is on (macOS; never elsewhere yet).
pub fn low_power() -> bool {
    native::low_power()
}

fn env(following: bool, low_power: bool) -> OrbEnv {
    OrbEnv {
        following: following && !low_power,
        low_power,
        apple_silicon: cfg!(target_arch = "aarch64"),
    }
}

fn spawn_emitter(
    app: AppHandle,
    moves: Receiver<()>,
    active: Arc<AtomicBool>,
    through: Arc<AtomicBool>,
) {
    let spawned = std::thread::Builder::new()
        .name("ifa-orb-cursor".into())
        .spawn(move || {
            let mut was_low = native::low_power();
            follow_loop(&moves, MIN_INTERVAL, || {
                if through.load(Ordering::Acquire) {
                    watch_return(&app, &through);
                }
                if !active.load(Ordering::Acquire) {
                    return;
                }
                // Low Power Mode toggled while the orb is visible: it re-paces itself.
                let low = native::low_power();
                if low != was_low {
                    was_low = low;
                    let _ = app.emit_to(ORB_LABEL, "orb-env", env(true, low));
                }
                if low {
                    return;
                }
                if let Some(offset) = read_offset(&app) {
                    let _ = app.emit_to(ORB_LABEL, "orb-cursor", offset);
                }
            });
        });
    if let Err(e) = spawned {
        log::warn!("orb cursor follower not started: {e}");
    }
}

/// Payload of `orb-pointer`: the pointer seen off the orb's shape while clicks go through (the
/// crown folds when it goes far or presses elsewhere).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct OffShapePointer {
    pub dx: f64,
    pub dy: f64,
    pub down: bool,
}

/// While clicks go through the orb window: back on the orb or a crown button, the window takes the
/// clicks again; elsewhere the orb hears where the pointer is (its crown may fold).
fn watch_return(app: &AppHandle, through: &AtomicBool) {
    let Some(offset) = read_offset(app) else {
        return;
    };
    let layout = app
        .try_state::<crate::window::OrbCrown>()
        .and_then(|c| c.layout());
    if crate::window::on_orb_shape(offset.dx, offset.dy, layout.as_ref()) {
        if through.swap(false, Ordering::AcqRel) {
            if let Some(orb) = app.get_webview_window(ORB_LABEL) {
                let _ = orb.set_ignore_cursor_events(false);
            }
            if let Some(follow) = app.try_state::<CursorFollow>() {
                follow.sync(app);
            }
        }
        return;
    }
    let _ = app.emit_to(
        ORB_LABEL,
        "orb-pointer",
        OffShapePointer {
            dx: offset.dx,
            dy: offset.dy,
            down: native::left_down(),
        },
    );
}

/// The pointer left the orb's live shape (the page tells, once): clicks there go to the apps behind
/// until the pointer comes back (`watch_return`).
#[tauri::command]
pub fn orb_hit(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, CursorFollow>,
    inside: bool,
) -> Result<(), String> {
    if window.label() != ORB_LABEL {
        return Err("fenêtre non autorisée".into());
    }
    if inside || state.through.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    if let Err(e) = window.set_ignore_cursor_events(true) {
        state.through.store(false, Ordering::Release);
        return Err(e.to_string());
    }
    state.sync(&app);
    Ok(())
}

fn read_offset(app: &AppHandle) -> Option<CursorOffset> {
    let orb = app.get_webview_window(ORB_LABEL)?;
    let cursor = app.cursor_position().ok()?;
    let cursor_scale = app.primary_monitor().ok()??.scale_factor();
    let pos = orb.outer_position().ok()?;
    let size = orb.outer_size().ok()?;
    let scale = orb.scale_factor().ok()?;
    Some(cursor_offset(
        (cursor.x, cursor.y),
        cursor_scale,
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
    // The monitor stays on in Low Power Mode (nothing is sent) to notice when it ends.
    state.set(&app, follow);
    // The orb (re)started: it learns the do-not-disturb state it may have missed.
    crate::daily::emit_orb_dnd(&app);
    crate::vitals::emit_current(&app);
    Ok(env(follow, low_power))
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
        // Main thread only: the monitor tokens are not `Send`. The global monitor sees moves over
        // other apps, the local one over Ifa's own windows (setup, settings, bubble, panel).
        static MONITORS: RefCell<Vec<Retained<AnyObject>>> = const { RefCell::new(Vec::new()) };
    }

    pub fn start(moves: Sender<()>) {
        MONITORS.with(|m| {
            if !m.borrow().is_empty() {
                return;
            }
            // Presses too: a click elsewhere folds a pinned crown.
            let mask = NSEventMask::MouseMoved
                | NSEventMask::LeftMouseDragged
                | NSEventMask::RightMouseDragged
                | NSEventMask::LeftMouseDown;
            let global_moves = moves.clone();
            let global = RcBlock::new(move |_: NonNull<NSEvent>| {
                let _ = global_moves.try_send(());
            });
            // Returns the event unchanged: the window still gets it.
            let local = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
                let _ = moves.try_send(());
                event.as_ptr()
            });
            let mut tokens = m.borrow_mut();
            tokens.extend(NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
                mask, &global,
            ));
            // SAFETY: the block returns the event it was given, a valid pointer.
            tokens.extend(unsafe {
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &local)
            });
        });
    }

    pub fn stop() {
        MONITORS.with(|m| {
            for monitor in m.borrow_mut().drain(..) {
                // SAFETY: each token comes from `add{Global,Local}MonitorForEventsMatchingMask_handler`.
                unsafe { NSEvent::removeMonitor(&monitor) };
            }
        });
    }

    pub fn low_power() -> bool {
        NSProcessInfo::processInfo().isLowPowerModeEnabled()
    }

    /// The left button is down right now.
    pub fn left_down() -> bool {
        NSEvent::pressedMouseButtons() & 1 == 1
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
    pub fn left_down() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_is_from_the_orb_centre_in_logical_points() {
        // Orb 160 pt at (100, 200) pt on a 2× screen; cursor 40 pt right and 20 pt above its centre.
        let o = cursor_offset((440.0, 520.0), 2.0, (200.0, 400.0), (320.0, 320.0), 2.0);
        assert_eq!(
            o,
            CursorOffset {
                dx: 40.0,
                dy: -20.0
            }
        );
        let centre = cursor_offset((180.0, 280.0), 1.0, (100.0, 200.0), (160.0, 160.0), 1.0);
        assert_eq!(centre, CursorOffset { dx: 0.0, dy: 0.0 });
    }

    #[test]
    fn mixed_scale_screens_compare_points() {
        // Primary MacBook screen at 2× (the cursor's scale), orb on an external 1× screen to its
        // right at x = 1512 pt: the cursor sits 10 pt left of the orb's centre.
        let o = cursor_offset(
            (2.0 * 1582.0, 2.0 * 380.0),
            2.0,
            (1512.0, 300.0),
            (160.0, 160.0),
            1.0,
        );
        assert_eq!(o, CursorOffset { dx: -10.0, dy: 0.0 });
    }

    #[test]
    fn rate_is_capped_at_30_per_second_and_the_last_move_is_sent() {
        use std::sync::atomic::AtomicUsize;
        assert!(MIN_INTERVAL >= Duration::from_millis(1000 / 30));
        let (tx, rx) = bounded::<()>(1);
        let position = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (p, s) = (Arc::clone(&position), Arc::clone(&seen));
        let emitter = std::thread::spawn(move || {
            follow_loop(&rx, MIN_INTERVAL, || {
                s.lock().unwrap().push(p.load(Ordering::SeqCst));
            })
        });
        // A mouse moving for about 100 ms, one event per millisecond.
        let start = std::time::Instant::now();
        for i in 1..=100 {
            position.store(i, Ordering::SeqCst);
            let _ = tx.try_send(());
            std::thread::sleep(Duration::from_millis(1));
        }
        let moving = start.elapsed();
        std::thread::sleep(MIN_INTERVAL * 2);
        drop(tx);
        emitter.join().unwrap();
        let seen = seen.lock().unwrap();
        // One at the first move, then at most one per interval (plus the trailing one).
        let cap = (moving.as_millis() / MIN_INTERVAL.as_millis()) as usize + 2;
        assert!(seen.len() <= cap, "{} emissions in {moving:?}", seen.len());
        assert!(seen.len() < 100 / 4);
        assert_eq!(seen.last(), Some(&100), "{seen:?}");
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
