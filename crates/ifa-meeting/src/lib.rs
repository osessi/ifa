//! Meeting notes: recorder, echo filter, transcript by speaker and retention.

pub mod device;
pub mod echo;
pub mod recorder;
pub mod retention;

pub use device::{loopback_supported, system_device, CpalBackend};
pub use echo::EchoFilter;
pub use recorder::{
    read_wav, AudioBackend, Recorder, Recording, Sink, StreamGuard, SystemAudio, WavWriter,
};
pub use retention::{sweep, Retention};

/// Rate of the recorded files and of the speech models.
pub const SAMPLE_RATE: u32 = 16_000;

#[derive(Debug)]
pub enum MeetingError {
    /// The meeting folder or a WAV file could not be written.
    Io(std::io::Error),
    /// The microphone could not be opened (no device, permission refused, bad format).
    Microphone(String),
}

impl std::fmt::Display for MeetingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "meeting file error: {e}"),
            Self::Microphone(e) => write!(f, "microphone unavailable: {e}"),
        }
    }
}

impl std::error::Error for MeetingError {}

impl From<std::io::Error> for MeetingError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
