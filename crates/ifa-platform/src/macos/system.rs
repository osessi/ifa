//! `SystemControl` sur macOS : `open`, `mdfind`, `osascript` (argv exacts, sans shell) et
//! `NSFileManager` pour la corbeille.

use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

use objc2::rc::Retained;
use objc2_foundation::{NSFileManager, NSString, NSURL};
use regex::Regex;

use super::apps::{AppCatalog, InstalledApps};
use super::open_policy::{
    open_policy, CodeSignatures, FileHeaders, HandlerResolver, HeaderReader, Launch,
    LaunchServicesHandlers, SignatureVerifier, FINDER,
};

use crate::{
    match_app, AppRef, CmdOutput, CommandRunner, FoundItem, ItemRef, MediaAction, OpenOutcome,
    OpenTarget, PlatformError, Player, Result, SearchKind, SearchQuery, SystemControl,
    VolumeAction, VolumeState,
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
    handlers: Arc<dyn HandlerResolver>,
    signatures: Arc<dyn SignatureVerifier>,
    headers: Arc<dyn HeaderReader>,
    apps: Arc<dyn AppCatalog>,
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
        Self {
            runner,
            home,
            handlers: Arc::new(LaunchServicesHandlers),
            signatures: Arc::new(CodeSignatures),
            headers: Arc::new(FileHeaders),
            apps: Arc::new(InstalledApps),
        }
    }

    /// Remplace le catalogue des applications installées (tests : un faux).
    pub fn with_apps(mut self, apps: Arc<dyn AppCatalog>) -> Self {
        self.apps = apps;
        self
    }

    /// Dossiers où une application peut être désignée : /Applications, /System/Applications,
    /// ~/Applications.
    fn app_roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![
            PathBuf::from("/Applications"),
            PathBuf::from("/System/Applications"),
        ];
        if let Ok(home) = self.home() {
            roots.push(home.join("Applications"));
        }
        roots
    }

    /// Apps of the application folders only, with a valid absolute path.
    fn installed_apps(&self) -> Vec<crate::AppEntry> {
        let roots = self.app_roots();
        self.apps
            .entries(&roots)
            .into_iter()
            .filter(|e| e.path.is_absolute() && roots.iter().any(|r| e.path.starts_with(r)))
            .filter(|e| e.path.to_str().is_some())
            .collect()
    }

    /// Remplace la recherche de l'application par défaut (tests : un faux).
    pub fn with_handlers(mut self, handlers: Arc<dyn HandlerResolver>) -> Self {
        self.handlers = handlers;
        self
    }

    /// Remplace le contrôle de signature des applications par défaut (tests : un faux).
    pub fn with_signatures(mut self, signatures: Arc<dyn SignatureVerifier>) -> Self {
        self.signatures = signatures;
        self
    }

    /// Remplace la lecture des premiers octets d'un fichier (tests : un faux).
    pub fn with_headers(mut self, headers: Arc<dyn HeaderReader>) -> Self {
        self.headers = headers;
        self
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

pub(super) fn invalid(msg: &str) -> PlatformError {
    PlatformError::InvalidInput(msg.into())
}

pub(super) fn io_error(e: std::io::Error) -> PlatformError {
    if e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ENOTDIR) {
        PlatformError::NotFound
    } else {
        PlatformError::Failed(e.to_string())
    }
}

/// Absolu et sans octet nul.
fn check_raw(path: &Path) -> Result<()> {
    if path.as_os_str().as_bytes().contains(&0) {
        return Err(invalid("chemin contenant un octet nul"));
    }
    if !path.is_absolute() {
        return Err(invalid("chemin non absolu"));
    }
    Ok(())
}

fn check_utf8(path: &Path) -> Result<()> {
    if path.to_str().is_none() {
        return Err(invalid("chemin non UTF-8"));
    }
    Ok(())
}

/// Chemin absolu, sans NUL, existant ; rendu canonique (liens suivis) et en UTF-8 (il part
/// dans un argv).
fn existing_path(path: &Path) -> Result<PathBuf> {
    check_raw(path)?;
    let canonical = path.canonicalize().map_err(io_error)?;
    check_utf8(&canonical)?;
    Ok(canonical)
}

/// Dernier composant d'un chemin, s'il nomme un élément (ni `..`, ni la racine).
fn last_name(path: &Path) -> Result<&std::ffi::OsStr> {
    match path.components().next_back() {
        Some(Component::Normal(name)) => Ok(name),
        _ => Err(invalid("chemin sans nom d'élément")),
    }
}

/// Élément existant visé tel quel : seul le parent est canonicalisé, le dernier composant
/// n'est pas suivi (un lien symbolique désigne le lien, pas sa cible).
fn item_path(path: &Path) -> Result<PathBuf> {
    check_raw(path)?;
    let name = last_name(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| invalid("chemin sans parent"))?
        .canonicalize()
        .map_err(io_error)?;
    let item = parent.join(name);
    item.symlink_metadata().map_err(io_error)?;
    check_utf8(&item)?;
    Ok(item)
}

