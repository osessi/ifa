# Generating the voice pipeline's audio fixtures

The files in `crates/ifa-voice/tests/fixtures/` are produced by
`scripts/gen-voice-fixtures.py`. They are versioned; they are only regenerated if the list
of fixtures changes.

## Prerequisites

- A Python environment with `kokoro-onnx`, `piper-tts`, `numpy` and `soundfile`
  (the `spikes/voice/.venv` venv, local and unversioned, works).
- The models already downloaded into a folder: `kokoro-v1.0.onnx`, `voices-v1.0.bin`,
  `fr_FR-upmc-medium.onnx` (+ its `.json`).

**Generation tools only**: `piper-tts` (GPL) and the espeak-ng phonemiser bundled with
`kokoro-onnx` (GPL) are only used to produce the files; they are never linked into the code
or shipped with the application.

## Command

```sh
spikes/voice/.venv/bin/python scripts/gen-voice-fixtures.py \
  --models spikes/voice/models --out crates/ifa-voice/tests/fixtures
```

## Contents

- Voice A ("owner"): Kokoro `ff_siwis` (kokoro-onnx's espeak-ng phonemiser; speed 0.85 for short commands, more intelligible). Voice B ("other"): Piper
  `fr_FR-upmc-medium`. No system voice is used.
- `owner_enroll_30s.wav`: eight French sentences read aloud (about 35 s) for enrolment.
- Commands: « Ifa, ouvre mes documents », « Ifa, quelle heure est-il ? »,
  « Hé Fa, mets de la musique », « Ifa, quel temps fait-il demain ? », « Fa, stop » (A);
  « Ifa, ouvre mes documents », « Ifa, envoie un message à Paul » (B).
  (Open my documents / what time is it / put on some music / what's the weather tomorrow / stop / send a message to Paul.)
- `ifa_speech_ref.wav`: a phrase spoken by Ifa (voice A), reference for echo cancellation.
- `noise_fan_10s.wav`: brown + pink noise + 50 Hz hum and harmonics (fixed seed).
- `silence_5s.wav`: zeros.
- Everything is brought to 16 kHz mono 16-bit (FFT resampling), peak at 0.7, with 0.2 s
  of silence before and 0.3 s after each command. Total: about 2.3 MB.

Licences and attribution: `crates/ifa-voice/tests/fixtures/README.md`.

## Intelligibility check

Each fixture was transcribed with Whisper small (see the task report). Piper's output
varies slightly from one run to the next: after regenerating, re-transcribe
`other_*.wav` and rerun until the expected text is obtained.
