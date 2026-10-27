//! Cœur de bureau d'Ifa : lance et supervise le cerveau, relaie les réglages vers l'interface.

pub mod a11y;
pub mod activity;
pub mod agent;
pub mod approvals;
pub mod band;
pub mod banners;
pub mod calls;
pub mod brain;
pub mod core_api;
pub mod credentials;
pub mod cursor;
pub mod custom_providers;
pub mod daily;
pub mod denied_apps;
pub mod denied_sites;
pub mod dictation;
pub mod drops;
pub mod endpoints;
pub mod folders;
pub mod grants;
pub mod graph_cmd;
pub mod hotkeys;
pub mod icons;
pub mod meeting;
pub mod memory_cmd;
pub mod modules_registry;
pub mod oauth;
pub mod owner_sources;
pub mod protected;
pub mod screen_api;
pub mod setup;
pub mod system_events;
pub mod taps;
pub mod tray;
pub mod updates;
pub mod vitals;
pub mod voice;
pub mod voice_confirm;
pub mod window;
pub mod zone;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use brain::{BrainInit, BrainStatus, CommandSpec, InitError, InitFn, Supervisor, SupervisorConfig};
use ifa_vault::{get_or_create_db_key, key_to_hex, KeyringVault, Vault};
use serde_json::{json, Value};
use tauri::{Emitter, Manager, RunEvent, State, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use voice::commands as voice_cmd;
use voice::system::SystemBackend;
use voice::VoiceHub;
use zeroize::Zeroizing;

/// Nom du fichier de base dans le dossier de données de l'application.
/// En dev, un fichier distinct : les essais ne touchent jamais aux données réelles.
const DB_FILE: &str = if cfg!(debug_assertions) {
    "ifa-dev.db"
} else {
    "ifa.db"
};

/// Service du trousseau : distinct en dev pour ne jamais toucher à la clé réelle.
const KEYCHAIN_SERVICE: &str = if cfg!(debug_assertions) {
    "ifa-dev"
} else {
    "ifa"
};

/// Message montré quand la clé de la base ne peut pas être obtenue (sans détail ni secret).
const MSG_KEY_UNAVAILABLE: &str = "clé de la base indisponible";

/// En dev, Node local + tsx sur les sources ; en version distribuée, le sidecar Node sur le bundle.
fn brain_command(app: &tauri::AppHandle) -> Result<CommandSpec, Box<dyn std::error::Error>> {
    if cfg!(debug_assertions) {
        let brain_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brain");
        return Ok(CommandSpec {
            program: "node".into(),
            args: vec!["--import".into(), "tsx".into(), "src/main.ts".into()],
            cwd: Some(brain_dir),
        });
    }
    // `externalBin` place le sidecar à côté de l'exécutable, sans le suffixe de plateforme.
    let exe = std::env::current_exe()?;
    let exe_dir = exe.parent().ok_or("dossier de l'exécutable introuvable")?;
    let node = exe_dir.join(if cfg!(windows) { "node.exe" } else { "node" });
    let brain_dir = app.path().resource_dir()?.join("brain");
    Ok(CommandSpec {
        program: node,
        args: vec![brain_dir.join("brain.mjs").into()],
        cwd: Some(brain_dir),
    })
}

/// Dossier des modèles locaux, dans le dossier de données de l'application.
const MODELS_DIR: &str = "models";

/// Paramètres de `brain.init` : la clé vient du coffre système, elle n'est créée qu'au premier
/// lancement. Le matériel est sondé à chaque (re)démarrage (l'alimentation change).
fn db_init(
    db_path: PathBuf,
    models_dir: PathBuf,
    hardware: Arc<dyn ifa_platform::HardwareProbe>,
) -> InitFn {
    Arc::new(move || {
        let fail = |what: &dyn std::fmt::Display| {
            log::error!("clé de la base indisponible : {what}");
            InitError(MSG_KEY_UNAVAILABLE.into())
        };
        let db_exists = db_path.try_exists().map_err(|e| fail(&e))?;
        let key = Zeroizing::new(
            get_or_create_db_key(&KeyringVault::with_service(KEYCHAIN_SERVICE), db_exists)
                .map_err(|e| fail(&e))?,
        );
        Ok(BrainInit {
            db_path: db_path.clone(),
            db_key_hex: Zeroizing::new(key_to_hex(&key)),
            models_dir: Some(models_dir.clone()),
            hardware: Some(hardware.probe()),
        })
    })
}

/// A builtin trigger action: listening as after « Ifa », the « Fa, stop » path, the text input,
/// the daily panel.
fn run_brain_action(app: &tauri::AppHandle, action: core_api::BrainAction) {
    use core_api::BrainAction;
    match action {
        BrainAction::Listen => {
            if let Some(hub) = app.try_state::<VoiceHub>() {
                hub.listen_now();
            }
        }
        BrainAction::Stop => {
            if let Some(hub) = app.try_state::<VoiceHub>() {
                hub.stop_speaking();
            }
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let core = app.state::<Arc<core_api::CoreApi>>();
                let supervisor = app.state::<Supervisor>();
                if let Err(e) = agent::cancel_running_turn(&core, &supervisor).await {
                    log::warn!("agent turn not cancelled: {e}");
                }
            });
        }
        BrainAction::AskOpen => agent::toggle_ask(app),
        BrainAction::PanelOpen => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = daily::show_panel(&app) {
                    log::warn!("panel not shown: {e}");
                }
            });
        }
        BrainAction::MeetingPropose => {
            if let Some(m) = app.try_state::<meeting::MeetingService>() {
                m.propose_calendar();
            }
        }
    }
}

/// The crown's « Parler »: listens as after « Ifa » alone (an owner click on the orb).
#[tauri::command]
fn orb_listen(app: tauri::AppHandle, window: tauri::Window) -> Result<(), String> {
    agent::check_window(window.label(), &[window::ORB_LABEL])?;
    run_brain_action(&app, core_api::BrainAction::Listen);
    Ok(())
}

/// « Redémarrer Ifa »: macOS applies a Screen Recording grant only to a new process. The exit
/// path still stops the voice and the brain; the setup resumes at its saved step.
#[tauri::command]
async fn app_relaunch(
    app: tauri::AppHandle,
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    reopen: Option<String>,
) -> Result<(), String> {
    check_settings_or_setup_window(window.label())?;
    // From the settings, they open again at the same setting after the restart (once).
    if window.label() == agent::SETTINGS_LABEL {
        if let Some(anchor) = agent::settings_goto(None, reopen.as_deref()).anchor {
            if let Err(e) = supervisor
                .call(
                    "settings.set",
                    json!({ "key": REOPEN_KEY, "value": anchor }),
                )
                .await
            {
                log::warn!("settings place not kept for the restart: {e}");
            }
        }
    }
    app.request_restart();
    Ok(())
}

/// One-shot settings anchor kept across « Redémarrer Ifa » (written by the core only).
const REOPEN_KEY: &str = "ui.reopen";

/// At the first ready state after a restart from the settings: they open where the owner was.
async fn reopen_settings(app: tauri::AppHandle) {
    let supervisor = app.state::<Supervisor>();
    let Ok(r) = supervisor
        .call("settings.get", json!({ "key": REOPEN_KEY }))
        .await
    else {
        return;
    };
    let Some(anchor) = r.get("value").and_then(Value::as_str).map(str::to_string) else {
        return;
    };
    let _ = supervisor
        .call(
            "settings.set",
            json!({ "key": REOPEN_KEY, "value": Value::Null }),
        )
        .await;
    let goto = agent::settings_goto(None, Some(&anchor));
    if goto.anchor.is_some() {
        if let Err(e) = agent::open_settings_at(&app, &goto) {
            log::warn!("settings not reopened after the restart: {e}");
        }
    }
}

#[tauri::command]
fn brain_status(supervisor: State<'_, Supervisor>) -> BrainStatus {
    supervisor.status()
}

#[tauri::command]
async fn settings_get(supervisor: State<'_, Supervisor>, key: String) -> Result<Value, String> {
    let result = supervisor
        .call("settings.get", json!({ "key": key }))
        .await
        .map_err(|e| e.to_string())?;
    Ok(result.get("value").cloned().unwrap_or(Value::Null))
}

#[tauri::command]
async fn settings_set(
    app: tauri::AppHandle,
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    core: State<'_, Arc<core_api::CoreApi>>,
    key: String,
    value: Value,
) -> Result<(), String> {
    check_settings_write(window.label(), &key)?;
    check_settings_value(&key, &value)?;
    supervisor
        .call("settings.set", json!({ "key": key, "value": &value }))
        .await
        .map_err(|e| e.to_string())?;
    if key == VOICE_CONFIRM_KEY {
        core.set_voice_confirm(voice_confirm_stored(&value));
    }
    if key == calls::ANNOUNCE_KEY {
        calls::set_on(&core, calls::stored_on(&value));
    }
    if key.starts_with("triggers.") {
        tauri::async_runtime::spawn(taps::sync_app(app.clone()));
    }
    if key == hotkeys::HOTKEYS_KEY {
        tauri::async_runtime::spawn(hotkeys::sync(app));
    } else if key == dictation::CONFIG_KEY {
        tauri::async_runtime::spawn(dictation::sync(app));
    } else if key == system_events::QUIET_APPS_KEY {
        core.set_quiet_apps(&value);
    } else if key == folders::DENIED_PATHS_KEY {
        core.folders().set_denied_paths(&value);
    }
    // The owner's per-app choice: the core keeps its own copy for the apps it protects.
    if key == OWNER_SOURCES_KEY {
        core.screen().set_owner_sources(&value).await?;
    }
    emit_appearance(&window, &key, &value);
    Ok(())
}

/// Appearance settings every window applies live (`appearance` event): theme, accent, orb look.
const APPEARANCE_KEYS: [&str; 4] = ["ui.theme", "ui.accent", "orb.eyes", "orb.rest"];

