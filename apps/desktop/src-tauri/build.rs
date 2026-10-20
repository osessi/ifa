/// Commandes de l'app : déclarées pour que chaque fenêtre ne reçoive que celles que ses
/// capacités lui accordent (`capabilities/`).
const COMMANDS: &[&str] = &[
    "brain_status",
    "settings_get",
    "settings_set",
    "set_autostart",
    "orb_place",
    "voice_status",
    "voice_enroll_start",
    "voice_enroll_finish",
    "voice_enroll_cancel",
    "voice_say",
    "voice_list_voices",
    "voice_set_voice",
    "voice_retry_mic",
    "voice_set_ptt_shortcut",
    "voice_open_settings",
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
