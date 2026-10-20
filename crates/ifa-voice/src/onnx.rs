use crate::VoiceError;
use ort::session::Session;
use std::path::Path;
use std::sync::Mutex;

/// Vrai une fois la bibliothèque chargée. Un échec n'est pas mémorisé : on peut réessayer
/// avec un autre chemin.
static LOADED: Mutex<bool> = Mutex::new(false);

/// Charge la bibliothèque ONNX Runtime depuis `dylib_path`. Idempotente : une fois chargée,
/// les appels suivants réussissent sans rien faire (quel que soit le chemin). Un échec de
/// chargement est renvoyé en erreur, mais `ort` garde alors un état interne inutilisable :
/// il faut le traiter comme fatal pour le processus.
pub fn init_onnx(dylib_path: &Path) -> Result<(), VoiceError> {
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if !*loaded {
        ort::init_from(dylib_path).map_err(onnx_error)?.commit();
        *loaded = true;
    }
    Ok(())
}

/// Ouvre une session ONNX avec un thread intra-op et un thread inter-op : au-delà, l'attente
/// active des threads multiplie le coût au repos (spike §0 : 2,2 % → 26 % d'un cœur).
/// `init_onnx` doit avoir réussi avant.
pub fn session(model_path: &Path) -> Result<Session, VoiceError> {
    if !model_path.is_file() {
        return Err(VoiceError::ModelMissing(model_path.to_path_buf()));
    }
    if !*LOADED.lock().unwrap_or_else(|e| e.into_inner()) {
        return Err(VoiceError::Onnx(
            "ONNX Runtime non initialisé (appeler init_onnx)".into(),
        ));
    }
    Session::builder()
        .and_then(|b| b.with_intra_threads(1))
        .and_then(|b| b.with_inter_threads(1))
        .and_then(|b| b.commit_from_file(model_path))
        .map_err(onnx_error)
}

fn onnx_error(e: impl std::fmt::Display) -> VoiceError {
    VoiceError::Onnx(e.to_string())
}
