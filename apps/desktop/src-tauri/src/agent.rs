//! Agent côté bureau : commandes `agent_*` et `models_*` relayées au cerveau, fenêtres de saisie,
//! de bulle et de réglages, raccourci global de saisie.
//!
//! Chaque commande qui agit (confirmer, annuler une action, télécharger un modèle, changer le
//! raccourci) n'est acceptée que depuis la fenêtre qui en porte l'interface.

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::brain::Supervisor;
use crate::core_api::CoreApi;
use crate::window::{anchor_next_to_orb, place_next_to_orb, ORB_LABEL};

pub const ASK_LABEL: &str = "ask";
pub const BUBBLE_LABEL: &str = "bubble";
pub const SETTINGS_LABEL: &str = "settings";

/// Taille de la fenêtre de saisie (pixels logiques).
pub const ASK_SIZE: (u32, u32) = (360, 52);
/// Largeur de la bulle ; sa hauteur suit le contenu, entre ces bornes.
pub const BUBBLE_WIDTH: u32 = 320;
pub const BUBBLE_MIN_HEIGHT: u32 = 44;
pub const BUBBLE_MAX_HEIGHT: u32 = 240;

/// Raccourci de saisie par défaut, et réglage qui le remplace.
pub const DEFAULT_TEXT_SHORTCUT: &str = "CommandOrControl+Shift+Space";
pub const TEXT_SHORTCUT_KEY: &str = "agent.text_shortcut";

/// Longueur maximale d'une demande (`agent.ask`, en caractères).
const ASK_MAX_CHARS: usize = 4000;

/// Refuse l'appel s'il ne vient pas d'une des fenêtres `allowed`.
pub fn check_window(label: &str, allowed: &[&str]) -> Result<(), String> {
    if allowed.contains(&label) {
        Ok(())
    } else {
        Err("fenêtre non autorisée".into())
    }
}

/// Demande rognée, non vide, d'au plus `ASK_MAX_CHARS` caractères.
pub fn ask_text(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("demande vide".into());
    }
    if text.chars().count() > ASK_MAX_CHARS {
        return Err("demande trop longue".into());
    }
    Ok(text.to_string())
}

/// Hauteur de la bulle bornée à `[BUBBLE_MIN_HEIGHT, BUBBLE_MAX_HEIGHT]`.
pub fn bubble_height(requested: f64) -> u32 {
    if !requested.is_finite() {
        return BUBBLE_MIN_HEIGHT;
    }
    (requested.ceil() as i64).clamp(i64::from(BUBBLE_MIN_HEIGHT), i64::from(BUBBLE_MAX_HEIGHT))
        as u32
}

async fn call(supervisor: &Supervisor, method: &str, params: Value) -> Result<Value, String> {
    supervisor
        .call(method, params)
        .await
        .map_err(|e| e.to_string())
}

fn ok_flag(result: &Value) -> bool {
    result.get("ok").and_then(Value::as_bool).unwrap_or(false)
}

#[tauri::command]
pub async fn agent_ask(
    window: tauri::Window,
    core: State<'_, Arc<CoreApi>>,
    supervisor: State<'_, Supervisor>,
    text: String,
) -> Result<String, String> {
    // The settings send the owner's own words for an event automation (« Surveiller un dossier »,
    // « Avant un rendez-vous »): the agent proposes it on the usual card.
    check_window(window.label(), &[ASK_LABEL, SETTINGS_LABEL])?;
    let text = ask_text(&text)?;
    // The owner's typed request: its turn may listen after its replies, and screen sessions
    // may start again after an interruption.
    core.note_owner_input();
    core.screen().owner_request();
    let result = call(
        &supervisor,
        "agent.ask",
        json!({ "text": text, "trigger": "text" }),
    )
    .await;
    let result = result.inspect_err(|_| core.drop_owner_input())?;
    let turn = result
        .get("turnId")
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| {
            core.drop_owner_input();
            "réponse du cerveau invalide".to_string()
        })?;
    core.bind_owner_turn(&turn);
    Ok(turn)
}

/// Clic sur la bulle : seul le cœur émet le jeton d'approbation, puis le transmet au cerveau.
#[tauri::command]
pub async fn agent_confirm(
    window: tauri::Window,
    core: State<'_, Arc<CoreApi>>,
    supervisor: State<'_, Supervisor>,
    request_id: String,
    approved: bool,
) -> Result<bool, String> {
    check_window(window.label(), &[BUBBLE_LABEL])?;
    let params = core.answer_confirm(&request_id, approved)?;
    Ok(ok_flag(&call(&supervisor, "agent.confirm", params).await?))
}

