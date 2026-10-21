//! Fichier séparé (processus propre) : après un chemin absent, un nouvel appel avec le bon
//! chemin charge ONNX Runtime normalement.

use ifa_voice::{init_onnx, ModelPaths, Vad, VoiceError, FRAME};
use std::path::{Path, PathBuf};

#[test]
#[ignore = "exige les modèles : IFA_MODELS_DIR"]
fn retry_with_valid_path_after_missing_dylib() {
    let Some(dir) = std::env::var_os("IFA_MODELS_DIR") else {
        eprintln!("IFA_MODELS_DIR non défini : test ignoré (voir README, section « Modèles »)");
        return;
    };
    let paths = ModelPaths {
        dir: PathBuf::from(dir),
    };
    let err = init_onnx(Path::new("/nonexistent/libonnxruntime.dylib")).unwrap_err();
    assert!(matches!(err, VoiceError::ModelMissing(_)), "{err:?}");
    init_onnx(&paths.onnxruntime_dylib()).expect("second essai avec le bon chemin");
    let mut vad = Vad::new(&paths).expect("Silero après le second essai");
    let prob = vad.prob(&[0.0; FRAME]).expect("inférence");
    assert!((0.0..=1.0).contains(&prob), "{prob}");
}
