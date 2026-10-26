//! Zone capture (« capture de zone »): a shortcut (⌃⌥X, Ctrl+Alt+X on Windows; configurable)
//! captures the display under the pointer through the screen-control privacy rules (denied and
//! protected apps blacked out, Ifa's own windows left out, a refused front app never captured),
//! then a transparent overlay lets the owner drag a zone; the zone opens in the editor, where it
//! is annotated (arrows, boxes, pen), copied, pasted back into the app it came from, saved, or
//! asked about (`screen.ask_image`, the sensitive-source policy applied by the brain).
//!
//! Without Screen Recording nothing is captured and nothing prompts: the orb says what to grant
//! and the settings open at « Contrôle de l'écran ». The picture never reaches a log (sizes and
//! error kinds only). Flow ported from Coucou `NotchBuddy/Sources/App/ScreenCapture.swift` (MIT,
//! (c) 2026 Louis Raillé), with Ifa's own capture instead of `screencapture -i`.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use ifa_screen::{
    AppInfo, ImageClipboard, PermissionState, PrivacyReason, PrivacyRules, Rect, ScreenBackends,
    ScreenError, WindowSource, ZonePng, ZoneShot,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

use crate::agent::check_window;
use crate::brain::Supervisor;

pub const OVERLAY_LABEL: &str = "zone-overlay";
pub const EDITOR_LABEL: &str = "zone-editor";
/// The overlay starts a fresh selection on this event.
const START_EVENT: &str = "zone-start";
/// A zone smaller than this (in the overlay's pixels, either side) is a click, not a zone.
pub const MIN_VIEW_PX: f64 = 4.0;
/// Longest question sent to the brain (its protocol bound).
const QUESTION_MAX_CHARS: usize = 500;
/// The target app takes the keyboard back before ⌘V (Coucou's delay).
const ACTIVATE_SETTLE: Duration = Duration::from_millis(250);
/// The pasted image stays this long before the owner's clipboard comes back (a terminal app
/// reads the clipboard a little later).
const RESTORE_AFTER: Duration = Duration::from_millis(1500);
/// Longest wait for the brain's sensitive apps (without them, no capture).
const BRAIN_APPS_WAIT: Duration = Duration::from_millis(1500);

const FR_JSON: &str = include_str!("../../src/i18n/fr.json");

/// The orb's chips of the zone capture (`zone.chip` in fr.json).
#[derive(Deserialize)]
struct Chips {
    permission: String,
    refused: String,
    failed: String,
    copied: String,
    #[serde(rename = "pastedFallback")]
    pasted_fallback: String,
    #[serde(rename = "pastedFallbackWin")]
    pasted_fallback_win: String,
    saved: String,
    unavailable: String,
}

fn chips() -> &'static Chips {
    #[derive(Deserialize)]
    struct Zone {
        chip: Chips,
    }
    #[derive(Deserialize)]
    struct Texts {
        zone: Zone,
    }
    static T: OnceLock<Chips> = OnceLock::new();
    T.get_or_init(|| {
        serde_json::from_str::<Texts>(FR_JSON)
            .map(|t| t.zone.chip)
            .expect("fr.json: zone.chip")
    })
}

/// The owner's drag in the overlay, in its CSS pixels from its top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct ViewRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// The overlay's rectangle `r` (its view is `view` CSS pixels and covers `display`) in global
/// points, clamped to the display. `None` for a click, a non-finite value or an empty view.
pub fn to_global(r: &ViewRect, view: (f64, f64), display: Rect) -> Option<Rect> {
    let finite = [r.x, r.y, r.w, r.h, view.0, view.1]
        .iter()
        .all(|v| v.is_finite());
    if !finite || view.0 < 1.0 || view.1 < 1.0 {
        return None;
    }
    let r = Rect::new(r.x, r.y, r.w, r.h);
    if r.w < MIN_VIEW_PX || r.h < MIN_VIEW_PX {
        return None;
    }
    let (sx, sy) = (display.w / view.0, display.h / view.1);
    Rect::new(
        display.x + r.x * sx,
        display.y + r.y * sy,
        r.w * sx,
        r.h * sy,
    )
    .intersection(&display)
}

/// Outcome of the shortcut.
#[derive(Debug, Clone, PartialEq)]
pub enum Begin {
    /// The display is captured; the overlay covers `display` (global points).
    Selecting {
        display: Rect,
    },
    /// Screen Recording is not granted: nothing captured, nothing asked.
    NeedsPermission,
    /// The front app (or page) may not be captured.
    Refused(PrivacyReason),
    /// A selection is already open.
    Busy,
    Failed,
}

struct Selecting {
    shot: ZoneShot,
    windows: Arc<dyn WindowSource>,
}

/// The zone in the editor.
pub struct Editing {
    pub png: ZonePng,
    pub app: AppInfo,
    pub source: Option<String>,
    pub local_only: bool,
    pub masked: bool,
    /// Pixels per point of the capture (to show it at its on-screen size).
    pub scale: f64,
    windows: Arc<dyn WindowSource>,
}

impl Editing {
    /// Brings back the app the zone was taken from (best effort: it may have quit).
    pub fn reactivate(&self) {
        let _ = self.windows.activate(self.app.pid);
    }
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Starting,
    Selecting(Selecting),
    Editing(Editing),
}

