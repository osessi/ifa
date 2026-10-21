//! Notification banners through an accessibility observer on Notification Center
//! (`com.apple.notificationcenterui`, `AXWindowCreated`), on its own run-loop thread. No
//! capture, no mouse: the thread sleeps until a banner window appears, waking once a minute
//! to check that Notification Center still runs. Without Accessibility already granted,
//! nothing is created (no prompt).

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
    banners_from_window, Banner, BannerWatch, BANNER_MAX_TEXTS, BANNER_READ_BUDGET_MS,
};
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
/// Deepest level of the banner tree read.
const MAX_DEPTH: usize = 8;

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct MacBannerWatch;

fn failed(what: &str) -> ScreenError {
    ScreenError::Failed(format!("observation des notifications impossible : {what}"))
}

impl BannerWatch for MacBannerWatch {
    fn start(
        &self,
        on: Box<dyn Fn(Banner) + Send + Sync>,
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
        let handle = std::thread::Builder::new()
            .name("ifa-notifications".into())
            .spawn(move || run(pid, on, ended, thread_stop, ready_tx))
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

/// Notification Center process `pid` still runs (same user: `kill(pid, 0)` succeeds).
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks the process, nothing is sent.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn run(
    pid: i32,
    on: Box<dyn Fn(Banner) + Send + Sync>,
    ended: Box<dyn Fn() + Send + Sync>,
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
        if let Some((loose, groups)) = window_texts(window) {
            for b in banners_from_window(&loose, &groups) {
                (ctx.on)(b);
            }
        }
    }));
}

/// Static texts of the banner window in tree order (breadth first): those outside any
/// notification element, and those of each notification element (subrole
/// [`NOTIFICATION_SUBROLE`]…, the innermost one wins). `None` when the read was cut by
/// [`BANNER_MAX_TEXTS`] or [`BANNER_READ_BUDGET_MS`] (checked before each request): a cut read
/// may split a code from its wording, so nothing of it is used.
fn window_texts(window: &AXUIElement) -> Option<(Vec<String>, Vec<Vec<String>>)> {
    let deadline = Instant::now() + Duration::from_millis(BANNER_READ_BUDGET_MS);
    let string = |el: &AXUIElement, name: &'static str| -> Option<Option<String>> {
        if Instant::now() >= deadline {
            return None;
        }
        Some(
            attribute(el, name)
                .ok()
                .flatten()
                .and_then(|v| v.downcast::<CFString>().ok())
                .map(|s| s.to_string()),
        )
    };
    let mut loose = Vec::new();
    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut count = 0;
    // (element, depth, notification group index)
    let mut queue: VecDeque<(CFRetained<AXUIElement>, usize, Option<usize>)> = VecDeque::new();
    queue.push_back((
        with_timeout(CFRetained::from(window), ELEMENT_TIMEOUT_S),
        0,
        None,
    ));
    while let Some((el, depth, mut group)) = queue.pop_front() {
        let role = string(&el, "AXRole")?;
        if role.as_deref() == Some("AXStaticText") {
            if let Some(text) = string(&el, "AXValue")? {
                count += 1;
                if count > BANNER_MAX_TEXTS {
                    return None;
                }
                match group {
                    Some(g) => groups[g].push(text),
                    None => loose.push(text),
                }
            }
            continue;
        }
        if string(&el, "AXSubrole")?.is_some_and(|s| s.starts_with(NOTIFICATION_SUBROLE)) {
            groups.push(Vec::new());
            group = Some(groups.len() - 1);
        }
        if depth >= MAX_DEPTH {
            continue;
        }
        if Instant::now() >= deadline {
            return None;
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
            queue.push_back((with_timeout(child, ELEMENT_TIMEOUT_S), depth + 1, group));
        }
    }
    // Empty notification elements (a stack holding others) are not notifications.
    groups.retain(|g| !g.is_empty());
    Some((loose, groups))
}
