//! Machine vitals on macOS: processor ticks (`host_statistics`), `NSProcessInfo.thermalState`,
//! the internal battery (IOKit power sources) and, while busy, the top process
//! (`proc_pid_rusage`). No permission, no prompt. Ported from Coucou `MachineVitals.swift`.

use std::collections::HashMap;
use std::ffi::c_void;

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, TCFType};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use objc2_app_kit::NSRunningApplication;
use objc2_foundation::{NSProcessInfo, NSProcessInfoThermalState};

use crate::vitals::{cpu_share, display_name, Thermal, Vitals, VitalsProbe, BUSY_CPU};

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOPSCopyPowerSourcesInfo() -> *const c_void;
    fn IOPSCopyPowerSourcesList(blob: *const c_void) -> CFArrayRef;
    fn IOPSGetPowerSourceDescription(blob: *const c_void, ps: *const c_void) -> CFDictionaryRef;
}

#[derive(Default)]
pub struct MacVitals {
    ticks: Option<(u64, u64)>,
    /// Processor time per process at the previous busy sample (empty while calm).
    procs: HashMap<i32, u64>,
}

impl VitalsProbe for MacVitals {
    fn sample(&mut self) -> Vitals {
        let ticks = cpu_ticks();
        let cpu = match (self.ticks, ticks) {
            (Some(before), Some(now)) => cpu_share(before, now),
            _ => 0.0,
        };
        self.ticks = ticks.or(self.ticks);
        // The per-process read costs more: only while busy (two busy samples name the top one).
        let top = if cpu >= BUSY_CPU {
            self.top_process()
        } else {
            self.procs.clear();
            None
        };
        Vitals {
            cpu,
            thermal: thermal(),
            battery: battery(),
            top,
        }
    }
}

/// Cumulated `(busy, total)` ticks of every core since boot.
fn cpu_ticks() -> Option<(u64, u64)> {
    let mut info = libc::host_cpu_load_info { cpu_ticks: [0; 4] };
    let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
    // SAFETY: `info` is a `host_cpu_load_info` of `count` integers, as the flavor expects.
    let ok = unsafe {
        #[allow(deprecated)]
        let host = libc::mach_host_self();
        libc::host_statistics(
            host,
            libc::HOST_CPU_LOAD_INFO,
            (&mut info as *mut libc::host_cpu_load_info).cast(),
            &mut count,
        )
    } == libc::KERN_SUCCESS;
    if !ok {
        return None;
    }
    let t = |i: libc::c_int| u64::from(info.cpu_ticks[i as usize]);
    let busy = t(libc::CPU_STATE_USER) + t(libc::CPU_STATE_SYSTEM) + t(libc::CPU_STATE_NICE);
    Some((busy, busy + t(libc::CPU_STATE_IDLE)))
}

fn thermal() -> Thermal {
    match NSProcessInfo::processInfo().thermalState() {
        NSProcessInfoThermalState::Nominal => Thermal::Nominal,
        NSProcessInfoThermalState::Fair => Thermal::Fair,
        NSProcessInfoThermalState::Serious => Thermal::Serious,
        NSProcessInfoThermalState::Critical => Thermal::Critical,
        _ => Thermal::Unknown,
    }
}

/// The internal battery's charge and whether the Mac is plugged in; `None` on a desktop Mac.
fn battery() -> Option<(u8, bool)> {
    // SAFETY: the snapshot and the list are owned ("Copy" rule) and released by their wrappers;
    // each description belongs to the snapshot ("Get" rule) and is read while it lives.
    unsafe {
        let blob = IOPSCopyPowerSourcesInfo();
        if blob.is_null() {
            return None;
        }
        let blob = CFType::wrap_under_create_rule(blob.cast());
        let list = IOPSCopyPowerSourcesList(blob.as_CFTypeRef());
        if list.is_null() {
            return None;
        }
        let list: CFArray<CFType> = CFArray::wrap_under_create_rule(list);
        for source in list.iter() {
            let desc = IOPSGetPowerSourceDescription(blob.as_CFTypeRef(), source.as_CFTypeRef());
            if desc.is_null() {
                continue;
            }
            let desc: CFDictionary<CFString, CFType> = CFDictionary::wrap_under_get_rule(desc);
            let get = |k: &str| desc.find(CFString::new(k)).map(|v| v.clone());
            let text = |k: &str| {
                get(k)
                    .and_then(|v| v.downcast::<CFString>())
                    .map(|s| s.to_string())
            };
            let int = |k: &str| {
                get(k)
                    .and_then(|v| v.downcast::<CFNumber>())
                    .and_then(|n| n.to_i64())
            };
            if text("Type").as_deref() != Some("InternalBattery") {
                continue;
            }
            let (Some(current), Some(max)) = (int("Current Capacity"), int("Max Capacity")) else {
                continue;
            };
            if max <= 0 {
                continue;
            }
            let percent = (current as f64 / max as f64 * 100.0)
                .round()
                .clamp(0.0, 100.0) as u8;
            let plugged = text("Power Source State").as_deref() == Some("AC Power");
            return Some((percent, plugged));
        }
        None
    }
}

impl MacVitals {
    /// The process (other than Ifa) that used the processor the most since the previous busy
    /// sample; `None` on the first one.
    fn top_process(&mut self) -> Option<String> {
        // SAFETY: a null buffer asks for the count only.
        let estimate = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if estimate <= 0 {
            return None;
        }
        let mut pids = vec![0i32; estimate as usize + 64];
        let bytes = (pids.len() * std::mem::size_of::<i32>()) as libc::c_int;
        // SAFETY: `pids` holds `bytes` bytes.
        let found = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if found <= 0 {
            return None;
        }
        let own = std::process::id() as i32;
        let mut times = HashMap::with_capacity(found as usize);
        let mut best: Option<(i32, u64)> = None;
        for &pid in pids.iter().take(found as usize) {
            if pid <= 0 || pid == own {
                continue;
            }
            // SAFETY: plain C struct, filled by the call when it returns 0.
            let mut usage: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
            let rc = unsafe {
                libc::proc_pid_rusage(
                    pid,
                    libc::RUSAGE_INFO_V2,
                    (&mut usage as *mut libc::rusage_info_v2).cast(),
                )
            };
            if rc != 0 {
                continue; // another user's process
            }
            let total = usage.ri_user_time + usage.ri_system_time;
            times.insert(pid, total);
            if let Some(before) = self.procs.get(&pid) {
                let delta = total.saturating_sub(*before);
                if delta > 0 && best.is_none_or(|(_, d)| delta > d) {
                    best = Some((pid, delta));
                }
            }
        }
        self.procs = times;
        best.and_then(|(pid, _)| process_name(pid))
    }
}

/// The app's name when it has one, else the process name; helpers read as their app.
fn process_name(pid: i32) -> Option<String> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .and_then(|a| a.localizedName())
        .map(|n| n.to_string());
    let name = app.or_else(|| {
        let mut buf = [0u8; 256];
        // SAFETY: `buf` holds 256 bytes.
        let n = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
        (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
    })?;
    display_name(&name)
}
