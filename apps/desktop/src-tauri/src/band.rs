//! The band: a small rounded bar at the top centre of the main screen, shown only while something
//! is live (dictation, meeting, call, file drop, update, short notice). It hangs from the screen's
//! top edge, wraps the notch where there is one, never takes the focus and follows every Space.
//!
//! The page (`src/band/`) owns the state machine and asks for its size (`band_fit`); this module
//! places the window, relays `band://` events (`band_show`) and the card buttons (`band_action`).
//! Placement ported from Coucou `windows/src-tauri/src/island.rs` and the notch measure from
//! `IslandScreenGeometry.swift` (MIT, © 2026 Louis Raillé); shapes, sounds and words are Ifa's.

use std::f32::consts::PI;

use serde::Serialize;
use serde_json::{json, Value};
use tauri::{
    AppHandle, Emitter, EventTarget, LogicalPosition, LogicalSize, Manager, WebviewWindow,
};

use crate::window::{self, Rect};

/// Label of the band window (`tauri.conf.json`).
pub const BAND_LABEL: &str = "band";
/// Event the page listens to.
pub const BAND_EVENT: &str = "band-event";
/// Event the owner's services listen to (core side only) for the band's card buttons.
pub const BAND_ACTION_EVENT: &str = "band-action";

/// Notch width when the screen has a notch but no auxiliary areas to measure it (Coucou).
const NOTCH_FALLBACK_WIDTH: f64 = 184.0;
/// Least room on each side of a wrapped notch, so the band shows past the camera housing.
pub const NOTCH_WING_MIN: f64 = 40.0;
/// Largest band the page may ask for: a card under the notch, never a panel.
pub const BAND_MAX: (f64, f64) = (720.0, 240.0);

/// A rectangle in logical points, top-left origin of the main screen.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Area {
    fn overlaps(&self, o: &Area) -> bool {
        self.x < o.x + o.width
            && o.x < self.x + self.width
            && self.y < o.y + o.height
            && o.y < self.y + self.height
    }

    fn inside(&self, o: &Area) -> bool {
        self.x >= o.x
            && self.y >= o.y
            && self.x + self.width <= o.x + o.width
            && self.y + self.height <= o.y + o.height
    }
}

impl From<Rect> for Area {
    fn from(r: Rect) -> Self {
        Area {
            x: f64::from(r.x),
            y: f64::from(r.y),
            width: f64::from(r.width),
            height: f64::from(r.height),
        }
    }
}

/// The camera housing at the top of a notched screen: its left edge (screen points) and size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Notch {
    pub x: f64,
    pub width: f64,
    pub height: f64,
}

/// Where the band may go: the whole main screen on macOS (the band hangs over the menu bar's
/// empty middle), the main monitor's work area elsewhere; and its notch, if any.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenGeom {
    pub area: Area,
    pub notch: Option<Notch>,
}

/// The notch of a screen from AppKit's readings (`safeAreaInsets.top`, the widths of
/// `auxiliaryTopLeftArea` / `auxiliaryTopRightArea`): `None` without a camera housing.
pub fn notch_from(
    frame: Area,
    safe_top: f64,
    aux_left: Option<f64>,
    aux_right: Option<f64>,
) -> Option<Notch> {
    if safe_top <= 0.0 {
        return None;
    }
    let measured = match (aux_left, aux_right) {
        (Some(l), Some(r)) => Some((l, frame.width - l - r)),
        _ => None,
    };
    let (left, width) = measured
        .filter(|&(_, w)| w > 0.0 && w < frame.width)
        .unwrap_or((
            (frame.width - NOTCH_FALLBACK_WIDTH) / 2.0,
            NOTCH_FALLBACK_WIDTH,
        ));
    Some(Notch {
        x: frame.x + left,
        width,
        height: safe_top,
    })
}

