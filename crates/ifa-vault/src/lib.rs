//! Coffre de secrets d'Ifa et amorçage de la clé de chiffrement de la base.

mod keyring_vault;
mod memory_vault;

pub use keyring_vault::KeyringVault;
pub use memory_vault::MemoryVault;

use rand::{rngs::OsRng, RngCore};

/// Nom de l'entrée qui contient la clé de la base.
const DB_KEY_ENTRY: &str = "db-key";

/// Nom de l'entrée qui contient le profil vocal du propriétaire : empreinte et seuils calibrés
/// (octets de `ifa_voice::VoiceProfile::to_bytes` ; une empreinte seule,
/// `ifa_voice::Voiceprint::to_bytes`, reste lisible).
pub const VOICEPRINT_ENTRY: &str = "voiceprint";

/// Erreurs du coffre. Ne contiennent jamais de secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    #[error("accès au coffre refusé")]
    AccessDenied,
    #[error("erreur du coffre : {0}")]
    Backend(String),
}

/// Erreurs d'amorçage de la clé de base.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DbKeyError {
    #[error("la base existe mais sa clé est absente du coffre")]
    MissingKeyForExistingDb,
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error("la clé stockée n'a pas 32 octets")]
    CorruptKey,
}

/// Stockage de secrets nommés.
pub trait Vault: Send + Sync {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, VaultError>;
    fn set(&self, name: &str, value: &[u8]) -> Result<(), VaultError>;
}

/// Rend la clé de la base, en la créant au premier lancement.
/// Ne régénère jamais une clé si la base existe déjà.
pub fn get_or_create_db_key(vault: &dyn Vault, db_exists: bool) -> Result<[u8; 32], DbKeyError> {
    match vault.get(DB_KEY_ENTRY)? {
        Some(stored) => stored.try_into().map_err(|_| DbKeyError::CorruptKey),
        None if db_exists => Err(DbKeyError::MissingKeyForExistingDb),
        None => {
            let mut key = [0u8; 32];
            OsRng.fill_bytes(&mut key);
            vault.set(DB_KEY_ENTRY, &key)?;
            Ok(key)
        }
    }
}

/// Clé en hexadécimal minuscule (64 caractères).
pub fn key_to_hex(key: &[u8; 32]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DeniedVault;
    impl Vault for DeniedVault {
        fn get(&self, _: &str) -> Result<Option<Vec<u8>>, VaultError> {
            Err(VaultError::AccessDenied)
        }
        fn set(&self, _: &str, _: &[u8]) -> Result<(), VaultError> {
            Err(VaultError::AccessDenied)
        }
    }

    #[test]
    fn creates_key_once() {
        let vault = MemoryVault::new();
        let first = get_or_create_db_key(&vault, false).unwrap();
        let second = get_or_create_db_key(&vault, true).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn missing_key_with_existing_db_errors() {
        let vault = MemoryVault::new();
        assert_eq!(
            get_or_create_db_key(&vault, true),
            Err(DbKeyError::MissingKeyForExistingDb)
        );
        assert_eq!(vault.get("db-key"), Ok(None), "ne jamais régénérer");
    }

    #[test]
    fn access_denied_propagates() {
        assert_eq!(
            get_or_create_db_key(&DeniedVault, false),
            Err(DbKeyError::Vault(VaultError::AccessDenied))
        );
    }

    #[test]
    fn corrupt_key_is_rejected() {
        let vault = MemoryVault::new();
        vault.set("db-key", &[1, 2, 3]).unwrap();
        assert_eq!(
            get_or_create_db_key(&vault, true),
            Err(DbKeyError::CorruptKey)
        );
    }

    #[test]
    fn key_to_hex_is_lowercase_64_chars() {
        let mut key = [0u8; 32];
        key[0] = 0xAB;
        key[31] = 0x0F;
        let hex = key_to_hex(&key);
        assert_eq!(hex.len(), 64);
        assert!(hex.starts_with("ab00"));
        assert!(hex.ends_with("000f"));
    }
}
