//! macOS back-ends. No tests here: the logic they feed is tested with fakes, the back-ends by
//! the owner (`tests/owner_*.rs`).

pub(crate) mod listen;
pub(crate) mod paste;
pub(crate) mod secure;

use std::ffi::c_void;
use std::sync::mpsc;
use std::time::Duration;

extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

/// How long a caller waits for the main thread.
const MAIN_THREAD_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) fn is_main_thread() -> bool {
    // SAFETY: no arguments, state read.
    unsafe { libc::pthread_main_np() == 1 }
}

/// Runs `f` on the main thread (directly when already there) and returns its result, or `None`
/// if the main thread does not answer in time. Same scheme as `ifa-screen`'s keyboard layout.
pub(crate) fn on_main<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    if is_main_thread() {
        return Some(f());
    }
    let (tx, rx) = mpsc::sync_channel(1);
    main_async(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(MAIN_THREAD_TIMEOUT).ok()
}

/// Queues `f` on the main thread without waiting (directly when already there).
pub(crate) fn main_async(f: impl FnOnce() + Send + 'static) {
    if is_main_thread() {
        return f();
    }
    type Job = Box<dyn FnOnce() + Send>;
    extern "C" fn run(context: *mut c_void) {
        // SAFETY: `context` comes from `Box::into_raw` below, consumed once.
        let job = unsafe { Box::from_raw(context.cast::<Job>()) };
        job();
    }
    let job: Box<Job> = Box::new(Box::new(f));
    // SAFETY: libdispatch's main queue; the job is owned by `run`.
    unsafe {
        dispatch_async_f(
            std::ptr::addr_of!(_dispatch_main_q),
            Box::into_raw(job).cast(),
            run,
        );
    }
}

pub(crate) fn accessibility_trusted() -> bool {
    // SAFETY: state read; no options dictionary, so never a prompt.
    unsafe { objc2_application_services::AXIsProcessTrusted() }
}