/// Where the band goes for a page that asks for `size`: glued to the top of `screen.area`,
/// centred on the notch (wrapping it, at least `NOTCH_WING_MIN` past each side) or on the screen.
/// When that would cover the orb's room (`keepout`: orb, Legba's card and alerts at their
/// tallest), the band moves beside it, still at the top and clear of the notch, flat (`false`).
/// `None`: no such place on this screen (the band stays hidden).
pub fn band_rect(
    screen: &ScreenGeom,
    size: (f64, f64),
    keepout: Option<Area>,
) -> Option<(Area, bool)> {
    let a = screen.area;
    let clamp_x = |x: f64, w: f64| x.max(a.x).min(a.x + a.width - w);
    let flat = |w: f64| {
        let w = w.min(a.width);
        Area {
            x: clamp_x(a.x + (a.width - w) / 2.0, w),
            y: a.y,
            width: w,
            height: size.1.min(a.height),
        }
    };
    let wrapped = screen.notch.map(|n| {
        let w = size.0.max(n.width + 2.0 * NOTCH_WING_MIN).min(a.width);
        Area {
            x: clamp_x(n.x + n.width / 2.0 - w / 2.0, w),
            y: a.y,
            width: w,
            height: size.1.max(n.height).min(a.height),
        }
    });
    let first = wrapped.unwrap_or_else(|| flat(size.0));
    let Some(k) = keepout.filter(|k| first.overlaps(k)) else {
        return Some((first, wrapped.is_some()));
    };
    // Beside the orb's room, the side nearer the middle first.
    let w = size.0.min(a.width);
    let gap = f64::from(window::NEAR_ORB_MARGIN);
    let mut sides = [k.x - gap - w, k.x + k.width + gap].map(|x| Area { x, ..flat(w) });
    let mid = a.x + a.width / 2.0;
    sides.sort_by(|p, q| {
        (p.x + w / 2.0 - mid)
            .abs()
            .total_cmp(&(q.x + w / 2.0 - mid).abs())
    });
    let housing = screen.notch.map(|n| Area {
        x: n.x,
        y: a.y,
        width: n.width,
        height: n.height,
    });
    sides
        .into_iter()
        .find(|r| r.inside(&a) && !r.overlaps(&k) && !housing.is_some_and(|h| r.overlaps(&h)))
        .map(|r| (r, false))
}

/// Answer of `band_fit`: the screen's notch (the page lays its wings out around it) and, when
/// the band wraps it, its left edge inside the band.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BandFit {
    pub shown: bool,
    pub notch: Option<NotchSize>,
    pub notch_left: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct NotchSize {
    pub width: f64,
    pub height: f64,
}

fn fit_answer(screen: &ScreenGeom, placed: Option<(Area, bool)>) -> BandFit {
    BandFit {
        shown: placed.is_some(),
        notch: screen.notch.map(|n| NotchSize {
            width: n.width,
            height: n.height,
        }),
        notch_left: placed
            .filter(|&(_, wraps)| wraps)
            .and_then(|(r, _)| screen.notch.map(|n| n.x - r.x)),
    }
}

/// The page asks for its size for the state it shows (0 × 0: nothing, the band hides). The core
/// places it at the top centre, shows it without focus, and says where the notch is. A call card
/// names its call (`call_id`): only then is it shown, for the call desk's click and voice gates.
#[tauri::command]
pub fn band_fit(
    window: WebviewWindow,
    width: f64,
    height: f64,
    call_id: Option<u64>,
) -> Result<BandFit, String> {
    if window.label() != BAND_LABEL {
        return Err("fenêtre non autorisée".into());
    }
    let screen = native::screen_geom(&window)?;
    let wanted = width.is_finite() && height.is_finite() && width >= 1.0 && height >= 1.0;
    let placed = wanted
        .then(|| {
            let size = (width.min(BAND_MAX.0), height.min(BAND_MAX.1));
            let keepout = window::orb_keepout_now(window.app_handle()).map(Area::from);
            band_rect(&screen, size, keepout)
        })
        .flatten();
    let Some((r, _)) = placed else {
        window.hide().map_err(|e| e.to_string())?;
        return Ok(fit_answer(&screen, None));
    };
    window
        .set_size(LogicalSize::new(r.width, r.height))
        .map_err(|e| e.to_string())?;
    window
        .set_position(LogicalPosition::new(r.x, r.y))
        .map_err(|e| e.to_string())?;
    if !window.is_visible().unwrap_or(false) {
        // Not focusable (its window config): shown without taking the focus from the owner's app.
        window.show().map_err(|e| e.to_string())?;
    }
    if let Some(id) = call_id {
        if let Some(desk) = window
            .app_handle()
            .try_state::<std::sync::Arc<crate::calls::CallDesk>>()
        {
            desk.shown(id, std::time::Instant::now());
        }
    }
    Ok(fit_answer(&screen, placed))
}

