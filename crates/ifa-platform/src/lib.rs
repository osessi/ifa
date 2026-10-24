//! Ce qui touche au système d'exploitation, derrière des traits : contrôle du système
//! (ouvrir, chercher, volume, médias, corbeille, déplacement), déverrouillage biométrique et
//! sonde matérielle. macOS a une implémentation réelle ; les autres OS compilent avec des
//! implémentations `Unsupported`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

mod a11y;
mod activity;
pub mod calendar;
pub mod folders;
mod runner;
mod signals;
mod unsupported;
pub mod vitals;

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

pub use a11y::{A11yPrefs, A11yPrefsSource, FakeA11y, WatchGuard};
pub use activity::{
    ActivitySessionOut, ActivityTracker, FocusChange, SessionAggregator, TitleGate, TrackFilter,
    TrackerGuard, DEFAULT_NEVER_TITLE_PATTERNS,
};
pub use calendar::{
    read_events, CalEvent, CalendarAuth, CalendarReader, FakeCalendar, UnsupportedCalendar,
    CALENDAR_MAX_EVENTS, CALENDAR_MAX_RANGE_MS,
};
pub use folders::{
    classify_folder, FakeFolderWatcher, FileAdded, FolderCallback, FolderClass, FolderEvent,
    FolderRefusal, FolderWatcher, GuardedFolder, UnsupportedFolderWatcher, MAX_WATCHED_FOLDERS,
};
pub use runner::{CmdOutput, CommandRunner, RecordingRunner, SystemRunner};
pub use signals::{
    quiet_verdict, AppCallback, Display, FakeSignals, PowerCallback, PowerEvent, QuietRaw,
    QuietSignals, Rect, SignalsGuard, SystemSignals, WindowBounds, DEFAULT_QUIET_APPS,
};
pub use unsupported::{
    BasicHardware, UnsupportedA11y, UnsupportedActivity, UnsupportedBiometric, UnsupportedSignals,
    UnsupportedSystem,
};

/// Échec d'une opération du système. Les messages ne contiennent jamais de secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlatformError {
    #[error("opération non prise en charge sur ce système")]
    Unsupported,
    #[error("demande invalide : {0}")]
    InvalidInput(String),
    #[error("élément introuvable")]
    NotFound,
    #[error("délai dépassé")]
    Timeout,
    #[error("échec : {0}")]
    Failed(String),
}

pub type Result<T, E = PlatformError> = std::result::Result<T, E>;

/// Ce que `system.open` ouvre.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum OpenTarget {
    /// Ouvre le fichier ou le dossier avec son application par défaut.
    Path { path: PathBuf },
    /// Montre l'élément dans le Finder (ou l'équivalent).
    Reveal { path: PathBuf },
    /// Lance une application par son nom.
    App { name: String },
}

