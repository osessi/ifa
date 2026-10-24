//! OS signals for the brain and the core's policy for listening after a spoken reply.
//!
//! - [`PowerRelay`]: `system.power {state:'launch'}` once per app process, then every sleep,
//!   wake, lock and unlock, and `system.timezone` when the system time zone changes. Events
//!   arriving while the brain is not ready are kept (the last [`KEPT_EVENTS`]) and sent once it
//!   is.
//! - [`ListenGate`]: whether a `voice.reply {listenAfter}` may open the microphone.
//! - [`AppWatch`]: which app activations reach the brain (`system.app_activated`).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ifa_platform::{PowerEvent, QuietSignals, SignalsGuard, SystemSignals};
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

/// Subscribes to the OS signals (call once, from setup on the main thread: the events arrive
/// on its run loop). Each event is noted for the listen gate and relayed to the brain.
pub fn start(
    app: &AppHandle,
    signals: Arc<dyn SystemSignals>,
    relay: Arc<PowerRelay>,
) -> ifa_platform::Result<SignalsGuard> {
    let app = app.clone();
    signals.subscribe(Box::new(move |event| {
        if let Some(core) = app.try_state::<Arc<CoreApi>>() {
            core.note_power(event);
        }
        // The last dictated text lives in RAM only until the session locks or the Mac sleeps.
        if matches!(event, PowerEvent::Lock | PowerEvent::Sleep) {
            if let Some(d) = app.try_state::<crate::dictation::DictationService>() {
                d.forget_last();
            }
            // A meeting ends with the session: its files are closed and processed.
            if let Some(m) = app.try_state::<crate::meeting::MeetingService>() {
                m.stop_meeting();
            }
        }
        relay.push(event, now_ms());
        let (app, relay) = (app.clone(), relay.clone());
        tauri::async_runtime::spawn(async move {
            if let Some(supervisor) = app.try_state::<Supervisor>() {
                relay.flush(&supervisor).await;
            }
        });
    }))
}

/// An app Ifa opened itself comes to the front within this long: its activation is Ifa's own.
const OWN_OPEN_RECENT: Duration = Duration::from_secs(5);

/// The bundle ids the event automations wait on (`events.watch`), and when Ifa last opened
/// something itself (`system.open`).
#[derive(Default)]
pub struct AppWatch {
    apps: Vec<String>,
    opened_at: Option<Instant>,
}

impl AppWatch {
    pub fn set_apps(&mut self, apps: &[String]) {
        self.apps = apps.iter().map(|a| a.to_lowercase()).collect();
    }

    pub fn note_open(&mut self, at: Instant) {
        self.opened_at = Some(at);
    }

    /// `system.app_activated` params for a watched app (`None` otherwise). `in_session`: a
    /// screen session is running, so the activation is Ifa's own.
    pub fn activation(
        &self,
        bundle_id: &str,
        now: Instant,
        now_ms: u64,
        in_session: bool,
    ) -> Option<Value> {
        if !self.apps.contains(&bundle_id.to_lowercase()) {
            return None;
        }
        let own = in_session || within(self.opened_at, now, OWN_OPEN_RECENT);
        Some(json!({ "bundleId": bundle_id, "at": now_ms, "ownAction": own }))
    }
}

/// Forwards the activations of watched apps to the brain (call once, from setup on the main
/// thread, like [`start`]).
pub fn start_app_watch(
    app: &AppHandle,
    signals: &dyn SystemSignals,
) -> ifa_platform::Result<SignalsGuard> {
    let app = app.clone();
    signals.subscribe_apps(Box::new(move |bundle_id| {
        // A meeting app in front: the meeting service may propose to record (never starts).
        if let Some(m) = app.try_state::<crate::meeting::MeetingService>() {
            m.app_front(&bundle_id);
        }
        let Some(core) = app.try_state::<Arc<CoreApi>>() else {
            return;
        };
        let Some(params) = core.app_activated(&bundle_id) else {
            return;
        };
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            if let Some(supervisor) = app.try_state::<Supervisor>() {
                if let Err(e) = supervisor.notify("system.app_activated", params).await {
                    log::debug!("app activation not sent to the brain: {e}");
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
    /// `None` until a lock or unlock event (or a read of the session) says.
    locked: Option<bool>,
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

    /// Locked or asleep, as the system said; `None`: no lock state known yet (launch).
    pub fn locked(&self) -> Option<bool> {
        if self.asleep {
            Some(true)
        } else {
            self.locked
        }
    }

    /// The session's lock state read from the system, kept only if no event said it first.
    pub fn seed_locked(&mut self, locked: bool) {
        self.locked.get_or_insert(locked);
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
                self.locked = Some(true);
                self.session = None;
            }
            PowerEvent::Sleep => {
                self.asleep = true;
                self.session = None;
            }
            PowerEvent::Unlock => {
                self.locked = Some(false);
                self.session = Some(at);
            }
            PowerEvent::Wake => {
                self.asleep = false;
                if self.locked != Some(true) {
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
        if self.locked == Some(true) || self.asleep {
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
    fn only_watched_apps_are_forwarded_and_own_opens_are_marked() {
        let mut w = AppWatch::default();
        let t0 = Instant::now();
        assert_eq!(w.activation("com.figma.Desktop", t0, 1, false), None);
        w.set_apps(&["com.figma.Desktop".into()]);
        assert_eq!(w.activation("com.apple.Safari", t0, 1, false), None);
        let ev = w.activation("com.figma.desktop", t0, 1, false).unwrap();
        assert_eq!(ev["ownAction"], false);
        assert_eq!(ev["bundleId"], "com.figma.desktop");
        assert_eq!(
            w.activation("com.figma.Desktop", t0, 1, true).unwrap()["ownAction"],
            true
        );
        w.note_open(t0);
        let soon = t0 + Duration::from_secs(4);
        assert_eq!(
            w.activation("com.figma.Desktop", soon, 1, false).unwrap()["ownAction"],
            true
        );
        let later = t0 + Duration::from_secs(6);
        assert_eq!(
            w.activation("com.figma.Desktop", later, 1, false).unwrap()["ownAction"],
            false
        );
    }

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
