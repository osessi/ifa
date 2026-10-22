//! Power and lock events (NSWorkspace and the distributed notification center) and the quiet-moment
//! probe. Every call here is prompt-free: device and process *status* reads only (CoreMediaIO,
//! CoreAudio), window bounds and owner pid (never names or contents), running bundle ids.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::NonNull;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;
use std::time::Duration;

use block2::RcBlock;
use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{sel, MainThreadMarker};
use objc2_app_kit::{
    NSScreen, NSWorkspace, NSWorkspaceDidActivateApplicationNotification,
    NSWorkspaceDidWakeNotification, NSWorkspaceWillSleepNotification,
};
use objc2_foundation::{
    ns_string, NSNotification, NSNotificationCenter, NSNumber, NSObjectProtocol,
    NSOperatingSystemVersion, NSProcessInfo, NSSystemTimeZoneDidChangeNotification,
};

use crate::{
    AppCallback, Display, PowerCallback, PowerEvent, QuietRaw, Rect, Result, SignalsGuard,
    SystemSignals,
};

pub struct MacSignals;

type Callback = Arc<dyn Fn(PowerEvent) + Send + Sync>;
type Token = Retained<ProtocolObject<dyn NSObjectProtocol>>;

const SCREEN_LOCKED: &str = "com.apple.screenIsLocked";
const SCREEN_UNLOCKED: &str = "com.apple.screenIsUnlocked";

/// Calls the callback, never letting a panic unwind into the framework caller (an abort).
fn deliver(cb: &Callback, event: PowerEvent) {
    if catch_unwind(AssertUnwindSafe(|| cb(event))).is_err() {
        log::error!("power event callback panicked ({event:?})");
    }
}

type CFNotificationCallback =
    extern "C" fn(*mut c_void, *mut c_void, CFStringRef, *const c_void, CFDictionaryRef);

/// `CFNotificationSuspensionBehaviorDeliverImmediately`: delivered even while Ifa is not the
/// active app (it rarely is when the owner locks the screen).
const DELIVER_IMMEDIATELY: isize = 4;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFNotificationCenterGetDistributedCenter() -> *mut c_void;
    fn CFNotificationCenterAddObserver(
        center: *mut c_void,
        observer: *const c_void,
        callback: CFNotificationCallback,
        name: CFStringRef,
        object: *const c_void,
        suspension_behavior: isize,
    );
    fn CFNotificationCenterRemoveEveryObserver(center: *mut c_void, observer: *const c_void);
}

extern "C" fn on_screen_lock(
    _center: *mut c_void,
    observer: *mut c_void,
    name: CFStringRef,
    _object: *const c_void,
    _info: CFDictionaryRef,
) {
    if observer.is_null() || name.is_null() {
        return;
    }
    // SAFETY: `observer` is the boxed callback of a live `Observers` (removed before it drops);
    // `name` is a valid CFString for the duration of the call.
    let (cb, name) = unsafe {
        (
            &*(observer as *const Callback),
            CFString::wrap_under_get_rule(name).to_string(),
        )
    };
    match name.as_str() {
        SCREEN_LOCKED => deliver(cb, PowerEvent::Lock),
        SCREEN_UNLOCKED => deliver(cb, PowerEvent::Unlock),
        _ => {}
    }
}

struct Observers {
    /// In-process centers (NSWorkspace, default).
    workspace: Vec<(Retained<NSNotificationCenter>, Token)>,
    /// Observer pointer of the distributed-center registrations.
    lock_cb: Box<Callback>,
}

// SAFETY: NSNotificationCenter and CFNotificationCenter are documented thread-safe; tokens and
// the observer pointer are only handed back to their own center for removal.
unsafe impl Send for Observers {}

impl Drop for Observers {
    fn drop(&mut self) {
        for (center, token) in &self.workspace {
            // SAFETY: `token` was returned by `addObserverForName:…` on this center.
            unsafe { center.removeObserver(AsRef::<AnyObject>::as_ref(&**token)) };
        }
        // SAFETY: removes the registrations made with this observer pointer, before the box
        // it points to is freed.
        unsafe {
            CFNotificationCenterRemoveEveryObserver(
                CFNotificationCenterGetDistributedCenter(),
                &*self.lock_cb as *const Callback as *const c_void,
            )
        };
    }
}

