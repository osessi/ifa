//! Ce que le cœur offre au cerveau (`secrets.get`…) et gestion des clés d'API des fournisseurs.
//!
//! Les clés vivent uniquement dans le coffre système. Rien ici ne les journalise ni ne les renvoie
//! à l'interface : celle-ci ne connaît que « présente / absente ».

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ifa_vault::{provider_key_entry, Vault, PROVIDERS};
use serde::Deserialize;
use serde_json::{json, Value};
use zeroize::Zeroize;

use crate::brain::{InboundError, InboundHandler};

/// Code JSON-RPC : le cerveau demande un secret hors de la liste blanche.
pub const SECRET_NOT_ALLOWED: i64 = -32010;

const KEY_MIN_LEN: usize = 8;
const KEY_MAX_LEN: usize = 512;

/// Requêtes du cerveau vers le cœur.
pub struct CoreApi {
    vault: Arc<dyn Vault>,
}

impl CoreApi {
    pub fn new(vault: Arc<dyn Vault>) -> Self {
        Self { vault }
    }

    fn secrets_get(&self, params: Value) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        struct Params {
            name: String,
        }
        let Params { name } = serde_json::from_value(params).map_err(|_| InboundError {
            code: -32602,
            message: "Invalid params".into(),
        })?;
        if !is_provider_entry(&name) {
            return Err(InboundError {
                code: SECRET_NOT_ALLOWED,
                message: "secret non autorisé".into(),
            });
        }
        let stored = self.vault.get(&name).map_err(|e| {
            log::error!("lecture d'un secret impossible : {e}");
            InboundError::internal()
        })?;
        let value = match stored {
            Some(mut bytes) => {
                let text = String::from_utf8(bytes.clone()).ok();
                bytes.zeroize();
                match text {
                    Some(text) => Value::String(text),
                    None => return Err(InboundError::internal()),
                }
            }
            None => Value::Null,
        };
        Ok(json!({ "value": value }))
    }
}

/// Seuls les noms d'entrée rendus par `provider_key_entry` sont servis.
fn is_provider_entry(name: &str) -> bool {
    PROVIDERS
        .iter()
        .any(|p| provider_key_entry(p).as_deref() == Some(name))
}

#[async_trait]
impl InboundHandler for CoreApi {
    async fn request(&self, method: &str, params: Value) -> Result<Value, InboundError> {
        match method {
            "secrets.get" => self.secrets_get(params),
            _ => Err(InboundError::method_not_found()),
        }
    }

    fn notify(&self, method: &str, _params: Value) {
        log::debug!("notification du cerveau ignorée : {method}");
    }
}

/// Clé rognée, 8 à 512 caractères, ASCII imprimable sans espace.
pub fn validate_provider_key(key: &str) -> Result<String, String> {
    let key = key.trim();
    if key.len() < KEY_MIN_LEN || key.len() > KEY_MAX_LEN {
        return Err(format!(
            "la clé doit faire entre {KEY_MIN_LEN} et {KEY_MAX_LEN} caractères"
        ));
    }
    if !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("la clé contient des caractères non autorisés".into());
    }
    Ok(key.to_owned())
}

fn entry_for(provider: &str) -> Result<String, String> {
    provider_key_entry(provider).ok_or_else(|| "fournisseur inconnu".to_string())
}

/// Enregistre la clé ; rend le nom de l'entrée (à signaler au cerveau).
pub fn set_provider_key(vault: &dyn Vault, provider: &str, key: &str) -> Result<String, String> {
    let entry = entry_for(provider)?;
    let mut key = validate_provider_key(key)?;
    let res = vault.set(&entry, key.as_bytes());
    key.zeroize();
    res.map_err(|e| e.to_string())?;
    Ok(entry)
}

/// Supprime la clé (absente = succès) ; rend le nom de l'entrée.
pub fn delete_provider_key(vault: &dyn Vault, provider: &str) -> Result<String, String> {
    let entry = entry_for(provider)?;
    vault.delete(&entry).map_err(|e| e.to_string())?;
    Ok(entry)
}

