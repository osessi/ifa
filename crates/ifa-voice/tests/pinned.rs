//! Voice-pack models are checked against their `scripts/models.json` pin before loading: a
//! file with another content is refused (never handed to ONNX Runtime or whisper.cpp).

use ifa_voice::{verified_whispers, ModelPaths, SpeakerModel, Vad, VoiceError, WhisperSize};
use std::path::PathBuf;

fn temp_models(name: &str) -> ModelPaths {
    let dir = std::env::temp_dir().join(format!("ifa-pinned-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    ModelPaths { dir }
}

fn tamper(path: PathBuf) {
    std::fs::write(path, b"not the pinned model").unwrap();
}

#[test]
fn core_refuses_unpinned_voice_model() {
    let paths = temp_models("refuse");
    tamper(paths.silero());
    tamper(paths.wespeaker());
    tamper(paths.whisper(WhisperSize::SmallQ5_1));

    // Refused before ONNX Runtime is even needed (it is not initialised in this process).
    let err = Vad::new(&paths).err().expect("tampered Silero refused");
    assert!(matches!(err, VoiceError::InvalidModel(_)), "{err:?}");
    let err = SpeakerModel::new(&paths)
        .err()
        .expect("tampered WeSpeaker refused");
    assert!(matches!(err, VoiceError::InvalidModel(_)), "{err:?}");
    let err = verified_whispers(&paths).expect_err("tampered whisper refused");
    assert!(matches!(err, VoiceError::InvalidModel(_)), "{err:?}");
    let _ = std::fs::remove_dir_all(&paths.dir);
}

#[test]
fn missing_whisper_is_reported_as_missing() {
    let paths = temp_models("missing");
    let err = verified_whispers(&paths).expect_err("no whisper model");
    assert!(matches!(err, VoiceError::ModelMissing(_)), "{err:?}");
    let _ = std::fs::remove_dir_all(&paths.dir);
}
