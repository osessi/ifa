//! Taps (step 9): knock patterns heard in the voice engine's frames, after echo cancellation
//! (so Ifa's own voice is not a knock), while listening is on. A pattern fires the first
//! binding it matches (`triggers.fire {source: 'tap', ruleId}`) on the brain's intent bus,
//! which decides what runs; the settings window's test mode only shows what was heard.
//!
//! The engine thread never waits for the brain: fires go through a bounded queue, overflow is
//! dropped and counted.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ifa_taps::{
    matches, ClapDetector, RawRing, Side, SideEstimator, SideRule, TapDetector, TapEvent, TapKind,
    TapParams, TapPattern,
};
use ifa_voice::FrameHook;
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::mpsc;

use crate::agent::{check_window, SETTINGS_LABEL};
use crate::brain::Supervisor;

// The detector reads the engine's frames as they are.
const _: () =
    assert!(ifa_taps::FRAME == ifa_voice::FRAME && ifa_taps::SAMPLE_RATE == ifa_voice::SAMPLE_RATE);

/// No second fire within this time of a fire.
pub const DEBOUNCE: Duration = Duration::from_millis(1500);
/// The settings window's test mode turns itself off after this.
pub const CALIBRATION_MAX: Duration = Duration::from_secs(120);
/// Fires waiting for the brain; more are dropped.
pub const FIRE_QUEUE: usize = 4;
/// Tauri event of the test mode, to the settings window.
pub const TAP_DETECTED_EVENT: &str = "tap-detected";
/// Tauri event at the end of the left-knock calibration, to the settings window.
pub const SIDE_CALIBRATED_EVENT: &str = "tap-side-calibrated";
/// Brain setting holding the calibrated side sign (1: channel 0 is the owner's left; −1).
pub const SIDE_SIGN_KEY: &str = "triggers.taps_side_sign";
/// How often the detector's counts go to the log (only when it heard something, or for the
/// first period after it was built).
const STATS_EVERY: Duration = Duration::from_secs(30);

/// The taps part of a `triggers.config` result.
#[derive(Debug, Clone, PartialEq)]
pub struct TapsConfig {
    pub enabled: bool,
    pub sensitivity: f32,
    /// In the brain's order (sided bindings first): the first match fires.
    pub bindings: Vec<(String, TapPattern)>,
}

impl Default for TapsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            sensitivity: TapParams::default().sensitivity,
            bindings: Vec::new(),
        }
    }
}

/// Reads the taps of a `triggers.config` result; malformed bindings are skipped, a malformed
/// section leaves taps off.
pub fn config_from(config: &Value) -> TapsConfig {
    let Some(taps) = config.get("taps") else {
        return TapsConfig::default();
    };
    let binding = |b: &Value| -> Option<(String, TapPattern)> {
        let id = b.get("id")?.as_str()?.to_string();
        let pattern = b.get("pattern")?;
        let count = u8::try_from(pattern.get("count")?.as_u64()?).ok()?;
        // Absent: a knock (bindings stored before claps existed).
        let kind = match pattern.get("kind").and_then(Value::as_str) {
            None | Some("knock") => TapKind::Knock,
            Some("clap") => TapKind::Clap,
            Some(_) => return None,
        };
        let side = match pattern.get("side")?.as_str()? {
            "left" => SideRule::Left,
            "right" => SideRule::Right,
            "any" => SideRule::Any,
            _ => return None,
        };
        let valid = match kind {
            TapKind::Knock => (2..=4).contains(&count),
            TapKind::Clap => count == 2 && side == SideRule::Any,
        };
        valid.then_some((id, TapPattern { count, side, kind }))
    };
    TapsConfig {
        enabled: taps.get("enabled").and_then(Value::as_bool) == Some(true),
        sensitivity: taps
            .get("sensitivity")
            .and_then(Value::as_f64)
            .map_or(TapParams::default().sensitivity, |s| {
                s.clamp(0.0, 1.0) as f32
            }),
        bindings: taps
            .get("bindings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(binding)
            .collect(),
    }
}

/// What a frame produced.
#[derive(Debug)]
pub enum Hit {
    /// The binding to fire.
    Fire(String),
    /// Test mode: shown to the settings window, nothing fires.
    Heard(TapEvent),
    /// The three left knocks of the side calibration: the sign, or `None` (no clear side).
    SideCalibrated(Option<i8>),
}

/// Payload of [`TAP_DETECTED_EVENT`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TapDetected {
    pub kind: &'static str,
    pub count: u8,
    pub side: Option<&'static str>,
    pub confidence: f32,
}

