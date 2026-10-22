//! macOS accessibility display options from `NSWorkspace` and the accent colour from `NSColor` (no
//! permission, no prompt), observed through their change notifications (no polling).

use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{
    NSColor, NSColorSpace, NSSystemColorsDidChangeNotification, NSWorkspace,
    NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
};
use objc2_foundation::{
    ns_string, NSDistributedNotificationCenter, NSNotification, NSNotificationCenter,
    NSNotificationName, NSOperationQueue,
};

use crate::a11y::{A11yPrefs, A11yPrefsSource, WatchGuard};

pub struct MacA11y;

fn read_prefs() -> A11yPrefs {
    let ws = NSWorkspace::sharedWorkspace();
    A11yPrefs {
        reduce_motion: ws.accessibilityDisplayShouldReduceMotion(),
        increase_contrast: ws.accessibilityDisplayShouldIncreaseContrast(),
        reduce_transparency: ws.accessibilityDisplayShouldReduceTransparency(),
        accent: read_accent(),
    }
}

/// `controlAccentColor` in sRGB, 0–255 per channel.
fn read_accent() -> Option<[u8; 3]> {
    let c = NSColor::controlAccentColor().colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())?;
    let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some([
        byte(c.redComponent()),
        byte(c.greenComponent()),
        byte(c.blueComponent()),
    ])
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
        let block = RcBlock::new(move |_: NonNull<NSNotification>| on_change(read_prefs()));
        let observe = |center: Retained<NSNotificationCenter>, name: &NSNotificationName| {
            // SAFETY: the block captures only `Send + Sync` state and runs on the main queue; the
            // notification names are AppKit constants or the system's accent change.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    None,
                    Some(&NSOperationQueue::mainQueue()),
                    &block,
                )
            };
            Observer { center, token }
        };
        // SAFETY: AppKit constants.
        let (display, colours) = unsafe {
            (
                NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
                NSSystemColorsDidChangeNotification,
            )
        };
        WatchGuard::new(vec![
            observe(NSWorkspace::sharedWorkspace().notificationCenter(), display),
            observe(NSNotificationCenter::defaultCenter(), colours),
            // System Settings posts this one when the accent changes (Graphite included).
            observe(
                Retained::into_super(NSDistributedNotificationCenter::defaultCenter()),
                ns_string!("AppleColorPreferencesChangedNotification"),
            ),
        ])
    }
}
