"""Piper (`piper-tts`, GPL-3.0) : outil d'entraînement uniquement, jamais livré."""

from __future__ import annotations

from functools import lru_cache
from pathlib import Path

import numpy as np

from . import model_dir


@lru_cache(maxsize=4)
def _load(path: str):
    from piper import PiperVoice

    return PiperVoice.load(path, config_path=path + ".json")


def synth(voice, text: str, speed: float, root: Path | None) -> tuple[np.ndarray, int]:
    from piper import SynthesisConfig

    [onnx] = sorted(model_dir(root, voice.model).glob("*.onnx"))
    pv = _load(str(onnx))
    cfg = SynthesisConfig(speaker_id=voice.speaker, length_scale=1.0 / speed)
    chunks = [c.audio_float_array for c in pv.synthesize(text, syn_config=cfg)]
    if not chunks:
        raise RuntimeError(f"{voice.id} : aucun son pour {text!r}")
    return np.concatenate(chunks).astype(np.float32), pv.config.sample_rate
