//! Coffre de secrets d'Ifa et amorçage de la clé de chiffrement de la base.

mod availability;
mod chunked;
mod keyring_vault;
mod memory_vault;

pub use availability::{service_verdict, vault_available, ServiceState};
pub use chunked::{ChunkedVault, WINDOWS_MAX_SECRET};
pub use keyring_vault::KeyringVault;
pub use memory_vault::MemoryVault;

/// The OS vault of this platform: on Windows, the Credential Manager behind a [`ChunkedVault`]
/// (an entry holds 2 560 bytes at most); elsewhere the keyring as is (no data migration).
#[cfg(windows)]
pub type OsVault = ChunkedVault<KeyringVault>;
#[cfg(not(windows))]
pub type OsVault = KeyringVault;

/// [`OsVault`] under service name `service`.
pub fn os_vault(service: &'static str) -> OsVault {
    #[cfg(windows)]
    return ChunkedVault::new(KeyringVault::with_service(service), WINDOWS_MAX_SECRET);
    #[cfg(not(windows))]
    return KeyringVault::with_service(service);
}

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
    /// Linux: no Secret Service on the session bus. Secrets are never kept elsewhere.
    #[error("Ifa a besoin du trousseau de votre bureau pour garder vos secrets. Activez « Trousseau GNOME » ou « KWallet », puis redémarrez Ifa.")]
    Unavailable,
    /// Linux: the keyring is locked; it is unlocked at the owner's first action that needs it.
    #[error("le trousseau de votre bureau est verrouillé")]
    Locked,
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
    /// Supprime l'entrée ; une entrée absente n'est pas une erreur.
    fn delete(&self, name: &str) -> Result<(), VaultError>;
}

/// Fournisseurs de modèles dont la clé d'API peut être stockée (miroir de `ProviderId` côté cerveau).
pub const PROVIDERS: [&str; 7] = [
    "anthropic",
    "openai",
    "deepseek",
    "google",
    "mistral",
    "openrouter",
    "dashscope",
];

/// Nom de l'entrée du coffre pour la clé d'un fournisseur ; `None` hors de la liste blanche.
pub fn provider_key_entry(provider: &str) -> Option<String> {
    PROVIDERS
        .contains(&provider)
        .then(|| format!("provider.{provider}.api_key"))
}

