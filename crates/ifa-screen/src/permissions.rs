//! Autorisations : lecture d'état (sans invite) et requêtes (avec invite).

use crate::types::{Permission, PermissionStatus};

/// Lit l'état des autorisations. Ne doit **jamais** afficher d'invite :
/// sur macOS, seulement `CGPreflightScreenCaptureAccess()` et
/// `AXIsProcessTrusted()`.
pub trait PermissionProbe: Send + Sync {
    fn status(&self) -> PermissionStatus;
}

/// Demande une autorisation. Affiche une invite système ou ouvre les
/// Réglages : à n'appeler qu'en réponse à un clic de l'utilisateur, jamais
/// depuis un test automatisé ni pendant une session.
pub trait PermissionRequester: Send + Sync {
    /// Déclenche l'invite système de `p` (une seule fois par app sur macOS).
    fn request(&self, p: Permission);
    /// Ouvre le volet des Réglages Système qui accorde `p`.
    fn open_settings(&self, p: Permission);
}
