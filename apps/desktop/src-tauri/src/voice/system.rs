//! Dépendances réelles de la voix : micro, modèles, voix de l'OS, sortie audio, coffre.
//! Jamais utilisées par les tests automatiques.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use ifa_vault::{KeyringVault, Vault, VOICEPRINT_ENTRY};
use ifa_voice::calibration::VoiceProfile;
use ifa_voice::tts::{system_synth, Player, Synth, VoiceInfo};
use ifa_voice::wake::EnrollWakeModels;
use ifa_voice::{
    enroll_wake_models, init_onnx, verified_whispers, wake_detector, AudioSource, Embedder,
    MicSource, ModelPaths, ProbSource, SpeakerModel, Stt, Transcriber, TranscriptWake, Vad,
    VoiceError, WakeWords,
};
use zeroize::Zeroizing;

use super::mic::{MicPermission, SystemMicPermission};
use super::output::{Output, OutputFactory, SharedTranscriber};
use super::{Backend, Models};

/// Fils de calcul de whisper (au plus 8 : au-delà, rien n'est gagné et le reste de la machine
/// est pénalisé).
fn whisper_threads() -> u32 {
    std::thread::available_parallelism()
        .map(|n| n.get().min(8) as u32)
        .unwrap_or(4)
}

pub struct SystemBackend {
    paths: ModelPaths,
    /// `Frameworks/` du bundle, où la bibliothèque ONNX Runtime est livrée.
    frameworks: Option<PathBuf>,
    vault_service: &'static str,
    mic: SystemMicPermission,
    /// Résultat du chargement d'ONNX Runtime (une seule tentative par processus : un échec
    /// laisse `ort` inutilisable).
    onnx: OnceLock<Result<(), VoiceError>>,
    /// Profil relu ou enregistré dans cette session : le coffre n'est lu qu'une fois.
    cached: Mutex<Option<Option<VoiceProfile>>>,
}

impl SystemBackend {
    pub fn new(
        models_dir: PathBuf,
        frameworks: Option<PathBuf>,
        vault_service: &'static str,
    ) -> Self {
        Self {
            paths: ModelPaths { dir: models_dir },
            frameworks,
            vault_service,
            mic: SystemMicPermission,
            onnx: OnceLock::new(),
            cached: Mutex::new(None),
        }
    }

    /// Bibliothèque ONNX Runtime : celle du bundle ; à côté des modèles seulement en
    /// développement (l'app distribuée ne charge que la bibliothèque signée de son bundle).
    fn dylib(&self) -> Result<PathBuf, VoiceError> {
        let name = self.paths.onnxruntime_dylib();
        let bundled = self
            .frameworks
            .as_ref()
            .zip(name.file_name())
            .map(|(dir, file)| dir.join(file))
            .filter(|path| path.is_file());
        match bundled {
            Some(path) => Ok(path),
            None if cfg!(debug_assertions) => {
                Self::require(&name)?;
                Ok(name)
            }
            None => Err(VoiceError::Onnx(
                "ONNX Runtime absent du bundle de l'application".into(),
            )),
        }
    }

    fn require(path: &Path) -> Result<(), VoiceError> {
        if path.is_file() {
            Ok(())
        } else {
            Err(VoiceError::ModelMissing(path.to_path_buf()))
        }
    }

    fn onnx(&self) -> Result<(), VoiceError> {
        let dylib = self.dylib()?;
        self.onnx.get_or_init(|| init_onnx(&dylib)).clone()
    }

    fn vault(&self) -> KeyringVault {
        KeyringVault::with_service(self.vault_service)
    }
}

impl Backend for SystemBackend {
    fn mic(&self) -> &dyn MicPermission {
        &self.mic
    }

    fn open_mic(&self) -> Result<Box<dyn AudioSource>, VoiceError> {
        // The raw two-channel ring (≥ 2 channels only) gives taps their side.
        Ok(Box::new(MicSource::open(true)?))
    }

