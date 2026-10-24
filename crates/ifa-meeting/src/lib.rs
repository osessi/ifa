//! Meeting notes: recorder, echo filter, transcript by speaker and retention.
//!
//! # Contract for the caller (desktop meeting service)
//!
//! 1. **Register the meeting id as pending before [`Recorder::start`]** (persist it in
//!    `<app_data>/meetings/pending.json` first). [`sweep`] with the default
//!    [`Retention::DeleteAfterTranscript`] deletes every folder not listed as pending, so a crash
//!    mid-meeting would otherwise lose the audio before it is transcribed.
//! 2. **Call [`Recorder::start`] off the main thread.** It may block about 65 s: up to 5 s for
//!    the microphone, then up to 60 s while macOS shows the system-audio prompt.
//! 3. **Start only from an owner act**: the « Enregistrer la réunion » click or the owner's
//!    verified voice command. Never from launch, a timer, focus or an event (a meeting proposal
//!    only proposes): opening the loopback is what shows the system-audio prompt.
//! 4. **Transcribe on a background thread below normal priority** ([`transcribe_recording`]
//!    takes minutes for a long meeting), then call [`finish`] with the store that writes the
//!    transcript to the encrypted database: the audio is deleted only after that store succeeds,
//!    and the meeting id leaves `pending.json` only then.

pub mod device;
pub mod echo;
pub mod recorder;
pub mod retention;
pub mod transcript;

pub use device::{loopback_supported, system_device, CpalBackend};
pub use echo::EchoFilter;
pub use recorder::{
    read_wav, AudioBackend, Recorder, Recording, Sink, StreamGuard, SystemAudio, WavWriter,
};
pub use retention::{sweep, Retention};
pub use transcript::{
    build, build_room, finish, silent_gaps, transcribe_recording, Diarize, Line, OwnerCheck,
    Transcript, IFA, ME,
};

/// Rate of the recorded files and of the speech models.
pub const SAMPLE_RATE: u32 = 16_000;

#[derive(Debug)]
pub enum MeetingError {
    /// The meeting folder or a WAV file could not be written.
    Io(std::io::Error),
    /// The microphone could not be opened (no device, permission refused, bad format).
    Microphone(String),
    /// The recogniser failed (missing or corrupt model files, decoding error).
    Asr(String),
    /// The encrypted store refused the transcript; the audio is kept.
    Store(String),
}

impl std::fmt::Display for MeetingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "meeting file error: {e}"),
            Self::Microphone(e) => write!(f, "microphone unavailable: {e}"),
            Self::Asr(e) => write!(f, "transcription failed: {e}"),
            Self::Store(e) => write!(f, "transcript not stored: {e}"),
        }
    }
}

impl std::error::Error for MeetingError {}

impl From<std::io::Error> for MeetingError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
