use crate::VoiceError;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Taille du modèle whisper (profil « Réactif » : small ; « Ultra léger » : base).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhisperSize {
    SmallQ5_1,
    Base,
}

/// Emplacement des modèles téléchargés par `scripts/fetch-models.mjs`.
/// Les noms de fichiers doivent rester alignés sur `scripts/models.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelPaths {
    pub dir: PathBuf,
}

impl ModelPaths {
    pub fn silero(&self) -> PathBuf {
        self.file("silero_vad.onnx")
    }

    pub fn mel(&self) -> PathBuf {
        self.file("melspectrogram.onnx")
    }

    pub fn oww_embedding(&self) -> PathBuf {
        self.file("embedding_model.onnx")
    }

    pub fn wespeaker(&self) -> PathBuf {
        self.file("wespeaker_en_voxceleb_resnet34.onnx")
    }

    pub fn whisper(&self, size: WhisperSize) -> PathBuf {
        self.file(match size {
            WhisperSize::SmallQ5_1 => "ggml-small-q5_1.bin",
            WhisperSize::Base => "ggml-base.bin",
        })
    }

    /// File of a step 2b wake-word model (`ifa_wake_<model>_v1.onnx`).
    pub fn wake_model(&self, model: WakeModel) -> PathBuf {
        self.file(model.file())
    }

    /// Parakeet TDT 0.6B v3 int8 files: encoder, decoder, joiner, tokens (`group: "asr"`).
    pub fn parakeet(&self) -> [PathBuf; 4] {
        [
            "encoder.int8.onnx",
            "decoder.int8.onnx",
            "joiner.int8.onnx",
            "tokens.txt",
        ]
        .map(|part| self.file(&format!("parakeet-tdt-0.6b-v3-{part}")))
    }

    /// pyannote segmentation 3.0, the diarizer's speech-turn model (`group: "asr"`).
    pub fn pyannote_segmentation(&self) -> PathBuf {
        self.file("pyannote-segmentation-3.0.onnx")
    }

    pub fn onnxruntime_dylib(&self) -> PathBuf {
        self.file("libonnxruntime.1.23.2.dylib")
    }

    fn file(&self, name: &str) -> PathBuf {
        Path::new(&self.dir).join(name)
    }
}

/// Step 2b wake-word models: the slot a classifier is loaded into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeModel {
    Ifa,
    HeFa,
    FaStop,
}

impl WakeModel {
    /// Value of the model's `ifa.model` ONNX metadata (`tools/wakeword` model name).
    pub fn id(self) -> &'static str {
        match self {
            Self::Ifa => "ifa",
            Self::HeFa => "he_fa",
            Self::FaStop => "fa_stop",
        }
    }

    pub fn file(self) -> &'static str {
        match self {
            Self::Ifa => "ifa_wake_ifa_v1.onnx",
            Self::HeFa => "ifa_wake_he_fa_v1.onnx",
            Self::FaStop => "ifa_wake_fa_stop_v1.onnx",
        }
    }
}

/// `scripts/models.json`, built into the runtime: the SHA-256 pins of the downloaded models.
pub(crate) const MODELS_JSON: &str = include_str!("../../../scripts/models.json");

fn pins() -> &'static [(String, String)] {
    static PINS: OnceLock<Vec<(String, String)>> = OnceLock::new();
    PINS.get_or_init(|| {
        let entries: Vec<serde_json::Value> =
            serde_json::from_str(MODELS_JSON).expect("scripts/models.json : JSON valide");
        entries
            .iter()
            .filter_map(|e| {
                let file = e["file"].as_str()?;
                let sha = e["fileSha256"].as_str().or(e["sha256"].as_str())?;
                Some((file.to_string(), sha.to_ascii_lowercase()))
            })
            .collect()
    })
}

/// SHA-256 pinned in `scripts/models.json` for model file `file` (file name only).
pub fn pinned_sha256(file: &str) -> Option<&'static str> {
    pins()
        .iter()
        .find(|(f, _)| f == file)
        .map(|(_, sha)| sha.as_str())
}

fn read(path: &Path) -> Result<Vec<u8>, VoiceError> {
    std::fs::read(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            VoiceError::ModelMissing(path.to_path_buf())
        } else {
            VoiceError::InvalidModel(format!("{} : {e}", path.display()))
        }
    })
}

fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Lowercase hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> Result<String, VoiceError> {
    Ok(hex_sha256(&read(path)?))
}

/// [`verify_pinned`] without keeping the bytes: the file is hashed in chunks (whisper models
/// weigh hundreds of MB and whisper.cpp reads them itself).
pub fn verify_pinned_file(path: &Path) -> Result<(), VoiceError> {
    use std::io::Read;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if !path.is_file() {
        return Err(VoiceError::ModelMissing(path.to_path_buf()));
    }
    let expected = pinned_sha256(name).ok_or_else(|| {
        VoiceError::InvalidModel(format!(
            "{} : aucune empreinte SHA-256 dans scripts/models.json",
            path.display()
        ))
    })?;
    let invalid = |e: std::io::Error| VoiceError::InvalidModel(format!("{} : {e}", path.display()));
    let mut file = std::fs::File::open(path).map_err(invalid)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).map_err(invalid)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != expected {
        return Err(VoiceError::InvalidModel(format!(
            "{} : SHA-256 {actual}, {expected} attendu",
            path.display()
        )));
    }
    Ok(())
}

/// Whisper models present and matching their pin, small first (the setup downloads only one,
/// following the resource profile). None usable: the first error met (missing when neither
/// file exists).
pub fn verified_whispers(paths: &ModelPaths) -> Result<Vec<WhisperSize>, VoiceError> {
    let mut ok = Vec::new();
    let mut first_error = None;
    for size in [WhisperSize::SmallQ5_1, WhisperSize::Base] {
        match verify_pinned_file(&paths.whisper(size)) {
            Ok(()) => ok.push(size),
            Err(VoiceError::ModelMissing(_)) => {}
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    if !ok.is_empty() {
        return Ok(ok);
    }
    Err(first_error
        .unwrap_or_else(|| VoiceError::ModelMissing(paths.whisper(WhisperSize::SmallQ5_1))))
}

/// Integrity check before loading a model; returns the verified bytes, to load from them
/// (no second read). Missing file → [`VoiceError::ModelMissing`]; other content than
/// `expected` → [`VoiceError::InvalidModel`].
pub fn verify_sha256(path: &Path, expected: &str) -> Result<Vec<u8>, VoiceError> {
    if !path.is_file() {
        return Err(VoiceError::ModelMissing(path.to_path_buf()));
    }
    let bytes = read(path)?;
    let actual = hex_sha256(&bytes);
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(VoiceError::InvalidModel(format!(
            "{} : SHA-256 {actual}, {expected} attendu",
            path.display()
        )));
    }
    Ok(bytes)
}

/// [`verify_sha256`] against the pin of the file's name in `scripts/models.json`; a file
/// without a pin is refused (fail closed).
pub fn verify_pinned(path: &Path) -> Result<Vec<u8>, VoiceError> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let Some(expected) = pinned_sha256(name) else {
        if !path.is_file() {
            return Err(VoiceError::ModelMissing(path.to_path_buf()));
        }
        return Err(VoiceError::InvalidModel(format!(
            "{} : aucune empreinte SHA-256 dans scripts/models.json",
            path.display()
        )));
    };
    verify_sha256(path, expected)
}
