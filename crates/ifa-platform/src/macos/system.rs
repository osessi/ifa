//! `SystemControl` sur macOS : `open`, `mdfind`, `osascript` (argv exacts, sans shell) et
//! `NSFileManager` pour la corbeille.

use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, UNIX_EPOCH};

use objc2_foundation::{NSFileManager, NSString, NSURL};
use regex::Regex;

use crate::{
    CmdOutput, CommandRunner, FoundItem, MediaAction, OpenTarget, PlatformError, Player, Result,
    SearchKind, SearchQuery, SystemControl, VolumeAction, VolumeState,
};

const OPEN: &str = "/usr/bin/open";
const MDFIND: &str = "/usr/bin/mdfind";
const OSASCRIPT: &str = "/usr/bin/osascript";

const SEARCH_TIMEOUT: Duration = Duration::from_secs(5);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

const MAX_QUERY_CHARS: usize = 200;
const MAX_SEARCH_LIMIT: usize = 50;
const VOLUME_STEP: u8 = 10;
/// Longueur maximale du message d'erreur d'une commande repris dans `Failed`.
const MAX_ERROR_CHARS: usize = 200;

const READ_VOLUME_SCRIPT: [&str; 2] = [
    "set s to get volume settings",
    "return (output volume of s as text) & \",\" & (output muted of s as text)",
];

pub struct MacSystem<R: CommandRunner> {
    runner: R,
    home: PathBuf,
}

impl<R: CommandRunner> MacSystem<R> {
    /// Dossier personnel tiré de `HOME`.
    pub fn new(runner: R) -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        Self::with_home(runner, home)
    }

    /// Dossier personnel explicite (tests : un dossier temporaire).
    pub fn with_home(runner: R, home: PathBuf) -> Self {
        Self { runner, home }
    }

    fn home(&self) -> Result<PathBuf> {
        if !self.home.is_absolute() {
            return Err(PlatformError::Failed("dossier personnel inconnu".into()));
        }
        Ok(self
            .home
            .canonicalize()
            .unwrap_or_else(|_| self.home.clone()))
    }

    fn run(&self, argv: Vec<String>, timeout: Duration) -> Result<CmdOutput> {
        let out = self.runner.run(&argv, timeout)?;
        if out.success() {
            Ok(out)
        } else {
            let detail: String = out.stderr.trim().chars().take(MAX_ERROR_CHARS).collect();
            Err(PlatformError::Failed(if detail.is_empty() {
                format!("code de sortie {:?}", out.status)
            } else {
                detail
            }))
        }
    }

    fn osascript(&self, lines: &[&str]) -> Result<CmdOutput> {
        let mut argv = vec![OSASCRIPT.to_string()];
        for line in lines {
            argv.push("-e".into());
            argv.push((*line).to_string());
        }
        self.run(argv, COMMAND_TIMEOUT)
    }

    fn read_volume(&self) -> Result<VolumeState> {
        parse_volume(&self.osascript(&READ_VOLUME_SCRIPT)?.stdout)
    }
}

fn invalid(msg: &str) -> PlatformError {
    PlatformError::InvalidInput(msg.into())
}

/// Chemin absolu, sans NUL, existant ; rendu canonique et en UTF-8 (il part dans un argv).
fn existing_path(path: &Path) -> Result<PathBuf> {
    if path.as_os_str().as_bytes().contains(&0) {
        return Err(invalid("chemin contenant un octet nul"));
    }
    if !path.is_absolute() {
        return Err(invalid("chemin non absolu"));
    }
    let canonical = path.canonicalize().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ENOTDIR) {
            PlatformError::NotFound
        } else {
            PlatformError::Failed(e.to_string())
        }
    })?;
    if canonical.to_str().is_none() {
        return Err(invalid("chemin non UTF-8"));
    }
    Ok(canonical)
}

fn path_arg(path: &Path) -> String {
    // `existing_path` a vérifié l'UTF-8.
    path.to_string_lossy().into_owned()
}

fn app_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\p{L}\p{N} ._&'+()-]{1,64}$").expect("expression valide"))
}

fn check_app_name(name: &str) -> Result<()> {
    if name.starts_with('-') || !app_name_re().is_match(name) {
        return Err(invalid("nom d'application invalide"));
    }
    Ok(())
}

/// Texte libre (recherche, morceau) : non vide, 200 caractères au plus, sans caractère de contrôle.
fn check_free_text(text: &str) -> Result<()> {
    if text.is_empty() || text.chars().count() > MAX_QUERY_CHARS {
        return Err(invalid("texte vide ou trop long"));
    }
    if text.chars().any(char::is_control) {
        return Err(invalid("texte contenant un caractère de contrôle"));
    }
    Ok(())
}

