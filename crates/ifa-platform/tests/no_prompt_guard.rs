//! Permission prompts come only from `src/macos/request.rs` (called from a settings button).

use std::path::{Path, PathBuf};

const PROMPTING: &[&str] = &[
    "requestFullAccessToEvents",
    "requestAccessToEntityType",
    "CGRequestScreenCaptureAccess",
    "kAXTrustedCheckOptionPrompt",
    "probe_folder_access",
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

/// The folder probe (it may show the Files & Folders prompt) runs only from the core's
/// `folder_pick` command, right after the owner's pick; the watcher never lists a folder.
#[test]
fn folder_probe_only_from_folder_pick() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let desktop = root.join("../../apps/desktop/src-tauri/src");
    let mut files = Vec::new();
    rust_files(&desktop, &mut files);
    let mut uses = 0;
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        for (i, _) in text.match_indices("probe_folder_access") {
            let fn_start = text[..i].rfind("fn ").expect("inside a function");
            let name: String = text[fn_start + 3..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            assert_eq!(
                name,
                "folder_pick",
                "probe_folder_access in {}",
                file.display()
            );
            uses += 1;
        }
    }
    assert_eq!(uses, 1, "one call, from folder_pick");
    for file in ["src/folders.rs", "src/macos/folders.rs"] {
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        assert!(!text.contains("read_dir"), "{file} lists a folder");
    }
}
