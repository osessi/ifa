//! Fichier séparé : après un chargement raté, `ort` garde un état global inutilisable,
//! ce test doit donc tourner dans son propre processus.

use ifa_voice::{init_onnx, VoiceError};
use std::path::Path;

#[test]
fn init_onnx_with_missing_dylib_is_typed_error() {
    let err = init_onnx(Path::new("/nonexistent/libonnxruntime.dylib")).unwrap_err();
    assert!(matches!(err, VoiceError::Onnx(_)), "{err:?}");
}
