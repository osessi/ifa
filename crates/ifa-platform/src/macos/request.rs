//! The only place allowed to show a macOS permission prompt (checked by `tests/no_prompt_guard.rs`).
//! Called only from the settings button.

use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_event_kit::{EKEntityType, EKEventStore};
use objc2_foundation::NSError;

/// Asks for full calendar access; `done(granted)` runs on an EventKit thread.
pub fn request_calendar_access(done: Box<dyn FnOnce(bool) + Send>) {
    let store = unsafe { EKEventStore::new() };
    let keep = store.clone();
    let done = std::sync::Mutex::new(Some(done));
    // The block keeps the store alive until EventKit answers.
    let block = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
        let _ = &keep;
        if let Some(f) = done.lock().ok().and_then(|mut d| d.take()) {
            f(granted.as_bool());
        }
    });
    unsafe {
        if objc2::available!(macos = 14.0) {
            store.requestFullAccessToEventsWithCompletion(RcBlock::as_ptr(&block));
        } else {
            #[allow(deprecated)]
            store
                .requestAccessToEntityType_completion(EKEntityType::Event, RcBlock::as_ptr(&block));
        }
    }
}

/// First look inside a folder the owner just picked: macOS may show its Files & Folders prompt
/// now, as the result of that pick. `true` if the folder can be read.
pub fn probe_folder_access(path: &std::path::Path) -> bool {
    std::fs::read_dir(path).is_ok()
}
