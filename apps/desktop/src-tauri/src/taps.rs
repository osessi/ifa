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

use ifa_taps::{matches, Side, SideRule, TapDetector, TapEvent, TapParams, TapPattern};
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
        let side = match pattern.get("side")?.as_str()? {
            "left" => SideRule::Left,
            "right" => SideRule::Right,
            "any" => SideRule::Any,
            _ => return None,
        };
        (2..=4)
            .contains(&count)
            .then_some((id, TapPattern { count, side }))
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
}

/// Payload of [`TAP_DETECTED_EVENT`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TapDetected {
    pub count: u8,
    pub side: Option<&'static str>,
    pub confidence: f32,
}

impl From<&TapEvent> for TapDetected {
    fn from(ev: &TapEvent) -> Self {
        Self {
            count: ev.count,
            side: ev.side.map(|s| match s {
                Side::Left => "left",
                Side::Right => "right",
            }),
            confidence: ev.confidence,
        }
    }
}

/// The detector and the bindings it fires. A detector exists only while taps are enabled or
/// the test mode is on.
#[derive(Default)]
pub struct TapHub {
    config: TapsConfig,
    detector: Option<TapDetector>,
    last_fire: Option<Instant>,
    calibrating_until: Option<Instant>,
}

impl TapHub {
    pub fn apply(&mut self, config: TapsConfig) {
        self.config = config;
        self.rebuild();
    }

    pub fn has_detector(&self) -> bool {
        self.detector.is_some()
    }

    /// Test mode on (for at most [`CALIBRATION_MAX`] from `now`) or off.
    pub fn calibrate(&mut self, on: bool, now: Instant) {
        self.calibrating_until = on.then(|| now + CALIBRATION_MAX);
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let sensitivity = self.config.sensitivity;
        if !self.config.enabled && self.calibrating_until.is_none() {
            self.detector = None;
        } else if let Some(detector) = &mut self.detector {
            detector.set_sensitivity(sensitivity);
        } else {
            self.detector = Some(TapDetector::new(TapParams {
                sensitivity,
                ..TapParams::default()
            }));
        }
    }

    /// One engine frame (engine thread).
    pub fn push_frame(&mut self, frame: &[f32; ifa_taps::FRAME], at: Instant) -> Option<Hit> {
        if self.calibrating_until.is_some_and(|until| at >= until) {
            self.calibrate(false, at);
        }
        let ev = self.detector.as_mut()?.push_frame(frame, at)?;
        self.on_event(&ev)
    }

    pub fn on_event(&mut self, ev: &TapEvent) -> Option<Hit> {
        if self.calibrating_until.is_some() {
            return Some(Hit::Heard(*ev));
        }
        if !self.config.enabled
            || self
                .last_fire
                .is_some_and(|t| ev.at.saturating_duration_since(t) < DEBOUNCE)
        {
            return None;
        }
        let (id, _) = self.config.bindings.iter().find(|(_, p)| matches(p, ev))?;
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

/// shortcut: no side calibration is stored yet and the accelerometer is deferred (Task 4), so
/// both are false and the brain keeps count-only bindings; the left-knock calibration (Task 18)
/// turns on the raw ring and reports `sideAvailable` from it.
pub fn hardware() -> Hardware {
    Hardware {
        side_available: false,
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
        Err(e) => log::debug!("taps not loaded: {e}"),
    }
}

/// Tells the brain what the hardware can do, then re-reads the bindings (those it keeps
/// depend on the side). At brain ready and at each newly opened microphone.
pub async fn refresh(supervisor: &Supervisor, hub: &Mutex<TapHub>) {
    let report = serde_json::to_value(hardware()).expect("plain struct");
    if let Err(e) = supervisor.notify("triggers.hardware", report).await {
        log::debug!("tap hardware not reported: {e}");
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

    /// The engine's frame hook: fires go to the queue, test-mode hits to `heard`.
    pub fn frame_hook(&self, heard: impl Fn(&TapEvent) + Send + 'static) -> FrameHook {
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
                None => {}
            }
        })
    }
}

/// The voice opened a microphone (startup, retry, another device): reports the hardware again
/// and hands the engine its frame hook.
pub fn on_mic_opened(app: &AppHandle) -> Option<FrameHook> {
    let taps = app.try_state::<Taps>()?;
    tauri::async_runtime::spawn(refresh_app(app.clone()));
    let emitter = app.clone();
    Some(taps.frame_hook(move |ev| {
        let _ = emitter.emit_to(SETTINGS_LABEL, TAP_DETECTED_EVENT, TapDetected::from(ev));
    }))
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
                .map(|&(id, count, side)| (id.to_string(), TapPattern { count, side }))
                .collect(),
        }
    }

    fn event(count: u8, side: Option<Side>, at: Instant) -> TapEvent {
        TapEvent {
            count,
            side,
            at,
            confidence: 0.8,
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
            json!({ "count": 3, "side": "left", "confidence": 0.8f32 })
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

    /// Ifa's own voice comes back in the microphone; after echo cancellation (what the frame
    /// hook sees) it is never a pattern.
    #[test]
    fn tts_frames_after_aec_not_a_pattern() {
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
        let t0 = Instant::now();
        let hits: Vec<Hit> = frames(&mic)
            .zip(frames(&voice))
            .enumerate()
            .filter_map(|(i, (m, r))| {
                let clean: [f32; FRAME] = aec.process(&m, &r).try_into().unwrap();
                hub.push_frame(&clean, t0 + FRAME_TIME * i as u32)
            })
            .collect();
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
                            side: SideRule::Right
                        }
                    ),
                    (
                        "a3".into(),
                        TapPattern {
                            count: 3,
                            side: SideRule::Any
                        }
                    ),
                ],
            }
        );
        assert_eq!(config_from(&json!({})), TapsConfig::default());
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
