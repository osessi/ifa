//! Fichier séparé (processus propre) : un fichier présent mais invalide fait échouer `ort`,
//! qui garde alors un état inutilisable. Tout appel suivant doit échouer proprement, sans
//! jamais rappeler `ort` (sinon plantage : `dlsym` sur une bibliothèque nulle).

use ifa_voice::{init_onnx, ModelPaths, VoiceError};
use std::path::PathBuf;

#[test]
fn every_call_after_an_ort_load_failure_is_an_error() {
    let junk = std::env::temp_dir().join(format!("ifa-voice-{}-junk.dylib", std::process::id()));
    std::fs::write(&junk, b"pas une bibliotheque").unwrap();
    let first = init_onnx(&junk);
    let second = init_onnx(&junk);
    std::fs::remove_file(&junk).ok();
    assert!(matches!(first, Err(VoiceError::Onnx(_))), "{first:?}");
    assert!(matches!(second, Err(VoiceError::Onnx(_))), "{second:?}");
    // Avec la vraie bibliothèque (si disponible), l'échec reste définitif.
    if let Some(dir) = std::env::var_os("IFA_MODELS_DIR") {
        let paths = ModelPaths {
            dir: PathBuf::from(dir),
        };
        let third = init_onnx(&paths.onnxruntime_dylib());
        assert!(matches!(third, Err(VoiceError::Onnx(_))), "{third:?}");
    }
}
