//! Configurable global shortcuts (`triggers.hotkeys`): each one fires `triggers.fire
//! {source: 'hotkey', ruleId}` on the brain's intent bus, which decides what runs (a hotkey is
//! not the owner's voice: Legba confirms as for any non-voice trigger).
//!
//! Registration goes through `tauri-plugin-global-shortcut` (Carbon `RegisterEventHotKey` on
//! macOS): no Accessibility or Input Monitoring permission, no prompt. Pure logic (validation,
//! diffing against what is registered, debounce) sits behind `Registrar` and is tested with a fake.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutEvent, ShortcutState};

use crate::agent::{check_window, parse_shortcut, TextShortcut, SETTINGS_LABEL};
use crate::brain::Supervisor;

/// Setting holding the bindings (written by the settings window through `settings_set`).
pub const HOTKEYS_KEY: &str = "triggers.hotkeys";
/// Same cap as the protocol's `TriggersConfig.hotkeys`.
pub const MAX_HOTKEYS: usize = 12;
/// A second press of the same shortcut within this window is ignored.
pub const DEBOUNCE: Duration = Duration::from_millis(300);

/// One binding as the core sees it (`triggers.config`): the action stays in the brain.
#[derive(Debug, Clone, Deserialize)]
pub struct HotkeyBinding {
    pub id: String,
    pub accelerator: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyError {
    /// Not a shortcut, or no modifier.
    Invalid,
    /// Same keys as an earlier binding.
    Duplicate,
    /// Same keys as the text-input shortcut (`agent.text_shortcut`).
    ConflictsTextShortcut,
    /// Registration refused by the OS or another app.
    Taken,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HotkeyStatus {
    pub id: String,
    pub ok: bool,
    pub error: Option<HotkeyError>,
}

/// What registers shortcuts with the system (the plugin; a fake in tests).
pub trait Registrar {
    fn register(&mut self, shortcut: Shortcut) -> Result<(), String>;
    fn unregister(&mut self, shortcut: Shortcut);
}

/// Shortcuts currently registered by this module, with the binding each one fires.
#[derive(Default)]
pub struct HotkeySet {
    registered: HashMap<Shortcut, String>,
    statuses: Vec<HotkeyStatus>,
}

impl HotkeySet {
    /// Brings the registered set to `bindings`: shortcuts no longer wanted are unregistered,
    /// new ones registered, unchanged ones left alone (re-applying the same set touches nothing).
    pub fn apply(
        &mut self,
        registrar: &mut dyn Registrar,
        bindings: &[HotkeyBinding],
        text_shortcut: Option<Shortcut>,
    ) -> Vec<HotkeyStatus> {
        let mut statuses = Vec::with_capacity(bindings.len());
        // Shortcut -> index of its binding (and status).
        let mut wanted: HashMap<Shortcut, usize> = HashMap::new();
        for (i, binding) in bindings.iter().take(MAX_HOTKEYS).enumerate() {
            let error = match parse_shortcut(&binding.accelerator) {
                Err(_) => Some(HotkeyError::Invalid),
                Ok(s) if Some(s) == text_shortcut => Some(HotkeyError::ConflictsTextShortcut),
                Ok(s) if wanted.contains_key(&s) => Some(HotkeyError::Duplicate),
                Ok(s) => {
                    wanted.insert(s, i);
                    None
                }
            };
            statuses.push(HotkeyStatus {
                id: binding.id.clone(),
                ok: error.is_none(),
                error,
            });
        }
        // First free what is no longer wanted (a text shortcut may need those keys).
        self.registered.retain(|s, _| {
            let keep = wanted.contains_key(s);
            if !keep {
                registrar.unregister(*s);
            }
            keep
        });
        for (shortcut, i) in wanted {
            if self.registered.contains_key(&shortcut) || registrar.register(shortcut).is_ok() {
                self.registered.insert(shortcut, bindings[i].id.clone());
            } else {
                statuses[i].ok = false;
                statuses[i].error = Some(HotkeyError::Taken);
            }
        }
        self.statuses = statuses.clone();
        statuses
    }

    /// Binding id fired by `shortcut`, if it is one of ours.
    pub fn route(&self, shortcut: &Shortcut) -> Option<&str> {
        self.registered.get(shortcut).map(String::as_str)
    }

    pub fn statuses(&self) -> &[HotkeyStatus] {
        &self.statuses
    }
}

/// Pressed events only, at most one per binding per `DEBOUNCE`.
#[derive(Default)]
pub struct Debounce(HashMap<String, Instant>);

impl Debounce {
    pub fn should_fire(&mut self, id: &str, state: ShortcutState, now: Instant) -> bool {
        if state != ShortcutState::Pressed {
            return false;
        }
        if self
            .0
            .get(id)
            .is_some_and(|last| now.duration_since(*last) < DEBOUNCE)
        {
            return false;
        }
        self.0.insert(id.to_string(), now);
        true
    }
}

/// Bindings from a `triggers.config` result; malformed entries are skipped.
pub fn bindings_from_config(config: &Value) -> Vec<HotkeyBinding> {
    config
        .get("hotkeys")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|b| serde_json::from_value(b.clone()).ok())
        .take(MAX_HOTKEYS)
        .collect()
}

// --- Tauri wiring ------------------------------------------------------------------------

/// Managed state. `set` is held during registration (which waits for the main thread on
/// macOS); the shortcut handler, which runs on the main thread, only takes `router`.
#[derive(Default)]
pub struct Hotkeys {
    set: Mutex<HotkeySet>,
    router: Mutex<(HashMap<Shortcut, String>, Debounce)>,
}

struct PluginRegistrar<'a>(&'a AppHandle);

