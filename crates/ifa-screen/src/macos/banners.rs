//! Notification banners through an accessibility observer on Notification Center
//! (`com.apple.notificationcenterui`, `AXWindowCreated`), on its own run-loop thread. No
//! capture, no mouse: the thread sleeps until a banner window appears, waking once a minute
//! to check that Notification Center still runs. Without Accessibility already granted,
//! nothing is created (no prompt). The buttons and custom actions of the last few banners are
//! kept retained, so a call can be answered after it was announced ([`BannerWatch::press`]).

use std::collections::VecDeque;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use objc2_app_kit::NSRunningApplication;
use objc2_application_services::{AXError, AXIsProcessTrusted, AXObserver, AXUIElement};
use objc2_core_foundation::{kCFRunLoopDefaultMode, CFArray, CFRetained, CFRunLoop, CFString};
use objc2_foundation::NSString;

use super::ax::{attribute, set_global_timeout, with_timeout};
use crate::banners::{Banner, BannerWatch, BANNER_READ_BUDGET_MS};
use crate::calls::{read_banner_window, BannerNode, BannerRead, BannerToken, NodeKind, Press};
use crate::interrupt::{SliceEnd, WatchGuard};
use crate::types::Permission;
use crate::{Result, ScreenError};

const NOTIFICATION_CENTER: &str = "com.apple.notificationcenterui";
/// Per-element request timeout while reading a banner.
const ELEMENT_TIMEOUT_S: f32 = 0.05;
/// The loop wakes this often when nothing happens, to check that Notification Center still
/// runs; the guard stops it at once (a stop sent before the loop runs is kept by the run
/// loop's wake-up port).
const RUN_SLICE_S: f64 = 60.0;
/// Subrole prefix of one notification element (banner, alert, stack member).
const NOTIFICATION_SUBROLE: &str = "AXNotificationCenter";
/// Banner reads whose controls are kept for a later press (a call answered by voice).
const MAX_HELD: usize = 4;

/// One banner element, read with a short per-element timeout.
#[derive(Clone)]
struct MacNode(CFRetained<AXUIElement>);

/// The controls of a recent banner read, pressable from any thread.
struct Held {
    token: u64,
    presses: Vec<Press<MacNode>>,
}

// SAFETY: AX elements are CoreFoundation objects (thread-safe retain and release); AX requests
// on them may come from any thread, as `MacAx` does.
unsafe impl Send for Held {}

#[derive(Default)]
struct Presses {
    next: AtomicU64,
    held: Mutex<VecDeque<Held>>,
}

impl Presses {
    /// Keeps the controls of one read; the oldest read is forgotten past [`MAX_HELD`].
    fn hold(&self, presses: Vec<Press<MacNode>>) -> BannerToken {
        let token = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if held.len() >= MAX_HELD {
            held.pop_front();
        }
        held.push_back(Held { token, presses });
        BannerToken(token)
    }
}

#[derive(Default, Clone)]
pub(crate) struct MacBannerWatch {
    presses: Arc<Presses>,
}

impl std::fmt::Debug for MacBannerWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MacBannerWatch")
    }
}

fn failed(what: &str) -> ScreenError {
    ScreenError::Failed(format!("observation des notifications impossible : {what}"))
}

impl BannerWatch for MacBannerWatch {
    fn start(
        &self,
        on: Box<dyn Fn(Banner) + Send + Sync>,
        ended: Box<dyn Fn() + Send + Sync>,
    ) -> Result<WatchGuard> {
        self.start_reads(Box::new(move |r| on(r.banner)), ended)
    }

