//! Textes français dont le cœur a besoin (salut, phrases d'enrôlement, titres de fenêtres,
//! raison de l'authentification). Tous viennent de `apps/desktop/src/i18n/fr.json`, la seule
//! source des textes de l'interface.

use serde::Deserialize;

use super::enroll::Phrase;

pub(crate) const FR_JSON: &str = include_str!("../../../src/i18n/fr.json");

#[derive(Deserialize)]
pub(crate) struct FrVoice {
    pub greeting: String,
    #[serde(rename = "impostorPhrases")]
    pub impostor_phrases: Vec<String>,
    pub enroll: FrEnroll,
    pub windows: FrWindows,
    /// Raison affichée par la fenêtre Touch ID / mot de passe avant de remplacer l'empreinte.
    #[serde(rename = "reenrollReason")]
    pub reenroll_reason: String,
}

#[derive(Deserialize)]
pub(crate) struct FrEnroll {
    pub phrases: Vec<Phrase>,
}

#[derive(Deserialize)]
pub(crate) struct FrWindows {
    pub settings: String,
    pub enroll: String,
}

#[derive(Deserialize)]
struct Fr {
    voice: FrVoice,
}

pub(crate) fn fr() -> &'static FrVoice {
    static FR: std::sync::OnceLock<FrVoice> = std::sync::OnceLock::new();
    FR.get_or_init(|| {
        serde_json::from_str::<Fr>(FR_JSON)
            .expect("fr.json : section voice valide")
            .voice
    })
}

/// Salut du démarrage (spec §11).
pub fn greeting_text() -> &'static str {
    &fr().greeting
}

/// Titre de la fenêtre des réglages de la voix.
pub fn settings_window_title() -> &'static str {
    &fr().windows.settings
}

/// Titre de la fenêtre d'enrôlement.
pub fn enroll_window_title() -> &'static str {
    &fr().windows.enroll
}

/// Raison donnée au propriétaire qui remplace son empreinte (Touch ID ou mot de passe).
pub fn reenroll_reason() -> &'static str {
    &fr().reenroll_reason
}