/// The card buttons the band may send, per state.
const ACTIONS: [(&str, &[&str]); 5] = [
    ("dictation", &["copy"]),
    ("call", &["answer", "decline"]),
    ("proposal", &["record", "later"]),
    ("update", &["install", "later"]),
    ("meeting", &["stop"]),
];

/// True for a known card button.
pub fn action_allowed(kind: &str, action: &str) -> bool {
    ACTIONS
        .iter()
        .any(|(k, actions)| *k == kind && actions.contains(&action))
}

/// A card button of the band: relayed to the core's services (`band-action`, never to a page),
/// with the card's own id when it has one (a call); « Plus tard » and « Refuser » also fold that
/// card at once, except a call's, folded by the call service once its decline is taken.
#[tauri::command]
pub fn band_action(
    window: WebviewWindow,
    kind: String,
    action: String,
    id: Option<u64>,
) -> Result<(), String> {
    if window.label() != BAND_LABEL {
        return Err("fenêtre non autorisée".into());
    }
    if !action_allowed(&kind, &action) {
        return Err("action inconnue".into());
    }
    let app = window.app_handle();
    // Meeting buttons go straight to the meeting service (no event another window could fake).
    if kind == "proposal" || kind == "meeting" {
        if let Some(m) = app.try_state::<crate::meeting::MeetingService>() {
            m.band_action(&kind, &action);
        }
    }
    let _ = app.emit_to(
        EventTarget::App,
        BAND_ACTION_EVENT,
        json!({ "kind": kind, "action": action, "id": id }),
    );
    if action == "later" || (action == "decline" && kind != "call") {
        band_show(app, json!({ "type": "end", "kind": kind }));
    }
    Ok(())
}

