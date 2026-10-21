//! Notification banners through an accessibility observer on Notification Center
//! (`com.apple.notificationcenterui`, `AXWindowCreated`), on its own run-loop thread. No
//! capture, no timer, no mouse: the thread sleeps until a banner window appears. Without
//! Accessibility already granted, nothing is created (no prompt).

use std::collections::VecDeque;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use objc2_app_kit::NSRunningApplication;
use objc2_application_services::{AXError, AXIsProcessTrusted, AXObserver, AXUIElement};
use objc2_core_foundation::{kCFRunLoopDefaultMode, CFArray, CFRetained, CFRunLoop, CFString};
use objc2_foundation::NSString;

use super::ax::{attribute, set_global_timeout, with_timeout};
use crate::banners::{
    banner_from_texts, Banner, BannerWatch, BANNER_MAX_TEXTS, BANNER_READ_BUDGET_MS,
};
use crate::interrupt::WatchGuard;
use crate::types::Permission;
use crate::{Result, ScreenError};

const NOTIFICATION_CENTER: &str = "com.apple.notificationcenterui";
/// Per-element request timeout while reading a banner.
const ELEMENT_TIMEOUT_S: f32 = 0.05;
/// The loop wakes this rarely when nothing happens; the guard stops it at once (a stop sent
/// before the loop runs is kept by the run loop's wake-up port).
const RUN_SLICE_S: f64 = 300.0;
/// Deepest level of the banner tree read.
const MAX_DEPTH: usize = 8;

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct MacBannerWatch;

fn failed(what: &str) -> ScreenError {
    ScreenError::Failed(format!("observation des notifications impossible : {what}"))
}

impl BannerWatch for MacBannerWatch {
    fn start(&self, on: Box<dyn Fn(Banner) + Send + Sync>) -> Result<WatchGuard> {
        // State read, no prompt.
        if !unsafe { AXIsProcessTrusted() } {
            return Err(ScreenError::PermissionMissing(Permission::Accessibility));
        }
        set_global_timeout();
        let pid = notification_center_pid().ok_or_else(|| failed("centre absent"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("ifa-notifications".into())
            .spawn(move || run(pid, on, thread_stop, ready_tx))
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
    on: Box<dyn Fn(Banner) + Send + Sync>,
}

fn run(
    pid: i32,
    on: Box<dyn Fn(Banner) + Send + Sync>,
    stop: Arc<AtomicBool>,
    ready: mpsc::Sender<Result<SendRunLoop>>,
) {
    let ctx = Box::into_raw(Box::new(Context { on }));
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
    if ready.send(Ok(SendRunLoop(run_loop.clone()))).is_ok() {
        while !stop.load(Ordering::SeqCst) {
            CFRunLoop::run_in_mode(mode, RUN_SLICE_S, false);
        }
    }
    run_loop.remove_source(Some(&source), mode);
    // SAFETY: same observer, element and name as registered.
    unsafe { observer.remove_notification(&app, &name) };
    // SAFETY: the callback no longer runs (source removed, loop stopped, this thread).
    drop(unsafe { Box::from_raw(ctx) });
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
        if let Some(b) = banner_from_texts(&static_texts(window)) {
            (ctx.on)(b);
        }
    }));
}

/// Static texts of the banner window in tree order (breadth first), at most
/// [`BANNER_MAX_TEXTS`], read within [`BANNER_READ_BUDGET_MS`].
fn static_texts(window: &AXUIElement) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_millis(BANNER_READ_BUDGET_MS);
    let mut out = Vec::new();
    let mut queue: VecDeque<(CFRetained<AXUIElement>, usize)> = VecDeque::new();
    queue.push_back((with_timeout(CFRetained::from(window), ELEMENT_TIMEOUT_S), 0));
    while let Some((el, depth)) = queue.pop_front() {
        if out.len() >= BANNER_MAX_TEXTS || Instant::now() >= deadline {
            break;
        }
        let role = attribute(&el, "AXRole")
            .ok()
            .flatten()
            .and_then(|v| v.downcast::<CFString>().ok())
            .map(|s| s.to_string());
        if role.as_deref() == Some("AXStaticText") {
            if let Some(s) = attribute(&el, "AXValue")
                .ok()
                .flatten()
                .and_then(|v| v.downcast::<CFString>().ok())
            {
                out.push(s.to_string());
            }
            continue;
        }
        if depth >= MAX_DEPTH {
            continue;
        }
        let Some(children) = attribute(&el, "AXChildren")
            .ok()
            .flatten()
            .and_then(|v| v.downcast::<CFArray>().ok())
        else {
            continue;
        };
        // SAFETY: `AXChildren` is an array of `AXUIElement`.
        let children: CFRetained<CFArray<AXUIElement>> =
            unsafe { CFRetained::cast_unchecked(children) };
        for child in children.iter() {
            queue.push_back((with_timeout(child, ELEMENT_TIMEOUT_S), depth + 1));
        }
    }
    out
}
