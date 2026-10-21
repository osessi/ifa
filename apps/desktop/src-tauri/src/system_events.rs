//! OS signals for the brain and the core's policy for listening after a spoken reply.
//!
//! - [`PowerRelay`]: `system.power {state:'launch'}` once per app process, then every sleep,
//!   wake, lock and unlock, and `system.timezone` when the system time zone changes. Events
//!   arriving while the brain is not ready are kept (the last [`KEPT_EVENTS`]) and sent once it
//!   is.
//! - [`ListenGate`]: whether a `voice.reply {listenAfter}` may open the microphone.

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

fn notification(event: PowerEvent, at: u64) -> Option<(&'static str, Value)> {
    let state = match event {
        PowerEvent::Sleep => "sleep",
        PowerEvent::Wake => "wake",
        PowerEvent::Lock => "lock",
        PowerEvent::Unlock => "unlock",
        PowerEvent::TimeZone => {
            return Some(("system.timezone", json!({ "tz": system_zone()?, "at": at })))
        }
    };
    Some(("system.power", json!({ "state": state, "at": at })))
}

#[derive(Default)]
struct Pending {
    /// `launch`, until it has reached a ready brain once.
    launch: Option<u64>,
    /// (sequence number, method, params), oldest first.
    events: VecDeque<(u64, &'static str, Value)>,
    next: u64,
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
        let Some((method, params)) = notification(event, at) else {
            return;
        };
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if p.events.len() == KEPT_EVENTS {
            p.events.pop_front();
        }
        let seq = p.next;
        p.next += 1;
        p.events.push_back((seq, method, params));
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
            let Some((seq, method, params)) = next else {
                return;
            };
            if supervisor.notify(method, params).await.is_err() {
                return;
            }
            let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            // The cap may have evicted it meanwhile.
            if p.events.front().is_some_and(|f| f.0 == seq) {
                p.events.pop_front();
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
        relay.push(event, now_ms());
        let (app, relay) = (app.clone(), relay.clone());
        tauri::async_runtime::spawn(async move {
            if let Some(supervisor) = app.try_state::<Supervisor>() {
                relay.flush(&supervisor).await;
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

/// A reply this soon after an owner turn's last event is the answer to that turn.
const OWNER_TURN_RECENT: Duration = Duration::from_secs(30);
/// A reply this soon after a reminder alert is that reminder's question.
const ALERT_RECENT: Duration = Duration::from_secs(60);
/// A reply this soon after launch, wake or unlock is the greeting.
const SESSION_RECENT: Duration = Duration::from_secs(180);
/// Windows the owner did not start (reminder, greeting): at most this many per [`CAP_PERIOD`].
pub const UNPROMPTED_CAP: usize = 3;
const CAP_PERIOD: Duration = Duration::from_secs(600);

/// Decides whether a `listenAfter` reply may open the microphone: only when the core can tie
/// it to an owner turn (no cap) or to a reminder alert or a greeting it saw (capped), and never
/// under do-not-disturb.
#[derive(Default)]
pub struct ListenGate {
    owner_turn: Option<Instant>,
    alert: Option<Instant>,
    session: Option<Instant>,
    unprompted: VecDeque<Instant>,
    dnd_until: Option<u64>,
    dnd_auto: bool,
}

fn within(at: Option<Instant>, now: Instant, recent: Duration) -> bool {
    at.is_some_and(|t| now.saturating_duration_since(t) <= recent)
}

impl ListenGate {
    pub fn owner_turn(&mut self, at: Instant) {
        self.owner_turn = Some(at);
    }
    pub fn alert(&mut self, at: Instant) {
        self.alert = Some(at);
    }
    pub fn session(&mut self, at: Instant) {
        self.session = Some(at);
    }
    /// From `daily.event {kind:'dnd', dnd: {until, auto}}`.
    pub fn dnd(&mut self, until: Option<u64>, auto: bool) {
        self.dnd_until = until;
        self.dnd_auto = auto;
    }

    pub fn allow(&mut self, now: Instant, now_ms: u64) -> bool {
        if self.dnd_auto || self.dnd_until.is_some_and(|u| u > now_ms) {
            return false;
        }
        if within(self.owner_turn, now, OWNER_TURN_RECENT) {
            return true;
        }
        if !within(self.alert, now, ALERT_RECENT) && !within(self.session, now, SESSION_RECENT) {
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
        assert_eq!(p.events.front().unwrap().2["at"], json!(2));
        assert_eq!(
            p.events.back().unwrap().2,
            json!({ "state": "lock", "at": 9 })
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

    #[test]
    fn listen_gate_needs_an_attributable_reply() {
        let t0 = Instant::now();
        let mut gate = ListenGate::default();
        assert!(!gate.allow(t0, 0), "nothing the core can tie it to");
        gate.owner_turn(t0);
        assert!(gate.allow(t0 + Duration::from_secs(10), 0));
        assert!(!gate.allow(t0 + Duration::from_secs(31), 0), "turn too old");
        gate.alert(t0);
        assert!(gate.allow(t0 + Duration::from_secs(5), 0));
        assert!(!gate.allow(t0 + Duration::from_secs(61), 0));
        gate.session(t0);
        assert!(gate.allow(t0 + Duration::from_secs(120), 0));
    }

    #[test]
    fn unprompted_windows_are_capped_owner_turns_are_not() {
        let t0 = Instant::now();
        let mut gate = ListenGate::default();
        let at = |s: u64| t0 + Duration::from_secs(s);
        for s in 0..UNPROMPTED_CAP as u64 {
            gate.alert(at(s * 10));
            assert!(gate.allow(at(s * 10), 0));
        }
        gate.alert(at(100));
        assert!(!gate.allow(at(100), 0), "cap reached");
        gate.owner_turn(at(100));
        assert!(gate.allow(at(100), 0), "owner turns are not capped");
        // Ten minutes after the first, one slot frees up.
        gate.alert(at(601));
        assert!(gate.allow(at(601), 0));
    }

    #[test]
    fn dnd_closes_the_window() {
        let t0 = Instant::now();
        let mut gate = ListenGate::default();
        gate.owner_turn(t0);
        gate.dnd(Some(5_000), false);
        assert!(!gate.allow(t0, 4_000));
        assert!(gate.allow(t0, 5_001), "manual DND over");
        gate.dnd(None, true);
        assert!(!gate.allow(t0, 0), "automatic quiet");
        gate.dnd(None, false);
        assert!(gate.allow(t0, 0));
    }
}