/// The zone capture's state (managed by the app). One capture at a time.
#[derive(Default)]
pub struct Zone {
    phase: Mutex<Phase>,
}

fn lock(m: &Mutex<Phase>) -> std::sync::MutexGuard<'_, Phase> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The capture may run: Screen Recording granted (Windows has no such permission).
fn may_capture(state: PermissionState) -> bool {
    state == PermissionState::Granted || (cfg!(windows) && state == PermissionState::Unsupported)
}

impl Zone {
    /// The shortcut: captures the display under the pointer (the main one if unknown) with
    /// `rules`. A zone still in the editor is dropped (a new capture replaces it).
    pub fn begin(&self, backends: &ScreenBackends, rules: &PrivacyRules) -> Begin {
        {
            let mut phase = lock(&self.phase);
            if matches!(*phase, Phase::Starting | Phase::Selecting(_)) {
                return Begin::Busy;
            }
            *phase = Phase::Starting;
        }
        let out = self.capture(backends, rules);
        let mut phase = lock(&self.phase);
        match out {
            Ok((shot, display)) => {
                *phase = Phase::Selecting(Selecting {
                    shot,
                    windows: backends.windows.clone(),
                });
                Begin::Selecting { display }
            }
            Err(e) => {
                *phase = Phase::Idle;
                match e {
                    ScreenError::PermissionMissing(_) => Begin::NeedsPermission,
                    ScreenError::PrivacyRefused(r) => Begin::Refused(r),
                    other => {
                        log::warn!("zone capture failed: {other}");
                        Begin::Failed
                    }
                }
            }
        }
    }

    fn capture(
        &self,
        backends: &ScreenBackends,
        rules: &PrivacyRules,
    ) -> ifa_screen::Result<(ZoneShot, Rect)> {
        // Read without a prompt; nothing is captured (or asked) without the permission.
        let state = backends.permissions.status().screen_recording;
        if !may_capture(state) {
            return Err(ScreenError::PermissionMissing(
                ifa_screen::Permission::ScreenRecording,
            ));
        }
        let layout = backends.displays.layout()?;
        let display = backends
            .poster
            .cursor()
            .ok()
            .and_then(|p| layout.display_at(p))
            .or_else(|| layout.displays.iter().find(|d| d.is_main))
            .or(layout.displays.first())
            .copied()
            .ok_or_else(|| ScreenError::Failed("aucun écran".into()))?;
        let shot = backends
            .capture
            .capture_zone(backends.windows.as_ref(), rules, display.id)?;
        Ok((shot, display.bounds))
    }

    /// The owner let go of the mouse: the zone (overlay pixels) is cropped from the capture
    /// and goes to the editor. `None` for a click or a stale overlay (the capture is dropped).
    pub fn commit(&self, r: &ViewRect, view: (f64, f64)) -> Option<(Rect, Rect)> {
        let mut phase = lock(&self.phase);
        let Phase::Selecting(sel) = std::mem::take(&mut *phase) else {
            return None;
        };
        let display = sel.shot.region();
        let zone = to_global(r, view, display)?;
        let png = match sel.shot.crop_png(zone) {
            Ok(png) => png,
            Err(e) => {
                log::warn!("zone not cropped: {e}");
                return None;
            }
        };
        log::info!(
            "zone captured: {}x{} px, {} bytes, masked {}",
            png.width,
            png.height,
            png.png.len(),
            sel.shot.masked
        );
        let scale = f64::from(png.width) / png.region.w.max(1.0);
        *phase = Phase::Editing(Editing {
            png,
            app: sel.shot.app.clone(),
            source: sel.shot.source.clone(),
            local_only: sel.shot.local_only,
            masked: sel.shot.masked,
            scale,
            windows: sel.windows,
        });
        Some((zone, display))
    }

    /// Esc in the overlay (or the overlay lost): the capture is dropped, nothing kept. Returns
    /// what to bring back to the front.
    pub fn cancel(&self) -> Option<(Arc<dyn WindowSource>, i32)> {
        let mut phase = lock(&self.phase);
        match std::mem::take(&mut *phase) {
            Phase::Selecting(sel) => Some((sel.windows, sel.shot.app.pid)),
            other => {
                *phase = other;
                None
            }
        }
    }

    /// What the editor shows (the zone as a PNG data URL, its size, where it came from).
    pub fn editor_state(&self) -> Option<Value> {
        let phase = lock(&self.phase);
        let Phase::Editing(e) = &*phase else {
            return None;
        };
        let b64 = base64::engine::general_purpose::STANDARD.encode(&e.png.png);
        Some(json!({
            "image": format!("data:image/png;base64,{b64}"),
            "width": e.png.width,
            "height": e.png.height,
            "scale": e.scale,
            "app": e.app.name,
            "localOnly": e.local_only,
            "masked": e.masked,
        }))
    }

    /// The owner's picture (maybe annotated) back from the editor, checked against the zone:
    /// a PNG of the zone's exact size.
    pub fn checked_png(&self, png_b64: &str) -> Result<Vec<u8>, String> {
        let (w, h) = {
            let phase = lock(&self.phase);
            let Phase::Editing(e) = &*phase else {
                return Err("aucune capture en cours".into());
            };
            (e.png.width, e.png.height)
        };
        let png = base64::engine::general_purpose::STANDARD
            .decode(png_b64)
            .map_err(|_| "image invalide".to_string())?;
        ifa_screen::check_png(&png, (w, h)).map_err(|e| e.to_string())?;
        Ok(png)
    }