/// Payload of the `appearance` event for a saved setting; `None` when the key is not an
/// appearance key.
pub(crate) fn appearance_event(key: &str, value: &Value) -> Option<Value> {
    APPEARANCE_KEYS
        .contains(&key)
        .then(|| json!({ "key": key, "value": value }))
}

/// After a saved write (settings or setup window): every window, orb included, follows at once;
/// a missed event only waits for a restart.
pub(crate) fn emit_appearance(window: &tauri::Window, key: &str, value: &Value) {
    if let Some(payload) = appearance_event(key, value) {
        let _ = window.emit("appearance", payload);
    }
}

/// The owner's per-app privacy choice (step 6), saved from the settings window only.
const OWNER_SOURCES_KEY: &str = "privacy.sources";

/// Spoken « oui » on send cards (step 5 Task 9); the core holds a copy, off until read.
const VOICE_CONFIRM_KEY: &str = "tasks.voice_confirm";

/// Stored `tasks.voice_confirm`: on when never set (the default), otherwise only `true`.
fn voice_confirm_stored(value: &Value) -> bool {
    matches!(value, Value::Null | Value::Bool(true))
}

/// Once the brain is ready: the core loads the stored voice-approval setting (until then, and
/// if the read fails, every card is click-only).
async fn sync_voice_confirm(app: tauri::AppHandle) {
    let supervisor = app.state::<Supervisor>();
    match supervisor
        .call("settings.get", json!({ "key": VOICE_CONFIRM_KEY }))
        .await
    {
        Ok(r) => app
            .state::<Arc<core_api::CoreApi>>()
            .set_voice_confirm(voice_confirm_stored(r.get("value").unwrap_or(&Value::Null))),
        Err(e) => log::warn!("voice approval setting not read: {e}"),
    }
}

/// Réglage des applications interdites : tenu par le cœur, modifiable seulement par
/// `denied_apps_set`.
const DENIED_APPS_KEY: &str = "legba.denied_apps";

/// State the brain keeps in the settings table for itself (storage-pressure state, vector index
/// model, storage history): never written by a window. A deny-list, as the settings window
/// writes many keys.
const BRAIN_INTERNAL_KEYS: [&str; 8] = [
    "memory.pressure_state",
    "memory.pressure_last",
    "memory.vacuum_failed_at",
    "memory.vec_model",
    "memory.storage_history",
    // Do-not-disturb goes through `dnd_set` (the brain persists it); the recap re-run day is the brain's own.
    "notify.dnd_until",
    "recap.rerun_day",
    // Written by the core before « Redémarrer Ifa » from the settings, read once after.
    REOPEN_KEY,
];

fn check_settings_key(key: &str) -> Result<(), String> {
    if key == DENIED_APPS_KEY {
        return Err("réglage réservé : utiliser denied_apps_set".into());
    }
    // Le raccourci n'est enregistré qu'une fois accepté par le système.
    if key == agent::TEXT_SHORTCUT_KEY {
        return Err("réglage réservé : utiliser agent_shortcut_set".into());
    }
    if key == voice::PTT_SHORTCUT_KEY {
        return Err("réglage réservé : utiliser voice_set_ptt_shortcut".into());
    }
    if key == hotkeys::ZONE_SHORTCUT_KEY {
        return Err("reserved setting: use zone_shortcut_set".into());
    }
    // The voice applies it at once.
    if key == voice::EARCONS_KEY {
        return Err("reserved setting: use voice_set_earcons".into());
    }
    // The tracker starts and stops with this setting.
    if key == activity::ENABLED_KEY {
        return Err("reserved setting: use activity_set_enabled".into());
    }
    // Turning the memory lock off asks the owner first.
    if key == memory_cmd::VIEW_UNLOCK_KEY {
        return Err("reserved setting: use memory_lock_set".into());
    }
    if key == setup::COMPLETED_KEY || key == setup::REVISION_KEY {
        return Err("reserved setting: use setup_complete".into());
    }
    if BRAIN_INTERNAL_KEYS.contains(&key) {
        return Err("reserved setting".into());
    }
    // Written only by the left-knock calibration.
    if key == taps::SIDE_SIGN_KEY {
        return Err("reserved setting: use taps_calibrate_side".into());
    }
    Ok(())
}

/// Enregistre la liste des applications interdites : le cœur la résout en identifiants de
/// bundle et l'écrit dans son propre fichier (seule source qu'il croit), puis en donne une
/// copie au cerveau pour Legba.
#[tauri::command]
async fn denied_apps_set(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    supervisor: State<'_, Supervisor>,
    entries: Vec<String>,
) -> Result<Vec<String>, String> {
    check_denied_apps_window(window.label())?;
    let ids = core.save_denied_apps(entries).await?;
    supervisor
        .call(
            "settings.set",
            json!({ "key": DENIED_APPS_KEY, "value": ids }),
        )
        .await
        .map_err(|e| e.to_string())?;
    Ok(ids)
}

/// Liste des applications interdites telle que le cœur l'applique (absente : indisponible).
#[tauri::command]
fn denied_apps_get(core: State<'_, Arc<core_api::CoreApi>>) -> Option<Vec<String>> {
    core.denied_apps()
}

/// Seule la fenêtre des réglages (qui n'affiche aucun contenu venu d'un modèle) modifie la liste
/// des applications interdites, les clés, les fournisseurs personnalisés et le point d'accès
/// DashScope.
fn check_settings_window(label: &str) -> Result<(), String> {
    agent::check_window(label, &[agent::SETTINGS_LABEL])
}

/// Keys, permission status and the permission prompt on the owner's click: also from the setup
/// assistant (which shows no model output either).
fn check_settings_or_setup_window(label: &str) -> Result<(), String> {
    agent::check_window(label, &[agent::SETTINGS_LABEL, agent::SETUP_LABEL])
}

fn check_denied_apps_window(label: &str) -> Result<(), String> {
    check_settings_window(label)
}

fn check_provider_binding_window(label: &str) -> Result<(), String> {
    check_settings_window(label)
}

/// Réglages qui décident où part une clé ou ce qu'un modèle reçoit : écrits seulement depuis la
/// fenêtre des réglages. Toute future clé de ce genre commence par l'un de ces préfixes. Seule
/// exception : l'assistant ajoute un modèle OpenRouter vérifié (`setup_add_openrouter_model`).
const PROVIDER_BINDING_PREFIXES: [&str; 3] =
    ["models.custom", "models.dashscope.", "models.provider."];

fn is_provider_binding_key(key: &str) -> bool {
    PROVIDER_BINDING_PREFIXES.iter().any(|p| key.starts_with(p))
}

/// Seul réglage que la fenêtre de l'orbe écrit (sa position après un glisser).
const ORB_POSITION_KEY: &str = "orb.position";

/// Values the core also reads are checked here, so the brain never stores one the core would
/// ignore. The real-app task settings (`tasks.*`; `null`: back to the default): anything else is
/// refused, never stored.
fn check_settings_value(key: &str, value: &Value) -> Result<(), String> {
    if key == system_events::QUIET_APPS_KEY
        && !value.is_null()
        && core_api::parse_quiet_apps(value).is_none()
    {
        return Err("invalid quiet apps list".into());
    }
    const TASK_KEYS: [&str; 4] = [
        "tasks.whatsapp_client",
        "tasks.recap_screen",
        "tasks.voice_confirm",
        "tasks.banners",
    ];
    let valid = match key {
        k if value.is_null() && TASK_KEYS.contains(&k) => true,
        "tasks.whatsapp_client" => matches!(value.as_str(), Some("auto" | "desktop" | "web")),
        "tasks.recap_screen" => matches!(value.as_str(), Some("announce" | "off")),
        "tasks.voice_confirm" => value.is_boolean(),
        "tasks.banners" => value.as_object().is_some_and(|m| {
            m.iter()
                .all(|(k, v)| matches!(k.as_str(), "gmail" | "whatsapp") && v.is_boolean())
        }),
        k if k.starts_with("tasks.") => false,
        _ => true,
    };
    if valid {
        Ok(())
    } else {
        Err(format!("valeur refusée pour {key}"))
    }
}

/// Réglages écrits par la fenêtre des réglages ; l'orbe n'écrit que sa position ; la saisie et
/// la bulle (qui affiche du texte venu d'un modèle) n'écrivent rien.
fn check_settings_write(window_label: &str, key: &str) -> Result<(), String> {
    check_settings_key(key)?;
    if is_provider_binding_key(key) {
        return check_settings_window(window_label);
    }
    if window_label == window::ORB_LABEL && key == ORB_POSITION_KEY {
        return Ok(());
    }
    check_settings_window(window_label)
}

/// Réglage `app.autostart` : vrai par défaut au premier lancement (spec §11).
fn resolve_autostart(setting: Option<bool>) -> bool {
    setting.unwrap_or(true)
}

/// Clé du réglage de démarrage automatique dans la base.
const AUTOSTART_KEY: &str = "app.autostart";

/// Enregistre ou retire le LaunchAgent. Uniquement en version distribuée : en dev, cela
/// inscrirait le binaire de développement dans les éléments de démarrage de la machine.
fn apply_autostart(app: &tauri::AppHandle, enabled: bool) -> Result<(), String> {
    if cfg!(debug_assertions) {
        log::info!("démarrage automatique (non appliqué en dev) : {enabled}");
        return Ok(());
    }
    let manager = app.autolaunch();
    let result = if enabled {
        manager.enable()
    } else {
        manager.disable()
    };
    result.map_err(|e| e.to_string())
}

/// Une fois le cerveau prêt : lit le réglage, le fixe à vrai au premier lancement, l'applique.
async fn sync_autostart(app: tauri::AppHandle) {
    let supervisor = app.state::<Supervisor>();
    let stored = match supervisor
        .call("settings.get", json!({ "key": AUTOSTART_KEY }))
        .await
    {
        Ok(result) => result.get("value").and_then(Value::as_bool),
        Err(e) => {
            log::error!("lecture du démarrage automatique impossible : {e}");
            return;
        }
    };
    let enabled = resolve_autostart(stored);
    if stored.is_none() {
        if let Err(e) = supervisor
            .call(
                "settings.set",
                json!({ "key": AUTOSTART_KEY, "value": enabled }),
            )
            .await
        {
            log::error!("enregistrement du démarrage automatique impossible : {e}");
        }
    }
    if let Err(e) = apply_autostart(&app, enabled) {
        log::error!("démarrage automatique non appliqué : {e}");
    }
}

