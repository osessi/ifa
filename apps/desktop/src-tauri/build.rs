/// Commandes de l'app : déclarées pour que chaque fenêtre ne reçoive que celles que ses
/// capacités lui accordent (`capabilities/`). Une commande absente de cette liste est refusée
/// à toutes les fenêtres.
const COMMANDS: &[&str] = &[
    "brain_status",
    "settings_get",
    "settings_set",
    "set_autostart",
    "provider_key_set",
    "provider_key_delete",
    "provider_keys_status",
    "agent_ask",
    "agent_confirm",
    "agent_cancel",
    "agent_undo",
    "agent_shortcut_set",
    "models_status",
    "models_catalog",
    "models_local_library",
    "models_local_download",
    "models_local_cancel",
    "models_local_delete",
    "usage_summary",
    "ask_hide",
    "bubble_show",
    "bubble_hide",
    "settings_open",
    "denied_apps_set",
    "denied_apps_get",
    "custom_providers_set",
    "custom_providers_get",
    "custom_provider_key_set",
    "custom_provider_key_delete",
    "custom_provider_keys_status",
    "dashscope_endpoint_set",
    "dashscope_endpoint_get",
    "screen_permissions",
    "screen_request_permission",
    "screen_open_settings",
    "denied_sites_get",
    "denied_sites_set",
    "screen_stop",
    "orb_place",
    "orb_position",
    "voice_status",
    "voice_enroll_start",
    "voice_enroll_finish",
    "voice_enroll_cancel",
    "voice_say",
    "voice_list_voices",
    "voice_set_voice",
    "voice_retry_mic",
    "voice_set_ptt_shortcut",
    "voice_open_enroll",
    "voice_open_mic_settings",
];

fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("échec de la préparation de la compilation Tauri");
}