    /// What `screen.ask_image` needs of the edited zone: the core's tags and its size.
    pub fn ask_tags(&self) -> Option<AskTags> {
        let phase = lock(&self.phase);
        let Phase::Editing(e) = &*phase else {
            return None;
        };
        Some(AskTags {
            app: e.app.clone(),
            source: e.source.clone(),
            local_only: e.local_only,
            size: (e.png.width, e.png.height),
        })
    }

    /// The editor is done (copied, pasted, saved, closed): the zone is forgotten.
    pub fn finish(&self) -> Option<Editing> {
        let mut phase = lock(&self.phase);
        match std::mem::take(&mut *phase) {
            Phase::Editing(e) => Some(e),
            other => {
                *phase = other;
                None
            }
        }
    }
}

/// The core's own tags of the edited zone (`screen.ask_image`) and its size in pixels.
pub struct AskTags {
    pub app: AppInfo,
    pub source: Option<String>,
    pub local_only: bool,
    pub size: (u32, u32),
}

/// How a paste ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pasted {
    /// ⌘V sent; the owner's clipboard comes back unless something was copied meanwhile.
    Pasted,
    /// The keys could not be sent (no Accessibility): the image stays on the clipboard.
    CopiedOnly,
    Failed,
}

/// Pastes `png` into the app brought back by `activate`: the owner's clipboard is saved (when
/// readable without an alert), the image goes up marked transient, ⌘V, then after
/// [`RESTORE_AFTER`] the owner's clipboard is put back only if the clipboard is still ours.
pub fn paste_image(
    clip: &dyn ImageClipboard,
    activate: impl FnOnce(),
    sleep: impl Fn(Duration),
    png: &[u8],
) -> Pasted {
    activate();
    sleep(ACTIVATE_SETTLE);
    let saved = clip.save();
    let ours = match clip.put_png(png, true) {
        Ok(n) => n,
        Err(e) => {
            log::warn!("zone not put on the clipboard: {e}");
            return Pasted::Failed;
        }
    };
    if let Err(e) = clip.paste_chord() {
        log::info!("zone paste keys not sent ({e}): left on the clipboard");
        // A plain copy: the owner pastes it by hand.
        return match clip.put_png(png, false) {
            Ok(_) => Pasted::CopiedOnly,
            Err(_) => Pasted::Failed,
        };
    }
    sleep(RESTORE_AFTER);
    if let Some(saved) = saved {
        clip.restore(saved, ours);
    }
    Pasted::Pasted
}

/// The brain's sensitive apps from its `screen.sensitive_apps` reply; `None` (brain away, timed
/// out, an error or a malformed answer) means no capture at all.
pub fn required_apps(reply: Option<Value>) -> Option<Value> {
    reply?.get("apps").filter(|a| a.is_array()).cloned()
}

// --- Tauri wiring ------------------------------------------------------------------------

fn chip(app: &AppHandle, text: &str) {
    let _ = app.emit_to(
        crate::window::ORB_LABEL,
        "orb-chip",
        json!({ "text": text }),
    );
}

/// The shortcut (or the menu bar): captures, then shows the overlay. Never prompts.
pub async fn start(app: AppHandle) {
    // A zone still in the editor is replaced by the new one.
    if let Some(editor) = app.get_webview_window(EDITOR_LABEL) {
        let _ = editor.close();
    }
    if let Some(old) = app.state::<Zone>().finish() {
        drop(old);
    }
    let reply = {
        let supervisor = app.state::<Supervisor>();
        let call = supervisor.call("screen.sensitive_apps", json!({}));
        tokio::time::timeout(BRAIN_APPS_WAIT, call)
            .await
            .ok()
            .and_then(Result::ok)
    };
    // Fail closed: without the owner's sensitive apps, nothing is captured.
    let Some(brain_apps) = required_apps(reply) else {
        log::warn!("zone capture refused: sensitive apps unavailable");
        return chip(&app, &chips().unavailable);
    };
    let core = app.state::<Arc<crate::core_api::CoreApi>>().inner().clone();
    let setup = core.zone_setup(brain_apps);
    let (backends, rules) = match setup {
        Ok(s) => s,
        Err(e) => {
            log::warn!("zone capture unavailable: {}", e.message);
            return chip(&app, &chips().unavailable);
        }
    };
    let handle = app.clone();
    let begun = tauri::async_runtime::spawn_blocking(move || {
        handle.state::<Zone>().begin(&backends, &rules)
    })
    .await
    .unwrap_or(Begin::Failed);
    match begun {
        Begin::Selecting { display } => show_overlay(&app, display),
        Begin::NeedsPermission => {
            chip(&app, &chips().permission);
            let goto = crate::agent::settings_goto(Some("screen"), None);
            if let Err(e) = crate::agent::open_settings_at(&app, &goto) {
                log::warn!("settings not opened: {e}");
            }
        }
        Begin::Refused(_) => chip(&app, &chips().refused),
        Begin::Busy => {}
        Begin::Failed => chip(&app, &chips().failed),
    }
}

