//! The orb's moods from the machine's vitals (`ifa_platform::vitals`): one sample every 10 s
//! while the orb window is visible, none in Low Power Mode. The orb hears `orb-vitals` only when
//! its mood or the cause it shows on hover changes.

use std::sync::Mutex;

use ifa_platform::vitals::{system_probe, Vitals, VitalsMood, VitalsSampler, SAMPLE_EVERY};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::window::ORB_LABEL;

pub const VITALS_EVENT: &str = "orb-vitals";

/// Payload of [`VITALS_EVENT`]: the mood and its cause (the busy app, the battery left).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct OrbVitals {
    pub mood: VitalsMood,
    pub top: Option<String>,
    pub battery: Option<u8>,
}

/// What the orb shows of a reading; `None` (paused) is calm.
pub fn orb_vitals(reading: Option<&(Vitals, VitalsMood)>) -> OrbVitals {
    let Some((v, mood)) = reading else {
        return OrbVitals::default();
    };
    OrbVitals {
        mood: *mood,
        top: v.top.clone().filter(|_| *mood == VitalsMood::Busy),
        battery: v
            .battery
            .map(|(p, _)| p)
            .filter(|_| *mood == VitalsMood::Sleepy),
    }
}

/// The last payload sent (managed), re-sent when the orb (re)starts.
#[derive(Default)]
pub struct VitalsNow(Mutex<OrbVitals>);

impl VitalsNow {
    /// Stores `next`; true when it differs from what the orb has.
    pub fn update(&self, next: OrbVitals) -> bool {
        let mut now = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if *now == next {
            return false;
        }
        *now = next;
        true
    }

    fn current(&self) -> OrbVitals {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Starts the sampler thread (once, at setup).
pub fn start(app: &AppHandle) {
    app.manage(VitalsNow::default());
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("ifa-vitals".into())
        .spawn(move || {
            let mut sampler = VitalsSampler::new(system_probe());
            loop {
                std::thread::sleep(SAMPLE_EVERY);
                let visible = app
                    .get_webview_window(ORB_LABEL)
                    .is_some_and(|w| w.is_visible().unwrap_or(false));
                let reading = sampler.tick(visible, crate::cursor::low_power());
                let next = orb_vitals(reading.as_ref());
                if app.state::<VitalsNow>().update(next.clone()) {
                    let _ = app.emit_to(ORB_LABEL, VITALS_EVENT, next);
                }
            }
        });
    if let Err(e) = spawned {
        log::warn!("vitals sampler not started: {e}");
    }
}

/// The orb (re)started: it learns the mood it may have missed.
pub fn emit_current(app: &AppHandle) {
    if let Some(now) = app.try_state::<VitalsNow>() {
        let _ = app.emit_to(ORB_LABEL, VITALS_EVENT, now.current());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ifa_platform::vitals::Thermal;
    use serde_json::json;

    fn reading(mood: VitalsMood) -> (Vitals, VitalsMood) {
        let v = Vitals {
            cpu: 0.95,
            thermal: Thermal::Nominal,
            battery: Some((8, false)),
            top: Some("Awa Editor".into()),
        };
        (v, mood)
    }

    #[test]
    fn payload_carries_only_the_moods_cause() {
        let busy = orb_vitals(Some(&reading(VitalsMood::Busy)));
        assert_eq!(
            serde_json::to_value(&busy).unwrap(),
            json!({ "mood": "busy", "top": "Awa Editor", "battery": null })
        );
        let sleepy = orb_vitals(Some(&reading(VitalsMood::Sleepy)));
        assert_eq!((sleepy.top, sleepy.battery), (None, Some(8)));
        let hot = orb_vitals(Some(&reading(VitalsMood::Hot)));
        assert_eq!((hot.top, hot.battery), (None, None));
        assert_eq!(orb_vitals(None), OrbVitals::default());
    }

    #[test]
    fn sent_only_on_change() {
        let now = VitalsNow::default();
        assert!(!now.update(OrbVitals::default()), "calm at start");
        let busy = orb_vitals(Some(&reading(VitalsMood::Busy)));
        assert!(now.update(busy.clone()));
        assert!(!now.update(busy));
        assert!(now.update(orb_vitals(None)), "paused: back to calm");
    }
}
