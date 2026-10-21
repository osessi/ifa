//! macOS activity tracker. App switches, sleep and session changes come from `NSWorkspace`
//! notifications, screen lock from distributed notifications; window titles come from Accessibility, read only when the permission is
//! already granted (`AXIsProcessTrusted`, which never prompts) and the core allows it for the
//! app. Input idle time comes from `CGEventSourceSecondsSinceLastEventType` (no permission, no
//! event read). No timer, no polling here.
//!
//! Threading: every observer runs on the main queue, and the Accessibility observer lives on
//! the main run loop, so all tracker state is touched on the main thread only (teardown too).

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use block2::RcBlock;
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::runloop::{
    kCFRunLoopCommonModes, CFRunLoop, CFRunLoopSource, CFRunLoopSourceRef,
};
use core_foundation::string::{CFString, CFStringRef};
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{
    NSWorkspace, NSWorkspaceDidActivateApplicationNotification,
    NSWorkspaceScreensDidSleepNotification, NSWorkspaceScreensDidWakeNotification,
    NSWorkspaceSessionDidBecomeActiveNotification, NSWorkspaceSessionDidResignActiveNotification,
};
use objc2_foundation::{
    ns_string, NSBundle, NSDistributedNotificationCenter, NSNotification, NSNotificationCenter,
    NSNotificationName, NSOperationQueue,
};

use crate::{ActivityTracker, FocusChange, Result, TitleGate, TrackerGuard};

type AXUIElementRef = *const c_void;
type AXObserverRef = *const c_void;
type AXObserverCallback =
    unsafe extern "C" fn(AXObserverRef, AXUIElementRef, CFStringRef, *mut c_void);

const AX_SUCCESS: i32 = 0;
/// An app that does not answer must not freeze the main thread.
const AX_TIMEOUT_SECS: f32 = 0.25;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateApplication(pid: libc::pid_t) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, timeout: f32) -> i32;
    fn AXObserverCreate(
        pid: libc::pid_t,
        callback: AXObserverCallback,
        observer: *mut AXObserverRef,
    ) -> i32;
    fn AXObserverAddNotification(
        observer: AXObserverRef,
        element: AXUIElementRef,
        notification: CFStringRef,
        refcon: *mut c_void,
    ) -> i32;
    fn AXObserverGetRunLoopSource(observer: AXObserverRef) -> CFRunLoopSourceRef;
}

/// `kCGEventSourceStateCombinedSessionState`.
const COMBINED_SESSION_STATE: i32 = 0;
/// `kCGAnyInputEventType`.
const ANY_INPUT_EVENT: u32 = !0;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Runs code called by macOS: a panic must not unwind into Objective-C or C frames (the
/// default hook has already reported it).
fn guarded(f: impl FnOnce()) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
}

fn ax_trusted() -> bool {
    // SAFETY: no arguments; only reads the permission state, never prompts.
    unsafe { AXIsProcessTrusted() != 0 }
}

/// Accessibility observer on the front app; removed from the main run loop when dropped.
struct AxWatch {
    app: CFType,
    _observer: CFType,
    source: CFRunLoopSource,
}

// SAFETY: created, used and dropped on the main thread only (see the module note).
unsafe impl Send for AxWatch {}

impl Drop for AxWatch {
    fn drop(&mut self) {
        // SAFETY: reading a CF constant.
        CFRunLoop::get_main().remove_source(&self.source, unsafe { kCFRunLoopCommonModes });
    }
}

impl AxWatch {
    /// Watches focused-window and title changes of `pid`; `refcon` is handed to the callback.
    fn new(pid: libc::pid_t, refcon: *const Inner) -> Option<Self> {
        // SAFETY: plain CF/AX calls; every returned object is owned (create rule) and wrapped
        // so it is released once.
        unsafe {
            let app = AXUIElementCreateApplication(pid);
            if app.is_null() {
                return None;
            }
            let app = CFType::wrap_under_create_rule(app);
            AXUIElementSetMessagingTimeout(app.as_CFTypeRef(), AX_TIMEOUT_SECS);
            let mut observer: AXObserverRef = std::ptr::null();
            if AXObserverCreate(pid, on_ax_event, &mut observer) != AX_SUCCESS || observer.is_null()
            {
                return None;
            }
            let observer = CFType::wrap_under_create_rule(observer);
            for name in ["AXFocusedWindowChanged", "AXTitleChanged"] {
                AXObserverAddNotification(
                    observer.as_CFTypeRef(),
                    app.as_CFTypeRef(),
                    CFString::from_static_string(name).as_concrete_TypeRef(),
                    refcon as *mut c_void,
                );
            }
            let source = AXObserverGetRunLoopSource(observer.as_CFTypeRef());
            if source.is_null() {
                return None;
            }
            let source = CFRunLoopSource::wrap_under_get_rule(source);
            CFRunLoop::get_main().add_source(&source, kCFRunLoopCommonModes);
            Some(Self {
                app,
                _observer: observer,
                source,
            })
        }
    }