impl From<&TapEvent> for TapDetected {
    fn from(ev: &TapEvent) -> Self {
        Self {
            kind: match ev.kind {
                TapKind::Knock => "knock",
                TapKind::Clap => "clap",
            },
            count: ev.count,
            side: ev.side.map(|s| match s {
                Side::Left => "left",
                Side::Right => "right",
            }),
            confidence: ev.confidence,
        }
    }
}

/// The detectors and the bindings they fire. The knock detector exists only while taps are
/// enabled or the test mode is on; the clap detector only while a clap is bound or in test mode.
#[derive(Default)]
pub struct TapHub {
    config: TapsConfig,
    detector: Option<TapDetector>,
    claps: Option<ClapDetector>,
    last_fire: Option<Instant>,
    calibrating_until: Option<Instant>,
    /// Raw two-channel ring of the open microphone (devices with ≥ 2 channels only).
    ring: Option<RawRing>,
    /// Side sign from the owner's three left knocks.
    sign: Option<i8>,
    /// Waiting for the three left knocks.
    side_calibrating: bool,
    /// Side sign the detector was built with.
    built_sign: Option<i8>,
    /// Start of the current stats period, and whether one was logged since the last build.
    stats_since: Option<Instant>,
    stats_logged: bool,
}

impl TapHub {
    pub fn apply(&mut self, config: TapsConfig) {
        let sided = config
            .bindings
            .iter()
            .filter(|(_, p)| p.side != SideRule::Any)
            .count();
        log::info!(
            "taps: config {} — {} bindings ({sided} sided), sensitivity {:.2}",
            if config.enabled {
                "enabled"
            } else {
                "disabled (off in the settings)"
            },
            config.bindings.len(),
            config.sensitivity
        );
        self.config = config;
        self.rebuild();
    }

    pub fn has_detector(&self) -> bool {
        self.detector.is_some()
    }

    pub fn has_clap_detector(&self) -> bool {
        self.claps.is_some()
    }

    /// Test mode on (for at most [`CALIBRATION_MAX`] from `now`) or off.
    pub fn calibrate(&mut self, on: bool, now: Instant) {
        self.calibrating_until = on.then(|| now + CALIBRATION_MAX);
        if !on {
            self.side_calibrating = false;
        }
        self.rebuild();
    }

    /// Test mode waiting for three knocks on the owner's left; `false` (nothing changes)
    /// without a two-channel input.
    pub fn calibrate_side(&mut self, on: bool, now: Instant) -> bool {
        if on && self.ring.is_none() {
            return false;
        }
        self.side_calibrating = on;
        self.calibrate(on, now);
        true
    }

    /// The newly opened microphone's raw ring (`None`: one channel, no side).
    pub fn set_ring(&mut self, ring: Option<RawRing>) {
        log::info!(
            "taps: microphone opened, {}",
            if ring.is_some() {
                "two raw channels (side possible)"
            } else {
                "one channel (no side)"
            }
        );
        self.ring = ring;
        self.rebuild();
    }

    /// The stored calibration (read from the brain's settings).
    pub fn set_sign(&mut self, sign: Option<i8>) {
        self.sign = sign.map(|s| if s < 0 { -1 } else { 1 });
        self.rebuild();
    }

    /// Left/right can be told: a two-channel input and a calibration.
    pub fn side_available(&self) -> bool {
        self.ring.is_some() && self.sign.is_some()
    }

    fn rebuild(&mut self) {
        let sensitivity = self.config.sensitivity;
        // While calibrating, a provisional +1: a knock reaching channel 0 first reads « left ».
        let sign = self.ring.as_ref().and(if self.side_calibrating {
            Some(1)
        } else {
            self.sign
        });
        let testing = self.calibrating_until.is_some();
        let clap_bound = self.config.enabled
            && self
                .config
                .bindings
                .iter()
                .any(|(_, p)| p.kind == TapKind::Clap);
        if !(clap_bound || testing) {
            if self.claps.take().is_some() {
                log::info!("taps: clap detector off");
            }
        } else if self.claps.is_none() {
            log::info!("taps: clap detector on (test mode {testing})");
            self.claps = Some(ClapDetector::new());
        }
        if !self.config.enabled && !testing {
            if self.detector.take().is_some() {
                log::info!("taps: detector off");
            }
        } else if let Some(detector) = self.detector.as_mut().filter(|_| self.built_sign == sign) {
            detector.set_sensitivity(sensitivity);
        } else {
            let mut detector = TapDetector::new(TapParams {
                sensitivity,
                ..TapParams::default()
            });
            if let (Some(ring), Some(sign)) = (&self.ring, sign) {
                detector = detector.with_side(SideEstimator::new(ring.rate(), sign), ring.clone());
            }
            log::info!(
                "taps: detector on (onset ratio {:.1}, side {}, test mode {})",
                detector.onset_ratio(),
                if sign.is_some() {
                    "measured"
                } else {
                    "unknown"
                },
                self.calibrating_until.is_some()
            );
            self.detector = Some(detector);
            self.built_sign = sign;
            self.stats_since = None;
            self.stats_logged = false;
        }
    }

