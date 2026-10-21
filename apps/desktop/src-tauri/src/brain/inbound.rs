//! Requêtes et notifications que le cerveau envoie au cœur (cerveau → cœur).

use async_trait::async_trait;
use serde_json::Value;

/// Erreur renvoyée au cerveau en réponse à une requête entrante.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundError {
    pub code: i64,
    pub message: String,
}

impl InboundError {
    pub fn method_not_found() -> Self {
        Self {
            code: -32601,
            message: "Method not found".into(),
        }
    }

    pub fn internal() -> Self {
        Self {
            code: -32603,
            message: "Internal error".into(),
        }
    }
}

/// Traite ce que le cerveau demande au cœur. Chaque requête tourne dans sa propre tâche : un
/// traitement lent ne bloque ni les appels vers le cerveau ni les autres requêtes entrantes.
/// Les journaux ne contiennent jamais les paramètres (ils peuvent porter des secrets).
#[async_trait]
pub trait InboundHandler: Send + Sync {
    async fn request(&self, method: &str, params: Value) -> Result<Value, InboundError>;
    /// Notification du cerveau (`agent.event`, `models.local.progress`, `voice.reply`…). Appelée
    /// depuis la tâche de lecture du client : ne doit pas bloquer.
    fn notify(&self, method: &str, params: Value);
}
