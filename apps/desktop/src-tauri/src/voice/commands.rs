//! Branchement de la voix dans Tauri : commandes, événements, fenêtres, raccourci global.

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutEvent, ShortcutState};

use super::{
    enroll_window_title, parse_shortcut, voice_event_windows, Backend, Hooks, VoiceEventDto,
    VoiceHub, VoiceInfoDto, VoiceStatus, DEFAULT_PTT_SHORTCUT, EARCONS_KEY, ENROLL_WINDOW,
    ORB_WINDOW, PTT_SHORTCUT_KEY, SETTINGS_WINDOW, SETUP_WINDOW, TTS_VOICE_KEY,
};
use crate::agent::{cancel_running_turn, check_window};
use crate::brain::Supervisor;
use crate::core_api::CoreApi;
use crate::setup::{check_enroll_window, SetupCompleted};

/// Raccourci pousser-pour-parler actuellement enregistré. The value lock is only ever held for a
/// read or a write; registrations are serialised by their own lock, because they wait on the main
/// thread, which itself reads the value (menu bar refresh).
#[derive(Default)]
pub struct PttShortcut(Mutex<Option<Shortcut>>, Mutex<()>);

impl PttShortcut {
    /// The push-to-talk shortcut registered right now, if any (shown in the menu bar).
    pub fn current(&self) -> Option<Shortcut> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Crée la voix ; ses événements partent vers l'interface, les commandes vers le cerveau.
pub fn create_hub(app: &AppHandle, backend: Arc<dyn Backend>) -> VoiceHub {
    let (voice, enroll, utterance, stop, frames) = (
        app.clone(),
        app.clone(),
        app.clone(),
        app.clone(),
        app.clone(),
    );
    VoiceHub::new(
        backend,
        Hooks {
            // Chaque événement ne part que vers les fenêtres qui en ont l'usage (elles
            // l'écoutent sur leur propre cible, `getCurrentWebviewWindow().listen`).
            emit_voice: Box::new(move |e| {
                if let VoiceEventDto::DictationLevel { level } = e {
                    let orb = VoiceEventDto::Level { level };
                    let _ = voice.emit_to(ORB_WINDOW, "voice-event", &orb);
                    crate::band::band_show(&voice, json!({ "type": "level", "level": level }));
                    return;
                }
                // Ifa's own voice lands on a meeting's system channel: its spans are noted.
                if let VoiceEventDto::State { state, .. } = &e {
                    if let Some(m) = voice.try_state::<crate::meeting::MeetingService>() {
                        m.ifa_speaking(*state == super::StateName::Speaking);
                    }
                }
                for window in voice_event_windows(&e) {
                    let _ = voice.emit_to(*window, "voice-event", &e);
                }
                if matches!(e, VoiceEventDto::Utterance { .. }) {
                    let ok = VoiceEventDto::CommandAccepted;
                    for window in voice_event_windows(&ok) {
                        let _ = voice.emit_to(*window, "voice-event", &ok);
                    }
                }
            }),
            // The setup window enrolls too (before setup is completed).
            emit_enroll: Box::new(move |e| {
                for window in [ENROLL_WINDOW, SETUP_WINDOW] {
                    let _ = enroll.emit_to(window, "voice-enroll", &e);
                }
            }),
            utterance: Box::new(move |u| {
                let app = utterance.clone();
                let core = app.state::<Arc<CoreApi>>().inner().clone();
                // « Ifa, oui » / « Ifa, non » on the open card: the core answers it, as a click.
                // An unverified short answer carries no verified utterance: it never answers a card.
                let now = std::time::Instant::now();
                // « Ifa, décroche » / « Ifa, refuse » while a call rings: the core presses it.
                if crate::calls::route_utterance(&app, &u, now) {
                    return true;
                }
                let routed = crate::voice_confirm::route_utterance(&u, &core, now);
                if let Some(routed) = routed {
                    log::info!(
                        "voice: utterance routed to the open card ({})",
                        match routed {
                            crate::voice_confirm::Routed::Answered(_) => "answered",
                            crate::voice_confirm::Routed::Dropped => "dropped: not taken by voice",
                        }
                    );
                    if let crate::voice_confirm::Routed::Answered(params) = routed {
                        tauri::async_runtime::spawn(async move {
                            let supervisor = app.state::<Supervisor>();
                            if let Err(e) = supervisor.call("agent.confirm", params).await {
                                log::warn!("spoken answer not sent to the brain: {e}");
                            }
                        });
                    }
                    return true;
                }
                // « Ifa, enregistre la réunion »: the owner's verified voice starts or stops one.
                if !u.unverified && crate::meeting::route_utterance(&app, &u.text) {
                    return true;
                }
                // A verified command (wake word, push-to-talk, follow-up) is the owner's request;
                // an unverified short answer never counts as one (listen-after nor screen).
                if !u.unverified {
                    core.note_owner_input();
                    core.screen().owner_request();
                }
                let (chars, unverified) = (u.text.chars().count(), u.unverified);
                tauri::async_runtime::spawn(async move {
                    let supervisor = app.state::<Supervisor>();
                    // Jamais le texte dans le journal.
                    match supervisor.notify("voice.utterance", json!(u)).await {
                        Ok(()) => log::info!(
                            "voice: utterance sent to the brain ({chars} chars{})",
                            if unverified {
                                ", unverified answer"
                            } else {
                                ""
                            }
                        ),
                        Err(e) => log::warn!("commande vocale non transmise au cerveau : {e}"),
                    }
                });
                false
            }),
            // The engine has already cut the speech; the running turn is cancelled.
            stop_requested: Box::new(move || {
                let app = stop.clone();
                tauri::async_runtime::spawn(async move {
                    let core = app.state::<Arc<CoreApi>>();
                    let supervisor = app.state::<Supervisor>();
                    if let Err(e) = cancel_running_turn(&core, &supervisor).await {
                        log::warn!("tour de l'agent non annulé : {e}");
                    }
                });
            }),
            frame_hook: Box::new(move |ring| crate::taps::on_mic_opened(&frames, ring)),
        },
    )
}

/// Appui et relâchement du raccourci pousser-pour-parler. Chaque raccourci global a son propre
/// traitement (le greffon est enregistré une seule fois, sans traitement commun) : la saisie
/// au raccourci de l'agent n'ouvre jamais le micro.
fn on_ptt(app: &AppHandle, _shortcut: &Shortcut, event: ShortcutEvent) {
    if let Some(hub) = app.try_state::<VoiceHub>() {
        hub.push_to_talk(event.state == ShortcutState::Pressed);
    }
}

/// Enregistre `shortcut` à la place du précédent. `default` : seulement si aucun raccourci
/// n'est encore enregistré (le raccourci des réglages, s'il est arrivé avant, l'emporte).
fn register_shortcut(app: &AppHandle, shortcut: Shortcut, default: bool) -> Result<(), String> {
    let state = app.state::<PttShortcut>();
    let _registering = state.1.lock().unwrap_or_else(|e| e.into_inner());
    let current = state.current();
    if current == Some(shortcut) || (default && current.is_some()) {
        return Ok(());
    }
    // `on_shortcut` and `unregister` wait on the main thread: never hold the value lock across them.
    let manager = app.global_shortcut();
    manager
        .on_shortcut(shortcut, on_ptt)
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

/// Enregistre le raccourci hors du fil principal : sur macOS, l'enregistrement est confié au
/// fil principal et attendu.
async fn register_off_main(app: &AppHandle, text: &str, default: bool) -> Result<(), String> {
    let shortcut = parse_shortcut(text)?;
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || register_shortcut(&handle, shortcut, default))
        .await
        .map_err(|e| e.to_string())??;
    // The menu bar shows the shortcut beside « Parler à Ifa ».
    crate::tray::refresh(app);
    Ok(())
}

/// Raccourci par défaut, au démarrage (avant que le cerveau ne réponde).
pub fn register_default_shortcut(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = register_off_main(&app, DEFAULT_PTT_SHORTCUT, true).await {
            log::warn!("raccourci pousser-pour-parler non enregistré : {e}");
        }
    });
}

