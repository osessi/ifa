//! Spike S2 (step 12): paste into any app. Throwaway; findings in docs/spikes/2026-10-step12-s2.md.
//!
//! macOS: clipboard snapshot of every item and type, transient text, Handy's promise publish
//! (read receipts), changeCount guard, Secure Input state, AX insertion. Windows: Coucou's and
//! Handy's clipboard path, compiled from the Mac with `--target x86_64-pc-windows-msvc`.

#[cfg(target_os = "macos")]
pub mod mac;

#[cfg(windows)]
pub mod win;
