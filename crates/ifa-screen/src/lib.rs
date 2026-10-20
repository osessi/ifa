//! Contrôle de la machine (étape 4) : écran, accessibilité, entrées et
//! autorisations. Le code propre à un OS vit derrière des traits ; les
//! implémentations réelles ne sont construites que par les fonctions
//! `default_*()`. Aucune fonction de lecture n'affiche d'invite.

mod geometry;
mod permissions;
mod types;
mod unsupported;

#[cfg(any(test, feature = "fakes"))]
pub mod fakes;

#[cfg(target_os = "macos")]
mod macos;

pub use geometry::{fit, DisplayLayout, DisplaySource, ImageSpace, MAX_IMAGE_LONG_EDGE};
pub use permissions::{PermissionProbe, PermissionRequester};
pub use types::{
    AppInfo, DisplayInfo, Permission, PermissionState, PermissionStatus, Point, PrivacyReason, Rect,
};
pub use unsupported::{UnsupportedDisplays, UnsupportedPermissions, UnsupportedRequester};

/// Erreurs du contrôle de la machine. Messages rédigés par le cœur, en
/// français ; ils ne contiennent jamais de secret.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ScreenError {
    #[error("le contrôle de la machine n'est pas encore disponible sur ce système")]
    Unsupported,
    #[error("autorisation manquante : {}", .0.label_fr())]
    PermissionMissing(Permission),
    #[error("refusé pour la confidentialité : {}", .0.label_fr())]
    PrivacyRefused(PrivacyReason),
    #[error("l'écran a changé depuis la dernière observation")]
    StaleSnapshot,
    #[error("élément inconnu : {0}")]
    UnknownElement(u32),
    #[error("champ secret : Ifa ne le lit ni ne le remplit à la place de l'utilisateur")]
    SecureField,
    #[error("action refusée : la cible est une fenêtre d'Ifa")]
    IfaWindowTarget,
    #[error("position hors de l'écran")]
    OutOfBounds,
    #[error("interrompu par l'utilisateur")]
    Interrupted,
    #[error("délai dépassé")]
    Timeout,
    #[error("entrée invalide : {0}")]
    InvalidInput(String),
    #[error("échec : {0}")]
    Failed(String),
}

pub type Result<T> = std::result::Result<T, ScreenError>;

/// Lecteur d'état des autorisations du système courant (sans invite).
pub fn default_permissions() -> Box<dyn PermissionProbe> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::permissions::MacPermissions)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(UnsupportedPermissions)
    }
}

/// Requêtes d'autorisation du système courant. Affiche des invites : à
/// n'appeler qu'en réponse à un clic de l'utilisateur.
pub fn default_requester() -> Box<dyn PermissionRequester> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::request::MacRequester::new())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(UnsupportedRequester)
    }
}

/// Configuration des écrans du système courant (aucune autorisation requise).
pub fn default_displays() -> Box<dyn DisplaySource> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::displays::MacDisplays)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(UnsupportedDisplays)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_missing_names_the_permission() {
        assert_eq!(
            ScreenError::PermissionMissing(Permission::ScreenRecording).to_string(),
            "autorisation manquante : Enregistrement de l'écran"
        );
    }

    #[test]
    fn privacy_refused_is_french() {
        assert_eq!(
            ScreenError::PrivacyRefused(PrivacyReason::DeniedApp).to_string(),
            "refusé pour la confidentialité : application interdite"
        );
    }
}