#[tauri::command]
async fn set_autostart(
    app: tauri::AppHandle,
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    enabled: bool,
) -> Result<(), String> {
    check_settings_window(window.label())?;
    // Appliquer d'abord : le réglage n'est enregistré que si le système l'a accepté.
    apply_autostart(&app, enabled)?;
    supervisor
        .call(
            "settings.set",
            json!({ "key": AUTOSTART_KEY, "value": enabled }),
        )
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Coffre partagé entre les commandes Tauri et les requêtes du cerveau.
struct SharedVault(Arc<dyn Vault>);

/// Keeps the app-activation observer alive (a type of its own: Tauri state is keyed by type).
struct AppWatchGuard(#[allow(dead_code)] std::sync::Mutex<ifa_platform::SignalsGuard>);

/// Après `set`/`delete` : le cerveau invalide son cache (le message ne porte que le nom). Un
/// cerveau absent n'a rien en cache : il relira la clé à son prochain démarrage.
async fn notify_secret_changed(supervisor: &Supervisor, entry: String) {
    if let Err(e) = supervisor
        .notify("secrets.changed", json!({ "name": entry }))
        .await
    {
        log::debug!("changement de clé non signalé au cerveau : {e}");
    }
}

#[tauri::command]
async fn provider_key_set(
    window: tauri::Window,
    vault: State<'_, SharedVault>,
    supervisor: State<'_, Supervisor>,
    provider: String,
    // Effacée à la libération. Tauri ne journalise pas les arguments d'IPC (fonction `tracing`
    // désactivée ; même activée, la trace ne porte que le nom de la commande).
    key: Zeroizing<String>,
) -> Result<(), String> {
    check_settings_or_setup_window(window.label())?;
    let vault = vault.0.clone();
    let entry = tauri::async_runtime::spawn_blocking(move || {
        core_api::set_provider_key(vault.as_ref(), &provider, &key)
    })
    .await
    .map_err(|e| e.to_string())??;
    notify_secret_changed(&supervisor, entry).await;
    Ok(())
}

#[tauri::command]
async fn provider_key_delete(
    window: tauri::Window,
    vault: State<'_, SharedVault>,
    supervisor: State<'_, Supervisor>,
    provider: String,
) -> Result<(), String> {
    check_settings_window(window.label())?;
    let vault = vault.0.clone();
    let entry = tauri::async_runtime::spawn_blocking(move || {
        core_api::delete_provider_key(vault.as_ref(), &provider)
    })
    .await
    .map_err(|e| e.to_string())??;
    notify_secret_changed(&supervisor, entry).await;
    Ok(())
}

#[tauri::command]
async fn provider_keys_status(
    vault: State<'_, SharedVault>,
) -> Result<std::collections::HashMap<String, bool>, String> {
    let vault = vault.0.clone();
    tauri::async_runtime::spawn_blocking(move || core_api::provider_keys_status(vault.as_ref()))
        .await
        .map_err(|e| e.to_string())
}

/// Enregistre les fournisseurs personnalisés (points d'accès compatibles OpenAI à clé) choisis
/// dans l'interface, chacun lié à une origine ; le cœur tient la liste dans son propre fichier.
/// La clé d'un fournisseur retiré, ou dont l'origine change, est effacée et le cerveau averti.
#[tauri::command]
async fn custom_providers_set(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    supervisor: State<'_, Supervisor>,
    entries: Vec<custom_providers::CustomProvider>,
) -> Result<Vec<custom_providers::CustomProvider>, String> {
    check_provider_binding_window(window.label())?;
    let (entries, removed) = core.save_custom_providers(entries).await?;
    for entry in removed {
        notify_secret_changed(&supervisor, entry).await;
    }
    Ok(entries)
}

/// Fournisseurs personnalisés enregistrés (absente : liste indisponible).
#[tauri::command]
fn custom_providers_get(
    core: State<'_, Arc<core_api::CoreApi>>,
) -> Option<Vec<custom_providers::CustomProvider>> {
    core.custom_providers()
}

#[tauri::command]
async fn custom_provider_key_set(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    supervisor: State<'_, Supervisor>,
    slug: String,
    // Effacée à la libération ; jamais renvoyée ni journalisée.
    key: Zeroizing<String>,
) -> Result<(), String> {
    check_provider_binding_window(window.label())?;
    let entry = core.set_custom_provider_key(&slug, &key).await?;
    notify_secret_changed(&supervisor, entry).await;
    Ok(())
}

#[tauri::command]
async fn custom_provider_key_delete(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    supervisor: State<'_, Supervisor>,
    slug: String,
) -> Result<(), String> {
    check_provider_binding_window(window.label())?;
    let entry = core.delete_custom_provider_key(&slug).await?;
    notify_secret_changed(&supervisor, entry).await;
    Ok(())
}

/// Registers (or updates) a module's secret names and, for a remote module, the origin its
/// secrets are bound to. Secrets no longer listed, or bound to a former origin, are deleted.
#[tauri::command]
async fn module_register(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    supervisor: State<'_, Supervisor>,
    slug: String,
    secret_names: Vec<String>,
    origin: Option<String>,
) -> Result<(), String> {
    check_settings_window(window.label())?;
    for entry in core.module_register(&slug, secret_names, origin).await? {
        notify_secret_changed(&supervisor, entry).await;
    }
    Ok(())
}

#[tauri::command]
async fn module_secret_set(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    supervisor: State<'_, Supervisor>,
    slug: String,
    name: String,
    // Wiped on drop; never returned nor logged.
    value: Zeroizing<String>,
) -> Result<(), String> {
    check_settings_window(window.label())?;
    let entry = core.module_secret_set(&slug, &name, &value).await?;
    notify_secret_changed(&supervisor, entry).await;
    Ok(())
}

/// Presence of each secret of a module (« présent / absent »), never a value.
#[tauri::command]
async fn module_secret_status(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    slug: String,
) -> Result<std::collections::HashMap<String, bool>, String> {
    check_settings_window(window.label())?;
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.module_secret_status(&slug))
        .await
        .map_err(|e| e.to_string())?
}

/// Removes a module's registration and deletes every secret and OAuth token of it.
#[tauri::command]
async fn module_unregister(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    supervisor: State<'_, Supervisor>,
    slug: String,
) -> Result<(), String> {
    check_settings_window(window.label())?;
    for entry in core.module_unregister(&slug).await? {
        notify_secret_changed(&supervisor, entry).await;
    }
    Ok(())
}

/// Starts the OAuth sign-in of a registered remote module, only from the owner's click in
/// the settings window: opens the authorization page in the default browser and returns its
/// host and the scopes asked. `oauth-done {slug, ok}` follows on the settings window.
#[tauri::command]
async fn oauth_begin(
    window: tauri::Window,
    app: tauri::AppHandle,
    core: State<'_, Arc<core_api::CoreApi>>,
    slug: String,
    url: String,
    client_id: Option<String>,
    scopes: Vec<String>,
) -> Result<oauth::OAuthBegin, String> {
    check_settings_window(window.label())?;
    let req = oauth::BeginRequest {
        url,
        client_id,
        scopes,
    };
    let (info, pending) = core.oauth_begin(&slug, req, open_in_browser).await?;
    tauri::async_runtime::spawn(async move {
        // Cancelled by a newer sign-in or a sign-out: that one reports.
        let Ok(result) = pending.await else { return };
        if result.is_ok() {
            let supervisor = app.state::<Supervisor>();
            notify_secret_changed(&supervisor, oauth::entry(&slug, "access")).await;
        }
        let _ = app.emit_to(
            agent::SETTINGS_LABEL,
            "oauth-done",
            json!({ "slug": slug, "ok": result.is_ok() }),
        );
    });
    Ok(info)
}

/// Signs a module out: revokes its token at the server when possible and deletes its tokens.
#[tauri::command]
async fn oauth_sign_out(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    supervisor: State<'_, Supervisor>,
    slug: String,
) -> Result<(), String> {
    check_settings_window(window.label())?;
    core.oauth_sign_out(&slug).await?;
    notify_secret_changed(&supervisor, oauth::entry(&slug, "access")).await;
    Ok(())
}

/// One `modules.*` brain method, relayed only from the settings window: the owner's clicks are the
/// only way to install, change or remove a module (the bubble and the orb have no such command).
async fn modules_relay(
    window: &tauri::Window,
    supervisor: &Supervisor,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    check_settings_window(window.label())?;
    supervisor
        .call(method, params)
        .await
        .map_err(|e| e.to_string())
}

macro_rules! modules_commands {
    ($($name:ident => $method:literal),* $(,)?) => {$(
        #[tauri::command]
        async fn $name(
            window: tauri::Window,
            supervisor: State<'_, Supervisor>,
            params: Value,
        ) -> Result<Value, String> {
            modules_relay(&window, &supervisor, $method, params).await
        }
    )*};
}

modules_commands! {
    modules_list => "modules.list",
    modules_discover => "modules.discover",
    modules_install => "modules.install",
    modules_update => "modules.update",
    modules_log => "modules.log",
    modules_review_pins => "modules.review_pins",
}

/// Removes a module: the brain stops it and deletes its folder and row, then the core signs it out
/// and deletes its secrets and tokens.
#[tauri::command]
async fn modules_remove(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    supervisor: State<'_, Supervisor>,
    id: String,
) -> Result<Value, String> {
    let result = modules_relay(&window, &supervisor, "modules.remove", json!({ "id": id })).await?;
    for entry in core.module_remove(&id).await? {
        notify_secret_changed(&supervisor, entry).await;
    }
    Ok(result)
}

/// Signed in or not, the granted scopes and the token's expiry; never a token.
#[tauri::command]
async fn oauth_status(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    slug: String,
) -> Result<oauth::OAuthStatus, String> {
    check_settings_window(window.label())?;
    core.oauth_status(&slug).await
}

/// Opens an https page in the default browser (`NSWorkspace.openURL`); the URL never goes
/// through a command line.
#[cfg(target_os = "macos")]
fn open_in_browser(url: &str) -> Result<(), String> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};
    if !url.starts_with("https://") {
        return Err("https only".into());
    }
    let ns = NSURL::URLWithString(&NSString::from_str(url)).ok_or("invalid URL")?;
    if NSWorkspace::sharedWorkspace().openURL(&ns) {
        Ok(())
    } else {
        Err("could not open the browser".into())
    }
}

