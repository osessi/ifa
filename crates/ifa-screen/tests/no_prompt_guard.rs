//! Garde anti-invite : vérifie, par lecture du code source, qu'aucune API
//! capable d'afficher une invite d'autorisation macOS n'est appelée hors de
//! `src/macos/request.rs`, et que les tests qui touchent l'OS réel sont isolés
//! dans des fichiers `tests/owner_*.rs`, tous `#[ignore]`.

use std::fs;
use std::path::{Path, PathBuf};

/// API qui peuvent afficher une invite d'autorisation.
const PROMPT_APIS: &[&str] = &[
    "CGRequestScreenCaptureAccess",
    "kAXTrustedCheckOptionPrompt",
    "AXIsProcessTrustedWithOptions",
];

/// Marqueurs de code propre à l'OS réel dans un test.
const OS_MARKERS: &[&str] = &["macos::", "default_", "Mac"];

const REQUESTER: &str = "MacRequester";

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d).unwrap_or_else(|e| panic!("{}: {e}", d.display())) {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

fn relative(path: &Path) -> String {
    path.strip_prefix(crate_dir())
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

#[test]
fn prompt_apis_only_in_request_rs() {
    let src = crate_dir().join("src");
    let mut offenders = Vec::new();
    for file in rust_files(&src) {
        let rel = relative(&file);
        if rel == "src/macos/request.rs" {
            continue;
        }
        let text = fs::read_to_string(&file).unwrap();
        for api in PROMPT_APIS {
            if text.contains(api) {
                offenders.push(format!("{rel} : {api}"));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "API à invite hors de src/macos/request.rs : {offenders:?}"
    );

    // La garde n'a de sens que si les requêtes vivent bien dans request.rs.
    let request = fs::read_to_string(src.join("macos/request.rs"))
        .expect("src/macos/request.rs doit exister");
    for api in PROMPT_APIS {
        assert!(request.contains(api), "{api} absent de request.rs");
    }
}

#[test]
fn os_code_only_in_owner_tests() {
    let tests = crate_dir().join("tests");
    let this_file = Path::new(file!()).file_name().unwrap();
    for file in rust_files(&tests) {
        let name = file.file_name().unwrap();
        if name == this_file {
            // Ce fichier cite les marqueurs pour les chercher.
            continue;
        }
        let text = fs::read_to_string(&file).unwrap();
        let touches_os = OS_MARKERS.iter().any(|m| text.contains(m));
        if !touches_os {
            continue;
        }
        let name = name.to_string_lossy();
        assert!(
            name.starts_with("owner_"),
            "{name} touche l'OS réel mais ne s'appelle pas owner_*.rs"
        );
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        for (i, line) in lines.iter().enumerate() {
            if *line != "#[test]" {
                continue;
            }
            let next = lines[i + 1..].iter().find(|l| !l.is_empty());
            assert!(
                next.is_some_and(|l| l.starts_with("#[ignore")),
                "{name}, ligne {} : #[test] sans #[ignore] juste après",
                i + 1
            );
        }
    }
}

#[test]
fn request_not_used_outside_requester() {
    let src = crate_dir().join("src");
    for file in rust_files(&src) {
        let rel = relative(&file);
        if rel == "src/macos/request.rs" {
            continue;
        }
        let text = fs::read_to_string(&file).unwrap();
        if !text.contains(REQUESTER) {
            continue;
        }
        assert_eq!(rel, "src/lib.rs", "{REQUESTER} cité dans {rel}");
        let body = function_body(&text, "fn default_requester(")
            .expect("src/lib.rs doit définir default_requester()");
        let outside = text.matches(REQUESTER).count() - body.matches(REQUESTER).count();
        assert_eq!(
            outside, 0,
            "{REQUESTER} cité dans src/lib.rs hors de default_requester()"
        );
    }

    // Un champ privé interdit de construire le type par littéral hors de
    // request.rs : seul son constructeur, appelé par default_requester(), le peut.
    let request = fs::read_to_string(src.join("macos/request.rs")).unwrap();
    assert!(
        request.contains("_private: ()"),
        "{REQUESTER} doit porter un champ privé `_private: ()`"
    );
}

/// Rend le texte de la fonction qui commence à `signature`, accolades comprises.
fn function_body<'a>(text: &'a str, signature: &str) -> Option<&'a str> {
    let start = text.find(signature)?;
    let open = start + text[start..].find('{')?;
    let mut depth = 0usize;
    for (i, c) in text[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..=open + i]);
                }
            }
            _ => {}
        }
    }
    None
}
