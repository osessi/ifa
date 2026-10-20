"""Chatterbox multilingue (Resemble AI, MIT), facultatif et désactivé par défaut.

Clone une voix à partir d'un clip de référence de Common Voice FR (CC0) :
`voice.speaker` est le chemin du clip relatif à `<root>/raw/common_voice_fr/`.
Exige l'extra `chatterbox` (torch 2.6, numpy<2), dans un environnement à part :
`uv run --no-dev --extra chatterbox …`. Chatterbox n'a pas de réglage de
vitesse : la vitesse est appliquée par étirement temporel.
"""

from __future__ import annotations

from functools import lru_cache
from pathlib import Path

import numpy as np

from . import model_dir

REFERENCE_DATASET = "common_voice_fr"


@lru_cache(maxsize=1)
def _load(directory: str):
    import torch
    from chatterbox.mtl_tts import ChatterboxMultilingualTTS

    device = "cuda" if torch.cuda.is_available() else "mps" if torch.backends.mps.is_available() else "cpu"
    return ChatterboxMultilingualTTS.from_local(directory, device)


def synth(voice, text: str, speed: float, root: Path | None) -> tuple[np.ndarray, int]:
    from ..synth import time_stretch

    model = _load(str(model_dir(root, voice.model)))
    reference = model_dir(root, REFERENCE_DATASET) / str(voice.speaker)
    wav = model.generate(text, language_id="fr", audio_prompt_path=str(reference))
    audio = wav.squeeze(0).detach().cpu().numpy().astype(np.float32)
    return time_stretch(audio, round(len(audio) / speed)), model.sr
