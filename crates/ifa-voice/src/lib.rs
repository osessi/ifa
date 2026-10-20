//! Chaîne vocale d'Ifa. Cette crate regroupe les briques audio ; ONNX Runtime est chargé
//! dynamiquement par [`init_onnx`] avant toute création de session.

mod error;
mod models;
mod onnx;
mod resample;
mod ring;
mod source;

pub use error::VoiceError;
pub use models::{ModelPaths, WhisperSize};
pub use onnx::{init_onnx, session};
pub use resample::Resampler;
pub use ring::{Ring, RING_CAPACITY};
pub use source::{AudioSource, MicSource, WavSource};

/// Fréquence d'échantillonnage de toute la chaîne vocale.
pub const SAMPLE_RATE: u32 = 16_000;
/// Taille d'une trame : 512 échantillons = 32 ms, la taille attendue par Silero.
pub const FRAME: usize = 512;