/// Échappement d'une valeur dans une requête Spotlight entre guillemets.
fn escape_spotlight(q: &str) -> String {
    let mut out = String::with_capacity(q.len());
    for c in q.chars() {
        if matches!(c, '\\' | '"' | '*' | '?') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Échappement d'une chaîne AppleScript entre guillemets.
fn escape_applescript(q: &str) -> String {
    q.replace('\\', "\\\\").replace('"', "\\\"")
}

fn uti_for(kind: SearchKind) -> Option<&'static str> {
    match kind {
        SearchKind::Any => None,
        SearchKind::Folder => Some("public.folder"),
        SearchKind::Document => Some("public.content"),
        SearchKind::Image => Some("public.image"),
        SearchKind::Audio => Some("public.audio"),
        SearchKind::Video => Some("public.movie"),
        SearchKind::App => Some("com.apple.application-bundle"),
    }
}

fn search_expr(q: &str, kind: SearchKind) -> String {
    let q = escape_spotlight(q);
    let mut expr =
        format!("(kMDItemDisplayName == \"*{q}*\"cd || kMDItemTextContent == \"*{q}*\"cd)");
    if let Some(uti) = uti_for(kind) {
        expr.push_str(&format!(" && kMDItemContentTypeTree == \"{uti}\""));
    }
    expr
}

fn item_kind(path: &Path, is_dir: bool, asked: SearchKind) -> &'static str {
    if path.extension().is_some_and(|e| e == "app") {
        return "app";
    }
    if is_dir {
        return "folder";
    }
    match asked {
        SearchKind::Document => "document",
        SearchKind::Image => "image",
        SearchKind::Audio => "audio",
        SearchKind::Video => "video",
        _ => "file",
    }
}

fn found_item(line: &str, asked: SearchKind) -> Option<FoundItem> {
    let path = PathBuf::from(line);
    let meta = std::fs::metadata(&path).ok()?;
    let modified_at = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let name = path.file_name()?.to_string_lossy().into_owned();
    let parent = path
        .parent()
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Some(FoundItem {
        kind: item_kind(&path, meta.is_dir(), asked).into(),
        path,
        name,
        parent,
        modified_at,
    })
}

/// `"95,false"` → `{ level: 95, muted: false }`.
fn parse_volume(stdout: &str) -> Result<VolumeState> {
    let bad = || PlatformError::Failed("réglages de volume illisibles".into());
    let (level, muted) = stdout.trim().split_once(',').ok_or_else(bad)?;
    let level: u8 = level.trim().parse().map_err(|_| bad())?;
    let muted = match muted.trim() {
        "true" => true,
        "false" => false,
        _ => return Err(bad()),
    };
    if level > 100 {
        return Err(bad());
    }
    Ok(VolumeState { level, muted })
}

/// La corbeille n'est autorisée que sous le dossier personnel, ni sur lui ni sur ses enfants
/// directs (`~/Documents`, `~/Desktop`…). `path` et `home` sont canoniques.
pub fn check_trash_target(path: &Path, home: &Path) -> Result<()> {
    if path
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(invalid("chemin non canonique"));
    }
    if !path.starts_with(home) {
        return Err(invalid("hors du dossier personnel"));
    }
    if path == home || path.parent() == Some(home) {
        return Err(invalid("dossier protégé"));
    }
    Ok(())
}

fn trash_with_file_manager(path: &Path) -> Result<PathBuf> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path_arg(path)));
    let manager = NSFileManager::defaultManager();
    let mut resulting: Option<objc2::rc::Retained<NSURL>> = None;
    manager
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut resulting))
        .map_err(|e| PlatformError::Failed(e.localizedDescription().to_string()))?;
    resulting
        .and_then(|u| u.to_file_path())
        .ok_or_else(|| PlatformError::Failed("emplacement dans la corbeille inconnu".into()))
}

impl<R: CommandRunner> SystemControl for MacSystem<R> {
    fn open(&self, t: &OpenTarget) -> Result<()> {
        let argv = match t {
            OpenTarget::Path { path } => {
                let p = existing_path(path)?;
                vec![OPEN.into(), "--".into(), path_arg(&p)]
            }
            OpenTarget::Reveal { path } => {
                let p = existing_path(path)?;
                vec![OPEN.into(), "-R".into(), "--".into(), path_arg(&p)]
            }
            OpenTarget::App { name } => {
                check_app_name(name)?;
                vec![OPEN.into(), "-a".into(), name.clone()]
            }
        };
        self.run(argv, COMMAND_TIMEOUT).map(|_| ())
    }

