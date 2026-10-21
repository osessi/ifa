//! Foreground-app activations (`NSWorkspaceDidActivateApplicationNotification`) and input idle
//! time (`CGEventSourceSecondsSinceLastEventType`). Both are prompt-free: the bundle id and
//! localized name of the front app, and a number of seconds; no input event is read.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_app_kit::{NSWorkspace, NSWorkspaceDidActivateApplicationNotification};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol};

use crate::{ActivateCallback, ActivitySource, AppActivated, Result, SignalsGuard};

pub struct MacActivity;

/// `kCGEventSourceStateCombinedSessionState`.
const COMBINED_SESSION_STATE: i32 = 0;
/// `kCGAnyInputEventType`.
const ANY_INPUT_EVENT: u32 = !0;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
}

struct Observer(
    Retained<NSNotificationCenter>,
    Retained<ProtocolObject<dyn NSObjectProtocol>>,
);

// SAFETY: NSNotificationCenter is documented thread-safe; the token is only handed back to its
// own center for removal.
unsafe impl Send for Observer {}

impl Drop for Observer {
    fn drop(&mut self) {
        // SAFETY: the token was returned by `addObserverForName:…` on this center.
        unsafe { self.0.removeObserver(AsRef::<AnyObject>::as_ref(&*self.1)) };
    }
}

fn front_app() -> Option<AppActivated> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    Some(AppActivated {
        bundle_id: app.bundleIdentifier()?.to_string(),
        name: app
            .localizedName()
            .map(|n| n.to_string())
            .unwrap_or_default(),
    })
}

impl ActivitySource for MacActivity {
    fn subscribe(&self, on_activate: ActivateCallback) -> Result<SignalsGuard> {
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        // The activated app is the frontmost one when the notification is posted.
        let block = RcBlock::new(move |_: NonNull<NSNotification>| {
            if let Some(app) = front_app() {
                if catch_unwind(AssertUnwindSafe(|| on_activate(app))).is_err() {
                    log::error!("activation callback panicked");
                }
            }
        });
        // SAFETY: framework constant; no object filter; nil queue runs the block on the posting
        // (main) thread.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
                None,
                &block,
            )
        };
        let observer = Observer(center, token);
        Ok(SignalsGuard::new(move || drop(observer)))
    }

    fn idle_seconds(&self) -> f64 {
        // SAFETY: plain value call.
        unsafe { CGEventSourceSecondsSinceLastEventType(COMBINED_SESSION_STATE, ANY_INPUT_EVENT) }
    }
}
