//! Seul fichier autorisé à appeler les API qui affichent une invite
//! d'autorisation (vérifié par `tests/no_prompt_guard.rs`). Appelé
//! uniquement en réponse à un clic de l'utilisateur.

use objc2_app_kit::NSWorkspace;
use objc2_application_services::{kAXTrustedCheckOptionPrompt, AXIsProcessTrustedWithOptions};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFString};
use objc2_core_graphics::CGRequestScreenCaptureAccess;
use objc2_foundation::{NSString, NSURL};

use crate::permissions::PermissionRequester;
use crate::types::Permission;

const SETTINGS_SCREEN_CAPTURE: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
const SETTINGS_ACCESSIBILITY: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

#[derive(Debug)]
pub(crate) struct MacRequester {
    // Interdit la construction par littéral hors de ce module.
    _private: (),
}

impl MacRequester {
    /// Réservé à la fonction de requête par défaut de la crate.
    pub(crate) fn new() -> Self {
        Self { _private: () }
    }
}

impl PermissionRequester for MacRequester {
    fn request(&self, p: Permission) {
        match p {
            Permission::ScreenRecording => {
                CGRequestScreenCaptureAccess();
            }
            Permission::Accessibility => {
                let key: &CFString = unsafe { kAXTrustedCheckOptionPrompt };
                let options = CFDictionary::<CFString, CFBoolean>::from_slices(
                    &[key],
                    &[CFBoolean::new(true)],
                );
                unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) };
            }
        }
    }

    fn open_settings(&self, p: Permission) {
        let url = match p {
            Permission::ScreenRecording => SETTINGS_SCREEN_CAPTURE,
            Permission::Accessibility => SETTINGS_ACCESSIBILITY,
        };
        let opened = NSURL::URLWithString(&NSString::from_str(url))
            .is_some_and(|ns_url| NSWorkspace::sharedWorkspace().openURL(&ns_url));
        if !opened {
            log::warn!("ouverture des Réglages Système impossible : {url}");
        }
    }
}
