//! Accessibility display preferences: the `a11y_prefs` command, the `a11y-prefs` event to every
//! window, and the native window effects (vibrancy) removed while « Réduire la transparence »
//! is on, restored from `tauri.conf.json` when it turns off.

use std::sync::Mutex;

use ifa_platform::{A11yPrefs, A11yPrefsSource, WatchGuard};
use tauri::utils::config::WindowEffectsConfig;
use tauri::{AppHandle, Emitter, Manager, State};

pub const EVENT: &str = "a11y-prefs";

/// Windows that may carry a native effect (those not created yet are skipped).
pub const EFFECT_WINDOWS: [&str; 5] = ["ask", "bubble", "alerts", "panel", "settings"];

pub struct A11y {
    source: Box<dyn A11yPrefsSource>,
    _watch: Mutex<WatchGuard>,
}

/// Effects each window should carry now: `None` while transparency is reduced, else the
/// configured ones; windows without configured effects are left alone.
pub fn sync_effects<C>(
    reduce_transparency: bool,
    configured: impl Fn(&str) -> Option<C>,
    mut set: impl FnMut(&str, Option<C>),
) {
    for label in EFFECT_WINDOWS {
        if let Some(effects) = configured(label) {
            set(label, (!reduce_transparency).then_some(effects));
        }
    }
}

fn configured_effects(app: &AppHandle, label: &str) -> Option<WindowEffectsConfig> {
    app.config()
        .app
        .windows
        .iter()
        .find(|w| w.label == label)
        .and_then(|w| w.window_effects.clone())
}

fn apply(app: &AppHandle, prefs: A11yPrefs) {
    sync_effects(
        prefs.reduce_transparency,
        |label| configured_effects(app, label),
        |label, effects| {
            if let Some(w) = app.get_webview_window(label) {
                if let Err(e) = w.set_effects(effects) {
                    log::warn!("window effects not updated for {label}: {e}");
                }
            }
        },
    );
}

/// Reads the preferences, applies them and follows their changes for the app's lifetime.
pub fn install(app: &AppHandle, source: Box<dyn A11yPrefsSource>) {
    let handle = app.clone();
    let watch = source.watch(Box::new(move |prefs| {
        apply(&handle, prefs);
        let _ = handle.emit(EVENT, prefs);
    }));
    let initial = source.read();
    app.manage(A11y {
        source,
        _watch: Mutex::new(watch),
    });
    if initial.reduce_transparency {
        apply(app, initial);
    }
}

/// True while windows must be created without their native effect.
pub fn reduce_transparency(app: &AppHandle) -> bool {
    app.try_state::<A11y>()
        .is_some_and(|a| a.source.read().reduce_transparency)
}

#[tauri::command]
pub fn a11y_prefs(a11y: State<'_, A11y>) -> A11yPrefs {
    a11y.source.read()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduce_transparency_removes_effects() {
        let configured = |label: &str| {
            (label == "bubble" || label == "settings").then(|| format!("{label}-effects"))
        };
        let mut calls = Vec::new();
        sync_effects(true, configured, |l, e| calls.push((l.to_string(), e)));
        sync_effects(false, configured, |l, e| calls.push((l.to_string(), e)));
        assert_eq!(
            calls,
            vec![
                ("bubble".to_string(), None),
                ("settings".to_string(), None),
                ("bubble".to_string(), Some("bubble-effects".to_string())),
                ("settings".to_string(), Some("settings-effects".to_string())),
            ]
        );
    }
}