    fn start_reads(
        &self,
        on: Box<dyn Fn(BannerRead) + Send + Sync>,
        ended: Box<dyn Fn() + Send + Sync>,
    ) -> Result<WatchGuard> {
        // State read, no prompt.
        if !unsafe { AXIsProcessTrusted() } {
            return Err(ScreenError::PermissionMissing(Permission::Accessibility));
        }
        set_global_timeout();
        let pid = notification_center_pid().ok_or_else(|| failed("centre absent"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread_stop = Arc::clone(&stop);
        let presses = Arc::clone(&self.presses);
        let handle = std::thread::Builder::new()
            .name("ifa-notifications".into())
            .spawn(move || run(pid, Context { on, presses }, ended, thread_stop, ready_tx))
            .map_err(|_| failed("fil"))?;
        let run_loop = match ready_rx.recv() {
            Ok(Ok(run_loop)) => run_loop,
            Ok(Err(e)) => {
                let _ = handle.join();
                return Err(e);
            }
            Err(_) => {
                let _ = handle.join();
                return Err(failed("fil"));
            }
        };
        // Not joined: the guard may drop on an async thread; the observer thread ends on its
        // own right after the stop (a banner read in progress may still be delivered).
        drop(handle);
        Ok(WatchGuard::new(move || {
            stop.store(true, Ordering::SeqCst);
            run_loop.stop();
        }))
    }

    fn press(&self, token: BannerToken, control: usize) -> Result<()> {
        // State read, no prompt.
        if !unsafe { AXIsProcessTrusted() } {
            return Err(ScreenError::PermissionMissing(Permission::Accessibility));
        }
        let (node, action) = {
            let mut held = self.presses.held.lock().unwrap_or_else(|e| e.into_inner());
            let at = held
                .iter()
                .position(|h| h.token == token.0)
                .ok_or(ScreenError::StaleSnapshot)?;
            let press = match held[at].presses.get(control) {
                Some(Press::Default(n)) => (n.clone(), "AXPress".to_string()),
                Some(Press::Action(n, raw)) => (n.clone(), raw.clone()),
                None => return Err(ScreenError::InvalidInput("contrôle inconnu".into())),
            };
            // A read is pressed once.
            held.remove(at);
            press
        };
        // SAFETY: element of this banner read; action name from its own list (or AXPress).
        match unsafe { node.0.perform_action(&CFString::from_str(&action)) } {
            AXError::Success => Ok(()),
            AXError::InvalidUIElement => Err(ScreenError::StaleSnapshot),
            _ => Err(failed("pression")),
        }
    }
}

fn notification_center_pid() -> Option<i32> {
    let id = NSString::from_str(NOTIFICATION_CENTER);
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&id);
    apps.to_vec()
        .into_iter()
        .map(|a| a.processIdentifier())
        .find(|p| *p > 0)
}

/// Run loop of the observer thread, stopped from another thread.
struct SendRunLoop(CFRetained<CFRunLoop>);

// SAFETY: only `CFRunLoopStop` is called from another thread, documented as thread-safe.
unsafe impl Send for SendRunLoop {}

impl SendRunLoop {
    fn stop(&self) {
        self.0.stop();
    }
}

struct Context {
    on: Box<dyn Fn(BannerRead) + Send + Sync>,
    presses: Arc<Presses>,
}

/// Notification Center process `pid` still runs (same user: `kill(pid, 0)` succeeds).
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks the process, nothing is sent.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn run(
    pid: i32,
    ctx: Context,
    ended: Box<dyn Fn() + Send + Sync>,
    stop: Arc<AtomicBool>,
    ready: mpsc::Sender<Result<SendRunLoop>>,
) {
    let ctx = Box::into_raw(Box::new(ctx));
    let mut raw: *mut AXObserver = ptr::null_mut();
    // SAFETY: `callback` has the expected signature; `raw` is a valid out pointer.
    let err = unsafe { AXObserver::create(pid, Some(callback), NonNull::from(&mut raw)) };
    let observer = match NonNull::new(raw) {
        // SAFETY: returned by a "Create" function (+1).
        Some(o) if err == AXError::Success => unsafe { CFRetained::from_raw(o) },
        _ => {
            // SAFETY: no observer, the context is never read.
            drop(unsafe { Box::from_raw(ctx) });
            let _ = ready.send(Err(failed("observateur")));
            return;
        }
    };
    // SAFETY: element of another process, read only.
    let app = unsafe { AXUIElement::new_application(pid) };
    let name = CFString::from_static_str("AXWindowCreated");
    // SAFETY: `ctx` stays valid until the notification is removed below.
    let err = unsafe { observer.add_notification(&app, &name, ctx.cast::<c_void>()) };
    let Some(run_loop) = CFRunLoop::current() else {
        drop(unsafe { Box::from_raw(ctx) });
        let _ = ready.send(Err(failed("boucle")));
        return;
    };
    if err != AXError::Success {
        // SAFETY: nothing registered, the context is never read.
        drop(unsafe { Box::from_raw(ctx) });
        let _ = ready.send(Err(failed("abonnement")));
        return;
    }
    // SAFETY: constant of Core Foundation, always defined.
    let mode = unsafe { kCFRunLoopDefaultMode };
    // SAFETY: source of a valid observer.
    let source = unsafe { observer.run_loop_source() };
    run_loop.add_source(Some(&source), mode);
    let mut lost = false;
    if ready.send(Ok(SendRunLoop(run_loop.clone()))).is_ok() {
        while !stop.load(Ordering::SeqCst) {
            let end = SliceEnd::from_code(CFRunLoop::run_in_mode(mode, RUN_SLICE_S, false).0);
            if stop.load(Ordering::SeqCst) {
                break;
            }
            // Finished/Stopped without a stop: the source is gone, never spin on it.
            if matches!(end, SliceEnd::Finished | SliceEnd::Stopped) || !alive(pid) {
                lost = true;
                break;
            }
        }
    }
    run_loop.remove_source(Some(&source), mode);
    // SAFETY: same observer, element and name as registered.
    unsafe { observer.remove_notification(&app, &name) };
    // SAFETY: the callback no longer runs (source removed, loop stopped, this thread).
    drop(unsafe { Box::from_raw(ctx) });
    if lost {
        let _ = catch_unwind(AssertUnwindSafe(ended));
    }
}

unsafe extern "C-unwind" fn callback(
    _observer: NonNull<AXObserver>,
    element: NonNull<AXUIElement>,
    _notification: NonNull<CFString>,
    refcon: *mut c_void,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `refcon` is the thread's `Context`, alive while registered; the element is
        // valid during the call.
        let (ctx, window) = unsafe { (&*refcon.cast::<Context>(), element.as_ref()) };
        let deadline = Instant::now() + Duration::from_millis(BANNER_READ_BUDGET_MS);
        let root = MacNode(with_timeout(CFRetained::from(window), ELEMENT_TIMEOUT_S));
        let Some(parts) = read_banner_window(root, &|| Instant::now() >= deadline) else {
            return;
        };
        for part in parts {
            let (controls, presses): (Vec<_>, Vec<_>) = part.controls.into_iter().unzip();
            let token = (!presses.is_empty()).then(|| ctx.presses.hold(presses));
            (ctx.on)(BannerRead {
                banner: part.banner,
                controls,
                token,
            });
        }
    }));
}

