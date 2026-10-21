//! Tests de la couche ONNX et des chemins de modèles.
//!
//! Les tests `#[ignore]` exigent les modèles téléchargés : lancer
//! `node scripts/fetch-models.mjs "$IFA_MODELS_DIR"` puis
//! `IFA_MODELS_DIR=... cargo test -p ifa-voice -- --ignored`.

use ifa_voice::{init_onnx, session, ModelPaths, VoiceError, WhisperSize};
use std::path::{Path, PathBuf};

#[test]
fn model_paths_layout() {
    let paths = ModelPaths {
        dir: PathBuf::from("/m"),
    };
    assert_eq!(paths.silero(), Path::new("/m/silero_vad.onnx"));
    assert_eq!(paths.mel(), Path::new("/m/melspectrogram.onnx"));
    assert_eq!(paths.oww_embedding(), Path::new("/m/embedding_model.onnx"));
    assert_eq!(
        paths.wespeaker(),
        Path::new("/m/wespeaker_en_voxceleb_resnet34.onnx")
    );
    assert_eq!(
        paths.whisper(WhisperSize::SmallQ5_1),
        Path::new("/m/ggml-small-q5_1.bin")
    );
    assert_eq!(
        paths.whisper(WhisperSize::Base),
        Path::new("/m/ggml-base.bin")
    );
    assert_eq!(
        paths.onnxruntime_dylib(),
        Path::new("/m/libonnxruntime.1.23.2.dylib")
    );
}

#[test]
fn missing_model_is_typed_error() {
    let missing = Path::new("/nonexistent/ifa/absent.onnx");
    match session(missing) {
        Err(VoiceError::ModelMissing(p)) => assert_eq!(p, missing),
        other => panic!(
            "ModelMissing attendu, obtenu {:?}",
            other.map(|_| "session")
        ),
    }
}

/// Dossier des modèles pour les tests `#[ignore]` ; `None` (avec message) s'il n'est pas défini.
fn models_dir() -> Option<ModelPaths> {
    match std::env::var_os("IFA_MODELS_DIR") {
        Some(dir) => Some(ModelPaths {
            dir: PathBuf::from(dir),
        }),
        None => {
            eprintln!("IFA_MODELS_DIR non défini : test ignoré (voir README, section « Modèles »)");
            None
        }
    }
}

#[test]
#[ignore = "exige les modèles : IFA_MODELS_DIR"]
fn silero_session_loads() {
    let Some(paths) = models_dir() else { return };
    init_onnx(&paths.onnxruntime_dylib()).expect("init ONNX Runtime");
    // Idempotente.
    init_onnx(&paths.onnxruntime_dylib()).expect("second init");
    let s = session(&paths.silero()).expect("session Silero");
    let names: Vec<_> = s.inputs().iter().map(|i| i.name().to_string()).collect();
    assert!(names.contains(&"input".to_string()), "entrées : {names:?}");
}