fn place(window: &WebviewWindow, r: Rect) -> tauri::Result<()> {
    // Global points are logical on macOS, physical pixels on Windows (see ifa-screen).
    if cfg!(windows) {
        window.set_size(tauri::PhysicalSize::new(r.w as u32, r.h as u32))?;
        window.set_position(tauri::PhysicalPosition::new(r.x as i32, r.y as i32))
    } else {
        window.set_size(tauri::LogicalSize::new(r.w, r.h))?;
        window.set_position(tauri::LogicalPosition::new(r.x, r.y))
    }
}

fn show_overlay(app: &AppHandle, display: Rect) {
    let shown = crate::agent::window_from_config(app, OVERLAY_LABEL).and_then(|w| {
        native::above_everything(&w);
        place(&w, display).map_err(|e| e.to_string())?;
        let _ = app.emit_to(OVERLAY_LABEL, START_EVENT, json!({}));
        w.show().map_err(|e| e.to_string())?;
        w.set_focus().map_err(|e| e.to_string())
    });
    if let Err(e) = shown {
        log::warn!("zone overlay not shown: {e}");
        if let Some((windows, pid)) = app.state::<Zone>().cancel() {
            let _ = windows.activate(pid);
        }
        chip(app, &chips().failed);
    }
}

fn hide_overlay(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = w.hide();
    }
}

/// The editor's size for a zone of `zone` points on `display`: the zone at its on-screen size
/// when it fits, with room for the tools and the question; never larger than 90 % of the display.
pub fn editor_rect(zone: Rect, display: Rect) -> Rect {
    const CHROME_W: f64 = 48.0;
    const CHROME_H: f64 = 196.0;
    let max_w = (display.w * 0.9).min(1100.0);
    let max_h = (display.h * 0.9).min(820.0);
    let w = (zone.w + CHROME_W).clamp(560.0, max_w.max(560.0));
    let h = (zone.h + CHROME_H).clamp(380.0, max_h.max(380.0));
    Rect::new(
        display.x + (display.w - w) / 2.0,
        display.y + (display.h - h) / 2.0,
        w,
        h,
    )
}

fn open_editor(app: &AppHandle, zone: Rect, display: Rect) -> Result<(), String> {
    let editor = crate::agent::window_from_config(app, EDITOR_LABEL)?;
    let r = editor_rect(zone, display);
    place(&editor, r).map_err(|e| e.to_string())?;
    let handle = app.clone();
    editor.on_window_event(move |e| {
        // Closed by its own button: the zone is forgotten and the owner's app comes back.
        if matches!(e, tauri::WindowEvent::Destroyed) {
            if let Some(edit) = handle.state::<Zone>().finish() {
                edit.reactivate();
            }
        }
    });
    editor.show().map_err(|e| e.to_string())?;
    editor.set_focus().map_err(|e| e.to_string())
}

/// Mouse up in the overlay: the zone goes to the editor (a click or an empty zone cancels).
#[tauri::command]
pub fn zone_overlay_commit(
    app: AppHandle,
    window: tauri::Window,
    zone: tauri::State<'_, Zone>,
    rect: ViewRect,
    view_w: f64,
    view_h: f64,
) -> Result<(), String> {
    check_window(window.label(), &[OVERLAY_LABEL])?;
    hide_overlay(&app);
    match zone.commit(&rect, (view_w, view_h)) {
        Some((zone_rect, display)) => open_editor(&app, zone_rect, display).inspect_err(|e| {
            log::warn!("zone editor not opened: {e}");
        }),
        None => {
            if let Some((windows, pid)) = zone.cancel() {
                let _ = windows.activate(pid);
            }
            Ok(())
        }
    }
}

/// Esc in the overlay: nothing is kept.
#[tauri::command]
pub fn zone_overlay_cancel(
    app: AppHandle,
    window: tauri::Window,
    zone: tauri::State<'_, Zone>,
) -> Result<(), String> {
    check_window(window.label(), &[OVERLAY_LABEL])?;
    hide_overlay(&app);
    if let Some((windows, pid)) = zone.cancel() {
        let _ = windows.activate(pid);
    }
    Ok(())
}

