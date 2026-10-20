"""Moteur factice pour les tests : sinus modulé, sans modèle ni téléchargement.

Durée = `BASE_SECONDS / speed` ; fréquence tirée (de façon stable) du texte et
du locuteur. Le locuteur `"fail"` lève une erreur (test des voix en échec).
"""

from __future__ import annotations

import zlib
from pathlib import Path

import numpy as np

SAMPLE_RATE = 16_000
BASE_SECONDS = 0.6


def synth(voice, text: str, speed: float, root: Path | None) -> tuple[np.ndarray, int]:
    if voice.speaker == "fail":
        raise RuntimeError(f"voix factice en échec : {voice.id}")
    seed = zlib.crc32(f"{voice.id}|{voice.speaker}|{text}".encode())
    f0 = 120.0 + seed % 180
    n = round(BASE_SECONDS / speed * SAMPLE_RATE)
    t = np.arange(n) / SAMPLE_RATE
    envelope = 0.6 + 0.3 * np.sin(2 * np.pi * 3.0 * t)
    audio = envelope * np.sin(2 * np.pi * f0 * t) * 0.5
    return audio.astype(np.float32), SAMPLE_RATE
