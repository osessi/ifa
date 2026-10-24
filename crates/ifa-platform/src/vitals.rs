//! How the machine is doing (processor, heat, battery), read without any permission, and the
//! orb's mood it gives. The desktop app samples it slowly, only while the orb is visible and
//! never in Low Power Mode ([`VitalsSampler::tick`]).

use std::time::Duration;

use serde::Serialize;

/// One sample every 10 s while the orb is visible.
pub const SAMPLE_EVERY: Duration = Duration::from_secs(10);
/// Processor share (all cores) over which the machine is busy.
pub const BUSY_CPU: f32 = 0.85;
/// Busy only once the processor stayed over [`BUSY_CPU`] this long: a short spike is not a mood.
pub const BUSY_SUSTAINED_S: u32 = 30;
/// Battery percent under which the orb gets sleepy (on battery only).
pub const SLEEPY_BATTERY: u8 = 10;

#[derive(Debug, Clone, PartialEq)]
pub struct Vitals {
    /// Processor share since the previous sample, all cores, 0..1.
    pub cpu: f32,
    pub thermal: Thermal,
    /// Charge percent and whether the machine is plugged in; `None` without a battery.
    pub battery: Option<(u8, bool)>,
    /// The process using the processor the most (read only while it is busy).
    pub top: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thermal {
    Nominal,
    Fair,
    Serious,
    Critical,
    Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VitalsMood {
    #[default]
    Calm,
    Busy,
    Hot,
    Sleepy,
}

/// The mood of a sample, the processor having been busy for `sustained_busy_s` seconds. Heat
/// first (it can slow everything down), then a nearly empty battery, then a busy processor.
pub fn mood_of(v: &Vitals, sustained_busy_s: u32) -> VitalsMood {
    if matches!(v.thermal, Thermal::Serious | Thermal::Critical) {
        VitalsMood::Hot
    } else if matches!(v.battery, Some((p, false)) if p < SLEEPY_BATTERY) {
        VitalsMood::Sleepy
    } else if v.cpu >= BUSY_CPU && sustained_busy_s >= BUSY_SUSTAINED_S {
        VitalsMood::Busy
    } else {
        VitalsMood::Calm
    }
}

pub trait VitalsProbe: Send {
    fn sample(&mut self) -> Vitals;
}

/// Calls the probe once per [`SAMPLE_EVERY`] tick and keeps how long the processor stayed busy.
pub struct VitalsSampler<P> {
    probe: P,
    busy_s: u32,
}

impl<P: VitalsProbe> VitalsSampler<P> {
    pub fn new(probe: P) -> Self {
        Self { probe, busy_s: 0 }
    }

    /// One tick. Hidden orb or Low Power Mode: no sample at all (`None`), and the busy streak
    /// starts over.
    pub fn tick(&mut self, visible: bool, low_power: bool) -> Option<(Vitals, VitalsMood)> {
        if !visible || low_power {
            self.busy_s = 0;
            return None;
        }
        let v = self.probe.sample();
        // A sample's processor share covers the whole interval before it.
        self.busy_s = if v.cpu >= BUSY_CPU {
            self.busy_s.saturating_add(SAMPLE_EVERY.as_secs() as u32)
        } else {
            0
        };
        let mood = mood_of(&v, self.busy_s);
        Some((v, mood))
    }
}

/// Busy processor share from two readings of cumulated `(busy, total)` time.
pub fn cpu_share(before: (u64, u64), now: (u64, u64)) -> f32 {
    let total = now.1.saturating_sub(before.1);
    if total == 0 {
        return 0.0;
    }
    (now.0.saturating_sub(before.0) as f64 / total as f64).clamp(0.0, 1.0) as f32
}

/// "Google Chrome Helper (Renderer)" reads as "Google Chrome"; at most 40 characters.
pub fn display_name(raw: &str) -> Option<String> {
    let name = raw.split(" Helper").next().unwrap_or(raw).trim();
    // Controls and bidi marks dropped: the name is shown in a tooltip.
    let bidi = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let name: String = name
        .chars()
        .filter(|&c| !c.is_control() && !bidi(c))
        .take(40)
        .collect();
    (!name.is_empty()).then_some(name)
}

/// This machine's probe: the real one on macOS and Windows, a calm one elsewhere.
pub fn system_probe() -> Box<dyn VitalsProbe> {
    #[cfg(target_os = "macos")]
    return Box::new(crate::macos::MacVitals::default());
    #[cfg(target_os = "windows")]
    return Box::new(crate::windows::WinVitals::default());
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    return Box::new(NoVitals);
}

impl VitalsProbe for Box<dyn VitalsProbe> {
    fn sample(&mut self) -> Vitals {
        (**self).sample()
    }
}

/// shortcut: no vitals on Linux yet (step 11 defers Linux), the orb stays calm.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
struct NoVitals;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
impl VitalsProbe for NoVitals {
    fn sample(&mut self) -> Vitals {
        Vitals {
            cpu: 0.0,
            thermal: Thermal::Unknown,
            battery: None,
            top: None,
        }
    }
}
