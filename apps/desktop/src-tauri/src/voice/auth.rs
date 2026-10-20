//! Authentification du propriétaire (Touch ID ou mot de passe de session) avant de remplacer
//! son empreinte vocale. Jamais appelée par les tests automatiques (authentificateur factice).

/// Demande au système d'authentifier le propriétaire de la session. Bloquant : jamais depuis le
/// fil principal. `false` si l'utilisateur annule, échoue ou si rien n'est disponible.
pub fn authenticate_owner(reason: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::authenticate(reason)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = reason;
        false
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSError, NSString};
    use objc2_local_authentication::{LAContext, LAPolicy};
    use std::time::Duration;

    /// Délai maximal laissé à l'utilisateur pour s'authentifier.
    const TIMEOUT: Duration = Duration::from_secs(120);

    pub fn authenticate(reason: &str) -> bool {
        let (tx, rx) = crossbeam_channel::bounded::<bool>(1);
        let reply = RcBlock::new(move |ok: Bool, _error: *mut NSError| {
            let _ = tx.try_send(ok.as_bool());
        });
        // SAFETY : contexte neuf ; la politique « propriétaire de l'appareil » accepte Touch ID
        // ou le mot de passe. Le bloc est copié par LocalAuthentication et appelé une fois,
        // sur une file quelconque ; le contexte vit jusqu'à la réponse (attendue ici).
        let context = unsafe { LAContext::new() };
        unsafe {
            context.evaluatePolicy_localizedReason_reply(
                LAPolicy::DeviceOwnerAuthentication,
                &NSString::from_str(reason),
                &reply,
            );
        }
        let ok = match rx.recv_timeout(TIMEOUT) {
            Ok(ok) => ok,
            Err(_) => {
                // Sans réponse : la fenêtre du système est retirée au lieu de rester affichée.
                // SAFETY : contexte valide ; `invalidate` annule l'évaluation en cours.
                unsafe { context.invalidate() };
                false
            }
        };
        drop(context);
        ok
    }
}
