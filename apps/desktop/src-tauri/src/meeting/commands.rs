//! The meeting commands of the windows: record and stop from the orb's crown, and the meetings
//! window (the notes, behind the memory's unlock, and the meetings waiting for the owner).

use std::sync::Arc;
use std::time::Instant;

use serde_json::Value;
use tauri::{AppHandle, State};

use super::{MeetingService, Status, Via, Waiting};
use crate::agent::{check_window, open_configured};
use crate::brain::Supervisor;
use crate::core_api::CoreApi;
use crate::memory_cmd::{notify_locked, relay, MemoryLock};
use crate::window::ORB_LABEL;

pub const MEETINGS_LABEL: &str = "meetings";
/// The daily panel links to the notes.
const MEETINGS_OPENERS: [&str; 2] = ["panel", MEETINGS_LABEL];

/// A click counts only with no synthetic input of Ifa's own (screen control, paste) right now.
/// `busy`, never `refused`: the meetings window reads `refused` as its lock.
fn owner_click(core: &CoreApi) -> Result<(), String> {
    if core.screen().input_quiet(Instant::now()) {
        Ok(())
    } else {
        Err("busy".into())
    }
}

/// The crown's « Réunion »: starts recording (the system-audio prompt may then appear).
#[tauri::command]
pub fn meeting_start(
    window: tauri::Window,
    service: State<'_, MeetingService>,
    core: State<'_, Arc<CoreApi>>,
) -> Result<(), String> {
    check_window(window.label(), &[ORB_LABEL])?;
    owner_click(&core)?;
    service.start_meeting(Via::Click, None);
    Ok(())
}

#[tauri::command]
pub fn meeting_stop(
    window: tauri::Window,
    service: State<'_, MeetingService>,
) -> Result<(), String> {
    check_window(window.label(), &[ORB_LABEL])?;
    service.stop_meeting();
    Ok(())
}

#[tauri::command]
pub fn meeting_status(
    window: tauri::Window,
    service: State<'_, MeetingService>,
) -> Result<Status, String> {
    check_window(window.label(), &[ORB_LABEL])?;
    Ok(service.status())
}

/// Opens the meetings window after the memory's unlock (the notes are part of the memory).
#[tauri::command]
pub async fn meetings_open(
    app: AppHandle,
    window: tauri::Window,
    lock: State<'_, Arc<MemoryLock>>,
    supervisor: State<'_, Supervisor>,
) -> Result<(), String> {
    check_window(window.label(), &MEETINGS_OPENERS)?;
    if let Err(e) = lock.open(supervisor.inner()).await {
        notify_locked(&app);
        return Err(e);
    }
    open_configured(&app, MEETINGS_LABEL)
}

macro_rules! notes_commands {
    ($($name:ident => $method:literal),* $(,)?) => {$(
        #[tauri::command]
        pub async fn $name(
            window: tauri::Window,
            lock: State<'_, Arc<MemoryLock>>,
            supervisor: State<'_, Supervisor>,
            params: Value,
        ) -> Result<Value, String> {
            check_window(window.label(), &[MEETINGS_LABEL])?;
            relay(&lock, supervisor.inner(), $method, params).await
        }
    )*};
}

notes_commands! {
    meetings_list => "meetings.list",
    meetings_get => "meetings.get",
    meetings_rename_speaker => "meetings.rename_speaker",
    meetings_delete => "meetings.delete",
    meetings_markdown => "meetings.markdown",
}

/// « Ajouter » / « Tout ajouter »: the owner's click only (see `meetings.add_tasks`).
#[tauri::command]
pub async fn meetings_add_tasks(
    window: tauri::Window,
    lock: State<'_, Arc<MemoryLock>>,
    supervisor: State<'_, Supervisor>,
    core: State<'_, Arc<CoreApi>>,
    params: Value,
) -> Result<Value, String> {
    check_window(window.label(), &[MEETINGS_LABEL])?;
    owner_click(&core)?;
    relay(&lock, supervisor.inner(), "meetings.add_tasks", params).await
}

/// Meetings cut short by a crash or failed too often, for « Garder » / « Supprimer ».
#[tauri::command]
pub fn meetings_waiting(
    window: tauri::Window,
    lock: State<'_, Arc<MemoryLock>>,
    service: State<'_, MeetingService>,
) -> Result<Vec<Waiting>, String> {
    check_window(window.label(), &[MEETINGS_LABEL])?;
    lock.touch()?;
    service.waiting().map_err(|e| e.kind().to_string())
}

/// `keep`: processed again; else its audio is deleted. Only an id the core lists as waiting acts.
#[tauri::command]
pub fn meeting_waiting_act(
    window: tauri::Window,
    lock: State<'_, Arc<MemoryLock>>,
    service: State<'_, MeetingService>,
    core: State<'_, Arc<CoreApi>>,
    id: String,
    keep: bool,
) -> Result<(), String> {
    check_window(window.label(), &[MEETINGS_LABEL])?;
    lock.touch()?;
    owner_click(&core)?;
    if keep {
        service.keep(&id);
    } else {
        service.discard(&id);
    }
    Ok(())
}