/// Présence de chaque clé, sans jamais en exposer la valeur.
pub fn provider_keys_status(vault: &dyn Vault) -> HashMap<String, bool> {
    PROVIDERS
        .iter()
        .map(|p| {
            let present = provider_key_entry(p)
                .map(|entry| match vault.get(&entry) {
                    Ok(Some(mut bytes)) => {
                        bytes.zeroize();
                        true
                    }
                    _ => false,
                })
                .unwrap_or(false);
            (p.to_string(), present)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ifa_vault::MemoryVault;
    use serde_json::json;

    fn api_with(vault: Arc<MemoryVault>) -> CoreApi {
        CoreApi::new(vault)
    }

    #[tokio::test]
    async fn secrets_get_refuses_db_key() {
        let vault = Arc::new(MemoryVault::new());
        vault.set("db-key", b"super-secret-db-key").unwrap();
        let api = api_with(vault);
        let err = api
            .request("secrets.get", json!({ "name": "db-key" }))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32010);
        assert_eq!(err.message, "secret non autorisé");
        let err = api
            .request("secrets.get", json!({ "name": "voiceprint" }))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32010);
    }

    #[tokio::test]
    async fn secrets_get_returns_provider_key_or_null() {
        let vault = Arc::new(MemoryVault::new());
        vault
            .set("provider.anthropic.api_key", b"sk-ant-xyz")
            .unwrap();
        let api = api_with(vault);
        let got = api
            .request(
                "secrets.get",
                json!({ "name": "provider.anthropic.api_key" }),
            )
            .await
            .unwrap();
        assert_eq!(got, json!({ "value": "sk-ant-xyz" }));
        let none = api
            .request("secrets.get", json!({ "name": "provider.openai.api_key" }))
            .await
            .unwrap();
        assert_eq!(none, json!({ "value": null }));
    }

    #[tokio::test]
    async fn unknown_method_and_bad_params() {
        let api = api_with(Arc::new(MemoryVault::new()));
        assert_eq!(
            api.request("system.open", json!({}))
                .await
                .unwrap_err()
                .code,
            -32601
        );
        assert_eq!(
            api.request("secrets.get", json!({ "name": 3 }))
                .await
                .unwrap_err()
                .code,
            -32602
        );
    }

    #[test]
    fn key_validation() {
        assert_eq!(
            validate_provider_key("  sk-abcdefgh \n").unwrap(),
            "sk-abcdefgh"
        );
        assert!(validate_provider_key("short").is_err());
        assert!(validate_provider_key(&"a".repeat(513)).is_err());
        assert!(validate_provider_key(&"a".repeat(512)).is_ok());
        assert!(validate_provider_key("abcd efgh").is_err());
        assert!(validate_provider_key("clé-abcdefgh").is_err());
    }

    #[test]
    fn set_status_delete_roundtrip() {
        let vault = MemoryVault::new();
        assert!(!provider_keys_status(&vault)["anthropic"]);
        let entry = set_provider_key(&vault, "anthropic", " sk-ant-abcdefgh ").unwrap();
        assert_eq!(entry, "provider.anthropic.api_key");
        assert!(provider_keys_status(&vault)["anthropic"]);
        assert_eq!(provider_keys_status(&vault).len(), 7);
        delete_provider_key(&vault, "anthropic").unwrap();
        assert!(!provider_keys_status(&vault)["anthropic"]);
    }

    #[test]
    fn set_refuses_unknown_provider_and_bad_key() {
        let vault = MemoryVault::new();
        assert!(set_provider_key(&vault, "db-key", "sk-abcdefgh").is_err());
        assert!(set_provider_key(&vault, "openai", "x").is_err());
        assert!(delete_provider_key(&vault, "../x").is_err());
        assert_eq!(vault.get("db-key"), Ok(None));
    }
}
