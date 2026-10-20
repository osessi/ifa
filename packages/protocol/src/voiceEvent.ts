/** Voice engine state as reported by the Rust core. Mirrors the serde DTO in `src-tauri/src/voice.rs`. */
export type VoiceStateName = 'disabled' | 'idle' | 'listening' | 'verifying' | 'transcribing' | 'speaking';

/** Why the voice is disabled. */
export type VoiceDisabledReason = 'notEnrolled' | 'micUnavailable' | 'modelsMissing';

/** Payload of the `voice-event` Tauri event. */
export type VoiceEvent =
  | { kind: 'state'; state: VoiceStateName; reason?: VoiceDisabledReason }
  /** The voiceprint refused the speaker: nothing was transcribed, so there is never any text. */
  | { kind: 'rejected'; score: number }
  | { kind: 'utterance'; text: string; lang: string; score: number }
  | { kind: 'awaitingCommand' }
  | { kind: 'stopRequested' }
  | { kind: 'error'; message: string };
