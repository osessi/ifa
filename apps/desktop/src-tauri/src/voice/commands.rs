//! Branchement de la voix dans Tauri : commandes, événements, fenêtres, raccourci global.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, Runtime, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use super::{
    enroll_window_title, greeting_text, parse_shortcut, reply_text, settings_window_title,
    voice_event_windows, Backend, Hooks, VoiceHub, VoiceInfoDto, VoiceStatus, DEFAULT_PTT_SHORTCUT,
    ENROLL_WINDOW, GREETING_KEY, PTT_SHORTCUT_KEY, SETTINGS_WINDOW, TTS_VOICE_KEY,
};
use crate::brain::{BrainStatus, InboundHandler, Supervisor};

/// Raccourci pousser-pour-parler actuellement enregistré.
#[derive(Default)]
pub struct PttShortcut(Mutex<Option<Shortcut>>);

/// Crée la voix ; ses événements partent vers l'interface, les commandes vers le cerveau.
pub fn create_hub(app: &AppHandle, backend: Arc<dyn Backend>) -> VoiceHub {
    let (voice, enroll, utterance, greet) = (app.clone(), app.clone(), app.clone(), app.clone());
    VoiceHub::new(
        backend,
        Hooks {
            // Chaque événement ne part que vers les fenêtres qui en ont l'usage (elles
            // l'écoutent sur leur propre cible, `getCurrentWebviewWindow().listen`).
            emit_voice: Box::new(move |e| {
                for window in voice_event_windows(&e) {
                    let _ = voice.emit_to(*window, "voice-event", &e);
                }
            }),
            emit_enroll: Box::new(move |e| {
                let _ = enroll.emit_to(ENROLL_WINDOW, "voice-enroll", &e);
            }),
            utterance: Box::new(move |u| {
                let app = utterance.clone();
                tauri::async_runtime::spawn(async move {
                    let supervisor = app.state::<Supervisor>();
                    // Jamais le texte dans le journal.
                    if let Err(e) = supervisor.notify("voice.utterance", json!(u)).await {
                        log::warn!("commande vocale non transmise au cerveau : {e}");
                    }
                });
            }),
            ready_to_greet: Box::new(move || {
                tauri::async_runtime::spawn(greet_when_allowed(greet.clone()));
            }),
        },
    )
}

/// Attend le cerveau (au plus 30 s) pour lire `voice.greeting` (vrai par défaut), puis salue.
async fn greet_when_allowed(app: AppHandle) {
    let supervisor = app.state::<Supervisor>();
    for _ in 0..60 {
        if supervisor.status() == BrainStatus::Ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let setting = supervisor
        .call("settings.get", json!({ "key": GREETING_KEY }))
        .await
        .ok()
        .and_then(|r| r.get("value").and_then(Value::as_bool));
    if setting.unwrap_or(true) {
        if let Some(Err(e)) = app.try_state::<VoiceHub>().map(|h| h.say(greeting_text())) {
            log::warn!("salut non prononcé : {e}");
        }
    }
}

/// Notifications du cerveau pour la voix.
pub struct VoiceInbound(pub AppHandle);

impl InboundHandler for VoiceInbound {
    fn notify(&self, method: &str, params: Value) {
        match method {
            "voice.reply" => match reply_text(&params) {
                Some(text) => {
                    if let Some(hub) = self.0.try_state::<VoiceHub>() {
                        if let Err(e) = hub.say(text) {
                            log::warn!("réponse vocale non prononcée : {e}");
                        }
                    }
                }
                None => log::warn!("voice.reply invalide ignoré"),
            },
            other => log::debug!("notification du cerveau ignorée : {other}"),
        }
    }
}

/// Raccourci global : appui et relâchement pilotent le pousser-pour-parler.
pub fn shortcut_plugin<R: Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, _shortcut, event| {
            if let Some(hub) = app.try_state::<VoiceHub>() {
                hub.push_to_talk(event.state() == ShortcutState::Pressed);
            }
        })
        .build()
}

