//! Notifications que le cerveau envoie au cœur (cerveau → cœur).

use serde_json::Value;

/// Traite les notifications du cerveau (`voice.reply`…). Appelé depuis la tâche de lecture du
/// client : ne doit pas bloquer. Les journaux ne contiennent jamais les paramètres.
pub trait InboundHandler: Send + Sync {
    fn notify(&self, method: &str, params: Value);
}
