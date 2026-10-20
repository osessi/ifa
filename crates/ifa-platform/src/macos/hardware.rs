//! Sonde matérielle : `sysctlbyname` et source d'alimentation (IOKit). Aucune autorisation requise.

use std::ffi::{c_void, CString};

use core_foundation::base::{CFType, TCFType};
use core_foundation::string::{CFString, CFStringRef};

use crate::unsupported::bytes_to_gb;
use crate::{HardwareInfo, HardwareProbe};

/// Valeurs brutes lues par `sysctlbyname`, plus l'architecture du processus courant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawSysctl {
    /// `hw.memsize`, en octets.
    pub memsize: u64,
    /// `hw.physicalcpu`.
    pub physical_cpu: u32,
    /// `hw.optional.arm64` : vrai sur Apple Silicon, y compris sous Rosetta.
    pub arm64: bool,
    /// `machdep.cpu.brand_string`.
    pub cpu_brand: String,
    /// Architecture du processus (`std::env::consts::ARCH`).
    pub process_arch: String,
}

/// Le GPU n'est annoncé que sur Apple Silicon (Metal) : sur Mac Intel, llama.cpp donne des
/// résultats faux sur le GPU (spec §6.1).
pub fn hardware_from_raw(raw: RawSysctl, on_battery: bool) -> HardwareInfo {
    HardwareInfo {
        os: "macos".into(),
        arch: if raw.process_arch == "aarch64" {
            "aarch64"
        } else {
            "x86_64"
        }
        .into(),
        apple_silicon: raw.arm64,
        ram_gb: bytes_to_gb(raw.memsize),
        physical_cores: raw.physical_cpu,
        gpu: if raw.arm64 { "metal" } else { "none" }.into(),
        vram_gb: None,
        on_battery,
        cpu_brand: raw.cpu_brand,
    }
}

/// Lit une valeur brute ; `None` si la clé n'existe pas (ex. `hw.optional.arm64` sur Intel).
fn sysctl_bytes(name: &str) -> Option<Vec<u8>> {
    let name = CString::new(name).ok()?;
    let mut len: libc::size_t = 0;
    // SAFETY : premier appel pour la taille (tampon nul), second avec un tampon de cette taille.
    unsafe {
        if libc::sysctlbyname(
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
            0,
        ) != 0
        {
            return None;
        }
        let mut buf = vec![0u8; len];
        if libc::sysctlbyname(
            name.as_ptr(),
            buf.as_mut_ptr().cast::<c_void>(),
            &mut len,
            std::ptr::null_mut(),
            0,
        ) != 0
        {
            return None;
        }
        buf.truncate(len);
        Some(buf)
    }
}

fn sysctl_uint(name: &str) -> Option<u64> {
    let bytes = sysctl_bytes(name)?;
    match bytes.len() {
        4 => Some(u32::from_ne_bytes(bytes.try_into().ok()?) as u64),
        8 => Some(u64::from_ne_bytes(bytes.try_into().ok()?)),
        _ => None,
    }
}

fn sysctl_string(name: &str) -> Option<String> {
    let bytes = sysctl_bytes(name)?;
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    Some(String::from_utf8_lossy(&bytes[..end]).trim().to_string())
}

fn read_raw() -> RawSysctl {
    RawSysctl {
        memsize: sysctl_uint("hw.memsize").unwrap_or(0),
        physical_cpu: sysctl_uint("hw.physicalcpu").unwrap_or(1) as u32,
        arm64: sysctl_uint("hw.optional.arm64").unwrap_or(0) == 1,
        cpu_brand: sysctl_string("machdep.cpu.brand_string").unwrap_or_default(),
        process_arch: std::env::consts::ARCH.into(),
    }
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOPSCopyPowerSourcesInfo() -> *const c_void;
    fn IOPSGetProvidingPowerSourceType(snapshot: *const c_void) -> CFStringRef;
}

/// Source actuelle : `"Battery Power"` (sur batterie), `"AC Power"`, `"UPS Power"`.
fn on_battery() -> bool {
    // SAFETY : l'instantané est rendu en propriété (règle « Copy ») et libéré par `CFType` ;
    // la chaîne rendue lui appartient (règle « Get ») et n'est lue que tant qu'il vit.
    unsafe {
        let snapshot = IOPSCopyPowerSourcesInfo();
        if snapshot.is_null() {
            return false;
        }
        let snapshot = CFType::wrap_under_create_rule(snapshot.cast());
        let source = IOPSGetProvidingPowerSourceType(snapshot.as_CFTypeRef());
        if source.is_null() {
            return false;
        }
        CFString::wrap_under_get_rule(source) == "Battery Power"
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MacHardware;

impl HardwareProbe for MacHardware {
    fn probe(&self) -> HardwareInfo {
        hardware_from_raw(read_raw(), on_battery())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lecture réelle de `sysctl` : aucune autorisation n'est demandée.
    #[test]
    fn probe_reads_this_mac() {
        let info = MacHardware.probe();
        assert_eq!(info.os, "macos");
        assert!(info.ram_gb >= 1.0, "{info:?}");
        assert!(info.physical_cores >= 1);
        assert!(!info.cpu_brand.is_empty());
        assert_eq!(info.gpu == "metal", info.apple_silicon);
    }
}
