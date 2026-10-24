//! Machine vitals on Windows: `GetSystemTimes` deltas and `GetSystemPowerStatus`. No permission.
//! The thermal state has no public API: `Unknown`. No top process yet.

use ::windows::Win32::Foundation::FILETIME;
use ::windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use ::windows::Win32::System::Threading::GetSystemTimes;

use crate::vitals::{cpu_share, Thermal, Vitals, VitalsProbe};

#[derive(Default)]
pub struct WinVitals {
    times: Option<(u64, u64)>,
}

impl VitalsProbe for WinVitals {
    fn sample(&mut self) -> Vitals {
        let times = system_times();
        let cpu = match (self.times, times) {
            (Some(before), Some(now)) => cpu_share(before, now),
            _ => 0.0,
        };
        self.times = times.or(self.times);
        Vitals {
            cpu,
            thermal: Thermal::Unknown,
            battery: battery(),
            // shortcut: no per-process read on Windows yet; the hover names no app (owner checks at the end).
            top: None,
        }
    }
}

/// Cumulated `(busy, total)` processor time; kernel time includes idle time.
fn system_times() -> Option<(u64, u64)> {
    let (mut idle, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: three valid FILETIME out-pointers.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let v = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    let total = v(kernel) + v(user);
    Some((total.saturating_sub(v(idle)), total))
}

fn battery() -> Option<(u8, bool)> {
    let mut s = SYSTEM_POWER_STATUS::default();
    // SAFETY: a valid out-pointer.
    unsafe { GetSystemPowerStatus(&mut s) }.ok()?;
    // 128: no system battery, 255: unknown.
    if s.BatteryFlag & 128 != 0 || s.BatteryFlag == 255 || s.BatteryLifePercent > 100 {
        return None;
    }
    Some((s.BatteryLifePercent, s.ACLineStatus == 1))
}
