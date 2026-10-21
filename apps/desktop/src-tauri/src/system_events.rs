//! OS signals for the brain and the core's policy for listening after a spoken reply.
//!
//! - [`PowerRelay`]: `system.power {state:'launch'}` once per app process, then every sleep,
//!   wake, lock and unlock, and `system.timezone` when the system time zone changes. Events
//!   arriving while the brain is not ready are kept (the last [`KEPT_EVENTS`]) and sent once it
//!   is.
//! - [`ActivityTracker`]: foreground-app spans for screen time, sent as `activity.spans`.
//! - [`ListenGate`]: whether a `voice.reply {listenAfter}` may open the microphone.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ifa_platform::{
    ActivitySource, ActivitySpan, AppActivated, PowerEvent, QuietSignals, SignalsGuard,
    SpanBuilder, SystemSignals, DEFAULT_NEVER_TRACKED,
};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::brain::Supervisor;
use crate::core_api::CoreApi;

/// Events kept while the brain is restarting.
pub const KEPT_EVENTS: usize = 8;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `/var/db/timezone/zoneinfo/Europe/Paris` → `Europe/Paris` (IANA name, checked).
pub fn zone_from_link(target: &str) -> Option<String> {
    let (_, name) = target.rsplit_once("zoneinfo/")?;
    // Same rule as the protocol: `Area/Location` segments of [A-Za-z0-9_+-].
    let valid = name.len() <= 64
        && name.split('/').all(|seg| {
            !seg.is_empty()
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_+-".contains(c))
        });
    valid.then(|| name.to_string())
}

/// Current system time zone, read from the `/etc/localtime` link (macOS and Linux).
pub fn system_zone() -> Option<String> {
    let target = std::fs::read_link("/etc/localtime").ok()?;
    zone_from_link(target.to_str()?)
}

fn power_state(event: PowerEvent) -> Option<&'static str> {
    match event {
        PowerEvent::Sleep => Some("sleep"),
        PowerEvent::Wake => Some("wake"),
        PowerEvent::Lock => Some("lock"),
        PowerEvent::Unlock => Some("unlock"),
        PowerEvent::TimeZone => None,
    }
}

#[derive(Default)]
struct Pending {
    /// `launch`, until it has reached a ready brain once.
    launch: Option<u64>,
    /// (sequence number, `system.power` params), oldest first.
    events: VecDeque<(u64, Value)>,
    next: u64,
    /// Latest `system.timezone` params, in their own slot (never evicted by the cap).
    zone: Option<Value>,
}

/// Power and session events on their way to the brain.
pub struct PowerRelay {
    pending: Mutex<Pending>,
    /// One flush at a time: events reach the brain in order.
    sending: tokio::sync::Mutex<()>,
}

impl PowerRelay {
    /// `launch_at`: start of this app process (ms since the epoch).
    pub fn new(launch_at: u64) -> Self {
        Self {
            pending: Mutex::new(Pending {
                launch: Some(launch_at),
                ..Pending::default()
            }),
            sending: tokio::sync::Mutex::new(()),
        }
    }

    pub fn push(&self, event: PowerEvent, at: u64) {
        let Some(state) = power_state(event) else {
            if let Some(tz) = system_zone() {
                self.set_zone(&tz, at);
            }
            return;
        };
        let params = json!({ "state": state, "at": at });
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if p.events.len() == KEPT_EVENTS {
            p.events.pop_front();
        }
        let seq = p.next;
        p.next += 1;
        p.events.push_back((seq, params));
    }