/// Renomme sans jamais écraser : `RENAME_EXCL` rend l'absence de la destination atomique.
fn rename_exclusive(from: &Path, to: &Path) -> Result<()> {
    let c = |p: &Path| {
        std::ffi::CString::new(p.as_os_str().as_bytes())
            .map_err(|_| invalid("chemin contenant un octet nul"))
    };
    let (from_c, to_c) = (c(from)?, c(to)?);
    // SAFETY : deux chaînes C valides pendant l'appel.
    let rc = unsafe { libc::renamex_np(from_c.as_ptr(), to_c.as_ptr(), libc::RENAME_EXCL) };
    if rc == 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    Err(match e.raw_os_error() {
        Some(libc::EEXIST) => invalid("la destination existe déjà"),
        Some(libc::EXDEV) => {
            PlatformError::Failed("déplacement entre volumes non pris en charge".into())
        }
        _ => io_error(e),
    })
}

/// `open -R -- <chemin>` : montré dans le Finder.
fn reveal_argv(path: &Path) -> Vec<String> {
    vec![OPEN.into(), "-R".into(), "--".into(), path_arg(path)]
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
    if name.starts_with('-')
        || name.trim().is_empty()
        || name.chars().all(|c| c == '.')
        || !app_name_re().is_match(name)
    {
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

/// Corbeille : mêmes règles que `check_user_item`.
pub fn check_trash_target(path: &Path, home: &Path) -> Result<()> {
    check_user_item(path, home)
}

/// Élément que l'agent peut mettre à la corbeille ou déplacer (source et destination) :
/// sous le dossier personnel, ni lui ni ses enfants directs (`~/Documents`, `~/Desktop`…),
/// rien sous `~/Library`, aucun composant caché (`.ssh`, `.git`…). `home` est canonique ;
/// `path` a un parent canonique.
pub fn check_user_item(path: &Path, home: &Path) -> Result<()> {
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
    let rel = path
        .strip_prefix(home)
        .map_err(|_| invalid("hors du dossier personnel"))?;
    let mut parts = rel.components();
    if parts.clone().next() == Some(Component::Normal("Library".as_ref())) {
        return Err(invalid("dossier système de l'utilisateur"));
    }
    if parts.any(|c| c.as_os_str().as_bytes().starts_with(b".")) {
        return Err(invalid("élément caché"));
    }
    Ok(())
}

fn trash_with_file_manager(path: &Path) -> Result<PathBuf> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path_arg(path)));
    let manager = NSFileManager::defaultManager();
    let mut resulting: Option<Retained<NSURL>> = None;
    manager
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut resulting))
        .map_err(|e| PlatformError::Failed(e.localizedDescription().to_string()))?;
    resulting
        .and_then(|u| u.to_file_path())
        .ok_or_else(|| PlatformError::Failed("emplacement dans la corbeille inconnu".into()))
}

impl<R: CommandRunner> SystemControl for MacSystem<R> {
    fn open(&self, t: &OpenTarget) -> Result<OpenOutcome> {
        match t {
            // Un fichier passe par `open_path`, qui reçoit la liste des applications interdites :
            // aucun chemin d'ouverture ne peut l'oublier.
            OpenTarget::Path { .. } => Err(invalid("fichier : passer par open_path")),
            OpenTarget::Reveal { path } => {
                self.run(reveal_argv(&existing_path(path)?), COMMAND_TIMEOUT)?;
                Ok(OpenOutcome::Revealed)
            }
            // Toujours le bundle résolu : jamais un nom laissé à l'interprétation de LaunchServices.
            OpenTarget::App { name } => self.launch_app(&self.resolve_app(name)?),
        }
    }

    fn open_path(&self, path: &Path, denied_handlers: &[String]) -> Result<OpenOutcome> {
        let p = existing_path(path)?;
        let handler = self.handlers.default_handler(&p);
        let denied = |id: &str| denied_handlers.iter().any(|d| d.eq_ignore_ascii_case(id));
        let launch = open_policy(&p)?.launch(
            &p,
            handler.as_ref(),
            self.signatures.as_ref(),
            self.headers.as_ref(),
        );
        let (argv, outcome) = match launch {
            // Dossier sans application par défaut : le Finder l'ouvre.
            Launch::Default if !denied(FINDER) => (
                vec![OPEN.into(), "--".into(), path_arg(&p)],
                OpenOutcome::Opened,
            ),
            // Bundle validé, absolu et en UTF-8 (il part dans un argv), et non interdit par le
            // propriétaire ; sinon montré.
            Launch::With(app)
                if app.is_absolute()
                    && app.to_str().is_some()
                    && !handler.as_ref().is_some_and(|h| denied(&h.bundle_id)) =>
            {
                (
                    vec![
                        OPEN.into(),
                        "-a".into(),
                        path_arg(&app),
                        "--".into(),
                        path_arg(&p),
                    ],
                    OpenOutcome::Opened,
                )
            }
            // Application par défaut inconnue, hors liste, mal signée ou interdite, ou format
            // toujours montré : montré, jamais ouvert.
            Launch::Default | Launch::With(_) | Launch::Reveal => {
                (reveal_argv(&p), OpenOutcome::Revealed)
            }
        };
        self.run(argv, COMMAND_TIMEOUT)?;
        Ok(outcome)
    }