    /// Logs what the detector heard over the last [`STATS_EVERY`] (counts and margins only).
    fn log_stats(&mut self, at: Instant) {
        let since = *self.stats_since.get_or_insert(at);
        if at.saturating_duration_since(since) < STATS_EVERY {
            return;
        }
        let Some(detector) = self.detector.as_mut() else {
            return;
        };
        let st = detector.take_stats();
        self.stats_since = Some(at);
        if st.knocks + st.others == 0 && self.stats_logged {
            return;
        }
        self.stats_logged = true;
        log::info!(
            "taps: last {} s: {} frames, {} knocks (best margin {:.2}), {} other onsets, {} patterns, dropped {} busy / {} mixed or badly spaced / {} wrong count / {} filtered",
            STATS_EVERY.as_secs(),
            st.frames,
            st.knocks,
            st.best_margin,
            st.others,
            st.patterns,
            st.dropped[0],
            st.dropped[1],
            st.dropped[2],
            st.dropped[3]
        );
    }

    /// One engine frame (engine thread).
    pub fn push_frame(&mut self, frame: &[f32; ifa_taps::FRAME], at: Instant) -> Option<Hit> {
        if self.calibrating_until.is_some_and(|until| at >= until) {
            self.calibrate(false, at);
        }
        let knock = self.detector.as_mut().and_then(|d| d.push_frame(frame, at));
        let clap = self.claps.as_mut().and_then(|d| d.push_frame(frame, at));
        self.log_stats(at);
        let ev = knock.or(clap)?;
        log::info!(
            "taps: {:?} pattern of {} heard (side {:?}, confidence {:.2})",
            ev.kind,
            ev.count,
            ev.side,
            ev.confidence
        );
        self.on_event(&ev)
    }

    pub fn on_event(&mut self, ev: &TapEvent) -> Option<Hit> {
        if self.calibrating_until.is_some() {
            if self.side_calibrating && ev.kind == TapKind::Knock && ev.count == 3 {
                // shortcut: the detector's majority side of the three knocks (each needs a clear
                // delay); a per-knock unanimity check would need the knocks' lags.
                let sign = ev.side.map(|s| if s == Side::Left { 1 } else { -1 });
                self.side_calibrating = false;
                if sign.is_some() {
                    self.sign = sign;
                }
                self.rebuild();
                return Some(Hit::SideCalibrated(sign));
            }
            return Some(Hit::Heard(*ev));
        }
        if !self.config.enabled {
            return None;
        }
        if self
            .last_fire
            .is_some_and(|t| ev.at.saturating_duration_since(t) < DEBOUNCE)
        {
            log::info!("taps: pattern ignored, too soon after the last fire");
            return None;
        }
        let Some((id, _)) = self.config.bindings.iter().find(|(_, p)| matches(p, ev)) else {
            log::info!(
                "taps: no binding matches {:?} x{} (side {:?})",
                ev.kind,
                ev.count,
                ev.side
            );
            return None;
        };
        log::info!("taps: binding {id} matched, firing");
        self.last_fire = Some(ev.at);
        Some(Hit::Fire(id.clone()))
    }
}

/// Fires waiting for the brain ([`FIRE_QUEUE`] at most), pushed from the engine thread.
#[derive(Clone)]
pub struct FireQueue {
    tx: mpsc::Sender<String>,
    dropped: Arc<AtomicU64>,
}

impl FireQueue {
    pub fn new() -> (Self, mpsc::Receiver<String>) {
        let (tx, rx) = mpsc::channel(FIRE_QUEUE);
        let dropped = Arc::default();
        (Self { tx, dropped }, rx)
    }