fn string(el: &AXUIElement, name: &'static str) -> Option<String> {
    attribute(el, name)
        .ok()
        .flatten()
        .and_then(|v| v.downcast::<CFString>().ok())
        .map(|s| s.to_string())
}

/// The banner tree as the shared reader walks it ([`read_banner_window`]): static texts,
/// buttons, notification elements (subrole [`NOTIFICATION_SUBROLE`]…) and their custom actions.
impl BannerNode for MacNode {
    fn kind(&self) -> NodeKind {
        match string(&self.0, "AXRole").as_deref() {
            Some("AXStaticText") => NodeKind::Text,
            Some("AXButton") => NodeKind::Button,
            _ if string(&self.0, "AXSubrole")
                .is_some_and(|s| s.starts_with(NOTIFICATION_SUBROLE)) =>
            {
                NodeKind::Notification
            }
            _ => NodeKind::Other,
        }
    }

    fn text(&self) -> Option<String> {
        string(&self.0, "AXValue")
    }

    fn label(&self) -> Option<String> {
        string(&self.0, "AXTitle")
            .filter(|t| !t.trim().is_empty())
            .or_else(|| string(&self.0, "AXDescription"))
    }

    fn custom_actions(&self) -> Vec<String> {
        let mut raw: *const CFArray = ptr::null();
        // SAFETY: valid out pointer; the array is returned +1.
        let err = unsafe { self.0.copy_action_names(NonNull::from(&mut raw)) };
        let Some(p) = NonNull::new(raw.cast_mut()) else {
            return Vec::new();
        };
        // SAFETY: "Copy" rule; an array of CFString.
        let names: CFRetained<CFArray<CFString>> =
            unsafe { CFRetained::cast_unchecked(CFRetained::from_raw(p)) };
        if err != AXError::Success {
            return Vec::new();
        }
        names.iter().map(|n| n.to_string()).collect()
    }

    fn children(&self) -> Vec<Self> {
        let Some(children) = attribute(&self.0, "AXChildren")
            .ok()
            .flatten()
            .and_then(|v| v.downcast::<CFArray>().ok())
        else {
            return Vec::new();
        };
        // SAFETY: `AXChildren` is an array of `AXUIElement`.
        let children: CFRetained<CFArray<AXUIElement>> =
            unsafe { CFRetained::cast_unchecked(children) };
        children
            .iter()
            .map(|c| MacNode(with_timeout(c, ELEMENT_TIMEOUT_S)))
            .collect()
    }
}
