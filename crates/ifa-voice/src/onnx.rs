use crate::VoiceError;
use ort::session::Session;
use std::path::Path;
use std::sync::Mutex;

/// État du chargement d'ONNX Runtime pour le processus.
enum Load {
    NotLoaded,
    Loaded,
    /// `ort` a échoué : son initialisation unique est marquée faite alors que la bibliothèque
    /// n'est pas chargée. Le rappeler plante (`dlsym` sur un pointeur nul) : on ne le touche plus.
    Failed(String),
}

static STATE: Mutex<Load> = Mutex::new(Load::NotLoaded);

/// Charge la bibliothèque ONNX Runtime depuis `dylib_path`. Idempotente : une fois chargée,
/// les appels suivants réussissent sans rien faire (quel que soit le chemin).
///
/// Un chemin qui n'est pas un fichier est refusé (`ModelMissing`) sans toucher à `ort` : on
/// peut réessayer avec un autre chemin. En revanche, un échec de chargement par `ort` (fichier
/// présent mais invalide) est définitif pour le processus : tous les appels suivants renvoient
/// la même erreur, sans rappeler `ort`.
pub fn init_onnx(dylib_path: &Path) -> Result<(), VoiceError> {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    match &*state {
        Load::Loaded => return Ok(()),
        Load::Failed(reason) => {
            return Err(VoiceError::Onnx(format!(
                "ONNX Runtime inutilisable après un échec de chargement (redémarrer) : {reason}"
            )))
        }
        Load::NotLoaded => {}
    }
    if !dylib_path.is_file() {
        return Err(VoiceError::ModelMissing(dylib_path.to_path_buf()));
    }
    match ort::init_from(dylib_path) {
        Ok(builder) => {
            builder.commit();
            *state = Load::Loaded;
            Ok(())
        }
        Err(e) => {
            *state = Load::Failed(e.to_string());
            Err(onnx_error(e))
        }
    }
}

/// Ouvre une session ONNX avec un thread intra-op et un thread inter-op : au-delà, l'attente
/// active des threads multiplie le coût au repos (spike §0 : 2,2 % → 26 % d'un cœur).
/// `init_onnx` doit avoir réussi avant.
pub fn session(model_path: &Path) -> Result<Session, VoiceError> {
    if !model_path.is_file() {
        return Err(VoiceError::ModelMissing(model_path.to_path_buf()));
    }
    builder()?.commit_from_file(model_path).map_err(onnx_error)
}

/// [`session`] from model bytes already read (and verified): the file is not read twice.
pub(crate) fn session_from_bytes(model: &[u8]) -> Result<Session, VoiceError> {
    builder()?.commit_from_memory(model).map_err(onnx_error)
}

fn builder() -> Result<ort::session::builder::SessionBuilder, VoiceError> {
    if !matches!(
        *STATE.lock().unwrap_or_else(|e| e.into_inner()),
        Load::Loaded
    ) {
        return Err(VoiceError::Onnx(
            "ONNX Runtime non initialisé (appeler init_onnx)".into(),
        ));
    }
    Session::builder()
        .and_then(|b| b.with_intra_threads(1))
        .and_then(|b| b.with_inter_threads(1))
        .map_err(onnx_error)
}

fn onnx_error(e: impl std::fmt::Display) -> VoiceError {
    VoiceError::Onnx(e.to_string())
}
