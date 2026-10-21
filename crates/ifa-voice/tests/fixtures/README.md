# Test audio fixtures

**Licence: the repository's code is not covered by the licence of this folder, and vice versa.
The repository's licence does not apply to `tests/fixtures/`.**
These files are reserved for tests: they must **never** be embedded in
the application or included in a shipped package.

16 kHz, mono, 16-bit WAV files, entirely synthetic (no recording of a
real person). List, speaker and text of each file: `manifest.json`.
Generation: `scripts/gen-voice-fixtures.py` (see `scripts/gen-voice-fixtures.md`).

| Files | Origin | Licence |
|---|---|---|
| `owner_*.wav`, `ifa_speech_ref.wav` | Kokoro v1.0, voice `ff_siwis` | **CC BY 4.0** (voice data); model weights Apache-2.0 |
| `other_*.wav` | Piper, voice `fr_FR-upmc-medium` | **CC BY-SA 4.0** |
| `noise_fan_10s.wav`, `silence_5s.wav` | computed by the script (brown and pink noise, 50 Hz hum; silence) | no third-party rights |

## Attribution

- **Kokoro `ff_siwis` voice**: Kokoro-82M model by hexgrad
  (https://huggingface.co/hexgrad/Kokoro-82M, Apache-2.0 weights), exported to ONNX by the
  kokoro-onnx project (https://github.com/thewh1teagle/kokoro-onnx). The data of the `ff_siwis`
  voice comes from the **SIWIS French Speech Synthesis Database** corpus (Honnet, Lazaridis,
  Garner and Goldman, Idiap Research Institute, 2017; https://datashare.ed.ac.uk/handle/10283/2353),
  under the **CC BY 4.0** licence: https://creativecommons.org/licenses/by/4.0/legalcode
- **Piper `fr_FR-upmc-medium` voice**: Piper project by Rhasspy / Open Home Foundation
  (https://huggingface.co/rhasspy/piper-voices, model card: `fr/fr_FR/upmc/medium/MODEL_CARD`),
  trained on the MaryTTS **UPMC Pierre/Jessica** dataset
  (https://github.com/marytts/upmc-pierre-data), **CC BY-SA 4.0** licence:
  https://creativecommons.org/licenses/by-sa/4.0/legalcode . The `other_*.wav` files
  are adaptations of it and remain distributed under CC BY-SA 4.0 (share-alike).

## Modifications made

The original recordings are not redistributed: the files are signals **synthesised**
by these models from texts written for this project, then **resampled** to 16 kHz,
converted to 16-bit mono, amplitude-**normalised** (peak 0.7) and framed by short silences.
