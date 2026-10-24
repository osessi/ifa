# Third-party code origins

Ifa reuses permissively licensed source code from two projects. Every Ifa file that contains ported or
adapted code is listed below with its upstream file, the upstream commit it was read from, the licence and
the copyright line. Only source code is reused: the names, logos, characters, icons, sounds and images of
these projects are not licensed and are never copied.

Spike code is throwaway: when a task moves it into a crate (S2's paste code goes to `crates/ifa-dictation` in Task A3, which also ports Handy `paste_tx/mod.rs`, `paste_tx/windows.rs` and `secure_input.rs`), that task adds the new paths.

Copyleft or non-commercial code (for example VoiceInk, GPL-3.0) is never read into this tree.

| Ifa file | Upstream | Commit | Licence | Copyright |
|---|---|---|---|---|
| `spikes/s2-paste/src/mac.rs` (promise provider, transient markers) | Handy `src-tauri/src/paste_tx/macos.rs` | `5a9451e70aedc90648ce2befd9d7e0304746f9c1` | MIT | Copyright (c) 2025 CJ Pais |
| `spikes/s2-paste/src/mac.rs` (full clipboard snapshot and restore, `takes_text`) | Coucou `NotchBuddy/Sources/App/FlowDictation.swift` (`FlowPaste`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `spikes/s2-paste/src/win.rs` | Coucou `windows/src-tauri/src/flow/paste.rs`, `windows/src-tauri/src/flow/os_windows.rs` (`send_paste`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-dictation/src/text.rs` (snippets behind marks, whole-word replacements; `Style`, `AppStyle`) | Coucou `windows/src-tauri/src/flow/text.rs`, `windows/src-tauri/src/flow/store.rs` | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-dictation/src/text.rs` (fuzzy dictionary, filler words, stutters) | Handy `src-tauri/src/audio_toolkit/text.rs` | `5a9451e70aedc90648ce2befd9d7e0304746f9c1` | MIT | Copyright (c) 2025 CJ Pais |
| `crates/ifa-dictation/src/stats.rs` | Coucou `windows/src-tauri/src/flow/text.rs` (numbers, `Day`, `streak`), `windows/src-tauri/src/flow/store.rs` (`DayStats`, `Stats`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-dictation/tests/text.rs`, `crates/ifa-dictation/tests/stats.rs` (some cases) | Coucou `windows/src-tauri/src/flow/text.rs` tests; Handy `src-tauri/src/audio_toolkit/text.rs` tests | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d`; `5a9451e70aedc90648ce2befd9d7e0304746f9c1` | MIT | Copyright (c) 2026 Louis Raillé; Copyright (c) 2025 CJ Pais |
| `crates/ifa-dictation/src/keys.rs` (hold / double tap / chord / Esc state machine, `DictKey`) | Coucou `windows/src-tauri/src/flow/logic.rs`, `NotchBuddy/Sources/App/FlowKeyLogic.swift` | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-dictation/src/macos/listen.rs` (key, Esc and other-key mapping) | Coucou `NotchBuddy/Sources/App/FlowDictation.swift` | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-dictation/src/windows/listen.rs` (`WH_KEYBOARD_LL` hook thread, `is_modifier`, injected events ignored) | Coucou `windows/src-tauri/src/flow/os_windows.rs` | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-dictation/tests/keys.rs` (some cases) | Coucou `windows/src-tauri/src/flow/logic.rs` tests | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-meeting/src/recorder.rs` (`WavWriter`, `read_wav`; two channels written as they come, mic-only when the computer's sound is missing) | Coucou `windows/src-tauri/src/speech/audio.rs`, `windows/src-tauri/src/notes/mod.rs` (`Channel`, `start_inner`, `stop`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-meeting/src/device.rs` (capture thread, `system_device`, stream building and sample conversion) | Coucou `windows/src-tauri/src/speech/audio.rs` (`Capture`, `system_device`, `build_stream`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-meeting/src/echo.rs` | Coucou `NotchBuddy/Sources/App/NoteEcho.swift` (`levels`, `analyze`, `isEcho`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-meeting/tests/recorder.rs` (WAV round-trip case) | Coucou `windows/src-tauri/src/speech/audio.rs` tests | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-meeting/src/transcript.rs` (`assign` → `voice_of`, `lines`, `removing_echo`, `build`, `build_room`; the call-or-room choice of `transcribe_recording`) | Coucou `windows/src-tauri/src/notes/builder.rs`, `windows/src-tauri/src/notes/mod.rs` (`transcript`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-meeting/tests/transcript.rs` (some cases) | Coucou `windows/src-tauri/src/notes/builder.rs` tests | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-dictation/src/paste.rs` (receipt wait: reads after the chord only, quiet period, cap, guarded restore) | Handy `src-tauri/src/paste_tx/mod.rs` | `5a9451e70aedc90648ce2befd9d7e0304746f9c1` | MIT | Copyright (c) 2025 CJ Pais |
| `crates/ifa-dictation/src/macos/paste.rs` (promise provider, transient markers) | Handy `src-tauri/src/paste_tx/macos.rs` | `5a9451e70aedc90648ce2befd9d7e0304746f9c1` | MIT | Copyright (c) 2025 CJ Pais |
| `crates/ifa-dictation/src/macos/paste.rs` (full snapshot and restore of every item and type) | Coucou `NotchBuddy/Sources/App/FlowDictation.swift` (`FlowPaste`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-dictation/src/macos/secure.rs` (Secure Input detection) | Handy `src-tauri/src/secure_input.rs` | `5a9451e70aedc90648ce2befd9d7e0304746f9c1` | MIT | Copyright (c) 2025 CJ Pais |
| `crates/ifa-dictation/src/macos/secure.rs` (focus check, `takes_text`) | Coucou `NotchBuddy/Sources/App/FlowDictation.swift` (`FlowPaste`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-dictation/src/windows/paste.rs` (full-format snapshot, delayed render, history and cloud opt-out, guarded restore) | Handy `src-tauri/src/paste_tx/windows.rs` | `5a9451e70aedc90648ce2befd9d7e0304746f9c1` | MIT | Copyright (c) 2025 CJ Pais |
| `crates/ifa-dictation/src/windows/paste.rs` (`SendInput` Ctrl+V) | Coucou `windows/src-tauri/src/flow/os_windows.rs` (`send_paste`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-dictation/tests/paste.rs` (some cases) | Handy `src-tauri/src/paste_tx/mod.rs` tests | `5a9451e70aedc90648ce2befd9d7e0304746f9c1` | MIT | Copyright (c) 2025 CJ Pais |
| `apps/desktop/src-tauri/src/band.rs` (top-centre placement of a never-focused, always-on-top window; notch measure from the auxiliary areas, 184 pt fallback) | Coucou `windows/src-tauri/src/island.rs`, `NotchBuddy/Sources/CoucouKit/IslandScreenGeometry.swift` | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `apps/desktop/src/band/fsm.ts` (states that fold on their own, states held while an answer waits) | Coucou `windows/src/island/fsm.ts`, `NotchBuddy/Sources/App/IslandStateMachine.swift` | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `apps/desktop/src/orb/dropLook.ts` (drag-over and drop choreography: phase timings, mouth openings, easings, squeeze keyframes of the gulp and the chew) | Coucou `NotchBuddy/Sources/App/UploadSequenceEngine.swift`, `NotchBuddy/Sources/App/FileDropView.swift` | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `apps/desktop/src-tauri/src/drops.rs` (drop zones that accept file URLs only, drop → paths) | Coucou `NotchBuddy/Sources/App/FileDropView.swift` | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `apps/desktop/src/orb/dropLook.ts` (drag-over and drop choreography: phase timings, mouth openings, easings, squeeze keyframes of the gulp and the chew) | Coucou `NotchBuddy/Sources/App/UploadSequenceEngine.swift`, `NotchBuddy/Sources/App/FileDropView.swift` | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `apps/desktop/src-tauri/src/drops.rs` (drop zones that accept file URLs only, drop → paths) | Coucou `NotchBuddy/Sources/App/FileDropView.swift` | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-platform/src/macos/vitals.rs` (processor ticks, internal battery, top process since the last reading) | Coucou `NotchBuddy/Sources/App/MachineVitals.swift` (`cpuTicks`, `readBattery`, `topProcessNames`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-platform/src/vitals.rs` (`display_name`: helpers read as their app) | Coucou `NotchBuddy/Sources/App/MachineVitals.swift` (`displayName`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-voice/src/asr.rs` (`split_for_model`: cut at the quietest 100 ms of the last 8 s) | Coucou `windows/src-tauri/src/speech/audio.rs` (`split_for_model`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-voice/src/asr.rs` (`words_from_tokens`; Parakeet recognizer and diarizer configuration, model file URLs) | Coucou `windows/src-tauri/src/speech/mod.rs` (`words_from_tokens`, `recognizer`, `diarize`, `PARAKEET`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-voice/src/asr.rs` (unit test `tokens_make_words_with_their_times`), `crates/ifa-voice/tests/asr.rs` (pause-cut case) | Coucou `windows/src-tauri/src/speech/mod.rs` and `speech/audio.rs` tests | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `scripts/stt-models.json` (per-language FLEURS error rates `werFr`/`werEn`, reference CPU speeds `speedReference`, language lists; the fields streaming / timestamps / languages per model), `apps/brain/src/models/sttLibrary.ts` (which model families to offer) | Handy `src-tauri/src/catalog/catalog.json`, `src-tauri/src/managers/model.rs` (`ModelInfo`) | `5a9451e70aedc90648ce2befd9d7e0304746f9c1` | MIT | Copyright (c) 2025 CJ Pais |
| `apps/desktop/src-tauri/src/zone.rs` (capture → keep → paste / copy / annotate / ask flow; target app brought back, 250 ms before ⌘V, owner's clipboard restored 1.5 s later unless changed) | Coucou `NotchBuddy/Sources/App/ScreenCapture.swift` (`ScreenCapture`, `CapturePaste.paste`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-screen/src/macos/clipboard.rs` (PNG item, transient markers, snapshot and guarded restore) | Coucou `NotchBuddy/Sources/App/ScreenCapture.swift` (`CapturePaste.put`, `snapshot`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `crates/ifa-screen/src/windows/clipboard.rs` (`SendInput` Ctrl+V) | Coucou `windows/src-tauri/src/flow/os_windows.rs` (`send_paste`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `apps/desktop/src/zone/annotate.ts` (marks in image proportions, arrow head 1/7 turn × 5 line widths, line width max(3, width / 300), rounded boxes, pen strokes) | Coucou `NotchBuddy/Sources/App/ScreenCapture.swift` (`CaptureAnnotationView`: `Mark`, `draw`, `arrow`, `render`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |
| `apps/desktop/src/zone/ZoneEditor.tsx` (three tools, four inks, undo, render at full size) | Coucou `NotchBuddy/Sources/App/ScreenCapture.swift` (`CaptureAnnotationView`: `toolbar`, `render`) | `47d1c2da12bf1dce8fb28b825757d497c1e1d88d` | MIT | Copyright (c) 2026 Louis Raillé |

## Licences

Coucou (https://github.com/louis-cfm/coucou) and Handy (https://github.com/cjpais/Handy) are both
distributed under the MIT License, with these copyright lines:

- Coucou: `Copyright (c) 2026 Louis Raillé`
- Handy: `Copyright (c) 2025 CJ Pais`

The licence text, identical for both apart from the copyright line:

```text
MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Models and native libraries (speech recognition, step 12)

Downloaded or linked, not ported code; pinned in `scripts/models.json` and credited in « À propos ».

- **NVIDIA Parakeet TDT 0.6B v3** (`parakeet-tdt-0.6b-v3-*`, the « Dictée et réunions » pack):
  © NVIDIA, licensed under CC-BY-4.0 (https://creativecommons.org/licenses/by/4.0/), source
  https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3. Changes: exported to ONNX and quantised to
  int8 by the sherpa-onnx project (https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8,
  revision `2bda32ec70b097a55adaa07d9a7173915b43cc78`); Ifa uses the files unchanged.
- **pyannote segmentation 3.0** (`pyannote-segmentation-3.0.onnx`): MIT, Copyright (c) 2022 CNRS
  (https://huggingface.co/pyannote/segmentation-3.0); ONNX export by the sherpa-onnx project
  (https://huggingface.co/csukuangfj/sherpa-onnx-pyannote-segmentation-3-0, revision
  `9403a6902bb58e3d5ae8c7e77c3422de279db2e0`).
- **WeSpeaker ResNet34 (VoxCeleb)**: CC-BY-4.0, already shipped for the voiceprint.
- **sherpa-onnx 2.0.0** (crates `sherpa-onnx`, `sherpa-onnx-sys` and their prebuilt static
  libraries, https://github.com/k2-fsa/sherpa-onnx): Apache-2.0, by the k2-fsa project (no
  copyright line in its licence file). The static libraries linked into Ifa also carry: ONNX Runtime 1.28.2
  (MIT, Copyright (c) Microsoft Corporation, with its own third-party notices as for the 1.23.2
  library Ifa already ships), kaldi-native-fbank and kaldi-decoder (Apache-2.0), OpenFst-derived
  code (Apache-2.0), sentencepiece (Apache-2.0), utf8proc (MIT) and kissfft (BSD-3-Clause).

### Transcription library (A4b)

Offered in « Réglages › Transcription », downloaded only on the owner's click from the pinned
revisions in `scripts/models.json` (each entry's `note` carries the attribution below); Ifa uses
the files unchanged. ONNX exports and int8 quantisation are by the sherpa-onnx project
(https://huggingface.co/csukuangfj, https://huggingface.co/csukuangfj2), the whisper.cpp
conversions by the whisper.cpp project (https://huggingface.co/ggerganov/whisper.cpp).

- **NVIDIA Parakeet TDT 0.6B v2** and **NVIDIA Canary 180M Flash**: © NVIDIA, CC-BY-4.0
  (https://huggingface.co/nvidia/parakeet-tdt-0.6b-v2, https://huggingface.co/nvidia/canary-180m-flash).
- **NVIDIA Nemotron 3.5 ASR Streaming 0.6B**: © NVIDIA Corporation, OpenMDW License 1.1
  (https://openmdw.ai/license/1-1/; https://huggingface.co/nvidia/nemotron-3.5-asr-streaming-0.6b).
  Ifa does not redistribute the weights; a copy of the licence goes with any bundle that would.
- **NVIDIA Nemotron Speech Streaming EN 0.6B**: Licensed by NVIDIA Corporation under the NVIDIA Open
  Model License (https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/;
  https://huggingface.co/nvidia/nemotron-speech-streaming-en-0.6b). Commercial use allowed; the
  model's guardrails are not altered.
- **Cohere Transcribe 03-2026**: Apache-2.0, Cohere (https://huggingface.co/CohereLabs/cohere-transcribe-03-2026).
- **Moonshine Tiny and Base (English)**: MIT, Copyright (c) 2025 Useful Sensors, Inc. (dba Moonshine
  AI). Only the English models are MIT; the other languages' models are under the non-commercial
  Moonshine Community License and are not offered.
- **SenseVoice Small**: Alibaba Group, FunASR Model Open Source License 1.1
  (https://github.com/modelscope/FunASR/blob/main/MODEL_LICENSE). Attribution required; the licence
  presents the model as « for reference and learning », can be revised unilaterally and ends on
  disparagement, so Ifa offers it only as « usage personnel » (hidden by default, downloaded after
  the owner's explicit click). No French.
- **Whisper tiny, base, small, medium, large-v3, large-v3-turbo**: MIT, OpenAI (ggml files from
  whisper.cpp at revision `5359861c739e955e79d9a303bcbc70fb988958b1`).
- **Whisper large-v3 French distil (16 decoder layers)**: MIT, by Bofeng Huang
  (https://huggingface.co/bofenghuang/whisper-large-v3-french-distil-dec16), ggml q5_0 by the author.

Considered and left out: Canary 1B v2 and 1B Flash (CC-BY-4.0, but no sherpa-onnx export from the
project itself, only unreviewed third-party ones), Canary 1B (CC-BY-NC-4.0), Qwen3-ASR (Apache-2.0,
tokenizer folder layout; weaker in French than Parakeet), Kyutai STT (CC-BY-4.0, needs a third
runtime), Voxtral Mini 3B / 4B Realtime (Apache-2.0, 4–5 GB, no runtime in Ifa), non-English
Moonshine (non-commercial).