#[cfg(not(target_os = "macos"))]
fn open_in_browser(_url: &str) -> Result<(), String> {
    Err("sign-in is not supported on this system yet".into())
}

/// Choisit le point d'accès DashScope parmi les points d'accès officiels ; le cerveau relit la
/// clé et l'origine qui lui est liée.
#[tauri::command]
async fn dashscope_endpoint_set(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    supervisor: State<'_, Supervisor>,
    url: String,
) -> Result<String, String> {
    check_provider_binding_window(window.label())?;
    let origin = core.save_dashscope_endpoint(url).await?;
    if let Some(entry) = ifa_vault::provider_key_entry("dashscope") {
        notify_secret_changed(&supervisor, entry).await;
    }
    Ok(origin)
}

/// Origine du point d'accès DashScope (absente : réglage indisponible).
#[tauri::command]
fn dashscope_endpoint_get(core: State<'_, Arc<core_api::CoreApi>>) -> Option<String> {
    core.dashscope_origin()
}

/// Présence de la clé de chaque fournisseur personnalisé, jamais sa valeur.
#[tauri::command]
async fn custom_provider_keys_status(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
) -> Result<std::collections::HashMap<String, bool>, String> {
    check_provider_binding_window(window.label())?;
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.custom_provider_keys_status())
        .await
        .map_err(|e| e.to_string())
}

/// State of the two machine-control permissions, read without any prompt.
#[tauri::command]
fn screen_permissions(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
) -> Result<ifa_screen::PermissionStatus, String> {
    check_settings_or_setup_window(window.label())?;
    Ok(core.screen().permissions_status())
}

/// The only path to a macOS permission prompt: the owner's click on « Autoriser » in the
/// settings or setup window. Runs on the main thread (synchronous command).
#[tauri::command]
fn screen_request_permission(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    p: ifa_screen::Permission,
) -> Result<(), String> {
    check_settings_or_setup_window(window.label())?;
    core.screen().request_permission(p);
    Ok(())
}

/// Opens the System Settings pane that grants `p`.
#[tauri::command]
fn screen_open_settings(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    p: ifa_screen::Permission,
) -> Result<(), String> {
    check_settings_or_setup_window(window.label())?;
    core.screen().open_settings(p);
    Ok(())
}

/// Denied sites as the core applies them (absent: unavailable, no screen session starts).
#[tauri::command]
fn denied_sites_get(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
) -> Result<Option<Vec<String>>, String> {
    check_settings_window(window.label())?;
    Ok(core.screen().denied_sites())
}

/// Saves the denied sites in the core's own file; returns the normalised hosts.
#[tauri::command]
async fn denied_sites_set(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    hosts: Vec<String>,
) -> Result<Vec<String>, String> {
    check_settings_window(window.label())?;
    core.screen().save_denied_sites(hosts).await
}

/// The bubble's Stop button: interrupts the running screen session.
#[tauri::command]
fn screen_stop(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
) -> Result<(), String> {
    check_screen_stop_window(window.label())?;
    core.screen().stop(None);
    Ok(())
}

/// Stores a site credential (settings window only); the password goes to the vault only.
#[tauri::command]
async fn credential_set(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    host: String,
    account: String,
    // Wiped on drop; never logged nor returned.
    password: Zeroizing<String>,
) -> Result<credentials::Credential, String> {
    check_settings_window(window.label())?;
    core.screen()
        .set_credential(&host, &account, password)
        .await
}

#[tauri::command]
async fn credential_delete(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    host: String,
    account: String,
) -> Result<(), String> {
    check_settings_window(window.label())?;
    core.screen().delete_credential(&host, &account).await
}

/// Stored credentials, without passwords (absent: index unavailable).
#[tauri::command]
fn credentials_list(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
) -> Result<Option<Vec<credentials::Credential>>, String> {
    check_settings_window(window.label())?;
    Ok(core.screen().credentials())
}

/// The owner's answer to a code asked in the bubble (`None`: refused), typed by the core.
/// A value sent during synthetic input (or just after) is refused; the request stays open.
#[tauri::command]
fn screen_fill_answer(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    request_id: String,
    value: Option<Zeroizing<String>>,
) -> Result<bool, String> {
    check_screen_stop_window(window.label())?;
    core.screen().answer_fill(&request_id, value)
}

/// The owner's click on a standing send grant card (`false`: refused); Touch ID follows in the
/// core. An approval too soon after the card or during synthetic input is refused (card kept).
#[tauri::command]
fn send_grant_answer(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    request_id: String,
    approved: bool,
) -> Result<bool, String> {
    check_screen_stop_window(window.label())?;
    core.screen().answer_grant(&request_id, approved)
}

/// Standing send grants (no recipient, no text; absent: index unavailable). Settings only.
#[tauri::command]
fn send_grants_list(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
) -> Result<Option<Vec<grants::GrantIndexEntry>>, String> {
    check_settings_window(window.label())?;
    Ok(core.screen().send_grants())
}

/// « Retirer » in the settings: the grant is deleted from the vault and the index.
#[tauri::command]
async fn send_grant_revoke(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    automation_id: String,
) -> Result<(), String> {
    check_settings_window(window.label())?;
    core.screen().revoke_send_grant(&automation_id).await
}

/// Only the bubble shows the Stop button of a screen session.
fn check_screen_stop_window(label: &str) -> Result<(), String> {
    agent::check_window(label, &[agent::BUBBLE_LABEL])
}