    /// The system time zone is now `tz` (only the latest is sent).
    pub fn set_zone(&self, tz: &str, at: u64) {
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).zone =
            Some(json!({ "tz": tz, "at": at }));
    }

    /// Sends what is pending, in order; stops at the first failure (brain not ready) and keeps
    /// the rest for the next flush.
    pub async fn flush(&self, supervisor: &Supervisor) {
        let _one = self.sending.lock().await;
        let launch = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .launch;
        if let Some(at) = launch {
            let sent = supervisor
                .notify("system.power", json!({ "state": "launch", "at": at }))
                .await;
            if sent.is_err() {
                return;
            }
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .launch = None;
        }
        loop {
            let next = self
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .events
                .front()
                .cloned();
            let Some((seq, params)) = next else {
                break;
            };
            if supervisor.notify("system.power", params).await.is_err() {
                return;
            }
            let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            // The cap may have evicted it meanwhile.
            if p.events.front().is_some_and(|f| f.0 == seq) {
                p.events.pop_front();
            }
        }
        let zone = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .zone
            .clone();
        if let Some(params) = zone {
            if supervisor
                .notify("system.timezone", params.clone())
                .await
                .is_ok()
            {
                let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                // A newer zone set meanwhile is kept for the next flush.
                if p.zone.as_ref() == Some(&params) {
                    p.zone = None;
                }
            }
        }
    }
}

/// Brain settings read by the activity tracker.
pub const ACTIVITY_ENABLED_KEY: &str = "activity.enabled";
pub const NEVER_TRACKED_KEY: &str = "activity.never_tracked";
/// Idle check period, while tracking is on.
const IDLE_CHECK: Duration = Duration::from_secs(60);
/// Closed spans are sent every this many idle checks (5 min), and on sleep and lock.
const BATCH_CHECKS: u32 = 5;
/// Spans kept while the brain is away (the protocol's batch cap); the oldest go first.
pub const PENDING_SPANS: usize = 500;

#[derive(Default)]
struct Tracking {
    builder: SpanBuilder,
    pending: VecDeque<ActivitySpan>,
    /// The user's `activity.never_tracked` (lower-case bundle ids).
    never_tracked: Vec<String>,
}

/// Screen time in the core: foreground spans built in memory and sent to the brain as
/// `activity.spans`; nothing written to disk. Off (`activity.enabled: false`): no idle check, no
/// span, pending ones dropped. Apps on the denied-apps list or never tracked make no span, and
/// none at all while the denied-apps list is not loaded.
pub struct ActivityTracker {
    state: Mutex<Tracking>,
    enabled: tokio::sync::watch::Sender<bool>,
    /// One flush at a time: spans reach the brain in order.
    sending: tokio::sync::Mutex<()>,
}

impl Default for ActivityTracker {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            enabled: tokio::sync::watch::Sender::new(true),
            sending: tokio::sync::Mutex::new(()),
        }
    }
}

/// An array of bundle ids (`^[A-Za-z0-9.-]{1,255}$`, at most 64); anything else → none.
fn bundle_list(value: &Value) -> Vec<String> {
    let ids = value.as_array().and_then(|items| {
        (items.len() <= 64).then_some(())?;
        items
            .iter()
            .map(|v| {
                v.as_str()
                    .filter(|s| {
                        (1..=255).contains(&s.len())
                            && s.chars()
                                .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))
                    })
                    .map(str::to_lowercase)
            })
            .collect::<Option<Vec<_>>>()
    });
    ids.unwrap_or_default()
}

impl ActivityTracker {
    pub fn enabled(&self) -> bool {
        *self.enabled.borrow()
    }

    /// `activity.enabled`: anything but `false` keeps tracking on (the default).
    pub fn set_enabled(&self, value: &Value) {
        let on = value != &Value::Bool(false);
        if !on {
            let mut t = self.lock();
            t.builder.reset();
            t.pending.clear();
        }
        self.enabled.send_replace(on);
    }

