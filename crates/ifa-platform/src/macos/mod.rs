//! Implémentations macOS. Aucun Apple Event n'est envoyé hors des commandes de médias (que
//! l'agent ne lance qu'à la demande de l'utilisateur) ; le volume passe par les Standard
//! Additions d'`osascript` lui-même.

mod biometric;
mod hardware;
mod system;

pub use biometric::MacBiometric;
pub use hardware::{hardware_from_raw, MacHardware, RawSysctl};
pub use system::{
    check_trash_target, check_user_item, HandlerResolver, LaunchServicesHandlers, MacSystem,
    SAFE_HANDLERS,
};
