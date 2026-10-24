//! Spike S4 (step 12): are incoming-call banners readable? Throwaway; findings in
//! docs/spikes/2026-10-step12-s4.md.
//!
//! OWNER-RUN ONLY. macOS: `s4-calls-spike [--app BUNDLE_ID]... [--created] [--press WORD]`
//! (`--mic` alone: one prompt-free microphone-in-use read, safe anywhere).
//! Observes Notification Center (and each `--app`) for new windows, dumps each one's AX tree
//! (roles, subroles, titles, descriptions, static texts, action names) to this terminal only,
//! shows what the shipped `ifa_screen::banners_from_window` parse makes of it, and prints every
//! microphone-in-use transition (`ifa_platform` quiet signal, 100 ms poll). Press Enter in the
//! terminal when the phone starts ringing: the mark is timestamped. Needs Accessibility already
//! granted to the terminal; exits without asking otherwise (no prompt).

#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod win;

fn main() {
    #[cfg(target_os = "macos")]
    mac::main();
    #[cfg(windows)]
    win::main();
}
