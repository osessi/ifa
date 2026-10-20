//! Fichier séparé (processus propre) : un chemin absent est refusé sans toucher à `ort`.

use ifa_voice::{init_onnx, VoiceError};
use std::path::Path;

#[test]
fn init_onnx_with_missing_dylib_is_typed_error() {
    let missing = Path::new("/nonexistent/libonnxruntime.dylib");
    match init_onnx(missing) {
        Err(VoiceError::ModelMissing(p)) => assert_eq!(p, missing),
        other => panic!("ModelMissing attendu, obtenu {other:?}"),
    }
}