    pub fn set_never_tracked(&self, value: &Value) {
        self.lock().never_tracked = bundle_list(value);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Tracking> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs one builder step with the exclusions of now (`denied`: the core's denied-apps
    /// list, `None` while it is not loaded) and keeps the span it closes.
    fn step(
        &self,
        denied: Option<Vec<String>>,
        f: impl FnOnce(&mut SpanBuilder) -> Option<ActivitySpan>,
    ) {
        if !self.enabled() {
            return;
        }
        let mut t = self.lock();
        let mut excluded: Vec<String> = DEFAULT_NEVER_TRACKED
            .iter()
            .map(|s| s.to_string())
            .collect();
        excluded.extend(t.never_tracked.iter().cloned());
        excluded.extend(denied.iter().flatten().cloned());
        t.builder.set_excluded(&excluded);
        let span = f(&mut t.builder);
        // Fail closed: without the denied-apps list, no app is known to be allowed.
        if let (Some(span), Some(_)) = (span, denied) {
            if t.pending.len() == PENDING_SPANS {
                t.pending.pop_front();
            }
            t.pending.push_back(span);
        }
    }

    pub fn on_activate(&self, denied: Option<Vec<String>>, app: AppActivated, at: u64) {
        self.step(denied, |b| b.on_activate(app, at));
    }

    pub fn on_power(&self, denied: Option<Vec<String>>, event: PowerEvent, at: u64) {
        self.step(denied, |b| b.on_power(event, at));
    }

    pub fn on_idle_check(&self, denied: Option<Vec<String>>, idle_s: f64, at: u64) {
        self.step(denied, |b| b.on_idle_check(idle_s, at));
    }

    /// The open span so far joins the next batch.
    pub fn cut(&self, denied: Option<Vec<String>>, at: u64) {
        self.step(denied, |b| b.cut(at));
    }

    #[cfg(test)]
    fn pending(&self) -> Vec<ActivitySpan> {
        self.lock().pending.iter().cloned().collect()
    }

    /// Sends the closed spans; kept for the next flush if the brain is not ready.
    pub async fn flush(&self, supervisor: &Supervisor) {
        let _one = self.sending.lock().await;
        let spans: Vec<ActivitySpan> = self.lock().pending.drain(..).collect();
        if spans.is_empty() {
            return;
        }
        let params = json!({ "spans": &spans });
        if supervisor.notify("activity.spans", params).await.is_err() {
            let mut t = self.lock();
            // Older spans go back in front of any closed meanwhile, within the cap.
            for span in spans.into_iter().rev() {
                if t.pending.len() == PENDING_SPANS {
                    break;
                }
                t.pending.push_front(span);
            }
        }
    }
}

fn denied_now(app: &AppHandle) -> Option<Vec<String>> {
    app.try_state::<Arc<CoreApi>>()?.denied_apps()
}

/// Subscribes to app activations (call once, from setup on the main thread) and runs the idle
/// check every 60 s while tracking is on, with a batch to the brain every 5 min.
pub fn start_activity(
    app: &AppHandle,
    source: Arc<dyn ActivitySource>,
    tracker: Arc<ActivityTracker>,
) -> ifa_platform::Result<SignalsGuard> {
    let guard = {
        let (app, tracker) = (app.clone(), tracker.clone());
        source.subscribe(Box::new(move |a| {
            tracker.on_activate(denied_now(&app), a, now_ms())
        }))?
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut enabled = tracker.enabled.subscribe();
        let mut checks = 0u32;
        loop {
            // Off: no timer at all until it is switched on again.
            if enabled.wait_for(|on| *on).await.is_err() {
                return;
            }
            tokio::select! {
                _ = tokio::time::sleep(IDLE_CHECK) => {}
                _ = enabled.changed() => continue,
            }
            let at = now_ms();
            tracker.on_idle_check(denied_now(&app), source.idle_seconds(), at);
            checks += 1;
            if checks.is_multiple_of(BATCH_CHECKS) {
                tracker.cut(denied_now(&app), at);
                if let Some(supervisor) = app.try_state::<Supervisor>() {
                    tracker.flush(&supervisor).await;
                }
            }
        }
    });
    Ok(guard)
}

/// Reads `activity.enabled` and `activity.never_tracked` (on each ready brain).
pub async fn sync_activity_settings(app: AppHandle) {
    let supervisor = app.state::<Supervisor>();
    let tracker = app.state::<Arc<ActivityTracker>>();
    for key in [ACTIVITY_ENABLED_KEY, NEVER_TRACKED_KEY] {
        match supervisor.call("settings.get", json!({ "key": key })).await {
            Ok(r) => {
                let value = r.get("value").unwrap_or(&Value::Null);
                if key == ACTIVITY_ENABLED_KEY {
                    tracker.set_enabled(value);
                } else {
                    tracker.set_never_tracked(value);
                }
            }
            Err(e) => log::warn!("activity settings not read: {e}"),
        }
    }
    tracker.flush(&supervisor).await;
}

/// Subscribes to the OS signals (call once, from setup on the main thread: the events arrive
/// on its run loop). Each event is noted for the listen gate and the activity tracker, and
/// relayed to the brain (with the closed spans on sleep and lock).
pub fn start(
    app: &AppHandle,
    signals: Arc<dyn SystemSignals>,
    relay: Arc<PowerRelay>,
    tracker: Arc<ActivityTracker>,
) -> ifa_platform::Result<SignalsGuard> {
    let app = app.clone();
    signals.subscribe(Box::new(move |event| {
        if let Some(core) = app.try_state::<Arc<CoreApi>>() {
            core.note_power(event);
        }
        let at = now_ms();
        tracker.on_power(denied_now(&app), event, at);
        relay.push(event, at);
        let send_spans = matches!(event, PowerEvent::Sleep | PowerEvent::Lock);
        let tracker = tracker.clone();
        let (app, relay) = (app.clone(), relay.clone());
        tauri::async_runtime::spawn(async move {
            if let Some(supervisor) = app.try_state::<Supervisor>() {
                relay.flush(&supervisor).await;
                if send_spans {
                    tracker.flush(&supervisor).await;
                }
            }
        });
    }))
}

/// Brain setting with the bundle ids of the apps that make a moment quiet.
pub const QUIET_APPS_KEY: &str = "notify.quiet_apps";

/// Reads `notify.quiet_apps` into the core's cache (on each ready brain).
pub async fn sync_quiet_apps(app: AppHandle) {
    let supervisor = app.state::<Supervisor>();
    match supervisor
        .call("settings.get", json!({ "key": QUIET_APPS_KEY }))
        .await
    {
        Ok(r) => app
            .state::<Arc<CoreApi>>()
            .set_quiet_apps(r.get("value").unwrap_or(&Value::Null)),
        Err(e) => log::warn!("quiet apps not read: {e}"),
    }
}

/// A quiet moment keeps the microphone closed after a reply (the reply is still spoken).
pub fn quiet_blocks_listening(q: &QuietSignals) -> bool {
    q.camera_in_use || q.recording_app.is_some() || q.mic_in_use_by_other == Some(true)
}

/// The owner's turn may listen after its replies until this long after it ends.
const OWNER_TURN_AFTER_END: Duration = Duration::from_secs(30);
/// A voice or typed request starts a turn within this long, or it is not bound to one.
const OWNER_INPUT_BINDS: Duration = Duration::from_secs(30);
/// Windows one owner request may open.
const OWNER_WINDOWS: u8 = 2;
/// Hard limit after the turn starts, even if its end is never seen.
const OWNER_TURN_MAX: Duration = Duration::from_secs(300);
/// A reply this soon after a reminder alert is that reminder's question.
const ALERT_RECENT: Duration = Duration::from_secs(60);
/// A reply this soon after launch, wake or unlock is the greeting.
const SESSION_RECENT: Duration = Duration::from_secs(180);
/// Windows the owner did not start (reminder, greeting): at most this many per [`CAP_PERIOD`].
pub const UNPROMPTED_CAP: usize = 3;
const CAP_PERIOD: Duration = Duration::from_secs(600);

/// The turn started by the owner's last request (seen by the core: a verified voice command,
/// push-to-talk or a typed request it forwarded).
struct OwnerTurn {
    /// `None` until the turn the request starts is seen.
    id: Option<String>,
    input_at: Instant,
    bound_at: Option<Instant>,
    done_at: Option<Instant>,
    windows_left: u8,
}

/// Decides whether a `listenAfter` reply may open the microphone, from what the core itself
/// saw: the turn of an owner request (two windows, until 30 s after it ends), or a reminder
/// alert or session start (one window each, capped, never while locked or asleep, and only
/// once the brain has told its do-not-disturb state). Never under do-not-disturb.
#[derive(Default)]
pub struct ListenGate {
    owner: Option<OwnerTurn>,
    alert: Option<Instant>,
    session: Option<Instant>,
    unprompted: VecDeque<Instant>,
    locked: bool,
    asleep: bool,
    /// The brain's last `dnd` state: `None` until one arrives.
    dnd: Option<(Option<u64>, bool)>,
    /// "DND state unknown" has been logged.
    dnd_unknown_logged: bool,
}

fn within(at: Option<Instant>, now: Instant, recent: Duration) -> bool {
    at.is_some_and(|t| now.saturating_duration_since(t) <= recent)
}

impl ListenGate {
    /// The owner asked something (the turn it starts is bound when seen).
    pub fn owner_input(&mut self, at: Instant) {
        self.owner = Some(OwnerTurn {
            id: None,
            input_at: at,
            bound_at: None,
            done_at: None,
            windows_left: OWNER_WINDOWS,
        });
    }

