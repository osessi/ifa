//! Garde anti-invite : vérifie, par lecture du code source, qu'aucune API
//! capable d'afficher une invite d'autorisation macOS n'est atteignable hors
//! des fonctions `default_*()`, et que les tests qui touchent l'OS réel sont
//! isolés dans des fichiers `tests/owner_*.rs`, tous ignorés, et sans requête.
//!
//! Les chaînes recherchées sont construites par `concat!` : ce fichier ne
//! contient donc aucun des motifs qu'il cherche et se vérifie lui-même.

use std::fs;
use std::path::{Path, PathBuf};

/// API qui affichent une invite à coup sûr, déjà appelées par
/// `src/macos/request.rs` : seulement là, et bien présentes.
const REQUESTED_APIS: &[&str] = &[
    concat!("CGRequest", "ScreenCaptureAccess"),
    concat!("kAXTrustedCheck", "OptionPrompt"),
    concat!("AXIsProcessTrusted", "WithOptions"),
];

/// API qui affichent une invite à coup sûr, pas encore appelées (Surveillance
/// des entrées, envoi d'événements) : seulement dans `src/macos/request.rs`
/// si on les ajoute.
const FUTURE_REQUEST_APIS: &[&str] = &[
    concat!("CGRequest", "PostEventAccess"),
    concat!("CGRequest", "ListenEventAccess"),
];

/// Toutes les API réservées à `src/macos/request.rs`.
fn request_only_apis() -> impl Iterator<Item = &'static str> {
    REQUESTED_APIS.iter().chain(FUTURE_REQUEST_APIS).copied()
}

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

/// API qui envoient des événements (invite d'Accessibilité au premier
/// usage) ou déplacent le pointeur : seulement dans `src/macos/events.rs`,
/// où l'envoi vérifie l'autorisation et marque chaque événement.
const EVENT_POST_APIS: &[&str] = &[
    concat!("CGEvent", "Post"), // CGEventPost, CGEventPostToPid, CGEventPostToPSN
    concat!("CGEvent::", "post"),
    concat!("post", "_to_pid"),
    concat!("post", "_to_psn"),
    concat!("CGPost", "KeyboardEvent"),
    concat!("CGPost", "MouseEvent"),
    concat!("CGPost", "ScrollWheelEvent"),
    concat!("CGWarp", "MouseCursorPosition"),
    concat!("warp", "_mouse_cursor_position"),
];
const EVENTS_FILE: &str = "src/macos/events.rs";

/// API that open an address (or a file, or another app's custom scheme): only in
/// `src/macos/open.rs`, reached through `ScreenSession::open_url` after its https check,
/// and in `src/macos/request.rs` (System Settings, on the owner's click).
const OPEN_URL_APIS: &[&str] = &[
    concat!("open", "URL"),
    concat!("NSWorkspace", "OpenConfiguration"),
];
const OPEN_FILES: &[&str] = &["src/macos/open.rs", REQUEST_FILE];

const MACOS_PATH: &str = concat!("mac", "os::");
const MACOS_MODULE: &str = concat!("mac", "os");
const DEFAULT_PREFIX: &str = concat!("default", "_");
const MAC_PREFIX: &str = concat!("M", "ac");
const REQUESTER: &str = concat!("Mac", "Requester");
const REQUEST_FILE: &str = "src/macos/request.rs";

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

/// Lexical class of one byte of Rust source.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lex {
    Code,
    Literal,
    Comment,
}

