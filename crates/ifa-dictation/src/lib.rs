//! Dictation everywhere: text rules and stats (pure), the dictation key machine and its OS
//! listeners, and paste anywhere with the owner's clipboard restored.

pub mod focus;
pub mod keys;
pub mod paste;
pub mod stats;
pub mod text;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
