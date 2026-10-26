/** Voice engine state as reported by the Rust core. Mirrors the serde DTO in `src-tauri/src/voice.rs`. */
export type VoiceStateName = 'disabled' | 'idle' | 'listening' | 'verifying' | 'transcribing' | 'speaking';

/** Why the voice is disabled. */
export type VoiceDisabledReason =
  | 'notEnrolled'
  | 'micUnavailable'
  | 'modelsMissing'
  /** ONNX Runtime or a model failed to load although the files are present. */
  | 'engineUnavailable'
  /** The voiceprint could not be read from the keychain (not the same as "not enrolled"). */
  | 'profileUnreadable';

/** Payload of the `voice-event` Tauri event. */
export type VoiceEvent =
  | { kind: 'state'; state: VoiceStateName; reason?: VoiceDisabledReason }
  /** The voiceprint refused the speaker: nothing was transcribed, so there is never any text. */
  | { kind: 'rejected'; score: number }
  | { kind: 'utterance'; text: string; lang: string; score: number }
  /** A short closed-set answer the voiceprint could not check: shown apart, never a command. */
  | { kind: 'unverifiedAnswer'; text: string; lang: string }
  | { kind: 'awaitingCommand' }
  | { kind: 'stopRequested' }
  | { kind: 'error'; message: string }
  /** Voice level 0..1 (owner's microphone while listening, Ifa's speech while speaking), ≤ 16 per second, orb only. */
  | { kind: 'level'; level: number }
  /** A verified command arrived (its text goes to the bubble only); setup window only. */
  | { kind: 'commandAccepted' }
  /** Ifa listened for a command and none came (orb, bubble, setup): never any text. */
  | { kind: 'notHeard'; reason: VoiceNotHeardReason };

/** Why nothing was heard: voice refused, nothing understood, no speech in the window, a model failed. */
export type VoiceNotHeardReason = 'voice' | 'empty' | 'silence' | 'failed';
