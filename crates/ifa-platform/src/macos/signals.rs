//! Power and lock events (NSWorkspace and distributed notifications) and the quiet-moment
//! probe. Every call here is prompt-free: device and process *status* reads only (CoreMediaIO,
//! CoreAudio), window bounds and owner pid (never names or contents), running bundle ids.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::NonNull;
use std::sync::Arc;

use block2::RcBlock;
use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, TCFType};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_app_kit::{
    NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceWillSleepNotification,
};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSNotificationCenter, NSObjectProtocol,
    NSOperatingSystemVersion, NSProcessInfo, NSString,
};

use crate::{PowerCallback, PowerEvent, QuietRaw, Rect, Result, SignalsGuard, SystemSignals};

pub struct MacSignals;

type Token = Retained<ProtocolObject<dyn NSObjectProtocol>>;

struct Observers(Vec<(Retained<NSNotificationCenter>, Token)>);

// SAFETY: NSNotificationCenter is documented thread-safe; the tokens are only handed back to
// `removeObserver:` on their own center.
unsafe impl Send for Observers {}

impl Drop for Observers {
    fn drop(&mut self) {
        for (center, token) in &self.0 {
            // SAFETY: `token` was returned by `addObserverForName:…` on this center.
            unsafe { center.removeObserver(AsRef::<AnyObject>::as_ref(&**token)) };
        }
    }
}

impl SystemSignals for MacSignals {
    fn subscribe(&self, on_event: PowerCallback) -> Result<SignalsGuard> {
        let cb: Arc<dyn Fn(PowerEvent) + Send + Sync> = on_event.into();
        let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
        let distributed: Retained<NSNotificationCenter> =
            Retained::into_super(NSDistributedNotificationCenter::defaultCenter());
        let locked = NSString::from_str("com.apple.screenIsLocked");
        let unlocked = NSString::from_str("com.apple.screenIsUnlocked");
        // SAFETY: framework-provided notification name constants.
        let (sleep, wake) = unsafe {
            (
                NSWorkspaceWillSleepNotification,
                NSWorkspaceDidWakeNotification,
            )
        };
        let wanted = [
            (&workspace, sleep, PowerEvent::Sleep),
            (&workspace, wake, PowerEvent::Wake),
            (&distributed, &*locked, PowerEvent::Lock),
            (&distributed, &*unlocked, PowerEvent::Unlock),
        ];
        let mut observers = Observers(Vec::new());
        for (center, name, event) in wanted {
            let cb = cb.clone();
            // A panic must not unwind through the Objective-C caller (that would abort).
            let block = RcBlock::new(move |_: NonNull<NSNotification>| {
                let _ = catch_unwind(AssertUnwindSafe(|| cb(event)));
            });
            // SAFETY: no object filter; nil queue runs the block on the posting (main) thread.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
            };
            observers.0.push((center.clone(), token));
        }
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
/// layer, owner pid and bounds keys, which need no screen-recording permission.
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

fn displays() -> Vec<Rect> {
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
            Rect {
                x: b.x,
                y: b.y,
                width: b.width,
                height: b.height,
            }
        })
        .collect()
}
