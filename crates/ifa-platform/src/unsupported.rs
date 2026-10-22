//! Implémentations des systèmes sans prise en charge (Windows, Linux pour l'instant).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::{
    A11yPrefs, A11yPrefsSource, ActivityTracker, BiometricUnlock, FocusChange, FoundItem,
    HardwareInfo, HardwareProbe, MediaAction, OpenOutcome, OpenTarget, PlatformError, Player,
    PowerCallback, QuietRaw, Result, SearchQuery, SignalsGuard, SystemControl, SystemSignals,
    TitleGate, TrackerGuard, VolumeAction, VolumeState, WatchGuard,
};

/// Toute action rend `Unsupported`.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnsupportedSystem;

impl SystemControl for UnsupportedSystem {
    fn open(&self, _t: &OpenTarget) -> Result<OpenOutcome> {
        Err(PlatformError::Unsupported)
    }
    fn search(&self, _q: &SearchQuery) -> Result<Vec<FoundItem>> {
        Err(PlatformError::Unsupported)
    }
    fn volume(&self, _a: VolumeAction) -> Result<VolumeState> {
        Err(PlatformError::Unsupported)
    }
    fn media(&self, _player: Player, _a: MediaAction) -> Result<()> {
        Err(PlatformError::Unsupported)
    }
    fn trash(&self, _path: &Path) -> Result<PathBuf> {
        Err(PlatformError::Unsupported)
    }
    fn move_item(&self, _from: &Path, _to: &Path) -> Result<()> {
        Err(PlatformError::Unsupported)
    }
}

/// Systems without the read: everything off, never notified.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnsupportedA11y;

impl A11yPrefsSource for UnsupportedA11y {
    fn read(&self) -> A11yPrefs {
        A11yPrefs::default()
    }
    fn watch(&self, _on_change: Box<dyn Fn(A11yPrefs) + Send + Sync>) -> WatchGuard {
        WatchGuard::new(())
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct UnsupportedBiometric;

#[derive(Debug, Clone, Copy, Default)]
pub struct UnsupportedActivity;

impl ActivityTracker for UnsupportedActivity {
    fn start(
        &self,
        _sink: Arc<dyn Fn(FocusChange) + Send + Sync>,
        _may_read_title: TitleGate,
    ) -> Result<Box<dyn TrackerGuard>> {
        Err(PlatformError::Unsupported)
    }

    fn idle_seconds(&self) -> Option<f64> {
        None
    }
}

impl BiometricUnlock for UnsupportedBiometric {
    fn authenticate(&self, _reason: &str) -> Result<bool> {
        Err(PlatformError::Unsupported)
    }
}

/// Never emits an event; the probe reads all-false.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnsupportedSignals;

impl SystemSignals for UnsupportedSignals {
    fn subscribe(&self, _on_event: PowerCallback) -> Result<SignalsGuard> {
        Ok(SignalsGuard::new(|| {}))
    }
    fn quiet(&self) -> QuietRaw {
        QuietRaw::default()
    }
}

/// RAM (Linux : `/proc/meminfo`) et cœurs logiques via `std` ; jamais de GPU annoncé.
#[derive(Debug, Clone, Copy, Default)]
pub struct BasicHardware;

fn os_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        _ => "linux",
    }
}

/// `MemTotal: 16318480 kB` → octets.
fn mem_total_bytes(meminfo: &str) -> Option<u64> {
    meminfo
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kb| kb.parse::<u64>().ok())
        .map(|kb| kb * 1024)
}

pub(crate) fn bytes_to_gb(bytes: u64) -> f64 {
    let gb = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    (gb * 10.0).round() / 10.0
}

impl HardwareProbe for BasicHardware {
    fn probe(&self) -> HardwareInfo {
        let ram = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|m| mem_total_bytes(&m))
            .unwrap_or(0);
        let cores = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1);
        HardwareInfo {
            os: os_name().into(),
            arch: if cfg!(target_arch = "aarch64") {
                "aarch64"
            } else {
                "x86_64"
            }
            .into(),
            apple_silicon: false,
            ram_gb: bytes_to_gb(ram),
            physical_cores: cores,
            gpu: "none".into(),
            vram_gb: None,
            on_battery: false,
            cpu_brand: String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_impls_refuse_everything() {
        let s = UnsupportedSystem;
        assert_eq!(
            s.open(&OpenTarget::App { name: "x".into() }),
            Err(PlatformError::Unsupported)
        );
        assert_eq!(s.volume(VolumeAction::Get), Err(PlatformError::Unsupported));
        assert_eq!(s.trash(Path::new("/x")), Err(PlatformError::Unsupported));
        assert_eq!(
            UnsupportedBiometric.authenticate("x"),
            Err(PlatformError::Unsupported)
        );
        assert!(matches!(
            UnsupportedActivity.start(Arc::new(|_| {}), Arc::new(|_| true)),
            Err(PlatformError::Unsupported)
        ));
        assert_eq!(UnsupportedActivity.idle_seconds(), None);
    }

    #[test]
    fn basic_hardware_never_claims_a_gpu() {
        let info = BasicHardware.probe();
        assert_eq!(info.gpu, "none");
        assert!(info.physical_cores >= 1);
    }

    #[test]
    fn parses_meminfo() {
        assert_eq!(
            mem_total_bytes("MemTotal:       16777216 kB\nMemFree: 1 kB\n"),
            Some(16 * 1024 * 1024 * 1024)
        );
        assert_eq!(mem_total_bytes("nothing"), None);
        assert_eq!(bytes_to_gb(16 * 1024 * 1024 * 1024), 16.0);
    }
}