/// Notifications to the brain from a core thread (sent once the brain is supervised).
fn brain_notifier(handle: tauri::AppHandle) -> screen_api::BrainNotifier {
    Box::new(move |method, params| {
        let handle = handle.clone();
        tauri::async_runtime::spawn(async move {
            if let Some(supervisor) = handle.try_state::<Supervisor>() {
                if let Err(e) = supervisor.notify(method, params).await {
                    log::debug!("{method} not sent to the brain: {e}");
                }
            }
        });
    })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        // En premier : une seconde instance ne doit rien démarrer (ni coffre, ni cerveau).
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window(window::ORB_LABEL) {
                let _ = window.set_focus();
            }
        }))
        // Cibles par défaut (sortie standard + fichier du dossier de journaux), niveau Info.
        // Aucun argument d'IPC n'y passe : Tauri ne les journalise pas. Le stderr du cerveau y est
        // relayé (`ifa::brain`), d'où le masquage des secrets côté cerveau.
        .plugin(
            tauri_plugin_log::Builder::new()
                .level(log::LevelFilter::Info)
                .build(),
        )
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            None,
        ))
        // Raccourcis globaux : `RegisterEventHotKey` sur macOS, sans autorisation système. Un seul
        // enregistrement du greffon ; chaque raccourci (saisie, pousser-pour-parler) porte son
        // propre traitement. Les commandes JavaScript du greffon ne sont pas autorisées.
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        // Native save panel, used only by the core (no dialog permission is granted to a window).
        .plugin(tauri_plugin_dialog::init())
        // In-app updates, driven by the core only (`updates.rs`): no window holds the plugin's
        // JavaScript commands.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let handle = app.handle().clone();
            a11y::install(&handle, ifa_platform::default_a11y());
            let data_dir = app.path().app_data_dir()?;
            let db_path = data_dir.join(DB_FILE);
            let models_dir = data_dir.join(MODELS_DIR);
            let hardware: Arc<dyn ifa_platform::HardwareProbe> =
                Arc::from(ifa_platform::default_hardware());
            let signals: Arc<dyn ifa_platform::SystemSignals> =
                Arc::from(ifa_platform::default_signals());
            let relay = Arc::new(system_events::PowerRelay::new(system_events::now_ms()));
            let cmd = brain_command(&handle)?;
            let vault: Arc<dyn Vault> = Arc::new(KeyringVault::with_service(KEYCHAIN_SERVICE));
            let biometric: Arc<dyn ifa_platform::BiometricUnlock> =
                Arc::from(ifa_platform::default_biometric());
            let memory_lock = Arc::new(memory_cmd::MemoryLock::new(biometric.clone()));
            {
                let handle = handle.clone();
                memory_lock.on_locked(Box::new(move || memory_cmd::notify_locked(&handle)));
            }
            app.manage(memory_lock);
            app.manage(graph_cmd::PendingFocus::default());
            // Liste des applications interdites chargée avant tout appel du cerveau.
            let core = Arc::new(
                core_api::CoreApi::with_platform(
                    vault.clone(),
                    Arc::from(ifa_platform::default_system()),
                    biometric,
                    hardware.clone(),
                )
                .with_denied_apps_file(data_dir.join(denied_apps::FILE_NAME))
                .with_custom_providers_file(data_dir.join(custom_providers::FILE_NAME))
                .with_dashscope_file(data_dir.join(endpoints::DASHSCOPE_FILE_NAME))
                .with_modules_file(data_dir.join(modules_registry::FILE_NAME))
                .with_signals(signals.clone())
                .with_calendar(Arc::from(ifa_platform::default_calendar()))
                .with_folders(folders::Folders::new(
                    Some(data_dir.join(folders::FILE_NAME)),
                    Arc::from(ifa_platform::default_folder_watcher()),
                    std::env::var_os("HOME").map(PathBuf::from),
                ))
                // Nothing runs before a session starts; none of these shows a prompt.
                .with_screen(
                    screen_api::ScreenApi::new(
                        Arc::new(|| Ok(ifa_screen::default_screen())),
                        Arc::from(ifa_screen::default_permissions()),
                        Arc::from(ifa_screen::default_requester()),
                    )
                    .with_denied_sites_file(data_dir.join(denied_sites::FILE_NAME))
                    .with_credentials_file(data_dir.join(credentials::FILE_NAME))
                    .with_grants_file(data_dir.join(grants::FILE_NAME))
                    .with_owner_sources_file(data_dir.join(owner_sources::FILE_NAME)),
                )
                // Event-driven, only while the brain watches a source; never a prompt.
                .with_banners(
                    Arc::from(ifa_screen::default_banner_watch()),
                    brain_notifier(handle.clone()),
                ),
            );
            let tracker: Arc<dyn ifa_platform::ActivityTracker> =
                Arc::from(ifa_platform::default_activity());
            // Idle time for unattended screen reads (no permission needed).
            core.set_idle_source(tracker.clone());
            app.manage(Arc::new(activity::Activity::new(
                tracker,
                data_dir.join(activity::FILE_NAME),
                activity::denied_from(core.clone()),
            )));
            {
                let handle = handle.clone();
                // Charge utile relayée telle quelle (l'interface la valide).
                core.set_ui_sink(Box::new(move |kind, mut ev| {
                    let alert = kind == core_api::UiEvent::Daily && ev["kind"] == "alert";
                    let agent = kind == core_api::UiEvent::Agent;
                    let closed = agent && ev["kind"] == "confirm_closed";
                    // No alert card may cover a confirm card, a code request or synthetic
                    // input (a click could land on « C'est fait »): hidden before it shows.
                    let holds = (agent && ev["kind"] == "confirm")
                        || kind == core_api::UiEvent::FillRequest && ev["kind"] == "fill_request"
                        || kind == core_api::UiEvent::GrantRequest && ev["kind"] == "grant_request"
                        || kind == core_api::UiEvent::ScreenInput && ev["active"] == true;
                    let releases = closed
                        || kind == core_api::UiEvent::FillRequest && ev["kind"] == "fill_closed"
                        || kind == core_api::UiEvent::GrantRequest && ev["kind"] == "grant_closed"
                        || kind == core_api::UiEvent::ScreenInput && ev["active"] == false;
                    if holds {
                        window::hold_alerts(&handle);
                    }
                    match kind.windows() {
                        Some(windows) => {
                            for window in windows {
                                let _ = handle.emit_to(*window, kind.event_name(), &ev);
                            }
                        }
                        None => {
                            let _ = handle.emit(kind.event_name(), &ev);
                        }
                    }
                    if kind == core_api::UiEvent::Daily {
                        let _ = handle.emit_to(window::ORB_LABEL, core_api::DAILY_BADGE_EVENT, ());
                        if ev["kind"] == "dnd" {
                            daily::note_dnd(&handle, &ev["dnd"]);
                        }
                    }
                    if alert {
                        window::show_alerts(&handle);
                    }
                    if releases {
                        window::release_alerts(&handle);
                    }
                    // Card texts (typed, message, codes asked) do not outlive the event.
                    protected::zeroize_json(&mut ev);
                }));
            }
            core.set_memory_ui(Arc::new(graph_cmd::AppMemoryUi(handle.clone())));
            let config = SupervisorConfig {
                init: Some(db_init(db_path, models_dir, hardware)),
                inbound: Some(core.clone()),
                ..SupervisorConfig::default()
            };
            app.manage(SharedVault(vault));
            let turns = core.clone();
            app.manage(core);
            let on_ready_relay = relay.clone();
            // Supervisor::spawn a besoin du runtime tokio de Tauri.
            let autostart_synced = Arc::new(AtomicBool::new(false));
            app.manage(agent::TextShortcut::default());
            app.manage(daily::DndNow::default());
            app.manage(setup::SetupCompleted::default());
            app.manage(setup::FirstLaunchSync::default());
            app.manage(hotkeys::Hotkeys::default());
            if let Err(e) = agent::register_text_shortcut(&handle, agent::DEFAULT_TEXT_SHORTCUT) {
                log::warn!("raccourci de saisie non enregistré : {e}");
            }
            let supervisor = tauri::async_runtime::block_on(async move {
                Supervisor::spawn(cmd, config, move |status| {
                    log::info!("brain-status {status:?}");
                    let _ = handle.emit("brain-status", &status);
                    // A brain that is not ready runs no turn: "Fa, stop" has nothing to cancel.
                    if !matches!(status, BrainStatus::Ready) {
                        turns.reset_turns();
                    } else {
                        // Power events kept while the brain was away, then the quiet apps.
                        let (app, relay) = (handle.clone(), on_ready_relay.clone());
                        tauri::async_runtime::spawn(async move {
                            if let Some(supervisor) = app.try_state::<Supervisor>() {
                                relay.flush(&supervisor).await;
                            }
                        });
                        tauri::async_runtime::spawn(system_events::sync_quiet_apps(handle.clone()));
                        tauri::async_runtime::spawn(taps::refresh_app(handle.clone()));
                        tauri::async_runtime::spawn(folders::sync_denied_paths(handle.clone()));
                        tauri::async_runtime::spawn(dictation::sync(handle.clone()));
                        tauri::async_runtime::spawn(calls::sync(handle.clone()));
                        // Meetings whose transcript is not stored yet (a crash, a brain away).
                        if let Some(m) = handle.try_state::<meeting::MeetingService>() {
                            m.brain_ready();
                        }
                    }
                    // At every ready state: sessions queued while the brain was away are sent.
                    let ready = matches!(status, BrainStatus::Ready);
                    let first_ready = ready && !autostart_synced.swap(true, Ordering::SeqCst);
                    if ready {
                        tauri::async_runtime::spawn(activity::sync_on_ready(handle.clone()));
                        // Until the first-launch decision is applied once (reads may fail).
                        tauri::async_runtime::spawn(setup::sync_on_ready(handle.clone()));
                    }
                    // The first time, agent::sync_on_ready applies the hotkeys once the saved
                    // text shortcut is registered.
                    if ready && !first_ready {
                        tauri::async_runtime::spawn(hotkeys::sync(handle.clone()));
                    }
                    // Une seule fois, au premier état prêt (pas à chaque redémarrage du cerveau).
                    if first_ready {
                        tauri::async_runtime::spawn(sync_voice_confirm(handle.clone()));
                        // The brain greets after `launch`: its reply may listen after.
                        turns.note_session();
                        tauri::async_runtime::spawn(sync_autostart(handle.clone()));
                        tauri::async_runtime::spawn(agent::sync_on_ready(handle.clone()));
                        tauri::async_runtime::spawn(reopen_settings(handle.clone()));
                        tauri::async_runtime::spawn(voice_cmd::apply_voice_settings(
                            handle.clone(),
                        ));
                        tauri::async_runtime::spawn(hotkeys::apply_zone_shortcut(handle.clone()));
                    }
                })
            });
            app.manage(supervisor);
            // In case the brain was ready before the supervisor was managed.
            {
                let (app, relay) = (app.handle().clone(), relay.clone());
                tauri::async_runtime::spawn(async move {
                    relay.flush(&app.state::<Supervisor>()).await;
                });
            }
            // Setup runs on the main thread, whose run loop delivers the OS events.
            match system_events::start_app_watch(app.handle(), &*signals) {
                Ok(guard) => {
                    app.manage(AppWatchGuard(std::sync::Mutex::new(guard)));
                }
                Err(e) => log::warn!("app activations unavailable: {e}"),
            }
            match system_events::start(app.handle(), signals, relay) {
                Ok(guard) => {
                    app.manage(std::sync::Mutex::new(guard));
                }
                Err(e) => log::warn!("system signals unavailable: {e}"),
            }
            // `screen.interrupted` (from the mouse watch thread) and the folder events to the brain.
            {
                let core = app.state::<Arc<core_api::CoreApi>>();
                core.screen()
                    .set_brain_notifier(brain_notifier(app.handle().clone()));
                core.folders()
                    .set_brain_notifier(brain_notifier(app.handle().clone()));
            }

            // Voix : modèles dans <données de l'app>/models ; ONNX Runtime dans Frameworks/
            // du bundle, sinon à côté des modèles (développement).
            let frameworks = std::env::current_exe()
                .ok()
                .and_then(|exe| Some(exe.parent()?.parent()?.join("Frameworks")));
            let backend =
                SystemBackend::new(voice::models_dir(&data_dir), frameworks, KEYCHAIN_SERVICE);
            // Taps: fires leave the engine thread through a small queue, to the brain.
            {
                let (fires, rx) = taps::FireQueue::new();
                app.manage(taps::Taps::new(fires));
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(taps::forward_fires(rx, move |params| {
                    let handle = handle.clone();
                    async move {
                        if let Some(supervisor) = handle.try_state::<Supervisor>() {
                            match supervisor.call("triggers.fire", params).await {
                                // `{ok, reason?}`: ids and codes only.
                                Ok(result) => log::info!("taps: fire result {result}"),
                                Err(e) => log::warn!("tap not fired: {e}"),
                            }
                        }
                    }
                }));
            }
            let hub = voice_cmd::create_hub(app.handle(), Arc::new(backend));
            app.manage(hub.clone());
            // Builtin trigger actions the brain asks for (a tap or hotkey bound to them).
            {
                let handle = app.handle().clone();
                app.state::<Arc<core_api::CoreApi>>()
                    .set_action_sink(Box::new(move |action| run_brain_action(&handle, action)));
            }
            // Réponses du cerveau (`voice.reply`) lues par la voix. Listening after one also
            // needs a quiet moment and no do-not-disturb, checked when the window would open.
            {
                let handle = app.handle().clone();
                let core = app.state::<Arc<core_api::CoreApi>>().inner().clone();
                app.state::<Arc<core_api::CoreApi>>()
                    .set_voice_sink(Box::new(move |text, listen| {
                        let Some(hub) = handle.try_state::<VoiceHub>() else {
                            return;
                        };
                        let said = if listen {
                            let core = core.clone();
                            hub.say_then_listen(text, move || core.may_open_listen_window())
                        } else {
                            hub.say(text)
                        };
                        if let Err(e) = said {
                            log::warn!("réponse vocale non prononcée : {e}");
                        }
                    }));
            }
            // Voice pack complete (`voice.models_ready`): restart without a microphone prompt.
            {
                let handle = app.handle().clone();
                app.state::<Arc<core_api::CoreApi>>()
                    .set_models_ready_sink(Box::new(move || {
                        if let Some(hub) = handle.try_state::<VoiceHub>() {
                            hub.models_ready();
                        }
                    }));
            }
            app.manage(voice_cmd::PttShortcut::default());
            hub.start();
            // After the voice: dictation records on its microphone.
            app.manage(dictation::DictationService::start(app.handle()));
            // Meetings open their own two streams; nothing records until the owner asks.
            app.manage(meeting::MeetingService::start(app.handle()));
            if matches!(app.state::<Supervisor>().status(), BrainStatus::Ready) {
                app.state::<meeting::MeetingService>().brain_ready();
            }
            voice_cmd::register_default_shortcut(app.handle());
            // Zone capture: ⌃⌥X until the owner's own shortcut is read from the brain.
            app.manage(zone::Zone::default());
            app.manage(hotkeys::ZoneShortcut::default());
            hotkeys::register_default_zone_shortcut(app.handle());

            app.manage(window::OrbPlaced::default());
            app.manage(window::OrbCrown::default());
            app.manage(window::OrbHidden::default());
            window::follow_all_spaces(app.handle());
            // The menu bar item, macOS only for now (step 11: Windows tray with its local clock);
            // without it, everything stays reachable from the orb.
            #[cfg(target_os = "macos")]
            if let Err(e) = tray::install(app.handle()) {
                log::warn!("menu bar item not installed: {e}");
            }
            app.manage(cursor::CursorFollow::default());
            vitals::start(app.handle());
            app.manage(window::AlertsHeld::default());
            band::install(app.handle());
            drops::install(app.handle());
            updates::install(app.handle());
            calls::install(app.handle());
            window::show_orb_after(app.handle(), Duration::from_secs(3));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            a11y::a11y_prefs,
            brain_status,
            settings_get,
            settings_set,
            set_autostart,
            provider_key_set,
            provider_key_delete,
            provider_keys_status,
            agent::agent_ask,
            agent::agent_confirm,
            agent::agent_cancel,
            agent::agent_undo,
            agent::agent_shortcut_set,
            hotkeys::hotkeys_status,
            hotkeys::zone_shortcut_set,
            zone::zone_overlay_commit,
            zone::zone_overlay_cancel,
            zone::zone_editor_state,
            zone::zone_act,
            zone::zone_ask,
            taps::taps_calibrate,
            taps::taps_calibrate_side,
            taps::taps_hardware,
            agent::models_status,
            agent::models_catalog,
            agent::models_openrouter_catalog,
            agent::models_local_library,
            agent::models_local_download,
            agent::models_local_cancel,
            agent::models_local_delete,
            agent::voice_pack_status,
            agent::voice_pack_download,
            agent::voice_pack_cancel,
            agent::stt_list,
            agent::stt_download,
            agent::stt_cancel,
            agent::stt_delete,
            agent::stt_choose,
            dictation::dictation_stats,
            agent::usage_summary,
            agent::ask_hide,
            agent::bubble_show,
            agent::bubble_hide,
            agent::settings_open,
            setup::setup_open,
            setup::setup_state,
            setup::setup_set,
            setup::setup_add_openrouter_model,
            setup::setup_complete,
            denied_apps_set,
            denied_apps_get,
            custom_providers_set,
            custom_providers_get,
            custom_provider_key_set,
            custom_provider_key_delete,
            custom_provider_keys_status,
            dashscope_endpoint_set,
            dashscope_endpoint_get,
            daily::calendar_request_access,
            folders::folder_pick,
            daily::calendar_status,
            daily::panel_toggle,
            daily::panel_snapshot,
            daily::daily_badge,
            daily::reminders_list,
            daily::reminder_create,
            daily::reminder_act,
            daily::task_add,
            daily::task_update,
            daily::task_remove,
            daily::recap_get,
            daily::recap_feedback,
            daily::notice_mute,
            daily::automations_list,
            daily::automation_act,
            daily::dnd_set,
            daily::alerts_fit,
            band::band_fit,
            band::band_action,
            screen_permissions,
            screen_request_permission,
            screen_open_settings,
            denied_sites_get,
            denied_sites_set,
            screen_stop,
            credential_set,
            credential_delete,
            credentials_list,
            module_register,
            module_secret_set,
            module_secret_status,
            module_unregister,
            oauth_begin,
            modules_list,
            modules_discover,
            modules_install,
            modules_update,
            modules_remove,
            modules_log,
            modules_review_pins,
            oauth_sign_out,
            oauth_status,
            screen_fill_answer,
            send_grant_answer,
            send_grants_list,
            send_grant_revoke,
            window::orb_place,
            window::orb_position,
            window::orb_crown,
            cursor::orb_watch,
            cursor::orb_hit,
            orb_listen,
            tray::orb_state_report,
            app_relaunch,
            voice_cmd::voice_status,
            voice_cmd::voice_enroll_start,
            voice_cmd::voice_enroll_finish,
            voice_cmd::voice_enroll_cancel,
            voice_cmd::voice_enroll_done_reading,
            voice_cmd::voice_say,
            voice_cmd::voice_list_voices,
            voice_cmd::voice_set_voice,
            voice_cmd::voice_set_earcons,
            voice_cmd::voice_retry_mic,
            voice_cmd::voice_set_ptt_shortcut,
            voice_cmd::voice_open_enroll,
            voice_cmd::voice_open_mic_settings,
            activity::activity_set_enabled,
            activity::activity_filter_get,
            activity::activity_filter_set,
            memory_cmd::memory_open,
            memory_cmd::memory_search,
            memory_cmd::memory_list,
            memory_cmd::memory_get,
            memory_cmd::memory_update,
            memory_cmd::memory_forget,
            memory_cmd::memory_pin,
            memory_cmd::memory_merges,
            memory_cmd::memory_merge,
            memory_cmd::memory_graph,
            memory_cmd::memory_stats,
            memory_cmd::memory_screen_time,
            memory_cmd::memory_audit_list,
            memory_cmd::memory_audit_verify,
            memory_cmd::memory_export,
            memory_cmd::memory_lock_set,
            graph_cmd::graph_open,
            graph_cmd::graph_keepout,
            graph_cmd::graph_focus_take,
            graph_cmd::agent_ask_about,
            graph_cmd::memory_keepalive,
            updates::updates_status,
            updates::updates_check,
            updates::updates_install,
            meeting::meeting_start,
            meeting::meeting_stop,
            meeting::meeting_status,
            meeting::meetings_open,
            meeting::meetings_list,
            meeting::meetings_get,
            meeting::meetings_rename_speaker,
            meeting::meetings_delete,
            meeting::meetings_markdown,
            meeting::meetings_add_tasks,
            meeting::meetings_waiting,
            meeting::meeting_waiting_act,
        ])
        // Fermer la fenêtre d'enrôlement (ou l'assistant) l'annule (la voix repart avec
        // l'ancienne empreinte).
        .on_window_event(|window, event| {
            // A file dragged over the orb or the band: drop zones, then the drop itself.
            if let WindowEvent::DragDrop(drag) = event {
                drops::on_drag_drop(window, drag);
            }
            // Closing the last window behind the memory's lock (list, graph, meeting notes) relocks it.
            if matches!(event, WindowEvent::Destroyed) {
                let app = window.app_handle();
                if let Some(lock) = app.try_state::<Arc<memory_cmd::MemoryLock>>() {
                    memory_cmd::window_closed(&lock, window.label(), |l| {
                        app.get_webview_window(l).is_some()
                    });
                }
            }
            // The graph's HUD follows the keep-out area when its window moves or resizes.
            if window.label() == graph_cmd::GRAPH_LABEL
                && matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_))
            {
                graph_cmd::emit_keepout(window.app_handle());
            }
            let enrolling_window =
                window.label() == voice::ENROLL_WINDOW || window.label() == agent::SETUP_LABEL;
            if enrolling_window && matches!(event, WindowEvent::Destroyed) {
                if let Some(hub) = window.app_handle().try_state::<VoiceHub>() {
                    hub.enroll_cancel();
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("échec du démarrage de l'application");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            // Fil principal : l'arrêt de la voix n'y attend le moteur que brièvement.
            if let Some(hub) = app.try_state::<VoiceHub>() {
                hub.shutdown();
            }
            if let Some(supervisor) = app.try_state::<Supervisor>() {
                tauri::async_runtime::block_on(async {
                    // The single-instance socket is already gone: a launch now could meet a brain
                    // still stopping. Rare (only a restart); logged when the stop runs out of time.
                    if tokio::time::timeout(Duration::from_secs(5), supervisor.shutdown())
                        .await
                        .is_err()
                    {
                        log::warn!("brain not stopped within 5 s at exit");
                    }
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// macOS names the login item and « Background Activity » after the bundle's executable.
    #[test]
    fn bundle_executable_is_named_ifa() {
        let conf: Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json");
        assert_eq!(conf["productName"], "Ifa");
        assert_eq!(conf["mainBinaryName"], "Ifa");
    }

    #[test]
    fn autostart_defaults_to_true_on_first_launch() {
        assert!(resolve_autostart(None));
    }

    #[test]
    fn voice_confirm_on_by_default_and_only_when_true() {
        assert!(voice_confirm_stored(&Value::Null));
        assert!(voice_confirm_stored(&json!(true)));
        for v in [json!(false), json!("true"), json!(1)] {
            assert!(!voice_confirm_stored(&v), "{v}");
        }
    }

    #[test]
    fn autostart_respects_stored_choice() {
        assert!(!resolve_autostart(Some(false)));
        assert!(resolve_autostart(Some(true)));
    }

    #[test]
    fn reserved_keys_are_refused_by_settings_set() {
        assert!(check_settings_key(DENIED_APPS_KEY).is_err());
        assert!(check_settings_key(agent::TEXT_SHORTCUT_KEY).is_err());
        assert!(check_settings_key(voice::PTT_SHORTCUT_KEY).is_err());
        assert!(check_settings_key(voice::EARCONS_KEY).is_err());
        assert!(check_settings_key(activity::ENABLED_KEY).is_err());
        assert!(check_settings_key(memory_cmd::VIEW_UNLOCK_KEY).is_err());
        // Only `setup_complete` and the first-launch migration write it.
        assert!(check_settings_key(setup::COMPLETED_KEY).is_err());
        assert!(check_settings_key(setup::REVISION_KEY).is_err());
        assert!(check_settings_write("settings", setup::COMPLETED_KEY).is_err());
        assert!(check_settings_write("settings", memory_cmd::VIEW_UNLOCK_KEY).is_err());
        for key in BRAIN_INTERNAL_KEYS {
            assert!(check_settings_key(key).is_err(), "{key}");
            assert!(check_settings_write("settings", key).is_err(), "{key}");
        }
        assert!(check_settings_key("app.autostart").is_ok());
        assert!(check_settings_key("memory.pressure.min_free_gb").is_ok());
    }

    /// The brain stores only a quiet-apps list the core accepts (or null for the defaults): both always agree.
    #[test]
    fn quiet_apps_value_checked_before_storing() {
        let ok = |v: Value| check_settings_value(system_events::QUIET_APPS_KEY, &v).is_ok();
        assert!(ok(json!(null)));
        assert!(ok(json!([])));
        assert!(ok(json!(["com.example.rec"])));
        assert!(!ok(json!(["bad id!"])));
        assert!(!ok(json!("com.example.rec")));
        assert!(!ok(json!(vec!["com.a"; 65])));
        assert!(check_settings_value("app.autostart", &json!("anything")).is_ok());
    }

    #[test]
    fn task_setting_values_are_checked() {
        let ok = |k: &str, v: Value| check_settings_value(k, &v).is_ok();
        for v in ["auto", "desktop", "web"] {
            assert!(ok("tasks.whatsapp_client", json!(v)));
        }
        assert!(!ok("tasks.whatsapp_client", json!("telegram")));
        assert!(ok("tasks.recap_screen", json!("announce")));
        assert!(ok("tasks.recap_screen", json!("off")));
        assert!(!ok("tasks.recap_screen", json!(true)));
        assert!(ok("tasks.voice_confirm", json!(false)));
        assert!(!ok("tasks.voice_confirm", json!("off")));
        assert!(ok(
            "tasks.banners",
            json!({ "gmail": false, "whatsapp": true })
        ));
        assert!(ok("tasks.banners", json!({ "gmail": false })));
        assert!(!ok("tasks.banners", json!({ "gmail": "off" })));
        assert!(!ok("tasks.banners", json!({ "telegram": true })));
        assert!(!ok("tasks.banners", json!("off")));
        assert!(!ok("tasks.unknown", json!(true)));
        // Each known key may go back to its default; an unknown one never.
        for k in [
            "tasks.whatsapp_client",
            "tasks.recap_screen",
            "tasks.voice_confirm",
            "tasks.banners",
        ] {
            assert!(ok(k, Value::Null), "{k}");
        }
        assert!(!ok("tasks.unknown", Value::Null));
        // Back to its default, the spoken « oui » is on again in the core.
        assert!(voice_confirm_stored(&Value::Null));
        assert!(ok("app.autostart", json!(true)));
    }

    #[test]
    fn custom_providers_only_from_settings_window() {
        assert!(check_provider_binding_window("settings").is_ok());
        for label in ["orb", "bubble", "ask", "Settings", ""] {
            assert!(check_provider_binding_window(label).is_err(), "{label}");
        }
    }

    #[test]
    fn provider_binding_settings_only_from_settings_window() {
        for key in [
            "models.custom",
            "models.dashscope.base_url",
            "models.provider.x",
        ] {
            assert!(check_settings_write("settings", key).is_ok(), "{key}");
            for label in ["orb", "bubble", "ask"] {
                assert!(check_settings_write(label, key).is_err(), "{label} {key}");
            }
        }
        assert!(check_settings_write("settings", "models.roles").is_ok());
        assert!(check_settings_write("settings", "legba.denied_apps").is_err());
    }

    #[test]
    fn orb_writes_only_its_position_and_other_windows_nothing() {
        assert!(check_settings_write("orb", ORB_POSITION_KEY).is_ok());
        assert!(check_settings_write("orb", "models.roles").is_err());
        for label in ["bubble", "ask", ""] {
            assert!(
                check_settings_write(label, "models.roles").is_err(),
                "{label}"
            );
            assert!(
                check_settings_write(label, ORB_POSITION_KEY).is_err(),
                "{label}"
            );
        }
    }

    /// The calendar prompt text is the `prefs.calendar.usageDescription` of `fr.json`, verbatim.
    #[test]
    fn calendar_usage_description_matches_i18n() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let fr: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("../src/i18n/fr.json")).unwrap(),
        )
        .unwrap();
        let text = fr["prefs"]["calendar"]["usageDescription"]
            .as_str()
            .unwrap();
        let plist = std::fs::read_to_string(dir.join("Info.plist")).unwrap();
        for key in [
            "NSCalendarsFullAccessUsageDescription",
            "NSCalendarsUsageDescription",
        ] {
            let entry = format!("<key>{key}</key>\n  <string>{text}</string>");
            assert!(plist.contains(&entry), "{key}");
        }
    }

    /// The folder prompt texts are the `prefs.folders.usageDescription` of `fr.json`, verbatim.
    #[test]
    fn folder_usage_descriptions_match_i18n() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let fr: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("../src/i18n/fr.json")).unwrap(),
        )
        .unwrap();
        let text = fr["prefs"]["folders"]["usageDescription"].as_str().unwrap();
        let plist = std::fs::read_to_string(dir.join("Info.plist")).unwrap();
        for key in [
            "NSDesktopFolderUsageDescription",
            "NSDocumentsFolderUsageDescription",
            "NSDownloadsFolderUsageDescription",
            "NSFileProviderDomainUsageDescription",
        ] {
            let entry = format!("<key>{key}</key>\n  <string>{text}</string>");
            assert!(plist.contains(&entry), "{key}");
        }
    }

    #[test]
    fn screen_stop_only_from_the_bubble() {
        assert!(check_screen_stop_window("bubble").is_ok());
        for label in ["orb", "ask", "settings", "enroll", ""] {
            assert!(check_screen_stop_window(label).is_err(), "{label}");
        }
    }

    #[test]
    fn keys_and_permissions_from_settings_or_setup_only() {
        for label in ["settings", "setup"] {
            assert!(check_settings_or_setup_window(label).is_ok(), "{label}");
        }
        for label in ["orb", "bubble", "ask", "enroll", "memory", ""] {
            assert!(check_settings_or_setup_window(label).is_err(), "{label}");
        }
        // The rest of the settings window's commands stay there.
        assert!(check_settings_window("setup").is_err());
        assert!(check_settings_write("setup", "models.roles").is_err());
    }

    #[test]
    fn denied_apps_set_only_from_settings_window() {
        assert!(check_denied_apps_window("settings").is_ok());
        for label in ["orb", "bubble", "ask", "main", ""] {
            assert!(check_denied_apps_window(label).is_err(), "{label}");
        }
    }

    /// Fichiers de capacités : (fichier, fenêtres, permissions).
    fn capabilities() -> Vec<(PathBuf, Vec<String>, Vec<String>)> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let cap: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap())
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert!(
                cap.get("remote").is_none(),
                "{}: aucune origine distante",
                path.display()
            );
            let strings = |key: &str| -> Vec<String> {
                cap[key]
                    .as_array()
                    .unwrap_or_else(|| panic!("{}: pas de {key}", path.display()))
                    .iter()
                    .map(|p| {
                        p.as_str()
                            .unwrap_or_else(|| panic!("{}: {key} non textuel", path.display()))
                            .to_string()
                    })
                    .collect()
            };
            let (windows, perms) = (strings("windows"), strings("permissions"));
            out.push((path, windows, perms));
        }
        out
    }

    #[test]
    fn side_sign_written_only_by_the_calibration() {
        assert!(check_settings_write(agent::SETTINGS_LABEL, taps::SIDE_SIGN_KEY).is_err());
        assert!(check_settings_write(agent::SETTINGS_LABEL, "triggers.taps").is_ok());
    }

    #[test]
    fn module_methods_refused_from_non_settings_window() {
        // Only the settings window holds the module commands; every other window is refused.
        for (path, windows, perms) in capabilities() {
            let has = perms
                .iter()
                .any(|p| p.starts_with("allow-modules-") || p.starts_with("allow-module-"));
            assert_eq!(
                has,
                windows == [agent::SETTINGS_LABEL],
                "{}: {windows:?}",
                path.display()
            );
        }
        for label in [
            "bubble", "orb", "panel", "ask", "alerts", "memory", "enroll",
        ] {
            assert!(check_settings_window(label).is_err(), "{label}");
        }
        assert!(check_settings_window(agent::SETTINGS_LABEL).is_ok());
    }

    /// Commandes déclarées dans `build.rs` (liste `COMMANDS`).
    fn declared_commands() -> Vec<String> {
        let build = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("build.rs"))
            .unwrap();
        let start = build.find("COMMANDS: &[&str] = &[").unwrap();
        let end = start + build[start..].find("];").unwrap();
        build[start..end]
            .split('"')
            .skip(1)
            .step_by(2)
            .map(String::from)
            .collect()
    }

    /// Chaque fenêtre ne reçoit que ce qu'elle utilise : jamais d'ensemble par défaut, jamais
    /// d'émission d'événements depuis l'interface, une fenêtre par fichier ; seule la fenêtre
    /// d'enrôlement peut enregistrer une empreinte et seuls les réglages en modifient.
    #[test]
    fn capabilities_grant_each_window_only_what_it_uses() {
        let listen = ["core:event:allow-listen", "core:event:allow-unlisten"];
        let drag = "core:window:allow-start-dragging";
        let cmds = |names: &[&str]| -> Vec<String> {
            names
                .iter()
                .map(|n| format!("allow-{}", n.replace('_', "-")))
                .collect()
        };
        let with = |base: &[&str], names: &[&str]| -> Vec<String> {
            let mut v: Vec<String> = base.iter().map(|s| s.to_string()).collect();
            v.extend(cmds(names));
            // Every window reads the accessibility display preferences before its first paint.
            v.extend(cmds(&["a11y_prefs"]));
            v
        };
        let expected: std::collections::HashMap<&str, Vec<String>> = [
            (
                "orb",
                with(
                    &[
                        listen[0],
                        listen[1],
                        drag,
                        "core:menu:allow-new",
                        "core:menu:allow-popup",
                    ],
                    &[
                        "brain_status",
                        "settings_get",
                        "settings_set",
                        "orb_place",
                        "orb_position",
                        "orb_watch",
                        "settings_open",
                        "panel_toggle",
                        "daily_badge",
                        "memory_open",
                        "graph_open",
                        "orb_crown",
                        "orb_hit",
                        "orb_listen",
                        "orb_state_report",
                        "meeting_start",
                        "meeting_stop",
                        "meeting_status",
                    ],
                ),
            ),
            ("ask", with(&listen, &["agent_ask", "ask_hide"])),
            ("band", with(&listen, &["band_fit", "band_action"])),
            (
                "panel",
                with(
                    &listen,
                    &[
                        "panel_toggle",
                        "panel_snapshot",
                        "reminders_list",
                        "reminder_create",
                        "reminder_act",
                        "task_add",
                        "task_update",
                        "task_remove",
                        "recap_get",
                        "recap_feedback",
                        "automations_list",
                        "automation_act",
                        "dnd_set",
                        "settings_open",
                        "meetings_open",
                    ],
                ),
            ),
            (
                crate::meeting::MEETINGS_LABEL,
                with(
                    &listen,
                    &[
                        "meetings_open",
                        "meetings_list",
                        "meetings_get",
                        "meetings_rename_speaker",
                        "meetings_delete",
                        "meetings_markdown",
                        "meetings_add_tasks",
                        "meetings_waiting",
                        "meeting_waiting_act",
                        "settings_open",
                    ],
                ),
            ),
            (
                "alerts",
                with(
                    &listen,
                    &[
                        "reminder_act",
                        "automation_act",
                        "notice_mute",
                        "panel_toggle",
                        "alerts_fit",
                    ],
                ),
            ),
            (
                "bubble",
                with(
                    &listen,
                    &[
                        "brain_status",
                        "settings_get",
                        "agent_confirm",
                        "agent_cancel",
                        "agent_undo",
                        "bubble_show",
                        "bubble_hide",
                        "screen_stop",
                        "screen_fill_answer",
                        "settings_open",
                        "send_grant_answer",
                    ],
                ),
            ),
            (
                "settings",
                with(
                    &[listen[0], listen[1], drag],
                    &[
                        "settings_get",
                        "settings_set",
                        "set_autostart",
                        "provider_key_set",
                        "provider_key_delete",
                        "provider_keys_status",
                        "agent_shortcut_set",
                        "hotkeys_status",
                        "zone_shortcut_set",
                        "taps_calibrate",
                        "taps_calibrate_side",
                        "taps_hardware",
                        "agent_ask",
                        "automations_list",
                        "automation_act",
                        "models_status",
                        "models_catalog",
                        "models_openrouter_catalog",
                        "models_local_library",
                        "models_local_download",
                        "models_local_cancel",
                        "models_local_delete",
                        "voice_pack_status",
                        "voice_pack_download",
                        "voice_pack_cancel",
                        "stt_list",
                        "stt_download",
                        "stt_cancel",
                        "stt_delete",
                        "stt_choose",
                        "dictation_stats",
                        "usage_summary",
                        "denied_apps_set",
                        "denied_apps_get",
                        "custom_providers_set",
                        "custom_providers_get",
                        "custom_provider_key_set",
                        "custom_provider_key_delete",
                        "custom_provider_keys_status",
                        "dashscope_endpoint_set",
                        "dashscope_endpoint_get",
                        "calendar_request_access",
                        "calendar_status",
                        "folder_pick",
                        "dnd_set",
                        "screen_permissions",
                        "screen_request_permission",
                        "screen_open_settings",
                        "denied_sites_get",
                        "denied_sites_set",
                        "credential_set",
                        "credential_delete",
                        "credentials_list",
                        "module_register",
                        "module_secret_set",
                        "module_secret_status",
                        "module_unregister",
                        "oauth_begin",
                        "modules_list",
                        "modules_discover",
                        "modules_install",
                        "modules_update",
                        "modules_remove",
                        "modules_log",
                        "modules_review_pins",
                        "oauth_sign_out",
                        "oauth_status",
                        "app_relaunch",
                        "send_grants_list",
                        "send_grant_revoke",
                        "voice_status",
                        "voice_list_voices",
                        "voice_set_voice",
                        "voice_set_earcons",
                        "voice_say",
                        "voice_retry_mic",
                        "voice_set_ptt_shortcut",
                        "voice_open_enroll",
                        "voice_open_mic_settings",
                        "activity_set_enabled",
                        "activity_filter_get",
                        "activity_filter_set",
                        "memory_open",
                        "memory_stats",
                        "memory_lock_set",
                        "setup_open",
                        "updates_status",
                        "updates_check",
                        "updates_install",
                    ],
                ),
            ),
            (
                "memory",
                with(
                    &listen,
                    &[
                        "memory_open",
                        "memory_search",
                        "memory_list",
                        "memory_get",
                        "memory_update",
                        "memory_forget",
                        "memory_pin",
                        "memory_merges",
                        "memory_merge",
                        "memory_graph",
                        "memory_stats",
                        "memory_screen_time",
                        "memory_audit_list",
                        "memory_audit_verify",
                        "memory_export",
                        "settings_open",
                        "graph_open",
                        "memory_keepalive",
                    ],
                ),
            ),
            (
                "graph",
                with(
                    &[listen[0], listen[1], "core:window:allow-close", drag],
                    &[
                        "memory_search",
                        "memory_list",
                        "memory_get",
                        "memory_update",
                        "memory_forget",
                        "memory_pin",
                        "memory_merges",
                        "memory_merge",
                        "memory_graph",
                        "memory_stats",
                        "memory_keepalive",
                        "graph_keepout",
                        "graph_focus_take",
                        "graph_open",
                        "agent_ask_about",
                    ],
                ),
            ),
            ("setup", setup::capability_permissions()),
            (
                zone::OVERLAY_LABEL,
                with(
                    &[listen[0], listen[1]],
                    &["zone_overlay_commit", "zone_overlay_cancel"],
                ),
            ),
            (
                zone::EDITOR_LABEL,
                with(
                    &[listen[0], listen[1], "core:window:allow-close", drag],
                    &["zone_editor_state", "zone_act", "zone_ask"],
                ),
            ),
            (
                "whatsnew",
                with(
                    &[listen[0], listen[1], "core:window:allow-close", drag],
                    &[],
                ),
            ),
            (
                "enroll",
                with(
                    &[listen[0], listen[1], "core:window:allow-close"],
                    &[
                        "voice_enroll_start",
                        "voice_enroll_finish",
                        "voice_enroll_cancel",
                        "voice_enroll_done_reading",
                        "voice_open_mic_settings",
                    ],
                ),
            ),
        ]
        .into_iter()
        .collect();

        let mut seen = std::collections::HashMap::new();
        for (path, windows, perms) in capabilities() {
            for p in &perms {
                assert!(
                    !p.ends_with(":default") && p != "core:default",
                    "{}: {p}",
                    path.display()
                );
                assert!(!p.contains("allow-emit"), "{}: {p}", path.display());
            }
            if perms.iter().any(|p| p.starts_with("allow-voice-enroll-")) {
                // The setup window enrolls only before setup is completed (`setup::check_enroll_window`).
                assert!(
                    windows == [voice::ENROLL_WINDOW] || windows == [agent::SETUP_LABEL],
                    "commandes d'enrôlement hors de sa fenêtre"
                );
            }
            for w in windows {
                assert!(
                    seen.insert(w.clone(), perms.clone()).is_none(),
                    "{w} dans deux fichiers"
                );
            }
        }
        assert_eq!(seen.len(), expected.len(), "{seen:?}");
        for (w, want) in &expected {
            let mut got = seen[*w].clone();
            got.sort();
            let mut want = want.clone();
            want.sort();
            assert_eq!(got, want, "{w}");
        }

        // Chaque commande déclarée est accordée à au moins une fenêtre, et seules des commandes
        // déclarées sont accordées.
        let declared: Vec<String> = cmds(
            &declared_commands()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
        );
        let granted: std::collections::HashSet<&String> = seen
            .values()
            .flatten()
            .filter(|p| p.starts_with("allow-"))
            .collect();
        for d in &declared {
            assert!(granted.contains(d), "{d} accordée à aucune fenêtre");
        }
        for g in granted {
            assert!(declared.contains(g), "{g} non déclarée dans build.rs");
        }
    }

    #[test]
    fn dev_builds_use_separate_data_and_keychain_names() {
        // Les tests tournent en debug : jamais les noms de production.
        assert_eq!(DB_FILE, "ifa-dev.db");
        assert_eq!(KEYCHAIN_SERVICE, "ifa-dev");
    }
}