/// Enregistre `shortcut` à la place du précédent. `default` : seulement si aucun raccourci
/// n'est encore enregistré (le raccourci des réglages, s'il est arrivé avant, l'emporte).
fn register_shortcut(app: &AppHandle, shortcut: Shortcut, default: bool) -> Result<(), String> {
    let state = app.state::<PttShortcut>();
    let mut current = state.0.lock().unwrap_or_else(|e| e.into_inner());
    if *current == Some(shortcut) || (default && current.is_some()) {
        return Ok(());
    }
    let manager = app.global_shortcut();
    manager.register(shortcut).map_err(|e| e.to_string())?;
    if let Some(old) = current.replace(shortcut) {
        let _ = manager.unregister(old);
    }
    Ok(())
}

/// Enregistre le raccourci hors du fil principal : sur macOS, l'enregistrement est confié au
/// fil principal et attendu.
async fn register_off_main(app: &AppHandle, text: &str, default: bool) -> Result<(), String> {
    let shortcut = parse_shortcut(text)?;
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || register_shortcut(&app, shortcut, default))
        .await
        .map_err(|e| e.to_string())?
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
    if let Some(text) = setting_str(&supervisor, PTT_SHORTCUT_KEY).await {
        if let Err(e) = register_off_main(&app, &text, false).await {
            log::warn!("raccourci enregistré invalide : {e}");
        }
    }
}

#[tauri::command]
pub fn voice_status(hub: State<'_, VoiceHub>) -> VoiceStatus {
    hub.status()
}

#[tauri::command]
pub async fn voice_enroll_start(hub: State<'_, VoiceHub>) -> Result<(), String> {
    hub.enroll_start().await
}

#[tauri::command]
pub async fn voice_enroll_finish(hub: State<'_, VoiceHub>) -> Result<(), String> {
    hub.enroll_finish().await
}

#[tauri::command]
pub fn voice_enroll_cancel(hub: State<'_, VoiceHub>) {
    hub.enroll_cancel();
}

#[tauri::command]
pub fn voice_say(hub: State<'_, VoiceHub>, text: String) -> Result<(), String> {
    hub.say(&text)
}

#[tauri::command]
pub async fn voice_list_voices(hub: State<'_, VoiceHub>) -> Result<Vec<VoiceInfoDto>, String> {
    Ok(hub.voices())
}

#[tauri::command]
pub async fn voice_set_voice(
    hub: State<'_, VoiceHub>,
    supervisor: State<'_, Supervisor>,
    id: String,
) -> Result<(), String> {
    hub.set_voice(&id)?;
    supervisor
        .call("settings.set", json!({ "key": TTS_VOICE_KEY, "value": id }))
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Nouvel essai du micro (bouton des réglages) : seule relance possible après un refus.
#[tauri::command]
pub fn voice_retry_mic(hub: State<'_, VoiceHub>) -> Result<(), String> {
    hub.retry_mic()
}

#[tauri::command]
pub async fn voice_set_ptt_shortcut(
    app: AppHandle,
    supervisor: State<'_, Supervisor>,
    shortcut: String,
) -> Result<(), String> {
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

/// Ouvre (ou ramène devant) une fenêtre de la voix.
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
pub async fn voice_open_settings(app: AppHandle) -> Result<(), String> {
    open_window(
        &app,
        SETTINGS_WINDOW,
        settings_window_title(),
        (440.0, 600.0),
    )
}

#[tauri::command]
pub async fn voice_open_enroll(app: AppHandle) -> Result<(), String> {
    open_window(&app, ENROLL_WINDOW, enroll_window_title(), (520.0, 560.0))
}

/// Ouvre le volet « Micro » des réglages du système (macOS).
#[tauri::command]
pub fn voice_open_mic_settings() -> Result<(), String> {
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
