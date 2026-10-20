//! Cœur de bureau d'Ifa : lance et supervise le cerveau, relaie les réglages vers l'interface.

pub mod brain;
pub mod voice;
pub mod window;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use brain::{BrainInit, BrainStatus, CommandSpec, InitError, InitFn, Supervisor, SupervisorConfig};
use ifa_vault::{get_or_create_db_key, key_to_hex, KeyringVault};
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

/// Paramètres de `brain.init` : la clé vient du coffre système, elle n'est créée qu'au premier lancement.
fn db_init(db_path: PathBuf) -> InitFn {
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
    key: String,
    value: Value,
) -> Result<(), String> {
    supervisor
        .call("settings.set", json!({ "key": key, "value": value }))
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        // En premier : une seconde instance ne doit rien démarrer (ni coffre, ni cerveau).
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("orb") {
                let _ = window.set_focus();
            }
        }))
        .plugin(
            tauri_plugin_log::Builder::new()
                .level(log::LevelFilter::Info)
                .build(),
        )
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(voice_cmd::shortcut_plugin())
        .setup(|app| {
            let handle = app.handle().clone();
            let data_dir = app.path().app_data_dir()?;
            let db_path = data_dir.join(DB_FILE);
            let cmd = brain_command(&handle)?;
            let config = SupervisorConfig {
                init: Some(db_init(db_path)),
                inbound: Some(Arc::new(voice_cmd::VoiceInbound(handle.clone()))),
                ..SupervisorConfig::default()
            };
            // Supervisor::spawn a besoin du runtime tokio de Tauri.
            let autostart_synced = Arc::new(AtomicBool::new(false));
            let supervisor = tauri::async_runtime::block_on(async move {
                Supervisor::spawn(cmd, config, move |status| {
                    log::info!("brain-status {status:?}");
                    let _ = handle.emit("brain-status", &status);
                    // Une seule fois, au premier état prêt (pas à chaque redémarrage du cerveau).
                    if matches!(status, BrainStatus::Ready)
                        && !autostart_synced.swap(true, Ordering::SeqCst)
                    {
                        tauri::async_runtime::spawn(sync_autostart(handle.clone()));
                        tauri::async_runtime::spawn(voice_cmd::apply_voice_settings(
                            handle.clone(),
                        ));
                    }
                })
            });
            app.manage(supervisor);

            // Voix : modèles dans <données de l'app>/models ; ONNX Runtime dans Frameworks/
            // du bundle, sinon à côté des modèles (développement).
            let frameworks = std::env::current_exe()
                .ok()
                .and_then(|exe| Some(exe.parent()?.parent()?.join("Frameworks")));
            let backend =
                SystemBackend::new(voice::models_dir(&data_dir), frameworks, KEYCHAIN_SERVICE);
            let hub = voice_cmd::create_hub(app.handle(), Arc::new(backend));
            app.manage(hub.clone());
            app.manage(voice_cmd::PttShortcut::default());
            hub.start();
            voice_cmd::register_default_shortcut(app.handle());

            app.manage(window::OrbPlaced::default());
            window::show_orb_after(app.handle(), Duration::from_secs(3));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            brain_status,
            settings_get,
            settings_set,
            set_autostart,
            window::orb_place,
            voice_cmd::voice_status,
            voice_cmd::voice_enroll_start,
            voice_cmd::voice_enroll_finish,
            voice_cmd::voice_enroll_cancel,
            voice_cmd::voice_say,
            voice_cmd::voice_list_voices,
            voice_cmd::voice_set_voice,
            voice_cmd::voice_retry_mic,
            voice_cmd::voice_set_ptt_shortcut,
            voice_cmd::voice_open_settings,
            voice_cmd::voice_open_enroll,
            voice_cmd::voice_open_mic_settings
        ])
        // Fermer la fenêtre d'enrôlement l'annule (la voix repart avec l'ancienne empreinte).
        .on_window_event(|window, event| {
            if window.label() == voice::ENROLL_WINDOW && matches!(event, WindowEvent::Destroyed) {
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

    /// Permissions accordées par chaque fichier de capacités, par fenêtre.
    fn capabilities() -> Vec<(Vec<String>, Vec<String>)> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let strings = |key: &str| -> Vec<String> {
                v[key]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_str().unwrap().to_string())
                    .collect()
            };
            out.push((strings("windows"), strings("permissions")));
        }
        out
    }

    fn granted(window: &str) -> Vec<String> {
        let mut perms: Vec<String> = capabilities()
            .into_iter()
            .filter(|(windows, _)| windows.iter().any(|w| w == window))
            .flat_map(|(_, perms)| perms)
            .filter(|p| p.starts_with("allow-"))
            .collect();
        perms.sort();
        perms
    }

    /// Chaque fenêtre ne reçoit que ses commandes ; seule la fenêtre d'enrôlement peut
    /// enregistrer une empreinte.
    #[test]
    fn each_window_gets_only_its_commands() {
        let sorted = |v: &[&str]| {
            let mut v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
            v.sort();
            v
        };
        assert_eq!(
            granted("orb"),
            sorted(&[
                "allow-brain-status",
                "allow-settings-get",
                "allow-settings-set",
                "allow-set-autostart",
                "allow-orb-place",
                "allow-voice-open-settings",
            ])
        );
        assert_eq!(
            granted("settings"),
            sorted(&[
                "allow-settings-get",
                "allow-settings-set",
                "allow-voice-status",
                "allow-voice-list-voices",
                "allow-voice-set-voice",
                "allow-voice-say",
                "allow-voice-retry-mic",
                "allow-voice-set-ptt-shortcut",
                "allow-voice-open-enroll",
                "allow-voice-open-mic-settings",
            ])
        );
        assert_eq!(
            granted("enroll"),
            sorted(&[
                "allow-voice-enroll-start",
                "allow-voice-enroll-finish",
                "allow-voice-enroll-cancel",
                "allow-voice-open-mic-settings",
            ])
        );
        for (windows, perms) in capabilities() {
            if perms.iter().any(|p| p.starts_with("allow-voice-enroll-")) {
                assert_eq!(
                    windows,
                    ["enroll"],
                    "commandes d'enrôlement hors de sa fenêtre"
                );
            }
        }
    }

    #[test]
    fn dev_builds_use_separate_data_and_keychain_names() {
        // Les tests tournent en debug : jamais les noms de production.
        assert_eq!(DB_FILE, "ifa-dev.db");
        assert_eq!(KEYCHAIN_SERVICE, "ifa-dev");
    }
}