#[tauri::command]
pub async fn agent_cancel(
    window: tauri::Window,
    core: State<'_, Arc<CoreApi>>,
    supervisor: State<'_, Supervisor>,
    turn_id: String,
) -> Result<(), String> {
    check_window(window.label(), &[BUBBLE_LABEL, ASK_LABEL])?;
    cancel_turn(&core, &supervisor, &turn_id).await
}

/// Cancels `turn_id`: the screen session stops first, without waiting for the brain.
pub async fn cancel_turn(
    core: &CoreApi,
    supervisor: &Supervisor,
    turn_id: &str,
) -> Result<(), String> {
    core.screen().stop(Some(turn_id));
    call(supervisor, "agent.cancel", json!({ "turnId": turn_id }))
        .await
        .map(|_| ())
}

/// "Fa, stop": cancels the running turn, if any. Returns true when a cancellation was sent to
/// the brain. The screen session stops first, whatever the brain does.
pub async fn cancel_running_turn(core: &CoreApi, supervisor: &Supervisor) -> Result<bool, String> {
    let running = core.running_turn();
    core.screen().stop(running.as_deref());
    let Some(turn_id) = running else {
        return Ok(false);
    };
    call(supervisor, "agent.cancel", json!({ "turnId": turn_id })).await?;
    Ok(true)
}

#[tauri::command]
pub async fn agent_undo(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    call_id: String,
) -> Result<bool, String> {
    check_window(window.label(), &[BUBBLE_LABEL])?;
    Ok(ok_flag(
        &call(&supervisor, "agent.undo", json!({ "callId": call_id })).await?,
    ))
}

#[tauri::command]
pub async fn models_status(supervisor: State<'_, Supervisor>) -> Result<Value, String> {
    call(&supervisor, "models.status", json!({})).await
}

#[tauri::command]
pub async fn models_catalog(supervisor: State<'_, Supervisor>) -> Result<Value, String> {
    call(&supervisor, "models.catalog", json!({})).await
}

#[tauri::command]
pub async fn usage_summary(supervisor: State<'_, Supervisor>, days: u32) -> Result<Value, String> {
    call(
        &supervisor,
        "usage.summary",
        json!({ "days": days.clamp(1, 90) }),
    )
    .await
}

#[tauri::command]
pub async fn models_local_library(supervisor: State<'_, Supervisor>) -> Result<Value, String> {
    call(&supervisor, "models.local.library", json!({})).await
}

/// Téléchargement demandé par l'utilisateur dans les réglages (jamais ailleurs) ; le cerveau
/// valide la référence.
#[tauri::command]
pub async fn models_local_download(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    params: Value,
) -> Result<Value, String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    if !params.is_object() {
        return Err("référence invalide".into());
    }
    call(&supervisor, "models.local.download", params).await
}

#[tauri::command]
pub async fn models_local_cancel(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    id: String,
) -> Result<bool, String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    Ok(ok_flag(
        &call(&supervisor, "models.local.cancel", json!({ "id": id })).await?,
    ))
}

#[tauri::command]
pub async fn models_local_delete(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    id: String,
) -> Result<bool, String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    Ok(ok_flag(
        &call(&supervisor, "models.local.delete", json!({ "id": id })).await?,
    ))
}

// --- Fenêtres ----------------------------------------------------------------------------

/// Ouvre la saisie près de l'orbe, focalisée ; la referme si elle est déjà visible.
pub fn toggle_ask(app: &AppHandle) {
    let Some(ask) = app.get_webview_window(ASK_LABEL) else {
        return;
    };
    if ask.is_visible().unwrap_or(false) {
        let _ = ask.hide();
        return;
    }
    if let Err(e) = place_next_to_orb(&ask, ASK_SIZE) {
        log::warn!("placement de la saisie impossible : {e}");
    }
    let _ = ask.show();
    let _ = ask.set_focus();
}

#[tauri::command]
pub fn ask_hide(window: WebviewWindow) -> Result<(), String> {
    check_window(window.label(), &[ASK_LABEL])?;
    window.hide().map_err(|e| e.to_string())
}

/// Affiche la bulle près de l'orbe, à la hauteur de son contenu, sans prendre le focus.
/// Placée une seule fois, à l'apparition ; ensuite seule sa hauteur change, bord haut fixe :
/// une carte de confirmation ne vient jamais se recentrer sous le curseur.
#[tauri::command]
pub fn bubble_show(window: WebviewWindow, height: f64) -> Result<(), String> {
    check_window(window.label(), &[BUBBLE_LABEL])?;
    let size = (BUBBLE_WIDTH, bubble_height(height));
    if window.is_visible().unwrap_or(false) {
        return window
            .set_size(tauri::LogicalSize::new(
                f64::from(size.0),
                f64::from(size.1),
            ))
            .map_err(|e| e.to_string());
    }
    // Alerts shown before the bubble are placed again against it, after it, so they never cover it.
    let app = window.app_handle();
    crate::window::hold_alerts(app);
    anchor_next_to_orb(&window, size, BUBBLE_MAX_HEIGHT)?;
    let shown = window.show().map_err(|e| e.to_string());
    crate::window::release_alerts(app);
    shown
}