async fn setting_str(supervisor: &Supervisor, key: &str) -> Option<String> {
    supervisor
        .call("settings.get", json!({ "key": key }))
        .await
        .ok()
        .and_then(|r| r.get("value").and_then(Value::as_str).map(str::to_string))
}

/// Une fois le cerveau prêt : voix et raccourci enregistrés dans les réglages.
pub async fn apply_voice_settings(app: AppHandle) {
    let supervisor = app.state::<Supervisor>();
    if let Some(voice) = setting_str(&supervisor, TTS_VOICE_KEY).await {
        if let Err(e) = app.state::<VoiceHub>().set_voice(&voice) {
            log::warn!("voix enregistrée indisponible : {e}");
        }
    }
    let earcons = supervisor
        .call("settings.get", json!({ "key": EARCONS_KEY }))
        .await
        .ok()
        .and_then(|r| r.get("value").and_then(Value::as_bool));
    app.state::<VoiceHub>().set_earcons(earcons.unwrap_or(true));
    if let Some(text) = setting_str(&supervisor, PTT_SHORTCUT_KEY).await {
        if let Err(e) = register_off_main(&app, &text, false).await {
            log::warn!("raccourci enregistré invalide : {e}");
        }
    }
}

#[tauri::command]
pub fn voice_status(
    window: tauri::Window,
    hub: State<'_, VoiceHub>,
) -> Result<VoiceStatus, String> {
    check_window(window.label(), &[SETTINGS_WINDOW, SETUP_WINDOW])?;
    Ok(hub.status())
}

#[tauri::command]
pub async fn voice_enroll_start(
    window: tauri::Window,
    hub: State<'_, VoiceHub>,
    setup: State<'_, SetupCompleted>,
) -> Result<(), String> {
    check_enroll_window(window.label(), setup.get(), hub.may_hold_voiceprint())?;
    hub.enroll_start().await
}