    /// The brain answered a typed request with its turn id.
    pub fn bind_owner_turn(&mut self, id: &str) {
        if let Some(owner) = &mut self.owner {
            owner.id = Some(id.to_string());
            owner.bound_at.get_or_insert_with(Instant::now);
        }
    }

    /// The typed request failed: its windows go to no other turn.
    pub fn drop_unbound_owner_input(&mut self) {
        if self.owner.as_ref().is_some_and(|o| o.id.is_none()) {
            self.owner = None;
        }
    }

    /// An agent event of turn `id` (`new`: first event of a turn not seen before).
    pub fn turn_event(&mut self, id: &str, new: bool, ends: bool, at: Instant) {
        let Some(owner) = &mut self.owner else {
            return;
        };
        match &owner.id {
            None if new && at.saturating_duration_since(owner.input_at) <= OWNER_INPUT_BINDS => {
                owner.id = Some(id.to_string());
                owner.bound_at = Some(at);
            }
            Some(own) if own == id => {}
            _ => return,
        }
        if ends && owner.done_at.is_none() {
            owner.done_at = Some(at);
        }
    }

    pub fn alert(&mut self, at: Instant) {
        self.alert = Some(at);
    }

    pub fn session(&mut self, at: Instant) {
        self.session = Some(at);
    }

