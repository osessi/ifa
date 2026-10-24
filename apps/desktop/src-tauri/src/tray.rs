//! Menu bar status item: the mini-orb with its two eyes and the dot of the orb's state, and a menu
//! of Ifa's main actions. Every item runs what the orb, the panel or a shortcut already runs; none
//! asks macOS for anything.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Manager, WebviewWindow, Wry};

use crate::brain::Supervisor;
use crate::window::{OrbHidden, ORB_LABEL};

const FR_JSON: &str = include_str!("../../src/i18n/fr.json");

/// At most one icon change per this gap: a burst of states shows only its last one.
pub const MIN_GAP: Duration = Duration::from_millis(300);

/// The dot drawn on the mini-orb, one per family of orb states (none at rest).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayDot {
    Rest,
    Listen,
    Speak,
    Think,
    Act,
}

impl TrayDot {
    /// The dot for an orb state (`OrbState` of the interface); `None` for an unknown one.
    pub fn of_orb_state(state: &str) -> Option<Self> {
        Some(match state {
            "sleeping" | "error" | "offline" => Self::Rest,
            "listening" => Self::Listen,
            "speaking" => Self::Speak,
            "thinking" | "consulting" => Self::Think,
            "acting" | "confirming" => Self::Act,
            _ => return None,
        })
    }

    fn image(self) -> Image<'static> {
        match self {
            Self::Rest => tauri::include_image!("icons/tray/rest.png"),
            Self::Listen => tauri::include_image!("icons/tray/listen.png"),
            Self::Speak => tauri::include_image!("icons/tray/speak.png"),
            Self::Think => tauri::include_image!("icons/tray/think.png"),
            Self::Act => tauri::include_image!("icons/tray/act.png"),
        }
    }
}

/// What to do with a newly wanted dot.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// Already shown or already scheduled.
    Nothing,
    Now,
    After(Duration),
}

/// Icon pacing: the shown dot, when it last changed, and whether a later change is scheduled.
#[derive(Debug)]
pub struct Pace {
    shown: TrayDot,
    wanted: TrayDot,
    last: Option<Instant>,
    scheduled: bool,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            shown: TrayDot::Rest,
            wanted: TrayDot::Rest,
            last: None,
            scheduled: false,
        }
    }
}

impl Pace {
    pub fn want(&mut self, dot: TrayDot, now: Instant) -> Plan {
        self.wanted = dot;
        if self.scheduled {
            return Plan::Nothing;
        }
        if dot == self.shown {
            return Plan::Nothing;
        }
        match self.last.map(|l| now.saturating_duration_since(l)) {
            Some(since) if since < MIN_GAP => {
                self.scheduled = true;
                Plan::After(MIN_GAP - since)
            }
            _ => Plan::Now,
        }
    }

    /// The dot to draw now (the latest wanted one), noted as shown.
    pub fn take(&mut self, now: Instant) -> Option<TrayDot> {
        self.scheduled = false;
        if self.wanted == self.shown {
            return None;
        }
        self.shown = self.wanted;
        self.last = Some(now);
        Some(self.shown)
    }
}

/// The « Ne pas déranger » choices, as in the daily panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DndChoice {
    Off,
    Hour,
    Evening,
    Tomorrow,
}

const DND_CHOICES: [DndChoice; 4] = [
    DndChoice::Off,
    DndChoice::Hour,
    DndChoice::Evening,
    DndChoice::Tomorrow,
];

impl DndChoice {
    fn id(self) -> &'static str {
        match self {
            Self::Off => "dnd.off",
            Self::Hour => "dnd.hour",
            Self::Evening => "dnd.evening",
            Self::Tomorrow => "dnd.tomorrow",
        }
    }

    /// End of this choice from `now_ms` (Unix ms): one hour later, this evening 18:00 (midnight
    /// once past), tomorrow 9:00, local time; `None` turns it off.
    pub fn until(self, now_ms: u64) -> Option<u64> {
        match self {
            Self::Off => None,
            Self::Hour => Some(now_ms + 3_600_000),
            Self::Evening => {
                let evening = local_at(now_ms, 0, 18);
                Some(if evening > now_ms {
                    evening
                } else {
                    local_at(now_ms, 1, 0)
                })
            }
            Self::Tomorrow => Some(local_at(now_ms, 1, 9)),
        }
    }

    /// The choice a manual `until` came from (any other end counts as « 1 heure »). After
    /// midnight, a « ce soir » chosen late (ending at 0:00) or a « demain » (ending at 9:00 today)
    /// still reads as itself.
    pub fn of(until: Option<u64>, now_ms: u64) -> Self {
        match until {
            Some(u) if u > now_ms => {
                if u == local_at(now_ms, 0, 9) || Self::Tomorrow.until(now_ms) == Some(u) {
                    Self::Tomorrow
                } else if u == local_at(now_ms, 0, 0) || Self::Evening.until(now_ms) == Some(u) {
                    Self::Evening
                } else {
                    Self::Hour
                }
            }
            _ => Self::Off,
        }
    }
}