impl SystemSignals for MacSignals {
    fn subscribe(&self, on_event: PowerCallback) -> Result<SignalsGuard> {
        let cb: Callback = on_event.into();
        let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
        let local = NSNotificationCenter::defaultCenter();
        // SAFETY: framework-provided notification name constants.
        let (sleep, wake, zone) = unsafe {
            (
                NSWorkspaceWillSleepNotification,
                NSWorkspaceDidWakeNotification,
                NSSystemTimeZoneDidChangeNotification,
            )
        };
        let mut observers = Observers {
            workspace: Vec::new(),
            lock_cb: Box::new(cb.clone()),
        };
        for (center, name, event) in [
            (&workspace, sleep, PowerEvent::Sleep),
            (&workspace, wake, PowerEvent::Wake),
            (&local, zone, PowerEvent::TimeZone),
        ] {
            let cb = cb.clone();
            let block = RcBlock::new(move |_: NonNull<NSNotification>| deliver(&cb, event));
            // SAFETY: no object filter; nil queue runs the block on the posting (main) thread.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
            };
            observers.workspace.push((center.clone(), token));
        }
        let observer = &*observers.lock_cb as *const Callback as *const c_void;
        for name in [SCREEN_LOCKED, SCREEN_UNLOCKED] {
            let name = CFString::new(name);
            // SAFETY: `observer` stays valid until `Observers` removes it; the center copies
            // `name`. Delivered on the main thread's run loop.
            unsafe {
                CFNotificationCenterAddObserver(
                    CFNotificationCenterGetDistributedCenter(),
                    observer,
                    on_screen_lock,
                    name.as_concrete_TypeRef(),
                    std::ptr::null(),
                    DELIVER_IMMEDIATELY,
                )
            };
        }
        Ok(SignalsGuard::new(move || drop(observers)))
    }

    fn subscribe_apps(&self, on_app: AppCallback) -> Result<SignalsGuard> {
        let cb: Arc<dyn Fn(String) + Send + Sync> = on_app.into();
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let block = RcBlock::new(move |_: NonNull<NSNotification>| {
            // The front app's bundle id only: no window, no title.
            let Some(bundle_id) = NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .and_then(|a| a.bundleIdentifier())
                .map(|b| b.to_string())
            else {
                return;
            };
            if catch_unwind(AssertUnwindSafe(|| cb(bundle_id))).is_err() {
                log::error!("app activation callback panicked");
            }
        });
        // SAFETY: framework-provided name constant; nil queue runs the block on the posting
        // (main) thread.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
                None,
                &block,
            )
        };
        let observers = Observers {
            workspace: vec![(center, token)],
            lock_cb: Box::new(Arc::new(|_| {})),
        };
        Ok(SignalsGuard::new(move || drop(observers)))
    }

    fn quiet(&self) -> QuietRaw {
        let workspace = NSWorkspace::sharedWorkspace();
        let front_pid = workspace
            .frontmostApplication()
            .map(|a| a.processIdentifier());
        QuietRaw {
            camera_running: camera_running(),
            front_window: front_pid.and_then(front_window),
            displays: displays(),
            running_bundles: workspace
                .runningApplications()
                .iter()
                .filter_map(|a| a.bundleIdentifier().map(|b| b.to_string()))
                .collect(),
            mic_in_use_by_other: mic_in_use_by_other(),
        }
    }

    fn screen_locked(&self) -> Option<bool> {
        // SAFETY: returns a dictionary we own (create rule), or null outside a GUI session.
        let dict = unsafe { CGSessionCopyCurrentDictionary() };
        if dict.is_null() {
            return None;
        }
        let dict: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_create_rule(dict) };
        // The key is present only while the screen is locked.
        Some(
            dict.find(CFString::from_static_string("CGSSessionScreenIsLocked"))
                .and_then(|v| v.downcast::<CFBoolean>())
                .is_some_and(bool::from),
        )
    }
}

#[repr(C)]
struct PropAddr {
    selector: u32,
    scope: u32,
    element: u32,
}

const fn fourcc(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

const SYSTEM_OBJECT: u32 = 1;
const SCOPE_GLOBAL: u32 = fourcc(b"glob");
const ELEMENT_MAIN: u32 = 0;

#[link(name = "CoreMediaIO", kind = "framework")]
extern "C" {
    fn CMIOObjectGetPropertyDataSize(
        obj: u32,
        addr: *const PropAddr,
        qualifier_size: u32,
        qualifier: *const c_void,
        data_size: *mut u32,
    ) -> i32;
    fn CMIOObjectGetPropertyData(
        obj: u32,
        addr: *const PropAddr,
        qualifier_size: u32,
        qualifier: *const c_void,
        data_size: u32,
        data_used: *mut u32,
        data: *mut c_void,
    ) -> i32;
}

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyDataSize(
        obj: u32,
        addr: *const PropAddr,
        qualifier_size: u32,
        qualifier: *const c_void,
        data_size: *mut u32,
    ) -> i32;
    fn AudioObjectGetPropertyData(
        obj: u32,
        addr: *const PropAddr,
        qualifier_size: u32,
        qualifier: *const c_void,
        io_data_size: *mut u32,
        data: *mut c_void,
    ) -> i32;
}

