//! Envoi des événements souris et clavier par Core Graphics. Chaque
//! événement porte [`SYNTHETIC_TAG`] dans `kCGEventSourceUserData`. Sans
//! Accessibilité, rien n'est envoyé : l'envoi afficherait une invite.

use std::ffi::c_ulong;
use std::sync::Mutex;
use std::time::Duration;

use objc2_application_services::AXIsProcessTrusted;
use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton,
    CGScrollEventUnit,
};

use crate::input::{
    EventPoster, InputEvent, Modifiers, MouseButton, MAX_UNICODE_UNITS, SYNTHETIC_TAG,
};
use crate::types::{Permission, Point};
use crate::{Result, ScreenError};

#[derive(Debug, Default)]
pub(crate) struct MacPoster {
    /// Bouton enfoncé par le dernier appui : un déplacement devient alors
    /// un glissement (`*MouseDragged`).
    held: Mutex<Option<MouseButton>>,
}

impl MacPoster {
    pub(crate) fn new() -> Self {
        Self::default()
    }
}

impl EventPoster for MacPoster {
    fn post(&self, ev: &InputEvent) -> Result<()> {
        ensure_accessibility()?;
        if let InputEvent::Sleep(ms) = ev {
            std::thread::sleep(Duration::from_millis(u64::from(*ms)));
            return Ok(());
        }
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        match ev {
            InputEvent::Sleep(_) => {}
            InputEvent::MouseMove(p) => {
                let (ty, button) = match *held {
                    Some(MouseButton::Left) => (CGEventType::LeftMouseDragged, MouseButton::Left),
                    Some(MouseButton::Right) => {
                        (CGEventType::RightMouseDragged, MouseButton::Right)
                    }
                    None => (CGEventType::MouseMoved, MouseButton::Left),
                };
                send(mouse(ty, *p, button, None)?);
            }
            InputEvent::MouseDown(button, p, n) => {
                let ty = match button {
                    MouseButton::Left => CGEventType::LeftMouseDown,
                    MouseButton::Right => CGEventType::RightMouseDown,
                };
                send(mouse(ty, *p, *button, Some(*n))?);
                *held = Some(*button);
            }
            InputEvent::MouseUp(button, p, n) => {
                let ty = match button {
                    MouseButton::Left => CGEventType::LeftMouseUp,
                    MouseButton::Right => CGEventType::RightMouseUp,
                };
                send(mouse(ty, *p, *button, Some(*n))?);
                *held = None;
            }
            InputEvent::Scroll { at, dx, dy } => {
                // Core Graphics : valeur positive = vers le haut / la gauche.
                let e = CGEvent::new_scroll_wheel_event2(
                    None,
                    CGScrollEventUnit::Line,
                    2,
                    -*dy,
                    -*dx,
                    0,
                )
                .ok_or_else(creation_failed)?;
                CGEvent::set_location(Some(&e), cg_point(*at));
                send(e);
            }
            InputEvent::Key {
                keycode,
                down,
                flags,
            } => {
                let e = CGEvent::new_keyboard_event(None, *keycode, *down)
                    .ok_or_else(creation_failed)?;
                CGEvent::set_flags(Some(&e), cg_flags(*flags));
                send(e);
            }
            InputEvent::Unicode(text) => {
                let units: Vec<u16> = text.encode_utf16().collect();
                if units.is_empty() || units.len() > MAX_UNICODE_UNITS {
                    return Err(ScreenError::InvalidInput(format!(
                        "événement de texte de 1 à {MAX_UNICODE_UNITS} unités"
                    )));
                }
                for down in [true, false] {
                    let e =
                        CGEvent::new_keyboard_event(None, 0, down).ok_or_else(creation_failed)?;
                    CGEvent::set_flags(Some(&e), CGEventFlags::empty());
                    // SAFETY : `units` vit jusqu'à la fin de l'appel, sa
                    // longueur est celle passée.
                    unsafe {
                        CGEvent::keyboard_set_unicode_string(
                            Some(&e),
                            units.len() as c_ulong,
                            units.as_ptr(),
                        );
                    }
                    send(e);
                }
            }
        }
        Ok(())
    }

    fn cursor(&self) -> Result<Point> {
        // Un événement vide porte la position actuelle du pointeur.
        let e = CGEvent::new(None).ok_or_else(creation_failed)?;
        let p = CGEvent::location(Some(&e));
        Ok(Point { x: p.x, y: p.y })
    }
}

/// Sans Accessibilité, aucun événement n'est envoyé : l'envoi afficherait
/// une invite.
fn ensure_accessibility() -> Result<()> {
    // Lecture d'état, sans invite.
    if unsafe { AXIsProcessTrusted() } {
        Ok(())
    } else {
        Err(ScreenError::PermissionMissing(Permission::Accessibility))
    }
}

fn creation_failed() -> ScreenError {
    ScreenError::Failed("création de l'événement impossible".into())
}

fn cg_point(p: Point) -> CGPoint {
    CGPoint { x: p.x, y: p.y }
}

fn cg_flags(m: Modifiers) -> CGEventFlags {
    let mut f = CGEventFlags::empty();
    for (on, flag) in [
        (m.cmd, CGEventFlags::MaskCommand),
        (m.shift, CGEventFlags::MaskShift),
        (m.alt, CGEventFlags::MaskAlternate),
        (m.ctrl, CGEventFlags::MaskControl),
    ] {
        if on {
            f |= flag;
        }
    }
    f
}

fn mouse(
    ty: CGEventType,
    p: Point,
    button: MouseButton,
    click_state: Option<u8>,
) -> Result<CFRetained<CGEvent>> {
    let button = match button {
        MouseButton::Left => CGMouseButton::Left,
        MouseButton::Right => CGMouseButton::Right,
    };
    let e = CGEvent::new_mouse_event(None, ty, cg_point(p), button).ok_or_else(creation_failed)?;
    // Une touche de modification tenue par l'utilisateur ne change pas le clic.
    CGEvent::set_flags(Some(&e), CGEventFlags::empty());
    if let Some(n) = click_state {
        CGEvent::set_integer_value_field(
            Some(&e),
            CGEventField::MouseEventClickState,
            i64::from(n),
        );
    }
    Ok(e)
}

/// Marque l'événement comme synthétique et l'envoie : seul chemin d'envoi.
fn send(e: CFRetained<CGEvent>) {
    CGEvent::set_integer_value_field(Some(&e), CGEventField::EventSourceUserData, SYNTHETIC_TAG);
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&e));
}