/// `day_offset` days from `now_ms`, at `hour`:00:00 local time, in Unix ms.
#[cfg(unix)]
pub fn local_at(now_ms: u64, day_offset: i32, hour: i32) -> u64 {
    let secs = (now_ms / 1000) as libc::time_t;
    // SAFETY: plain C structs owned here; `localtime_r` and `mktime` only write into `tm`.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&secs, &mut tm).is_null() {
            return now_ms;
        }
        tm.tm_mday += day_offset;
        tm.tm_hour = hour;
        tm.tm_min = 0;
        tm.tm_sec = 0;
        tm.tm_isdst = -1;
        let t = libc::mktime(&mut tm);
        if t < 0 {
            now_ms
        } else {
            t as u64 * 1000
        }
    }
}

/// shortcut: UTC on systems without the C clock, where the menu bar does not exist anyway.
#[cfg(not(unix))]
pub fn local_at(now_ms: u64, day_offset: i32, hour: i32) -> u64 {
    let day = now_ms / 86_400_000;
    ((day as i64 + i64::from(day_offset)) * 86_400_000 + i64::from(hour) * 3_600_000) as u64
}

#[derive(Deserialize)]
struct TrayTexts {
    talk: String,
    today: String,
    graph: String,
    #[serde(rename = "hideOrb")]
    hide_orb: String,
    #[serde(rename = "showOrb")]
    show_orb: String,
    settings: String,
    quit: String,
    #[serde(rename = "meetingStart")]
    meeting_start: String,
    #[serde(rename = "meetingStop")]
    meeting_stop: String,
}

#[derive(Deserialize)]
struct DndTexts {
    label: String,
    choices: DndChoiceTexts,
}

#[derive(Deserialize)]
struct DndChoiceTexts {
    off: String,
    hour: String,
    evening: String,
    tomorrow: String,
}

#[derive(Deserialize)]
struct DailyTexts {
    dnd: DndTexts,
}

#[derive(Deserialize)]
struct Texts {
    tray: TrayTexts,
    daily: DailyTexts,
}

fn texts() -> &'static Texts {
    static T: OnceLock<Texts> = OnceLock::new();
    T.get_or_init(|| serde_json::from_str(FR_JSON).expect("fr.json: tray and daily.dnd sections"))
}

impl DndChoiceTexts {
    fn of(&self, c: DndChoice) -> &str {
        match c {
            DndChoice::Off => &self.off,
            DndChoice::Hour => &self.hour,
            DndChoice::Evening => &self.evening,
            DndChoice::Tomorrow => &self.tomorrow,
        }
    }
}

/// The status item and the menu items that change.
pub struct Tray {
    icon: TrayIcon,
    talk: MenuItem<Wry>,
    meeting: MenuItem<Wry>,
    orb: MenuItem<Wry>,
    dnd: Vec<(DndChoice, CheckMenuItem<Wry>)>,
    pace: Mutex<Pace>,
}

/// Builds the status item once at start-up.
pub fn install(app: &AppHandle) -> tauri::Result<()> {
    let t = texts();
    let talk = MenuItem::with_id(app, "talk", &t.tray.talk, true, None::<&str>)?;
    let today = MenuItem::with_id(app, "today", &t.tray.today, true, None::<&str>)?;
    let graph = MenuItem::with_id(app, "graph", &t.tray.graph, true, None::<&str>)?;
    let meeting = MenuItem::with_id(app, "meeting", &t.tray.meeting_start, true, None::<&str>)?;
    let dnd: Vec<(DndChoice, CheckMenuItem<Wry>)> = DND_CHOICES
        .iter()
        .map(|&c| {
            CheckMenuItem::with_id(
                app,
                c.id(),
                t.daily.dnd.choices.of(c),
                true,
                c == DndChoice::Off,
                None::<&str>,
            )
            .map(|item| (c, item))
        })
        .collect::<tauri::Result<_>>()?;
    let dnd_items: Vec<&dyn tauri::menu::IsMenuItem<Wry>> =
        dnd.iter().map(|(_, i)| i as _).collect();
    let dnd_menu = Submenu::with_id_and_items(app, "dnd", &t.daily.dnd.label, true, &dnd_items)?;
    let orb = MenuItem::with_id(app, "orb", &t.tray.hide_orb, true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", &t.tray.settings, true, Some("CmdOrCtrl+,"))?;
    let quit = MenuItem::with_id(app, "quit", &t.tray.quit, true, Some("CmdOrCtrl+Q"))?;
    let menu = Menu::with_items(
        app,
        &[
            &talk,
            &today,
            &graph,
            &meeting,
            &PredefinedMenuItem::separator(app)?,
            &dnd_menu,
            &orb,
            &PredefinedMenuItem::separator(app)?,
            &settings,
            &quit,
        ],
    )?;
    let icon = TrayIconBuilder::with_id("ifa")
        .icon(TrayDot::Rest.image())
        .icon_as_template(false)
        .tooltip("Ifa")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| run(app, event.id().as_ref()))
        .build(app)?;
    app.manage(Arc::new(Tray {
        icon,
        talk,
        meeting,
        orb,
        dnd,
        pace: Mutex::new(Pace::default()),
    }));
    refresh(app);
    Ok(())
}

