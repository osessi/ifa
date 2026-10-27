//! Setup assistant window: first launch, placement clear of the orb, scoped writes, completion.

use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State, WebviewWindow};

use crate::agent::{check_window, open_configured, SETTINGS_LABEL, SETUP_LABEL};
use crate::brain::Supervisor;
use crate::voice::{VoiceHub, ENROLL_WINDOW};
use crate::window::{logical_size, place_clear_of_orb, NEAR_ORB_MARGIN};

/// Logical size of the setup window (also in `tauri.conf.json`).
pub const SETUP_SIZE: (f64, f64) = (720.0, 640.0);
/// Settings window: preferred size, then its minimum when the preferred one would touch the orb.
pub const SETTINGS_SIZES: [(f64, f64); 2] = [(800.0, 620.0), (680.0, 480.0)];
/// Gap kept between a placed window and the screen edges or the keep-out.
pub const PLACE_MARGIN: f64 = NEAR_ORB_MARGIN as f64;

pub const COMPLETED_KEY: &str = "setup.completed";
pub const STEP_KEY: &str = "setup.step";
/// « Plus tard » on the voice step, kept across a relaunch.
pub const VOICE_SKIPPED_KEY: &str = "setup.voice_skipped";
/// Version of the first-launch rule last applied; below `ONBOARDING_REVISION`, an install
/// marked set up without any voice is shown the onboarding once.
pub const REVISION_KEY: &str = "setup.revision";
pub const ONBOARDING_REVISION: u64 = 2;
const PRESET_KEY: &str = "models.preset";
const TAPS_ENABLED_KEY: &str = "triggers.taps_enabled";
/// Reads of the first-launch state per brain ready state, one second apart.
const READ_ATTEMPTS: u32 = 3;

/// The only settings the setup window writes (`setup_set`); `setup_set_params` checks each value.
pub const SETUP_KEYS: [&str; 10] = [
    "user.first_name",
    "orb.eyes",
    "orb.rest",
    "ui.accent",
    "models.preset",
    "models.roles",
    "ui.theme",
    STEP_KEY,
    VOICE_SKIPPED_KEY,
    TAPS_ENABLED_KEY,
];

/// `setup.completed` as the core last read or wrote it. Unknown until the brain answers:
/// treated as completed, so enrollment stays in its own window.
pub struct SetupCompleted(AtomicBool);

impl Default for SetupCompleted {
    fn default() -> Self {
        Self(AtomicBool::new(true))
    }
}

