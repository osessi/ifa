//! sherpa-onnx's build script downloads its prebuilt static libraries without a checksum. This one
//! checks the archive handed to it through `SHERPA_ONNX_ARCHIVE_DIR` against its pin in
//! `scripts/models.json` (`group: "sherpa"`), and refuses a release build that would link an
//! unchecked download. `SHERPA_ONNX_LIB_DIR` (libraries the builder provides) is left alone.
use sha2::{Digest, Sha256};
use std::env;
use std::path::Path;

const MODELS_JSON: &str = "../../scripts/models.json";

fn main() {
    println!("cargo:rerun-if-changed={MODELS_JSON}");
    println!("cargo:rerun-if-env-changed=SHERPA_ONNX_ARCHIVE_DIR");
    println!("cargo:rerun-if-env-changed=SHERPA_ONNX_LIB_DIR");
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let linked = os == "macos" || env::var_os("CARGO_CFG_IFA_SHERPA").is_some();
    if !linked || env::var_os("SHERPA_ONNX_LIB_DIR").is_some() {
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
    let Some(dir) = env::var_os("SHERPA_ONNX_ARCHIVE_DIR") else {
        if env::var("PROFILE").as_deref() == Ok("release") {
            panic!(
                "release builds link sherpa-onnx from the pinned archive: run \
                 `node scripts/fetch-models.mjs <dir> --sherpa-libs`, then set \
                 SHERPA_ONNX_ARCHIVE_DIR=<dir> (absolute path)"
            );
        }
        return;
    };
    let path = Path::new(&dir).join(file);
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (fetch-models.mjs --sherpa-libs)", path.display()));
    let actual: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        actual,
        sha,
        "{}: SHA-256 differs from its pin",
        path.display()
    );
}