fn run(app: &AppHandle, id: &str) {
    match id {
        "talk" => {
            if let Some(hub) = app.try_state::<crate::voice::VoiceHub>() {
                hub.listen_now();
            }
        }
        "today" => spawn_ui(app, |app| crate::daily::show_panel(&app)),
        "graph" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let (lock, supervisor) = (
                    app.state::<Arc<crate::memory_cmd::MemoryLock>>(),
                    app.state::<Supervisor>(),
                );
                let windows = crate::graph_cmd::AppWindows(&app);
                let shown = crate::graph_cmd::show(
                    &lock,
                    supervisor.inner(),
                    &windows,
                    crate::graph_cmd::ShowMemory::Graph(None),
                )
                .await;
                log::info!("graph from the menu bar: {shown}");
            });
        }
        // The owner's click: starts (the system-audio prompt may follow) or stops a meeting.
        "meeting" => {
            if let Some(m) = app.try_state::<crate::meeting::MeetingService>() {
                if m.status().recording {
                    m.stop_meeting();
                } else {
                    m.start_meeting(crate::meeting::Via::Click, None);
                }
            }
        }
        "orb" => toggle_orb(app),
        "settings" => spawn_ui(app, |app| {
            crate::agent::open_settings_at(&app, &crate::agent::SettingsGoto::default())
        }),
        "quit" => app.exit(0),
        other => {
            if let Some(choice) = DND_CHOICES.into_iter().find(|c| c.id() == other) {
                set_dnd(app, choice);
            }
        }
    }
    refresh(app);
}

/// Windows are built off the menu's main-thread callback (building one there can deadlock).
fn spawn_ui(app: &AppHandle, f: impl FnOnce(AppHandle) -> Result<(), String> + Send + 'static) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = f(app) {
            log::warn!("menu bar action failed: {e}");
        }
    });
}

fn set_dnd(app: &AppHandle, choice: DndChoice) {
    let until = choice.until(crate::system_events::now_ms());
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let supervisor = app.state::<Supervisor>();
        if let Err(e) = supervisor
            .call("notify.dnd", json!({ "until": until }))
            .await
        {
            log::warn!("do-not-disturb not set from the menu bar: {e}");
        }
    });
}

fn toggle_orb(app: &AppHandle) {
    let Some(orb) = app.get_webview_window(ORB_LABEL) else {
        return;
    };
    let hide = !crate::window::orb_hidden(app);
    if let Some(hidden) = app.try_state::<OrbHidden>() {
        hidden.0.store(hide, std::sync::atomic::Ordering::SeqCst);
    }
    let done = if hide { orb.hide() } else { orb.show() };
    if let Err(e) = done {
        log::warn!("orb not toggled: {e}");
    }
}

/// Brings the changing items up to date: the push-to-talk shortcut, the orb item and the
/// do-not-disturb ticks.
pub fn refresh(app: &AppHandle) {
    let Some(tray) = app.try_state::<Arc<Tray>>() else {
        return;
    };
    let t = texts();
    let shortcut = app
        .try_state::<crate::voice::commands::PttShortcut>()
        .and_then(|s| s.current())
        .map(|s| s.into_string());
    if tray.talk.set_accelerator(shortcut.as_deref()).is_err() {
        let _ = tray.talk.set_accelerator(None::<&str>);
    }
    let recording = app
        .try_state::<crate::meeting::MeetingService>()
        .is_some_and(|m| m.status().recording);
    let _ = tray.meeting.set_text(if recording {
        &t.tray.meeting_stop
    } else {
        &t.tray.meeting_start
    });
    // From the owner's choice: before its first placement the orb is not shown yet, but not hidden.
    let shown = !crate::window::orb_hidden(app);
    let _ = tray.orb.set_text(if shown {
        &t.tray.hide_orb
    } else {
        &t.tray.show_orb
    });
    let dnd = app
        .try_state::<crate::daily::DndNow>()
        .map(|d| d.get())
        .unwrap_or(Value::Null);
    let active = DndChoice::of(dnd["until"].as_u64(), crate::system_events::now_ms());
    for (choice, item) in &tray.dnd {
        let _ = item.set_checked(*choice == active);
    }
}

