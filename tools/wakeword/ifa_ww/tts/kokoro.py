"""Kokoro-82M via `kokoro-onnx` (CPU, langue `fr-fr`). Poids Apache-2.0 ;
phonémiseur espeak-ng (GPL) : outil d'entraînement uniquement."""

from __future__ import annotations

from functools import lru_cache
from pathlib import Path

import numpy as np

from . import model_dir

MODEL_FILE = "kokoro-v1.0.onnx"
VOICES_FILE = "voices-v1.0.bin"
# Mot isolé net (vérifié au spectrogramme), mais pas de vraie pause aux
# virgules : les positifs découpés sont dits seuls, sans phrase porteuse.
CLEAN_ISOLATED = True


@lru_cache(maxsize=1)
def _load(directory: str):
    from kokoro_onnx import Kokoro

    return Kokoro(str(Path(directory) / MODEL_FILE), str(Path(directory) / VOICES_FILE))


def synth(voice, text: str, speed: float, root: Path | None, seed: int | None = None) -> tuple[np.ndarray, int]:
    kokoro = _load(str(model_dir(root, voice.model)))
    audio, sr = kokoro.create(text, voice=voice.speaker, speed=speed, lang="fr-fr")
    return np.asarray(audio, dtype=np.float32), sr
