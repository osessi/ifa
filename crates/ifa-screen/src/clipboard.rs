//! An image on the system clipboard (a zone capture: « Copier », « Coller ») and the paste keys.
//! The OS sides live in `macos/clipboard.rs` and `windows/clipboard.rs`.

use std::fmt;

use crate::{Result, ScreenError};

/// The owner's clipboard as it was before a paste: every item with every type's bytes.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SavedClipboard {
    pub(crate) items: Vec<Vec<(String, Vec<u8>)>>,
}

// Counts only: the owner's clipboard never reaches a log.
impl fmt::Debug for SavedClipboard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedClipboard")
            .field("items", &self.items.len())
            .finish_non_exhaustive()
    }
}

/// The system clipboard, for images. Implementations never log what they read.
pub trait ImageClipboard: Send + Sync {
    /// Puts `png` on the clipboard (`transient`: marked so clipboard managers skip it, for a
    /// paste). Returns the clipboard's change count after the write.
    fn put_png(&self, png: &[u8], transient: bool) -> Result<u64>;
    /// The owner's clipboard, when it can be read without a system alert and is not too large.
    fn save(&self) -> Option<SavedClipboard>;
    /// Puts `saved` back, only if the clipboard is still the one written at change count `ours`.
    fn restore(&self, saved: SavedClipboard, ours: u64);
    /// ⌘V on macOS, Ctrl+V on Windows, to the front app (tagged synthetic keys; without
    /// Accessibility, `PermissionMissing` and nothing sent).
    fn paste_chord(&self) -> Result<()>;
}

/// No clipboard: `Unsupported`.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedClipboard;

impl ImageClipboard for UnsupportedClipboard {
    fn put_png(&self, _png: &[u8], _transient: bool) -> Result<u64> {
        Err(ScreenError::Unsupported)
    }
    fn save(&self) -> Option<SavedClipboard> {
        None
    }
    fn restore(&self, _saved: SavedClipboard, _ours: u64) {}
    fn paste_chord(&self) -> Result<()> {
        Err(ScreenError::Unsupported)
    }
}
