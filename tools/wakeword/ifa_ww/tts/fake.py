"""Moteur factice pour les tests : sinus modulé, sans modèle ni téléchargement.

Chaque segment entre virgules dure `SECONDS_PER_SYLLABLE` par syllabe, séparé
du suivant par `GAP_SECONDS` de silence ; le tout divisé par la vitesse.
Fréquence tirée (de façon stable) du texte et du locuteur. Le locuteur
`"fail"` lève une erreur (test des voix en échec).
"""

from __future__ import annotations

import re
import zlib
from pathlib import Path

import numpy as np

from ..phrases import normalize

SAMPLE_RATE = 16_000
SECONDS_PER_SYLLABLE = 0.3
GAP_SECONDS = 0.2
_VOWELS = re.compile(r"[aeiouy]+")


def _parts(text: str) -> list[float]:
    parts = [normalize(p) for p in text.split(",")]
    return [SECONDS_PER_SYLLABLE * max(1, len(_VOWELS.findall(p))) for p in parts if p]


def seconds(text: str) -> float:
    """Durée à vitesse 1 (segments et pauses)."""
    parts = _parts(text)
    return sum(parts) + GAP_SECONDS * (len(parts) - 1)


def synth(voice, text: str, speed: float, root: Path | None, seed: int | None = None) -> tuple[np.ndarray, int]:
    if voice.speaker == "fail":
        raise RuntimeError(f"voix factice en échec : {voice.id}")
    f0 = 120.0 + zlib.crc32(f"{voice.id}|{voice.speaker}|{text}".encode()) % 180
    chunks = []
    for i, part in enumerate(_parts(text)):
        if i:
            chunks.append(np.zeros(round(GAP_SECONDS / speed * SAMPLE_RATE)))
        t = np.arange(round(part / speed * SAMPLE_RATE)) / SAMPLE_RATE
        chunks.append((0.6 + 0.3 * np.sin(2 * np.pi * 3.0 * t)) * np.sin(2 * np.pi * f0 * t) * 0.5)
    return np.concatenate(chunks).astype(np.float32), SAMPLE_RATE