    fn copy_attribute(element: CFTypeRef, name: &'static str) -> Option<CFType> {
        let mut value: CFTypeRef = std::ptr::null();
        // SAFETY: `value` is owned by us on success (copy rule) and wrapped once.
        unsafe {
            let err = AXUIElementCopyAttributeValue(
                element,
                CFString::from_static_string(name).as_concrete_TypeRef(),
                &mut value,
            );
            (err == AX_SUCCESS && !value.is_null()).then(|| CFType::wrap_under_create_rule(value))
        }
    }

    /// Title of the app's focused window.
    fn title(&self) -> Option<String> {
        let window = Self::copy_attribute(self.app.as_CFTypeRef(), "AXFocusedWindow")?;
        // SAFETY: `window` is a live AX element; the timeout is per element, not inherited.
        unsafe { AXUIElementSetMessagingTimeout(window.as_CFTypeRef(), AX_TIMEOUT_SECS) };
        Self::copy_attribute(window.as_CFTypeRef(), "AXTitle")?
            .downcast::<CFString>()
            .map(|s| s.to_string())
    }
}

struct Inner {
    sink: Arc<dyn Fn(FocusChange) + Send + Sync>,
    active: AtomicBool,
    /// Screen locked: nothing is tracked until it unlocks (a wake behind the lock is ignored).
    locked: AtomicBool,
    own_bundle_id: Option<String>,
    may_read_title: TitleGate,
    ax: Mutex<Option<AxWatch>>,
}

impl Inner {
    fn on_activate(self: &Arc<Self>) {
        if !self.active.load(Ordering::SeqCst) || self.locked.load(Ordering::SeqCst) {
            return;
        }
        let front = NSWorkspace::sharedWorkspace().frontmostApplication();
        let Some(front) = front else {
            return self.on_idle();
        };
        let bundle_id = front
            .bundleIdentifier()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let app = front.localizedName().map(|s| s.to_string());
        // Ifa itself is not tracked (by pid too: a dev build has no bundle id): time spent in
        // it closes the previous session.
        let is_self = front.processIdentifier() == std::process::id() as libc::pid_t
            || self.own_bundle_id.as_deref() == Some(bundle_id.as_str());
        let Some(app) = app.filter(|_| !is_self) else {
            return self.on_idle();
        };
        // No Accessibility observer at all on apps whose titles are off limits.
        let watch = if ax_trusted() && (self.may_read_title)(&bundle_id) {
            AxWatch::new(front.processIdentifier(), Arc::as_ptr(self))
        } else {
            None
        };
        let title = watch.as_ref().and_then(AxWatch::title);
        *self.ax.lock().unwrap_or_else(|e| e.into_inner()) = watch;
        (self.sink)(FocusChange::Focus {
            at_ms: now_ms(),
            app,
            bundle_id,
            title,
        });
    }

    fn on_idle(&self) {
        self.ax.lock().unwrap_or_else(|e| e.into_inner()).take();
        if self.active.load(Ordering::SeqCst) {
            (self.sink)(FocusChange::Idle { at_ms: now_ms() });
        }
    }

    fn on_title(&self) {
        if !self.active.load(Ordering::SeqCst) {
            return;
        }
        let title = match &*self.ax.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(watch) => watch.title(),
            None => return,
        };
        (self.sink)(FocusChange::Title {
            at_ms: now_ms(),
            title,
        });
    }
}

unsafe extern "C" fn on_ax_event(
    _observer: AXObserverRef,
    _element: AXUIElementRef,
    _notification: CFStringRef,
    refcon: *mut c_void,
) {
    // SAFETY: `refcon` points to the `Inner` kept alive by the guard or by the teardown block,
    // which removes this observer (on the main thread, like this callback) before letting go.
    if let Some(inner) = unsafe { (refcon as *const Inner).as_ref() } {
        guarded(|| inner.on_title());
    }
}

/// Real tracker.
pub struct MacActivity;

type ObserverToken = Retained<ProtocolObject<dyn NSObjectProtocol>>;

struct MacGuard {
    inner: Arc<Inner>,
    tokens: Vec<(Retained<NSNotificationCenter>, ObserverToken)>,
}

// SAFETY: the tokens are only passed back to `NSNotificationCenter::removeObserver`, which is
// thread-safe; `Inner`'s Accessibility state is released on the main queue.
unsafe impl Send for MacGuard {}

impl TrackerGuard for MacGuard {}

impl Drop for MacGuard {
    fn drop(&mut self) {
        self.inner.active.store(false, Ordering::SeqCst);
        for (center, token) in &self.tokens {
            // SAFETY: tokens returned by this center's `addObserverForName…`.
            unsafe { center.removeObserver(token.as_ref()) };
        }
        let inner = self.inner.clone();
        let teardown = RcBlock::new(move || {
            guarded(|| drop(inner.ax.lock().unwrap_or_else(|e| e.into_inner()).take()));
        });
        // SAFETY: the block only touches thread-safe state and runs on the main thread.
        unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&teardown) };
    }
}

