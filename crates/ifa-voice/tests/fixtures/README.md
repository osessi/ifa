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
| `oww_golden_owner_ifa_cmd_1.json`, `oww_tiny_scores_owner_ifa_cmd_1.json` | derived from `owner_ifa_cmd_1.wav` by `scripts/gen-oww-fixtures.py` | same as `owner_ifa_cmd_1.wav` |
| `oww_tiny_classifier.onnx`, `oww_test_*.onnx` | `scripts/gen-oww-fixtures.py` (seeded random weights; minimal graphs) | no third-party rights |

## openWakeWord parity fixtures

Reference outputs of the Python pipeline (`tools/wakeword`), checked by the `#[ignore]` tests
of `tests/wake.rs` (`embedder_matches_python_golden`, `oww_wake_matches_python_scores`):

- `oww_golden_owner_ifa_cmd_1.json`: streamed embeddings of `owner_ifa_cmd_1.wav` and the
  primed window (`python -m ifa_ww golden`), computed with openWakeWord v0.5.1's
  `melspectrogram.onnx` and `embedding_model.onnx` (SHA-256 pinned in `scripts/models.json`);
- `oww_tiny_classifier.onnx` (19 KB): a `WakeNet(layer_dim=3, n_blocks=0)` with seeded random
  weights, exported like the real models (input `[1, 16, 96]`, output `[1, 1]`); it detects
  nothing meaningful and only serves parity tests;
- `oww_tiny_scores_owner_ifa_cmd_1.json`: that classifier's per-chunk scores over the stream
  (primed window, 5 warm-up scores at 0).
- `oww_test_no_meta.onnx`, `oww_test_bad_threshold.onnx`, `oww_test_bad_shape.onnx`
  (< 1 KB): models the runtime must refuse (no `ifa.*` metadata, `ifa.threshold` 1.5, input
  `[1, 16, 32]`).

`owner_vodun_*.wav` (ordinary sentences about Fa that must never wake) and
`owner_ifa_pause_cmd.wav` (« Ifa », 500 ms of silence, then the command) are Kokoro `ff_siwis`
like the other `owner_*` files, generated with `scripts/gen-voice-fixtures.py --only …`.

The committed files were generated with torch 2.2.2, onnx 1.19.1 and onnxruntime 1.23.2 (CPU).
The `#[ignore]` tests check the recorded SHA-256 of the WAV and of the classifier and report a
stale fixture if either changed. Regenerate them (only needed when the feature semantics or
those files change) with:

    cd tools/wakeword && uv run --extra train python ../../scripts/gen-oww-fixtures.py \
        --models <folder with the two feature models>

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