/// Identifiant d'un fournisseur personnalisé (point d'accès compatible OpenAI défini par
/// l'utilisateur) : `^[a-z0-9-]{1,32}$`.
pub fn is_custom_provider_slug(slug: &str) -> bool {
    (1..=32).contains(&slug.len())
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Nom de l'entrée du coffre pour la clé d'un fournisseur personnalisé ; `None` si l'identifiant
/// est mal formé. Le cœur ne la sert que pour un identifiant enregistré par l'interface.
pub fn custom_provider_key_entry(slug: &str) -> Option<String> {
    is_custom_provider_slug(slug).then(|| format!("provider-key:custom:{slug}"))
}

/// Module slug (`MODULE_SLUG_RE` in the brain): `^[a-z]{2,16}$`.
pub fn is_module_slug(slug: &str) -> bool {
    (2..=16).contains(&slug.len()) && slug.bytes().all(|b| b.is_ascii_lowercase())
}

/// Module secret name, an environment-variable name: `^[A-Z][A-Z0-9_]{0,63}$`.
pub fn is_module_secret_name(name: &str) -> bool {
    let b = name.as_bytes();
    (1..=64).contains(&b.len())
        && b[0].is_ascii_uppercase()
        && b.iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_')
}

/// Vault entry of a module secret: `module-secret:<slug>:<NAME>`; `None` if either part is
/// malformed. The core serves it only for a registered slug that lists the name.
pub fn module_secret_entry(slug: &str, name: &str) -> Option<String> {
    (is_module_slug(slug) && is_module_secret_name(name))
        .then(|| format!("module-secret:{slug}:{name}"))
}

/// Vault entry of the password of `account` on `host` (lower-case ASCII host name):
/// `credential:<host>:<first 16 hex chars of sha256(account)>`, so the entry name does not
/// show the account. `None` if the host or account is malformed. Never served by `secrets.get`.
pub fn credential_entry(host: &str, account: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    let host_ok = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-');
    if !host_ok || account.is_empty() {
        return None;
    }
    let hash = Sha256::digest(account.as_bytes());
    let hex: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
    Some(format!("credential:{host}:{hex}"))
}

/// Vault entry of the standing send grant of automation `automation_id`
/// (`^[A-Za-z0-9_-]{1,64}$`): `send-grant:<automationId>`. `None` if the id is malformed.
/// Never served by `secrets.get`.
pub fn send_grant_entry(automation_id: &str) -> Option<String> {
    ((1..=64).contains(&automation_id.len())
        && automation_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    .then(|| format!("send-grant:{automation_id}"))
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
        fn delete(&self, _: &str) -> Result<(), VaultError> {
            Err(VaultError::AccessDenied)
        }
    }

    #[test]
    fn provider_entry_allow_list() {
        assert_eq!(
            provider_key_entry("anthropic"),
            Some("provider.anthropic.api_key".to_string())
        );
        for provider in PROVIDERS {
            assert!(provider_key_entry(provider).is_some());
        }
        assert_eq!(provider_key_entry("db-key"), None);
        assert_eq!(provider_key_entry("../x"), None);
        assert_eq!(provider_key_entry("ANTHROPIC"), None);
    }

    #[test]
    fn credential_entry_binds_host_and_hides_account() {
        let e = credential_entry("login.example.com", "moi@example.com").unwrap();
        assert!(e.starts_with("credential:login.example.com:"), "{e}");
        let hash = e.rsplit(':').next().unwrap();
        assert_eq!(hash.len(), 16);
        assert!(!e.contains("moi"));
        assert_ne!(
            Some(e.clone()),
            credential_entry("example.com", "moi@example.com")
        );
        assert_ne!(Some(e), credential_entry("login.example.com", "autre"));
        for (host, account) in [
            ("", "a"),
            ("Login.example.com", "a"),
            ("a/b", "a"),
            ("ex.com", ""),
        ] {
            assert_eq!(credential_entry(host, account), None, "{host} {account}");
        }
    }

    #[test]
    fn send_grant_entry_shape() {
        assert_eq!(
            send_grant_entry("auto_1-x").as_deref(),
            Some("send-grant:auto_1-x")
        );
        for bad in ["", "a b", "a:b", "é", &"a".repeat(65)] {
            assert_eq!(send_grant_entry(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn custom_provider_entry_shape() {
        assert_eq!(
            custom_provider_key_entry("groq-1").as_deref(),
            Some("provider-key:custom:groq-1")
        );
        assert!(custom_provider_key_entry(&"a".repeat(32)).is_some());
        for bad in ["", "Groq", "a_b", "a.b", "../x", "a b", &"a".repeat(33)] {
            assert_eq!(custom_provider_key_entry(bad), None, "{bad}");
        }
    }

    #[test]
    fn module_secret_entry_shape() {
        assert_eq!(
            module_secret_entry("mail", "API_KEY").as_deref(),
            Some("module-secret:mail:API_KEY")
        );
        assert!(module_secret_entry(&"a".repeat(16), &format!("A{}", "_".repeat(63))).is_some());
        for (slug, name) in [
            ("m", "KEY"),
            ("mail1", "KEY"),
            ("Mail", "KEY"),
            (&"a".repeat(17) as &str, "KEY"),
            ("mail", ""),
            ("mail", "key"),
            ("mail", "1KEY"),
            ("mail", "_KEY"),
            ("mail", "A:B"),
            ("mail", "A-B"),
            ("mail", &format!("A{}", "B".repeat(64))),
        ] {
            assert_eq!(module_secret_entry(slug, name), None, "{slug} {name}");
        }
    }

    #[test]
    fn memory_vault_delete() {
        let vault = MemoryVault::new();
        vault.set("a", b"1").unwrap();
        vault.delete("a").unwrap();
        assert_eq!(vault.get("a"), Ok(None));
        assert_eq!(vault.delete("a"), Ok(()), "absent = Ok");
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
