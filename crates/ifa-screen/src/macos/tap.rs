//! Écoute de la souris réelle par un tap Core Graphics en écoute seule, sur
//! un fil dédié avec sa propre boucle d'exécution. Seuls les événements
//! souris sont demandés : écouter le clavier exigerait l'autorisation
//! « Surveillance des entrées ». Sans Accessibilité, rien n'est créé.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Instant;

use objc2_application_services::AXIsProcessTrusted;
use objc2_core_foundation::{
    kCFRunLoopDefaultMode, CFMachPort, CFRetained, CFRunLoop, CFRunLoopSource,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventMask, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType,
};

use crate::input::SYNTHETIC_TAG;
use crate::interrupt::{
    ActivityWatch, InterruptConfig, InterruptDetector, ObservedEvent, ObservedKind, WatchGuard,
};
use crate::types::{Permission, Point};
use crate::{Result, ScreenError};

/// Attente maximale de la boucle entre deux vérifications de l'arrêt, en
/// secondes (l'arrêt la réveille aussitôt ; ceci couvre un arrêt demandé
/// avant qu'elle ne tourne).
const RUN_SLICE_S: f64 = 0.5;

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct MacTapWatch;

impl ActivityWatch for MacTapWatch {
    fn start(&self, on_interrupt: Box<dyn Fn() + Send + Sync>) -> Result<WatchGuard> {
        ensure_accessibility()?;
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("ifa-souris".into())
            .spawn(move || run_tap(on_interrupt, thread_stop, ready_tx))
            .map_err(|e| ScreenError::Failed(format!("fil d'écoute de la souris : {e}")))?;
        let run_loop = match ready_rx.recv() {
            Ok(Ok(run_loop)) => run_loop,
            Ok(Err(e)) => {
                let _ = handle.join();
                return Err(e);
            }
            Err(_) => {
                let _ = handle.join();
                return Err(tap_failed());
            }
        };
        Ok(WatchGuard::new(move || {
            stop.store(true, Ordering::SeqCst);
            run_loop.stop();
            let _ = handle.join();
        }))
    }
}

/// Sans Accessibilité, aucun tap n'est créé.
fn ensure_accessibility() -> Result<()> {
    // Lecture d'état, sans invite.
    if unsafe { AXIsProcessTrusted() } {
        Ok(())
    } else {
        Err(ScreenError::PermissionMissing(Permission::Accessibility))
    }
}

fn tap_failed() -> ScreenError {
    ScreenError::Failed("écoute de la souris impossible".into())
}

/// Boucle d'exécution du fil d'écoute, arrêtée depuis un autre fil.
struct SendRunLoop(CFRetained<CFRunLoop>);

// SAFETY : seul `CFRunLoopStop` est appelé depuis un autre fil, et Core
// Foundation le documente comme sûr entre fils.
unsafe impl Send for SendRunLoop {}

impl SendRunLoop {
    fn stop(&self) {
        self.0.stop();
    }
}

/// État lu par le rappel du tap, sur le fil d'écoute uniquement.
struct TapContext {
    detector: InterruptDetector,
    on_interrupt: Box<dyn Fn() + Send + Sync>,
    started: Instant,
    port: Option<CFRetained<CFMachPort>>,
    reenabled: bool,
}

/// Masque des événements souris écoutés : déplacement, glissements et
/// appuis des trois boutons, défilement. Aucun événement clavier.
fn mouse_mask() -> CGEventMask {
    [
        CGEventType::MouseMoved,
        CGEventType::LeftMouseDragged,
        CGEventType::RightMouseDragged,
        CGEventType::OtherMouseDragged,
        CGEventType::LeftMouseDown,
        CGEventType::RightMouseDown,
        CGEventType::OtherMouseDown,
        CGEventType::ScrollWheel,
    ]
    .iter()
    .fold(0, |mask, ty| mask | (1 << ty.0))
}

