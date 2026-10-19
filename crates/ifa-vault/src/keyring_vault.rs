//! Coffre adossé au trousseau du système (Keychain, Credential Manager, Secret Service).

use crate::{Vault, VaultError};

const SERVICE: &str = "ifa";

/// Coffre système. Ne contient aucun état : chaque appel ouvre l'entrée voulue.
#[derive(Debug, Default, Clone, Copy)]
pub struct KeyringVault;

impl KeyringVault {
    pub fn new() -> Self {
        Self
    }
}

fn entry(name: &str) -> Result<keyring::Entry, VaultError> {
    keyring::Entry::new(SERVICE, name).map_err(map_error)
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
        match entry(name)?.get_secret() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(map_error(err)),
        }
    }

    fn set(&self, name: &str, value: &[u8]) -> Result<(), VaultError> {
        entry(name)?.set_secret(value).map_err(map_error)
    }
}