    /// Never blocks: a full queue drops the fire.
    pub fn push(&self, rule_id: String) {
        if self.tx.try_send(rule_id).is_err() {
            let n = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
            log::warn!("tap not fired, queue full ({n} dropped)");
        }
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// `triggers.fire` params of a tap.
pub fn fire_params(rule_id: &str) -> Value {
    json!({ "source": "tap", "ruleId": rule_id })
}

/// Hands each queued fire (its `triggers.fire` params) to `fire`, one after another.
pub async fn forward_fires<Fut: std::future::Future<Output = ()>>(
    mut rx: mpsc::Receiver<String>,
    fire: impl Fn(Value) -> Fut,
) {
    while let Some(rule_id) = rx.recv().await {
        fire(fire_params(&rule_id)).await;
    }
}

/// What this Mac can tell about taps (`triggers.hardware`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hardware {
    pub side_available: bool,
    pub accelerometer: bool,
}

/// The side is available with a two-channel input and a stored calibration; the accelerometer
/// is deferred (Task 4).
pub fn hardware(hub: &TapHub) -> Hardware {
    Hardware {
        side_available: hub.side_available(),
        accelerometer: false,
    }
}

/// One re-read of the bindings at a time.
static SYNC: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Reads the bindings from the brain (`triggers.config`) and rebuilds the hub.
pub async fn sync(supervisor: &Supervisor, hub: &Mutex<TapHub>) {
    let _one = SYNC.lock().await;
    match supervisor.call("triggers.config", json!({})).await {
        Ok(config) => hub
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply(config_from(&config)),
        Err(e) => log::info!("taps: bindings not loaded yet: {e}"),
    }
}

/// Tells the brain what the hardware can do, then re-reads the bindings (those it keeps
/// depend on the side). At brain ready and at each newly opened microphone.
pub async fn refresh(supervisor: &Supervisor, hub: &Mutex<TapHub>) {
    let sign = supervisor
        .call("settings.get", json!({ "key": SIDE_SIGN_KEY }))
        .await
        .ok()
        .and_then(|v| v.get("value").and_then(Value::as_i64))
        .filter(|s| *s == 1 || *s == -1)
        .map(|s| s as i8);
    let report = {
        let mut hub = hub.lock().unwrap_or_else(|e| e.into_inner());
        hub.set_sign(sign);
        let hw = hardware(&hub);
        log::info!(
            "taps: hardware reported to the brain: side available {}",
            hw.side_available
        );
        serde_json::to_value(hw).expect("plain struct")
    };
    if let Err(e) = supervisor.notify("triggers.hardware", report).await {
        log::info!("taps: hardware not reported yet: {e}");
        return;
    }
    sync(supervisor, hub).await;
}

// --- Tauri wiring ------------------------------------------------------------------------

/// Managed state.
pub struct Taps {
    pub hub: Arc<Mutex<TapHub>>,
    fires: FireQueue,
}

impl Taps {
    pub fn new(fires: FireQueue) -> Self {
        Self {
            hub: Arc::default(),
            fires,
        }
    }

    /// The engine's frame hook: fires go to the queue, test-mode hits to `heard`, the end of a
    /// side calibration to `calibrated`.
    pub fn frame_hook(
        &self,
        heard: impl Fn(&TapEvent) + Send + 'static,
        calibrated: impl Fn(Option<i8>) + Send + 'static,
    ) -> FrameHook {
        let hub = Arc::clone(&self.hub);
        let fires = self.fires.clone();
        Box::new(move |frame, at| {
            let hit = hub
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push_frame(frame, at);
            match hit {
                Some(Hit::Fire(id)) => fires.push(id),
                Some(Hit::Heard(ev)) => heard(&ev),
                Some(Hit::SideCalibrated(sign)) => calibrated(sign),
                None => {}
            }
        })
    }
}

/// The voice opened a microphone (startup, retry, another device): takes its raw ring (if it
/// has two channels), reports the hardware again and hands the engine its frame hook.
pub fn on_mic_opened(app: &AppHandle, ring: Option<RawRing>) -> Option<FrameHook> {
    let taps = app.try_state::<Taps>()?;
    taps.hub
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_ring(ring);
    tauri::async_runtime::spawn(refresh_app(app.clone()));
    let emitter = app.clone();
    let saver = app.clone();
    Some(taps.frame_hook(
        move |ev| {
            let _ = emitter.emit_to(SETTINGS_LABEL, TAP_DETECTED_EVENT, TapDetected::from(ev));
        },
        move |sign| {
            let app = saver.clone();
            let _ = app.emit_to(
                SETTINGS_LABEL,
                SIDE_CALIBRATED_EVENT,
                json!({ "ok": sign.is_some() }),
            );
            if let Some(sign) = sign {
                tauri::async_runtime::spawn(async move {
                    if let Some(supervisor) = app.try_state::<Supervisor>() {
                        let set = json!({ "key": SIDE_SIGN_KEY, "value": sign });
                        if let Err(e) = supervisor.call("settings.set", set).await {
                            log::warn!("tap side calibration not stored: {e}");
                        }
                    }
                    refresh_app(app).await;
                });
            }
        },
    ))
}

pub async fn refresh_app(app: AppHandle) {
    if let (Some(supervisor), Some(taps)) = (app.try_state::<Supervisor>(), app.try_state::<Taps>())
    {
        refresh(&supervisor, &taps.hub).await;
    }
}

pub async fn sync_app(app: AppHandle) {
    if let (Some(supervisor), Some(taps)) = (app.try_state::<Supervisor>(), app.try_state::<Taps>())
    {
        sync(&supervisor, &taps.hub).await;
    }
}

/// Left/right calibration of the settings window: the next three knocks are on the owner's
/// left. `false` when the microphone has a single channel (no side on this Mac).
#[tauri::command]
pub fn taps_calibrate_side(
    window: tauri::Window,
    taps: State<'_, Taps>,
    on: bool,
) -> Result<bool, String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    Ok(taps
        .hub
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .calibrate_side(on, Instant::now()))
}

