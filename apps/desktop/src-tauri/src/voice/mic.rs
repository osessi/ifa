//! Autorisation du micro.
//!
//! Sur macOS, un micro refusé s'ouvre sans erreur et livre des zéros : l'état d'autorisation
//! est donc lu explicitement (`AVCaptureDevice authorizationStatusForMediaType:`) avant toute
//! ouverture. La demande (fenêtre du système) n'est faite qu'à l'enrôlement, au démarrage si
//! une voix est déjà enregistrée, ou sur action de l'utilisateur ; jamais en boucle.

use serde::Serialize;

/// État de l'autorisation du micro.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MicAuth {
    /// Jamais demandée : la demander affiche la fenêtre du système.
    NotDetermined,
    /// Bloquée par une règle (contrôle parental, profil de gestion).
    Restricted,
    Denied,
    Authorized,
}

/// Lecture et demande de l'autorisation (factice dans les tests : la vraie ne doit jamais y
/// être appelée).
pub trait MicPermission: Send + Sync {
    /// État courant, sans rien afficher.
    fn status(&self) -> MicAuth;
    /// Demande l'accès (fenêtre du système si l'état est indéterminé) et attend la réponse.
    /// Bloquant : jamais depuis le fil principal.
    fn request(&self) -> bool;
}

/// Autorisation réelle du système.
pub struct SystemMicPermission;

#[cfg(target_os = "macos")]
mod macos {
    use super::MicAuth;
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
    use std::time::Duration;

    /// Délai maximal d'attente de la réponse de l'utilisateur à la fenêtre du système.
    const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

    pub fn status() -> MicAuth {
        // SAFETY : constante d'AVFoundation, toujours définie sur macOS 10.7+ ; l'appel ne
        // demande rien à l'utilisateur et peut se faire depuis n'importe quel fil.
        let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
            return MicAuth::Denied;
        };
        match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
            AVAuthorizationStatus::Authorized => MicAuth::Authorized,
            AVAuthorizationStatus::NotDetermined => MicAuth::NotDetermined,
            AVAuthorizationStatus::Restricted => MicAuth::Restricted,
            _ => MicAuth::Denied,
        }
    }

    pub fn request() -> bool {
        let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
            return false;
        };
        let (tx, rx) = crossbeam_channel::bounded::<bool>(1);
        let handler = RcBlock::new(move |granted: Bool| {
            let _ = tx.try_send(granted.as_bool());
        });
        // SAFETY : type de média valide ; AVFoundation copie le bloc et l'appelle une fois, sur
        // une file quelconque.
        unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &handler) };
        rx.recv_timeout(REQUEST_TIMEOUT).unwrap_or(false)
    }
}

impl MicPermission for SystemMicPermission {
    fn status(&self) -> MicAuth {
        #[cfg(target_os = "macos")]
        {
            macos::status()
        }
        // Ailleurs, pas d'autorisation par application : l'ouverture du micro fait foi.
        #[cfg(not(target_os = "macos"))]
        {
            MicAuth::Authorized
        }
    }

    fn request(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            macos::request()
        }
        #[cfg(not(target_os = "macos"))]
        {
            true
        }
    }
}

/// Que faire du micro au démarrage de la voix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicPlan {
    /// Ouvrir le micro.
    Open,
    /// Demander d'abord (fenêtre du système), puis ouvrir si accordé.
    Ask,
    /// Ne pas ouvrir : `Disabled(MicUnavailable)` jusqu'à une action de l'utilisateur.
    Unavailable,
}

/// Plan d'ouverture selon l'autorisation. `may_ask` : une demande est permise (enrôlement,
/// démarrage avec une voix enregistrée, bouton « Réessayer »).
pub fn mic_plan(auth: MicAuth, may_ask: bool) -> MicPlan {
    match auth {
        MicAuth::Authorized => MicPlan::Open,
        MicAuth::NotDetermined if may_ask => MicPlan::Ask,
        _ => MicPlan::Unavailable,
    }
}

/// Résout le plan : `true` si le micro peut être ouvert. Ne demande qu'une fois.
pub fn ensure_mic(permission: &dyn MicPermission, may_ask: bool) -> bool {
    match mic_plan(permission.status(), may_ask) {
        MicPlan::Open => true,
        MicPlan::Ask => permission.request() && permission.status() == MicAuth::Authorized,
        MicPlan::Unavailable => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    struct Fake {
        status: Mutex<MicAuth>,
        grant: bool,
        requests: AtomicUsize,
    }

    impl Fake {
        fn new(status: MicAuth, grant: bool) -> Self {
            Self {
                status: Mutex::new(status),
                grant,
                requests: AtomicUsize::new(0),
            }
        }
    }

    impl MicPermission for Fake {
        fn status(&self) -> MicAuth {
            *self.status.lock().unwrap()
        }
        fn request(&self) -> bool {
            self.requests.fetch_add(1, Ordering::SeqCst);
            *self.status.lock().unwrap() = if self.grant {
                MicAuth::Authorized
            } else {
                MicAuth::Denied
            };
            self.grant
        }
    }

    #[test]
    fn authorized_mic_opens_without_asking() {
        let fake = Fake::new(MicAuth::Authorized, false);
        assert!(ensure_mic(&fake, true));
        assert_eq!(fake.requests.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn denied_or_restricted_mic_is_never_asked_again() {
        for auth in [MicAuth::Denied, MicAuth::Restricted] {
            let fake = Fake::new(auth, true);
            assert!(!ensure_mic(&fake, true));
            assert_eq!(fake.requests.load(Ordering::SeqCst), 0, "{auth:?}");
        }
    }

    #[test]
    fn undetermined_mic_is_asked_once_when_allowed() {
        let fake = Fake::new(MicAuth::NotDetermined, true);
        assert!(ensure_mic(&fake, true));
        assert_eq!(fake.requests.load(Ordering::SeqCst), 1);
        let refused = Fake::new(MicAuth::NotDetermined, false);
        assert!(!ensure_mic(&refused, true));
        assert_eq!(refused.requests.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn undetermined_mic_is_not_asked_without_a_reason() {
        let fake = Fake::new(MicAuth::NotDetermined, true);
        assert!(!ensure_mic(&fake, false));
        assert_eq!(fake.requests.load(Ordering::SeqCst), 0);
    }
}