    fn search(&self, q: &SearchQuery) -> Result<Vec<FoundItem>> {
        check_free_text(&q.query)?;
        if q.limit == 0 || q.limit > MAX_SEARCH_LIMIT {
            return Err(invalid("limite hors bornes"));
        }
        let home = self.home()?;
        let argv = vec![
            MDFIND.into(),
            "-onlyin".into(),
            path_arg(&home),
            search_expr(&q.query, q.kind),
        ];
        let out = self.run(argv, SEARCH_TIMEOUT)?;
        Ok(out
            .stdout
            .lines()
            .filter(|l| !l.is_empty())
            .filter_map(|l| found_item(l, q.kind))
            .take(q.limit)
            .collect())
    }

    fn volume(&self, a: VolumeAction) -> Result<VolumeState> {
        if let VolumeAction::Set(n) = a {
            if n > 100 {
                return Err(invalid("volume hors bornes (0 à 100)"));
            }
        }
        let current = self.read_volume()?;
        let (script, next) = match a {
            VolumeAction::Get => return Ok(current),
            VolumeAction::Set(n) => (
                None,
                VolumeState {
                    level: n,
                    ..current
                },
            ),
            VolumeAction::Up => (
                None,
                VolumeState {
                    level: current.level.saturating_add(VOLUME_STEP).min(100),
                    ..current
                },
            ),
            VolumeAction::Down => (
                None,
                VolumeState {
                    level: current.level.saturating_sub(VOLUME_STEP),
                    ..current
                },
            ),
            VolumeAction::Mute => (
                Some("set volume with output muted"),
                VolumeState {
                    muted: true,
                    ..current
                },
            ),
            VolumeAction::Unmute => (
                Some("set volume without output muted"),
                VolumeState {
                    muted: false,
                    ..current
                },
            ),
        };
        let script = match script {
            Some(s) => s.to_string(),
            None => format!("set volume output volume {}", next.level),
        };
        self.osascript(&[&script])?;
        Ok(next)
    }

    fn media(&self, player: Player, a: MediaAction) -> Result<()> {
        let app = match player {
            Player::Music => "Music",
            Player::Spotify => "Spotify",
        };
        let command = match &a {
            MediaAction::Play => "play".to_string(),
            MediaAction::Pause => "pause".to_string(),
            MediaAction::Toggle => "playpause".to_string(),
            MediaAction::Next => "next track".to_string(),
            MediaAction::Previous => "previous track".to_string(),
            MediaAction::PlayQuery(q) => {
                // Spotify : connecteur dédié à l'étape 5.
                if player == Player::Spotify {
                    return Err(PlatformError::Unsupported);
                }
                check_free_text(q)?;
                let q = escape_applescript(q);
                format!(
                    "play (some track of library playlist 1 whose name contains \"{q}\" or artist contains \"{q}\")"
                )
            }
        };
        self.osascript(&[&format!("tell application \"{app}\" to {command}")])
            .map(|_| ())
    }

    fn trash(&self, path: &Path) -> Result<PathBuf> {
        let canonical = existing_path(path)?;
        check_trash_target(&canonical, &self.home()?)?;
        trash_with_file_manager(&canonical)
    }

    fn move_item(&self, from: &Path, to: &Path) -> Result<()> {
        let from = existing_path(from)?;
        if to.as_os_str().as_bytes().contains(&0) {
            return Err(invalid("chemin contenant un octet nul"));
        }
        if !to.is_absolute() {
            return Err(invalid("chemin non absolu"));
        }
        // Vers un dossier existant : l'élément y est déplacé sous son nom.
        let dest = if to.is_dir() {
            let name = from
                .file_name()
                .ok_or_else(|| invalid("élément sans nom"))?;
            to.join(name)
        } else {
            to.to_path_buf()
        };
        if dest.symlink_metadata().is_ok() {
            return Err(invalid("la destination existe déjà"));
        }
        let parent = dest
            .parent()
            .ok_or_else(|| invalid("destination invalide"))?;
        if !parent.is_dir() {
            return Err(PlatformError::NotFound);
        }
        std::fs::rename(&from, &dest).map_err(|e| PlatformError::Failed(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_volume_cases() {
        assert_eq!(
            parse_volume("95,false\n"),
            Ok(VolumeState {
                level: 95,
                muted: false
            })
        );
        assert!(parse_volume("101,false").is_err());
        assert!(parse_volume("50,missing value").is_err());
        assert!(parse_volume("").is_err());
    }

    #[test]
    fn app_names() {
        assert!(check_app_name("Visual Studio Code").is_ok());
        assert!(check_app_name("Préférences Système").is_ok());
        assert!(check_app_name(&"é".repeat(64)).is_ok());
        assert!(check_app_name(&"é".repeat(65)).is_err());
        assert!(check_app_name("-a").is_err());
        assert!(check_app_name("a;b").is_err());
        assert!(check_app_name("a\"b").is_err());
    }
}
