//! sherpa-onnx's build script downloads its prebuilt static libraries without a checksum. This one
//! refuses every build (debug too) unless the libraries come from the archive pinned in
//! `scripts/models.json` (`group: "sherpa"`): see `sherpa_guard.rs`.
#[path = "sherpa_guard.rs"]
mod sherpa_guard;

use std::env;
use std::path::{Path, PathBuf};

const MODELS_JSON: &str = "../../scripts/models.json";
const CARGO_LOCK: &str = "../../Cargo.lock";

fn main() {
    println!("cargo:rerun-if-changed={MODELS_JSON}");
    println!("cargo:rerun-if-changed={CARGO_LOCK}");
    println!("cargo:rerun-if-changed=sherpa_guard.rs");
    println!("cargo:rerun-if-env-changed=SHERPA_ONNX_ARCHIVE_DIR");
    println!("cargo:rerun-if-env-changed=SHERPA_ONNX_LIB_DIR");
    println!("cargo:rerun-if-env-changed=CARGO_TARGET_DIR");
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let linked = os == "macos" || env::var_os("CARGO_CFG_IFA_SHERPA").is_some();
    if !linked {
        return;
    }
    let arch = match (os.as_str(), env::var("CARGO_CFG_TARGET_ARCH").as_deref()) {
        ("macos", Ok("aarch64")) => "arm64",
        ("macos", _) => "x64",
        ("windows", Ok("x86_64")) => "win-x64",
        (os, arch) => panic!("no pinned sherpa-onnx archive for {os} {arch:?}"),
    };
    let models: Vec<serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string(MODELS_JSON).expect("scripts/models.json"))
            .expect("scripts/models.json: valid JSON");
    let pin = models
        .iter()
        .find(|e| e["group"] == "sherpa" && e["arch"] == arch)
        .unwrap_or_else(|| panic!("scripts/models.json: no sherpa-onnx archive for {arch}"));
    let (file, sha) = (
        pin["file"].as_str().unwrap(),
        pin["sha256"].as_str().unwrap(),
    );
    let lock = std::fs::read_to_string(CARGO_LOCK).expect("Cargo.lock");
    let locked = sherpa_guard::locked_version(&lock, "sherpa-onnx-sys")
        .expect("Cargo.lock: sherpa-onnx-sys");
    if let Err(e) = sherpa_guard::pin_matches_version(file, &locked) {
        panic!("{e}");
    }
    let var = |k| env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let lib_dir = var("SHERPA_ONNX_LIB_DIR");
    let archive_dir = var("SHERPA_ONNX_ARCHIVE_DIR");
    if let Some(lib) = &lib_dir {
        let stamp = lib.parent().unwrap_or(lib).join(sherpa_guard::STAMP);
        println!("cargo:rerun-if-changed={}", stamp.display());
    }
    // OUT_DIR = <target>/<profile>/build/ifa-voice-<hash>/out
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let build_dir = out.ancestors().nth(2).unwrap_or(Path::new("."));
    let target_dir = var("CARGO_TARGET_DIR");
    if let Err(e) = sherpa_guard::target_dir_usable(target_dir.as_deref(), lib_dir.as_deref()) {
        panic!("{e}");
    }
    let caches = sherpa_guard::cache_roots(build_dir, target_dir.as_deref());
    let root = sherpa_guard::prebuilt_root(build_dir, target_dir.as_deref());
    if let Some(root) = &root {
        let stem = file.strip_suffix(".tar.bz2").unwrap_or(file);
        println!(
            "cargo:rerun-if-changed={}",
            root.join(stem).join(sherpa_guard::STAMP).display()
        );
    }
    if let Err(e) = sherpa_guard::check(
        file,
        sha,
        lib_dir.as_deref(),
        archive_dir.as_deref(),
        &caches,
        root.as_deref(),
    ) {
        panic!("{e}");
    }
}