fn run_tap(
    on_interrupt: Box<dyn Fn() + Send + Sync>,
    stop: Arc<AtomicBool>,
    ready: mpsc::Sender<Result<SendRunLoop>>,
) {
    // Libéré par `Box::from_raw` en fin de fil, après l'invalidation du tap.
    let ctx_ptr = Box::into_raw(Box::new(TapContext {
        detector: InterruptDetector::new(InterruptConfig::default()),
        on_interrupt,
        started: Instant::now(),
        port: None,
        reenabled: false,
    }));
    // SAFETY : `callback` respecte la signature attendue ; `ctx_ptr` reste
    // valide tant que le tap existe (il est invalidé avant la fin du fil).
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::ListenOnly,
            mouse_mask(),
            Some(callback),
            ctx_ptr.cast::<c_void>(),
        )
    };
    let Some(port) = port else {
        // SAFETY : aucun tap n'a été créé, le pointeur n'est plus lu.
        drop(unsafe { Box::from_raw(ctx_ptr) });
        let _ = ready.send(Err(tap_failed()));
        return;
    };
    let source: Option<CFRetained<CFRunLoopSource>> =
        CFMachPort::new_run_loop_source(None, Some(&port), 0);
    let (Some(source), Some(run_loop)) = (source, CFRunLoop::current()) else {
        port.invalidate();
        // SAFETY : tap invalidé sans avoir tourné, le pointeur n'est plus lu.
        drop(unsafe { Box::from_raw(ctx_ptr) });
        let _ = ready.send(Err(tap_failed()));
        return;
    };
    // SAFETY : constante de Core Foundation, toujours définie.
    let mode = unsafe { kCFRunLoopDefaultMode };
    run_loop.add_source(Some(&source), mode);
    CGEvent::tap_enable(&port, true);
    // SAFETY : le rappel ne tourne que pendant `run_in_mode`, sur ce fil.
    unsafe { (*ctx_ptr).port = Some(port.clone()) };
    if ready.send(Ok(SendRunLoop(run_loop.clone()))).is_ok() {
        while !stop.load(Ordering::SeqCst) {
            CFRunLoop::run_in_mode(mode, RUN_SLICE_S, false);
        }
    }
    CGEvent::tap_enable(&port, false);
    run_loop.remove_source(Some(&source), mode);
    port.invalidate();
    // SAFETY : tap invalidé et boucle arrêtée, le rappel ne tourne plus.
    drop(unsafe { Box::from_raw(ctx_ptr) });
}

unsafe extern "C-unwind" fn callback(
    _proxy: CGEventTapProxy,
    ty: CGEventType,
    event: NonNull<CGEvent>,
    user_info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY : `user_info` est le `TapContext` du fil, vivant tant que le
    // tap existe ; le rappel tourne sur ce même fil.
    let ctx = unsafe { &mut *user_info.cast::<TapContext>() };
    // SAFETY : Core Graphics passe un événement valide pendant l'appel.
    let e = unsafe { event.as_ref() };
    let kind = match ty {
        CGEventType::MouseMoved => Some(ObservedKind::Moved),
        CGEventType::LeftMouseDragged
        | CGEventType::RightMouseDragged
        | CGEventType::OtherMouseDragged => Some(ObservedKind::Dragged),
        CGEventType::LeftMouseDown | CGEventType::RightMouseDown | CGEventType::OtherMouseDown => {
            Some(ObservedKind::Down)
        }
        CGEventType::ScrollWheel => Some(ObservedKind::Scrolled),
        CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput => {
            // Réactivé une fois ; ensuite, interruption par prudence.
            match (&ctx.port, ctx.reenabled) {
                (Some(port), false) => {
                    ctx.reenabled = true;
                    CGEvent::tap_enable(port, true);
                }
                _ => (ctx.on_interrupt)(),
            }
            None
        }
        _ => None,
    };
    if let Some(kind) = kind {
        let p = CGEvent::location(Some(e));
        let observed = ObservedEvent {
            kind,
            at: Point { x: p.x, y: p.y },
            synthetic: CGEvent::integer_value_field(Some(e), CGEventField::EventSourceUserData)
                == SYNTHETIC_TAG,
            t_ms: u64::try_from(ctx.started.elapsed().as_millis()).unwrap_or(u64::MAX),
        };
        if ctx.detector.observe(&observed) {
            (ctx.on_interrupt)();
        }
    }
    event.as_ptr()
}