impl Registrar for PluginRegistrar<'_> {
    fn register(&mut self, shortcut: Shortcut) -> Result<(), String> {
        self.0
            .global_shortcut()
            .on_shortcut(shortcut, on_hotkey)
            .map_err(|e| e.to_string())
    }
    fn unregister(&mut self, shortcut: Shortcut) {
        let _ = self.0.global_shortcut().unregister(shortcut);
    }
}

fn on_hotkey(app: &AppHandle, shortcut: &Shortcut, event: ShortcutEvent) {
    let Some(hotkeys) = app.try_state::<Hotkeys>() else {
        return;
    };
    let rule_id = {
        let mut router = hotkeys.router.lock().unwrap_or_else(|e| e.into_inner());
        let (routes, debounce) = &mut *router;
        match routes.get(shortcut) {
            Some(id) if debounce.should_fire(id, event.state, Instant::now()) => id.clone(),
            _ => return,
        }
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(supervisor) = app.try_state::<Supervisor>() else {
            return;
        };
        let fired = supervisor
            .call(
                "triggers.fire",
                json!({ "source": "hotkey", "ruleId": rule_id }),
            )
            .await;
        if let Err(e) = fired {
            log::warn!("hotkey not fired: {e}");
        }
    });
}

/// Applies `bindings` with the plugin. Blocking: call off the main thread.
pub fn apply(app: &AppHandle, bindings: &[HotkeyBinding]) -> Vec<HotkeyStatus> {
    let hotkeys = app.state::<Hotkeys>();
    let text_shortcut = app.state::<TextShortcut>().current();
    let mut set = hotkeys.set.lock().unwrap_or_else(|e| e.into_inner());
    let statuses = set.apply(&mut PluginRegistrar(app), bindings, text_shortcut);
    hotkeys.router.lock().unwrap_or_else(|e| e.into_inner()).0 = set.registered.clone();
    statuses
}

/// One re-sync at a time (brain ready, settings change, text shortcut change).
static SYNC: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Reads the bindings from the brain (`triggers.config`) and applies them. Called when the
/// brain is ready and after a change of `triggers.hotkeys` or `agent.text_shortcut`.
pub async fn sync(app: AppHandle) {
    let _one = SYNC.lock().await;
    let config = match app
        .state::<Supervisor>()
        .call("triggers.config", json!({}))
        .await
    {
        Ok(config) => config,
        Err(e) => {
            log::warn!("hotkeys not loaded: {e}");
            return;
        }
    };
    let bindings = bindings_from_config(&config);
    let app2 = app.clone();
    if let Err(e) = tauri::async_runtime::spawn_blocking(move || apply(&app2, &bindings)).await {
        log::warn!("hotkeys not applied: {e}");
    }
}

// --- Zone capture shortcut ---------------------------------------------------------------

/// Setting of the zone capture shortcut (written by `zone_shortcut_set`).
pub const ZONE_SHORTCUT_KEY: &str = "zone.shortcut";
/// ⌃⌥X on macOS, Ctrl+Alt+X on Windows (the dictation key and its chords leave it alone).
pub const DEFAULT_ZONE_SHORTCUT: &str = "Control+Alt+X";

/// The zone capture shortcut registered right now, and the registration lock.
#[derive(Default)]
pub struct ZoneShortcut(Mutex<Option<Shortcut>>, Mutex<()>);

fn on_zone(app: &AppHandle, _shortcut: &Shortcut, event: ShortcutEvent) {
    if event.state == ShortcutState::Pressed {
        tauri::async_runtime::spawn(crate::zone::start(app.clone()));
    }
}

