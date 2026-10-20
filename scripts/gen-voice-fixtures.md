# Génération des fixtures audio de la chaîne vocale

Les fichiers de `crates/ifa-voice/tests/fixtures/` sont produits par
`scripts/gen-voice-fixtures.py`. Ils sont versionnés ; on ne les régénère que si la liste
des fixtures change.

## Prérequis

- Un environnement Python avec `kokoro-onnx`, `gruut`, `piper-tts`, `numpy` et `soundfile`
  (le venv `spikes/voice/.venv`, local et non versionné, convient).
- Les modèles déjà téléchargés dans un dossier : `kokoro-v1.0.onnx`, `voices-v1.0.bin`,
  `fr_FR-upmc-medium.onnx` (+ son `.json`).

**Outils de génération uniquement** : `piper-tts` (GPL) et le phonémiseur espeak-ng embarqué par
`kokoro-onnx` (GPL) ne servent qu'à produire les fichiers ; ils ne sont jamais liés au code
ni livrés avec l'application.

## Commande

```sh
spikes/voice/.venv/bin/python scripts/gen-voice-fixtures.py \
  --models spikes/voice/models --out crates/ifa-voice/tests/fixtures
```

## Contenu

- Voix A (« owner ») : Kokoro `ff_siwis` (phonémiseur espeak-ng de kokoro-onnx ; vitesse 0,85 pour les commandes courtes, plus intelligibles). Voix B (« other ») : Piper
  `fr_FR-upmc-medium`. Aucune voix du système n'est utilisée.
- `owner_enroll_30s.wav` : huit phrases françaises lues (environ 35 s) pour l'enrôlement.
- Commandes : « Ifa, ouvre mes documents », « Ifa, quelle heure est-il ? »,
  « Hé Fa, mets de la musique », « Ifa, quel temps fait-il demain ? », « Fa, stop » (A) ;
  « Ifa, ouvre mes documents », « Ifa, envoie un message à Paul » (B).
- `ifa_speech_ref.wav` : phrase d'Ifa (voix A), référence pour l'annulation d'écho.
- `noise_fan_10s.wav` : bruit brun + rose + ronflement 50 Hz et harmoniques (graine fixe).
- `silence_5s.wav` : zéros.
- Tout est ramené à 16 kHz mono 16 bits (rééchantillonnage FFT), crête à 0,7, avec 0,2 s
  de silence avant et 0,3 s après chaque commande. Total : environ 2,3 Mo.

Licences et attribution : `crates/ifa-voice/tests/fixtures/README.md`.

## Vérification d'intelligibilité

Chaque fixture a été transcrite avec Whisper small (voir le rapport de la tâche). La sortie de
Piper varie légèrement d'une exécution à l'autre : après régénération, retranscrire
`other_*.wav` et relancer jusqu'à obtenir le texte attendu.
