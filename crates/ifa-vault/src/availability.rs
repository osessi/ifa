//! Whether the OS vault can keep secrets. Keychain and Credential Manager always can; on Linux
//! the desktop's Secret Service (GNOME Keyring, KWallet) may be missing or locked. Nothing here
//! shows an unlock prompt: only the default collection's `Locked` property is read.

use crate::VaultError;

/// What the Secret Service probe found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    /// No session bus, or no Secret Service on it.
    Missing,
    /// The default collection is locked, or not created yet: the owner's first action that needs
    /// a secret unlocks (or creates) it.
    Locked,
    Unlocked,
}

/// The verdict for a probe result: secrets never fall back to a file.
pub fn service_verdict(state: ServiceState) -> Result<(), VaultError> {
    match state {
        ServiceState::Missing => Err(VaultError::Unavailable),
        ServiceState::Locked => Err(VaultError::Locked),
        ServiceState::Unlocked => Ok(()),
    }
}

/// `Ok` when the OS vault is reachable and unlocked.
pub fn vault_available() -> Result<(), VaultError> {
    #[cfg(target_os = "linux")]
    return service_verdict(probe_secret_service());
    #[cfg(not(target_os = "linux"))]
    return Ok(());
}

#[cfg(target_os = "linux")]
fn probe_secret_service() -> ServiceState {
    use secret_service::blocking::SecretService;
    use secret_service::{EncryptionType, Error};
    let Ok(ss) = SecretService::connect(EncryptionType::Dh) else {
        return ServiceState::Missing;
    };
    match ss.get_default_collection().and_then(|c| c.is_locked()) {
        Ok(false) => ServiceState::Unlocked,
        Ok(true) | Err(Error::Locked | Error::NoResult) => ServiceState::Locked,
        Err(_) => ServiceState::Missing,
    }
}
