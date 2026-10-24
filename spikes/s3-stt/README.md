# Spike S3: speech-to-text runtime on Intel

Standalone Cargo package (own empty `[workspace]`). Report: `docs/spikes/2026-10-step12-s3.md`.

Build (cmake on `PATH`, build output outside the iCloud-synced Desktop):

    CARGO_TARGET_DIR=~/Library/Caches/ifa-build/s3-target cargo build --release -j 2

Inputs (nothing here is committed audio or models):

- `S3_PARAKEET`: the extracted `sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8` folder.
- `S3_IFA_MODELS`: a folder with `silero_vad.onnx`, `ggml-small-q5_1.bin` and
  `libonnxruntime.1.23.2.dylib` (symlinks to Ifa's own files are fine).
- Long test audio: `python3 -I gen_audio.py meeting.txt <out_dir> 3` synthesises a 3-voice
  French meeting with macOS `say` (invented names, no real person).

Runs: see the header of `src/main.rs`. Scoring: `python3 -I wer.py <ref> <hyp>` (one utterance
per line) and `python3 -I der.py <turns.tsv> <diar output>`.
