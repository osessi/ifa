//! Daily-life commands: the calendar button of the settings, the panel, the alert cards and the
//! orb's panel button.
//!
//! Each panel or alert command relays one brain method as the owner's own action, and is
//! accepted only from the window that shows its button (`capabilities/` grants the same).

use std::sync::{Arc, Mutex};

use ifa_platform::CalendarAuth;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

use crate::agent::{check_window, window_from_config, SETTINGS_LABEL};
use crate::brain::Supervisor;
use crate::core_api::CoreApi;
use crate::window::{
    place_next_to_orb, ALERTS_LABEL, ALERTS_MAX_HEIGHT, ALERTS_MIN_HEIGHT, ORB_LABEL, PANEL_LABEL,
    PANEL_SIZE,
};

/// The orb's do-not-disturb moon: `{until, auto}` as the brain last sent it (`null`: unknown).
pub const ORB_DND_EVENT: &str = "orb-dnd";

/// Last do-not-disturb state of `daily.event {kind:'dnd'}`: the orb's moon and the menu bar's ticks.
#[derive(Default)]
pub struct DndNow(Mutex<Value>);

impl DndNow {
    pub fn get(&self) -> Value {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Keeps the brain's do-not-disturb state (only its two fields) and tells the orb and the menu bar.
pub fn note_dnd(app: &AppHandle, dnd: &Value) {
    let kept = json!({ "until": dnd.get("until").cloned().unwrap_or(Value::Null), "auto": dnd.get("auto").cloned().unwrap_or(Value::Null) });
    if let Some(now) = app.try_state::<DndNow>() {
        *now.0.lock().unwrap_or_else(|e| e.into_inner()) = kept.clone();
    }
    emit_orb_dnd(app);
    crate::tray::refresh(app);
    // A manual pause ends without a word from the brain: the moon and the menu tick go at its end.
    let now = crate::system_events::now_ms();
    if let Some(until) = kept["until"].as_u64().filter(|&u| u > now) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(until - now + 50)).await;
            crate::tray::refresh(&app);
        });
    }
}

/// Sends the orb the last known do-not-disturb state (also when the orb starts watching).
pub fn emit_orb_dnd(app: &AppHandle) {
    if let Some(now) = app.try_state::<DndNow>() {
        let _ = app.emit_to(ORB_LABEL, ORB_DND_EVENT, now.get());
    }
}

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

/// Calendar permission status for the settings: a plain read that never shows a prompt.
#[tauri::command]
pub fn calendar_status(
    window: tauri::Window,
    core: State<'_, Arc<CoreApi>>,
) -> Result<CalendarAuth, String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    Ok(core.calendar_status())
}

async fn call(supervisor: &Supervisor, method: &str, params: Value) -> Result<Value, String> {
    supervisor
        .call(method, params)
        .await
        .map_err(|e| e.to_string())
}

fn ok_flag(result: &Value) -> bool {
    result.get("ok").and_then(Value::as_bool).unwrap_or(false)
}

fn panel_only(window: &tauri::Window) -> Result<(), String> {
    check_window(window.label(), &[PANEL_LABEL])
}

/// Orb button and alert cards open the panel (`show: true`); the orb button and the panel's own
/// Escape close it again. Async: building a window from a synchronous command can deadlock.
#[tauri::command]
pub async fn panel_toggle(
    app: AppHandle,
    window: tauri::Window,
    show: Option<bool>,
) -> Result<(), String> {
    check_window(window.label(), &[ORB_LABEL, PANEL_LABEL, ALERTS_LABEL])?;
    let panel = window_from_config(&app, PANEL_LABEL)?;
    if panel.is_visible().unwrap_or(false) {
        return match show {
            Some(true) => panel.set_focus().map_err(|e| e.to_string()),
            _ => panel.hide().map_err(|e| e.to_string()),
        };
    }
    if show == Some(false) {
        return Ok(());
    }
    show_panel(&app)
}