    /// Lock and sleep end the session; unlock (and wake, unless locked) start one.
    pub fn power(&mut self, event: PowerEvent, at: Instant) {
        match event {
            PowerEvent::Lock => {
                self.locked = true;
                self.session = None;
            }
            PowerEvent::Sleep => {
                self.asleep = true;
                self.session = None;
            }
            PowerEvent::Unlock => {
                self.locked = false;
                self.session = Some(at);
            }
            PowerEvent::Wake => {
                self.asleep = false;
                if !self.locked {
                    self.session = Some(at);
                }
            }
            PowerEvent::TimeZone => {}
        }
    }

    /// From `daily.event {kind:'dnd', dnd}`; anything malformed counts as do-not-disturb on.
    pub fn dnd(&mut self, dnd: &Value) {
        let until = match dnd.get("until") {
            Some(Value::Null) => None,
            Some(v) => Some(v.as_u64().unwrap_or(u64::MAX)),
            None => Some(u64::MAX),
        };
        let auto = dnd.get("auto").is_none_or(|a| !a.is_null());
        self.dnd = Some((until, auto));
    }

    /// Do-not-disturb is on (checked again when the window would open).
    pub fn dnd_on(&self, now_ms: u64) -> bool {
        self.dnd
            .is_some_and(|(until, auto)| auto || until.is_some_and(|u| u > now_ms))
    }