/// What this Mac can tell about taps, for the settings window.
#[tauri::command]
pub fn taps_hardware(window: tauri::Window, taps: State<'_, Taps>) -> Result<Hardware, String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    Ok(hardware(
        &taps.hub.lock().unwrap_or_else(|e| e.into_inner()),
    ))
}

/// Test mode of the settings window: every pattern heard is shown, none fires.
#[tauri::command]
pub fn taps_calibrate(
    window: tauri::Window,
    taps: State<'_, Taps>,
    on: bool,
) -> Result<(), String> {
    check_window(window.label(), &[SETTINGS_LABEL])?;
    taps.hub
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .calibrate(on, Instant::now());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ifa_voice::{AudioSource, EchoCanceller, WavSource, AEC_TAIL_MS, FRAME, SAMPLE_RATE};

    const FRAME_TIME: Duration = Duration::from_millis(32);

    fn config(enabled: bool, bindings: &[(&str, u8, SideRule)]) -> TapsConfig {
        TapsConfig {
            enabled,
            sensitivity: 0.5,
            bindings: bindings
                .iter()
                .map(|&(id, count, side)| {
                    let kind = TapKind::Knock;
                    (id.to_string(), TapPattern { count, side, kind })
                })
                .collect(),
        }
    }

    fn event(count: u8, side: Option<Side>, at: Instant) -> TapEvent {
        TapEvent {
            count,
            side,
            at,
            confidence: 0.8,
            kind: TapKind::Knock,
        }
    }

    fn fired(hit: Option<Hit>) -> Option<String> {
        match hit {
            Some(Hit::Fire(id)) => Some(id),
            _ => None,
        }
    }

    /// Knocks (damped low body + a little click) `gap_ms` apart, over a faint noise bed.
    fn knocks(count: usize, gap_ms: usize) -> Vec<f32> {
        let rate = SAMPLE_RATE as f32;
        let gap = gap_ms * SAMPLE_RATE as usize / 1000;
        let mut pcm = vec![0.0f32; SAMPLE_RATE as usize * 2 + gap * count];
        let mut seed = 1u32;
        for s in pcm.iter_mut() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *s = ((seed >> 9) as f32 / (1 << 23) as f32 - 0.5) * 2e-3;
        }
        for k in 0..count {
            let start = SAMPLE_RATE as usize + k * gap;
            for i in 0..(0.06 * rate) as usize {
                let t = i as f32 / rate;
                let body = (std::f32::consts::TAU * 380.0 * t).sin() * (-t / 0.012).exp();
                let click = (std::f32::consts::TAU * 3100.0 * t).sin() * (-t / 0.003).exp();
                pcm[start + i] += 0.5 * body + 0.08 * click;
            }
        }
        pcm
    }

    fn frames(pcm: &[f32]) -> impl Iterator<Item = [f32; FRAME]> + '_ {
        pcm.chunks(FRAME).map(|c| {
            let mut f = [0.0; FRAME];
            f[..c.len()].copy_from_slice(c);
            f
        })
    }

    fn run(hub: &mut TapHub, pcm: &[f32]) -> Vec<Hit> {
        let t0 = Instant::now();
        frames(pcm)
            .enumerate()
            .filter_map(|(i, f)| hub.push_frame(&f, t0 + FRAME_TIME * i as u32))
            .collect()
    }

    #[test]
    fn tap_event_fires_first_matching_binding() {
        let mut hub = TapHub::default();
        hub.apply(config(
            true,
            &[
                ("right-2", 2, SideRule::Right),
                ("any-2", 2, SideRule::Any),
                ("any-2-again", 2, SideRule::Any),
                ("any-3", 3, SideRule::Any),
            ],
        ));
        let t0 = Instant::now();
        let s = Duration::from_secs(2);
        assert_eq!(
            fired(hub.on_event(&event(2, Some(Side::Right), t0))).as_deref(),
            Some("right-2")
        );
        assert_eq!(
            fired(hub.on_event(&event(2, None, t0 + s))).as_deref(),
            Some("any-2")
        );
        assert_eq!(
            fired(hub.on_event(&event(3, Some(Side::Left), t0 + s * 2))).as_deref(),
            Some("any-3")
        );
        assert!(hub.on_event(&event(4, None, t0 + s * 3)).is_none());

        // From real frames: two synthetic knocks fire the 2-knock binding once.
        let mut hub = TapHub::default();
        hub.apply(config(
            true,
            &[("listen", 2, SideRule::Any), ("stop", 3, SideRule::Any)],
        ));
        let hits: Vec<_> = run(&mut hub, &knocks(2, 250))
            .into_iter()
            .map(|h| fired(Some(h)))
            .collect();
        assert_eq!(hits, [Some("listen".to_string())]);
    }

    /// Feeds `pcm` as frames and, at the same 16 kHz, both raw channels into `ring` (a
    /// two-channel microphone): channel 1 `delay` samples behind channel 0 (negative: ahead).
    fn run_sided(
        hub: &mut TapHub,
        ring: &RawRing,
        pcm: &[f32],
        delay: i32,
        t0: Instant,
    ) -> Vec<Hit> {
        let at_sample = |n: i64| pcm.get(usize::try_from(n).ok()?).copied();
        let mut seed = 99u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 9) as f32 / (1 << 23) as f32 - 0.5) * 1e-3
        };
        frames(pcm)
            .enumerate()
            .filter_map(|(i, f)| {
                let at = t0 + FRAME_TIME * i as u32;
                let mut w = ring.writer(at).unwrap();
                for j in 0..FRAME {
                    let n = (i * FRAME + j) as i64;
                    let a = at_sample(n).unwrap_or(0.0) + noise();
                    let b = at_sample(n - i64::from(delay)).unwrap_or(0.0) + noise();
                    w.push(a, b);
                }
                drop(w);
                hub.push_frame(&f, at)
            })
            .collect()
    }

    #[test]
    fn left_calibration_sets_the_side_from_two_channels() {
        let mut hub = TapHub::default();
        hub.apply(config(
            true,
            &[
                ("left-2", 2, SideRule::Left),
                ("right-2", 2, SideRule::Right),
            ],
        ));
        // A single-channel microphone (this kind of Mac): no side, no calibration.
        assert!(!hub.calibrate_side(true, Instant::now()));
        assert!(!hardware(&hub).side_available);
        let ring = RawRing::new(2, SAMPLE_RATE).unwrap();
        hub.set_ring(Some(ring.clone()));
        assert!(!hub.side_available(), "two channels but not calibrated");
        let t0 = Instant::now();
        // Knocks with no delay between the channels: no clear side, nothing stored.
        assert!(hub.calibrate_side(true, t0));
        let hits = run_sided(&mut hub, &ring, &knocks(3, 300), 0, t0);
        assert!(
            matches!(hits.as_slice(), [Hit::SideCalibrated(None)]),
            "{hits:?}"
        );
        assert!(!hub.side_available());
        // Three knocks on the owner's left reach channel 1 first on this microphone.
        let t1 = t0 + Duration::from_secs(10);
        assert!(hub.calibrate_side(true, t1));
        let hits = run_sided(&mut hub, &ring, &knocks(3, 300), -4, t1);
        assert!(
            matches!(hits.as_slice(), [Hit::SideCalibrated(Some(-1))]),
            "{hits:?}"
        );
        assert_eq!(
            hardware(&hub),
            Hardware {
                side_available: true,
                accelerometer: false
            }
        );
        hub.calibrate(false, t1);
        let t2 = t1 + Duration::from_secs(10);
        let left = run_sided(&mut hub, &ring, &knocks(2, 300), -4, t2);
        assert_eq!(
            left.into_iter().find_map(|h| fired(Some(h))).as_deref(),
            Some("left-2")
        );
        let t3 = t2 + Duration::from_secs(10);
        let right = run_sided(&mut hub, &ring, &knocks(2, 300), 4, t3);
        assert_eq!(
            right.into_iter().find_map(|h| fired(Some(h))).as_deref(),
            Some("right-2")
        );
        // The microphone changed to a single channel: the side is gone.
        hub.set_ring(None);
        assert!(!hub.side_available());
    }

    #[test]
    fn debounce_1_5s() {
        let mut hub = TapHub::default();
        hub.apply(config(
            true,
            &[("a", 2, SideRule::Any), ("b", 3, SideRule::Any)],
        ));
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let fires: Vec<_> = [(2, 0), (3, 800), (2, 1499), (2, 1500), (3, 2000), (3, 3100)]
            .into_iter()
            .map(|(count, at)| fired(hub.on_event(&event(count, None, ms(at)))))
            .collect();
        let a = || Some("a".to_string());
        assert_eq!(fires, [a(), None, None, a(), None, Some("b".to_string())]);
    }

    #[test]
    fn calibration_mode_fires_nothing() {
        let mut hub = TapHub::default();
        hub.apply(config(true, &[("a", 2, SideRule::Any)]));
        let t0 = Instant::now();
        hub.calibrate(true, t0);
        let hit = hub.on_event(&event(2, Some(Side::Left), t0));
        assert!(
            matches!(hit, Some(Hit::Heard(ev)) if ev.count == 2),
            "{hit:?}"
        );
        let shown = TapDetected::from(&event(3, Some(Side::Left), t0));
        assert_eq!(
            serde_json::to_value(shown).unwrap(),
            json!({ "kind": "knock", "count": 3, "side": "left", "confidence": 0.8f32 })
        );
        // It turns itself off after 120 s; then bindings fire again.
        let later = t0 + CALIBRATION_MAX;
        assert!(hub.push_frame(&[0.0; FRAME], later).is_none());
        assert_eq!(
            fired(hub.on_event(&event(2, None, later))).as_deref(),
            Some("a")
        );
        // Test mode with taps off: knocks are shown, the detector goes away with it.
        let mut hub = TapHub::default();
        hub.calibrate(true, t0);
        assert!(hub.has_detector());
        assert!(
            matches!(run(&mut hub, &knocks(3, 250)).as_slice(), [Hit::Heard(ev)] if ev.count == 3)
        );
        hub.calibrate(false, t0);
        assert!(!hub.has_detector());
    }

    #[test]
    fn disabled_taps_build_no_detector() {
        let mut hub = TapHub::default();
        assert!(!hub.has_detector());
        hub.apply(config(false, &[("a", 2, SideRule::Any)]));
        assert!(!hub.has_detector());
        assert!(run(&mut hub, &knocks(2, 250)).is_empty());
        hub.apply(config(true, &[("a", 2, SideRule::Any)]));
        assert!(hub.has_detector());
        hub.apply(config(false, &[("a", 2, SideRule::Any)]));
        assert!(!hub.has_detector());
        assert!(hub.on_event(&event(2, None, Instant::now())).is_none());
    }

    /// Ifa's own voice played back and heard by the microphone, then echo-cancelled: what the
    /// frame hook sees while Ifa speaks.
    fn tts_after_aec() -> Vec<[f32; FRAME]> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../crates/ifa-voice/tests/fixtures/ifa_speech_ref.wav"
        );
        let mut wav = WavSource::open(path).unwrap();
        let mut reference = Vec::new();
        while let Some(frame) = wav.next_frame().unwrap() {
            reference.extend_from_slice(&frame);
        }
        let mut voice = reference.clone();
        voice.extend_from_slice(&reference);
        // Echo: direct path at 40 ms and two reflections, loud.
        let ms = |t: usize| t * SAMPLE_RATE as usize / 1000;
        let mut mic = vec![0.0f32; voice.len()];
        for (delay, gain) in [(ms(40), 0.8), (ms(47), -0.3), (ms(63), 0.2)] {
            for (i, &v) in voice.iter().enumerate() {
                if let Some(m) = mic.get_mut(i + delay) {
                    *m += gain * v;
                }
            }
        }
        let mut aec = EchoCanceller::new(FRAME, AEC_TAIL_MS).unwrap();
        frames(&mic)
            .zip(frames(&voice))
            .map(|(m, r)| aec.process(&m, &r).try_into().unwrap())
            .collect()
    }

    fn run_frames(hub: &mut TapHub, frames: &[[f32; FRAME]]) -> Vec<Hit> {
        let t0 = Instant::now();
        frames
            .iter()
            .enumerate()
            .filter_map(|(i, f)| hub.push_frame(f, t0 + FRAME_TIME * i as u32))
            .collect()
    }

    /// Ifa's own voice comes back in the microphone; after echo cancellation it is never a
    /// knock pattern.
    #[test]
    fn tts_frames_after_aec_not_a_pattern() {
        let mut hub = TapHub::default();
        let mut cfg = config(
            true,
            &[
                ("a", 2, SideRule::Any),
                ("b", 3, SideRule::Any),
                ("c", 4, SideRule::Any),
            ],
        );
        cfg.sensitivity = 1.0;
        hub.apply(cfg);
        let hits = run_frames(&mut hub, &tts_after_aec());
        assert!(hits.is_empty(), "{hits:?}");
    }

    fn with_clap(mut cfg: TapsConfig, id: &str) -> TapsConfig {
        let kind = TapKind::Clap;
        let side = SideRule::Any;
        cfg.bindings.push((
            id.to_string(),
            TapPattern {
                count: 2,
                side,
                kind,
            },
        ));
        cfg
    }

    /// Two hand claps (broadband noise bursts with a short tail) `gap_ms` apart.
    fn claps(gap_ms: usize) -> Vec<f32> {
        let mut pcm = knocks(0, 0);
        let mut seed = 7u32;
        let gap = gap_ms * SAMPLE_RATE as usize / 1000;
        pcm.resize(pcm.len() + gap + SAMPLE_RATE as usize, 0.0);
        for k in 0..2 {
            let start = SAMPLE_RATE as usize + k * gap;
            for i in 0..(0.08 * SAMPLE_RATE as f32) as usize {
                let t = i as f32 / SAMPLE_RATE as f32;
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let w = (seed >> 9) as f32 / (1 << 23) as f32 - 0.5;
                pcm[start + i] += w * (0.9 * (-t / 0.008).exp() + 0.06 * (-t / 0.03).exp());
            }
        }
        pcm
    }

    #[test]
    fn double_clap_fires_its_binding_only() {
        let mut hub = TapHub::default();
        hub.apply(config(true, &[("knock-2", 2, SideRule::Any)]));
        assert!(!hub.has_clap_detector(), "no clap bound: no clap detector");
        assert!(
            run(&mut hub, &claps(300)).is_empty(),
            "claps are not knocks"
        );
        hub.apply(with_clap(
            config(true, &[("knock-2", 2, SideRule::Any)]),
            "hello",
        ));
        assert!(hub.has_clap_detector());
        let clapped: Vec<_> = run(&mut hub, &claps(300))
            .into_iter()
            .map(|h| fired(Some(h)))
            .collect();
        assert_eq!(clapped, [Some("hello".to_string())]);
        // Knocks still fire the knock binding (a fresh hub: no debounce from the claps).
        let mut hub = TapHub::default();
        hub.apply(with_clap(
            config(true, &[("knock-2", 2, SideRule::Any)]),
            "hello",
        ));
        let knocked: Vec<_> = run(&mut hub, &knocks(2, 250))
            .into_iter()
            .map(|h| fired(Some(h)))
            .collect();
        assert_eq!(knocked, [Some("knock-2".to_string())]);
        // The test mode shows a clap as a clap.
        let mut hub = TapHub::default();
        hub.calibrate(true, Instant::now());
        let hits = run(&mut hub, &claps(300));
        let [Hit::Heard(ev)] = hits.as_slice() else {
            panic!("{hits:?}");
        };
        assert_eq!(TapDetected::from(ev).kind, "clap");
    }

    /// While Ifa speaks, its voice (after echo cancellation) is never a double clap.
    #[test]
    fn ifa_speaking_suppresses_claps() {
        let mut hub = TapHub::default();
        hub.apply(with_clap(config(true, &[]), "hello"));
        let hits = run_frames(&mut hub, &tts_after_aec());
        assert!(hits.is_empty(), "{hits:?}");
    }

    #[test]
    fn config_read_from_the_brain() {
        let cfg = config_from(&json!({ "taps": {
            "enabled": true, "sensitivity": 0.7, "sideAvailable": false,
            "bindings": [
                { "id": "r2", "pattern": { "count": 2, "side": "right" }, "action": { "kind": "builtin", "id": "listen" } },
                { "id": "bad", "pattern": { "count": 5, "side": "any" } },
                { "id": "x", "pattern": { "count": 3, "side": "up" } },
                { "id": "a3", "pattern": { "count": 3, "side": "any" }, "action": { "kind": "instruction" } }
            ] } }));
        assert_eq!(
            cfg,
            TapsConfig {
                enabled: true,
                sensitivity: 0.7,
                bindings: vec![
                    (
                        "r2".into(),
                        TapPattern {
                            count: 2,
                            side: SideRule::Right,
                            kind: TapKind::Knock,
                        }
                    ),
                    (
                        "a3".into(),
                        TapPattern {
                            count: 3,
                            side: SideRule::Any,
                            kind: TapKind::Knock,
                        }
                    ),
                ],
            }
        );
        assert_eq!(config_from(&json!({})), TapsConfig::default());
        // Claps come in twos, anywhere; an unknown kind is dropped.
        let claps = config_from(&json!({ "taps": { "enabled": true, "bindings": [
            { "id": "hi", "pattern": { "kind": "clap", "count": 2, "side": "any" } },
            { "id": "c3", "pattern": { "kind": "clap", "count": 3, "side": "any" } },
            { "id": "cl", "pattern": { "kind": "clap", "count": 2, "side": "left" } },
            { "id": "sn", "pattern": { "kind": "snap", "count": 2, "side": "any" } }
        ] } }));
        let ids: Vec<_> = claps
            .bindings
            .iter()
            .map(|(id, p)| (id.as_str(), p.kind))
            .collect();
        assert_eq!(ids, [("hi", TapKind::Clap)]);
        assert!(!config_from(&json!({ "taps": { "enabled": "yes" } })).enabled);
    }

    #[tokio::test]
    async fn full_queue_drops_and_counts() {
        let (queue, mut rx) = FireQueue::new();
        for i in 0..FIRE_QUEUE + 2 {
            queue.push(format!("r{i}"));
        }
        assert_eq!(queue.dropped(), 2);
        assert_eq!(rx.recv().await.as_deref(), Some("r0"));
    }
}