#[tauri::command]
pub async fn voice_enroll_finish(
    window: tauri::Window,
    hub: State<'_, VoiceHub>,
    setup: State<'_, SetupCompleted>,
) -> Result<(), String> {
    check_enroll_window(window.label(), setup.get(), hub.may_hold_voiceprint())?;
    hub.enroll_finish().await
}

/// « J'ai fini » of the free reading: `missingSec` is the speech still needed (0: done).
#[tauri::command]
pub fn voice_enroll_done_reading(
    window: tauri::Window,
    hub: State<'_, VoiceHub>,
    setup: State<'_, SetupCompleted>,
) -> Result<Value, String> {
    check_enroll_window(window.label(), setup.get(), hub.may_hold_voiceprint())?;
    Ok(match hub.enroll_done_reading() {
        Ok(()) => json!({ "ok": true, "missingSec": 0 }),
        Err(ms) => json!({ "ok": false, "missingSec": ms.div_ceil(1000) }),
    })
}

#[tauri::command]
pub fn voice_enroll_cancel(
    window: tauri::Window,
    hub: State<'_, VoiceHub>,
    setup: State<'_, SetupCompleted>,
) -> Result<(), String> {
    check_enroll_window(window.label(), setup.get(), hub.may_hold_voiceprint())?;
    hub.enroll_cancel();
    Ok(())
}

#[tauri::command]
pub fn voice_say(
    window: tauri::Window,
    hub: State<'_, VoiceHub>,
    text: String,
) -> Result<(), String> {
    check_window(window.label(), &[SETTINGS_WINDOW, SETUP_WINDOW])?;
    hub.say(&text)
}

#[tauri::command]
pub async fn voice_list_voices(
    window: tauri::Window,
    hub: State<'_, VoiceHub>,
) -> Result<Vec<VoiceInfoDto>, String> {
    check_window(window.label(), &[SETTINGS_WINDOW, SETUP_WINDOW])?;
    Ok(hub.voices())
}

#[tauri::command]
pub async fn voice_set_voice(
    window: tauri::Window,
    hub: State<'_, VoiceHub>,
    supervisor: State<'_, Supervisor>,
    id: String,
) -> Result<(), String> {
    check_window(window.label(), &[SETTINGS_WINDOW, SETUP_WINDOW])?;
    hub.set_voice(&id)?;
    supervisor
        .call("settings.set", json!({ "key": TTS_VOICE_KEY, "value": id }))
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// The two earcons on or off (Voice settings): saved, then applied, so the voice and the setting
/// never disagree after a failed save.
#[tauri::command]
pub async fn voice_set_earcons(
    window: tauri::Window,
    hub: State<'_, VoiceHub>,
    supervisor: State<'_, Supervisor>,
    on: bool,
) -> Result<(), String> {
    check_window(window.label(), &[SETTINGS_WINDOW])?;
    supervisor
        .call("settings.set", json!({ "key": EARCONS_KEY, "value": on }))
        .await
        .map_err(|e| e.to_string())?;
    hub.set_earcons(on);
    Ok(())
}

/// Nouvel essai du micro (bouton des réglages) : seule relance possible après un refus.
#[tauri::command]
pub fn voice_retry_mic(window: tauri::Window, hub: State<'_, VoiceHub>) -> Result<(), String> {
    check_window(window.label(), &[SETTINGS_WINDOW])?;
    hub.retry_mic()
}

#[tauri::command]
pub async fn voice_set_ptt_shortcut(
    app: AppHandle,
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    shortcut: String,
) -> Result<(), String> {
    check_window(window.label(), &[SETTINGS_WINDOW])?;
    register_off_main(&app, &shortcut, false).await?;
    supervisor
        .call(
            "settings.set",
            json!({ "key": PTT_SHORTCUT_KEY, "value": shortcut.trim() }),
        )
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Ouvre (ou ramène devant) la fenêtre d'enrôlement.
fn open_window(app: &AppHandle, label: &str, title: &str, size: (f64, f64)) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(label) {
        let _ = window.unminimize();
        return window.set_focus().map_err(|e| e.to_string());
    }
    let url = WebviewUrl::App(format!("index.html?view={label}").into());
    WebviewWindowBuilder::new(app, label, url)
        .title(title)
        .inner_size(size.0, size.1)
        .resizable(true)
        .build()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn voice_open_enroll(app: AppHandle, window: tauri::Window) -> Result<(), String> {
    check_window(window.label(), &[SETTINGS_WINDOW])?;
    open_window(&app, ENROLL_WINDOW, enroll_window_title(), (520.0, 560.0))
}

/// Ouvre le volet « Micro » des réglages du système (macOS).
#[tauri::command]
pub fn voice_open_mic_settings(window: tauri::Window) -> Result<(), String> {
    check_window(
        window.label(),
        &[SETTINGS_WINDOW, ENROLL_WINDOW, SETUP_WINDOW],
    )?;
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("non disponible sur cette plateforme".into())
    }
}
