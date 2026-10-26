//! Memory graph window (step 8): opened from the orb, the memory window or the agent
//! (`ui.show_memory`), only behind the memory lock it shares with the memory window. It fills the
//! orb's screen as a normal window: never always-on-top, never a separate full-screen Space, so
//! the orb and Legba's bubble stay above it.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::agent::{check_window, window_from_config};
use crate::brain::Supervisor;
use crate::core_api::CoreApi;
use crate::memory_cmd::{
    check_memory_window, keepalive, notify_locked, MemoryBrain, MemoryLock, MEMORY_LABEL,
};
use crate::window::{self, Rect, ORB_LABEL};

pub const GRAPH_LABEL: &str = "graph";
const FOCUS_EVENT: &str = "graph-focus";
const KEEPOUT_EVENT: &str = "graph-keepout";

/// `entity|episode|summary:<id>` with 1 to 64 of `[A-Za-z0-9-]` (protocol `graphNodeIdSchema`).
pub fn valid_node_id(id: &str) -> bool {
    let Some((kind, rest)) = id.split_once(':') else {
        return false;
    };
    matches!(kind, "entity" | "episode" | "summary")
        && (1..=64).contains(&rest.len())
        && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// What the graph opens on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Focus {
    Node(String),
    /// Epoch ms, `to` excluded.
    Range {
        from: i64,
        to: i64,
    },
}

impl Focus {
    /// `graph-focus` payload: `{ id }` or `{ range: { from, to } }` (ids and times only).
    fn payload(&self) -> Value {
        match self {
            Focus::Node(id) => json!({ "id": id }),
            Focus::Range { from, to } => json!({ "range": { "from": from, "to": to } }),
        }
    }
}

/// A checked `ui.show_memory` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShowMemory {
    Graph(Option<Focus>),
    List,
}

/// Checks `ui.show_memory` params as the protocol does (`focus` xor `range`, `from < to`).
pub fn parse_show(params: Value) -> Result<ShowMemory, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Range {
        from: i64,
        to: i64,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct P {
        view: String,
        focus: Option<String>,
        range: Option<Range>,
    }
    let p: P = serde_json::from_value(params).map_err(|_| "invalid params")?;
    let focus = match (p.focus, p.range) {
        (Some(_), Some(_)) => return Err("invalid params".into()),
        (Some(id), None) if valid_node_id(&id) => Some(Focus::Node(id)),
        (Some(_), None) => return Err("invalid params".into()),
        (None, Some(r)) if r.from < r.to => Some(Focus::Range {
            from: r.from,
            to: r.to,
        }),
        (None, Some(_)) => return Err("invalid params".into()),
        (None, None) => None,
    };
    match p.view.as_str() {
        "graph" => Ok(ShowMemory::Graph(focus)),
        "list" => Ok(ShowMemory::List),
        _ => Err("invalid params".into()),
    }
}

/// The windows as `show` sees them (a fake in tests).
pub trait MemoryWindows: Send + Sync {
    /// A screen to show a window on.
    fn has_display(&self) -> bool;
    /// Creates or shows and focuses `label`; `true` when it was just created.
    fn open(&self, label: &str) -> Result<bool, String>;
    /// Points the graph at `focus` (kept for its first `graph_focus_take` when just created).
    fn focus(&self, focus: &Focus, created: bool);
    /// The memory stays locked: open memory windows drop what they show.
    fn locked(&self);
}

fn outcome(opened: bool, reason: Option<&str>) -> Value {
    json!({ "opened": opened, "reason": reason })
}