    pub fn allow(&mut self, now: Instant, now_ms: u64) -> bool {
        if self.dnd_on(now_ms) {
            return false;
        }
        if let Some(owner) = &mut self.owner {
            let current = owner.id.is_some()
                && owner.windows_left > 0
                && owner
                    .bound_at
                    .is_some_and(|b| now.saturating_duration_since(b) <= OWNER_TURN_MAX)
                && owner
                    .done_at
                    .is_none_or(|d| now.saturating_duration_since(d) <= OWNER_TURN_AFTER_END);
            if current {
                owner.windows_left -= 1;
                return true;
            }
        }
        if self.dnd.is_none() {
            if !self.dnd_unknown_logged {
                log::info!("listen-after refused: do-not-disturb state not received yet");
                self.dnd_unknown_logged = true;
            }
            return false;
        }
        if self.locked || self.asleep {
            return false;
        }
        let by_alert = within(self.alert, now, ALERT_RECENT);
        if !by_alert && !within(self.session, now, SESSION_RECENT) {
            return false;
        }
        while self
            .unprompted
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > CAP_PERIOD)
        {
            self.unprompted.pop_front();
        }
        if self.unprompted.len() >= UNPROMPTED_CAP {
            return false;
        }
        self.unprompted.push_back(now);
        // Each alert or session start grants one window.
        if by_alert {
            self.alert = None;
        } else {
            self.session = None;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zone_is_read_from_the_localtime_link() {
        assert_eq!(
            zone_from_link("/var/db/timezone/zoneinfo/Europe/Paris").as_deref(),
            Some("Europe/Paris")
        );
        assert_eq!(
            zone_from_link("/usr/share/zoneinfo/America/Argentina/Buenos_Aires").as_deref(),
            Some("America/Argentina/Buenos_Aires")
        );
        assert_eq!(
            zone_from_link("/usr/share/zoneinfo/Etc/GMT+1").as_deref(),
            Some("Etc/GMT+1")
        );
        for bad in [
            "/etc/localtime",
            "/x/zoneinfo/",
            "/x/zoneinfo/../etc",
            "/x/zoneinfo/a b",
        ] {
            assert_eq!(zone_from_link(bad), None, "{bad}");
        }
    }

    #[test]
    fn relay_keeps_the_last_events_after_launch() {
        let relay = PowerRelay::new(1);
        for i in 0..10 {
            relay.push(PowerEvent::Lock, i);
        }
        let p = relay.pending.lock().unwrap();
        assert_eq!(p.launch, Some(1));
        assert_eq!(p.events.len(), KEPT_EVENTS);
        assert_eq!(p.events.front().unwrap().1["at"], json!(2));
        assert_eq!(
            p.events.back().unwrap().1,
            json!({ "state": "lock", "at": 9 })
        );
        drop(p);
        relay.set_zone("Europe/Paris", 3);
        relay.set_zone("Africa/Porto-Novo", 4);
        for i in 0..10 {
            relay.push(PowerEvent::Unlock, 10 + i);
        }
        let p = relay.pending.lock().unwrap();
        assert_eq!(
            p.zone,
            Some(json!({ "tz": "Africa/Porto-Novo", "at": 4 })),
            "latest zone, never evicted"
        );
    }

    #[test]
    fn quiet_moments_block_listening() {
        let calm = QuietSignals::default();
        assert!(!quiet_blocks_listening(&calm));
        // Full screen alone keeps listening (the owner may be watching a video, not talking).
        let fullscreen = QuietSignals {
            fullscreen: true,
            ..calm.clone()
        };
        assert!(!quiet_blocks_listening(&fullscreen));
        for q in [
            QuietSignals {
                camera_in_use: true,
                ..calm.clone()
            },
            QuietSignals {
                recording_app: Some("com.obsproject.obs-studio".into()),
                ..calm.clone()
            },
            QuietSignals {
                mic_in_use_by_other: Some(true),
                ..calm.clone()
            },
        ] {
            assert!(quiet_blocks_listening(&q), "{q:?}");
        }
    }

    fn app(id: &str) -> AppActivated {
        AppActivated {
            bundle_id: id.into(),
            name: id.into(),
        }
    }

    #[test]
    fn activity_tracker_fails_closed_and_follows_settings() {
        let t = ActivityTracker::default();
        let allowed = || Some(vec!["com.example.denied".to_string()]);
        let min = 60_000;
        t.on_activate(allowed(), app("com.apple.Safari"), 0);
        t.on_activate(allowed(), app("com.example.denied"), min);
        t.on_activate(allowed(), app("com.apple.keychainaccess"), 2 * min);
        t.on_activate(allowed(), app("com.apple.Notes"), 3 * min);
        // The denied-apps list is not loaded: nothing comes out.
        t.on_activate(None, app("com.apple.Safari"), 4 * min);
        t.set_never_tracked(&json!(["COM.apple.safari"]));
        t.on_activate(allowed(), app("com.apple.Notes"), 5 * min);
        let ids: Vec<String> = t.pending().into_iter().map(|s| s.bundle_id).collect();
        assert_eq!(
            ids,
            ["com.apple.Safari"],
            "denied, never-tracked and unknown-list spans dropped"
        );

        // Off: pending spans dropped, events ignored; back on with the next activation.
        t.set_enabled(&json!(false));
        assert!(!t.enabled());
        assert!(t.pending().is_empty());
        t.on_activate(allowed(), app("com.apple.Mail"), 6 * min);
        t.on_power(allowed(), PowerEvent::Lock, 7 * min);
        assert!(t.pending().is_empty());
        t.set_enabled(&Value::Null);
        assert!(t.enabled(), "absent setting: on");
        t.on_activate(allowed(), app("com.apple.Mail"), 8 * min);
        t.on_power(allowed(), PowerEvent::Lock, 9 * min);
        assert_eq!(t.pending().len(), 1);

        // Invalid user list: no user additions (defaults still apply).
        t.set_never_tracked(&json!(["bad id"]));
        assert!(t.lock().never_tracked.is_empty());
    }

    #[test]
    fn activity_pending_is_capped() {
        let t = ActivityTracker::default();
        let denied = || Some(Vec::new());
        for i in 0..(PENDING_SPANS as u64 + 10) {
            t.on_activate(denied(), app("com.apple.Safari"), i * 20_000);
            t.on_activate(denied(), app("com.apple.Notes"), i * 20_000 + 10_000);
        }
        let pending = t.pending();
        assert_eq!(pending.len(), PENDING_SPANS);
        assert_eq!(
            pending.last().unwrap().start,
            (PENDING_SPANS as u64 + 9) * 20_000
        );
    }

    fn open_dnd() -> Value {
        json!({ "until": null, "auto": null })
    }

    #[test]
    fn owner_window_only_for_the_turn_the_owner_started() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut gate = ListenGate::default();
        // A turn the brain started on its own never grants a window.
        gate.turn_event("brain", true, false, at(0));
        assert!(!gate.allow(at(1), 0));
        // The owner speaks: the next turn to start is theirs; two windows at most.
        gate.owner_input(at(2));
        gate.turn_event("brain", false, false, at(3));
        gate.turn_event("t1", true, false, at(3));
        assert!(gate.allow(at(4), 0));
        assert!(gate.allow(at(5), 0));
        assert!(!gate.allow(at(6), 0), "two windows per owner input");

        // Until 30 s after the turn's end.
        gate.owner_input(at(10));
        gate.turn_event("t2", true, false, at(11));
        gate.turn_event("t2", false, true, at(12));
        assert!(gate.allow(at(42), 0));
        gate.owner_input(at(50));
        gate.turn_event("t3", true, false, at(51));
        gate.turn_event("t3", false, true, at(52));
        assert!(!gate.allow(at(83), 0), "turn ended more than 30 s ago");

        // A typed request binds its turn by id.
        gate.owner_input(at(100));
        gate.bind_owner_turn("t4");
        gate.turn_event("other", true, false, at(101));
        assert!(gate.allow(at(102), 0));
        gate.turn_event("other", false, true, at(103));
        gate.turn_event("t4", false, true, at(104));
        assert!(gate.allow(at(130), 0));
        assert!(!gate.allow(at(131), 0));
    }

