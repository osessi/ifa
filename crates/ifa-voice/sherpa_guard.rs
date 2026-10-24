//! Checks that sherpa-onnx-sys links only the pinned, hash-checked archive. Shared by `build.rs`
//! and `tests/sherpa_guard.rs` (included with `#[path]`), so it uses std and `sha2` only.
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

/// Written by `fetch-models.mjs --sherpa-libs` next to `lib/`: the SHA-256 of the archive the
/// libraries were extracted from, after that archive matched its pin.
pub const STAMP: &str = "IFA_PINNED_SHA256";

pub fn sha256_hex(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Where sherpa-onnx-sys caches what it downloaded or copied: `CARGO_TARGET_DIR`, an ancestor
/// named `target`, else its own `OUT_DIR` (`<build>/sherpa-onnx-sys-*/out`).
pub fn cache_roots(build_dir: &Path, target_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = target_dir.into_iter().map(Path::to_path_buf).collect();
    if let Some(t) = build_dir
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "target"))
    {
        roots.push(t.to_path_buf());
    }
    if let Ok(entries) = fs::read_dir(build_dir) {
        for e in entries.flatten() {
            if e.file_name()
                .to_string_lossy()
                .starts_with("sherpa-onnx-sys-")
            {
                roots.push(e.path().join("out"));
            }
        }
    }
    roots
        .into_iter()
        .map(|r| r.join("sherpa-onnx-prebuilt"))
        .filter(|r| r.exists())
        .collect()
}

/// `Ok` when the libraries sherpa-onnx-sys will link come from the pinned archive:
/// - `SHERPA_ONNX_LIB_DIR` whose parent holds a stamp equal to the pin (it never downloads), or
/// - `SHERPA_ONNX_ARCHIVE_DIR` holding the archive with the pinned hash, and every existing
///   prebuilt cache holding that same archive (a cache filled by an unchecked download is reused
///   by sherpa-onnx-sys without looking at the archive dir).
///
/// Anything else, debug builds included, is refused.
pub fn check(
    file: &str,
    sha256: &str,
    lib_dir: Option<&Path>,
    archive_dir: Option<&Path>,
    caches: &[PathBuf],
) -> Result<(), String> {
    const HOW: &str = "run `node scripts/fetch-models.mjs <dir> --sherpa-libs`, then set \
                       SHERPA_ONNX_LIB_DIR to the path it prints (see README, sherpa-onnx)";
    if let Some(lib) = lib_dir {
        let stamp = lib.parent().unwrap_or(lib).join(STAMP);
        let found =
            fs::read_to_string(&stamp).map_err(|e| format!("{}: {e}; {HOW}", stamp.display()))?;
        if found.trim() != sha256 {
            return Err(format!(
                "{}: libraries not from the pinned archive {file}; {HOW}",
                lib.display()
            ));
        }
        return Ok(());
    }
    let Some(dir) = archive_dir else {
        return Err(format!(
            "sherpa-onnx would download its libraries unchecked; {HOW}"
        ));
    };
    let archive = dir.join(file);
    if sha256_hex(&archive)? != sha256 {
        return Err(format!(
            "{}: SHA-256 differs from its pin",
            archive.display()
        ));
    }
    for cache in caches {
        let cached = cache.join(file);
        if !cached.is_file() || sha256_hex(&cached)? != sha256 {
            return Err(format!(
                "{}: cache not from the pinned archive, delete this folder",
                cache.display()
            ));
        }
    }
    Ok(())
}
