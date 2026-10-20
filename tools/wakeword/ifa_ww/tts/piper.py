"""Piper (`piper-tts`, GPL-3.0) : outil d'entraînement uniquement, jamais livré.

`synth_words` rend aussi les bornes de chaque mot, d'après les alignements
phonème → échantillons de Piper, quand le paquet `onnx` est installé (Piper
modifie alors le modèle en mémoire) ; sinon `None`, et l'extraction de la
cible se fait d'après l'énergie.
"""

from __future__ import annotations

import importlib.util
from functools import lru_cache
from pathlib import Path

import numpy as np

from . import model_dir

# Phonèmes qui ne sont pas des sons de mot (début, fin, remplissage, ponctuation).
_NOT_SPEECH = set("^$_,.!?;:…") | {"—", "–"}


@lru_cache(maxsize=4)
def _load(path: str, alignments: bool):
    from piper import PiperVoice

    return PiperVoice.load(path, config_path=path + ".json", include_alignments=alignments)


def _chunks(voice, text: str, speed: float, root: Path | None, alignments: bool):
    from piper import SynthesisConfig

    [onnx] = sorted(model_dir(root, voice.model).glob("*.onnx"))
    pv = _load(str(onnx), alignments)
    cfg = SynthesisConfig(speaker_id=voice.speaker, length_scale=1.0 / speed)
    chunks = list(pv.synthesize(text, syn_config=cfg, include_alignments=alignments))
    if not chunks:
        raise RuntimeError(f"{voice.id} : aucun son pour {text!r}")
    return chunks, pv.config.sample_rate


def synth(voice, text: str, speed: float, root: Path | None, seed: int | None = None) -> tuple[np.ndarray, int]:
    chunks, sr = _chunks(voice, text, speed, root, alignments=False)
    return np.concatenate([c.audio_float_array for c in chunks]).astype(np.float32), sr


def word_spans(chunks: list[list[tuple[str, int]]]) -> list[tuple[int, int]]:
    """Bornes (début, fin) en échantillons de chaque mot, à partir des
    alignements (phonème, nombre d'échantillons) de chaque phrase."""
    spans: list[tuple[int, int]] = []
    offset = 0
    for alignments in chunks:
        current: list[int] | None = None
        for phoneme, n in alignments:
            if phoneme == " ":
                if current:
                    spans.append((current[0], current[1]))
                current = None
            elif phoneme not in _NOT_SPEECH and n > 0:
                current = [offset, offset + n] if current is None else [current[0], offset + n]
            offset += n
        if current:
            spans.append((current[0], current[1]))
    return spans


def synth_words(voice, text: str, speed: float, root: Path | None, seed: int | None = None):
    if importlib.util.find_spec("onnx") is None:
        audio, sr = synth(voice, text, speed, root, seed)
        return audio, sr, None
    chunks, sr = _chunks(voice, text, speed, root, alignments=True)
    audio = np.concatenate([c.audio_float_array for c in chunks]).astype(np.float32)
    if any(c.phoneme_alignments is None for c in chunks):
        return audio, sr, None
    spans = word_spans([[(a.phoneme, a.num_samples) for a in c.phoneme_alignments] for c in chunks])
    return audio, sr, spans