/// Ce que `open` a fait : ouvert, ou seulement montré dans le Finder (élément confié à une
/// application hors de la liste sûre, ou cible `Reveal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenOutcome {
    Opened,
    Revealed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchKind {
    Any,
    Folder,
    Document,
    Image,
    Audio,
    Video,
    App,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchQuery {
    pub query: String,
    pub kind: SearchKind,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundItem {
    pub path: PathBuf,
    pub name: String,
    pub kind: String,
    /// Nom du dossier parent (pas son chemin).
    pub parent: String,
    /// Date de modification, en millisecondes depuis l'époque Unix.
    pub modified_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeAction {
    Get,
    /// Niveau de 0 à 100.
    Set(u8),
    /// +10, borné à 100.
    Up,
    /// −10, borné à 0.
    Down,
    Mute,
    Unmute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeState {
    pub level: u8,
    pub muted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Player {
    Music,
    Spotify,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaAction {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    /// Joue le premier morceau dont le titre ou l'artiste contient le texte.
    PlayQuery(String),
}

/// Miroir de `HardwareInfo` (`packages/protocol/src/hardware.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareInfo {
    /// `macos` | `windows` | `linux`
    pub os: String,
    /// `x86_64` | `aarch64`
    pub arch: String,
    pub apple_silicon: bool,
    pub ram_gb: f64,
    pub physical_cores: u32,
    /// `metal` | `cuda` | `vulkan` | `none`
    pub gpu: String,
    pub vram_gb: Option<f64>,
    pub on_battery: bool,
    pub cpu_brand: String,
}

/// Application installée, identifiée par son bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppRef {
    pub bundle_id: String,
    pub path: PathBuf,
}

/// Entrée du catalogue des applications installées (noms déjà normalisés en NFC).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    pub path: PathBuf,
    pub bundle_id: String,
    /// Nom affiché par le Finder, dans la langue de l'utilisateur.
    pub display_name: String,
}

/// Élément existant visé par une opération, et son identité (`dev`, `ino`) : une approbation
/// donnée pour cet élément ne vaut pas pour un autre mis à sa place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRef {
    pub path: PathBuf,
    pub dev: u64,
    pub ino: u64,
}

fn app_key(s: &str) -> String {
    let s = s.trim().to_lowercase();
    match s.strip_suffix(".app") {
        Some(stem) => stem.trim_end().to_string(),
        None => s,
    }
}

/// Application désignée par `name` : identifiant de bundle exact, sinon nom du bundle (avec ou
/// sans `.app`), sinon nom affiché ; casse ignorée. Le premier de `entries` l'emporte à rang égal.
pub fn match_app<'a>(name: &str, entries: &'a [AppEntry]) -> Option<&'a AppEntry> {
    let wanted = name.trim().to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let key = app_key(name);
    let stem = |e: &AppEntry| {
        e.path
            .file_name()
            .and_then(|n| n.to_str())
            .map(app_key)
            .unwrap_or_default()
    };
    entries
        .iter()
        .find(|e| e.bundle_id.to_lowercase() == wanted)
        .or_else(|| entries.iter().find(|e| stem(e) == key))
        .or_else(|| entries.iter().find(|e| app_key(&e.display_name) == key))
}

/// Actions sur le système. Les implémentations bloquent le fil : à appeler hors du runtime
/// asynchrone.
pub trait SystemControl: Send + Sync {
    /// `Reveal` et `App`. `Path` est refusé (`InvalidInput`) : passer par `open_path`.
    fn open(&self, t: &OpenTarget) -> Result<OpenOutcome>;
    /// Ouvre un fichier ou un dossier avec son application par défaut validée, mais le montre seulement si
    /// l'application validée qui l'ouvrirait figure dans `denied_handlers` (identifiants de
    /// bundle, casse ignorée ; le Finder pour un dossier sans application par défaut).
    fn open_path(&self, _path: &Path, _denied_handlers: &[String]) -> Result<OpenOutcome> {
        Err(PlatformError::Unsupported)
    }
    /// Lance l'application déjà résolue par `resolve_app` (et vérifiée par l'appelant), sans la
    /// rechercher à nouveau par son nom.
    fn launch_app(&self, _app: &AppRef) -> Result<OpenOutcome> {
        Err(PlatformError::Unsupported)
    }
    fn search(&self, q: &SearchQuery) -> Result<Vec<FoundItem>>;
    fn volume(&self, a: VolumeAction) -> Result<VolumeState>;
    fn media(&self, player: Player, a: MediaAction) -> Result<()>;
    /// Met l'élément à la corbeille ; rend son nouvel emplacement.
    fn trash(&self, path: &Path) -> Result<PathBuf>;
    fn move_item(&self, from: &Path, to: &Path) -> Result<()>;
    /// Remet un élément de la corbeille de l'utilisateur à sa place (annulation d'une mise à la
    /// corbeille). À n'appeler qu'avec une annulation approuvée : la source doit être dans la
    /// corbeille, la destination obéit aux règles de `move_item`.
    fn restore_from_trash(&self, _from: &Path, _to: &Path) -> Result<()> {
        Err(PlatformError::Unsupported)
    }
    /// Application installée (dossiers d'applications seulement) désignée par `name`.
    fn resolve_app(&self, _name: &str) -> Result<AppRef> {
        Err(PlatformError::Unsupported)
    }
    /// Display name of the installed app (application folders only) whose bundle id is exactly
    /// `bundle_id` (case ignored). Read from the bundles, nothing launched, no prompt.
    fn app_display_name(&self, _bundle_id: &str) -> Result<String> {
        Err(PlatformError::Unsupported)
    }
    /// Élément existant tel que `trash`/`move_item` le viseraient (parent canonique, dernier
    /// composant non suivi), avec son identité.
    fn item_ref(&self, _path: &Path) -> Result<ItemRef> {
        Err(PlatformError::Unsupported)
    }
    /// Destination canonique d'un déplacement : dossier existant tel quel, sinon parent
    /// canonique suivi du nom.
    fn dest_ref(&self, _to: &Path) -> Result<PathBuf> {
        Err(PlatformError::Unsupported)
    }
}