impl SetupCompleted {
    pub fn get(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    pub fn set(&self, completed: bool) {
        self.0.store(completed, Ordering::SeqCst);
    }

    /// Marks setup completed; true only when it was not (the greeting runs once).
    pub fn complete(&self) -> bool {
        !self.0.swap(true, Ordering::SeqCst)
    }
}

/// The first-launch decision has been applied (consumed only after successful reads).
#[derive(Default)]
pub struct FirstLaunchSync(tokio::sync::Mutex<bool>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstLaunch {
    /// Not set up: the assistant opens (and opens again at each launch until completed).
    OpenSetup,
    /// Install from before the assistant (a preset chosen, neither `setup.completed` nor
    /// `setup.step`) that has a voice: marked set up.
    MarkCompleted,
    Done,
}

/// The core writes `setup.completed = false` when it opens the assistant, and the assistant saves
/// `setup.step` from its first screen: an interrupted setup is never taken for an old install.
/// Before `ONBOARDING_REVISION`, an install with neither a voiceprint nor the voice pack
/// (`voice_ready` false) is not set up, even marked completed: the onboarding opens once for it.
pub fn first_launch(
    completed: &Value,
    preset: &Value,
    step: &Value,
    revision: &Value,
    voice_ready: bool,
) -> FirstLaunch {
    let migrated = revision.as_u64() >= Some(ONBOARDING_REVISION);
    match (completed, preset, step) {
        (Value::Bool(true), _, _) if migrated || voice_ready => FirstLaunch::Done,
        (Value::Null, p, Value::Null) if !p.is_null() && voice_ready => FirstLaunch::MarkCompleted,
        _ => FirstLaunch::OpenSetup,
    }
}

/// The settings `first_launch` reads, in its argument order.
pub struct LaunchSettings {
    pub completed: Value,
    pub preset: Value,
    pub step: Value,
    pub revision: Value,
}

impl LaunchSettings {
    pub fn from_reads(
        completed: Result<Value, String>,
        preset: Result<Value, String>,
        step: Result<Value, String>,
        revision: Result<Value, String>,
    ) -> Result<Self, String> {
        Ok(Self {
            completed: completed?,
            preset: preset?,
            step: step?,
            revision: revision?,
        })
    }

    pub fn decide(&self, voice_ready: bool) -> FirstLaunch {
        first_launch(
            &self.completed,
            &self.preset,
            &self.step,
            &self.revision,
            voice_ready,
        )
    }

    /// The decision depends on the voice: only then are the voiceprint and the pack read.
    pub fn needs_voice(&self) -> bool {
        self.decide(true) != self.decide(false)
    }

    pub fn migrated(&self) -> bool {
        self.revision.as_u64() >= Some(ONBOARDING_REVISION)
    }

    /// An install marked completed is shown the onboarding again: from its first screen, not
    /// from the « done » the old assistant saved.
    pub fn restarts_onboarding(&self, decision: FirstLaunch) -> bool {
        decision == FirstLaunch::OpenSetup && self.completed == Value::Bool(true)
    }
}

pub fn check_setup_window(label: &str) -> Result<(), String> {
    check_window(label, &[SETUP_LABEL])
}

/// Enrollment runs in its own window; the setup window may run it until setup is completed, or
/// while no voiceprint is (or may be) stored: replacing one goes through the voice settings.
pub fn check_enroll_window(
    label: &str,
    setup_completed: bool,
    voiceprint: bool,
) -> Result<(), String> {
    if setup_completed && voiceprint {
        check_window(label, &[ENROLL_WINDOW])
    } else {
        check_window(label, &[ENROLL_WINDOW, SETUP_LABEL])
    }
}

/// Steps of the assistant (`SETUP_STEPS` in `setup/flow.ts`).
/// Where an onboarding shown again to a completed install starts.
const FIRST_STEP: &str = "welcome";
const SETUP_STEPS: [&str; 11] = [
    "welcome",
    "name",
    "look",
    "states",
    "models",
    "speech",
    "voice",
    "triggers",
    "permissions",
    "wake",
    "done",
];
/// `models.preset` values (`presetSettingSchema` in the protocol).
const PRESETS: [&str; 6] = [
    "openrouter",
    "economique",
    "premium",
    "premium_openai",
    "local",
    "custom",
];
/// Largest `models.roles` object written (four roles of a provider and a model id).
const MAX_ROLES_BYTES: usize = 4096;
/// Largest `models.custom` list written (the brain keeps 100 entries of a few hundred bytes).
const MAX_CUSTOM_BYTES: usize = 65_536;
const CUSTOM_MODELS_KEY: &str = "models.custom";
/// One read-modify-write of `models.custom` at a time (quick successive picks).
static CUSTOM_CHANGE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Step 6's first-name rule (`validateFirstName`): a letter, then letters, spaces, apostrophes or
/// hyphens, 40 at most; `null` clears it.
fn first_name_ok(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => {
            let mut chars = s.chars();
            chars.next().is_some_and(char::is_alphabetic)
                && s.encode_utf16().count() <= 40
                && chars.all(|c| c.is_alphabetic() || matches!(c, ' ' | '\'' | '’' | '-'))
        }
        _ => false,
    }
}

/// Bidirectional formatting characters (they could disguise a name).
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// One OpenRouter model picked in setup: exactly these fields, OpenRouter's fixed address and key
/// (no `baseUrl`, no `keySlug`), the brain's id rule, prices finite ≥ 0 or null.
fn openrouter_entry_ok(v: &Value) -> bool {
    let Some(m) = v.as_object() else {
        return false;
    };
    let allowed = [
        "provider",
        "model",
        "label",
        "priceInPerM",
        "priceOutPerM",
        "tools",
        "vision",
    ];
    let id_ok = m.get("model").and_then(Value::as_str).is_some_and(|id| {
        (1..=200).contains(&id.len())
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._:~/-".contains(c))
    });
    let label_ok = match m.get("label") {
        None => true,
        Some(Value::String(s)) => {
            let n = s.trim().chars().count();
            (1..=100).contains(&n) && !s.chars().any(|c| c.is_control() || is_bidi_control(c))
        }
        _ => false,
    };
    let price_ok = |k: &str| match m.get(k) {
        None | Some(Value::Null) => true,
        Some(p) => p.as_f64().is_some_and(|x| x.is_finite() && x >= 0.0),
    };
    m.keys().all(|k| allowed.contains(&k.as_str()))
        && m.get("provider") == Some(&json!("openrouter"))
        && id_ok
        && label_ok
        && price_ok("priceInPerM")
        && price_ok("priceOutPerM")
        && m.get("tools").is_some_and(Value::is_boolean)
        && m.get("vision").is_some_and(Value::is_boolean)
}

/// `models.custom` with `entry` added, or replacing the OpenRouter entry of the same id; every
/// other entry kept as stored. A stored value that is not a list is refused, never overwritten.
fn upsert_openrouter(stored: Value, entry: Value) -> Result<Value, String> {
    let mut list = match stored {
        Value::Null => Vec::new(),
        Value::Array(list) => list,
        _ => return Err("models.custom unreadable".into()),
    };
    let same = |m: &Value| {
        m.get("provider") == entry.get("provider") && m.get("model") == entry.get("model")
    };
    match list.iter().position(same) {
        Some(i) => list[i] = entry,
        None => list.push(entry),
    }
    let list = Value::Array(list);
    if list.to_string().len() > MAX_CUSTOM_BYTES {
        return Err("models.custom too large".into());
    }
    Ok(list)
}

/// « Personnalisé »: saves one OpenRouter model, read-modify-write in the core so the owner's
/// other models (any provider, endpoints) stay; a failed read writes nothing.
#[tauri::command]
pub async fn setup_add_openrouter_model(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    entry: Value,
) -> Result<(), String> {
    check_setup_window(window.label())?;
    if !openrouter_entry_ok(&entry) {
        return Err("invalid value".into());
    }
    let _one = CUSTOM_CHANGE.lock().await;
    let stored = get(&supervisor, CUSTOM_MODELS_KEY).await?;
    set(
        &supervisor,
        CUSTOM_MODELS_KEY,
        upsert_openrouter(stored, entry)?,
    )
    .await
}

fn value_ok(key: &str, v: &Value) -> bool {
    let one_of = |allowed: &[&str]| v.as_str().is_some_and(|s| allowed.contains(&s));
    match key {
        "user.first_name" => first_name_ok(v),
        "models.preset" => v.is_null() || one_of(&PRESETS),
        "models.roles" => v.is_object() && v.to_string().len() <= MAX_ROLES_BYTES,
        "ui.theme" => one_of(&["system", "light", "dark"]),
        "orb.eyes" => one_of(&["almond", "soft", "pills"]),
        "orb.rest" => one_of(&["breathe", "still"]),
        "ui.accent" => one_of(&["indigo", "brass", "blue", "laterite", "system"]),
        STEP_KEY => one_of(&SETUP_STEPS),
        VOICE_SKIPPED_KEY | TAPS_ENABLED_KEY => v.is_boolean(),
        _ => false,
    }
}

/// Parameters of the brain's `settings.set` for a setup write; a key outside `SETUP_KEYS` or a
/// value of the wrong shape is refused here, before the brain is called.
pub fn setup_set_params(key: &str, value: Value) -> Result<Value, String> {
    if !SETUP_KEYS.contains(&key) {
        return Err("setting not writable from setup".into());
    }
    if !value_ok(key, &value) {
        return Err("invalid value".into());
    }
    Ok(json!({ "key": key, "value": value }))
}

/// Places the setup or settings window clear of the orb and its bubble, at every opening.
pub fn place(window: &WebviewWindow) {
    let sizes = match window.label() {
        SETUP_LABEL => vec![SETUP_SIZE],
        crate::updates::WHATS_NEW_LABEL => vec![crate::updates::WHATS_NEW_SIZE],
        SETTINGS_LABEL => {
            vec![
                logical_size(window).unwrap_or(SETTINGS_SIZES[0]),
                SETTINGS_SIZES[1],
            ]
        }
        _ => return,
    };
    if let Err(e) = place_clear_of_orb(window, &sizes, PLACE_MARGIN) {
        log::warn!("window not placed clear of the orb: {e}");
    }
}

pub fn open_setup(app: &AppHandle) -> Result<(), String> {
    open_configured(app, SETUP_LABEL)
}

async fn get(supervisor: &Supervisor, key: &str) -> Result<Value, String> {
    supervisor
        .call("settings.get", json!({ "key": key }))
        .await
        .map(|r| r.get("value").cloned().unwrap_or(Value::Null))
        .map_err(|e| e.to_string())
}

async fn set(supervisor: &Supervisor, key: &str, value: Value) -> Result<(), String> {
    supervisor
        .call("settings.set", json!({ "key": key, "value": value }))
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

async fn read_launch_settings(supervisor: &Supervisor) -> Result<LaunchSettings, String> {
    LaunchSettings::from_reads(
        get(supervisor, COMPLETED_KEY).await,
        get(supervisor, PRESET_KEY).await,
        get(supervisor, STEP_KEY).await,
        get(supervisor, REVISION_KEY).await,
    )
}

/// A voiceprint is (or may be) stored, or the voice pack is complete. An error (no voice hub
/// yet, brain call failed) leaves the decision for a later read: nothing is written.
async fn read_voice_ready(app: &AppHandle, supervisor: &Supervisor) -> Result<bool, String> {
    // Not started yet: unknown, never taken as ready (the read is retried).
    let Some(hub) = app.try_state::<VoiceHub>() else {
        return Err("voice not started".into());
    };
    if hub.voiceprint_after_load().await? {
        return Ok(true);
    }
    let pack = supervisor
        .call("models.voice_pack.status", json!({}))
        .await
        .map_err(|e| e.to_string())?;
    Ok(pack.get("missingBytes").and_then(Value::as_u64) == Some(0))
}

async fn read_first_launch(
    app: &AppHandle,
    supervisor: &Supervisor,
) -> Result<(FirstLaunch, LaunchSettings), String> {
    let settings = read_launch_settings(supervisor).await?;
    let voice_ready = if settings.needs_voice() {
        read_voice_ready(app, supervisor).await?
    } else {
        false
    };
    Ok((settings.decide(voice_ready), settings))
}

/// At every ready state of the brain until it has been applied once: opens the assistant until
/// setup is completed; an install from before the assistant is marked set up once. A failed read
/// is retried, then left to the next ready state (a failed brain shows on the orb).
pub async fn sync_on_ready(app: AppHandle) {
    // A ready state can come before `app.manage(supervisor)` (the relay guards the same race):
    // nothing is consumed, the next ready state applies it.
    let (Some(sync), Some(supervisor)) = (
        app.try_state::<FirstLaunchSync>(),
        app.try_state::<Supervisor>(),
    ) else {
        return;
    };
    let mut applied = sync.0.lock().await;
    if *applied {
        return;
    }
    let mut read = read_first_launch(&app, &supervisor).await;
    for _ in 1..READ_ATTEMPTS {
        if read.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        read = read_first_launch(&app, &supervisor).await;
    }
    let (action, settings) = match read {
        Ok(action) => action,
        Err(e) => {
            log::warn!("setup state unreadable, retried at the next brain ready state: {e}");
            return;
        }
    };
    *applied = true;
    app.state::<SetupCompleted>()
        .set(action != FirstLaunch::OpenSetup);
    // The action's own write succeeded: only then is the once-only voice check recorded.
    let recorded = match action {
        FirstLaunch::OpenSetup => {
            // From now on « absent » means an install from before the assistant.
            let mut ok = set(&supervisor, COMPLETED_KEY, json!(false)).await;
            if ok.is_ok() && settings.restarts_onboarding(action) {
                ok = set(&supervisor, STEP_KEY, json!(FIRST_STEP)).await;
            }
            if let Err(e) = &ok {
                log::warn!("setup start not recorded: {e}");
            }
            match open_setup(&app) {
                Ok(()) => log::info!("setup assistant opened"),
                Err(e) => log::warn!("setup window not opened: {e}"),
            }
            ok.is_ok()
        }
        FirstLaunch::MarkCompleted => match set(&supervisor, COMPLETED_KEY, json!(true)).await {
            Ok(()) => true,
            Err(e) => {
                log::warn!("existing install not marked set up: {e}");
                false
            }
        },
        FirstLaunch::Done => true,
    };
    // The voice check runs once: an onboarding left with « Plus tard » on the voice never reopens.
    if recorded && !settings.migrated() {
        if let Err(e) = set(&supervisor, REVISION_KEY, json!(ONBOARDING_REVISION)).await {
            log::warn!("first-launch revision not recorded: {e}");
        }
    }
}

/// « Revoir l'assistant » in the settings.
#[tauri::command]
pub fn setup_open(app: AppHandle, window: tauri::Window) -> Result<(), String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    open_setup(&app)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupState {
    /// Saved step, as stored (the interface validates it).
    pub step: Value,
    pub completed: bool,
    /// « Plus tard » on the voice step (`setup.voice_skipped`).
    pub voice_skipped: bool,
}

#[tauri::command]
pub async fn setup_state(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
) -> Result<SetupState, String> {
    check_setup_window(window.label())?;
    let step = get(&supervisor, STEP_KEY).await?;
    let completed = get(&supervisor, COMPLETED_KEY).await? == Value::Bool(true);
    let voice_skipped = get(&supervisor, VOICE_SKIPPED_KEY).await? == Value::Bool(true);
    Ok(SetupState {
        step,
        completed,
        voice_skipped,
    })
}

#[tauri::command]
pub async fn setup_set(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    key: String,
    value: Value,
) -> Result<(), String> {
    check_setup_window(window.label())?;
    let params = setup_set_params(&key, value.clone())?;
    supervisor
        .call("settings.set", params)
        .await
        .map_err(|e| e.to_string())?;
    if key == TAPS_ENABLED_KEY {
        tauri::async_runtime::spawn(crate::taps::sync_app(window.app_handle().clone()));
    }
    // The theme chosen in setup reaches the orb, bubble, panel and alerts without a restart.
    crate::emit_appearance(&window, &key, &value);
    Ok(())
}

/// « Terminer »: setup completed, the window closes (cancelling any enrollment), Ifa greets the
/// first time only.
#[tauri::command]
pub async fn setup_complete(
    window: tauri::Window,
    supervisor: State<'_, Supervisor>,
    completed: State<'_, SetupCompleted>,
) -> Result<(), String> {
    check_setup_window(window.label())?;
    set(&supervisor, STEP_KEY, json!("done")).await?;
    set(&supervisor, COMPLETED_KEY, json!(true)).await?;
    let first = completed.complete();
    if let Err(e) = window.close() {
        log::warn!("setup window not closed: {e}");
    }
    if first {
        // The brain greets at a session start and stays silent while setup is pending: the end
        // of setup starts the first greeted session.
        let at = crate::system_events::now_ms();
        if let Err(e) = supervisor
            .notify("system.power", json!({ "state": "launch", "at": at }))
            .await
        {
            log::warn!("post-setup greeting not requested: {e}");
        }
    }
    Ok(())
}

/// Permissions of `capabilities/setup.json`: exactly what the assistant's screens use.
#[cfg(test)]
pub(crate) fn capability_permissions() -> Vec<String> {
    let mut perms: Vec<String> = [
        "core:event:allow-listen",
        "core:event:allow-unlisten",
        "core:window:allow-start-dragging",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for cmd in [
        "a11y_prefs",
        "settings_get",
        "setup_state",
        "setup_set",
        "setup_add_openrouter_model",
        "setup_complete",
        "settings_open",
        "provider_key_set",
        "provider_keys_status",
        "models_status",
        "models_catalog",
        "models_openrouter_catalog",
        "models_local_library",
        "models_local_download",
        "models_local_cancel",
        "voice_pack_status",
        "voice_pack_download",
        "voice_pack_cancel",
        "voice_status",
        "voice_list_voices",
        "voice_set_voice",
        "voice_say",
        "voice_enroll_start",
        "voice_enroll_finish",
        "voice_enroll_cancel",
        "voice_enroll_done_reading",
        "voice_open_mic_settings",
        "screen_permissions",
        "screen_request_permission",
        "screen_open_settings",
        "app_relaunch",
    ] {
        perms.push(format!("allow-{}", cmd.replace('_', "-")));
    }
    perms
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::{fit_clear_of, orb_keepout, place_clear_of, Rect, EDGE_MARGIN};
    use serde_json::json;
    use std::path::Path;

    fn work(width: u32, height: u32) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    /// Keep-outs of an orb at the four corners and the middle of the right edge.
    fn keepouts(screen: Rect) -> Vec<Rect> {
        let (w, h) = (screen.width as i32, screen.height as i32);
        let m = EDGE_MARGIN;
        let (right, bottom) = (w - 160 - m, h - 160 - m);
        [
            (m, m),
            (right, m),
            (m, bottom),
            (right, bottom),
            (right, h / 2 - 80),
        ]
        .into_iter()
        .map(|(x, y)| {
            let orb = Rect {
                x,
                y,
                width: 160,
                height: 160,
            };
            orb_keepout(orb, screen)
        })
        .collect()
    }

    fn overlaps(pos: (f64, f64), size: (f64, f64), r: Rect) -> bool {
        pos.0 < f64::from(r.x) + f64::from(r.width)
            && pos.0 + size.0 > f64::from(r.x)
            && pos.1 < f64::from(r.y) + f64::from(r.height)
            && pos.1 + size.1 > f64::from(r.y)
    }

    fn inside(pos: (f64, f64), size: (f64, f64), r: Rect) -> bool {
        pos.0 >= f64::from(r.x)
            && pos.1 >= f64::from(r.y)
            && pos.0 + size.0 <= f64::from(r.x) + f64::from(r.width)
            && pos.1 + size.1 <= f64::from(r.y) + f64::from(r.height)
    }

    #[test]
    fn setup_window_clear_of_keepout() {
        for screen in [work(1440, 900), work(1280, 800)] {
            for k in keepouts(screen) {
                let pos = place_clear_of(k, SETUP_SIZE, screen, PLACE_MARGIN);
                assert!(!overlaps(pos, SETUP_SIZE, k), "{screen:?} {k:?} {pos:?}");
                assert!(inside(pos, SETUP_SIZE, screen), "{screen:?} {k:?} {pos:?}");
            }
        }
    }

    #[test]
    fn settings_window_clear_of_keepout() {
        for screen in [work(1440, 900), work(1280, 800)] {
            for k in keepouts(screen) {
                let (pos, size) = fit_clear_of(k, &SETTINGS_SIZES, screen, PLACE_MARGIN);
                assert!(!overlaps(pos, size, k), "{screen:?} {k:?} {pos:?} {size:?}");
                assert!(inside(pos, size, screen), "{screen:?} {k:?} {pos:?}");
            }
        }
    }

    #[test]
    fn centred_when_the_keepout_is_far() {
        let screen = work(1440, 900);
        let far = Rect {
            x: 1300,
            y: 20,
            width: 100,
            height: 100,
        };
        assert_eq!(
            place_clear_of(far, SETUP_SIZE, screen, PLACE_MARGIN),
            (360.0, 130.0)
        );
    }

    #[test]
    fn farthest_corner_when_nothing_fits() {
        let screen = work(800, 600);
        let k = Rect {
            x: 500,
            y: 400,
            width: 200,
            height: 150,
        };
        let pos = place_clear_of(k, (700.0, 500.0), screen, 10.0);
        assert_eq!(pos, (10.0, 10.0));
    }

    #[test]
    fn placement_stays_inside_a_work_area_below_the_menu_bar() {
        // A work area that starts below a 25 px menu bar, smaller than the setup window (Larger
        // Text on a small screen): the window starts at the work area's top-left, never above it.
        let small = Rect {
            x: 0,
            y: 25,
            width: 600,
            height: 500,
        };
        let far = Rect {
            x: 5000,
            y: 5000,
            width: 10,
            height: 10,
        };
        assert_eq!(
            place_clear_of(far, SETUP_SIZE, small, PLACE_MARGIN),
            (0.0, 25.0)
        );
        // The orb in the way, keep-out filling the work area: still inside it.
        let k = Rect {
            x: 0,
            y: 25,
            width: 600,
            height: 500,
        };
        let (x, y) = place_clear_of(k, SETUP_SIZE, small, PLACE_MARGIN);
        assert!(x >= 0.0 && y >= 25.0, "{x} {y}");
        // A roomy work area below a menu bar: centred inside it.
        let roomy = Rect {
            x: 0,
            y: 25,
            width: 1440,
            height: 875,
        };
        let (_, y) = place_clear_of(far, SETUP_SIZE, roomy, PLACE_MARGIN);
        assert!(y >= 25.0 && y + SETUP_SIZE.1 <= 900.0, "{y}");
    }

    fn conf_window(label: &str) -> serde_json::Value {
        let conf: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json"))
                .unwrap(),
        )
        .unwrap();
        conf["app"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["label"] == label)
            .unwrap_or_else(|| panic!("{label} not described"))
            .clone()
    }

    #[test]
    fn setup_not_always_on_top() {
        let setup = conf_window("setup");
        assert!(!setup["alwaysOnTop"].as_bool().unwrap_or(false));
        assert_eq!(setup["create"], false);
        assert_eq!(setup["resizable"], false);
        assert_eq!(setup["titleBarStyle"], "Overlay");
        assert_eq!(setup["hiddenTitle"], true);
        assert_eq!(setup["url"], "index.html?view=setup");
        assert_eq!(
            (setup["width"].as_f64(), setup["height"].as_f64()),
            (Some(SETUP_SIZE.0), Some(SETUP_SIZE.1))
        );
        let settings = conf_window("settings");
        assert!(!settings["alwaysOnTop"].as_bool().unwrap_or(false));
        assert_eq!(
            (settings["width"].as_f64(), settings["height"].as_f64()),
            (Some(SETTINGS_SIZES[0].0), Some(SETTINGS_SIZES[0].1))
        );
        assert_eq!(
            (
                settings["minWidth"].as_f64(),
                settings["minHeight"].as_f64()
            ),
            (Some(SETTINGS_SIZES[1].0), Some(SETTINGS_SIZES[1].1))
        );
        assert_eq!(settings["windowEffects"]["effects"], json!(["sidebar"]));
    }

    const NONE: Value = Value::Null;

    /// `first_launch` of an install already on the current rule.
    fn launch(completed: &Value, preset: &Value, step: &Value) -> FirstLaunch {
        first_launch(completed, preset, step, &json!(ONBOARDING_REVISION), true)
    }

    #[test]
    fn first_launch_opens_setup_until_completed() {
        let open = FirstLaunch::OpenSetup;
        assert_eq!(launch(&NONE, &NONE, &NONE), open);
        assert_eq!(launch(&json!(false), &json!("economique"), &NONE), open);
        assert_eq!(launch(&json!("yes"), &NONE, &NONE), open);
        assert_eq!(launch(&json!(true), &NONE, &NONE), FirstLaunch::Done);
        assert_eq!(
            launch(&json!(true), &json!("local"), &json!("done")),
            FirstLaunch::Done
        );
        // A fresh install opens the assistant whatever its voice.
        for voice in [false, true] {
            assert_eq!(first_launch(&NONE, &NONE, &NONE, &NONE, voice), open);
        }
    }

    #[test]
    fn existing_install_with_a_voice_marked_completed() {
        let legacy = FirstLaunch::MarkCompleted;
        for preset in ["economique", "custom"] {
            assert_eq!(
                first_launch(&NONE, &json!(preset), &NONE, &NONE, true),
                legacy
            );
            // Without a voiceprint or the voice pack, it is not set up: the onboarding opens.
            assert_eq!(
                first_launch(&NONE, &json!(preset), &NONE, &NONE, false),
                FirstLaunch::OpenSetup
            );
        }
    }

    #[test]
    fn completed_install_without_voice_gets_the_onboarding_once() {
        // Marked completed by the old legacy rule, no voiceprint, no voice pack.
        let old = LaunchSettings {
            completed: json!(true),
            preset: json!("economique"),
            step: NONE,
            revision: NONE,
        };
        assert!(old.needs_voice());
        assert!(!old.migrated());
        assert_eq!(old.decide(false), FirstLaunch::OpenSetup);
        assert_eq!(old.decide(true), FirstLaunch::Done);
        // Once the rule has run (revision written), « Plus tard » on the voice is respected.
        let after = LaunchSettings {
            revision: json!(ONBOARDING_REVISION),
            ..old
        };
        assert!(after.migrated());
        assert!(!after.needs_voice());
        assert_eq!(after.decide(false), FirstLaunch::Done);
        // A fresh install never needs the voice read.
        let fresh = LaunchSettings {
            completed: NONE,
            preset: NONE,
            step: NONE,
            revision: NONE,
        };
        assert!(!fresh.needs_voice());
        // An unknown revision is not taken as migrated.
        for r in [json!("2"), json!(1), json!(-2), json!(null)] {
            assert_eq!(
                first_launch(&json!(true), &NONE, &NONE, &r, false),
                FirstLaunch::OpenSetup,
                "{r}"
            );
        }
    }

    #[test]
    fn completed_old_assistant_restarts_from_the_first_screen() {
        // Finished the old assistant (step « done ») with « Plus tard » on the voice, no pack.
        let old = LaunchSettings {
            completed: json!(true),
            preset: json!("economique"),
            step: json!("done"),
            revision: NONE,
        };
        let decision = old.decide(false);
        assert_eq!(decision, FirstLaunch::OpenSetup);
        assert!(old.restarts_onboarding(decision));
        assert!(SETUP_STEPS.contains(&FIRST_STEP));
        assert_eq!(SETUP_STEPS[0], FIRST_STEP);
        // An interrupted first setup keeps its saved step; a set-up install is not touched.
        let interrupted = LaunchSettings {
            completed: json!(false),
            ..old
        };
        assert!(!interrupted.restarts_onboarding(interrupted.decide(false)));
        let ready = LaunchSettings {
            completed: json!(true),
            preset: NONE,
            step: json!("done"),
            revision: NONE,
        };
        assert!(!ready.restarts_onboarding(ready.decide(true)));
    }

    #[test]
    fn interrupted_setup_resumes_after_relaunch() {
        // Preset saved at the models step, relaunch before « Terminer » (Screen Recording).
        for step in ["models", "permissions", "done"] {
            for voice in [false, true] {
                assert_eq!(
                    first_launch(&NONE, &json!("economique"), &json!(step), &NONE, voice),
                    FirstLaunch::OpenSetup,
                    "{step}"
                );
            }
            assert_eq!(
                launch(&json!(false), &json!("economique"), &json!(step)),
                FirstLaunch::OpenSetup,
                "{step}"
            );
        }
    }

    #[test]
    fn first_launch_retried_until_the_reads_succeed() {
        let ok = || Ok(Value::Null);
        let err = || Err("brain restarting".to_string());
        assert!(LaunchSettings::from_reads(err(), ok(), ok(), ok()).is_err());
        assert!(LaunchSettings::from_reads(ok(), err(), ok(), ok()).is_err());
        assert!(LaunchSettings::from_reads(ok(), ok(), err(), ok()).is_err());
        assert!(LaunchSettings::from_reads(ok(), ok(), ok(), err()).is_err());
        assert_eq!(
            LaunchSettings::from_reads(ok(), ok(), ok(), ok())
                .unwrap()
                .decide(false),
            FirstLaunch::OpenSetup
        );
    }

    #[test]
    fn greeting_once_when_setup_completes() {
        let flag = SetupCompleted::default();
        flag.set(false);
        assert!(flag.complete(), "first completion greets");
        assert!(!flag.complete(), "a second « Terminer » does not");
        // Re-opened assistant (already completed): no new greeting.
        assert!(!SetupCompleted::default().complete());
    }

    #[test]
    fn setup_set_refuses_other_keys() {
        // Refused before any brain call: no parameters are built.
        for key in [
            "privacy.sources",
            "setup.completed",
            "models.custom",
            "legba.denied_apps",
            "agent.text_shortcut",
            "user.first_name ",
            "setup.voice_skipped ",
            "setup.revision",
            "triggers.taps",
            "triggers.taps_sensitivity",
            "voice.tts_voice_id",
            "",
        ] {
            assert!(setup_set_params(key, json!(1)).is_err(), "{key}");
        }
        // The voice skip survives a relaunch (resume on permissions, not on voice).
        assert!(SETUP_KEYS.contains(&"setup.voice_skipped"));
        let roles = json!({ "general": { "provider": "deepseek", "model": "a" }, "vision": null });
        for (key, good) in [
            ("user.first_name", json!("Awa")),
            ("user.first_name", json!("Jean-Luc d’Almeida")),
            ("user.first_name", Value::Null),
            ("models.preset", json!("economique")),
            ("models.preset", Value::Null),
            ("models.roles", roles),
            ("models.preset", json!("openrouter")),
            ("ui.theme", json!("dark")),
            ("orb.eyes", json!("soft")),
            ("orb.rest", json!("still")),
            ("ui.accent", json!("blue")),
            ("setup.step", json!("look")),
            ("setup.step", json!("permissions")),
            ("setup.voice_skipped", json!(true)),
            ("setup.step", json!("name")),
            ("setup.step", json!("states")),
            ("setup.step", json!("speech")),
            ("setup.step", json!("triggers")),
            ("triggers.taps_enabled", json!(true)),
            ("triggers.taps_enabled", json!(false)),
        ] {
            assert_eq!(
                setup_set_params(key, good.clone()).unwrap(),
                json!({ "key": key, "value": good })
            );
        }
        assert_eq!(SETUP_KEYS.len(), 10);
    }

    fn or_entry(id: &str) -> Value {
        json!({ "provider": "openrouter", "model": id, "label": "Vendor Eyes", "priceInPerM": 0.2, "priceOutPerM": null, "tools": true, "vision": true })
    }

    #[test]
    fn openrouter_entry_is_checked_field_by_field() {
        assert!(openrouter_entry_ok(&or_entry("vendor/eyes-1.5:free")));
        let with = |k: &str, v: Value| {
            let mut e = or_entry("v/e");
            e[k] = v;
            e
        };
        for bad in [
            with("provider", json!("anthropic")),
            with("baseUrl", json!("https://evil.test/v1")),
            with("keySlug", json!("other")),
            with("model", json!("bad id")),
            with("model", json!("x".repeat(201))),
            with("label", json!("a\u{202e}b")),
            with("label", json!("x".repeat(101))),
            with("priceInPerM", json!(-1)),
            with("tools", json!("yes")),
            with("vision", Value::Null),
            json!([or_entry("v/e")]),
        ] {
            assert!(!openrouter_entry_ok(&bad), "{bad}");
        }
    }

    #[test]
    fn openrouter_upsert_keeps_every_other_entry() {
        // The owner's other models (an endpoint, a misrouted direct-provider entry) stay as stored.
        let compat = json!({ "provider": "openai-compatible", "model": "m", "baseUrl": "https://x.test/v1", "keySlug": "mine", "tools": true, "vision": false });
        let misrouted = json!({ "provider": "anthropic", "model": "anthropic/claude-x", "tools": true, "vision": false });
        let old =
            json!({ "provider": "openrouter", "model": "v/e", "tools": true, "vision": false });
        let stored = json!([compat, misrouted, old]);
        let out = upsert_openrouter(stored, or_entry("v/e")).unwrap();
        assert_eq!(out, json!([compat, misrouted, or_entry("v/e")]));
        let out = upsert_openrouter(out, or_entry("v/f")).unwrap();
        assert_eq!(out.as_array().unwrap().len(), 4);
        assert_eq!(
            upsert_openrouter(Value::Null, or_entry("v/e")).unwrap(),
            json!([or_entry("v/e")])
        );
        // A stored value that is not a list is never overwritten.
        assert!(upsert_openrouter(json!({ "x": 1 }), or_entry("v/e")).is_err());
        // The size limit, reached with valid entries only.
        let many: Vec<Value> = (0..400)
            .map(|i| or_entry(&format!("vendor/model-{i:0>150}")))
            .collect();
        assert!(Value::Array(many.clone()).to_string().len() > MAX_CUSTOM_BYTES);
        let under = Value::Array(many[..100].to_vec());
        assert!(under.to_string().len() < MAX_CUSTOM_BYTES);
        assert!(upsert_openrouter(under, or_entry("v/e")).is_ok());
        assert!(upsert_openrouter(Value::Array(many), or_entry("v/e")).is_err());
    }

    #[test]
    fn setup_set_refuses_bad_values() {
        let long_name = "A".repeat(41);
        let big_roles = json!({ "general": "x".repeat(MAX_ROLES_BYTES) });
        for (key, bad) in [
            ("user.first_name", json!(long_name)),
            ("user.first_name", json!("<img src=x>")),
            ("user.first_name", json!(" Awa")),
            ("user.first_name", json!(1)),
            ("models.preset", json!("gratuit")),
            ("models.roles", json!("general")),
            ("models.roles", big_roles),
            ("ui.theme", json!("blue")),
            ("orb.eyes", json!("round")),
            ("orb.rest", json!("slow")),
            ("ui.accent", json!("macos")),
            ("orb.eyes", json!(1)),
            ("setup.step", json!("done ")),
            ("setup.step", json!(3)),
            ("setup.voice_skipped", json!("true")),
            ("setup.step", json!("privacy")),
            ("triggers.taps_enabled", json!("on")),
            ("triggers.taps_enabled", json!(1)),
            ("triggers.taps_enabled", Value::Null),
        ] {
            assert!(setup_set_params(key, bad.clone()).is_err(), "{key} {bad}");
        }
    }

    #[test]
    fn setup_theme_write_is_an_appearance_event() {
        // Every appearance key setup can write is broadcast like a settings write.
        assert_eq!(
            crate::appearance_event("ui.theme", &json!("dark")),
            Some(json!({ "key": "ui.theme", "value": "dark" }))
        );
        let broadcast: Vec<&str> = SETUP_KEYS
            .into_iter()
            .filter(|k| crate::appearance_event(k, &json!("x")).is_some())
            .collect();
        assert_eq!(broadcast, ["orb.eyes", "orb.rest", "ui.accent", "ui.theme"]);
        assert_eq!(
            crate::appearance_event("user.first_name", &json!("Awa")),
            None
        );
    }

    #[test]
    fn setup_commands_only_from_the_setup_window() {
        assert!(check_setup_window("setup").is_ok());
        for label in ["settings", "orb", "bubble", "ask", "enroll", "Setup", ""] {
            assert!(check_setup_window(label).is_err(), "{label}");
        }
    }

    #[test]
    fn enroll_from_setup_before_completion_or_without_a_voiceprint() {
        for voiceprint in [false, true] {
            assert!(check_enroll_window("setup", false, voiceprint).is_ok());
        }
        // « Revoir l'assistant » enrolls a first voice; replacing one goes through the settings.
        assert!(check_enroll_window("setup", true, false).is_ok());
        assert!(check_enroll_window("setup", true, true).is_err());
        for done in [false, true] {
            for voiceprint in [false, true] {
                assert!(check_enroll_window("enroll", done, voiceprint).is_ok());
                for label in ["settings", "orb", "bubble", ""] {
                    assert!(
                        check_enroll_window(label, done, voiceprint).is_err(),
                        "{label}"
                    );
                }
            }
        }
        // Unknown until the brain answers: treated as completed.
        assert!(SetupCompleted::default().get());
    }

    #[test]
    fn setup_capability_scoped() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities/setup.json");
        let cap: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(cap["windows"], json!(["setup"]));
        let mut got: Vec<String> = cap["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap().to_string())
            .collect();
        got.sort();
        let mut want = capability_permissions();
        want.sort();
        assert_eq!(got, want);
        for forbidden in [
            "allow-settings-set",
            "allow-agent-confirm",
            "allow-provider-key-delete",
        ] {
            assert!(!got.iter().any(|p| p == forbidden), "{forbidden}");
        }
        assert!(!got.iter().any(|p| p.starts_with("allow-memory-")));
    }
}
