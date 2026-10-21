//! Permission prompts come only from `src/macos/request.rs` (called from a settings button).

use std::path::{Path, PathBuf};

const PROMPTING: &[&str] = &[
    "requestFullAccessToEvents",
    "requestAccessToEntityType",
    "CGRequestScreenCaptureAccess",
    "kAXTrustedCheckOptionPrompt",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn no_prompt_guard() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let allowed = src.join("macos").join("request.rs");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    assert!(files.contains(&allowed));
    for file in files.iter().filter(|f| **f != allowed) {
        let text = std::fs::read_to_string(file).unwrap();
        for id in PROMPTING {
            assert!(
                !text.contains(id),
                "{id} outside macos/request.rs: {}",
                file.display()
            );
        }
    }
}