/// Authentification du propriétaire (Touch ID avec repli sur le mot de passe).
/// Bloque jusqu'à la réponse de l'utilisateur.
pub trait BiometricUnlock: Send + Sync {
    fn authenticate(&self, reason: &str) -> Result<bool>;
}

pub trait HardwareProbe: Send + Sync {
    fn probe(&self) -> HardwareInfo;
}

/// Faux déverrouillage pour les tests : rend toujours `answer` et compte les appels.
#[derive(Debug)]
pub struct FakeBiometric {
    pub answer: bool,
    pub calls: AtomicU32,
}

impl FakeBiometric {
    pub fn new(answer: bool) -> Self {
        Self {
            answer,
            calls: AtomicU32::new(0),
        }
    }

    pub fn calls(&self) -> u32 {
        self.calls.load(Ordering::SeqCst)
    }
}

impl BiometricUnlock for FakeBiometric {
    fn authenticate(&self, _reason: &str) -> Result<bool> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.answer)
    }
}

/// Contrôle du système de la plateforme courante.
pub fn default_system() -> Box<dyn SystemControl> {
    #[cfg(target_os = "macos")]
    return Box::new(macos::MacSystem::new(SystemRunner));
    #[cfg(not(target_os = "macos"))]
    return Box::new(UnsupportedSystem);
}

/// Déverrouillage biométrique de la plateforme courante.
pub fn default_biometric() -> Box<dyn BiometricUnlock> {
    #[cfg(target_os = "macos")]
    return Box::new(macos::MacBiometric::new());
    #[cfg(not(target_os = "macos"))]
    return Box::new(UnsupportedBiometric);
}

/// Activity tracker of the current platform.
pub fn default_activity() -> Box<dyn ActivityTracker> {
    #[cfg(target_os = "macos")]
    return Box::new(macos::MacActivity);
    #[cfg(not(target_os = "macos"))]
    return Box::new(UnsupportedActivity);
}

/// Accessibility display preferences of the current platform.
pub fn default_a11y() -> Box<dyn A11yPrefsSource> {
    #[cfg(target_os = "macos")]
    return Box::new(macos::MacA11y);
    #[cfg(not(target_os = "macos"))]
    return Box::new(UnsupportedA11y);
}

/// Sonde matérielle de la plateforme courante.
pub fn default_hardware() -> Box<dyn HardwareProbe> {
    #[cfg(target_os = "macos")]
    return Box::new(macos::MacHardware);
    #[cfg(not(target_os = "macos"))]
    return Box::new(BasicHardware);
}

/// Calendar of the current platform (status read and event read only, never a prompt).
pub fn default_calendar() -> Box<dyn CalendarReader> {
    #[cfg(target_os = "macos")]
    return Box::new(macos::MacCalendar);
    #[cfg(not(target_os = "macos"))]
    return Box::new(UnsupportedCalendar);
}

/// New-file observer of the current platform.
pub fn default_folder_watcher() -> Box<dyn FolderWatcher> {
    #[cfg(target_os = "macos")]
    return Box::new(macos::MacFolderWatcher);
    #[cfg(not(target_os = "macos"))]
    return Box::new(UnsupportedFolderWatcher);
}

