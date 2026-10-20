use std::path::PathBuf;

/// Erreurs de la chaîne vocale.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VoiceError {
    #[error("modèle introuvable : {0}")]
    ModelMissing(PathBuf),
    #[error("erreur ONNX Runtime : {0}")]
    Onnx(String),
    #[error("erreur audio : {0}")]
    Audio(String),
    #[error("erreur de reconnaissance vocale : {0}")]
    Stt(String),
    #[error("erreur de synthèse vocale : {0}")]
    Synth(String),
    #[error("aucune empreinte vocale enregistrée")]
    NotEnrolled,
}
