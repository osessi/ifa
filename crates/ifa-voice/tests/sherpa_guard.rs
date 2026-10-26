//! The build guard that keeps unchecked sherpa-onnx downloads out of every build.
#[path = "../sherpa_guard.rs"]
mod sherpa_guard;

use sherpa_guard::{
    cache_roots, check, locked_version, pin_matches_version, prebuilt_root, sha256_hex,
    target_dir_usable, STAMP,
};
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
    let err = check(FILE, "00", None, None, &[], None).unwrap_err();
    assert!(err.contains("unchecked"), "{err}");
}

#[test]
fn pinned_archive_passes_and_tampered_archive_is_refused() {
    let dir = tempdir("a");
    let pin = archive(dir.path(), b"pinned");
    assert_eq!(check(FILE, &pin, None, Some(dir.path()), &[], None), Ok(()));
    fs::write(dir.path().join(FILE), b"tampered").unwrap();
    let err = check(FILE, &pin, None, Some(dir.path()), &[], None).unwrap_err();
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
    assert!(check(FILE, &pin, None, Some(dir.path()), &caches, None).is_err());
    fs::write(cache.join(FILE), b"downloaded").unwrap();
    assert!(check(FILE, &pin, None, Some(dir.path()), &caches, None).is_err());
    fs::write(cache.join(FILE), b"pinned").unwrap();
    assert_eq!(
        check(FILE, &pin, None, Some(dir.path()), &caches, None),
        Ok(())
    );
}

#[test]
fn lib_dir_needs_the_matching_stamp() {
    let dir = tempdir("c");
    let lib = dir.path().join("lib");
    fs::create_dir_all(&lib).unwrap();
    assert!(check(FILE, "abc", Some(&lib), None, &[], None).is_err());
    fs::write(dir.path().join(STAMP), "def\n").unwrap();
    assert!(check(FILE, "abc", Some(&lib), None, &[], None).is_err());
    fs::write(dir.path().join(STAMP), "abc\n").unwrap();
    assert_eq!(check(FILE, "abc", Some(&lib), None, &[], None), Ok(()));
}

#[test]
fn stamped_target_cache_passes_without_variables() {
    let dir = tempdir("d");
    let build = dir.path().join("target/debug/build");
    let root = prebuilt_root(&build, None).unwrap();
    assert_eq!(root, dir.path().join("target/sherpa-onnx-prebuilt"));
    let lib = root.join("sherpa-test-lib/lib");
    fs::create_dir_all(&lib).unwrap();
    // Extracted by sherpa-onnx-sys's own unchecked download: no stamp.
    let err = check(FILE, "abc", None, None, &[], Some(&root)).unwrap_err();
    assert!(err.contains("fetch-models.mjs --sherpa-libs"), "{err}");
    fs::write(root.join("sherpa-test-lib").join(STAMP), "abc\n").unwrap();
    assert_eq!(check(FILE, "abc", None, None, &[], Some(&root)), Ok(()));
}

#[test]
fn checked_cache_is_the_one_sherpa_links() {
    let dir = tempdir("e");
    // A stamped cache elsewhere proves nothing: CARGO_TARGET_DIR wins, as in sherpa-onnx-sys.
    let build = dir.path().join("target/debug/build");
    let elsewhere = dir.path().join("elsewhere");
    let root = prebuilt_root(&build, Some(&elsewhere)).unwrap();
    assert_eq!(root, elsewhere.join("sherpa-onnx-prebuilt"));
    let stamped = dir
        .path()
        .join("target/sherpa-onnx-prebuilt/sherpa-test-lib");
    fs::create_dir_all(stamped.join("lib")).unwrap();
    fs::write(stamped.join(STAMP), "abc\n").unwrap();
    assert!(check(FILE, "abc", None, None, &[], Some(&root)).is_err());
    // A target folder not named `target`: sherpa-onnx-sys falls back to its OUT_DIR, unknown here.
    assert_eq!(
        prebuilt_root(&dir.path().join("cache/debug/build"), None),
        None
    );
    assert!(check(FILE, "abc", None, None, &[stamped], None).is_err());
}

#[test]
fn pin_must_name_the_locked_sherpa_version() {
    let lock = "[[package]]\nname = \"sherpa-onnx\"\nversion = \"2.0.0\"\n\n[[package]]\nname = \"sherpa-onnx-sys\"\nversion = \"2.0.1\"\n";
    assert_eq!(
        locked_version(lock, "sherpa-onnx-sys").as_deref(),
        Some("2.0.1")
    );
    let pin = "sherpa-onnx-v2.0.0-osx-x64-static-lib.tar.bz2";
    assert!(pin_matches_version(pin, "2.0.1").is_err());
    assert_eq!(pin_matches_version(pin, "2.0.0"), Ok(()));
}

#[test]
fn relative_target_dir_is_refused_without_a_lib_dir() {
    use std::path::Path;
    let err = target_dir_usable(Some(Path::new("build/out")), None).unwrap_err();
    assert!(err.contains("absolute"), "{err}");
    assert!(target_dir_usable(
        Some(Path::new("build/out")),
        Some(Path::new("/opt/sherpa/lib"))
    )
    .is_ok());
    assert!(target_dir_usable(Some(Path::new("/abs/target")), None).is_ok());
    assert!(target_dir_usable(None, None).is_ok());
}
