//! Écoute de la souris réelle par un tap Core Graphics en écoute seule, sur
//! un fil dédié avec sa propre boucle d'exécution. Seuls les événements
//! souris sont demandés : écouter le clavier exigerait l'autorisation
//! « Surveillance des entrées ». Sans Accessibilité, rien n'est créé.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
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
    next_watch_step, ActivityWatch, InterruptConfig, InterruptDetector, ObservedEvent,
    ObservedKind, SliceEnd, WatchGuard, WatchHealth, WatchStep,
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
        let tap_thread = handle.thread().id();
        Ok(WatchGuard::new(move || {
            stop.store(true, Ordering::SeqCst);
            run_loop.stop();
            // Détruit depuis le fil de l'écoute (dans `on_interrupt`) :
            // l'attendre le bloquerait ; il s'arrête au retour du rappel.
            if std::thread::current().id() != tap_thread {
                let _ = handle.join();
            }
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
    /// Le rappel a paniqué : la boucle interrompt par prudence et s'arrête.
    panicked: bool,
    /// Interruption par prudence déjà signalée : la boucle s'arrête.
    dead: bool,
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
        panicked: false,
        dead: false,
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
        loop {
            let end = SliceEnd::from_code(CFRunLoop::run_in_mode(mode, RUN_SLICE_S, false).0);
            // SAFETY : le rappel ne tourne pas hors de `run_in_mode`.
            let (panicked, dead) = unsafe { ((*ctx_ptr).panicked, (*ctx_ptr).dead) };
            let health = WatchHealth {
                stop_requested: stop.load(Ordering::SeqCst),
                port_valid: port.is_valid(),
                panicked,
                dead,
            };
            match next_watch_step(health, end) {
                WatchStep::Continue => {}
                WatchStep::Stop => break,
                WatchStep::InterruptAndStop => {
                    // SAFETY : idem, aucun rappel en cours.
                    let on_interrupt = unsafe { &(*ctx_ptr).on_interrupt };
                    let _ = catch_unwind(AssertUnwindSafe(on_interrupt));
                    break;
                }
            }
        }
    }
    CGEvent::tap_enable(&port, false);
    run_loop.remove_source(Some(&source), mode);
    port.invalidate();
    // SAFETY : tap invalidé et boucle arrêtée, le rappel ne tourne plus.
    drop(unsafe { Box::from_raw(ctx_ptr) });
}

/// Rappel du tap. La signature imposée par Core Graphics autorise le
/// déroulement, mais aucune panique ne le traverse : elle est rattrapée,
/// l'événement rendu tel quel et la boucle arrêtée (interruption par
/// prudence).
unsafe extern "C-unwind" fn callback(
    _proxy: CGEventTapProxy,
    ty: CGEventType,
    event: NonNull<CGEvent>,
    user_info: *mut c_void,
) -> *mut CGEvent {
    let ctx_ptr = user_info.cast::<TapContext>();
    let handled = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY : `user_info` est le `TapContext` du fil, vivant tant que
        // le tap existe ; le rappel tourne sur ce même fil. Core Graphics
        // passe un événement valide pendant l'appel.
        unsafe { handle_event(&mut *ctx_ptr, ty, event.as_ref()) }
    }));
    if handled.is_err() {
        // SAFETY : la référence du rappel a pris fin avec la panique.
        unsafe { (*ctx_ptr).panicked = true };
        stop_current_loop();
    }
    event.as_ptr()
}

fn stop_current_loop() {
    if let Some(run_loop) = CFRunLoop::current() {
        run_loop.stop();
    }
}

/// Interruption par prudence : l'écoute ne voit plus la souris. Elle est
/// signalée une fois, puis l'écoute s'arrête.
fn give_up(ctx: &mut TapContext) {
    ctx.dead = true;
    (ctx.on_interrupt)();
    stop_current_loop();
}

fn handle_event(ctx: &mut TapContext, ty: CGEventType, e: &CGEvent) {
    if ctx.dead || ctx.panicked {
        return;
    }
    let kind = match ty {
        CGEventType::MouseMoved => ObservedKind::Moved,
        CGEventType::LeftMouseDragged
        | CGEventType::RightMouseDragged
        | CGEventType::OtherMouseDragged => ObservedKind::Dragged,
        CGEventType::LeftMouseDown | CGEventType::RightMouseDown | CGEventType::OtherMouseDown => {
            ObservedKind::Down
        }
        CGEventType::ScrollWheel => ObservedKind::Scrolled,
        CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput => {
            // Réactivé une fois, et vérifié ; sinon interruption par prudence.
            if !ctx.reenabled {
                ctx.reenabled = true;
                if let Some(port) = &ctx.port {
                    CGEvent::tap_enable(port, true);
                    if CGEvent::tap_is_enabled(port) {
                        return;
                    }
                }
            }
            give_up(ctx);
            return;
        }
        _ => return,
    };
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
