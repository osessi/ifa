//! Disposition du clavier active : `TISCopyCurrentKeyboardLayoutInputSource`
//! puis `UCKeyTranslate` sur les 128 premiers codes de touche, table inverse
//! caractère → code construite une fois par session. Aucune autorisation
//! requise. Les fonctions de Text Input Sources exigent le fil principal
//! (assertion de libdispatch sinon) : la lecture y est envoyée.

use std::collections::HashMap;
use std::ffi::{c_ulong, c_void};
use std::ptr;
use std::sync::mpsc;
use std::time::Duration;

use crate::input::KeyboardLayout;
use crate::{Result, ScreenError};

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: *const c_void;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *mut c_void;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> *mut c_void;
    fn TISGetInputSourceProperty(source: *mut c_void, key: *const c_void) -> *mut c_void;
    fn LMGetKbdType() -> u8;
    #[allow(clippy::too_many_arguments)]
    fn UCKeyTranslate(
        layout: *const c_void,
        virtual_key_code: u16,
        key_action: u16,
        modifier_key_state: u32,
        keyboard_type: u32,
        key_translate_options: u32,
        dead_key_state: *mut u32,
        max_string_length: c_ulong,
        actual_string_length: *mut c_ulong,
        unicode_string: *mut u16,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFRelease(cf: *const c_void);
}

extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

const K_UC_KEY_ACTION_DOWN: u16 = 0;
const K_UC_KEY_TRANSLATE_NO_DEAD_KEYS_MASK: u32 = 1;
/// `shiftKey >> 8` : état des modificateurs attendu par `UCKeyTranslate`.
const SHIFT_STATE: u32 = 0x02;
/// Pavé numérique : écarté, pour que les chiffres visent la rangée
/// principale (comme les raccourcis tapés par un humain).
const KEYPAD: &[u16] = &[
    0x41, 0x43, 0x45, 0x47, 0x4B, 0x4C, 0x4E, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59,
    0x5B, 0x5C,
];
/// Délai d'attente du fil principal.
const MAIN_THREAD_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub(crate) struct MacLayout {
    map: HashMap<char, u16>,
}

impl MacLayout {
    /// Lit la disposition active maintenant.
    pub(crate) fn current() -> Result<Self> {
        let map = on_main_thread(read_table)
            .ok_or_else(|| {
                ScreenError::Failed("disposition du clavier illisible : délai dépassé".into())
            })?
            .ok_or_else(|| ScreenError::Failed("disposition du clavier illisible".into()))?;
        Ok(Self { map })
    }
}

impl KeyboardLayout for MacLayout {
    fn keycode_for(&self, c: char) -> Option<u16> {
        self.map.get(&c).copied()
    }
}

/// Exécute `f` sur le fil principal (directement si l'appelant y est déjà),
/// ou `None` s'il ne répond pas à temps.
fn on_main_thread<T: Send + 'static>(f: fn() -> T) -> Option<T> {
    if unsafe { libc::pthread_main_np() } == 1 {
        return Some(f());
    }
    type Job = Box<dyn FnOnce() + Send>;
    extern "C" fn run(context: *mut c_void) {
        // SAFETY : `context` vient de `Box::into_raw` ci-dessous, une seule fois.
        let job = unsafe { Box::from_raw(context.cast::<Job>()) };
        job();
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let job: Box<Job> = Box::new(Box::new(move || {
        let _ = tx.send(f());
    }));
    // SAFETY : file principale de libdispatch, tâche possédée par `run`.
    unsafe {
        dispatch_async_f(
            ptr::addr_of!(_dispatch_main_q),
            Box::into_raw(job).cast(),
            run,
        );
    }
    rx.recv_timeout(MAIN_THREAD_TIMEOUT).ok()
}

/// Table caractère → code de touche : sans modificateur d'abord, puis avec
/// Maj pour les caractères restants. Fil principal uniquement.
fn read_table() -> Option<HashMap<char, u16>> {
    // SAFETY : sources et données Core Foundation vérifiées non nulles,
    // source relâchée une fois (règle « Copy »), données non possédées
    // (règle « Get ») lues pendant que la source vit.
    unsafe {
        let mut source = TISCopyCurrentKeyboardLayoutInputSource();
        let mut data = layout_data(source);
        if data.is_null() {
            if !source.is_null() {
                CFRelease(source);
            }
            source = TISCopyCurrentASCIICapableKeyboardLayoutInputSource();
            data = layout_data(source);
        }
        if data.is_null() {
            if !source.is_null() {
                CFRelease(source);
            }
            return None;
        }
        let layout = CFDataGetBytePtr(data).cast::<c_void>();
        let keyboard_type = u32::from(LMGetKbdType());
        let mut map = HashMap::new();
        for state in [0, SHIFT_STATE] {
            for code in (0u16..128).filter(|c| !KEYPAD.contains(c)) {
                let mut dead = 0u32;
                let mut buf = [0u16; 4];
                let mut len: c_ulong = 0;
                let status = UCKeyTranslate(
                    layout,
                    code,
                    K_UC_KEY_ACTION_DOWN,
                    state,
                    keyboard_type,
                    K_UC_KEY_TRANSLATE_NO_DEAD_KEYS_MASK,
                    &mut dead,
                    buf.len() as c_ulong,
                    &mut len,
                    buf.as_mut_ptr(),
                );
                let len = (len as usize).min(buf.len());
                if status != 0 || len == 0 {
                    continue;
                }
                let Ok(s) = String::from_utf16(&buf[..len]) else {
                    continue;
                };
                let mut chars = s.chars();
                if let (Some(c), None) = (chars.next(), chars.next()) {
                    if !c.is_control() {
                        map.entry(c).or_insert(code);
                    }
                }
            }
        }
        CFRelease(source);
        Some(map)
    }
}

unsafe fn layout_data(source: *mut c_void) -> *mut c_void {
    if source.is_null() {
        return ptr::null_mut();
    }
    TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData)
}
