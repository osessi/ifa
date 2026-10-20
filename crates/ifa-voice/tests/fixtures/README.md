# Fixtures audio de test

Fichiers WAV 16 kHz, mono, 16 bits, entièrement synthétiques (aucun enregistrement de
personne réelle). Liste, locuteur et texte de chaque fichier : `manifest.json`.
Génération : `scripts/gen-voice-fixtures.py` (voir `scripts/gen-voice-fixtures.md`).

| Locuteur | Origine | Fichiers |
|---|---|---|
| `owner` (voix A) | Kokoro v1.0, voix `ff_siwis` | `owner_*.wav`, `ifa_speech_ref.wav` |
| `other` (voix B) | Piper, voix `fr_FR-upmc-medium` | `other_*.wav` |
| `none` | généré par calcul (bruit brun et rose, ronflement 50 Hz ; silence) | `noise_fan_10s.wav`, `silence_5s.wav` |

## Licences et attribution

- **Kokoro-82M** (poids du modèle) : licence Apache-2.0. Voix `ff_siwis` : dérivée du jeu
  de données SIWIS (voix française), licence CC BY 4.0 ; attribution requise.
  Modèle : https://huggingface.co/hexgrad/Kokoro-82M, export ONNX : kokoro-onnx.
- **Piper, voix `fr_FR-upmc-medium`** : jeu de données UPMC Pierre/Jessica
  (https://github.com/marytts/upmc-pierre-data), licence CC BY-SA 4.0 selon la fiche du
  modèle (https://huggingface.co/rhasspy/piper-voices). Les fichiers `other_*.wav` sont
  des sorties de synthèse de cette voix : ils sont donc diffusés sous CC BY-SA 4.0.
  Piper lui-même n'est pas livré dans l'application ; il ne sert qu'à produire ces fichiers.
- Les fichiers de bruit et de silence sont générés par le script et ne portent aucun droit tiers.

Ces fixtures servent uniquement aux tests et ne sont pas embarquées dans l'application.
