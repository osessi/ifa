//! Daily-life commands of the settings window.

use std::sync::Arc;

use ifa_platform::CalendarAuth;
use tauri::State;

use crate::agent::{check_window, SETTINGS_LABEL};
use crate::core_api::CoreApi;

/// Settings button « Autoriser le calendrier »: the only path to the macOS calendar prompt.
/// Shown only while the status is undetermined (macOS shows it at most once anyway); returns the
/// status after the answer, so the settings can point to System Settings when it is denied.
#[tauri::command]
pub async fn calendar_request_access(
    window: tauri::Window,
    core: State<'_, Arc<CoreApi>>,
) -> Result<CalendarAuth, String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    #[cfg(target_os = "macos")]
    if core.calendar_status() == CalendarAuth::NotDetermined {
        let (tx, rx) = tokio::sync::oneshot::channel();
        ifa_platform::macos::request::request_calendar_access(Box::new(move |granted| {
            let _ = tx.send(granted);
        }));
        // The owner may leave the prompt open: the status is read again either way.
        let _ = tokio::time::timeout(std::time::Duration::from_secs(300), rx).await;
    }
    Ok(core.calendar_status())
}