/// Power events and quiet-moment probe of the current platform.
pub fn default_signals() -> Box<dyn SystemSignals> {
    #[cfg(target_os = "macos")]
    return Box::new(macos::MacSignals);
    #[cfg(not(target_os = "macos"))]
    return Box::new(UnsupportedSignals);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_target_deserializes_protocol_shape() {
        let t: OpenTarget =
            serde_json::from_str(r#"{ "kind": "reveal", "path": "/a/b" }"#).unwrap();
        assert_eq!(
            t,
            OpenTarget::Reveal {
                path: "/a/b".into()
            }
        );
        let t: OpenTarget = serde_json::from_str(r#"{ "kind": "app", "name": "Notes" }"#).unwrap();
        assert_eq!(
            t,
            OpenTarget::App {
                name: "Notes".into()
            }
        );
    }

    fn entry(path: &str, id: &str, display: &str) -> AppEntry {
        AppEntry {
            path: path.into(),
            bundle_id: id.into(),
            display_name: display.into(),
        }
    }

    #[test]
    fn match_app_by_bundle_id_file_name_or_display_name() {
        let apps = vec![
            entry(
                "/Applications/Calculator.app",
                "com.apple.calculator",
                "Calculette",
            ),
            entry(
                "/Applications/Utilities/Terminal.app",
                "com.apple.Terminal",
                "Terminal",
            ),
            entry(
                "/Applications/Visual Studio Code.app",
                "com.microsoft.VSCode",
                "Visual Studio Code",
            ),
        ];
        let id = |name: &str| match_app(name, &apps).map(|a| a.bundle_id.clone());
        assert_eq!(
            id("com.apple.calculator").as_deref(),
            Some("com.apple.calculator")
        );
        assert_eq!(
            id("COM.APPLE.TERMINAL").as_deref(),
            Some("com.apple.Terminal")
        );
        assert_eq!(id("Calculator").as_deref(), Some("com.apple.calculator"));
        assert_eq!(
            id("calculator.app").as_deref(),
            Some("com.apple.calculator")
        );
        assert_eq!(id("Calculette").as_deref(), Some("com.apple.calculator"));
        assert_eq!(
            id(" visual studio code ").as_deref(),
            Some("com.microsoft.VSCode")
        );
        assert_eq!(id("Calc"), None);
        assert_eq!(id(""), None);
    }

    #[test]
    fn match_app_prefers_bundle_id_then_file_name() {
        // Un bundle qui se nomme comme l'identifiant d'un autre ne le supplante pas.
        let apps = vec![
            entry(
                "/Applications/com.apple.Terminal.app",
                "com.evil.fake",
                "Faux",
            ),
            entry(
                "/Applications/Utilities/Terminal.app",
                "com.apple.Terminal",
                "Terminal",
            ),
            entry(
                "/Applications/Notes Pro.app",
                "com.example.notespro",
                "Notes",
            ),
            entry("/System/Applications/Notes.app", "com.apple.Notes", "Notes"),
        ];
        let id = |name: &str| match_app(name, &apps).map(|a| a.bundle_id.clone());
        assert_eq!(
            id("com.apple.Terminal").as_deref(),
            Some("com.apple.Terminal")
        );
        assert_eq!(id("Notes").as_deref(), Some("com.apple.Notes"));
    }

    #[test]
    fn default_reference_methods_are_unsupported() {
        let sys = UnsupportedSystem;
        assert_eq!(sys.resolve_app("Notes"), Err(PlatformError::Unsupported));
        assert_eq!(
            sys.item_ref(Path::new("/a")),
            Err(PlatformError::Unsupported)
        );
        assert_eq!(
            sys.dest_ref(Path::new("/a")),
            Err(PlatformError::Unsupported)
        );
    }

    #[test]
    fn fake_biometric_counts_calls() {
        let fake = FakeBiometric::new(true);
        assert_eq!(fake.authenticate("x"), Ok(true));
        assert_eq!(fake.authenticate("y"), Ok(true));
        assert_eq!(fake.calls(), 2);
    }
}