/// The zone the editor shows (`null` once it is gone).
#[tauri::command]
pub fn zone_editor_state(
    window: tauri::Window,
    zone: tauri::State<'_, Zone>,
) -> Result<Value, String> {
    check_window(window.label(), &[EDITOR_LABEL])?;
    Ok(zone.editor_state().unwrap_or(Value::Null))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZoneAction {
    Copy,
    Paste,
    Save,
    Close,
}

/// The editor's buttons. `png`: the zone as drawn on (the same size as the capture). Returns
/// `done` (the editor closes), or `cancelled` (the save panel was dismissed: it stays open).
#[tauri::command]
pub async fn zone_act(
    app: AppHandle,
    window: tauri::Window,
    action: ZoneAction,
    png: Option<String>,
) -> Result<&'static str, String> {
    check_window(window.label(), &[EDITOR_LABEL])?;
    let zone = app.state::<Zone>();
    let bytes = match (action, png) {
        (ZoneAction::Close, _) => None,
        (_, Some(b64)) => Some(zone.checked_png(&b64)?),
        (_, None) => return Err("image manquante".into()),
    };
    if action == ZoneAction::Save {
        let png = bytes.as_deref().unwrap_or_default().to_vec();
        if !save(&app, png).await? {
            return Ok("cancelled");
        }
        chip(&app, &chips().saved);
    }
    let Some(edit) = zone.finish() else {
        return Err("aucune capture en cours".into());
    };
    // The editor goes first: it must not be in front of the app the zone goes back to.
    if let Some(editor) = app.get_webview_window(EDITOR_LABEL) {
        let _ = editor.close();
    }
    match (action, bytes) {
        (ZoneAction::Copy, Some(png)) => {
            let copied = ifa_screen::default_image_clipboard().put_png(&png, false);
            edit.reactivate();
            match copied {
                Ok(_) => chip(&app, &chips().copied),
                Err(_) => chip(&app, &chips().failed),
            }
        }
        (ZoneAction::Paste, Some(png)) => {
            let handle = app.clone();
            let outcome = tauri::async_runtime::spawn_blocking(move || {
                let clip = ifa_screen::default_image_clipboard();
                paste_image(
                    clip.as_ref(),
                    || edit.reactivate(),
                    std::thread::sleep,
                    &png,
                )
            })
            .await
            .unwrap_or(Pasted::Failed);
            match outcome {
                Pasted::Pasted => {}
                Pasted::CopiedOnly if cfg!(windows) => chip(&handle, &chips().pasted_fallback_win),
                Pasted::CopiedOnly => chip(&handle, &chips().pasted_fallback),
                Pasted::Failed => chip(&handle, &chips().failed),
            }
        }
        _ => edit.reactivate(),
    }
    Ok("done")
}

/// The owner picks where to save (the Desktop proposed); true once written.
async fn save(app: &AppHandle, png: Vec<u8>) -> Result<bool, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut panel = app
        .dialog()
        .file()
        .set_file_name(file_name(now_local()))
        .add_filter("PNG", &["png"]);
    if let Ok(desktop) = app.path().desktop_dir() {
        panel = panel.set_directory(desktop);
    }
    if let Some(parent) = app.get_webview_window(EDITOR_LABEL) {
        panel = panel.set_parent(&parent);
    }
    panel.save_file(move |p| {
        let _ = tx.send(p.and_then(|p| p.into_path().ok()));
    });
    let Some(path) = rx.await.ok().flatten() else {
        return Ok(false);
    };
    tauri::async_runtime::spawn_blocking(move || std::fs::write(&path, png))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| {
            log::warn!("zone not saved: {}", e.kind());
            "enregistrement impossible".to_string()
        })?;
    Ok(true)
}

/// Local date and time, for the file name (`None` if unknown).
fn now_local() -> Option<(i32, u32, u32, u32, u32, u32)> {
    #[cfg(unix)]
    {
        // SAFETY: `localtime_r` writes into `tm`, which we own.
        unsafe {
            let t = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            if libc::localtime_r(&t, &mut tm).is_null() {
                return None;
            }
            Some((
                tm.tm_year + 1900,
                (tm.tm_mon + 1) as u32,
                tm.tm_mday as u32,
                tm.tm_hour as u32,
                tm.tm_min as u32,
                tm.tm_sec as u32,
            ))
        }
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct SystemTime {
            year: u16,
            month: u16,
            _day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            _milliseconds: u16,
        }
        extern "system" {
            fn GetLocalTime(time: *mut SystemTime);
        }
        let mut t = SystemTime::default();
        // SAFETY: `GetLocalTime` fills the `SYSTEMTIME` we own; it cannot fail.
        unsafe { GetLocalTime(&mut t) };
        Some((
            i32::from(t.year),
            u32::from(t.month),
            u32::from(t.day),
            u32::from(t.hour),
            u32::from(t.minute),
            u32::from(t.second),
        ))
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

/// « Capture 2026-10-24 à 14.05.09.png », like macOS's own screenshots.
pub fn file_name(at: Option<(i32, u32, u32, u32, u32, u32)>) -> String {
    match at {
        Some((y, mo, d, h, mi, s)) => {
            format!("Capture {y:04}-{mo:02}-{d:02} à {h:02}.{mi:02}.{s:02}.png")
        }
        None => "Capture.png".into(),
    }
}

/// « Demander à Ifa » in the editor: the zone (as drawn on) goes to the brain's vision model,
/// with the core's own tags. Returns the brain's `{answer}` or `{error, message}`.
#[tauri::command]
pub async fn zone_ask(
    app: AppHandle,
    window: tauri::Window,
    supervisor: tauri::State<'_, Supervisor>,
    question: String,
    png: String,
) -> Result<Value, String> {
    check_window(window.label(), &[EDITOR_LABEL])?;
    let question: String = question.trim().chars().take(QUESTION_MAX_CHARS).collect();
    if question.is_empty() {
        return Err("question vide".into());
    }
    let zone = app.state::<Zone>();
    let AskTags {
        app: app_info,
        source,
        local_only,
        size: (w, h),
    } = zone.ask_tags().ok_or("aucune capture en cours")?;
    let png = zone.checked_png(&png)?;
    let jpeg = tauri::async_runtime::spawn_blocking(move || ifa_screen::model_image(&png, (w, h)))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    log::info!("zone question: image {} bytes", jpeg.jpeg.len());
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg.jpeg);
    supervisor
        .call(
            "screen.ask_image",
            json!({
                "question": question,
                "image": { "mime": "image/jpeg", "base64": b64 },
                "app": { "bundleId": app_info.bundle_id, "name": app_info.name },
                "source": source,
                "localOnly": local_only,
            }),
        )
        .await
        .map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
mod native {
    use objc2_app_kit::{NSScreenSaverWindowLevel, NSWindow, NSWindowCollectionBehavior};
    use tauri::WebviewWindow;

    /// Above the menu bar and the Dock, on every Space and over a full-screen app.
    pub fn above_everything(window: &WebviewWindow) {
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            let Ok(ptr) = target.ns_window() else {
                return;
            };
            // SAFETY: Tauri's live NSWindow, used on the main thread.
            let ns: &NSWindow = unsafe { &*ptr.cast::<NSWindow>() };
            ns.setLevel(NSScreenSaverWindowLevel);
            ns.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
        });
    }
}

