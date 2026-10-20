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
