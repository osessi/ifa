//! Requêtes et notifications que le cerveau envoie au cœur (cerveau → cœur).

use async_trait::async_trait;
use serde_json::Value;

/// Erreur renvoyée au cerveau en réponse à une requête entrante.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundError {
    pub code: i64,
    pub message: String,
    /// JSON-RPC `error.data` (for example the missing permission of a screen action).
    pub data: Option<Value>,
}

impl InboundError {
    /// Error without `data`.
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn method_not_found() -> Self {
        Self::new(-32601, "Method not found")
    }

    pub fn internal() -> Self {
        Self::new(-32603, "Internal error")
    }

    /// The `error` object of a JSON-RPC response.
    pub fn to_json(&self) -> Value {
        let mut error = serde_json::json!({ "code": self.code, "message": self.message });
        if let Some(data) = &self.data {
            error["data"] = data.clone();
        }
        error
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