#[tauri::command]
pub fn bubble_hide(window: WebviewWindow) -> Result<(), String> {
    check_window(window.label(), &[BUBBLE_LABEL])?;
    let hidden = window.hide().map_err(|e| e.to_string());
    // Alerts held for want of room beside the bubble come back.
    crate::window::release_alerts(window.app_handle());
    hidden
}

/// A window described in `tauri.conf.json` with `create: false`, built on first use.
pub fn window_from_config(app: &AppHandle, label: &str) -> Result<WebviewWindow, String> {
    if let Some(w) = app.get_webview_window(label) {
        return Ok(w);
    }
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == label)
        .ok_or("window not described in the config")?
        .clone();
    WebviewWindowBuilder::from_config(app, &config)
        .and_then(|b| b.build())
        .map_err(|e| e.to_string())
}

/// Fenêtre des réglages, créée à la première ouverture (décrite dans `tauri.conf.json`).
pub fn open_settings(app: &AppHandle) -> Result<(), String> {
    open_configured(app, SETTINGS_LABEL)
}

/// Shows and focuses a window described in `tauri.conf.json`, created on first opening.
pub fn open_configured(app: &AppHandle, label: &str) -> Result<(), String> {
    let window = window_from_config(app, label)?;
    window.show().map_err(|e| e.to_string())?;
    window.set_focus().map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn settings_open(app: AppHandle, window: tauri::Window) -> Result<(), String> {
    check_window(window.label(), &[ORB_LABEL])?;
    open_settings(&app)
}

// --- Raccourci de saisie -----------------------------------------------------------------

/// Raccourci de saisie enregistré auprès du système (Carbon `RegisterEventHotKey` sur macOS :
/// aucune autorisation demandée).
#[derive(Default)]
pub struct TextShortcut(Mutex<Option<Shortcut>>);

impl TextShortcut {
    /// The text-input shortcut registered right now, if any.
    pub fn current(&self) -> Option<Shortcut> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Analyse un raccourci (`CommandOrControl+Shift+Space`) ; au moins un modificateur requis.
pub fn parse_shortcut(text: &str) -> Result<Shortcut, String> {
    let shortcut: Shortcut = text.parse().map_err(|_| "raccourci invalide".to_string())?;
    if shortcut.mods.is_empty() {
        return Err("raccourci sans modificateur".into());
    }
    Ok(shortcut)
}

/// Remplace le raccourci de saisie ; en cas d'échec, l'ancien reste actif.
pub fn register_text_shortcut(app: &AppHandle, text: &str) -> Result<(), String> {
    swap_text_shortcut(app, parse_shortcut(text)?).map(|_| ())
}

/// Enregistre `wanted` à la place du raccourci courant ; rend le précédent. En cas d'échec,
/// le précédent est réenregistré.
///
/// Invariant du verrou : `TextShortcut` est tenu pendant tout l'échange (désenregistrement de
/// l'ancien, enregistrement du nouveau, mise à jour de l'état), si bien que deux changements
/// simultanés ne peuvent pas s'entrelacer et que l'état décrit toujours ce que le système a
/// enregistré. Ce verrou n'est jamais tenu pendant une attente (`await`) ni un appel au cerveau.
fn swap_text_shortcut(app: &AppHandle, wanted: Shortcut) -> Result<Option<Shortcut>, String> {
    let state = app.state::<TextShortcut>();
    let mut current = state
        .0
        .lock()
        .map_err(|_| "état du raccourci indisponible")?;
    let previous = *current;
    if previous == Some(wanted) {
        return Ok(previous);
    }
    let gs = app.global_shortcut();
    let handler =
        |app: &AppHandle, _: &Shortcut, ev: tauri_plugin_global_shortcut::ShortcutEvent| {
            if ev.state == ShortcutState::Pressed {
                toggle_ask(app);
            }
        };
    if let Some(old) = previous {
        let _ = gs.unregister(old);
    }
    if let Err(e) = gs.on_shortcut(wanted, handler) {
        if let Some(old) = previous {
            if gs.on_shortcut(old, handler).is_err() {
                *current = None;
            }
        }
        return Err(format!("raccourci indisponible : {e}"));
    }
    *current = Some(wanted);
    Ok(previous)
}

/// Changements de raccourci un par un, enregistrement au cerveau compris : deux changements
/// simultanés ne peuvent pas s'entrelacer (le second attend que le premier soit enregistré ou
/// défait), si bien que le réglage décrit toujours le raccourci actif.
static SHORTCUT_CHANGE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tauri::command]
pub async fn agent_shortcut_set(
    app: AppHandle,
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    shortcut: String,
) -> Result<(), String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    let wanted = parse_shortcut(&shortcut)?;
    let _change = SHORTCUT_CHANGE.lock().await;
    let previous = swap_text_shortcut(&app, wanted)?;
    let saved = call(
        &supervisor,
        "settings.set",
        json!({ "key": TEXT_SHORTCUT_KEY, "value": shortcut }),
    )
    .await;
    if let Err(e) = saved {
        // Non enregistré : le raccourci d'avant revient, pour rester d'accord avec le réglage.
        if let Some(previous) = previous {
            if let Err(back) = swap_text_shortcut(&app, previous) {
                log::warn!("raccourci précédent non rétabli : {back}");
            }
        }
        return Err(e);
    }
    // Hotkeys on the old keys may now register, those on the new keys are refused.
    tauri::async_runtime::spawn(crate::hotkeys::sync(app));
    Ok(())
}

