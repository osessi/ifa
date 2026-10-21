//! Coffre adossé au trousseau du système (Keychain, Credential Manager, Secret Service).

use crate::{Vault, VaultError};

/// Nom de service par défaut dans le trousseau.
const DEFAULT_SERVICE: &str = "ifa";

/// Coffre système. Ne contient que le nom de service : chaque appel ouvre l'entrée voulue.
#[derive(Debug, Clone, Copy)]
pub struct KeyringVault {
    service: &'static str,
}

impl Default for KeyringVault {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyringVault {
    pub fn new() -> Self {
        Self::with_service(DEFAULT_SERVICE)
    }

    /// Autre nom de service (ex. `ifa-dev`) pour isoler des jeux de secrets.
    pub fn with_service(service: &'static str) -> Self {
        Self { service }
    }

    fn entry(&self, name: &str) -> Result<keyring::Entry, VaultError> {
        keyring::Entry::new(self.service, name).map_err(map_error)
    }
}

/// Les messages d'erreur du backend ne contiennent jamais le secret.
fn map_error(err: keyring::Error) -> VaultError {
    match err {
        keyring::Error::NoStorageAccess(_) => VaultError::AccessDenied,
        other => VaultError::Backend(other.to_string()),
    }
}

impl Vault for KeyringVault {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, VaultError> {
        match self.entry(name)?.get_secret() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(map_error(err)),
        }
    }

    fn set(&self, name: &str, value: &[u8]) -> Result<(), VaultError> {
        self.entry(name)?.set_secret(value).map_err(map_error)
    }

    fn delete(&self, name: &str) -> Result<(), VaultError> {
        match self.entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(map_error(err)),
        }
    }
}
