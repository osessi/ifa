//! Coffre en mémoire, destiné aux tests.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::{Vault, VaultError};

/// Coffre volatile : rien n'est persisté.
#[derive(Default)]
pub struct MemoryVault {
    entries: Mutex<HashMap<String, Vec<u8>>>,
}

impl MemoryVault {
    pub fn new() -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for MemoryVault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryVault").finish_non_exhaustive()
    }
}

impl Vault for MemoryVault {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, VaultError> {
        let map = self
            .entries
            .lock()
            .map_err(|_| VaultError::Backend("verrou empoisonné".into()))?;
        Ok(map.get(name).cloned())
    }

    fn set(&self, name: &str, value: &[u8]) -> Result<(), VaultError> {
        let mut map = self
            .entries
            .lock()
            .map_err(|_| VaultError::Backend("verrou empoisonné".into()))?;
        map.insert(name.to_owned(), value.to_vec());
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<(), VaultError> {
        let mut map = self
            .entries
            .lock()
            .map_err(|_| VaultError::Backend("verrou empoisonné".into()))?;
        map.remove(name);
        Ok(())
    }
}
