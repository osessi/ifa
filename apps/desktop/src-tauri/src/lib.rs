//! Cœur de bureau d'Ifa : lance et supervise le cerveau, relaie les réglages vers l'interface.

pub mod approvals;
pub mod brain;
pub mod core_api;
pub mod protected;
pub mod window;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use brain::{BrainInit, BrainStatus, CommandSpec, InitError, InitFn, Supervisor, SupervisorConfig};
use ifa_vault::{get_or_create_db_key, key_to_hex, KeyringVault, Vault};
use serde_json::{json, Value};
use tauri::{Emitter, Manager, RunEvent, State};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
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
    supervisor: State<'_, Supervisor>,
    core: State<'_, Arc<core_api::CoreApi>>,
    key: String,
    value: Value,
) -> Result<(), String> {
    supervisor
        .call(
            "settings.set",
            json!({ "key": key, "value": value.clone() }),
        )
        .await
        .map_err(|e| e.to_string())?;
    // Le cœur tient sa propre copie de la liste des applications interdites.
    if key == DENIED_APPS_KEY {
        core.set_denied_apps(string_list(&value));
    }
    Ok(())
}

/// Réglage des applications interdites (identifiants de bundle), revérifié par le cœur.
const DENIED_APPS_KEY: &str = "legba.denied_apps";

fn string_list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// À chaque démarrage du cerveau : relit la liste des applications interdites.
async fn sync_denied_apps(app: tauri::AppHandle) {
    let supervisor = app.state::<Supervisor>();
    match supervisor
        .call("settings.get", json!({ "key": DENIED_APPS_KEY }))
        .await
    {
        Ok(result) => app
            .state::<Arc<core_api::CoreApi>>()
            .set_denied_apps(string_list(result.get("value").unwrap_or(&Value::Null))),
        Err(e) => log::error!("lecture des applications interdites impossible : {e}"),
    }
}

/// Fenêtre autorisée à répondre aux demandes de confirmation.
const CONFIRM_WINDOW_LABEL: &str = "orb";

/// Clic sur la bulle : seul le cœur émet le jeton d'approbation, puis le transmet au cerveau.
#[tauri::command]
async fn confirm_answer(
    window: tauri::Window,
    core: State<'_, Arc<core_api::CoreApi>>,
    supervisor: State<'_, Supervisor>,
    request_id: String,
    approved: bool,
) -> Result<bool, String> {
    if window.label() != CONFIRM_WINDOW_LABEL {
        return Err("fenêtre non autorisée".into());
    }
    let params = core.answer_confirm(&request_id, approved)?;
    let result = supervisor
        .call("agent.confirm", params)
        .await
        .map_err(|e| e.to_string())?;
    Ok(result.get("ok").and_then(Value::as_bool).unwrap_or(false))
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
    supervisor: State<'_, Supervisor>,
    enabled: bool,
) -> Result<(), String> {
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

/// Après `set`/`delete` : le cerveau invalide son cache (le message ne porte que le nom).
async fn notify_secret_changed(supervisor: &Supervisor, entry: String) {
    supervisor
        .notify("secrets.changed", json!({ "name": entry }))
        .await;
}

#[tauri::command]
async fn provider_key_set(
    vault: State<'_, SharedVault>,
    supervisor: State<'_, Supervisor>,
    provider: String,
    // Effacée à la libération. Tauri ne journalise pas les arguments d'IPC (fonction `tracing`
    // désactivée ; même activée, la trace ne porte que le nom de la commande).
    key: Zeroizing<String>,
) -> Result<(), String> {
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
    vault: State<'_, SharedVault>,
    supervisor: State<'_, Supervisor>,
    provider: String,
) -> Result<(), String> {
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        // En premier : une seconde instance ne doit rien démarrer (ni coffre, ni cerveau).
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("orb") {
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
        .setup(|app| {
            let handle = app.handle().clone();
            let data_dir = app.path().app_data_dir()?;
            let db_path = data_dir.join(DB_FILE);
            let models_dir = data_dir.join(MODELS_DIR);
            let hardware: Arc<dyn ifa_platform::HardwareProbe> =
                Arc::from(ifa_platform::default_hardware());
            let cmd = brain_command(&handle)?;
            let vault: Arc<dyn Vault> = Arc::new(KeyringVault::with_service(KEYCHAIN_SERVICE));
            let core = Arc::new(core_api::CoreApi::with_platform(
                vault.clone(),
                Arc::from(ifa_platform::default_system()),
                Arc::from(ifa_platform::default_biometric()),
                hardware.clone(),
            ));
            {
                let handle = handle.clone();
                core.set_ui_sink(Box::new(move |ev| {
                    let _ = handle.emit("agent-event", ev);
                }));
            }
            let config = SupervisorConfig {
                init: Some(db_init(db_path, models_dir, hardware)),
                inbound: Some(core.clone()),
                ..SupervisorConfig::default()
            };
            app.manage(SharedVault(vault));
            app.manage(core);
            // Supervisor::spawn a besoin du runtime tokio de Tauri.
            let autostart_synced = Arc::new(AtomicBool::new(false));
            let supervisor = tauri::async_runtime::block_on(async move {
                Supervisor::spawn(cmd, config, move |status| {
                    log::info!("brain-status {status:?}");
                    let _ = handle.emit("brain-status", &status);
                    if matches!(status, BrainStatus::Ready) {
                        tauri::async_runtime::spawn(sync_denied_apps(handle.clone()));
                    }
                    // Une seule fois, au premier état prêt (pas à chaque redémarrage du cerveau).
                    if matches!(status, BrainStatus::Ready)
                        && !autostart_synced.swap(true, Ordering::SeqCst)
                    {
                        tauri::async_runtime::spawn(sync_autostart(handle.clone()));
                    }
                })
            });
            app.manage(supervisor);
            app.manage(window::OrbPlaced::default());
            window::show_orb_after(app.handle(), Duration::from_secs(3));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            brain_status,
            settings_get,
            settings_set,
            set_autostart,
            provider_key_set,
            provider_key_delete,
            provider_keys_status,
            confirm_answer,
            window::orb_place
        ])
        .build(tauri::generate_context!())
        .expect("échec du démarrage de l'application");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            if let Some(supervisor) = app.try_state::<Supervisor>() {
                tauri::async_runtime::block_on(async {
                    let _ =
                        tokio::time::timeout(Duration::from_secs(5), supervisor.shutdown()).await;
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autostart_defaults_to_true_on_first_launch() {
        assert!(resolve_autostart(None));
    }

    #[test]
    fn autostart_respects_stored_choice() {
        assert!(!resolve_autostart(Some(false)));
        assert!(resolve_autostart(Some(true)));
    }

    #[test]
    fn denied_apps_setting_is_a_string_list() {
        assert_eq!(
            string_list(&json!(["com.apple.Terminal", 3, "com.x"])),
            vec!["com.apple.Terminal".to_string(), "com.x".to_string()]
        );
        assert!(string_list(&json!("pas une liste")).is_empty());
    }

    #[test]
    fn dev_builds_use_separate_data_and_keychain_names() {
        // Les tests tournent en debug : jamais les noms de production.
        assert_eq!(DB_FILE, "ifa-dev.db");
        assert_eq!(KEYCHAIN_SERVICE, "ifa-dev");
    }
}
