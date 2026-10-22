//! macOS accessibility display options from `NSWorkspace` (no permission, no prompt), observed
//! through `NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification` (no polling).

use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{NSWorkspace, NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue};

use crate::a11y::{A11yPrefs, A11yPrefsSource, WatchGuard};

pub struct MacA11y;

fn read_prefs() -> A11yPrefs {
    let ws = NSWorkspace::sharedWorkspace();
    A11yPrefs {
        reduce_motion: ws.accessibilityDisplayShouldReduceMotion(),
        increase_contrast: ws.accessibilityDisplayShouldIncreaseContrast(),
        reduce_transparency: ws.accessibilityDisplayShouldReduceTransparency(),
    }
}

struct Observer {
    center: Retained<NSNotificationCenter>,
    token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

// SAFETY: the token is only passed back to `NSNotificationCenter::removeObserver`, which is
// thread-safe.
unsafe impl Send for Observer {}

impl Drop for Observer {
    fn drop(&mut self) {
        // SAFETY: token returned by this center's `addObserverForName…`.
        unsafe { self.center.removeObserver(self.token.as_ref()) };
    }
}

impl A11yPrefsSource for MacA11y {
    fn read(&self) -> A11yPrefs {
        read_prefs()
    }

    fn watch(&self, on_change: Box<dyn Fn(A11yPrefs) + Send + Sync>) -> WatchGuard {
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let block = RcBlock::new(move |_: NonNull<NSNotification>| on_change(read_prefs()));
        // SAFETY: the block captures only `Send + Sync` state and runs on the main queue; the
        // notification name is an AppKit constant.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
                None,
                Some(&NSOperationQueue::mainQueue()),
                &block,
            )
        };
        WatchGuard::new(Observer { center, token })
    }
}
