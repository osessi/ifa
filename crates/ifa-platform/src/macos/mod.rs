//! Implémentations macOS. Aucun Apple Event n'est envoyé hors des commandes de médias (que
//! l'agent ne lance qu'à la demande de l'utilisateur) ; le volume passe par les Standard
//! Additions d'`osascript` lui-même.

mod a11y;
mod activity;
mod apps;
mod biometric;
mod calendar;
mod folders;
mod hardware;
mod open_policy;
pub mod request;
mod signals;
mod system;
mod vitals;

pub use a11y::MacA11y;
pub use activity::MacActivity;
pub use apps::{AppCatalog, InstalledApps};
pub use biometric::MacBiometric;
pub use calendar::MacCalendar;
pub use folders::MacFolderWatcher;
pub use hardware::{hardware_from_raw, MacHardware, RawSysctl};
pub use open_policy::{
    signature_requirement, CodeSignatures, DefaultHandler, FileHeaders, HandlerResolver,
    HeaderReader, LaunchServicesHandlers, SignatureVerifier, SAFE_HANDLERS,
};
pub use signals::MacSignals;
pub use system::{check_trash_target, check_user_item, MacSystem};
pub use vitals::MacVitals;