/// Sends a band event (`{type: 'start' | 'end' | 'level', kind, data, ttlMs}`, see `band/fsm.ts`)
/// to the band page. A start says whether a full-screen window is in front (the page then keeps
/// unsolicited cards away; a drop, the owner's own gesture, skips the probe) and rings Ifa's
/// opening chime for a card that asks for an answer. `data.appId` (a bundle id, an executable
/// path) becomes `data.icon`, the app's own icon read from the system; the id never reaches the page.
pub fn band_show(app: &AppHandle, mut ev: Value) {
    if let Some(live) = dictation_live(&ev) {
        DICTATING.store(live, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(data) = ev.get_mut("data").and_then(Value::as_object_mut) {
        if let Some(Value::String(id)) = data.remove("appId") {
            if let Some(icon) = crate::icons::app_icon(&id) {
                data.insert("icon".into(), icon.into());
            }
        }
    }
    if ev["type"] == "start" {
        let kind = ev["kind"].as_str().unwrap_or_default().to_owned();
        if kind != "drop" {
            let fullscreen = app
                .try_state::<std::sync::Arc<crate::core_api::CoreApi>>()
                .is_some_and(|core| core.quiet_now().fullscreen);
            ev["fullscreen"] = fullscreen.into();
        }
        if matches!(kind.as_str(), "call" | "proposal" | "update") {
            play(app, Chime::Open);
        }
    }
    let _ = app.emit_to(BAND_LABEL, BAND_EVENT, ev);
}

/// A dictation is listening or transcribing (the band shows it); read by the updater, which
/// never restarts Ifa under the owner's voice.
static DICTATING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn dictating() -> bool {
    DICTATING.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether a band event leaves a dictation live (`None`: not a dictation event).
pub fn dictation_live(ev: &Value) -> Option<bool> {
    (ev["kind"] == "dictation").then(|| {
        ev["type"] == "start"
            && matches!(
                ev["data"]["phase"].as_str(),
                Some("listening" | "transcribing")
            )
    })
}

/// Ifa's own two band sounds (never another app's): a card opens, a file is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chime {
    /// Rising fifth, D5 → A5: something waits for an answer.
    Open,
    /// A short downward glide, G5 → G4: a file swallowed.
    Drop,
}

/// Mono PCM of a band chime at `rate`, at most the voice earcons' peak, raised-cosine edges.
pub fn chime(kind: Chime, rate: u32) -> Vec<f32> {
    let (from, to, ms) = match kind {
        Chime::Open => (587.33_f32, 880.0_f32, 140),
        Chime::Drop => (784.0, 392.0, 120),
    };
    let len = (rate * ms / 1000) as usize;
    let ramp = ((rate * 12 / 1000) as usize).max(1);
    let r = rate as f32;
    let mut phase = 0.0f32;
    (0..len)
        .map(|i| {
            let t = i as f32 / len as f32;
            let freq = match kind {
                // Two notes with a continuous phase.
                Chime::Open => {
                    if t < 0.5 {
                        from
                    } else {
                        to
                    }
                }
                // Exponential glide, like a gulp.
                Chime::Drop => from * (to / from).powf(t),
            };
            phase = (phase + 2.0 * PI * freq / r) % (2.0 * PI);
            let edge = i.min(len - 1 - i);
            let gain = if edge < ramp {
                0.5 - 0.5 * (PI * edge as f32 / ramp as f32).cos()
            } else {
                1.0
            };
            phase.sin() * gain * ifa_voice::EARCON_PEAK
        })
        .collect()
}

/// Plays a chime through the speech output (so the microphone's echo canceller hears it), under
/// the owner's earcon setting.
pub fn play(app: &AppHandle, kind: Chime) {
    if let Some(hub) = app.try_state::<crate::voice::VoiceHub>() {
        hub.chime(chime(kind, ifa_voice::SAMPLE_RATE));
    }
}

/// Puts the band above the menu bar (its middle is where the band hangs) on macOS, as a panel
/// shown over full-screen apps and on every Space; on Windows, on every virtual desktop.
pub fn install(app: &AppHandle) {
    if let Some(band) = app.get_webview_window(BAND_LABEL) {
        native::above_menu_bar(&band);
    }
}

#[cfg(target_os = "macos")]
mod native {
    use super::{notch_from, Area, ScreenGeom};
    use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
    use objc2::{class, msg_send, sel, MainThreadMarker};
    use objc2_app_kit::{
        NSScreen, NSStatusWindowLevel, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
    };
    use std::sync::OnceLock;
    use std::time::Duration;
    use tauri::WebviewWindow;

    /// The main screen (the menu bar's, origin of the logical coordinates) and its notch.
    fn read(mtm: MainThreadMarker) -> Option<ScreenGeom> {
        let screen = NSScreen::screens(mtm).firstObject()?;
        let f = screen.frame();
        let area = Area {
            x: 0.0,
            y: 0.0,
            width: f.size.width,
            height: f.size.height,
        };
        let safe_top = screen.safeAreaInsets().top;
        let width = |r: objc2_foundation::NSRect| (r.size.width > 0.0).then_some(r.size.width);
        let notch = notch_from(
            area,
            safe_top,
            width(screen.auxiliaryTopLeftArea()),
            width(screen.auxiliaryTopRightArea()),
        );
        Some(ScreenGeom { area, notch })
    }

    pub fn screen_geom(window: &WebviewWindow) -> Result<ScreenGeom, String> {
        if let Some(mtm) = MainThreadMarker::new() {
            return read(mtm).ok_or_else(|| "aucun écran".into());
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        window
            .run_on_main_thread(move || {
                let _ = tx.send(MainThreadMarker::new().and_then(read));
            })
            .map_err(|e| e.to_string())?;
        rx.recv_timeout(Duration::from_millis(500))
            .ok()
            .flatten()
            .ok_or_else(|| "aucun écran".into())
    }

    pub fn above_menu_bar(window: &WebviewWindow) {
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            let Ok(ptr) = target.ns_window() else {
                return;
            };
            // SAFETY: Tauri's live NSWindow, used on the main thread.
            let ns: &NSWindow = unsafe { &*ptr.cast::<NSWindow>() };
            if let Some(mtm) = MainThreadMarker::new() {
                make_panel(ns, mtm);
            }
            ns.setLevel(NSStatusWindowLevel);
            ns.setCollectionBehavior(everywhere(ns.collectionBehavior()));
        });
    }

    /// On every Space, over a full-screen app, never moved by Exposé or cycled with ⌘`.
    pub fn everywhere(mut b: NSWindowCollectionBehavior) -> NSWindowCollectionBehavior {
        b.remove(
            NSWindowCollectionBehavior::MoveToActiveSpace
                | NSWindowCollectionBehavior::FullScreenPrimary,
        );
        b | NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle
    }

    /// The band's panel class, registered once.
    pub fn panel_class() -> Option<&'static AnyClass> {
        static PANEL: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
        *PANEL.get_or_init(|| {
            extern "C" fn no(_: &AnyObject, _: Sel) -> Bool {
                Bool::NO
            }
            let mut b = ClassBuilder::new(c"IfaBandPanel", class!(NSPanel))?;
            b.add_ivar::<Bool>(c"focusable");
            // SAFETY: both selectors return BOOL and take no argument.
            unsafe {
                b.add_method(sel!(canBecomeKeyWindow), no as extern "C" fn(_, _) -> _);
                b.add_method(sel!(canBecomeMainWindow), no as extern "C" fn(_, _) -> _);
            }
            Some(b.register())
        })
    }

    /// NSPanel adds no instance variable to NSWindow (both 520 bytes on macOS 26): with
    /// `focusable` added after the same base, both layouts match. Checked before each swap, so a
    /// future AppKit or tao is never overrun or misread.
    pub fn same_layout(panel: &AnyClass, window: &AnyClass) -> bool {
        let offset = |c: &AnyClass| c.instance_variable(c"focusable").map(|i| i.offset());
        panel.instance_size() == window.instance_size()
            && offset(panel).is_some()
            && offset(panel) == offset(window)
    }

    /// A Dock app's plain window is not drawn over another app's full-screen Space, a
    /// non-activating panel is: the band's window becomes one (an NSPanel subclass that never
    /// takes the key or main role, as the band is not focusable), as tauri-nspanel does. It keeps
    /// tao's `focusable` instance variable at the same place, since tao reads and writes it by
    /// name (`set_focusable`); the band must still never be made focusable.
    fn make_panel(ns: &NSWindow, _mtm: MainThreadMarker) {
        let Some(panel) = panel_class() else {
            log::warn!("band panel class not registered: band stays a plain window");
            return;
        };
        let obj: &AnyObject = ns.as_ref();
        let class = obj.class();
        if class.name() == c"IfaBandPanel" {
            return;
        }
        // Only tao's own class, or the KVO subclass AppKit swaps in once something observes the
        // window (as it does on macOS 26). KVO adds no instance variable, and removing an
        // observer later leaves the panel class in place, as it is not a KVO class.
        let tao = |c: &AnyClass| c.name() == c"TaoWindow";
        let kvo_of_tao = class.name().to_bytes().starts_with(b"NSKVONotifying_")
            && class.superclass().is_some_and(tao);
        if !tao(class) && !kvo_of_tao {
            log::warn!(
                "band window has an unexpected class {:?} (superclass {:?}): band stays a plain window",
                class.name(),
                class.superclass().map(|s| s.name())
            );
            return;
        }
        if !same_layout(panel, class) {
            log::warn!("band panel layout differs from its window: band stays a plain window");
            return;
        }
        // SAFETY: tao's window class with the same instance layout as the panel class (checked
        // above), on the main thread; `focusable` keeps its value at the same offset.
        unsafe { AnyObject::set_class(obj, panel) };
        log::info!("band: shown as a panel on every Space");
        ns.setStyleMask(ns.styleMask() | NSWindowStyleMask::NonactivatingPanel);
        // SAFETY: NSPanel setters taking a BOOL, on a panel now.
        unsafe {
            let _: () = msg_send![ns, setHidesOnDeactivate: false];
            let _: () = msg_send![ns, setBecomesKeyOnlyIfNeeded: true];
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod native {
    use super::{Area, ScreenGeom};
    use tauri::WebviewWindow;

    /// The primary monitor's work area (above or beside a taskbar placed at the top): no notch.
    pub fn screen_geom(window: &WebviewWindow) -> Result<ScreenGeom, String> {
        let m = window
            .primary_monitor()
            .map_err(|e| e.to_string())?
            .ok_or("aucun écran")?;
        let w = m.work_area();
        let r = crate::window::monitor_rect(
            (w.position.x, w.position.y),
            (w.size.width, w.size.height),
            m.scale_factor(),
        );
        Ok(ScreenGeom {
            area: Area::from(r),
            notch: None,
        })
    }

    #[cfg(not(windows))]
    pub fn above_menu_bar(_window: &WebviewWindow) {}

    /// Windows keeps a tool window on every virtual desktop (and out of the taskbar and Alt+Tab);
    /// the band is already topmost, so it stays over a full-screen app too.
    #[cfg(windows)]
    pub fn above_menu_bar(window: &WebviewWindow) {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, SWP_FRAMECHANGED,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_EX_APPWINDOW,
            WS_EX_TOOLWINDOW,
        };
        let Ok(hwnd) = window.hwnd() else { return };
        // SAFETY: the band's live window handle; only its extended style changes.
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let ex = (ex | WS_EX_TOOLWINDOW.0 as isize) & !(WS_EX_APPWINDOW.0 as isize);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
            // The new style applies now, even if the band is already shown.
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: Area = Area {
        x: 0.0,
        y: 0.0,
        width: 1440.0,
        height: 900.0,
    };
    const PRO: Area = Area {
        x: 0.0,
        y: 0.0,
        width: 1512.0,
        height: 982.0,
    };

    fn flat(area: Area) -> ScreenGeom {
        ScreenGeom { area, notch: None }
    }

    fn notched() -> ScreenGeom {
        ScreenGeom {
            area: PRO,
            notch: notch_from(PRO, 32.0, Some(661.0), Some(661.0)),
        }
    }

    #[test]
    fn notch_is_measured_or_falls_back() {
        assert_eq!(notch_from(MAC, 0.0, None, None), None);
        let n = notch_from(PRO, 32.0, Some(661.0), Some(661.0)).unwrap();
        assert_eq!((n.x, n.width, n.height), (661.0, 190.0, 32.0));
        // Notched but unmeasured: Coucou's width, centred.
        let n = notch_from(PRO, 32.0, None, Some(600.0)).unwrap();
        assert_eq!((n.x, n.width), ((1512.0 - 184.0) / 2.0, 184.0));
    }

    #[test]
    fn band_rect_no_notch_is_top_centre() {
        let (r, wraps) = band_rect(&flat(MAC), (232.0, 34.0), None).unwrap();
        assert!(!wraps);
        assert_eq!(
            r,
            Area {
                x: 604.0,
                y: 0.0,
                width: 232.0,
                height: 34.0
            }
        );
        // Windows: the top of the work area (a taskbar on top pushes it down), centred on it.
        let work = Area {
            x: -1920.0,
            y: 40.0,
            width: 1920.0,
            height: 1000.0,
        };
        let (r, _) = band_rect(&flat(work), (300.0, 80.0), None).unwrap();
        assert_eq!((r.x, r.y), (-1920.0 + 810.0, 40.0));
        // Never wider than the screen.
        let (r, _) = band_rect(
            &flat(Area {
                width: 200.0,
                ..MAC
            }),
            (720.0, 34.0),
            None,
        )
        .unwrap();
        assert_eq!((r.x, r.width), (0.0, 200.0));
    }

    #[test]
    fn band_rect_wraps_notch() {
        let s = notched();
        let n = s.notch.unwrap();
        // A small compact band still covers the housing with room on both sides.
        let (r, wraps) = band_rect(&s, (100.0, 20.0), None).unwrap();
        assert!(wraps);
        assert_eq!(r.y, 0.0);
        assert!(r.x <= n.x - NOTCH_WING_MIN && r.x + r.width >= n.x + n.width + NOTCH_WING_MIN);
        assert!(r.height >= n.height);
        assert!(((r.x + r.width / 2.0) - (n.x + n.width / 2.0)).abs() < 1e-9);
        // A card hangs under it, as tall as asked.
        let (r, _) = band_rect(&s, (340.0, 120.0), None).unwrap();
        assert_eq!((r.width, r.height), (340.0, 120.0));
        assert_eq!(fit_answer(&s, Some((r, true))).notch_left, Some(n.x - r.x));
    }

    #[test]
    fn band_clear_of_legba_keepout() {
        // The orb parked at the top middle: its room (orb + card + alerts at their tallest).
        let keepout = Area {
            x: 560.0,
            y: 0.0,
            width: 420.0,
            height: 520.0,
        };
        let (r, wraps) = band_rect(&flat(MAC), (232.0, 34.0), Some(keepout)).unwrap();
        assert!(!wraps && !r.overlaps(&keepout) && r.inside(&MAC) && r.y == 0.0);
        // Under a notch: beside the room and never half under the camera housing.
        let s = notched();
        let n = s.notch.unwrap();
        let keepout = Area {
            x: 500.0,
            y: 0.0,
            width: 400.0,
            height: 500.0,
        };
        let (r, wraps) = band_rect(&s, (232.0, 34.0), Some(keepout)).unwrap();
        assert!(!wraps && !r.overlaps(&keepout));
        assert!(r.x + r.width <= n.x || r.x >= n.x + n.width);
        assert_eq!(fit_answer(&s, Some((r, wraps))).notch_left, None);
        // Elsewhere on screen, the orb changes nothing.
        let far = Area {
            x: 1100.0,
            y: 600.0,
            width: 320.0,
            height: 280.0,
        };
        assert_eq!(
            band_rect(&flat(MAC), (232.0, 34.0), Some(far)).unwrap().0.x,
            604.0
        );
        // No room beside it: the band stays hidden rather than cover Legba's card.
        let wide = Area {
            x: 100.0,
            y: 0.0,
            width: 1240.0,
            height: 500.0,
        };
        assert_eq!(band_rect(&flat(MAC), (232.0, 34.0), Some(wide)), None);
    }

    #[test]
    fn dictation_live_follows_its_phases() {
        let start =
            |p: &str| json!({ "type": "start", "kind": "dictation", "data": { "phase": p } });
        assert_eq!(dictation_live(&start("listening")), Some(true));
        assert_eq!(dictation_live(&start("transcribing")), Some(true));
        assert_eq!(dictation_live(&start("copied")), Some(false));
        assert_eq!(dictation_live(&start("error")), Some(false));
        assert_eq!(
            dictation_live(&json!({ "type": "end", "kind": "dictation" })),
            Some(false)
        );
        assert_eq!(
            dictation_live(&json!({ "type": "start", "kind": "update" })),
            None
        );
    }

    #[test]
    fn only_known_card_buttons_pass() {
        assert!(action_allowed("call", "answer"));
        assert!(action_allowed("proposal", "later"));
        assert!(action_allowed("meeting", "stop"));
        assert!(!action_allowed("dictation", "stop"));
        assert!(action_allowed("dictation", "copy"));
        assert!(!action_allowed("call", "install"));
        assert!(!action_allowed("../x", "answer"));
    }

    #[test]
    fn chimes_are_short_soft_and_distinct() {
        for kind in [Chime::Open, Chime::Drop] {
            let pcm = chime(kind, 16_000);
            assert!(
                pcm.len() >= 16_000 / 10 && pcm.len() <= 16_000 / 5,
                "{kind:?}"
            );
            let peak = pcm.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!(peak <= ifa_voice::EARCON_PEAK + 1e-6 && peak > 0.0);
            // Silent edges: no click.
            assert!(pcm[0].abs() < 1e-3 && pcm[pcm.len() - 1].abs() < 1e-2);
        }
        assert_ne!(chime(Chime::Open, 16_000), chime(Chime::Drop, 16_000));
    }

    fn conf_window(label: &str) -> Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json");
        let conf: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        conf["app"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["label"] == label)
            .cloned()
            .unwrap()
    }

    #[test]
    fn band_never_takes_focus() {
        let band = conf_window(BAND_LABEL);
        assert_eq!(band["url"], json!("index.html?view=band"));
        for (key, want) in [
            ("focusable", false),
            ("focus", false),
            ("visible", false),
            ("decorations", false),
            ("shadow", false),
            ("resizable", false),
            ("transparent", true),
            ("alwaysOnTop", true),
            ("skipTaskbar", true),
            ("acceptFirstMouse", true),
        ] {
            assert_eq!(band[key], json!(want), "{key}");
        }
        // Glass only through native effects, and the band has none: an opaque ink of its own.
        assert!(band.get("windowEffects").is_none());
        // On every Space and over full-screen apps, like the orb (fd9e90b).
        assert!(window::EVERYWHERE_LABELS.contains(&BAND_LABEL));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn band_is_on_every_space_and_over_full_screen_apps() {
        use objc2_app_kit::NSWindowCollectionBehavior as B;
        let b = native::everywhere(B::MoveToActiveSpace | B::FullScreenPrimary | B::Managed);
        assert!(b.contains(B::CanJoinAllSpaces | B::FullScreenAuxiliary | B::Stationary));
        assert!(b.contains(B::IgnoresCycle | B::Managed));
        assert!(!b.intersects(B::MoveToActiveSpace | B::FullScreenPrimary));
    }

    /// A class built like tao's `TaoWindow` (NSWindow + a `focusable` BOOL) has the panel's layout.
    #[cfg(target_os = "macos")]
    #[test]
    fn band_panel_has_tao_windows_layout() {
        use objc2::runtime::{AnyClass, Bool, ClassBuilder};
        let panel = native::panel_class().expect("panel class");
        let mut b = ClassBuilder::new(c"IfaTestTaoWindow", AnyClass::get(c"NSWindow").unwrap())
            .expect("test class");
        b.add_ivar::<Bool>(c"focusable");
        let tao_like = b.register();
        assert!(native::same_layout(panel, tao_like));
        // A plain window lacks `focusable`: never swapped onto.
        assert!(!native::same_layout(
            panel,
            AnyClass::get(c"NSWindow").unwrap()
        ));
        assert!(std::ptr::eq(native::panel_class().unwrap(), panel));
    }
}