#[repr(C)]
#[derive(Default)]
struct CGRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
    fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut CGRect) -> bool;
    fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
}

/// Object ids listed by `selector` on the system object (`get_size`/`get_data` wrap the
/// CoreMediaIO or CoreAudio call).
fn object_list(
    selector: u32,
    get_size: impl Fn(&PropAddr, &mut u32) -> i32,
    get_data: impl Fn(&PropAddr, &mut u32, *mut c_void) -> i32,
) -> Option<Vec<u32>> {
    let addr = PropAddr {
        selector,
        scope: SCOPE_GLOBAL,
        element: ELEMENT_MAIN,
    };
    let mut size = 0u32;
    if get_size(&addr, &mut size) != 0 {
        return None;
    }
    let mut ids = vec![0u32; size as usize / 4];
    let mut used = (ids.len() * 4) as u32;
    if get_data(&addr, &mut used, ids.as_mut_ptr().cast()) != 0 {
        return None;
    }
    ids.truncate(used as usize / 4);
    Some(ids)
}

/// Any camera running in any process (`kCMIODevicePropertyDeviceIsRunningSomewhere`); never
/// opens a device.
fn camera_running() -> bool {
    // SAFETY (both closures): valid address, size and buffer of at least `size` bytes.
    let devices = object_list(
        fourcc(b"dev#"),
        |a, size| unsafe {
            CMIOObjectGetPropertyDataSize(SYSTEM_OBJECT, a, 0, std::ptr::null(), size)
        },
        |a, used, buf| unsafe {
            CMIOObjectGetPropertyData(SYSTEM_OBJECT, a, 0, std::ptr::null(), *used, used, buf)
        },
    );
    let running = PropAddr {
        selector: fourcc(b"gone"),
        scope: SCOPE_GLOBAL,
        element: ELEMENT_MAIN,
    };
    devices.unwrap_or_default().into_iter().any(|dev| {
        let (mut value, mut used) = (0u32, 0u32);
        // SAFETY: 4-byte UInt32 out-parameter.
        let status = unsafe {
            CMIOObjectGetPropertyData(
                dev,
                &running,
                0,
                std::ptr::null(),
                4,
                &mut used,
                (&mut value as *mut u32).cast(),
            )
        };
        status == 0 && value != 0
    })
}

fn audio_u32(obj: u32, selector: u32) -> Option<u32> {
    let addr = PropAddr {
        selector,
        scope: SCOPE_GLOBAL,
        element: ELEMENT_MAIN,
    };
    let (mut value, mut size) = (0u32, 4u32);
    // SAFETY: 4-byte out-parameter (pid_t and UInt32 are both 4 bytes).
    let status = unsafe {
        AudioObjectGetPropertyData(
            obj,
            &addr,
            0,
            std::ptr::null(),
            &mut size,
            (&mut value as *mut u32).cast(),
        )
    };
    (status == 0).then_some(value)
}

/// Whether a process other than this one is capturing audio input (CoreAudio process objects,
/// macOS 14.4+); `None` when the system cannot tell.
fn mic_in_use_by_other() -> Option<bool> {
    let v14_4 = NSOperatingSystemVersion {
        majorVersion: 14,
        minorVersion: 4,
        patchVersion: 0,
    };
    if !NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(v14_4) {
        return None;
    }
    // SAFETY (both closures): valid address, size and buffer of at least `size` bytes.
    let procs = object_list(
        fourcc(b"prs#"),
        |a, size| unsafe {
            AudioObjectGetPropertyDataSize(SYSTEM_OBJECT, a, 0, std::ptr::null(), size)
        },
        |a, used, buf| unsafe {
            AudioObjectGetPropertyData(SYSTEM_OBJECT, a, 0, std::ptr::null(), used, buf)
        },
    )?;
    let me = std::process::id();
    Some(procs.into_iter().any(|p| {
        audio_u32(p, fourcc(b"ppid")).is_some_and(|pid| pid != me)
            && audio_u32(p, fourcc(b"piri")).is_some_and(|v| v != 0)
    }))
}