#[cfg(not(target_os = "macos"))]
mod native {
    use tauri::WebviewWindow;

    pub fn above_everything(_window: &WebviewWindow) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use ifa_screen::fakes::{
        model_capture, FakeCapture, FakeDisplays, FakePermissions, FakeWindows, RecordingPoster,
    };
    use ifa_screen::{
        DisplayInfo, DisplayLayout, Permission, Point, RawFrame, SavedClipboard, WebUrl, WindowInfo,
    };
    use std::sync::atomic::{AtomicU64, Ordering};

    const OWN_PID: i32 = 900;
    const MAIN: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 1440.0,
        h: 900.0,
    };
    const SIDE: Rect = Rect {
        x: 1440.0,
        y: 0.0,
        w: 1920.0,
        h: 1080.0,
    };

    fn editor_app() -> AppInfo {
        AppInfo {
            pid: 100,
            bundle_id: Some("org.exemple.editeur".into()),
            name: "Éditeur".into(),
        }
    }

    struct Setup {
        backends: ScreenBackends,
        capture: Arc<FakeCapture>,
        windows: Arc<FakeWindows>,
    }

    fn setup(permission: PermissionState, cursor: Point) -> Setup {
        let frame = RawFrame::new(1920, 1080, vec![255; 1920 * 1080 * 4], SIDE, 1.0).unwrap();
        let capture = Arc::new(FakeCapture::new(frame));
        let permissions = FakePermissions::granted();
        permissions.set(Permission::ScreenRecording, permission);
        let windows = Arc::new(FakeWindows::new(
            vec![WindowInfo {
                id: 1,
                owner: editor_app(),
                bounds: SIDE,
                layer: 0,
                title: Some("Notes".into()),
                on_screen: true,
            }],
            Some(editor_app()),
            WebUrl::NoWebArea,
        ));
        let displays = FakeDisplays::new(DisplayLayout {
            displays: vec![
                DisplayInfo::from_native(1, MAIN, 2880, 1800, true),
                DisplayInfo::from_native(2, SIDE, 1920, 1080, false),
            ],
        });
        let mut backends = ifa_screen::fakes::FakeScreen::new().backends();
        backends.permissions = Arc::new(permissions);
        backends.displays = Arc::new(displays);
        backends.windows = windows.clone();
        backends.capture = Arc::new(model_capture(capture.clone()));
        backends.poster = Arc::new(RecordingPoster::new(cursor));
        Setup {
            backends,
            capture,
            windows,
        }
    }

    fn rules() -> PrivacyRules {
        PrivacyRules::new(OWN_PID)
    }

    #[test]
    fn selection_geometry_maps_the_view_onto_the_display() {
        let view = (960.0, 540.0);
        // Half-size view of a 1920 × 1080 display placed right of the main one.
        let r = ViewRect {
            x: 100.0,
            y: 50.0,
            w: 200.0,
            h: 100.0,
        };
        assert_eq!(
            to_global(&r, view, SIDE),
            Some(Rect::new(1640.0, 100.0, 400.0, 200.0))
        );
        // Dragged up and to the left: the same rectangle.
        let back = ViewRect {
            x: 300.0,
            y: 150.0,
            w: -200.0,
            h: -100.0,
        };
        assert_eq!(to_global(&back, view, SIDE), to_global(&r, view, SIDE));
        // Past the edge: clamped.
        let over = ViewRect {
            x: 900.0,
            y: 500.0,
            w: 200.0,
            h: 200.0,
        };
        assert_eq!(
            to_global(&over, view, SIDE),
            Some(Rect::new(3240.0, 1000.0, 120.0, 80.0))
        );
        // A click, a sliver, garbage, an empty view: no zone.
        for (r, v) in [
            (
                ViewRect {
                    x: 5.0,
                    y: 5.0,
                    w: 0.0,
                    h: 0.0,
                },
                view,
            ),
            (
                ViewRect {
                    x: 5.0,
                    y: 5.0,
                    w: 3.0,
                    h: 300.0,
                },
                view,
            ),
            (
                ViewRect {
                    x: f64::NAN,
                    y: 5.0,
                    w: 30.0,
                    h: 30.0,
                },
                view,
            ),
            (r, (0.0, 540.0)),
        ] {
            assert_eq!(to_global(&r, v, SIDE), None);
        }
    }

    #[test]
    fn no_capture_without_screen_permission() {
        for state in [PermissionState::Denied, PermissionState::Unsupported] {
            if cfg!(windows) && state == PermissionState::Unsupported {
                continue;
            }
            let s = setup(
                state,
                Point {
                    x: 2000.0,
                    y: 500.0,
                },
            );
            let zone = Zone::default();
            assert_eq!(zone.begin(&s.backends, &rules()), Begin::NeedsPermission);
            assert!(s.capture.requests().is_empty(), "nothing captured");
            assert!(zone.editor_state().is_none() && zone.cancel().is_none());
            // Not stuck: the next press tries again.
            assert_eq!(zone.begin(&s.backends, &rules()), Begin::NeedsPermission);
        }
    }

    #[test]
    fn captures_the_display_under_the_pointer() {
        let s = setup(
            PermissionState::Granted,
            Point {
                x: 2000.0,
                y: 500.0,
            },
        );
        let zone = Zone::default();
        assert_eq!(
            zone.begin(&s.backends, &rules()),
            Begin::Selecting { display: SIDE }
        );
        assert_eq!(
            s.capture.requests()[0].target,
            ifa_screen::CaptureTarget::Display(2)
        );
        // One selection at a time.
        assert_eq!(zone.begin(&s.backends, &rules()), Begin::Busy);
    }

    #[test]
    fn esc_closes_overlay_without_capture() {
        let s = setup(PermissionState::Granted, Point { x: 10.0, y: 10.0 });
        let zone = Zone::default();
        assert!(matches!(
            zone.begin(&s.backends, &rules()),
            Begin::Selecting { .. }
        ));
        let (windows, pid) = zone.cancel().expect("a selection to cancel");
        assert_eq!(pid, 100);
        windows.activate(pid).unwrap();
        assert_eq!(s.windows.activated(), vec![100]);
        // Nothing kept: no editor state, a late commit does nothing.
        assert!(zone.editor_state().is_none());
        let r = ViewRect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        assert!(zone.commit(&r, (1440.0, 900.0)).is_none());
        assert!(zone.finish().is_none());
    }

    #[test]
    fn commit_crops_the_zone_for_the_editor() {
        let s = setup(
            PermissionState::Granted,
            Point {
                x: 2000.0,
                y: 500.0,
            },
        );
        let zone = Zone::default();
        zone.begin(&s.backends, &rules());
        let r = ViewRect {
            x: 100.0,
            y: 50.0,
            w: 200.0,
            h: 100.0,
        };
        let (zone_rect, display) = zone.commit(&r, (960.0, 540.0)).unwrap();
        assert_eq!(
            (zone_rect, display),
            (Rect::new(1640.0, 100.0, 400.0, 200.0), SIDE)
        );
        let state = zone.editor_state().unwrap();
        assert_eq!(
            (state["width"].as_u64(), state["height"].as_u64()),
            (Some(400), Some(200))
        );
        assert_eq!(state["app"], "Éditeur");
        assert_eq!(state["localOnly"], false);
        assert!(state["image"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
        // The editor may only send back a picture of that size.
        let png = state["image"]
            .as_str()
            .unwrap()
            .split(',')
            .nth(1)
            .unwrap()
            .to_string();
        assert_eq!(zone.checked_png(&png).map(|p| !p.is_empty()), Ok(true));
        assert!(zone.checked_png("bm90IGEgcG5n").is_err());
        let edit = zone.finish().unwrap();
        assert_eq!(edit.app.pid, 100);
        assert!(zone.checked_png(&png).is_err(), "gone once finished");
    }

    #[test]
    fn a_click_in_the_overlay_drops_the_capture() {
        let s = setup(PermissionState::Granted, Point { x: 10.0, y: 10.0 });
        let zone = Zone::default();
        zone.begin(&s.backends, &rules());
        let click = ViewRect {
            x: 10.0,
            y: 10.0,
            w: 1.0,
            h: 1.0,
        };
        assert!(zone.commit(&click, (1440.0, 900.0)).is_none());
        assert!(zone.editor_state().is_none());
        // Free for the next press.
        assert!(matches!(
            zone.begin(&s.backends, &rules()),
            Begin::Selecting { .. }
        ));
    }

    #[test]
    fn refused_front_app_is_said_not_captured() {
        let s = setup(PermissionState::Granted, Point { x: 10.0, y: 10.0 });
        let vault = AppInfo {
            pid: 300,
            bundle_id: Some("com.1password.1password".into()),
            name: "1Password".into(),
        };
        s.windows.set_frontmost(Some(vault));
        let zone = Zone::default();
        assert_eq!(
            zone.begin(&s.backends, &rules()),
            Begin::Refused(PrivacyReason::DeniedApp)
        );
        assert!(s.capture.requests().is_empty());
    }

    #[derive(Default)]
    struct FakeClip {
        log: Mutex<Vec<String>>,
        count: AtomicU64,
        keys_fail: bool,
        owner_copies: bool,
        unreadable: bool,
    }

    impl ImageClipboard for FakeClip {
        fn put_png(&self, png: &[u8], transient: bool) -> ifa_screen::Result<u64> {
            self.log
                .lock()
                .unwrap()
                .push(format!("put {} transient={transient}", png.len()));
            Ok(self.count.fetch_add(1, Ordering::SeqCst) + 1)
        }
        fn save(&self) -> Option<SavedClipboard> {
            self.log.lock().unwrap().push("save".into());
            (!self.unreadable).then(SavedClipboard::default)
        }
        fn restore(&self, _saved: SavedClipboard, ours: u64) {
            if self.owner_copies {
                self.count.fetch_add(1, Ordering::SeqCst);
            }
            let still = self.count.load(Ordering::SeqCst) == ours;
            self.log.lock().unwrap().push(format!("restore={still}"));
        }
        fn paste_chord(&self) -> ifa_screen::Result<()> {
            self.log.lock().unwrap().push("cmd+v".into());
            if self.keys_fail {
                Err(ScreenError::PermissionMissing(Permission::Accessibility))
            } else {
                Ok(())
            }
        }
    }

    fn paste(clip: &FakeClip) -> (Pasted, Vec<String>) {
        let out = paste_image(
            clip,
            || clip.log.lock().unwrap().push("activate".to_string()),
            |d| {
                clip.log
                    .lock()
                    .unwrap()
                    .push(format!("sleep {}", d.as_millis()))
            },
            &[1, 2, 3],
        );
        (out, clip.log.lock().unwrap().clone())
    }

    #[test]
    fn paste_goes_back_to_the_app_then_restores_the_clipboard() {
        let clip = FakeClip::default();
        let (out, steps) = paste(&clip);
        assert_eq!(out, Pasted::Pasted);
        assert_eq!(
            steps,
            [
                "activate",
                "sleep 250",
                "save",
                "put 3 transient=true",
                "cmd+v",
                "sleep 1500",
                "restore=true"
            ]
        );
    }

    #[test]
    fn owner_copy_during_paste_wins() {
        let clip = FakeClip {
            owner_copies: true,
            ..FakeClip::default()
        };
        let (out, steps) = paste(&clip);
        assert_eq!(out, Pasted::Pasted);
        assert!(steps.contains(&"restore=false".to_string()), "{steps:?}");
    }

    #[test]
    fn without_accessibility_the_image_stays_copied() {
        let clip = FakeClip {
            keys_fail: true,
            ..FakeClip::default()
        };
        let (out, steps) = paste(&clip);
        assert_eq!(out, Pasted::CopiedOnly);
        assert!(
            steps.contains(&"put 3 transient=false".to_string()),
            "{steps:?}"
        );
        assert!(!steps.iter().any(|s| s.starts_with("restore")), "{steps:?}");
    }

    #[test]
    fn unreadable_clipboard_is_not_restored() {
        let clip = FakeClip {
            unreadable: true,
            ..FakeClip::default()
        };
        let (out, steps) = paste(&clip);
        assert_eq!(out, Pasted::Pasted);
        assert!(!steps.iter().any(|s| s.starts_with("restore")), "{steps:?}");
    }

    #[test]
    fn editor_fits_the_zone_on_its_display() {
        let small = editor_rect(Rect::new(1500.0, 10.0, 200.0, 100.0), SIDE);
        assert_eq!((small.w, small.h), (560.0, 380.0));
        assert!(small.x >= SIDE.x && small.x + small.w <= SIDE.x + SIDE.w);
        let big = editor_rect(Rect::new(0.0, 0.0, 1440.0, 900.0), MAIN);
        assert_eq!((big.w, big.h), (1100.0, 810.0));
        assert_eq!(big.center(), MAIN.center());
    }

    #[test]
    fn saved_file_name_reads_like_a_screenshot() {
        assert_eq!(
            file_name(Some((2026, 10, 24, 14, 5, 9))),
            "Capture 2026-10-24 à 14.05.09.png"
        );
        assert_eq!(file_name(None), "Capture.png");
        // macOS and Windows both know the local time: the name carries it.
        let (y, mo, d, ..) = now_local().expect("local time");
        assert!(y >= 2026 && (1..=12).contains(&mo) && (1..=31).contains(&d));
    }

    #[test]
    fn missing_sensitive_list_fails_closed() {
        // Brain away, timed out, an error, or a malformed answer: no list, no capture.
        assert_eq!(required_apps(None), None);
        assert_eq!(required_apps(Some(json!({}))), None);
        assert_eq!(required_apps(Some(json!({ "apps": "x" }))), None);
        let apps = json!([{ "source": "gmail", "bundles": [], "hosts": ["mail.google.com"], "names": [], "access": "local" }]);
        assert_eq!(
            required_apps(Some(json!({ "apps": apps.clone() }))),
            Some(apps)
        );
        assert_eq!(required_apps(Some(json!({ "apps": [] }))), Some(json!([])));
    }

    #[test]
    fn chip_texts_come_from_fr_json() {
        let c = chips();
        for t in [
            &c.permission,
            &c.refused,
            &c.failed,
            &c.copied,
            &c.pasted_fallback,
            &c.pasted_fallback_win,
            &c.saved,
            &c.unavailable,
        ] {
            assert!(!t.is_empty() && t.chars().count() <= 80, "{t}");
        }
    }
}
