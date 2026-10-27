//! Chaîne vocale d'Ifa. Cette crate regroupe les briques audio ; ONNX Runtime est chargé
//! dynamiquement par [`init_onnx`] avant toute création de session.

mod aec;
pub mod asr;
pub mod calibration;
mod earcon;
pub mod engine;
mod error;
mod gate;
pub mod library;
mod models;
mod onnx;
mod resample;
mod source;
pub mod speaker;
pub mod stt;
#[cfg(test)]
mod test_alloc;
pub mod tts;
mod vad;
pub mod wake;
pub mod wake_verifier;

pub use aec::{reference_start, EchoCanceller, AEC_REF_LEAD, AEC_TAIL_MS};
pub use asr::{
    default_asr, split_for_model, transcribe_chunks, AsrModel, Diarizer, Parakeet,
    TimedTranscriber, TimedWord, Turn, MEETING_PAD_MS, MEETING_SEGMENT_MAX_S, PARAKEET_SUPPORTED,
};
pub use calibration::{calibrate, CalibrationError, CalibrationInput, Thresholds, VoiceProfile};
pub use earcon::{earcon, Earcon, EARCON_MS, EARCON_PEAK};
pub use engine::{
    DisabledReason, EngineCfg, EngineDeps, FrameHook, ListenCheck, NotHeardReason, Playback,
    Playing, Reference, Spoken, VoiceEngine, VoiceEvent, VoiceState,
};
pub use error::VoiceError;
pub use gate::EnergyGate;
pub use ifa_taps::RawRing;
pub use library::{
    stt_model, stt_models, timed_transcriber, Streaming, StreamingSession, SttKind, SttModel,
};
pub use models::{
    pinned_sha256, sha256_file, verified_whispers, verify_pinned, verify_pinned_file,
    verify_sha256, ModelPaths, WakeModel, WhisperSize,
};
pub use onnx::{init_onnx, session};
pub use resample::Resampler;
pub use source::{AudioSource, MicSource, WavSource};
pub use speaker::{
    enroll, fbank, verify, verify_segment, Embedder, SpeakerModel, Voiceprint, ACCEPT_THRESHOLD,
    FOLLOW_UP_FLOOR, FOLLOW_UP_MIN_SAMPLES, MIN_ACCEPT_MS, MIN_EMBED_SAMPLES, STOP_THRESHOLD,
    WINDOW_THRESHOLD,
};
pub use stt::{Lang, Stt, Transcriber};
pub use vad::{ProbSource, Segment, Segmenter, SegmenterCfg, Vad, VadPipeline};
pub use wake::{
    after_wake_word, closed_answer, contains_stop, enroll_wake_models, match_prefix, wake_detector,
    OwwWake, TranscriptWake, WakeDetector, WakeMatch, WakeWords, CLOSED_ANSWERS, WAKE_PROMPT,
};
pub use wake_verifier::{wake_windows, WakeVerifier};

/// Fréquence d'échantillonnage de toute la chaîne vocale.
pub const SAMPLE_RATE: u32 = 16_000;
/// Taille d'une trame : 512 échantillons = 32 ms, la taille attendue par Silero.
pub const FRAME: usize = 512;