/// Registers `shortcut` for the zone capture in place of the previous one (`default`: only
/// if none is registered yet). Blocking (waits on the main thread on macOS).
fn register_zone(app: &AppHandle, shortcut: Shortcut, default: bool) -> Result<(), String> {
    let state = app.state::<ZoneShortcut>();
    let _registering = state.1.lock().unwrap_or_else(|e| e.into_inner());
    let current = *state.0.lock().unwrap_or_else(|e| e.into_inner());
    if current == Some(shortcut) || (default && current.is_some()) {
        return Ok(());
    }
    // `on_shortcut` and `unregister` wait on the main thread: never hold the value lock across them.
    let manager = app.global_shortcut();
    manager
        .on_shortcut(shortcut, on_zone)
        .map_err(|e| e.to_string())?;
    let old = state
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(shortcut);
    if let Some(old) = old {
        let _ = manager.unregister(old);
    }
    Ok(())
}

async fn register_zone_off_main(app: &AppHandle, text: &str, default: bool) -> Result<(), String> {
    let shortcut = parse_shortcut(text)?;
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || register_zone(&handle, shortcut, default))
        .await
        .map_err(|e| e.to_string())?
}

/// The default zone shortcut, at launch (before the brain answers).
pub fn register_default_zone_shortcut(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = register_zone_off_main(&app, DEFAULT_ZONE_SHORTCUT, true).await {
            log::warn!("zone capture shortcut not registered: {e}");
        }
    });
}

/// Once the brain is ready: the owner's zone shortcut, if one is saved.
pub async fn apply_zone_shortcut(app: AppHandle) {
    let saved = app
        .state::<Supervisor>()
        .call("settings.get", json!({ "key": ZONE_SHORTCUT_KEY }))
        .await
        .ok()
        .and_then(|r| r.get("value").and_then(Value::as_str).map(str::to_string));
    if let Some(text) = saved {
        if let Err(e) = register_zone_off_main(&app, &text, false).await {
            log::warn!("saved zone capture shortcut invalid: {e}");
        }
    }
}