/// Une fois le cerveau prêt (première fois) : raccourci enregistré et, tant qu'aucun
/// préréglage n'est choisi, ouverture des réglages sur l'onglet « Modèles » (accueil).
pub async fn sync_on_ready(app: AppHandle) {
    let supervisor = app.state::<Supervisor>();
    let get = |key: &'static str| {
        let supervisor = &supervisor;
        async move {
            supervisor
                .call("settings.get", json!({ "key": key }))
                .await
                .map(|r| r.get("value").cloned().unwrap_or(Value::Null))
        }
    };
    {
        // Lecture et enregistrement d'un seul tenant face à un changement simultané.
        let _change = SHORTCUT_CHANGE.lock().await;
        match get(TEXT_SHORTCUT_KEY).await {
            Ok(Value::String(s)) if s != DEFAULT_TEXT_SHORTCUT => {
                if let Err(e) = register_text_shortcut(&app, &s) {
                    log::warn!("raccourci de saisie enregistré refusé : {e}");
                }
            }
            Ok(_) => {}
            Err(e) => log::warn!("lecture du raccourci de saisie impossible : {e}"),
        }
    }
    // After the text shortcut: a hotkey on the same keys is the one refused.
    crate::hotkeys::sync(app.clone()).await;
    match get("models.preset").await {
        Ok(Value::Null) => {
            if let Err(e) = open_settings(&app) {
                log::warn!("ouverture des réglages impossible : {e}");
            }
        }
        Ok(_) => {}
        Err(e) => log::warn!("lecture du préréglage impossible : {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_only_from_their_window() {
        assert!(check_window("bubble", &[BUBBLE_LABEL]).is_ok());
        for label in ["orb", "ask", "settings", "Bubble", ""] {
            assert!(check_window(label, &[BUBBLE_LABEL]).is_err(), "{label}");
        }
        assert!(check_window("ask", &[BUBBLE_LABEL, ASK_LABEL]).is_ok());
    }

    #[test]
    fn ask_text_is_trimmed_and_bounded() {
        assert_eq!(ask_text("  bonjour \n").unwrap(), "bonjour");
        assert!(ask_text("   ").is_err());
        assert!(ask_text(&"é".repeat(4000)).is_ok());
        assert!(ask_text(&"é".repeat(4001)).is_err());
    }

    #[test]
    fn bubble_height_is_clamped() {
        assert_eq!(bubble_height(10.0), BUBBLE_MIN_HEIGHT);
        assert_eq!(bubble_height(120.2), 121);
        assert_eq!(bubble_height(900.0), BUBBLE_MAX_HEIGHT);
        assert_eq!(bubble_height(f64::NAN), BUBBLE_MIN_HEIGHT);
        assert_eq!(bubble_height(f64::INFINITY), BUBBLE_MIN_HEIGHT);
    }

    #[test]
    fn shortcuts_need_a_modifier() {
        assert!(parse_shortcut(DEFAULT_TEXT_SHORTCUT).is_ok());
        assert!(parse_shortcut("Alt+K").is_ok());
        assert!(parse_shortcut("K").is_err());
        assert!(parse_shortcut("CommandOrControl+").is_err());
        assert!(parse_shortcut("n'importe quoi").is_err());
    }
}
