//! The build guard that keeps unchecked sherpa-onnx downloads out of every build.
#[path = "../sherpa_guard.rs"]
mod sherpa_guard;

use sherpa_guard::{cache_roots, check, sha256_hex, STAMP};
use std::fs;

const FILE: &str = "sherpa-test-lib.tar.bz2";

/// A fresh empty folder per test (no tempfile dependency in this crate).
struct TempDir(std::path::PathBuf);
impl TempDir {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn tempdir(name: &str) -> TempDir {
    let p = std::env::temp_dir().join(format!("ifa-sherpa-guard-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    TempDir(p)
}

fn archive(dir: &std::path::Path, bytes: &[u8]) -> String {
    fs::write(dir.join(FILE), bytes).unwrap();
    sha256_hex(&dir.join(FILE)).unwrap()
}

#[test]
fn no_lib_dir_and_no_archive_is_refused() {
    let err = check(FILE, "00", None, None, &[]).unwrap_err();
    assert!(err.contains("unchecked"), "{err}");
}

#[test]
fn pinned_archive_passes_and_tampered_archive_is_refused() {
    let dir = tempdir("a");
    let pin = archive(dir.path(), b"pinned");
    assert_eq!(check(FILE, &pin, None, Some(dir.path()), &[]), Ok(()));
    fs::write(dir.path().join(FILE), b"tampered").unwrap();
    let err = check(FILE, &pin, None, Some(dir.path()), &[]).unwrap_err();
    assert!(err.contains("differs from its pin"), "{err}");
}

#[test]
fn stale_prebuilt_cache_is_refused() {
    let dir = tempdir("b");
    let pin = archive(dir.path(), b"pinned");
    let build = dir.path().join("debug/build");
    let cache = build.join("sherpa-onnx-sys-abc/out/sherpa-onnx-prebuilt");
    fs::create_dir_all(&cache).unwrap();
    let caches = cache_roots(&build, None);
    assert_eq!(caches, vec![cache.clone()]);
    // A cache without the archive (or with another one) came from an unchecked download.
    assert!(check(FILE, &pin, None, Some(dir.path()), &caches).is_err());
    fs::write(cache.join(FILE), b"downloaded").unwrap();
    assert!(check(FILE, &pin, None, Some(dir.path()), &caches).is_err());
    fs::write(cache.join(FILE), b"pinned").unwrap();
    assert_eq!(check(FILE, &pin, None, Some(dir.path()), &caches), Ok(()));
}

#[test]
fn lib_dir_needs_the_matching_stamp() {
    let dir = tempdir("c");
    let lib = dir.path().join("lib");
    fs::create_dir_all(&lib).unwrap();
    assert!(check(FILE, "abc", Some(&lib), None, &[]).is_err());
    fs::write(dir.path().join(STAMP), "def\n").unwrap();
    assert!(check(FILE, "abc", Some(&lib), None, &[]).is_err());
    fs::write(dir.path().join(STAMP), "abc\n").unwrap();
    assert_eq!(check(FILE, "abc", Some(&lib), None, &[]), Ok(()));
}

#[test]
fn stamped_target_cache_passes_without_variables() {
    let dir = tempdir("d");
    let cache = dir.path().join("target/sherpa-onnx-prebuilt");
    let lib = cache.join("sherpa-test-lib/lib");
    fs::create_dir_all(&lib).unwrap();
    let caches = cache_roots(&dir.path().join("target/debug/build"), None);
    assert_eq!(caches, vec![cache.clone()]);
    // Extracted by sherpa-onnx-sys's own unchecked download: no stamp.
    let err = check(FILE, "abc", None, None, &caches).unwrap_err();
    assert!(err.contains("fetch-models.mjs --sherpa-libs"), "{err}");
    fs::write(cache.join("sherpa-test-lib").join(STAMP), "abc\n").unwrap();
    assert_eq!(check(FILE, "abc", None, None, &caches), Ok(()));
    // Another cache sherpa-onnx-sys could use instead must be stamped too.
    let other = dir.path().join("other/sherpa-onnx-prebuilt");
    fs::create_dir_all(&other).unwrap();
    assert!(check(FILE, "abc", None, None, &[cache, other]).is_err());
}
