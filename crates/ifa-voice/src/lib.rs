//! Chaîne vocale d'Ifa. Cette crate regroupe les briques audio ; ONNX Runtime est chargé
//! dynamiquement par [`init_onnx`] avant toute création de session.

mod error;
mod models;
mod onnx;

pub use error::VoiceError;
pub use models::{ModelPaths, WhisperSize};
pub use onnx::{init_onnx, session};
