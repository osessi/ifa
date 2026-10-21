//! Déverrouillage par `LAContext` : Touch ID, avec repli sur le mot de passe de session.

use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_foundation::{NSError, NSString};
use objc2_local_authentication::{LAContext, LAPolicy};

use crate::{BiometricUnlock, PlatformError, Result};

/// Au-delà, l'invite est retirée et la demande échoue (l'action n'est pas exécutée).
const PROMPT_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, Default)]
pub struct MacBiometric;

impl MacBiometric {
    pub fn new() -> Self {
        Self
    }
}

impl BiometricUnlock for MacBiometric {
    fn authenticate(&self, reason: &str) -> Result<bool> {
        if reason.trim().is_empty() {
            return Err(PlatformError::InvalidInput("raison vide".into()));
        }
        let policy = LAPolicy::DeviceOwnerAuthentication;
        let context = unsafe { LAContext::new() };
        // Vérifie la disponibilité sans rien afficher.
        if unsafe { context.canEvaluatePolicy_error(policy) }.is_err() {
            return Err(PlatformError::Unsupported);
        }
        let (tx, rx) = mpsc::channel::<bool>();
        let reply = RcBlock::new(move |success: Bool, _error: *mut NSError| {
            let _ = tx.send(success.as_bool());
        });
        unsafe {
            context.evaluatePolicy_localizedReason_reply(
                policy,
                &NSString::from_str(reason),
                &reply,
            );
        }
        match rx.recv_timeout(PROMPT_TIMEOUT) {
            Ok(ok) => Ok(ok),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Retire l'invite ; une réponse tardive tombe dans un canal fermé.
                unsafe { context.invalidate() };
                Err(PlatformError::Timeout)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(PlatformError::Failed(
                "réponse d'authentification perdue".into(),
            )),
        }
    }
}
