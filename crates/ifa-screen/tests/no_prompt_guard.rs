//! Garde anti-invite : vérifie, par lecture du code source, qu'aucune API
//! capable d'afficher une invite d'autorisation macOS n'est atteignable hors
//! des fonctions `default_*()`, et que les tests qui touchent l'OS réel sont
//! isolés dans des fichiers `tests/owner_*.rs`, tous ignorés, et sans requête.
//!
//! Les chaînes recherchées sont construites par `concat!` : ce fichier ne
//! contient donc aucun des motifs qu'il cherche et se vérifie lui-même.

use std::fs;
use std::path::{Path, PathBuf};

/// API qui affichent une invite à coup sûr : seulement dans `src/macos/request.rs`.
/// Les trois premières y sont déjà appelées ; les suivantes (Surveillance des
/// entrées, envoi d'événements) y seront ajoutées si besoin.
const REQUEST_ONLY_APIS: &[&str] = &[
    concat!("CGRequest", "ScreenCaptureAccess"),
    concat!("kAXTrustedCheck", "OptionPrompt"),
    concat!("AXIsProcessTrusted", "WithOptions"),
    concat!("CGRequest", "PostEventAccess"),
    concat!("CGRequest", "ListenEventAccess"),
];

/// Partie de [`REQUEST_ONLY_APIS`] présente dans `src/macos/request.rs`.
const REQUESTED_APIS: usize = 3;

/// API qui peuvent afficher une invite au premier usage : seulement sous
/// `src/macos/`, module privé atteignable uniquement par les `default_*()`.
const FIRST_USE_PROMPT_APIS: &[&str] = &[
    concat!("CGDisplay", "CreateImage"),
    concat!("CGWindowList", "CreateImage"),
    concat!("SCShareable", "Content"),
    concat!("SCScreenshot", "Manager"),
    concat!("SC", "Stream"),
    concat!("CGEvent", "TapCreate"),
    concat!("tap", "_create"), // CGEvent::tap_create, tap_create_for_pid…
    concat!("tap", "_create_for_pid"),
    concat!("IOHID", "RequestAccess"),
    concat!("IOHID", "CheckAccess"),
    concat!("NSApple", "Script"),
    concat!("AEDetermine", "PermissionToAutomateTarget"),
];

const MACOS_PATH: &str = concat!("mac", "os::");
const DEFAULT_PREFIX: &str = concat!("default", "_");
const MAC_PREFIX: &str = concat!("M", "ac");
const REQUESTER: &str = concat!("Mac", "Requester");
const REQUEST_FILE: &str = "src/macos/request.rs";
const CFG_TEST: &str = concat!("#[cfg(", "test)]");

/// Appels interdits dans un test du propriétaire : ils peuvent afficher une invite.
const OWNER_FORBIDDEN: &[&str] = &[
    concat!("default", "_requester"),
    concat!(".req", "uest("),
    concat!(".open", "_settings("),
];

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn workspace_dir() -> PathBuf {
    crate_dir().join("../..").canonicalize().unwrap()
}