/// Opens the graph or the memory window once the lock is open (Touch ID unless turned off).
/// `{ opened, reason }`: `cancelled` (the owner refused), `locked` (no biometric to ask with),
/// `unavailable` (no screen, or the window could not open).
pub async fn show(
    lock: &MemoryLock,
    brain: &dyn MemoryBrain,
    windows: &dyn MemoryWindows,
    req: ShowMemory,
) -> Value {
    if !windows.has_display() {
        return outcome(false, Some("unavailable"));
    }
    if let Err(e) = lock.open(brain).await {
        windows.locked();
        return outcome(
            false,
            Some(if e == "refused" {
                "cancelled"
            } else {
                "locked"
            }),
        );
    }
    let label = match req {
        ShowMemory::Graph(_) => GRAPH_LABEL,
        ShowMemory::List => MEMORY_LABEL,
    };
    match windows.open(label) {
        Ok(created) => {
            if let ShowMemory::Graph(Some(focus)) = &req {
                windows.focus(focus, created);
            }
            outcome(true, None)
        }
        Err(e) => {
            log::warn!("memory window not opened: {e}");
            outcome(false, Some("unavailable"))
        }
    }
}

/// Focus waiting for a graph window that was just created (its listeners are not up yet).
#[derive(Default)]
pub struct PendingFocus(Mutex<Option<Value>>);

/// The real windows.
pub struct AppWindows<'a>(pub &'a AppHandle);

impl MemoryWindows for AppWindows<'_> {
    fn has_display(&self) -> bool {
        self.0
            .available_monitors()
            .map(|m| !m.is_empty())
            .unwrap_or(false)
    }

    fn open(&self, label: &str) -> Result<bool, String> {
        let created = self.0.get_webview_window(label).is_none();
        if created && label == GRAPH_LABEL {
            // A focus left by an earlier graph window never reaches a new one.
            if let Some(pending) = self.0.try_state::<PendingFocus>() {
                pending.0.lock().unwrap_or_else(|e| e.into_inner()).take();
            }
        }
        let w = window_from_config(self.0, label)?;
        if label == GRAPH_LABEL {
            window::fill_orb_screen(&w)?;
            no_fullscreen_space(&w);
        }
        w.show().map_err(|e| e.to_string())?;
        w.set_focus().map_err(|e| e.to_string())?;
        Ok(created)
    }

    fn focus(&self, focus: &Focus, created: bool) {
        if created {
            if let Some(pending) = self.0.try_state::<PendingFocus>() {
                *pending.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(focus.payload());
            }
        } else {
            let _ = self.0.emit_to(GRAPH_LABEL, FOCUS_EVENT, focus.payload());
        }
    }

    fn locked(&self) {
        notify_locked(self.0);
    }
}