    #[test]
    fn owner_windows_end_five_minutes_after_the_turn_starts() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut gate = ListenGate::default();
        gate.owner_input(at(0));
        gate.turn_event("t1", true, false, at(1));
        // No done/error ever arrives.
        assert!(!gate.allow(at(302), 0), "past turn start + 5 min");
    }

    #[test]
    fn a_failed_typed_request_grants_nothing() {
        let t0 = Instant::now();
        let mut gate = ListenGate::default();
        gate.owner_input(t0);
        gate.drop_unbound_owner_input();
        gate.turn_event("brain", true, false, t0);
        assert!(!gate.allow(t0, 0));
        // A bound turn is not dropped.
        gate.owner_input(t0);
        gate.bind_owner_turn("t1");
        gate.drop_unbound_owner_input();
        assert!(gate.allow(t0, 0));
    }

    #[test]
    fn dnd_is_checked_again_when_the_window_opens() {
        let mut gate = ListenGate::default();
        assert!(
            !gate.dnd_on(0),
            "unknown: not on (unprompted windows are refused earlier)"
        );
        gate.dnd(&json!({ "until": 5_000, "auto": null }));
        assert!(gate.dnd_on(4_000));
        assert!(!gate.dnd_on(5_001));
        gate.dnd(&json!({ "until": null, "auto": "mic" }));
        assert!(gate.dnd_on(0));
    }