/// Fichiers `.rs` sous `dir`, hors dossiers de build et de dépendances.
fn rust_files(dir: &Path) -> Vec<PathBuf> {
    const SKIP: &[&str] = &["target", "node_modules", ".git", ".worktrees", "spikes"];
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d).unwrap_or_else(|e| panic!("{}: {e}", d.display())) {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy();
            if path.is_dir() {
                if !SKIP.contains(&name.as_ref()) {
                    stack.push(path);
                }
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

fn relative(path: &Path, base: &Path) -> String {
    path.strip_prefix(base)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

/// Source sans commentaires `//` (remplacés par des blancs : positions
/// conservées). Les API à invite, elles, sont cherchées sans ce filtre.
fn code_only(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| match line.find("//") {
            Some(i) => format!("{}{}", &line[..i], " ".repeat(line.len() - i)),
            None => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Identifiants commençant par `prefix` (au début d'un mot), avec leur position.
fn identifiers_with_prefix<'a>(text: &'a str, prefix: &str) -> Vec<(usize, &'a str)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    for (start, _) in text.match_indices(prefix) {
        if start > 0 && is_ident_byte(bytes[start - 1]) {
            continue;
        }
        let mut end = start + prefix.len();
        while end < bytes.len() && is_ident_byte(bytes[end]) {
            end += 1;
        }
        out.push((start, &text[start..end]));
    }
    out
}

/// Noms des fonctions `pub fn default_*` de `src/lib.rs`.
fn factory_names() -> Vec<String> {
    let lib = code_only(&crate_dir().join("src/lib.rs"));
    let def = format!("pub fn {DEFAULT_PREFIX}");
    let names: Vec<String> = lib
        .match_indices(&def)
        .map(|(i, _)| {
            let rest = &lib[i + "pub fn ".len()..];
            rest[..rest.find('(').unwrap()].to_string()
        })
        .collect();
    assert!(
        names.len() >= 2,
        "src/lib.rs doit définir les fonctions par défaut"
    );
    names
}

/// Corps de la fonction qui commence à `start`, accolades comprises.
fn body_at(text: &str, start: usize) -> std::ops::Range<usize> {
    let open = start + text[start..].find('{').unwrap();
    let mut depth = 0usize;
    for (i, c) in text[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return start..open + i + 1;
                }
            }
            _ => {}
        }
    }
    panic!("accolades déséquilibrées");
}

/// Plages des corps des fonctions `default_*` de `src/lib.rs`.
fn factory_bodies(lib: &str) -> Vec<std::ops::Range<usize>> {
    factory_names()
        .iter()
        .map(|name| body_at(lib, lib.find(&format!("pub fn {name}(")).unwrap()))
        .collect()
}

/// Texte des régions de test d'un fichier source (après chaque `#[cfg(test)]`,
/// l'élément suivant jusqu'à sa fin).
fn test_regions(text: &str) -> Vec<&str> {
    text.match_indices(CFG_TEST)
        .map(|(i, _)| {
            let after = i + CFG_TEST.len();
            match text[after..].find(['{', ';']) {
                Some(j) if text.as_bytes()[after + j] == b'{' => &text[body_at(text, after)],
                Some(j) => &text[after..after + j],
                None => &text[after..],
            }
        })
        .collect()
}

fn touches_os(text: &str) -> bool {
    let mac_type = identifiers_with_prefix(text, MAC_PREFIX)
        .iter()
        .any(|(_, id)| id.as_bytes().get(3).is_some_and(u8::is_ascii_uppercase));
    mac_type
        || text.contains(MACOS_PATH)
        || !identifiers_with_prefix(text, DEFAULT_PREFIX).is_empty()
}

#[test]
fn prompt_apis_only_in_request_rs() {
    let base = crate_dir();
    let mut offenders = Vec::new();
    for file in rust_files(&base.join("src")) {
        let rel = relative(&file, &base);
        let text = fs::read_to_string(&file).unwrap();
        for api in REQUEST_ONLY_APIS {
            if rel != REQUEST_FILE && text.contains(api) {
                offenders.push(format!("{rel} : {api}"));
            }
        }
        for api in FIRST_USE_PROMPT_APIS {
            if !rel.starts_with("src/macos/") && text.contains(api) {
                offenders.push(format!("{rel} : {api}"));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "API à invite mal placée : {offenders:?}"
    );

    // La garde n'a de sens que si les requêtes vivent bien dans request.rs.
    let request = fs::read_to_string(base.join(REQUEST_FILE)).expect("request.rs doit exister");
    for api in &REQUEST_ONLY_APIS[..REQUESTED_APIS] {
        assert!(request.contains(api), "{api} absent de request.rs");
    }
}

/// Le module macOS est privé et n'est nommé, hors de lui-même, que dans le
/// corps des fonctions `default_*()` : c'est le seul chemin vers l'OS réel.
#[test]
fn macos_module_reachable_only_via_defaults() {
    let base = crate_dir();
    let lib = code_only(&base.join("src/lib.rs"));
    assert!(
        !lib.contains(concat!("pub mod ", "macos"))
            && !lib.contains(concat!("pub(crate) mod ", "macos")),
        "le module macos doit rester privé à lib.rs"
    );
    let bodies = factory_bodies(&lib);
    for file in rust_files(&base.join("src")) {
        let rel = relative(&file, &base);
        if rel.starts_with("src/macos/") {
            continue;
        }
        let text = code_only(&file);
        for (i, _) in text.match_indices(MACOS_PATH) {
            let inside = rel == "src/lib.rs" && bodies.iter().any(|b| b.contains(&i));
            assert!(
                inside,
                "{rel} : {MACOS_PATH} hors des fonctions {DEFAULT_PREFIX}*()"
            );
        }
    }
}

/// Aucun appel aux fonctions `default_*()` de `src/lib.rs` dans `src/`
/// (seules leurs définitions), aucun test unitaire dans `src/macos/`.
#[test]
fn no_default_calls_or_os_unit_tests_in_src() {
    let base = crate_dir();
    let names = factory_names();
    for file in rust_files(&base.join("src")) {
        let rel = relative(&file, &base);
        let text = code_only(&file);
        for name in &names {
            for (i, id) in identifiers_with_prefix(&text, name) {
                if id != name {
                    continue;
                }
                let is_definition = rel == "src/lib.rs" && text[..i].ends_with("pub fn ");
                assert!(is_definition, "{rel} : {id} utilisé hors de sa définition");
            }
        }
        if rel.starts_with("src/macos/") {
            let found = test_attributes(&text);
            assert!(
                found.is_empty(),
                "{rel} : pas de test dans src/macos/ (tests/owner_*.rs) : {found:?}"
            );
        }
        for region in test_regions(&text) {
            assert!(
                !touches_os(region),
                "{rel} : un test unitaire touche l'OS réel"
            );
        }
    }
}

/// Dans tout le dépôt, le code de test qui nomme une fonction `default_*()`
/// d'ifa-screen vit dans un fichier `owner_*.rs`.
#[test]
fn workspace_tests_do_not_use_defaults() {
    let names = factory_names();
    let ws = workspace_dir();
    let own_tests = crate_dir().join("tests");
    for file in rust_files(&ws) {
        if file.starts_with(&own_tests) {
            continue; // couvert par os_code_only_in_owner_tests
        }
        let rel = relative(&file, &ws);
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        if name.starts_with("owner_") {
            continue;
        }
        let text = code_only(&file);
        let in_tests_dir = file.components().any(|c| c.as_os_str() == "tests");
        let regions: Vec<&str> = if in_tests_dir {
            vec![text.as_str()]
        } else {
            test_regions(&text)
        };
        for region in regions {
            for n in &names {
                let used = identifiers_with_prefix(region, n)
                    .iter()
                    .any(|(_, id)| id == n);
                assert!(
                    !used,
                    "{rel} : un test appelle {n}() hors d'un fichier owner_*.rs"
                );
            }
        }
    }
}

/// Blocs d'attributs `#[...]` consécutifs (commentaires et blancs ignorés).
fn attribute_blocks(text: &str) -> Vec<Vec<String>> {
    let bytes = text.as_bytes();
    let mut blocks = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &text[i..];
        if bytes[i].is_ascii_whitespace() {
            i += 1;
        } else if rest.starts_with("//") {
            i += rest.find('\n').unwrap_or(rest.len());
        } else if rest.starts_with("#[") || rest.starts_with("#![") {
            let mut depth = 0usize;
            let mut end = i;
            for (j, c) in rest.char_indices() {
                match c {
                    '[' => depth += 1,
                    ']' => {
                        depth -= 1;
                        if depth == 0 {
                            end = i + j + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            current.push(text[i..end].to_string());
            i = end;
        } else {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
            i += rest.chars().next().unwrap().len_utf8();
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    blocks
}

/// Vrai pour `#[test]`, `#[tokio::test(...)]`, `#[test_case(...)]`, `#[rstest]`…
fn is_test_attribute(attr: &str) -> bool {
    let inner = attr.trim_start_matches("#[");
    let path: String = inner
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':')
        .collect();
    path == "test" || path.ends_with("::test") || path.starts_with("test_case") || path == "rstest"
}

/// Vrai pour un `cfg` ou `cfg_attr` dont le prédicat nomme `test`, même
/// composé : `cfg(all(test, …))`, `cfg(any(…, test))`, `cfg_attr(test, …)`.
fn is_test_cfg(attr: &str) -> bool {
    let attr = attr.replacen("#![", "#[", 1);
    let inner = attr.trim_start_matches("#[");
    let Some(args) = inner
        .strip_prefix("cfg_attr(")
        .or_else(|| inner.strip_prefix("cfg("))
    else {
        return false;
    };
    // Mots du prédicat, hors chaînes (`feature = "test"` ne compte pas).
    let mut in_str = false;
    let mut word = String::new();
    for c in args.chars() {
        if c == '"' {
            in_str = !in_str;
        }
        if !in_str && (c.is_alphanumeric() || c == '_') {
            word.push(c);
        } else {
            if word == "test" {
                return true;
            }
            word.clear();
        }
    }
    false
}

/// Attributs de test d'un fichier : `#[test]` et variantes, `cfg(test)` et
/// variantes (attributs internes `#![...]` compris).
fn test_attributes(text: &str) -> Vec<String> {
    attribute_blocks(text)
        .into_iter()
        .flatten()
        .filter(|a| is_test_attribute(&a.replacen("#![", "#[", 1)) || is_test_cfg(a))
        .collect()
}

#[test]
fn os_code_only_in_owner_tests() {
    for file in rust_files(&crate_dir().join("tests")) {
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        let text = code_only(&file);
        if !touches_os(&text) {
            continue;
        }
        assert!(
            name.starts_with("owner_"),
            "{name} touche l'OS réel mais ne s'appelle pas owner_*.rs"
        );
        for block in attribute_blocks(&text) {
            if block.iter().any(|a| is_test_attribute(a)) {
                assert!(
                    block.iter().any(|a| a.starts_with("#[ignore")),
                    "{name} : test sans #[ignore] ({})",
                    block.join(" ")
                );
            }
        }
        for call in OWNER_FORBIDDEN {
            assert!(
                !text.contains(call),
                "{name} : {call} peut afficher une invite, interdit dans un test"
            );
        }
    }
}

#[test]
fn request_not_used_outside_requester() {
    let base = crate_dir();
    let lib = code_only(&base.join("src/lib.rs"));
    let requester_fn = format!("pub fn {DEFAULT_PREFIX}requester(");
    let body = body_at(
        &lib,
        lib.find(&requester_fn)
            .expect("fonction de requête par défaut absente"),
    );
    for file in rust_files(&base.join("src")) {
        let rel = relative(&file, &base);
        if rel == REQUEST_FILE {
            continue;
        }
        let text = code_only(&file);
        for (i, _) in text.match_indices(REQUESTER) {
            assert!(
                rel == "src/lib.rs" && body.contains(&i),
                "{rel} : {REQUESTER} cité hors de {DEFAULT_PREFIX}requester()"
            );
        }
    }

    // Un champ privé interdit de construire le type par littéral hors de
    // request.rs : seul son constructeur, appelé par default_requester(), le peut.
    let request = fs::read_to_string(base.join(REQUEST_FILE)).unwrap();
    assert!(
        request.contains("_private: ()"),
        "{REQUESTER} doit porter un champ privé `_private: ()`"
    );
}

#[test]
fn guard_helpers_detect_violations() {
    // Détection des attributs de test, y compris sur une seule ligne.
    let blocks = attribute_blocks("#[test] fn a() {}\n#[tokio::test]\n#[ignore]\nasync fn b() {}");
    assert_eq!(blocks.len(), 2);
    assert!(!blocks[0].iter().any(|a| a.starts_with("#[ignore")));
    assert!(blocks[1].iter().any(|a| is_test_attribute(a)));
    assert!(is_test_attribute("#[test_case(1)]"));
    assert!(!is_test_attribute("#[testing]"));
    // Marqueurs : un type Mac*, pas le mot « macOS » ni « Machine ».
    assert!(touches_os(&format!("let p = {MAC_PREFIX}Permissions;")));
    assert!(!touches_os("// sur macOS, la Machine"));
    assert!(touches_os(&format!("{DEFAULT_PREFIX}permissions()")));
    // Régions de test.
    let src = format!("fn a() {{}}\n{CFG_TEST}\nmod tests {{ fn b() {{ {DEFAULT_PREFIX}x(); }} }}");
    assert_eq!(test_regions(&src).len(), 1);
    assert!(touches_os(test_regions(&src)[0]));
    // Attributs de test interdits dans src/macos/ : #[test] nu, cfg composés,
    // attributs internes, cfg_attr.
    let cfg = concat!("#[c", "fg(");
    for attr in [
        "#[test]".to_string(),
        format!("{cfg}all(test, feature = \"x\"))]"),
        format!("{cfg}any(unix, test))]"),
        concat!("#![c", "fg(test)]").to_string(),
        concat!("#[c", "fg_attr(test, derive(Debug))]").to_string(),
    ] {
        assert_eq!(
            test_attributes(&format!("{attr}\nfn a() {{}}")),
            vec![attr.clone()],
            "{attr} non détecté"
        );
    }
    assert!(test_attributes(&format!("{cfg}target_os = \"macos\")]\nfn a() {{}}")).is_empty());
    assert!(test_attributes(&format!("{cfg}feature = \"testing\")]\nfn a() {{}}")).is_empty());
}