/// Shows the panel next to the orb, focused (also a tap or hotkey's `panel_open`).
pub fn show_panel(app: &AppHandle) -> Result<(), String> {
    let panel = window_from_config(app, PANEL_LABEL)?;
    if !panel.is_visible().unwrap_or(false) {
        if let Err(e) = place_next_to_orb(&panel, PANEL_SIZE) {
            log::warn!("panel not placed: {e}");
        }
        panel.show().map_err(|e| e.to_string())?;
    }
    panel.set_focus().map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn panel_snapshot(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
) -> Result<Value, String> {
    panel_only(&window)?;
    call(&supervisor, "panel.snapshot", json!({})).await
}

/// Number of ringing reminders, for the orb's badge (the orb sees nothing else of the panel).
pub fn ringing_count(snapshot: &Value) -> u32 {
    snapshot["reminders"].as_array().map_or(0, |r| {
        r.iter().filter(|r| r["state"] == "ringing").count() as u32
    })
}

#[tauri::command]
pub async fn daily_badge(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
) -> Result<u32, String> {
    check_window(window.label(), &[ORB_LABEL])?;
    Ok(ringing_count(
        &call(&supervisor, "panel.snapshot", json!({})).await?,
    ))
}

#[tauri::command]
pub async fn reminders_list(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
) -> Result<Value, String> {
    panel_only(&window)?;
    call(
        &supervisor,
        "reminders.list",
        json!({ "status": "active", "limit": 200 }),
    )
    .await
}

/// The brain checks every field again (`reminders.create` schema, future time, active cap).
#[tauri::command]
pub async fn reminder_create(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    title: String,
    at: u64,
    prealert_min: Option<u32>,
    channel: Option<String>,
    recurrence: Option<Value>,
) -> Result<Value, String> {
    panel_only(&window)?;
    let mut params = json!({ "title": title.trim(), "at": at });
    if let Some(m) = prealert_min {
        params["prealertMin"] = json!(m);
    }
    if let Some(c) = channel {
        params["channel"] = json!(c);
    }
    if let Some(r) = recurrence.filter(Value::is_object) {
        params["recurrence"] = r;
    }
    call(&supervisor, "reminders.create", params).await
}

/// The panel may do anything to a reminder; an alert card only marks it done or snoozes it.
pub fn check_reminder_act(label: &str, action: &str) -> Result<(), String> {
    check_window(label, &[PANEL_LABEL, ALERTS_LABEL])?;
    if label == ALERTS_LABEL && !matches!(action, "done" | "snooze") {
        return Err("action not allowed from an alert card".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn reminder_act(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    id: String,
    action: String,
    minutes: Option<u32>,
    at: Option<u64>,
) -> Result<bool, String> {
    check_reminder_act(window.label(), &action)?;
    let mut params = json!({ "id": id, "action": action });
    if let Some(m) = minutes {
        params["minutes"] = json!(m);
    }
    if let Some(a) = at {
        params["at"] = json!(a);
    }
    Ok(ok_flag(&call(&supervisor, "reminders.act", params).await?))
}

#[tauri::command]
pub async fn task_add(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    title: String,
    due_at: Option<u64>,
) -> Result<Value, String> {
    panel_only(&window)?;
    let mut params = json!({ "title": title.trim() });
    if let Some(d) = due_at {
        params["dueAt"] = json!(d);
    }
    call(&supervisor, "tasks.add", params).await
}

const TASK_PATCH_KEYS: [&str; 4] = ["title", "dueAt", "notes", "status"];

/// `patch`: the fields of `tasks.update` other than `id` (the brain's schema checks them).
#[tauri::command]
pub async fn task_update(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    id: String,
    patch: serde_json::Map<String, Value>,
) -> Result<bool, String> {
    panel_only(&window)?;
    if patch.keys().any(|k| !TASK_PATCH_KEYS.contains(&k.as_str())) {
        return Err("field not allowed".into());
    }
    let mut params = Value::Object(patch);
    params["id"] = json!(id);
    Ok(ok_flag(&call(&supervisor, "tasks.update", params).await?))
}

#[tauri::command]
pub async fn task_remove(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    id: String,
) -> Result<bool, String> {
    panel_only(&window)?;
    Ok(ok_flag(
        &call(&supervisor, "tasks.remove", json!({ "id": id })).await?,
    ))
}

/// Read only: the panel never starts a recap (`recap.run` has no command).
#[tauri::command]
pub async fn recap_get(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    id: String,
) -> Result<Value, String> {
    panel_only(&window)?;
    call(&supervisor, "recap.get", json!({ "id": id })).await
}

#[tauri::command]
pub async fn recap_feedback(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    recap_id: String,
    entry_id: String,
    mute: String,
) -> Result<bool, String> {
    panel_only(&window)?;
    let params = json!({ "recapId": recap_id, "entryId": entry_id, "mute": mute });
    Ok(ok_flag(&call(&supervisor, "recap.feedback", params).await?))
}

/// The notice card's « mute » button (alert cards only): that sender of that source is not told
/// about again; the brain never makes a broader rule from it.
#[tauri::command]
pub async fn notice_mute(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    id: String,
) -> Result<bool, String> {
    check_window(window.label(), &[ALERTS_LABEL])?;
    let params = json!({ "noticeId": id });
    Ok(ok_flag(&call(&supervisor, "notice.mute", params).await?))
}

/// Automations for the panel (the brain checks and caps the list).
#[tauri::command]
pub async fn automations_list(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
) -> Result<Value, String> {
    check_window(window.label(), &[PANEL_LABEL, SETTINGS_LABEL])?;
    call(&supervisor, "automations.list", json!({})).await
}

/// The panel may pause, resume, delete or run an automation; an alert card only runs it now
/// (an owner turn, whose actions are confirmed as usual); the settings' event list only pauses,
/// resumes or deletes.
pub fn check_automation_act(label: &str, action: &str) -> Result<(), String> {
    check_window(label, &[PANEL_LABEL, ALERTS_LABEL, SETTINGS_LABEL])?;
    if !matches!(action, "pause" | "resume" | "delete" | "run_now") {
        return Err("unknown action".into());
    }
    if label == ALERTS_LABEL && action != "run_now" {
        return Err("action not allowed from an alert card".into());
    }
    if label == SETTINGS_LABEL && action == "run_now" {
        return Err("action not allowed from the settings".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn automation_act(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    id: String,
    action: String,
) -> Result<bool, String> {
    check_automation_act(window.label(), &action)?;
    let params = json!({ "id": id, "action": action });
    Ok(ok_flag(
        &call(&supervisor, "automations.act", params).await?,
    ))
}

/// The panel and the settings both set do-not-disturb.
pub fn check_dnd_window(label: &str) -> Result<(), String> {
    check_window(label, &[PANEL_LABEL, SETTINGS_LABEL])
}

/// Manual do-not-disturb until `until` (Unix ms), or off (`null`).
#[tauri::command]
pub async fn dnd_set(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    until: Option<u64>,
) -> Result<(), String> {
    check_dnd_window(window.label())?;
    call(&supervisor, "notify.dnd", json!({ "until": until }))
        .await
        .map(|_| ())
}

/// Height of the alerts window for its cards; `None` (no card) hides it.
pub fn alerts_height(requested: f64) -> Option<u32> {
    if !requested.is_finite() || requested <= 0.0 {
        return None;
    }
    Some(
        (requested.ceil() as i64).clamp(i64::from(ALERTS_MIN_HEIGHT), i64::from(ALERTS_MAX_HEIGHT))
            as u32,
    )
}

/// The alerts window follows its cards: resized (top edge fixed) or hidden once empty. Only the
/// core shows it, when an alert arrives.
#[tauri::command]
pub fn alerts_fit(window: WebviewWindow, height: f64) -> Result<(), String> {
    check_window(window.label(), &[ALERTS_LABEL])?;
    match alerts_height(height) {
        None => {
            // No card left: nothing to show again once a hold ends.
            crate::window::drop_held_alerts(window.app_handle());
            window.hide().map_err(|e| e.to_string())
        }
        Some(h) => window
            .set_size(tauri::LogicalSize::new(
                f64::from(crate::window::ALERTS_SIZE.0),
                f64::from(h),
            ))
            .map_err(|e| e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    fn read_json(rel: &str) -> Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn strings(v: &Value) -> BTreeSet<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap().to_string())
            .collect()
    }

    /// Each daily window gets only its own commands: the panel cannot confirm an agent action or
    /// read settings, the alerts window can only act on a reminder, open the panel and size itself.
    #[test]
    fn panel_and_alerts_capabilities_scoped() {
        let expected: [(&str, &[&str]); 2] = [
            (
                "panel",
                &[
                    "allow-panel-toggle",
                    "allow-panel-snapshot",
                    "allow-reminders-list",
                    "allow-reminder-create",
                    "allow-reminder-act",
                    "allow-task-add",
                    "allow-task-update",
                    "allow-task-remove",
                    "allow-recap-get",
                    "allow-recap-feedback",
                    "allow-automations-list",
                    "allow-automation-act",
                    "allow-dnd-set",
                    "allow-settings-open",
                    "allow-meetings-open",
                ],
            ),
            (
                "alerts",
                &[
                    "allow-reminder-act",
                    "allow-automation-act",
                    "allow-notice-mute",
                    "allow-panel-toggle",
                    "allow-alerts-fit",
                ],
            ),
        ];
        for (label, commands) in expected {
            let cap = read_json(&format!("capabilities/{label}.json"));
            assert_eq!(
                strings(&cap["windows"]),
                BTreeSet::from([label.to_string()])
            );
            let mut want: BTreeSet<String> = commands.iter().map(|s| s.to_string()).collect();
            want.insert("core:event:allow-listen".into());
            want.insert("core:event:allow-unlisten".into());
            // Every window reads the accessibility display preferences (step 10's theme).
            want.insert("allow-a11y-prefs".into());
            assert_eq!(strings(&cap["permissions"]), want, "{label}");
        }
        // That no other window holds them: `capabilities_grant_each_window_only_what_it_uses`.
    }

    #[test]
    fn alerts_window_never_focusable() {
        let conf = read_json("tauri.conf.json");
        let windows = conf["app"]["windows"].as_array().unwrap();
        let find = |label: &str| {
            windows
                .iter()
                .find(|w| w["label"] == label)
                .unwrap()
                .clone()
        };
        let alerts = find(ALERTS_LABEL);
        assert_eq!(alerts["focusable"], json!(false));
        assert_eq!(alerts["focus"], json!(false));
        assert_eq!(alerts["acceptFirstMouse"], json!(true));
        assert_eq!(alerts["visible"], json!(false));
        assert_eq!(alerts["url"], json!("index.html?view=alerts"));
        let panel = find(PANEL_LABEL);
        assert_eq!(panel["url"], json!("index.html?view=panel"));
        assert_eq!(panel["visible"], json!(false));
        assert_eq!(panel["create"], json!(false));
        assert_eq!(
            (panel["width"].as_u64(), panel["height"].as_u64()),
            (Some(360), Some(560))
        );
    }

    #[test]
    fn alerts_may_only_mark_done_or_snooze() {
        for action in ["done", "snooze"] {
            assert!(check_reminder_act(ALERTS_LABEL, action).is_ok(), "{action}");
        }
        for action in ["cancel", "reschedule", "silence", ""] {
            assert!(
                check_reminder_act(ALERTS_LABEL, action).is_err(),
                "{action}"
            );
        }
        for action in ["done", "snooze", "cancel", "reschedule"] {
            assert!(check_reminder_act(PANEL_LABEL, action).is_ok(), "{action}");
        }
        assert!(check_reminder_act(ORB_LABEL, "done").is_err());
    }

    #[test]
    fn alerts_may_only_run_an_automation_now() {
        assert!(check_automation_act(ALERTS_LABEL, "run_now").is_ok());
        for action in ["pause", "resume", "delete", ""] {
            assert!(
                check_automation_act(ALERTS_LABEL, action).is_err(),
                "{action}"
            );
        }
        for action in ["pause", "resume", "delete", "run_now"] {
            assert!(
                check_automation_act(PANEL_LABEL, action).is_ok(),
                "{action}"
            );
        }
        assert!(check_automation_act(PANEL_LABEL, "edit").is_err());
        for action in ["pause", "resume", "delete"] {
            assert!(
                check_automation_act(SETTINGS_LABEL, action).is_ok(),
                "{action}"
            );
        }
        assert!(check_automation_act(SETTINGS_LABEL, "run_now").is_err());
        assert!(check_automation_act("bubble", "pause").is_err());
        for label in [ORB_LABEL, SETTINGS_LABEL, "bubble", "ask", ""] {
            assert!(check_automation_act(label, "run_now").is_err(), "{label}");
        }
    }

    #[test]
    fn dnd_only_from_panel_or_settings() {
        for label in [PANEL_LABEL, SETTINGS_LABEL] {
            assert!(check_dnd_window(label).is_ok(), "{label}");
        }
        for label in [ORB_LABEL, ALERTS_LABEL, "bubble", "ask", ""] {
            assert!(check_dnd_window(label).is_err(), "{label}");
        }
    }

    #[test]
    fn badge_counts_ringing_reminders_only() {
        let snap = json!({ "reminders": [
            { "state": "ringing" }, { "state": "scheduled" }, { "state": "ringing" }, { "state": "missed" }
        ] });
        assert_eq!(ringing_count(&snap), 2);
        assert_eq!(ringing_count(&json!({})), 0);
    }

    #[test]
    fn alerts_height_is_clamped_or_hides() {
        assert_eq!(alerts_height(0.0), None);
        assert_eq!(alerts_height(-3.0), None);
        assert_eq!(alerts_height(f64::NAN), None);
        assert_eq!(alerts_height(10.0), Some(ALERTS_MIN_HEIGHT));
        assert_eq!(alerts_height(130.4), Some(131));
        assert_eq!(alerts_height(9000.0), Some(ALERTS_MAX_HEIGHT));
    }
}
