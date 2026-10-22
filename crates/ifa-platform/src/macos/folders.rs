//! FSEvents watch of the folders the owner chose: one stream with file-level events (latency
//! 1 s, no polling) delivered on a private dispatch queue, and a thread that looks again at each
//! new file once its settle time is over. Never lists a folder.

use std::ffi::{c_char, c_void, CStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Instant, SystemTime};

use core_foundation::array::CFArray;
use core_foundation::base::TCFType;
use core_foundation::string::CFString;

use crate::folders::{probe_file, Arrivals, FolderCallback, FolderWatcher};
use crate::{PlatformError, Result, SignalsGuard, MAX_WATCHED_FOLDERS};

type StreamRef = *mut c_void;
type Callback = extern "C" fn(StreamRef, *mut c_void, usize, *mut c_void, *const u32, *const u64);

#[repr(C)]
struct StreamContext {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: Option<extern "C" fn(*const c_void)>,
    copy_description: *const c_void,
}

const SINCE_NOW: u64 = u64::MAX;
const LATENCY_S: f64 = 1.0;
const FLAG_FILE_EVENTS: u32 = 0x10;
const ITEM_CREATED: u32 = 0x100;
const ITEM_RENAMED: u32 = 0x800;
const ITEM_IS_FILE: u32 = 0x10000;

#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    fn FSEventStreamCreate(
        allocator: *const c_void,
        callback: Callback,
        context: *mut StreamContext,
        paths: *const c_void,
        since: u64,
        latency: f64,
        flags: u32,
    ) -> StreamRef;
    fn FSEventStreamSetDispatchQueue(stream: StreamRef, queue: *mut c_void);
    fn FSEventStreamStart(stream: StreamRef) -> u8;
    fn FSEventStreamStop(stream: StreamRef);
    fn FSEventStreamInvalidate(stream: StreamRef);
    fn FSEventStreamRelease(stream: StreamRef);
}

extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> *mut c_void;
    fn dispatch_release(object: *mut c_void);
}

struct State {
    arrivals: Arrivals,
    stopped: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    on_event: FolderCallback,
}

fn lock(shared: &Shared) -> std::sync::MutexGuard<'_, State> {
    shared.state.lock().unwrap_or_else(|e| e.into_inner())
}

extern "C" fn on_events(
    _stream: StreamRef,
    info: *mut c_void,
    count: usize,
    paths: *mut c_void,
    flags: *const u32,
    _ids: *const u64,
) {
    // SAFETY: `info` is the `Arc<Shared>` given at creation, alive until `release_info`; FSEvents
    // passes `count` C strings and flags.
    let shared = unsafe { &*(info as *const Shared) };
    let paths = paths as *const *const c_char;
    let mut denied = Vec::new();
    {
        let mut state = lock(shared);
        for i in 0..count {
            let (path, flag) = unsafe { (CStr::from_ptr(*paths.add(i)), *flags.add(i)) };
            if flag & ITEM_IS_FILE == 0 {
                continue;
            }
            let path = Path::new(std::ffi::OsStr::from_bytes(path.to_bytes()));
            if !state.arrivals.accepts(path) {
                continue;
            }
            let created = flag & (ITEM_CREATED | ITEM_RENAMED) != 0;
            denied.extend(
                state
                    .arrivals
                    .changed(path, created, probe_file(path), Instant::now()),
            );
        }
    }
    shared.wake.notify_one();
    for ev in denied {
        (shared.on_event)(ev);
    }
}

extern "C" fn release_info(info: *const c_void) {
    // SAFETY: called once by FSEvents when the stream is freed, for the `Arc` made in `watch`.
    drop(unsafe { Arc::from_raw(info as *const Shared) });
}

/// Looks again at pending files when their settle time is over; sleeps otherwise.
fn settle_loop(shared: Arc<Shared>) {
    loop {
        let events = {
            let mut state = lock(&shared);
            if state.stopped {
                return;
            }
            let now = Instant::now();
            match state.arrivals.next_check() {
                None => {
                    drop(shared.wake.wait(state));
                    continue;
                }
                Some(at) if at > now => {
                    drop(shared.wake.wait_timeout(state, at - now));
                    continue;
                }
                Some(_) => state.arrivals.due(now, SystemTime::now(), probe_file),
            }
        };
        for ev in events {
            (shared.on_event)(ev);
        }
    }
}

struct Stream {
    stream: StreamRef,
    queue: *mut c_void,
}

// SAFETY: the stream and queue are only stopped and released, once, from the guard.
unsafe impl Send for Stream {}

#[derive(Debug, Clone, Copy, Default)]
pub struct MacFolderWatcher;

impl FolderWatcher for MacFolderWatcher {
    fn watch(&self, folders: &[PathBuf], on_event: FolderCallback) -> Result<SignalsGuard> {
        if folders.len() > MAX_WATCHED_FOLDERS {
            return Err(PlatformError::InvalidInput("folders".into()));
        }
        if folders.is_empty() {
            return Ok(SignalsGuard::new(|| {}));
        }
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                arrivals: Arrivals::new(folders),
                stopped: false,
            }),
            wake: Condvar::new(),
            on_event,
        });
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("ifa-folders".into())
            .spawn(move || settle_loop(worker))
            .map_err(|e| PlatformError::Failed(e.to_string()))?;
        let stop = |shared: &Shared| {
            lock(shared).stopped = true;
            shared.wake.notify_one();
        };
        let names: Vec<CFString> = folders
            .iter()
            .map(|f| CFString::new(&f.to_string_lossy()))
            .collect();
        let paths = CFArray::from_CFTypes(&names);
        let mut context = StreamContext {
            version: 0,
            info: Arc::into_raw(shared.clone()) as *mut c_void,
            retain: std::ptr::null(),
            release: Some(release_info),
            copy_description: std::ptr::null(),
        };
        // SAFETY: plain CoreServices calls with valid arguments; on failure the context's `Arc`
        // is taken back here, otherwise the stream releases it.
        let stream = unsafe {
            FSEventStreamCreate(
                std::ptr::null(),
                on_events,
                &mut context,
                paths.as_concrete_TypeRef() as *const c_void,
                SINCE_NOW,
                LATENCY_S,
                FLAG_FILE_EVENTS,
            )
        };
        if stream.is_null() {
            release_info(context.info);
            stop(&shared);
            return Err(PlatformError::Failed("fsevents".into()));
        }
        let stream = unsafe {
            let queue = dispatch_queue_create(c"ifa.folders".as_ptr(), std::ptr::null());
            FSEventStreamSetDispatchQueue(stream, queue);
            if FSEventStreamStart(stream) == 0 {
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                dispatch_release(queue);
                stop(&shared);
                return Err(PlatformError::Failed("fsevents".into()));
            }
            Stream { stream, queue }
        };
        Ok(SignalsGuard::new(move || {
            let s = stream;
            unsafe {
                FSEventStreamStop(s.stream);
                FSEventStreamInvalidate(s.stream);
                FSEventStreamRelease(s.stream);
                dispatch_release(s.queue);
            }
            stop(&shared);
        }))
    }
}