/// « Capturer une zone » in the settings: registered with the system first, then saved.
#[tauri::command]
pub async fn zone_shortcut_set(
    app: AppHandle,
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    shortcut: String,
) -> Result<(), String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    register_zone_off_main(&app, &shortcut, false).await?;
    supervisor
        .call(
            "settings.set",
            json!({ "key": ZONE_SHORTCUT_KEY, "value": shortcut.trim() }),
        )
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn hotkeys_status(
    window: tauri::Window,
    hotkeys: State<'_, Hotkeys>,
) -> Result<Vec<HotkeyStatus>, String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    Ok(hotkeys
        .set
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .statuses()
        .to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeRegistrar {
        registered: Vec<Shortcut>,
        refused: Vec<Shortcut>,
        registers: usize,
        unregisters: usize,
    }

    impl Registrar for FakeRegistrar {
        fn register(&mut self, shortcut: Shortcut) -> Result<(), String> {
            self.registers += 1;
            if self.refused.contains(&shortcut) {
                return Err("taken".into());
            }
            self.registered.push(shortcut);
            Ok(())
        }
        fn unregister(&mut self, shortcut: Shortcut) {
            self.unregisters += 1;
            self.registered.retain(|s| *s != shortcut);
        }
    }

    fn b(id: &str, accelerator: &str) -> HotkeyBinding {
        HotkeyBinding {
            id: id.into(),
            accelerator: accelerator.into(),
        }
    }

    fn sc(text: &str) -> Shortcut {
        parse_shortcut(text).unwrap()
    }

    fn ok(id: &str) -> HotkeyStatus {
        HotkeyStatus {
            id: id.into(),
            ok: true,
            error: None,
        }
    }

    fn err(id: &str, error: HotkeyError) -> HotkeyStatus {
        HotkeyStatus {
            id: id.into(),
            ok: false,
            error: Some(error),
        }
    }

    #[test]
    fn duplicate_accelerators_rejected() {
        let mut set = HotkeySet::default();
        let mut reg = FakeRegistrar::default();
        // Same keys spelled differently are still the same shortcut.
        let statuses = set.apply(
            &mut reg,
            &[b("a", "Alt+Shift+P"), b("b", "Shift+Alt+P")],
            None,
        );
        assert_eq!(statuses, vec![ok("a"), err("b", HotkeyError::Duplicate)]);
        assert_eq!(reg.registered, vec![sc("Alt+Shift+P")]);
        assert_eq!(set.route(&sc("Alt+Shift+P")), Some("a"));
    }

    #[test]
    fn conflict_with_text_shortcut_rejected() {
        let mut set = HotkeySet::default();
        let mut reg = FakeRegistrar::default();
        let text = sc(crate::agent::DEFAULT_TEXT_SHORTCUT);
        let statuses = set.apply(
            &mut reg,
            &[b("a", "CommandOrControl+Shift+Space"), b("b", "Alt+K")],
            Some(text),
        );
        assert_eq!(
            statuses,
            vec![err("a", HotkeyError::ConflictsTextShortcut), ok("b")]
        );
        assert_eq!(reg.registered, vec![sc("Alt+K")]);
    }

    #[test]
    fn accelerator_without_modifier_invalid() {
        let mut set = HotkeySet::default();
        let mut reg = FakeRegistrar::default();
        let statuses = set.apply(
            &mut reg,
            &[b("a", "K"), b("b", "not a shortcut"), b("c", "Alt+K")],
            None,
        );
        assert_eq!(
            statuses,
            vec![
                err("a", HotkeyError::Invalid),
                err("b", HotkeyError::Invalid),
                ok("c")
            ]
        );
        assert_eq!(reg.registers, 1);
    }

    #[test]
    fn refused_registration_is_taken() {
        let mut set = HotkeySet::default();
        let mut reg = FakeRegistrar {
            refused: vec![sc("Alt+K")],
            ..FakeRegistrar::default()
        };
        let statuses = set.apply(&mut reg, &[b("a", "Alt+K")], None);
        assert_eq!(statuses, vec![err("a", HotkeyError::Taken)]);
        assert_eq!(set.route(&sc("Alt+K")), None);
        assert_eq!(set.statuses(), statuses.as_slice());
    }

    #[test]
    fn apply_is_idempotent() {
        let mut set = HotkeySet::default();
        let mut reg = FakeRegistrar::default();
        let bindings = [b("a", "Alt+K"), b("b", "Alt+L")];
        let first = set.apply(&mut reg, &bindings, None);
        assert_eq!((reg.registers, reg.unregisters), (2, 0));
        let second = set.apply(&mut reg, &bindings, None);
        assert_eq!(first, second);
        assert_eq!((reg.registers, reg.unregisters), (2, 0));

        // Dropping one and adding one touches only those two; a renamed binding keeps its keys.
        set.apply(&mut reg, &[b("renamed", "Alt+K"), b("c", "Alt+M")], None);
        assert_eq!((reg.registers, reg.unregisters), (3, 1));
        assert_eq!(reg.registered, vec![sc("Alt+K"), sc("Alt+M")]);
        assert_eq!(set.route(&sc("Alt+K")), Some("renamed"));
        assert_eq!(set.route(&sc("Alt+L")), None);

        // An empty set unregisters everything.
        set.apply(&mut reg, &[], None);
        assert!(reg.registered.is_empty());
        assert_eq!(set.route(&sc("Alt+K")), None);
    }

    #[test]
    fn text_shortcut_change_frees_a_conflicting_hotkey() {
        let mut set = HotkeySet::default();
        let mut reg = FakeRegistrar::default();
        let bindings = [b("a", "Alt+K")];
        set.apply(&mut reg, &bindings, Some(sc("Alt+K")));
        assert!(reg.registered.is_empty());
        let statuses = set.apply(&mut reg, &bindings, Some(sc("Alt+T")));
        assert_eq!(statuses, vec![ok("a")]);
        // And a later text shortcut on the same keys takes the hotkey's place.
        let statuses = set.apply(&mut reg, &bindings, Some(sc("Alt+K")));
        assert_eq!(statuses, vec![err("a", HotkeyError::ConflictsTextShortcut)]);
        assert!(reg.registered.is_empty());
    }

    #[test]
    fn pressed_only_and_debounced() {
        let mut d = Debounce::default();
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let fired: Vec<bool> = [
            ("a", ShortcutState::Pressed, ms(0)),
            ("a", ShortcutState::Released, ms(50)),
            ("a", ShortcutState::Pressed, ms(100)),
            ("b", ShortcutState::Pressed, ms(120)),
            ("a", ShortcutState::Pressed, ms(299)),
            ("a", ShortcutState::Pressed, ms(300)),
            ("a", ShortcutState::Released, ms(900)),
        ]
        .into_iter()
        .map(|(id, state, at)| d.should_fire(id, state, at))
        .collect();
        assert_eq!(fired, vec![true, false, false, true, false, true, false]);
    }

    #[test]
    fn default_zone_shortcut_is_a_valid_chord() {
        let s = sc(DEFAULT_ZONE_SHORTCUT);
        assert_ne!(s, sc(crate::agent::DEFAULT_TEXT_SHORTCUT));
        assert_ne!(s, sc(crate::voice::DEFAULT_PTT_SHORTCUT));
    }

    #[test]
    fn config_bindings_skip_malformed_and_cap() {
        let mut hotkeys: Vec<Value> = (0..20)
            .map(|i| json!({ "id": format!("h{i}"), "accelerator": "Alt+K", "action": { "kind": "instruction" } }))
            .collect();
        hotkeys.insert(0, json!({ "id": 3 }));
        let bindings = bindings_from_config(&json!({ "hotkeys": hotkeys }));
        assert_eq!(bindings.len(), MAX_HOTKEYS);
        assert_eq!(bindings[0].id, "h0");
        assert!(bindings_from_config(&json!({})).is_empty());
    }
}