/// The orb reports the state it shows; the menu bar icon follows, at most once per `MIN_GAP`.
#[tauri::command]
pub fn orb_state_report(
    app: AppHandle,
    window: WebviewWindow,
    state: String,
) -> Result<(), String> {
    if window.label() != ORB_LABEL {
        return Err("fenêtre non autorisée".into());
    }
    let dot = TrayDot::of_orb_state(&state).ok_or("unknown orb state")?;
    let Some(tray) = app.try_state::<Arc<Tray>>().map(|t| Arc::clone(&t)) else {
        return Ok(());
    };
    let plan = tray
        .pace
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .want(dot, Instant::now());
    match plan {
        Plan::Nothing => {}
        Plan::Now => draw(&tray),
        Plan::After(wait) => {
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(wait).await;
                draw(&tray);
            });
        }
    }
    Ok(())
}

fn draw(tray: &Tray) {
    let next = tray
        .pace
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take(Instant::now());
    if let Some(dot) = next {
        if let Err(e) = tray.icon.set_icon(Some(dot.image())) {
            log::warn!("menu bar icon not updated: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dots_follow_the_orb_state_families() {
        assert_eq!(TrayDot::of_orb_state("sleeping"), Some(TrayDot::Rest));
        assert_eq!(TrayDot::of_orb_state("offline"), Some(TrayDot::Rest));
        assert_eq!(TrayDot::of_orb_state("listening"), Some(TrayDot::Listen));
        assert_eq!(TrayDot::of_orb_state("speaking"), Some(TrayDot::Speak));
        assert_eq!(TrayDot::of_orb_state("consulting"), Some(TrayDot::Think));
        assert_eq!(TrayDot::of_orb_state("acting"), Some(TrayDot::Act));
        assert_eq!(TrayDot::of_orb_state("<script>"), None);
    }

    #[test]
    fn icon_changes_are_paced_and_keep_the_last_state() {
        let t0 = Instant::now();
        let mut p = Pace::default();
        assert_eq!(p.want(TrayDot::Rest, t0), Plan::Nothing);
        assert_eq!(p.want(TrayDot::Listen, t0), Plan::Now);
        assert_eq!(p.take(t0), Some(TrayDot::Listen));
        // Two changes within the gap: one deferred draw, of the latest.
        let t1 = t0 + Duration::from_millis(100);
        assert_eq!(
            p.want(TrayDot::Think, t1),
            Plan::After(MIN_GAP - Duration::from_millis(100))
        );
        assert_eq!(p.want(TrayDot::Speak, t1), Plan::Nothing);
        assert_eq!(p.take(t0 + MIN_GAP), Some(TrayDot::Speak));
        // Back to what is shown while nothing is pending: nothing to draw.
        assert_eq!(p.want(TrayDot::Speak, t0 + MIN_GAP * 3), Plan::Nothing);
        assert_eq!(p.want(TrayDot::Rest, t0 + MIN_GAP * 3), Plan::Now);
    }

    #[test]
    fn dnd_ends_are_local_and_named_back() {
        let now = crate::system_events::now_ms();
        let nine = local_at(now, 1, 9);
        let nine_today = local_at(now, 0, 9);
        // A day apart, give or take a daylight-saving hour.
        let day = nine.abs_diff(nine_today);
        assert!((23 * 3_600_000..=25 * 3_600_000).contains(&day), "{day}");
        for c in DND_CHOICES {
            assert_eq!(DndChoice::of(c.until(now), now), c);
        }
        assert_eq!(DndChoice::of(Some(now + 90 * 60_000), now), DndChoice::Hour);
        assert_eq!(DndChoice::of(Some(now - 1), now), DndChoice::Off);
        // Past midnight: « demain » set yesterday ends at 9:00 today, « ce soir » set late at 0:00.
        let today_nine = local_at(now, 0, 9);
        if today_nine > now {
            assert_eq!(DndChoice::of(Some(today_nine), now), DndChoice::Tomorrow);
        }
        let midnight = local_at(now, 0, 0);
        assert_eq!(
            DndChoice::of(Some(midnight), midnight - 3_600_000),
            DndChoice::Evening
        );
        assert!(DndChoice::Evening.until(now).unwrap() > now);
    }

    #[test]
    fn menu_texts_come_from_fr_json() {
        let t = texts();
        assert_eq!(t.tray.talk, "Parler à Ifa");
        assert_eq!(t.tray.meeting_start, "Enregistrer la réunion");
        assert_eq!(
            t.daily.dnd.choices.of(DndChoice::Evening),
            "Jusqu’à ce soir"
        );
    }
}
