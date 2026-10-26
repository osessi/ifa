//! Checks that sherpa-onnx-sys links only the pinned, hash-checked archive. Shared by `build.rs`
//! and `tests/sherpa_guard.rs` (included with `#[path]`), so it uses std and `sha2` only.
//!
//! Cargo may run sherpa-onnx-sys's build script alongside ours: a refused build can still leave an
//! unchecked download in a prebuilt cache, but nothing is linked, and the next build refuses that
//! cache (no stamp, or not the pinned archive). The stamp is trusted as written by our script after
//! the archive's hash matched; the extracted files are not hashed again (whoever can rewrite them
//! can rewrite the cargo registry too).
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

/// The prebuilt cache sherpa-onnx-sys itself uses when it has to resolve one: `CARGO_TARGET_DIR`,
/// else the first ancestor named `target` (its `target_dir_from_out_dir`; both build scripts share
/// the ancestors above `build/`). `None` when it would fall back to its own `OUT_DIR`, whose hash
/// we cannot know.
pub fn prebuilt_root(build_dir: &Path, target_dir: Option<&Path>) -> Option<PathBuf> {
    target_dir
        .map(Path::to_path_buf)
        .or_else(|| {
            build_dir
                .ancestors()
                .find(|p| p.file_name().is_some_and(|n| n == "target"))
                .map(Path::to_path_buf)
        })
        .map(|t| t.join("sherpa-onnx-prebuilt"))
}

/// Each build script reads a relative `CARGO_TARGET_DIR` against its own folder (ours this crate,
/// sherpa-onnx-sys its registry copy), so the cache checked would not be the one linked: refused,
/// unless `SHERPA_ONNX_LIB_DIR` is set (sherpa-onnx-sys then never looks at a cache).
pub fn target_dir_usable(target_dir: Option<&Path>, lib_dir: Option<&Path>) -> Result<(), String> {
    match target_dir {
        Some(t) if t.is_relative() && lib_dir.is_none() => Err(format!(
            "CARGO_TARGET_DIR={} is relative: set it to an absolute path, or {HOW}",
            t.display()
        )),
        _ => Ok(()),
    }
}

/// The version of `name` in a `Cargo.lock`.
pub fn locked_version(lock: &str, name: &str) -> Option<String> {
    let mut lines = lock.lines();
    lines.find(|l| l.trim() == format!("name = \"{name}\""))?;
    let v = lines.next()?.trim().strip_prefix("version = \"")?;
    Some(v.trim_end_matches('"').to_string())
}

/// sherpa-onnx-sys looks for `sherpa-onnx-v<its version>-…`: a pin for another version would be
/// checked while the crate downloads its own archive next to it.
pub fn pin_matches_version(file: &str, version: &str) -> Result<(), String> {
    if file.starts_with(&format!("sherpa-onnx-v{version}-")) {
        Ok(())
    } else {
        Err(format!(
            "scripts/models.json pins {file}, but Cargo.lock has sherpa-onnx-sys {version}: update the pin"
        ))
    }
}

/// `Ok` when the libraries sherpa-onnx-sys will link come from the pinned archive:
/// - `SHERPA_ONNX_LIB_DIR` whose parent holds a stamp equal to the pin (it never downloads), or
/// - `SHERPA_ONNX_ARCHIVE_DIR` holding the archive with the pinned hash, and every existing
///   prebuilt cache holding that same archive (a cache filled by an unchecked download is reused
///   by sherpa-onnx-sys without looking at the archive dir), or
/// - neither variable, and the cache sherpa-onnx-sys will use (`root`, see `prebuilt_root`)
///   holding `<stem>/lib` with the matching stamp: what `fetch-models.mjs --sherpa-libs` extracts
///   into `<target>/sherpa-onnx-prebuilt`, and exactly the folder sherpa-onnx-sys then links
///   without downloading.
///
/// Anything else, debug builds included, is refused.
pub fn check(
    file: &str,
    sha256: &str,
    lib_dir: Option<&Path>,
    archive_dir: Option<&Path>,
    caches: &[PathBuf],
    root: Option<&Path>,
) -> Result<(), String> {
    if let Some(lib) = lib_dir {
        return stamped(lib, file, sha256);
    }
    let Some(dir) = archive_dir else {
        let Some(root) = root else {
            return Err(format!(
                "sherpa-onnx would download its libraries unchecked; {HOW}"
            ));
        };
        let stem = file.strip_suffix(".tar.bz2").unwrap_or(file);
        return stamped(&root.join(stem).join("lib"), file, sha256);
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

const HOW: &str = "run `node scripts/fetch-models.mjs --sherpa-libs` (it extracts the pinned \
                   archive into <target>/sherpa-onnx-prebuilt); with a target folder not named \
                   `target`, set SHERPA_ONNX_LIB_DIR to the path it prints (see README, sherpa-onnx)";

/// `lib`'s parent holds the stamp our script writes after the archive matched `sha256`.
fn stamped(lib: &Path, file: &str, sha256: &str) -> Result<(), String> {
    let stamp = lib.parent().unwrap_or(lib).join(STAMP);
    let found =
        fs::read_to_string(&stamp).map_err(|e| format!("{}: {e}; {HOW}", stamp.display()))?;
    if found.trim() != sha256 {
        return Err(format!(
            "{}: libraries not from the pinned archive {file}; {HOW}",
            lib.display()
        ));
    }
    Ok(())
}
