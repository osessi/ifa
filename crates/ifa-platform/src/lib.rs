//! Ce qui touche au système d'exploitation, derrière des traits : contrôle du système
//! (ouvrir, chercher, volume, médias, corbeille, déplacement), déverrouillage biométrique et
//! sonde matérielle. macOS a une implémentation réelle ; les autres OS compilent avec des
//! implémentations `Unsupported`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

mod runner;
mod unsupported;

#[cfg(target_os = "macos")]
pub mod macos;

pub use runner::{CmdOutput, CommandRunner, RecordingRunner, SystemRunner};
pub use unsupported::{BasicHardware, UnsupportedBiometric, UnsupportedSystem};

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

/// Actions sur le système. Les implémentations bloquent le fil : à appeler hors du runtime
/// asynchrone.
pub trait SystemControl: Send + Sync {
    fn open(&self, t: &OpenTarget) -> Result<OpenOutcome>;
    fn search(&self, q: &SearchQuery) -> Result<Vec<FoundItem>>;
    fn volume(&self, a: VolumeAction) -> Result<VolumeState>;
    fn media(&self, player: Player, a: MediaAction) -> Result<()>;
    /// Met l'élément à la corbeille ; rend son nouvel emplacement.
    fn trash(&self, path: &Path) -> Result<PathBuf>;
    fn move_item(&self, from: &Path, to: &Path) -> Result<()>;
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

/// Sonde matérielle de la plateforme courante.
pub fn default_hardware() -> Box<dyn HardwareProbe> {
    #[cfg(target_os = "macos")]
    return Box::new(macos::MacHardware);
    #[cfg(not(target_os = "macos"))]
    return Box::new(BasicHardware);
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

    #[test]
    fn fake_biometric_counts_calls() {
        let fake = FakeBiometric::new(true);
        assert_eq!(fake.authenticate("x"), Ok(true));
        assert_eq!(fake.authenticate("y"), Ok(true));
        assert_eq!(fake.calls(), 2);
    }
}
