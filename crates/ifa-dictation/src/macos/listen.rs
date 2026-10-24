//! The dictation key on macOS: global and local `NSEvent` monitors (watch only, never swallow)
//! for modifier changes, key presses and clicks. Needs Accessibility already granted, checked
//! with `AXIsProcessTrusted` (never the prompting variant); no Input Monitoring.
//! Event mapping after Coucou `NotchBuddy/Sources/App/FlowDictation.swift` (MIT, (c) 2026 Louis
//! Raillé), with the right-hand key read from its device-dependent flag bit.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use block2::RcBlock;
use crossbeam_channel::Sender;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventType};
use objc2_core_graphics::{CGEvent, CGEventField};

use super::{accessibility_trusted, main_async, on_main};
use crate::keys::{DictKey, KeyEv, ListenError};

const KVK_ESCAPE: u16 = 0x35;

/// The key's virtual key code and the modifier flag bit that says it is down (device-dependent
/// `NX_DEVICER*KEYMASK` bits for the right-hand keys, `NSEventModifierFlagFunction` for fn).
fn key_spec(key: DictKey) -> (u16, usize) {
    match key {
        DictKey::RightCommand => (0x36, 0x10),
        DictKey::RightOption => (0x3D, 0x40),
        DictKey::RightCtrl => (0x3E, 0x2000),
        DictKey::Fn => (0x3F, 0x80_0000),
    }
}

thread_local! {
    // Main thread only: monitor tokens are not `Send`. Keyed by listener id, so a listener
    // dropped after its replacement started removes only its own monitors.
    static MONITORS: RefCell<Vec<(u64, Vec<Retained<AnyObject>>)>> = const { RefCell::new(Vec::new()) };
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Listener {
    id: u64,
}

impl Drop for Listener {
    fn drop(&mut self) {
        let id = self.id;
        main_async(move || remove(id));
    }
}

fn remove(id: u64) {
    MONITORS.with(|m| {
        m.borrow_mut().retain(|(owner, tokens)| {
            if *owner == id {
                for t in tokens {
                    // SAFETY: each token comes from `add{Global,Local}MonitorForEventsMatchingMask_handler`.
                    unsafe { NSEvent::removeMonitor(t) };
                }
            }
            *owner != id
        })
    });
}

fn classify(e: &NSEvent, keycode: u16, flag: usize) -> Option<KeyEv> {
    // Ifa's own synthetic events (its ⌘V, typed text) are not the user's.
    if let Some(cg) = e.CGEvent() {
        if CGEvent::integer_value_field(Some(&cg), CGEventField::EventSourceUserData)
            == ifa_screen::SYNTHETIC_TAG
        {
            return None;
        }
    }
    let t = e.r#type();
    if t == NSEventType::FlagsChanged {
        if e.keyCode() != keycode {
            return None; // other modifiers never count as "another key"
        }
        return Some(if e.modifierFlags().0 & flag != 0 {
            KeyEv::Down
        } else {
            KeyEv::Up
        });
    }
    if t == NSEventType::KeyDown {
        return Some(if e.keyCode() == KVK_ESCAPE {
            KeyEv::Esc
        } else {
            KeyEv::OtherKey
        });
    }
    // A click while the key is held (⌘-click) is a shortcut too.
    Some(KeyEv::OtherKey)
}

pub(crate) fn listen(key: DictKey, tx: Sender<(KeyEv, Instant)>) -> Result<Listener, ListenError> {
    if !accessibility_trusted() {
        return Err(ListenError::NeedsAccessibility);
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let (keycode, flag) = key_spec(key);
    let started = on_main(move || {
        let mask = NSEventMask::FlagsChanged
            | NSEventMask::KeyDown
            | NSEventMask::LeftMouseDown
            | NSEventMask::RightMouseDown
            | NSEventMask::OtherMouseDown;
        let global_tx = tx.clone();
        let global = RcBlock::new(move |e: NonNull<NSEvent>| {
            // SAFETY: AppKit hands a valid event for the duration of the call.
            if let Some(ev) = classify(unsafe { e.as_ref() }, keycode, flag) {
                let _ = global_tx.try_send((ev, Instant::now()));
            }
        });
        // Ifa's own windows: the event is returned unchanged.
        let local = RcBlock::new(move |e: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: as above.
            if let Some(ev) = classify(unsafe { e.as_ref() }, keycode, flag) {
                let _ = tx.try_send((ev, Instant::now())); // never block the main thread
            }
            e.as_ptr()
        });
        let mut tokens = Vec::new();
        tokens.extend(NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
            mask, &global,
        ));
        // SAFETY: the block returns the event it was given, a valid pointer.
        tokens
            .extend(unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &local) });
        let ok = tokens.len() == 2;
        MONITORS.with(|m| m.borrow_mut().push((id, tokens)));
        if !ok {
            remove(id);
        }
        ok
    });
    match started {
        Some(true) => Ok(Listener { id }),
        Some(false) => Err(ListenError::Os("event monitor refused".into())),
        None => {
            // The main queue is FIFO: if the registration still runs, this removes it after.
            main_async(move || remove(id));
            Err(ListenError::Os("main thread did not answer".into()))
        }
    }
}