    #[test]
    fn unprompted_windows_are_consumed_and_capped() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut gate = ListenGate::default();
        gate.dnd(&open_dnd());
        gate.alert(at(0));
        assert!(gate.allow(at(5), 0));
        assert!(!gate.allow(at(6), 0), "one window per alert");
        gate.alert(at(10));
        assert!(!gate.allow(at(71), 0), "alert too old");
        gate.session(at(100));
        assert!(gate.allow(at(200), 0));
        assert!(!gate.allow(at(201), 0), "one window per session start");
        gate.alert(at(300));
        assert!(gate.allow(at(300), 0));
        gate.alert(at(310));
        assert!(
            !gate.allow(at(310), 0),
            "cap of {UNPROMPTED_CAP} per 10 min"
        );
        gate.alert(at(606));
        assert!(gate.allow(at(606), 0), "the first slot freed up");
    }

    #[test]
    fn lock_and_sleep_block_unprompted_windows() {
        let t0 = Instant::now();
        let mut gate = ListenGate::default();
        gate.dnd(&open_dnd());
        gate.session(t0);
        gate.power(PowerEvent::Lock, t0);
        assert!(!gate.allow(t0, 0), "session cleared");
        gate.alert(t0);
        assert!(!gate.allow(t0, 0), "locked");
        gate.power(PowerEvent::Unlock, t0);
        assert!(gate.allow(t0, 0), "unlock starts a session");
        gate.power(PowerEvent::Sleep, t0);
        gate.alert(t0);
        assert!(!gate.allow(t0, 0), "asleep");
        gate.power(PowerEvent::Wake, t0);
        assert!(gate.allow(t0, 0));
    }

    #[test]
    fn dnd_fails_closed() {
        let t0 = Instant::now();
        let mut gate = ListenGate::default();
        gate.alert(t0);
        assert!(!gate.allow(t0, 0), "DND unknown: no unprompted window");
        gate.owner_input(t0);
        gate.turn_event("t1", true, false, t0);
        gate.dnd(&json!({ "until": 5_000, "auto": null }));
        assert!(!gate.allow(t0, 4_000));
        assert!(gate.allow(t0, 5_001), "manual DND over");
        for bad in [
            json!({ "until": "soon", "auto": null }),
            json!({ "until": -1, "auto": null }),
            json!({ "auto": null }),
            json!(null),
            json!({ "until": null, "auto": "camera" }),
        ] {
            gate.dnd(&bad);
            assert!(!gate.allow(t0, 0), "{bad}");
        }
        gate.dnd(&open_dnd());
        gate.alert(t0);
        assert!(gate.allow(t0, 0));
    }
}
