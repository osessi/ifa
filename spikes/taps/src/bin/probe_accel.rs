//! Owner-run, Apple Silicon only. Lists the motion-sensor HID services (vendor usage page 0xFF00,
//! usage 3 = accelerometer) without opening them; with `--read` it opens the first one and counts
//! input reports for 3 s. Opening may show an Input Monitoring prompt or fail without root;
//! root is a NO-GO and is never asked for.
#![allow(non_upper_case_globals)]
use std::ffi::{c_void, CString};

type CFRef = *const c_void;
#[repr(C)]
struct CFDictCallbacks([usize; 6]);

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFTypeDictionaryKeyCallBacks: CFDictCallbacks;
    static kCFTypeDictionaryValueCallBacks: CFDictCallbacks;
    static kCFRunLoopDefaultMode: CFRef;
    fn CFDictionaryCreateMutable(a: CFRef, cap: isize, k: *const CFDictCallbacks, v: *const CFDictCallbacks) -> *mut c_void;
    fn CFDictionarySetValue(d: *mut c_void, k: CFRef, v: CFRef);
    fn CFNumberCreate(a: CFRef, t: isize, v: *const c_void) -> CFRef;
    fn CFStringCreateWithCString(a: CFRef, s: *const i8, enc: u32) -> CFRef;
    fn CFSetGetCount(s: CFRef) -> isize;
    fn CFSetGetValues(s: CFRef, out: *mut CFRef);
    fn CFRunLoopGetCurrent() -> CFRef;
    fn CFRunLoopRunInMode(mode: CFRef, secs: f64, ret: u8) -> i32;
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOHIDManagerCreate(a: CFRef, opts: u32) -> CFRef;
    fn IOHIDManagerSetDeviceMatching(m: CFRef, d: CFRef);
    fn IOHIDManagerCopyDevices(m: CFRef) -> CFRef;
    fn IOHIDDeviceOpen(d: CFRef, opts: u32) -> i32;
    fn IOHIDDeviceScheduleWithRunLoop(d: CFRef, rl: CFRef, mode: CFRef);
    fn IOHIDDeviceRegisterInputReportCallback(
        d: CFRef,
        report: *mut u8,
        len: isize,
        cb: extern "C" fn(*mut c_void, i32, *mut c_void, u32, u32, *mut u8, isize),
        ctx: *mut c_void,
    );
}

fn cfstr(s: &str) -> CFRef {
    let c = CString::new(s).unwrap();
    unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), 0x0800_0100) }
}
fn cfnum(v: i32) -> CFRef {
    unsafe { CFNumberCreate(std::ptr::null(), 3, &v as *const i32 as *const c_void) }
}

static REPORTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
extern "C" fn on_report(_: *mut c_void, _: i32, _: *mut c_void, _: u32, _: u32, _: *mut u8, _: isize) {
    REPORTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn main() {
    let read = std::env::args().any(|a| a == "--read");
    unsafe {
        let m = IOHIDManagerCreate(std::ptr::null(), 0);
        let d = CFDictionaryCreateMutable(std::ptr::null(), 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
        CFDictionarySetValue(d, cfstr("PrimaryUsagePage"), cfnum(0xFF00));
        CFDictionarySetValue(d, cfstr("PrimaryUsage"), cfnum(3));
        IOHIDManagerSetDeviceMatching(m, d);
        let set = IOHIDManagerCopyDevices(m);
        let n = if set.is_null() { 0 } else { CFSetGetCount(set) };
        println!("motion sensor HID services: {n}");
        if n == 0 {
            println!("accelerometer: not present (Intel Mac or unsupported model) -> NO-GO on this machine");
            return;
        }
        if !read {
            println!("run again with --read to try opening it (may prompt for Input Monitoring)");
            return;
        }
        let mut devs = vec![std::ptr::null(); n as usize];
        CFSetGetValues(set, devs.as_mut_ptr());
        let r = IOHIDDeviceOpen(devs[0], 0);
        println!("IOHIDDeviceOpen: 0x{r:08x} ({})", if r == 0 { "ok" } else { "refused: likely needs root or Input Monitoring" });
        if r != 0 {
            return;
        }
        let buf = Box::leak(vec![0u8; 64].into_boxed_slice());
        IOHIDDeviceRegisterInputReportCallback(devs[0], buf.as_mut_ptr(), buf.len() as isize, on_report, std::ptr::null_mut());
        IOHIDDeviceScheduleWithRunLoop(devs[0], CFRunLoopGetCurrent(), kCFRunLoopDefaultMode);
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 3.0, 0);
        let got = REPORTS.load(std::sync::atomic::Ordering::Relaxed);
        println!("input reports in 3 s: {got} ({})", if got > 0 { "readable without root" } else { "silent: sensor may need to be woken by a privileged driver property" });
    }
}