const ON_SCREEN_ONLY: u32 = 1 << 0;
const EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;

/// Bounds of the first (frontmost) layer-0 on-screen window owned by `pid`. Reads only the
/// layer, owner pid and bounds keys, which need no screen-recording permission. Limits: a
/// full-screen app whose front window is not at layer 0, or whose topmost window is a small
/// palette, reads as not full screen.
fn front_window(pid: i32) -> Option<Rect> {
    // SAFETY: create-rule CFArray of CFDictionary, or null.
    let raw = unsafe { CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP_ELEMENTS, 0) };
    if raw.is_null() {
        return None;
    }
    let windows: CFArray<CFDictionary<CFString, CFType>> =
        unsafe { TCFType::wrap_under_create_rule(raw) };
    let int = |d: &CFDictionary<CFString, CFType>, k: &'static str| {
        d.find(CFString::from_static_string(k))
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|n| n.to_i64())
    };
    windows.iter().find_map(|w| {
        if int(&w, "kCGWindowLayer") != Some(0) || int(&w, "kCGWindowOwnerPID") != Some(pid as i64)
        {
            return None;
        }
        let bounds = w.find(CFString::from_static_string("kCGWindowBounds"))?;
        let mut r = CGRect::default();
        // SAFETY: the value is the window's bounds dictionary; `r` is a valid out-parameter.
        let ok = unsafe {
            CGRectMakeWithDictionaryRepresentation(bounds.as_CFTypeRef() as CFDictionaryRef, &mut r)
        };
        ok.then_some(Rect {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        })
    })
}

#[link(name = "System")]
extern "C" {
    static _dispatch_main_q: u8;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

type Insets = Vec<(u32, f64)>;

/// Top safe-area inset of each screen, by display id. `NSScreen` is main-thread only.
fn read_insets(mtm: MainThreadMarker) -> Insets {
    NSScreen::screens(mtm)
        .iter()
        .filter_map(|screen| {
            let id = screen
                .deviceDescription()
                .objectForKey(ns_string!("NSScreenNumber"))?
                .downcast::<NSNumber>()
                .ok()?
                .unsignedIntValue();
            // `safeAreaInsets` exists from macOS 12; earlier Macs have no notch.
            let top = if screen.respondsToSelector(sel!(safeAreaInsets)) {
                screen.safeAreaInsets().top
            } else {
                0.0
            };
            Some((id, top))
        })
        .collect()
}

extern "C" fn read_insets_on_main(context: *mut c_void) {
    // SAFETY: `context` is the sender boxed by `top_insets`, handed over exactly once.
    let tx = unsafe { Box::from_raw(context as *mut SyncSender<Insets>) };
    let insets = catch_unwind(|| MainThreadMarker::new().map(read_insets))
        .ok()
        .flatten();
    let _ = tx.send(insets.unwrap_or_default());
}

/// Insets read on the main thread (directly, or through the main queue with a short wait);
/// empty if the main thread does not answer in time.
fn top_insets() -> Insets {
    if let Some(mtm) = MainThreadMarker::new() {
        return read_insets(mtm);
    }
    let (tx, rx) = sync_channel(1);
    let context = Box::into_raw(Box::new(tx)) as *mut c_void;
    // SAFETY: the main queue object is a process-wide static; `context` is consumed once by
    // `read_insets_on_main`.
    unsafe {
        dispatch_async_f(
            std::ptr::addr_of!(_dispatch_main_q).cast(),
            context,
            read_insets_on_main,
        )
    };
    rx.recv_timeout(Duration::from_millis(500))
        .unwrap_or_default()
}

fn displays() -> Vec<Display> {
    let insets = top_insets();
    let mut ids = [0u32; 32];
    let mut count = 0u32;
    // SAFETY: buffer of `ids.len()` display ids.
    if unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) } != 0 {
        return Vec::new();
    }
    ids[..count as usize]
        .iter()
        .map(|&d| {
            // SAFETY: plain value call on an active display id.
            let b = unsafe { CGDisplayBounds(d) };
            Display {
                bounds: Rect {
                    x: b.x,
                    y: b.y,
                    width: b.width,
                    height: b.height,
                },
                top_inset: insets
                    .iter()
                    .find(|(id, _)| *id == d)
                    .map_or(0.0, |(_, top)| *top),
            }
        })
        .collect()
}
