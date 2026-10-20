use std::path::{Path, PathBuf};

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

    pub fn onnxruntime_dylib(&self) -> PathBuf {
        self.file("libonnxruntime.1.23.2.dylib")
    }

    fn file(&self, name: &str) -> PathBuf {
        Path::new(&self.dir).join(name)
    }
}