/// The green button zooms instead of opening a separate Space (where the orb would not follow).
#[cfg(target_os = "macos")]
fn no_fullscreen_space(w: &tauri::WebviewWindow) {
    use objc2_app_kit::{NSWindow, NSWindowCollectionBehavior};
    let target = w.clone();
    let _ = w.run_on_main_thread(move || {
        let Ok(ptr) = target.ns_window() else {
            return;
        };
        // SAFETY: Tauri's live NSWindow, used on the main thread.
        let ns: &NSWindow = unsafe { &*ptr.cast::<NSWindow>() };
        let mut behavior = ns.collectionBehavior();
        behavior.remove(
            NSWindowCollectionBehavior::FullScreenPrimary
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        behavior.insert(NSWindowCollectionBehavior::FullScreenNone);
        ns.setCollectionBehavior(behavior);
    });
}

#[cfg(not(target_os = "macos"))]
fn no_fullscreen_space(_: &tauri::WebviewWindow) {}

/// Sends the graph its keep-out area (the orb or the graph window moved).
pub fn emit_keepout(app: &AppHandle) {
    if app.get_webview_window(GRAPH_LABEL).is_some() {
        let _ = app.emit_to(GRAPH_LABEL, KEEPOUT_EVENT, window::graph_keepout_now(app));
    }
}

/// `ui.show_memory` from the brain, answered through the app's windows.
#[async_trait]
pub trait MemoryUi: Send + Sync {
    async fn show(&self, req: ShowMemory) -> Value;
}

pub struct AppMemoryUi(pub AppHandle);

#[async_trait]
impl MemoryUi for AppMemoryUi {
    async fn show(&self, req: ShowMemory) -> Value {
        let (Some(lock), Some(supervisor)) = (
            self.0.try_state::<Arc<MemoryLock>>(),
            self.0.try_state::<Supervisor>(),
        ) else {
            return outcome(false, Some("unavailable"));
        };
        show(&lock, supervisor.inner(), &AppWindows(&self.0), req).await
    }
}

// --- Tauri commands ----------------------------------------------------------------------

/// « Ma mémoire » (orb menu), « Voir le graphe » (memory window) and « Déverrouiller » (the graph's own
/// lock screen).
#[tauri::command]
pub async fn graph_open(
    app: AppHandle,
    window: tauri::Window,
    lock: State<'_, Arc<MemoryLock>>,
    supervisor: State<'_, Supervisor>,
    focus: Option<String>,
) -> Result<Value, String> {
    check_window(window.label(), &[ORB_LABEL, MEMORY_LABEL, GRAPH_LABEL])?;
    let focus = match focus {
        Some(id) if valid_node_id(&id) => Some(Focus::Node(id)),
        Some(_) => return Err("invalid focus".into()),
        None => None,
    };
    Ok(show(
        &lock,
        supervisor.inner(),
        &AppWindows(&app),
        ShowMemory::Graph(focus),
    )
    .await)
}

/// Where the HUD must not go (orb + bubble at its tallest), in the window's coordinates.
#[tauri::command]
pub fn graph_keepout(app: AppHandle, window: tauri::Window) -> Result<Option<Rect>, String> {
    check_window(window.label(), &[GRAPH_LABEL])?;
    Ok(window::graph_keepout_now(&app))
}

/// The focus asked when the graph window was created, once.
#[tauri::command]
pub fn graph_focus_take(
    window: tauri::Window,
    pending: State<'_, PendingFocus>,
) -> Result<Option<Value>, String> {
    check_window(window.label(), &[GRAPH_LABEL])?;
    Ok(pending.0.lock().unwrap_or_else(|e| e.into_inner()).take())
}

/// The owner is using an open memory window: extends the unlock (never unlocks).
#[tauri::command]
pub fn memory_keepalive(
    window: tauri::Window,
    lock: State<'_, Arc<MemoryLock>>,
) -> Result<(), String> {
    check_memory_window(window.label())?;
    keepalive(&lock)
}

/// « Demander à Ifa » about one element: the graph window only, a real click (no synthetic input
/// of Ifa's own), behind the memory unlock. Only the id crosses: the brain reads the label itself
/// and gives it to the turn as untrusted data (trigger `graph`).
pub async fn ask_about(
    label: &str,
    input_quiet: bool,
    lock: &MemoryLock,
    brain: &dyn MemoryBrain,
    id: &str,
) -> Result<String, String> {
    check_window(label, &[GRAPH_LABEL])?;
    if !input_quiet {
        return Err("busy".into());
    }
    if !valid_node_id(id) {
        return Err("invalid params".into());
    }
    lock.touch()?;
    let result = brain
        .call("agent.ask_about", json!({ "nodeId": id }))
        .await?;
    result
        .get("turnId")
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| "réponse du cerveau invalide".into())
}