    fn launch_app(&self, app: &AppRef) -> Result<OpenOutcome> {
        let path = &app.path;
        let in_app_folder = path.is_absolute()
            && !path
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
            && path.extension().is_some_and(|e| e == "app")
            && path.to_str().is_some()
            && self.app_roots().iter().any(|r| path.starts_with(r));
        if !in_app_folder {
            return Err(invalid("application hors des dossiers d'applications"));
        }
        self.run(
            vec![OPEN.into(), "-a".into(), path_arg(path)],
            COMMAND_TIMEOUT,
        )?;
        Ok(OpenOutcome::Opened)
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
        let item = self.trash_target(path)?;
        // Nouvelle vérification juste avant l'appel : un parent remplacé entre-temps par un lien
        // est détecté. Reste une fenêtre (microsecondes) entre ce contrôle et NSFileManager, qui
        // n'offre pas d'opération relative à un descripteur ; acceptée, car seul un processus
        // local de l'utilisateur pourrait l'exploiter, et il a déjà ses droits.
        if self.trash_target(&item)? != item {
            return Err(PlatformError::Failed(
                "chemin modifié pendant l'opération".into(),
            ));
        }
        trash_with_file_manager(&item)
    }

    fn move_item(&self, from: &Path, to: &Path) -> Result<()> {
        let home = self.home()?;
        let from = item_path(from)?;
        check_user_item(&from, &home)?;
        // Vers un dossier existant : l'élément y est déplacé sous son nom.
        let to = self.dest_ref(to)?;
        let dest = if to.is_dir() {
            to.join(last_name(&from)?)
        } else {
            to
        };
        check_user_item(&dest, &home)?;
        // Course résiduelle acceptée : entre les contrôles et `renamex_np`, un composant de la
        // source ou du parent de la destination peut être remplacé par un lien (pas d'API
        // relative à un descripteur ici). `RENAME_EXCL` garantit au moins qu'aucun élément n'est
        // écrasé ; seul un processus local de l'utilisateur, qui a déjà ses droits, pourrait
        // exploiter la fenêtre.
        rename_exclusive(&from, &dest)
    }

    fn restore_from_trash(&self, from: &Path, to: &Path) -> Result<()> {
        let home = self.home()?;
        let from = item_path(from)?;
        let trash = home.join(".Trash");
        // Un élément directement ou plus bas dans la corbeille, jamais la corbeille elle-même.
        if from == trash
            || !from.starts_with(&trash)
            || from
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        {
            return Err(invalid("hors de la corbeille"));
        }
        let to = self.dest_ref(to)?;
        let dest = if to.is_dir() {
            to.join(last_name(&from)?)
        } else {
            to
        };
        check_user_item(&dest, &home)?;
        rename_exclusive(&from, &dest)
    }

    fn resolve_app(&self, name: &str) -> Result<AppRef> {
        check_app_name(name)?;
        let entries = self.installed_apps();
        let found = match_app(&super::apps::nfc(name), &entries).ok_or(PlatformError::NotFound)?;
        Ok(AppRef {
            bundle_id: found.bundle_id.clone(),
            path: found.path.clone(),
        })
    }

    fn app_display_name(&self, bundle_id: &str) -> Result<String> {
        self.installed_apps()
            .into_iter()
            .find(|e| e.bundle_id.eq_ignore_ascii_case(bundle_id))
            .map(|e| e.display_name)
            .ok_or(PlatformError::NotFound)
    }

    fn item_ref(&self, path: &Path) -> Result<ItemRef> {
        use std::os::unix::fs::MetadataExt;
        let item = item_path(path)?;
        let meta = item.symlink_metadata().map_err(io_error)?;
        Ok(ItemRef {
            path: item,
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }

    fn dest_ref(&self, to: &Path) -> Result<PathBuf> {
        check_raw(to)?;
        let dest = if to.is_dir() {
            to.canonicalize().map_err(io_error)?
        } else {
            let parent = to
                .parent()
                .ok_or_else(|| invalid("destination invalide"))?
                .canonicalize()
                .map_err(io_error)?;
            parent.join(last_name(to)?)
        };
        check_utf8(&dest)?;
        Ok(dest)
    }
}

impl<R: CommandRunner> MacSystem<R> {
    /// Élément que `trash` viserait : le parent canonicalisé, le dernier composant tel quel
    /// (un lien est mis à la corbeille lui-même), règles de `check_user_item` appliquées.
    pub fn trash_target(&self, path: &Path) -> Result<PathBuf> {
        let item = item_path(path)?;
        check_user_item(&item, &self.home()?)?;
        Ok(item)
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
        assert!(check_app_name("..").is_err());
        assert!(check_app_name(" ").is_err());
        assert!(check_app_name("a;b").is_err());
        assert!(check_app_name("a\"b").is_err());
    }
}
