//! Per-OS app lists of the platform crate (data only: additions need no code change).

use crate::os::TargetOs;
use crate::signals::DEFAULT_QUIET_APPS;

const WINDOWS_QUIET_APPS: &[&str] = &[
    "obs64.exe",
    "cap.exe",
    "loom.exe",
    "camtasiastudio.exe",
    "zoom.exe",
    "ms-teams.exe",
];

const LINUX_QUIET_APPS: &[&str] = &[
    "com.obsproject.studio",
    "obs",
    "zoom",
    "us.zoom.zoom",
    "teams-for-linux",
    "com.github.ismaelmartinez.teams_for_linux",
    "io.github.seadve.kooha",
];

/// Screen recorders, streaming and call apps that make a moment « not quiet » (app ids as
/// [`crate::os::normalize_app_id`] gives them). macOS: [`DEFAULT_QUIET_APPS`].
pub fn default_quiet_apps(os: TargetOs) -> &'static [&'static str] {
    match os {
        TargetOs::Macos => &DEFAULT_QUIET_APPS,
        TargetOs::Windows => WINDOWS_QUIET_APPS,
        TargetOs::Linux => LINUX_QUIET_APPS,
    }
}