/// Minimal Rust lexer, byte by byte: `//` and (nested) `/* */` comments,
/// `"…"`, `b"…"`, `c"…"` strings with escapes, raw strings `r#"…"#` (and
/// `br`, `cr`), char literals `'x'`, `'\n'`, `b'x'`, told apart from
/// lifetimes `'a`. A literal's delimiters belong to the literal.
fn lex(text: &str) -> Vec<Lex> {
    let b = text.as_bytes();
    let n = b.len();
    let mut kinds = vec![Lex::Code; n];
    let mut i = 0;
    let ident_before = |i: usize| i > 0 && is_ident_byte(b[i - 1]);
    while i < n {
        let start = i;
        let kind;
        if b[i..].starts_with(b"//") {
            i += text[i..].find('\n').unwrap_or(n - i);
            kind = Lex::Comment;
        } else if b[i..].starts_with(b"/*") {
            let mut depth = 0usize;
            while i < n {
                if b[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if b[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            kind = Lex::Comment;
        } else if let Some(len) = (!ident_before(i))
            .then(|| raw_string_len(&b[i..]))
            .flatten()
        {
            i += len;
            kind = Lex::Literal;
        } else if b[i] == b'"'
            || (!ident_before(i) && matches!(b[i], b'b' | b'c') && b.get(i + 1) == Some(&b'"'))
        {
            i += if b[i] == b'"' { 1 } else { 2 };
            while i < n && b[i] != b'"' {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            i = (i + 1).min(n);
            kind = Lex::Literal;
        } else if b[i] == b'\''
            || (!ident_before(i) && b[i] == b'b' && b.get(i + 1) == Some(&b'\''))
        {
            let quote = if b[i] == b'\'' { i } else { i + 1 };
            match char_literal_len(&text[quote..]) {
                Some(len) => {
                    i = quote + len;
                    kind = Lex::Literal;
                }
                None => {
                    // Lifetime or label: plain code.
                    i = quote + 1;
                    kind = Lex::Code;
                }
            }
        } else {
            i += 1;
            kind = Lex::Code;
        }
        let end = i.min(n);
        kinds[start..end].fill(kind);
        i = end;
    }
    kinds
}

/// Length of the raw string (`r"…"`, `r#"…"#`, `br…`, `cr…`) at the start of
/// `rest`, or `None` (a raw identifier `r#name` is not one).
fn raw_string_len(rest: &[u8]) -> Option<usize> {
    let mut i = match rest {
        [b'b' | b'c', b'r', ..] => 2,
        [b'r', ..] => 1,
        _ => return None,
    };
    let hashes = rest[i..].iter().take_while(|&&c| c == b'#').count();
    i += hashes;
    if rest.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    let mut close = vec![b'"'];
    close.extend(std::iter::repeat_n(b'#', hashes));
    while i < rest.len() {
        if rest[i..].starts_with(&close) {
            return Some(i + close.len());
        }
        i += 1;
    }
    Some(rest.len())
}

/// Length of the char literal starting with `'` at the start of `rest`
/// (`'x'`, `'\''`, `'\u{7FFF}'`…), or `None` for a lifetime.
fn char_literal_len(rest: &str) -> Option<usize> {
    let mut chars = rest.char_indices().skip(1);
    let (_, first) = chars.next()?;
    if first == '\\' {
        let close = rest.get(3..)?.find('\'')? + 3;
        // Short escape or `\u{…}`: never spans a newline.
        return (!rest[..close].contains('\n')).then_some(close + 1);
    }
    let (j, second) = chars.next()?;
    (second == '\'' && first != '\'').then_some(j + 1)
}

/// `text` with every byte of class `blank` turned into a space (newlines
/// kept): offsets and lines unchanged, still valid UTF-8.
fn blank_out(text: &str, blank: Lex) -> String {
    let kinds = lex(text);
    let bytes: Vec<u8> = text
        .bytes()
        .zip(&kinds)
        .map(|(c, k)| if *k == blank && c != b'\n' { b' ' } else { c })
        .collect();
    String::from_utf8(bytes).unwrap()
}

/// Source with comments (`//`, `/* */`) blanked out (offsets kept) and
/// literals intact. Prompting APIs are searched without this filter.
fn code_only(path: &Path) -> String {
    blank_out(&fs::read_to_string(path).unwrap(), Lex::Comment)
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

/// Body of the item starting at `start`, braces included. Braces inside
/// literals and comments do not count.
fn body_at(text: &str, start: usize) -> std::ops::Range<usize> {
    body_at_lexed(text, &lex(text), start)
}

/// [`body_at`] with the lexical classes of `text` already computed.
fn body_at_lexed(text: &str, kinds: &[Lex], start: usize) -> std::ops::Range<usize> {
    let code = |i: usize| kinds[i] == Lex::Code;
    let open = (start..text.len())
        .find(|&i| code(i) && text.as_bytes()[i] == b'{')
        .expect("no body");
    let mut depth = 0usize;
    for (i, c) in text.bytes().enumerate().skip(open) {
        if !code(i) {
            continue;
        }
        match c {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return start..i + 1;
                }
            }
            _ => {}
        }
    }
    panic!("unbalanced braces");
}

/// Plages des corps des fonctions `default_*` de `src/lib.rs`.
fn factory_bodies(lib: &str) -> Vec<std::ops::Range<usize>> {
    factory_names()
        .iter()
        .map(|name| body_at(lib, lib.find(&format!("pub fn {name}(")).unwrap()))
        .collect()
}

/// Texte des régions de test d'un fichier source : après chaque bloc
/// d'attributs de test (même détecteur que [`test_attributes`] : `#[test]`
/// et variantes, `cfg(test)` composé, blancs tolérés), l'élément suivant
/// jusqu'à sa fin ; après un attribut interne (`#![cfg(test)]`), tout le reste
/// du fichier.
fn test_regions(text: &str) -> Vec<&str> {
    let kinds = lex(text);
    attribute_blocks(text)
        .into_iter()
        .filter(|b| b.attrs.iter().any(|a| is_test_any(a)))
        .map(|b| {
            if b.attrs
                .iter()
                .any(|a| a.starts_with("#!") && is_test_any(a))
            {
                return &text[b.start..];
            }
            let after = b.end;
            let next = (after..text.len())
                .find(|&i| kinds[i] == Lex::Code && matches!(text.as_bytes()[i], b'{' | b';'));
            match next {
                Some(j) if text.as_bytes()[j] == b'{' => &text[body_at_lexed(text, &kinds, after)],
                Some(j) => &text[after..j],
                None => &text[after..],
            }
        })
        .collect()
}

/// Vrai si `text` renomme le module macOS (`macos as x`) : un alias
/// échapperait à la recherche des chemins `macos::`.
fn aliases_macos(text: &str) -> bool {
    identifiers_with_prefix(text, MACOS_MODULE)
        .into_iter()
        .filter(|(_, id)| *id == MACOS_MODULE)
        .any(|(i, _)| {
            let rest = text[i + MACOS_MODULE.len()..].trim_start();
            rest.starts_with("as") && !rest.as_bytes().get(2).copied().is_some_and(is_ident_byte)
        })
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
        for api in request_only_apis() {
            if rel != REQUEST_FILE && text.contains(api) {
                offenders.push(format!("{rel} : {api}"));
            }
        }
        for api in FIRST_USE_PROMPT_APIS {
            if !rel.starts_with("src/macos/") && text.contains(api) {
                offenders.push(format!("{rel} : {api}"));
            }
        }
        for api in EVENT_POST_APIS {
            if rel != EVENTS_FILE && text.contains(api) {
                offenders.push(format!("{rel} : {api}"));
            }
        }
        for api in OPEN_URL_APIS {
            if !OPEN_FILES.contains(&rel.as_str()) && text.contains(api) {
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
    for api in REQUESTED_APIS {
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
        assert!(
            !aliases_macos(&text),
            "{rel} : alias du module {MACOS_MODULE} interdit"
        );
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

/// Bloc d'attributs `#[...]` / `#![...]` consécutifs : leurs textes, le
/// début du premier et la fin du dernier.
struct AttrBlock {
    attrs: Vec<String>,
    start: usize,
    end: usize,
}

/// Longueur de l'attribut qui commence en tête de `rest` (`#`, `!` éventuel,
/// blancs, puis `[...]` équilibré hors chaînes), ou `None`.
fn attribute_len(rest: &str) -> Option<usize> {
    let after_hash = rest.strip_prefix('#')?;
    let after_bang = after_hash.strip_prefix('!').unwrap_or(after_hash);
    let open = rest.len() - after_bang.trim_start().len();
    if !rest[open..].starts_with('[') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (j, c) in rest[open..].char_indices() {
        if in_str {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + j + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// Blocs d'attributs consécutifs (commentaires et blancs ignorés).
fn attribute_blocks(text: &str) -> Vec<AttrBlock> {
    let bytes = text.as_bytes();
    let kinds = lex(text);
    let mut blocks = Vec::new();
    let mut current: Option<AttrBlock> = None;
    let mut i = 0;
    while i < bytes.len() {
        let rest = &text[i..];
        if bytes[i].is_ascii_whitespace() || kinds[i] == Lex::Comment {
            i += 1;
        } else if kinds[i] == Lex::Literal {
            // A literal ends a block; its text is never an attribute.
            blocks.extend(current.take());
            while i < bytes.len() && kinds[i] == Lex::Literal {
                i += 1;
            }
        } else if let Some(len) = attribute_len(rest) {
            let block = current.get_or_insert(AttrBlock {
                attrs: Vec::new(),
                start: i,
                end: i,
            });
            block.attrs.push(rest[..len].to_string());
            block.end = i + len;
            i += len;
        } else {
            blocks.extend(current.take());
            i += rest.chars().next().unwrap().len_utf8();
        }
    }
    blocks.extend(current);
    blocks
}

/// Attribut sans blancs hors chaînes, et sous la forme `#[...]` (un attribut
/// interne `#![...]` devient `#[...]`).
fn compact(attr: &str) -> String {
    let mut out = String::with_capacity(attr.len());
    let mut in_str = false;
    for c in attr.chars() {
        if c == '"' {
            in_str = !in_str;
        }
        if in_str || !c.is_whitespace() {
            out.push(c);
        }
    }
    out.replacen("#![", "#[", 1)
}

/// Chemin de l'attribut : `test`, `tokio::test`, `cfg`, `ignore`…
fn attribute_path(attr: &str) -> String {
    compact(attr)
        .trim_start_matches("#[")
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':')
        .collect()
}

/// Vrai pour `#[test]`, `#[tokio::test(...)]`, `#[test_case(...)]`, `#[rstest]`…
fn is_test_attribute(attr: &str) -> bool {
    let path = attribute_path(attr);
    path == "test" || path.ends_with("::test") || path.starts_with("test_case") || path == "rstest"
}

/// Vrai pour `#[ignore]` et `#[ignore = "…"]`, blancs tolérés.
fn is_ignore_attribute(attr: &str) -> bool {
    attribute_path(attr) == "ignore"
}

/// Vrai pour un `cfg` ou `cfg_attr` dont le prédicat nomme `test`, même
/// composé : `cfg(all(test, …))`, `cfg(any(…, test))`, `cfg_attr(test, …)`.
fn is_test_cfg(attr: &str) -> bool {
    let attr = compact(attr);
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

/// Attribut de test ou `cfg` de test.
fn is_test_any(attr: &str) -> bool {
    is_test_attribute(attr) || is_test_cfg(attr)
}

/// Attributs de test d'un fichier : `#[test]` et variantes, `cfg(test)` et
/// variantes (attributs internes `#![...]` compris).
fn test_attributes(text: &str) -> Vec<String> {
    attribute_blocks(text)
        .into_iter()
        .flat_map(|b| b.attrs)
        .filter(|a| is_test_any(a))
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
            if block.attrs.iter().any(|a| is_test_attribute(a)) {
                assert!(
                    block.attrs.iter().any(|a| is_ignore_attribute(a)),
                    "{name} : test sans #[ignore] ({})",
                    block.attrs.join(" ")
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
    assert!(!blocks[0].attrs.iter().any(|a| is_ignore_attribute(a)));
    assert!(blocks[1].attrs.iter().any(|a| is_test_attribute(a)));
    assert!(blocks[1].attrs.iter().any(|a| is_ignore_attribute(a)));
    assert!(is_test_attribute("#[test_case(1)]"));
    assert!(!is_test_attribute("#[testing]"));
    // Marqueurs : un type Mac*, pas le mot « macOS » ni « Machine ».
    assert!(touches_os(&format!("let p = {MAC_PREFIX}Permissions;")));
    assert!(!touches_os("// sur macOS, la Machine"));
    assert!(touches_os(&format!("{DEFAULT_PREFIX}permissions()")));
    // Régions de test.
    let cfg_test = concat!("#[c", "fg(test)]");
    let src = format!("fn a() {{}}\n{cfg_test}\nmod tests {{ fn b() {{ {DEFAULT_PREFIX}x(); }} }}");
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

    // Blancs tolérés dans les attributs (`# [ cfg ( test ) ]` est valide).
    for attr in [
        concat!("#[c", "fg (test)]"),
        concat!("#[ c", "fg( test ) ]"),
        concat!("# [c", "fg(test)]"),
        concat!("#[c", "fg_attr (test, derive(Debug))]"),
        "#[ test ]",
        "# [test]",
    ] {
        assert_eq!(
            test_attributes(&format!("{attr}\nfn a() {{}}")),
            vec![attr.to_string()],
            "{attr} non détecté"
        );
    }
    assert!(is_ignore_attribute("#[ ignore = \"x\" ]"));
    assert!(is_ignore_attribute("# [ignore]"));
    assert!(!is_ignore_attribute("#[ignored_thing]"));

    // Régions de test : même détecteur que les attributs (cfg composés,
    // blancs, `#[test]` hors module de test, `use` sous cfg).
    let call = format!("{DEFAULT_PREFIX}x();");
    for (src, expected) in [
        (
            format!("{cfg}all(test, unix))]\nmod t {{ fn b() {{ {call} }} }}"),
            1,
        ),
        (
            format!("#[c{}fg (test)]\nmod t {{ fn b() {{ {call} }} }}", ""),
            1,
        ),
        (format!("#[test]\nfn b() {{ {call} }}"), 1),
        (
            format!("{cfg}test)]\nuse crate::{DEFAULT_PREFIX}x;\nfn c() {{}}"),
            1,
        ),
        (format!("{cfg}unix)]\nfn b() {{ {call} }}"), 0),
    ] {
        let regions = test_regions(&src);
        assert_eq!(regions.len(), expected, "{src}");
        assert!(regions.iter().all(|r| touches_os(r)), "{src}");
    }

    // Alias du module macOS : contournerait la recherche de « macos:: ».
    let m = concat!("mac", "os");
    assert!(aliases_macos(&format!("use crate::{m} as sys;")));
    assert!(aliases_macos(&format!("use crate::{{{m}  as\n sys}};")));
    assert!(!aliases_macos(&format!("let {m}_assets = 1;")));
    assert!(!aliases_macos(&format!("use crate::{m}::x as y;")));
}

/// The lexer ignores braces, quotes and attribute-like text inside literals
/// and comments, so test regions still end where the code says they do.
#[test]
fn guard_lexer_skips_literals_and_comments() {
    let cfg_test = concat!("#[c", "fg(test)]");
    let call = format!("{DEFAULT_PREFIX}x();");
    let noisy = [
        r#"let s = "{ \" }";"#,
        "let c = '{'; let d = '\\''; let e = b'}';",
        r##"let r = r#"}" { "#;"##,
        "let b = br\"}\";",
        "// } stray brace in a line comment",
        "/* } /* nested { */ } */",
        "fn f<'a>(x: &'a str) -> &'a str { x }",
        "let u = '\\u{7D}';",
        "let url = \"http://example.com/}\";",
    ];
    for noise in noisy {
        // The call after the noise is still inside the test module.
        let src =
            format!("{cfg_test}\nmod tests {{\n{noise}\nfn b() {{ {call} }}\n}}\nfn after() {{}}");
        let regions = test_regions(&src);
        assert_eq!(regions.len(), 1, "{noise}");
        assert!(regions[0].contains(&call), "{noise}");
        assert!(!regions[0].contains("fn after"), "{noise}");
    }
    // An attribute spelled inside a string is not an attribute.
    let quoted = format!("let s = \"{cfg_test}\";\nfn b() {{ {call} }}");
    assert!(test_regions(&quoted).is_empty());
    // A string opening `#[` cannot swallow a real test attribute after it.
    let src = format!("let s = \"#[\";\n{cfg_test}\nmod t {{ fn b() {{ {call} }} }}");
    assert_eq!(test_regions(&src).len(), 1);
    // Comments are blanked, literals kept, offsets unchanged.
    let text = "a /* x */ \"// y\" // z\nb";
    let blanked = blank_out(text, Lex::Comment);
    assert_eq!(blanked.len(), text.len());
    assert_eq!(blanked, "a         \"// y\"     \nb");
}

/// Les captures macOS vérifient l'Enregistrement de l'écran (lecture d'état,
/// sans invite) avant tout appel capable d'en afficher une.
#[test]
fn macos_captures_check_permission_first() {
    let check = concat!("ensure", "_permission()?;");
    for file in ["src/macos/capture_sck.rs", "src/macos/capture_cg.rs"] {
        let text = code_only(&crate_dir().join(file));
        let start = text
            .find("fn capture(&self")
            .unwrap_or_else(|| panic!("{file} : capture() absente"));
        let body = &text[body_at(&text, start)];
        let first_line = body
            .lines()
            .skip(1)
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or_default();
        assert_eq!(
            first_line, check,
            "{file} : vérification en tête de capture()"
        );
    }
}

/// L'envoi d'événements vérifie l'Accessibilité (lecture d'état, sans
/// invite) avant tout appel capable d'en afficher une, et chaque événement
/// passe par le seul chemin d'envoi, qui le marque synthétique.
#[test]
fn macos_events_check_permission_first_and_tag_every_event() {
    let text = code_only(&crate_dir().join(EVENTS_FILE));
    for function in ["fn post(&self", "fn release_all(&self"] {
        let start = text
            .find(function)
            .unwrap_or_else(|| panic!("{EVENTS_FILE} : {function} absente"));
        let body = &text[body_at(&text, start)];
        let first_line = body
            .lines()
            .skip(1)
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or_default();
        assert_eq!(
            first_line,
            concat!("ensure", "_accessibility()?;"),
            "{EVENTS_FILE} : vérification en tête de {function}"
        );
    }
    // Un seul appel d'envoi dans toute la crate, dans send(), qui marque.
    let post = concat!("CGEvent::", "post(");
    let calls: usize = rust_files(&crate_dir().join("src"))
        .iter()
        .map(|f| code_only(f).matches(post).count())
        .sum();
    assert_eq!(calls, 1, "un seul envoi d'événement dans src/");
    let send = &text[body_at(&text, text.find("fn send(").expect("send() absente"))];
    assert!(send.contains(post) && send.contains("EventSourceUserData, SYNTHETIC_TAG"));
}

/// Aucune image non masquée ne sort de la crate : pas de fonction publique
/// qui rende une capture de l'OS brute, ni de préparation d'image publique
/// (la seule sortie est `ModelCapture`, qui passe par `capture_for_model`).
#[test]
fn no_public_path_to_unmasked_frames() {
    let lib = code_only(&crate_dir().join("src/lib.rs"));
    let raw_capture = concat!("Box<dyn ", "ScreenCapture>");
    assert!(
        !lib.contains(raw_capture),
        "src/lib.rs : une fonction rend une capture brute ({raw_capture})"
    );
    assert!(
        !identifiers_with_prefix(&lib, concat!("prepare", "_image"))
            .iter()
            .any(|(_, id)| *id == concat!("prepare", "_image")),
        "src/lib.rs : la préparation d'image ne doit pas être publique"
    );
    let image = code_only(&crate_dir().join("src/image.rs"));
    assert!(
        image.contains(concat!("pub(crate) fn ", "prepare_image(")),
        "src/image.rs : prepare_image doit rester pub(crate)"
    );
    for file in ["src/macos/capture_sck.rs", "src/macos/capture_cg.rs"] {
        let text = code_only(&crate_dir().join(file));
        assert!(
            !text.contains("pub struct"),
            "{file} : les captures de l'OS restent pub(crate)"
        );
    }
}

/// L'écoute de la souris : un seul tap, créé seulement dans
/// `src/macos/tap.rs`, en écoute seule, après la vérification de
/// l'Accessibilité, et sans aucun événement clavier (qui exigerait
/// « Surveillance des entrées »).
#[test]
fn event_tap_only_in_tap_rs_listen_only_mouse_only() {
    const TAP_FILE: &str = "src/macos/tap.rs";
    let base = crate_dir();
    let create_apis = [concat!("CGEvent", "TapCreate"), concat!("tap", "_create")];
    for file in rust_files(&base.join("src")) {
        let rel = relative(&file, &base);
        let text = fs::read_to_string(&file).unwrap();
        for api in create_apis {
            assert!(
                rel == TAP_FILE || !text.contains(api),
                "{rel} : {api} hors de {TAP_FILE}"
            );
        }
    }

    let text = code_only(&base.join(TAP_FILE));
    let create = concat!("CGEvent::", "tap_create(");
    assert_eq!(text.matches(create).count(), 1, "{TAP_FILE} : un seul tap");
    assert!(
        !text.contains(concat!("tap", "_create_for")),
        "{TAP_FILE} : tap de session uniquement"
    );
    for required in [
        concat!("CGEventTapOptions::", "ListenOnly"),
        concat!("CGEventTapLocation::", "SessionEventTap"),
    ] {
        assert!(text.contains(required), "{TAP_FILE} : {required} attendu");
    }
    for keyboard in [
        concat!("Key", "Down"),
        concat!("Key", "Up"),
        concat!("Flags", "Changed"),
        concat!("CGEventTapOptions::", "Default"),
        concat!("kCGEvent", "Mask"), // masques « tous événements »
    ] {
        assert!(
            !text.contains(keyboard),
            "{TAP_FILE} : {keyboard} interdit (souris en écoute seule)"
        );
    }

    // Le masque passé au tap n'est fait que d'événements souris.
    let mask_fn = concat!("fn mouse", "_mask(");
    let mask = &text[body_at(
        &text,
        text.find(mask_fn)
            .unwrap_or_else(|| panic!("{TAP_FILE} : {mask_fn} absente")),
    )];
    const MOUSE: &[&str] = &[
        "MouseMoved",
        "LeftMouseDragged",
        "RightMouseDragged",
        "OtherMouseDragged",
        "LeftMouseDown",
        "RightMouseDown",
        "OtherMouseDown",
        "ScrollWheel",
    ];
    let ty = concat!("CGEvent", "Type::");
    let used: Vec<&str> = mask
        .match_indices(ty)
        .map(|(i, _)| {
            let rest = &mask[i + ty.len()..];
            let end = rest
                .find(|c: char| !is_ident_byte(c as u8))
                .unwrap_or(rest.len());
            &rest[..end]
        })
        .collect();
    assert_eq!(used.len(), MOUSE.len(), "{TAP_FILE} : masque {used:?}");
    for t in &used {
        assert!(MOUSE.contains(t), "{TAP_FILE} : {t} hors du masque souris");
    }
    // Aucun bit littéral (`1 << 10`, `0x400`…) : seulement les types nommés.
    for (i, _) in mask.match_indices("<<") {
        let rest = mask[i + 2..].trim_start();
        assert!(
            !rest.starts_with(|c: char| c.is_ascii_digit()),
            "{TAP_FILE} : décalage littéral dans le masque souris"
        );
    }
    let bytes = mask.as_bytes();
    for (i, c) in mask.char_indices() {
        let starts_number = c.is_ascii_digit()
            && (i == 0 || !(is_ident_byte(bytes[i - 1]) || bytes[i - 1] == b'.'));
        if starts_number {
            let lit: String = mask[i..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            assert!(
                lit == "0" || lit == "1",
                "{TAP_FILE} : littéral {lit} interdit dans le masque souris"
            );
        }
    }
    let call = &text[text.find(create).unwrap()..];
    let call = &call[..call.find(';').unwrap()];
    assert!(
        call.contains("mouse_mask()"),
        "{TAP_FILE} : le tap doit recevoir le masque souris"
    );

    let start = text
        .find("fn start(&self")
        .unwrap_or_else(|| panic!("{TAP_FILE} : start() absente"));
    let body = &text[body_at(&text, start)];
    let first_line = body
        .lines()
        .skip(1)
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    assert_eq!(
        first_line,
        concat!("ensure", "_accessibility()?;"),
        "{TAP_FILE} : vérification en tête de start()"
    );
}
