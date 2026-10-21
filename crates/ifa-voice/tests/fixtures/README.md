# Fixtures audio de test

**Licence : le code du dépôt n'est pas couvert par la licence de ce dossier, et réciproquement.
La licence du dépôt ne s'applique pas à `tests/fixtures/`.**
Ces fichiers sont réservés aux tests : ils ne doivent **jamais** être embarqués dans
l'application ni inclus dans un paquet livré.

Fichiers WAV 16 kHz, mono, 16 bits, entièrement synthétiques (aucun enregistrement de
personne réelle). Liste, locuteur et texte de chaque fichier : `manifest.json`.
Génération : `scripts/gen-voice-fixtures.py` (voir `scripts/gen-voice-fixtures.md`).

| Fichiers | Origine | Licence |
|---|---|---|
| `owner_*.wav`, `ifa_speech_ref.wav` | Kokoro v1.0, voix `ff_siwis` | **CC BY 4.0** (données de la voix) ; poids du modèle Apache-2.0 |
| `other_*.wav` | Piper, voix `fr_FR-upmc-medium` | **CC BY-SA 4.0** |
| `noise_fan_10s.wav`, `silence_5s.wav` | calculés par le script (bruit brun et rose, ronflement 50 Hz ; silence) | aucun droit tiers |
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

- **Voix `ff_siwis` de Kokoro** : modèle Kokoro-82M de hexgrad
  (https://huggingface.co/hexgrad/Kokoro-82M, poids Apache-2.0), exporté en ONNX par le
  projet kokoro-onnx (https://github.com/thewh1teagle/kokoro-onnx). Les données de la voix
  `ff_siwis` proviennent du corpus **SIWIS French Speech Synthesis Database** (Honnet, Lazaridis,
  Garner et Goldman, Idiap Research Institute, 2017 ; https://datashare.ed.ac.uk/handle/10283/2353),
  sous licence **CC BY 4.0** : https://creativecommons.org/licenses/by/4.0/legalcode
- **Voix `fr_FR-upmc-medium` de Piper** : projet Piper de Rhasspy / Open Home Foundation
  (https://huggingface.co/rhasspy/piper-voices, fiche : `fr/fr_FR/upmc/medium/MODEL_CARD`),
  entraînée sur le jeu de données **UPMC Pierre/Jessica** de MaryTTS
  (https://github.com/marytts/upmc-pierre-data), licence **CC BY-SA 4.0** :
  https://creativecommons.org/licenses/by-sa/4.0/legalcode . Les fichiers `other_*.wav`
  en sont des adaptations et restent diffusés sous CC BY-SA 4.0 (partage dans les mêmes
  conditions).

## Modifications apportées

Les enregistrements originaux ne sont pas redistribués : les fichiers sont des signaux **synthétisés**
par ces modèles à partir de textes écrits pour ce projet, puis **rééchantillonnés** à 16 kHz,
passés en mono 16 bits, **normalisés** en amplitude (crête 0,7) et encadrés de courts silences.
