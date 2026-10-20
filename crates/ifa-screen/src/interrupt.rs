//! Interruption par l'utilisateur : pendant une session, la vraie souris
//! reprend la main. Le détecteur est pur ; l'écoute du système
//! ([`ActivityWatch`]) lui passe chaque événement souris observé. Les
//! événements envoyés par Ifa portent [`SYNTHETIC_TAG`](crate::SYNTHETIC_TAG)
//! et ne comptent jamais. Le clavier n'est pas écouté : l'écouter exigerait
//! l'autorisation « Surveillance des entrées ».

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::types::Point;
use crate::Result;

/// Nature d'un événement souris observé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservedKind {
    Moved,
    Down,
    Dragged,
    Scrolled,
}

/// Événement souris observé : position en points globaux, marque
/// synthétique (envoyé par Ifa) et instant en millisecondes depuis le début
/// de l'écoute.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObservedEvent {
    pub kind: ObservedKind,
    pub at: Point,
    pub synthetic: bool,
    pub t_ms: u64,
}

/// Seuils de l'interruption : déplacement réel cumulé d'au moins
/// `min_move_pts` points en `window_ms` millisecondes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InterruptConfig {
    pub min_move_pts: f64,
    pub window_ms: u64,
}

impl Default for InterruptConfig {
    fn default() -> Self {
        Self {
            min_move_pts: 6.0,
            window_ms: 300,
        }
    }
}

/// Décide, événement par événement, si l'utilisateur reprend la main : tout
/// appui ou défilement réel, ou un déplacement réel (glissement compris)
/// cumulé au-delà du seuil dans la fenêtre. Un événement synthétique n'est
/// jamais compté ; il met seulement à jour la dernière position connue, pour
/// qu'un saut du pointeur fait par Ifa ne soit pas attribué à l'utilisateur.
#[derive(Debug, Clone)]
pub struct InterruptDetector {
    cfg: InterruptConfig,
    last: Option<Point>,
    /// Déplacements réels récents : (instant, distance).
    recent: VecDeque<(u64, f64)>,
}

impl InterruptDetector {
    pub fn new(cfg: InterruptConfig) -> Self {
        Self {
            cfg,
            last: None,
            recent: VecDeque::new(),
        }
    }

    /// Vrai : interrompre. Après une interruption, le cumul repart de zéro.
    pub fn observe(&mut self, ev: &ObservedEvent) -> bool {
        // Distance depuis la dernière position connue (0 si inconnue ou
        // position non finie).
        let step = if ev.at.x.is_finite() && ev.at.y.is_finite() {
            let step = self
                .last
                .map_or(0.0, |a| (ev.at.x - a.x).hypot(ev.at.y - a.y));
            self.last = Some(ev.at);
            step
        } else {
            0.0
        };
        if ev.synthetic {
            return false;
        }
        match ev.kind {
            ObservedKind::Down | ObservedKind::Scrolled => {
                self.recent.clear();
                true
            }
            ObservedKind::Moved | ObservedKind::Dragged => {
                self.recent.push_back((ev.t_ms, step));
                while self
                    .recent
                    .front()
                    .is_some_and(|(t, _)| ev.t_ms.saturating_sub(*t) > self.cfg.window_ms)
                {
                    self.recent.pop_front();
                }
                let total: f64 = self.recent.iter().map(|(_, d)| d).sum();
                if total >= self.cfg.min_move_pts {
                    self.recent.clear();
                    true
                } else {
                    false
                }
            }
        }
    }
}

/// Drapeau d'annulation partagé : levé par l'interruption, vérifié par
/// l'exécution entre chaque événement envoyé. Les clones partagent l'état.
#[derive(Debug, Clone, Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Écoute de la souris réelle pendant une session. `on_interrupt` est
/// appelé, sur le fil de l'écoute, à chaque interruption détectée (donc
/// peut-être plusieurs fois) : il doit être rapide et idempotent (lever un
/// [`CancelFlag`]), et ne jamais détruire le garde lui-même (la
/// destruction attend la fin du fil de l'écoute). Rien n'écoute hors d'une
/// session : l'écoute s'arrête à la destruction du [`WatchGuard`].
pub trait ActivityWatch: Send + Sync {
    fn start(&self, on_interrupt: Box<dyn Fn() + Send + Sync>) -> Result<WatchGuard>;
}

/// Arrête l'écoute à sa destruction.
#[must_use = "l'écoute s'arrête dès que le garde est détruit"]
pub struct WatchGuard {
    stop: Option<Box<dyn FnOnce() + Send>>,
}

impl WatchGuard {
    /// Garde qui appelle `stop` à sa destruction (une seule fois).
    pub fn new(stop: impl FnOnce() + Send + 'static) -> Self {
        Self {
            stop: Some(Box::new(stop)),
        }
    }
}

impl std::fmt::Debug for WatchGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchGuard").finish_non_exhaustive()
    }
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop();
        }
    }
}