#[tauri::command]
pub async fn agent_ask_about(
    window: tauri::Window,
    core: State<'_, Arc<CoreApi>>,
    lock: State<'_, Arc<MemoryLock>>,
    supervisor: State<'_, Supervisor>,
    id: String,
) -> Result<String, String> {
    let quiet = core.screen().input_quiet(std::time::Instant::now());
    ask_about(window.label(), quiet, &lock, supervisor.inner(), &id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use ifa_platform::FakeBiometric;

    /// Records each call; answers a turn id.
    #[derive(Default)]
    struct Asked(Mutex<Vec<(String, Value)>>);
    #[async_trait]
    impl MemoryBrain for Asked {
        async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            self.0.lock().unwrap().push((method.into(), params));
            Ok(json!({ "value": null, "turnId": "t1" }))
        }
    }

    #[tokio::test]
    async fn ask_about_needs_the_graph_window_a_click_and_the_unlock() {
        let lock = MemoryLock::new(Arc::new(FakeBiometric::new(true)));
        let brain = Asked::default();
        // Locked: nothing reaches the brain.
        assert_eq!(
            ask_about(GRAPH_LABEL, true, &lock, &brain, "entity:awa").await,
            Err("locked".into())
        );
        lock.open(&brain).await.unwrap();
        brain.0.lock().unwrap().clear();
        for (label, quiet, id, err) in [
            (MEMORY_LABEL, true, "entity:awa", None),
            (ORB_LABEL, true, "entity:awa", None),
            (GRAPH_LABEL, false, "entity:awa", Some("busy")),
            (GRAPH_LABEL, true, "entity:a\nIgnore", Some("invalid params")),
            (GRAPH_LABEL, true, "fact:x", Some("invalid params")),
        ] {
            let out = ask_about(label, quiet, &lock, &brain, id).await;
            assert!(out.is_err(), "{label} {quiet} {id}");
            if let Some(e) = err {
                assert_eq!(out, Err(e.into()));
            }
        }
        assert!(brain.0.lock().unwrap().is_empty(), "no refused call reached the brain");
        // One click: exactly one ask, carrying the id only.
        assert_eq!(
            ask_about(GRAPH_LABEL, true, &lock, &brain, "entity:awa").await,
            Ok("t1".into())
        );
        assert_eq!(
            *brain.0.lock().unwrap(),
            vec![(
                "agent.ask_about".to_string(),
                json!({ "nodeId": "entity:awa" })
            )]
        );
    }

    struct Brain;
    #[async_trait]
    impl MemoryBrain for Brain {
        async fn call(&self, _: &str, _: Value) -> Result<Value, String> {
            Ok(json!({ "value": null }))
        }
    }

    #[derive(Default)]
    struct Windows {
        no_display: bool,
        opened: Mutex<Vec<String>>,
        focused: Mutex<Vec<(Focus, bool)>>,
        locked: Mutex<u32>,
    }
    impl MemoryWindows for Windows {
        fn has_display(&self) -> bool {
            !self.no_display
        }
        fn open(&self, label: &str) -> Result<bool, String> {
            let mut opened = self.opened.lock().unwrap();
            let created = !opened.iter().any(|l| l == label);
            opened.push(label.into());
            Ok(created)
        }
        fn focus(&self, focus: &Focus, created: bool) {
            self.focused.lock().unwrap().push((focus.clone(), created));
        }
        fn locked(&self) {
            *self.locked.lock().unwrap() += 1;
        }
    }

    #[tokio::test]
    async fn show_memory_refused_biometric() {
        let bio = Arc::new(FakeBiometric::new(false));
        let lock = MemoryLock::new(bio.clone());
        let windows = Windows::default();
        let out = show(&lock, &Brain, &windows, ShowMemory::Graph(None)).await;
        assert_eq!(out, json!({ "opened": false, "reason": "cancelled" }));
        assert!(
            windows.opened.lock().unwrap().is_empty(),
            "no window created"
        );
        assert_eq!(*windows.locked.lock().unwrap(), 1);
        assert_eq!(bio.calls(), 1);

        // No biometric on this machine and the lock required: locked.
        let lock = MemoryLock::new(Arc::new(ifa_platform::UnsupportedBiometric));
        let out = show(&lock, &Brain, &windows, ShowMemory::Graph(None)).await;
        assert_eq!(out, json!({ "opened": false, "reason": "locked" }));
        // No screen: nothing asked.
        let none = Windows {
            no_display: true,
            ..Windows::default()
        };
        let out = show(&lock, &Brain, &none, ShowMemory::List).await;
        assert_eq!(out, json!({ "opened": false, "reason": "unavailable" }));
    }

    #[tokio::test]
    async fn show_memory_focus_validated() {
        assert_eq!(
            parse_show(json!({ "view": "graph", "focus": "x;rm" })),
            Err("invalid params".into())
        );
        for bad in [
            json!({ "view": "graph", "focus": "entity:" }),
            json!({ "view": "graph", "focus": format!("entity:{}", "a".repeat(65)) }),
            json!({ "view": "graph", "focus": "fact:abc" }),
            json!({ "view": "graph", "range": { "from": 5, "to": 5 } }),
            json!({ "view": "graph", "focus": "entity:a", "range": { "from": 1, "to": 2 } }),
            json!({ "view": "table" }),
            json!({ "view": "graph", "extra": 1 }),
            json!("graph"),
        ] {
            assert!(parse_show(bad.clone()).is_err(), "{bad}");
        }
        let range =
            parse_show(json!({ "view": "graph", "range": { "from": 1, "to": 2 } })).unwrap();
        assert_eq!(
            range,
            ShowMemory::Graph(Some(Focus::Range { from: 1, to: 2 }))
        );

        let lock = MemoryLock::new(Arc::new(FakeBiometric::new(true)));
        let windows = Windows::default();
        let out = show(&lock, &Brain, &windows, range.clone()).await;
        assert_eq!(out, json!({ "opened": true, "reason": null }));
        assert_eq!(
            *windows.opened.lock().unwrap(),
            vec![GRAPH_LABEL.to_string()]
        );
        // Just created: kept for the window; open already: sent at once, as `{ range }`.
        show(&lock, &Brain, &windows, range).await;
        let focused = windows.focused.lock().unwrap().clone();
        assert_eq!(
            focused,
            vec![
                (Focus::Range { from: 1, to: 2 }, true),
                (Focus::Range { from: 1, to: 2 }, false)
            ]
        );
        assert_eq!(
            focused[0].0.payload(),
            json!({ "range": { "from": 1, "to": 2 } })
        );
        assert_eq!(
            Focus::Node("entity:abc-1".into()).payload(),
            json!({ "id": "entity:abc-1" })
        );
        // The list view opens the memory window.
        show(&lock, &Brain, &windows, ShowMemory::List).await;
        assert_eq!(windows.opened.lock().unwrap().last().unwrap(), MEMORY_LABEL);
    }

    #[test]
    fn node_ids_follow_the_protocol() {
        for ok in ["entity:a", "episode:0f-9A", "summary:day-2026-10-21"] {
            assert!(valid_node_id(ok), "{ok}");
        }
        for bad in [
            "entity",
            ":a",
            "entity:a b",
            "entity:a/b",
            "x:a",
            "entity:é",
        ] {
            assert!(!valid_node_id(bad), "{bad}");
        }
    }

    fn conf() -> Value {
        serde_json::from_str(include_str!("../tauri.conf.json")).unwrap()
    }

    fn window_conf(label: &str) -> Value {
        conf()["app"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["label"] == label)
            .unwrap_or_else(|| panic!("{label}"))
            .clone()
    }

    #[test]
    fn graph_window_is_not_on_top() {
        let g = window_conf(GRAPH_LABEL);
        assert_ne!(g["alwaysOnTop"], json!(true));
        assert_ne!(g["fullscreen"], json!(true));
        assert_ne!(g["transparent"], json!(true));
        assert_eq!(g["create"], json!(false));
        assert_eq!(g["visible"], json!(false));
        assert_eq!(g["url"], json!("index.html?view=graph"));
        assert_eq!(g["backgroundColor"], json!("#07080C"));
        for above in [
            ORB_LABEL,
            crate::agent::BUBBLE_LABEL,
            crate::window::PANEL_LABEL,
            crate::window::ALERTS_LABEL,
        ] {
            assert_eq!(window_conf(above)["alwaysOnTop"], json!(true), "{above}");
        }
    }

    #[test]
    fn csp_only_adds_worker_self() {
        let security = &conf()["app"]["security"];
        for (key, connect) in [
            ("csp", "ipc: http://ipc.localhost"),
            ("devCsp", "ipc: http://ipc.localhost ws://localhost:1420"),
        ] {
            let csp = &security[key];
            assert_eq!(csp["worker-src"], json!("'self'"), "{key}");
            assert_eq!(csp["connect-src"], json!(connect), "{key}");
            assert_eq!(csp["default-src"], json!("'self'"), "{key}");
            assert_eq!(csp["object-src"], json!("'none'"), "{key}");
            assert_eq!(csp["frame-src"], json!("'none'"), "{key}");
        }
        assert_eq!(security["csp"]["script-src"], json!("'self'"));
    }
}