impl ActivityTracker for MacActivity {
    fn idle_seconds(&self) -> Option<f64> {
        // SAFETY: plain value call.
        let s = unsafe {
            CGEventSourceSecondsSinceLastEventType(COMBINED_SESSION_STATE, ANY_INPUT_EVENT)
        };
        s.is_finite().then_some(s.max(0.0))
    }

    fn start(
        &self,
        sink: Arc<dyn Fn(FocusChange) + Send + Sync>,
        may_read_title: TitleGate,
    ) -> Result<Box<dyn TrackerGuard>> {
        let inner = Arc::new(Inner {
            sink,
            may_read_title,
            active: AtomicBool::new(true),
            locked: AtomicBool::new(false),
            own_bundle_id: NSBundle::mainBundle()
                .bundleIdentifier()
                .map(|s| s.to_string()),
            ax: Mutex::new(None),
        });
        let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
        let distributed = Retained::into_super(NSDistributedNotificationCenter::defaultCenter());
        let queue = NSOperationQueue::mainQueue();
        #[derive(Clone, Copy)]
        enum On {
            Activate,
            Idle,
            Lock,
            Unlock,
        }
        let observe = |center: &Retained<NSNotificationCenter>, name: &NSNotificationName, on| {
            let inner = inner.clone();
            let block = RcBlock::new(move |_: NonNull<NSNotification>| {
                guarded(|| match on {
                    On::Activate => inner.on_activate(),
                    On::Idle => inner.on_idle(),
                    On::Lock => {
                        inner.locked.store(true, Ordering::SeqCst);
                        inner.on_idle()
                    }
                    On::Unlock => {
                        inner.locked.store(false, Ordering::SeqCst);
                        inner.on_activate()
                    }
                })
            });
            // SAFETY: the block captures only `Send + Sync` state and runs on the main queue.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    None,
                    Some(&queue),
                    &block,
                )
            };
            (center.clone(), token)
        };
        // SAFETY: reading AppKit's notification name constants.
        let tokens = unsafe {
            vec![
                observe(
                    &workspace,
                    NSWorkspaceDidActivateApplicationNotification,
                    On::Activate,
                ),
                observe(
                    &workspace,
                    NSWorkspaceScreensDidWakeNotification,
                    On::Activate,
                ),
                observe(
                    &workspace,
                    NSWorkspaceSessionDidBecomeActiveNotification,
                    On::Activate,
                ),
                observe(&workspace, NSWorkspaceScreensDidSleepNotification, On::Idle),
                observe(
                    &workspace,
                    NSWorkspaceSessionDidResignActiveNotification,
                    On::Idle,
                ),
                observe(
                    &distributed,
                    ns_string!("com.apple.screenIsLocked"),
                    On::Lock,
                ),
                observe(
                    &distributed,
                    ns_string!("com.apple.screenIsUnlocked"),
                    On::Unlock,
                ),
            ]
        };
        // The app already in front when tracking starts.
        let first = inner.clone();
        let block = RcBlock::new(move || guarded(|| first.on_activate()));
        // SAFETY: as above.
        unsafe { queue.addOperationWithBlock(&block) };
        Ok(Box::new(MacGuard { inner, tokens }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SessionAggregator, TrackFilter};

    #[test]
    fn guarded_swallows_a_panic() {
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        guarded(|| panic!("boom"));
        std::panic::set_hook(hook);
        let mut ran = false;
        guarded(|| ran = true);
        assert!(ran);
    }

    /// Owner only, on the main thread so the main queue runs:
    /// `cargo test -p ifa-platform owner_tracks_real_switches -- --ignored --test-threads=1 --nocapture`,
    /// then switch apps for 30 s. Without the Accessibility permission titles stay empty.
    #[test]
    #[ignore]
    fn owner_tracks_real_switches() {
        assert!(
            objc2_foundation::NSThread::isMainThread_class(),
            "run with --test-threads=1"
        );
        let agg = Arc::new(Mutex::new(SessionAggregator::new(TrackFilter::defaults())));
        let sink_agg = agg.clone();
        let guard = MacActivity
            .start(
                Arc::new(move |c| {
                    println!("{c:?}");
                    if let Some(s) = sink_agg.lock().unwrap().push(c) {
                        println!("SESSION {}", serde_json::to_string(&s).unwrap());
                    }
                }),
                Arc::new(|_| true),
            )
            .unwrap();
        CFRunLoop::run_in_mode(
            // SAFETY: reading a CF constant.
            unsafe { core_foundation::runloop::kCFRunLoopDefaultMode },
            std::time::Duration::from_secs(30),
            false,
        );
        drop(guard);
    }
}