    fn models(&self) -> Result<Models, VoiceError> {
        Self::require(&self.paths.silero())?;
        Self::require(&self.paths.wespeaker())?;
        // Each whisper file is checked against its pin here; Silero and WeSpeaker when loaded.
        let whispers = verified_whispers(&self.paths)?;
        self.onnx()?;
        let threads = whisper_threads();
        // The setup downloads one whisper (small, or base on « Ultra léger »): it then serves
        // both the wake-word check and the commands.
        let main: Box<dyn Transcriber> = Box::new(Stt::new(&self.paths, whispers[0], threads));
        let main = SharedTranscriber(Arc::new(Mutex::new(main)));
        let detect: Box<dyn Transcriber> = match whispers.get(1) {
            Some(&base) => Box::new(Stt::new(&self.paths, base, threads)),
            None => Box::new(main.clone()),
        };
        let fallback = TranscriptWake::new(detect, Box::new(main.clone()), WakeWords::default());
        // Step 2b models when shipped; otherwise (or if refused) the transcript detector.
        let (wake, wake_error) =
            wake_detector(&self.paths, &WakeWords::default(), Box::new(fallback));
        Ok(Models {
            vad: Box::new(Vad::new(&self.paths)?),
            wake,
            speaker: Box::new(SpeakerModel::new(&self.paths)?),
            stt: Box::new(main),
            wake_error,
        })
    }

    fn enroll_vad(&self) -> Result<Box<dyn ProbSource + Send>, VoiceError> {
        Self::require(&self.paths.silero())?;
        Self::require(&self.paths.wespeaker())?;
        self.onnx()?;
        Ok(Box::new(Vad::new(&self.paths)?))
    }

    fn speaker(&self) -> Result<Box<dyn Embedder>, VoiceError> {
        Self::require(&self.paths.wespeaker())?;
        self.onnx()?;
        Ok(Box::new(SpeakerModel::new(&self.paths)?))
    }

    fn enroll_wake_models(&self) -> Option<EnrollWakeModels> {
        if let Err(e) = self.onnx() {
            log::warn!("enrollment: no « Ifa » takes, ONNX Runtime unavailable: {e}");
            return None;
        }
        enroll_wake_models(&self.paths)
            .inspect_err(|e| {
                log::warn!("enrollment: wake-word model refused, no « Ifa » takes: {e}")
            })
            .ok()
            .flatten()
    }

    fn synth(&self) -> Box<dyn Synth> {
        system_synth()
    }

    fn voices(&self) -> Vec<VoiceInfo> {
        system_synth().voices()
    }

    fn output_factory(&self) -> OutputFactory {
        Box::new(|| Player::new().map(|p| Arc::new(p) as Arc<dyn Output>))
    }

    fn load_profile(&self) -> Result<Option<VoiceProfile>, String> {
        if let Some(cached) = self
            .cached
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Ok(cached);
        }
        let stored = self
            .vault()
            .get(VOICEPRINT_ENTRY)
            .map_err(|e| e.to_string())?
            .map(Zeroizing::new);
        let profile = match stored {
            Some(bytes) => Some(VoiceProfile::from_bytes(&bytes).map_err(|e| e.to_string())?),
            None => None,
        };
        *self.cached.lock().unwrap_or_else(|e| e.into_inner()) = Some(profile.clone());
        Ok(profile)
    }

    fn store_profile(&self, profile: &VoiceProfile) -> Result<(), String> {
        let bytes = Zeroizing::new(profile.to_bytes());
        self.vault()
            .set(VOICEPRINT_ENTRY, &bytes)
            .map_err(|e| e.to_string())?;
        *self.cached.lock().unwrap_or_else(|e| e.into_inner()) = Some(Some(profile.clone()));
        Ok(())
    }

    fn authenticate_owner(&self, reason: &str) -> bool {
        super::auth::authenticate_owner(reason)
    }

    fn models_command(&self) -> String {
        format!(
            "node scripts/fetch-models.mjs \"{}\"",
            self.paths.dir.display()
        )
    }
}
