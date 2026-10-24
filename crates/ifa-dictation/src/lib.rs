//! Dictation everywhere: text rules and stats (pure), the dictation key machine and its OS
//! listeners.

pub mod keys;
pub mod stats;
pub mod text;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
